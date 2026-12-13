//! Shared HTTPS transport for the release updater and verified Marketplace packages.
//! A download only relinquishes its staging directory after curl and its children exit.
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) const MAX_RELEASE_RESPONSE_SIZE: u64 = 2 * 1024 * 1024;
pub(crate) const WAIT_STEP: Duration = Duration::from_millis(75);
const HELPER_STOP_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const FIRST_NON_STDIO_FD: RawFd = 3;

pub(crate) fn inherit_fd(command: &mut Command, file: &impl AsRawFd) -> io::Result<RawFd> {
    let descriptor =
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, FIRST_NON_STDIO_FD) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    let inherited = unsafe { OwnedFd::from_raw_fd(descriptor) };
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(inherited.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(descriptor)
}

pub(crate) enum ChildWaitError {
    Interrupted,
    ShutdownUnconfirmed(io::Error),
}

pub(crate) fn wait_for_child_group(
    child: &mut Child,
    stopped: impl Fn() -> bool,
) -> Result<ExitStatus, ChildWaitError> {
    loop {
        if stopped() {
            stop_child_group(child).map_err(ChildWaitError::ShutdownUnconfirmed)?;
            return Err(ChildWaitError::Interrupted);
        }
        if let Some(status) = child
            .try_wait()
            .map_err(ChildWaitError::ShutdownUnconfirmed)?
        {
            confirm_child_group_stopped(child).map_err(ChildWaitError::ShutdownUnconfirmed)?;
            return Ok(status);
        }
        thread::sleep(WAIT_STEP);
    }
}

pub(crate) fn stop_child_group(child: &mut Child) -> io::Result<()> {
    if unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) } < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    confirm_child_group_stopped(child)
}

fn confirm_child_group_stopped(child: &mut Child) -> io::Result<()> {
    let deadline = Instant::now() + HELPER_STOP_TIMEOUT;
    let group = -(child.id() as libc::pid_t);
    loop {
        if child.try_wait()?.is_some() && unsafe { libc::kill(group, 0) } < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(error);
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(WAIT_STEP);
    }
}

pub(crate) enum Response<'a> {
    Metadata,
    Archive(u64, Option<&'a File>),
    #[cfg(target_os = "linux")]
    PluginFile(u64, bool),
}

#[derive(Debug)]
pub(crate) enum StagingError {
    Failed(String),
    RateLimited(u16),
    ResumeRejected,
    ShutdownUnconfirmed(String),
}

impl From<String> for StagingError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for StagingError {
    fn from(error: &str) -> Self {
        Self::Failed(error.into())
    }
}

#[derive(Debug, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum UpdateError {
    Failed(String),
    RateLimited { github_rate_limit_status: u16 },
}

impl From<String> for UpdateError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for UpdateError {
    fn from(error: &str) -> Self {
        Self::Failed(error.into())
    }
}

pub(crate) fn retain_if_shutdown_unconfirmed<T>(
    result: Result<T, StagingError>,
    staging: tempfile::TempDir,
) -> Result<(T, tempfile::TempDir), UpdateError> {
    match result {
        Ok(value) => Ok((value, staging)),
        Err(StagingError::Failed(error)) => Err(error.into()),
        Err(StagingError::RateLimited(status)) => Err(UpdateError::RateLimited {
            github_rate_limit_status: status,
        }),
        Err(StagingError::ResumeRejected) => {
            Err("GitHub rejected the saved download range.".into())
        }
        Err(StagingError::ShutdownUnconfirmed(error)) => {
            let retained = staging.keep();
            Err(format!("{error} Staging was retained at {}.", retained.display()).into())
        }
    }
}

pub(crate) fn fetch(
    url: &str,
    destination: &Path,
    token: Option<&str>,
    response: Response<'_>,
    resume: bool,
    progress: Option<&dyn Fn(u64)>,
    cancelled: impl Fn() -> bool,
) -> Result<u16, StagingError> {
    if cancelled() {
        return Err("The update check was cancelled.".into());
    }
    let mut command = Command::new("/usr/bin/curl");
    #[cfg(test)]
    let loopback_http =
        url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:");
    #[cfg(not(test))]
    let loopback_http = false;
    let protocol = if loopback_http {
        "=http,https"
    } else {
        "=https"
    };
    let (accept, timeout, limit) = match response {
        Response::Metadata => (
            "application/vnd.github+json",
            Some(20),
            MAX_RELEASE_RESPONSE_SIZE,
        ),
        Response::Archive(size, gate) => {
            if let Some(gate) = gate {
                // A helper that has not exited still owns the download cache.
                inherit_fd(&mut command, gate)
                    .map_err(|error| format!("Could not protect the update download ({error})."))?;
            }
            ("application/octet-stream", None, size)
        }
        #[cfg(target_os = "linux")]
        Response::PluginFile(size, raw) => (
            if raw {
                "application/vnd.github.raw+json"
            } else {
                "application/vnd.github+json"
            },
            Some(20),
            size,
        ),
    };
    if !matches!(response, Response::Metadata) {
        unsafe {
            command.pre_exec(move || {
                let mut resource = std::mem::MaybeUninit::<libc::rlimit>::uninit();
                if libc::getrlimit(libc::RLIMIT_FSIZE, resource.as_mut_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut resource = resource.assume_init();
                resource.rlim_cur = resource.rlim_cur.min(limit as libc::rlim_t);
                if libc::setrlimit(libc::RLIMIT_FSIZE, &resource) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command.process_group(0).arg("--disable");
    let archive = matches!(response, Response::Archive(..));
    if archive {
        // Keep HTTP error bodies out of the partial archive.
        command.arg("--fail");
    }
    if matches!(response, Response::Metadata) {
        command
            .arg("--dump-header")
            .arg(destination.with_extension("headers"));
    }
    if token.is_some() {
        // Send the credential over stdin. curl drops Authorization on cross-host redirects.
        command.args(["--header", "@-"]).stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    #[cfg(target_os = "linux")]
    let follow_redirects = !matches!(response, Response::PluginFile(..));
    #[cfg(not(target_os = "linux"))]
    let follow_redirects = true;
    if follow_redirects {
        command.args(["--location", "--max-redirs", "5"]);
    }
    command
        .args([
            "--silent",
            "--proto",
            protocol,
            "--proto-redir",
            protocol,
            "--connect-timeout",
            "10",
            "--max-filesize",
            &limit.to_string(),
            "--user-agent",
            "HoH-Updater",
            "--header",
            &format!("Accept: {accept}"),
            "--output",
        ])
        .arg(destination)
        .args(["--write-out", "%{http_code}"]);
    if let Some(timeout) = timeout {
        command.args(["--max-time", &timeout.to_string()]);
    } else {
        command.args(["--speed-limit", "1", "--speed-time", "45"]);
    }
    if resume {
        command.args(["--continue-at", "-"]);
    }
    command
        .args(["--", url])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let deadline = timeout.map(|timeout| Instant::now() + Duration::from_secs(timeout));
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start curl for the update ({error})."))?;
    let header = token.map(|token| {
        writeln!(
            child.stdin.take().expect("curl stdin is piped"),
            "Authorization: Bearer {token}"
        )
    });
    let status = wait_for_child_group(&mut child, || {
        if let Some(progress) = progress {
            let received = destination
                .metadata()
                .map(|metadata| metadata.len())
                .unwrap_or_default();
            progress(received);
        }
        cancelled() || deadline.is_some_and(|deadline| Instant::now() >= deadline)
    })
    .map_err(|error| match error {
        ChildWaitError::Interrupted if cancelled() => "The update check was cancelled.".into(),
        ChildWaitError::Interrupted => "The GitHub download took too long.".into(),
        ChildWaitError::ShutdownUnconfirmed(error) => StagingError::ShutdownUnconfirmed(format!(
            "Could not confirm that curl stopped ({error})."
        )),
    })?;
    if header.is_some_and(|result| result.is_err()) {
        return Err("Could not download from GitHub. Check your connection and try again.".into());
    }
    let mut bytes = String::new();
    child
        .stdout
        .take()
        .expect("curl stdout is piped")
        .read_to_string(&mut bytes)
        .map_err(|error| format!("Could not read the GitHub response status ({error})."))?;
    let http_status = bytes.parse::<u16>().unwrap_or_default();
    match (status.code(), http_status) {
        // CURLE_RANGE_ERROR includes a 200 response that ignored the requested range.
        (Some(33), 200 | 206 | 416) if archive && resume => {
            return Err(StagingError::ResumeRejected);
        }
        (Some(22), 400..=599) if archive => return Ok(http_status),
        (Some(0), 100..=599) => {}
        _ => {
            return Err(
                "Could not download from GitHub. Check your connection and try again.".into(),
            );
        }
    }
    if fs::metadata(destination).map_or(true, |file| file.len() > limit) {
        return Err("The GitHub response was missing or exceeded the download limit.".into());
    }
    Ok(http_status)
}

pub(crate) fn github_token(cancelled: impl Fn() -> bool) -> Option<String> {
    // Finder launches with a restricted PATH, so also look in the Homebrew bin directories.
    for binary in ["gh", "/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        match Command::new(binary)
            .process_group(0)
            .args(["auth", "token", "--hostname", "github.com"])
            .env("GH_PROMPT_DISABLED", "1")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let deadline = Instant::now() + Duration::from_secs(10);
                let status =
                    wait_for_child_group(&mut child, || cancelled() || Instant::now() >= deadline)
                        .ok()?;
                let stdout = child.stdout.take()?;
                if !status.success()
                    || unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }
                        < 0
                {
                    return None;
                }
                let mut token = String::new();
                stdout.take(1024).read_to_string(&mut token).ok()?;
                let token = token.trim();
                return (!token.is_empty()
                    && token.len() < 1024
                    && token.bytes().all(|byte| byte.is_ascii_graphic()))
                .then(|| token.to_owned());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn download_github_plugin_file(
    url: &str,
    limit: u64,
    token: &mut Option<String>,
) -> Result<Vec<u8>, String> {
    download_github_plugin_resource(url, limit, token, true)
}

#[cfg(target_os = "linux")]
pub(crate) fn download_github_plugin_json(
    url: &str,
    limit: u64,
    token: &mut Option<String>,
) -> Result<Vec<u8>, String> {
    download_github_plugin_resource(url, limit, token, false)
}

#[cfg(target_os = "linux")]
pub(crate) fn download_github_plugin_resource(
    url: &str,
    limit: u64,
    token: &mut Option<String>,
    raw: bool,
) -> Result<Vec<u8>, String> {
    let staging = tempfile::tempdir().map_err(|_| "Could not prepare the plugin download.")?;
    let destination = staging.path().join("download");
    let mut result = fetch(
        url,
        &destination,
        token.as_deref(),
        Response::PluginFile(limit, raw),
        false,
        None,
        || false,
    );
    if token.is_none() && matches!(result, Ok(401 | 403 | 404)) {
        *token = github_token(|| false);
        if let Some(token) = token.as_deref() {
            result = fetch(
                url,
                &destination,
                Some(token),
                Response::PluginFile(limit, raw),
                false,
                None,
                || false,
            );
        }
    }
    if token.is_some() && matches!(result, Ok(401)) {
        // A saved CLI credential can expire while public plugins remain accessible.
        // Forget it for the rest of this operation and retry without authentication.
        *token = None;
        result = fetch(
            url,
            &destination,
            None,
            Response::PluginFile(limit, raw),
            false,
            None,
            || false,
        );
    }
    let (status, _staging) =
        retain_if_shutdown_unconfirmed(result, staging).map_err(|error| match error {
            UpdateError::Failed(message) => message,
            UpdateError::RateLimited {
                github_rate_limit_status,
            } => {
                format!(
                    "GitHub returned HTTP {github_rate_limit_status} while downloading the plugin."
                )
            }
        })?;
    match status {
        200 => fs::read(destination).map_err(|_| "Could not read the downloaded plugin file.".into()),
        401 | 403 | 404 => Err(
            "GitHub could not provide this plugin. For private repositories, run gh auth login with an account that has access to the plugin repositories in alexandrie-dev."
                .into(),
        ),
        status => Err(format!("GitHub returned HTTP {status} while downloading the plugin.")),
    }
}
