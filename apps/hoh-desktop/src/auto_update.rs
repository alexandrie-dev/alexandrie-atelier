mod candidate;
mod extract;
mod install;
mod instance;
mod recovery;
pub use install::Installation;

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{OpenOptionsExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tauri::{Manager, ipc::Channel};

const DEFAULT_RELEASE_REPOSITORY: &str = "alexandrie-dev/alexandrie-atelier";
const MAX_ASSET_SIZE: u64 = 512 * 1024 * 1024;
const MAX_RELEASE_RESPONSE_SIZE: u64 = 2 * 1024 * 1024;
const MAX_METADATA_SIZE: u64 = 4096;
const MACOS_PREVIEW_MARKER: &str = "Contents/Resources/.hoh-preview";
const INVALID_PACKAGE: &str =
    "The package does not contain a complete HoH installation for this release.";

#[derive(Clone, Copy)]
struct Package {
    name: &'static str,
    extension: &'static str,
    install_dir: &'static str,
    binary_dir: &'static str,
    version_file: &'static str,
}

fn package_for(os: &str, arch: &str) -> Option<Package> {
    let name = match (os, arch) {
        ("linux", "x86_64") => "HoH-linux-x86_64",
        ("linux", "aarch64") => "HoH-linux-aarch64",
        ("macos", "aarch64") => {
            return Some(Package {
                name: "HoH-macos-arm64",
                extension: "zip",
                install_dir: "HoH.app",
                binary_dir: "Contents/MacOS",
                version_file: "Contents/Resources/.hoh-release",
            });
        }
        _ => return None,
    };
    Some(Package {
        name,
        extension: "tar.zst",
        install_dir: "app",
        binary_dir: "",
        version_file: ".hoh-release",
    })
}

impl Package {
    fn asset_name(self) -> String {
        format!("{}.{}", self.name, self.extension)
    }

    fn staged_in(self, unpacked: &Path) -> io::Result<PathBuf> {
        if self.extension == "zip" {
            match package_directory(unpacked, Path::new("Atelier.app")) {
                // Older archives use the same name as the internal rollback directory.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    package_directory(unpacked, Path::new(self.install_dir))
                }
                result => result,
            }
        } else {
            package_directory(unpacked, &Path::new(self.name).join(self.install_dir))
        }
    }

    fn installed_at(self, executable: &Path) -> Option<&Path> {
        let binary = Path::new(self.binary_dir).join("hoh-desktop");
        let root = executable.ancestors().nth(binary.components().count())?;
        let valid_root = if self.extension == "zip" {
            root.extension() == Some(OsStr::new("app"))
        } else {
            root.file_name() == Some(OsStr::new(self.install_dir))
        };
        ((valid_root || recovery::is_backup(root))
            && executable.ends_with(&binary)
            && root.join(self.version_file).symlink_metadata().is_ok())
        .then_some(root)
    }

    fn lease_path(self, bundle: &Path) -> PathBuf {
        if cfg!(target_os = "linux") {
            bundle.join(self.version_file)
        } else {
            bundle.to_owned()
        }
    }

    fn open_lease(self, bundle: &Path) -> io::Result<File> {
        let path = self.lease_path(bundle);
        if cfg!(target_os = "linux") {
            open_regular_file(&path)
        } else {
            File::open(path)
        }
    }
}

fn package_directory(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut directory = root.to_owned();
    let require_directory = |path: &Path| -> io::Result<()> {
        if path.symlink_metadata()?.is_dir() {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    };
    require_directory(&directory)?;
    for component in relative.components() {
        directory.push(component.as_os_str());
        require_directory(&directory)?;
    }
    Ok(directory)
}

fn open_regular_file(path: &Path) -> io::Result<File> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "expected a regular file");
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

fn read_install_metadata(path: &Path) -> io::Result<String> {
    let file = open_regular_file(path)?;
    let mut value = String::new();
    file.take(MAX_METADATA_SIZE + 1)
        .read_to_string(&mut value)?;
    if value.len() as u64 > MAX_METADATA_SIZE {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(value)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

impl Release {
    fn asset(&self, package: Package) -> Option<&Asset> {
        let name = package.asset_name();
        self.assets
            .iter()
            .find(|asset| asset.name == name && asset.state == "uploaded")
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone)]
struct UpdateOffer {
    version: Version,
    tag: String,
    asset: Option<Asset>,
}

impl UpdateOffer {
    fn new(release: &Release, version: &Version, package: Package) -> Self {
        Self {
            version: version.clone(),
            tag: release.tag_name.clone(),
            asset: release.asset(package).cloned(),
        }
    }

    fn matches(&self, release: &Release, package: Package) -> bool {
        release.tag_name == self.tag && release.asset(package) == self.asset.as_ref()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "version")]
pub enum UpdateOutcome {
    UnsupportedInstall,
    NoRelease,
    UpToDate,
    RolledBack(Version),
    NoCompatiblePackage(Version),
    Available(Version),
    ManualUpdateAvailable(Version),
    MacosPreviewAvailable(Version),
    Restarting(Version),
}

#[derive(Clone, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum UpdateProgress {
    Downloading {
        version: Version,
        received_bytes: u64,
        total_bytes: u64,
    },
    Installing {
        version: Version,
    },
}

fn available_version(release: &Release, installed: &Version) -> Result<Option<Version>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = &release.tag_name;
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .map_err(|_| "The latest GitHub release tag must be a semantic version, such as v0.2.0.")?;
    Ok((version.pre.is_empty() && version.cmp_precedence(installed).is_gt()).then_some(version))
}

fn is_macos_preview(version: &Version) -> bool {
    let label = version.pre.as_str();
    version.build.is_empty()
        && (label == "macos-preview"
            || label
                .strip_prefix("macos-preview.")
                .is_some_and(|revision| {
                    !revision.is_empty() && revision.bytes().all(|byte| byte.is_ascii_digit())
                }))
}

fn select_macos_preview(
    releases: Vec<Release>,
    package: Package,
    installed: &Version,
) -> Option<(Release, Version)> {
    releases
        .into_iter()
        .filter(|release| release.prerelease && !release.draft)
        .filter_map(|release| {
            let asset = release.asset(package)?;
            if asset.size == 0 || asset.size > MAX_ASSET_SIZE || asset.checksum().is_err() {
                return None;
            }
            let tag = release
                .tag_name
                .strip_prefix('v')
                .unwrap_or(&release.tag_name);
            let version = Version::parse(tag).ok()?;
            (is_macos_preview(&version) && version.cmp_precedence(installed).is_gt())
                .then_some((release, version))
        })
        .max_by(|(_, left), (_, right)| left.cmp_precedence(right))
}

fn installed_macos_preview(bundle: &Path, base: &Version) -> Option<Version> {
    let marker = read_install_metadata(&bundle.join(MACOS_PREVIEW_MARKER)).ok()?;
    let version = Version::parse(marker.trim()).ok()?;
    (is_macos_preview(&version)
        && (version.major, version.minor, version.patch) == (base.major, base.minor, base.patch))
        .then_some(version)
}

enum UpdateSelection {
    Installable(Release, Version),
    Unavailable(Release, Version),
    PreviewAvailable(Release, Version),
    Status(UpdateOutcome),
}

fn select_update(
    release: Option<Release>,
    package: Package,
    installed: &Version,
    installed_preview: Option<&Version>,
    macos_previews: impl FnOnce() -> Result<Vec<Release>, UpdateError>,
) -> Result<UpdateSelection, UpdateError> {
    let current = installed_preview.unwrap_or(installed);
    let fallback = if let Some(release) = release {
        match (
            release.asset(package).is_some(),
            available_version(&release, current)?,
        ) {
            (true, Some(version)) => return Ok(UpdateSelection::Installable(release, version)),
            (true, None) if installed_preview.is_none() => {
                return Ok(UpdateSelection::Status(UpdateOutcome::UpToDate));
            }
            (false, Some(version)) if installed_preview.is_none() => {
                UpdateSelection::Unavailable(release, version)
            }
            _ => UpdateSelection::Status(UpdateOutcome::UpToDate),
        }
    } else if installed_preview.is_some() {
        UpdateSelection::Status(UpdateOutcome::UpToDate)
    } else {
        UpdateSelection::Status(UpdateOutcome::NoRelease)
    };
    if package.extension != "zip" {
        return Ok(fallback);
    }
    let Some((release, version)) = select_macos_preview(macos_previews()?, package, current) else {
        return Ok(fallback);
    };
    if installed_preview.is_none() {
        return Ok(UpdateSelection::PreviewAvailable(release, version));
    }
    Ok(UpdateSelection::Installable(release, version))
}

enum Response<'a> {
    Metadata,
    Archive(u64, Option<&'a File>),
    #[cfg(target_os = "linux")]
    PluginFile(u64, bool),
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct ResumeManifest {
    origin: String,
    asset: String,
    digest: String,
    size: u64,
}

#[derive(Debug)]
enum StagingError {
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

fn retain_if_shutdown_unconfirmed<T>(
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

fn resume_archive_path(
    installed: &Path,
    url: &str,
    asset: &Asset,
    package: Package,
) -> Result<(PathBuf, bool), String> {
    if !(url.starts_with("https://api.github.com/") || url.starts_with("https://github.com/")) {
        return Err("The update archive origin is not trusted.".into());
    }
    let manifest = ResumeManifest {
        origin: url.to_owned(),
        asset: package.asset_name(),
        digest: asset.checksum()?.to_ascii_lowercase(),
        size: asset.size,
    };
    let directory = recovery::sibling_path(installed, "-download")
        .map_err(|error| format!("Could not prepare update recovery ({error})."))?;
    match directory.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("Could not secure the update download ({error})."))?;
        }
        Ok(_) => return Err("The update download location is not a directory.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&directory)
                .map_err(|error| format!("Could not prepare the update download ({error})."))?;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("Could not secure the update download ({error})."))?;
        }
        Err(error) => return Err(format!("Could not inspect update recovery ({error}).")),
    }
    let part = directory.join("archive.part");
    let manifest_path = directory.join("manifest.json");
    let stored = open_regular_file(&manifest_path).ok().and_then(|file| {
        let mut bytes = Vec::new();
        file.take(16 * 1024).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice::<ResumeManifest>(&bytes).ok()
    });
    let matching = stored.as_ref() == Some(&manifest);
    if !matching {
        match part.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => fs::remove_file(&part),
            Ok(_) => return Err("The saved update archive is not a regular file.".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
        .map_err(|error| format!("Could not discard an outdated update archive ({error})."))?;
        match manifest_path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => fs::remove_file(&manifest_path),
            Ok(_) => return Err("The saved update manifest is not a regular file.".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
        .map_err(|error| format!("Could not replace the update manifest ({error})."))?;
        let bytes = serde_json::to_vec(&manifest)
            .map_err(|error| format!("Could not record update recovery ({error})."))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&manifest_path)
            .map_err(|error| format!("Could not record update recovery ({error})."))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("Could not save update recovery ({error})."))?;
        File::open(&directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| format!("Could not sync update recovery ({error})."))?;
    }
    let offset = match part.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() <= asset.size => metadata.len(),
        Ok(metadata) if metadata.is_file() => {
            fs::remove_file(&part)
                .map_err(|error| format!("Could not restart the update download ({error})."))?;
            0
        }
        Ok(_) => return Err("The saved update archive is not a regular file.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(format!(
                "Could not inspect the saved update archive ({error})."
            ));
        }
    };
    OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&part)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("Could not prepare the update archive ({error})."))?;
    Ok((part, offset > 0))
}

fn fetch(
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
                instance::inherit_fd(&mut command, gate)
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
    let status = install::wait_for_child_group(&mut child, || {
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
        install::ChildWaitError::Interrupted if cancelled() => {
            "The update check was cancelled.".into()
        }
        install::ChildWaitError::Interrupted => "The GitHub download took too long.".into(),
        install::ChildWaitError::ShutdownUnconfirmed(error) => StagingError::ShutdownUnconfirmed(
            format!("Could not confirm that curl stopped ({error})."),
        ),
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

fn download_archive(
    url: &str,
    partial: &Path,
    token: Option<&str>,
    asset: &Asset,
    gate: Option<&File>,
    progress: &dyn Fn(u64),
    cancelled: impl Fn() -> bool,
) -> Result<(), StagingError> {
    let size = asset.size;
    let received = partial
        .metadata()
        .map_err(|error| format!("Could not inspect the saved update archive ({error})."))?
        .len();
    if received == size {
        return Ok(());
    }
    let resume = received > 0;
    let attempt = |resume| {
        fetch(
            url,
            partial,
            token,
            Response::Archive(size, gate),
            resume,
            Some(progress),
            &cancelled,
        )
    };
    let status = match attempt(resume) {
        Ok(206) if resume => return Ok(()),
        Ok(200 | 416) | Err(StagingError::ResumeRejected) if resume => {
            if cancelled() {
                return Err("The update was cancelled.".into());
            }
            OpenOptions::new()
                .write(true)
                .truncate(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(partial)
                .and_then(|file| file.sync_all())
                .map_err(|error| format!("Could not restart the update download ({error})."))?;
            let cache = partial
                .parent()
                .ok_or("Could not locate update recovery.")?;
            extract::check_download_space(cache, size)?;
            attempt(false)?
        }
        other => other?,
    };
    if status != 200 {
        return Err(format!("GitHub could not serve the update package (HTTP {status}).").into());
    }
    Ok(())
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
                let status = install::wait_for_child_group(&mut child, || {
                    cancelled() || Instant::now() >= deadline
                })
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
fn download_github_plugin_resource(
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

fn release_repository() -> Result<&'static str, String> {
    let repo = option_env!("HOH_RELEASE_REPOSITORY").unwrap_or(DEFAULT_RELEASE_REPOSITORY);
    let valid = |component: &str| {
        !component.is_empty()
            && component != "."
            && component != ".."
            && component
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    if repo
        .split_once('/')
        .is_some_and(|(owner, name)| valid(owner) && valid(name))
    {
        Ok(repo)
    } else {
        Err("HOH_RELEASE_REPOSITORY must be a GitHub owner/repository pair.".into())
    }
}

fn latest_release(
    api: &str,
    destination: &Path,
    get_token: impl FnOnce() -> Option<String>,
    cancelled: impl Fn() -> bool + Copy,
) -> Result<(Option<Release>, Option<String>), StagingError> {
    let url = format!("{api}/releases/latest");
    let mut token = None;
    let request =
        |url: &str, token: Option<&str>| fetch_release_metadata(url, destination, token, cancelled);
    let mut response = request(&url, None)?;
    if response.status == 404 {
        let repository = request(api, None)?;
        if repository.status == 200 {
            return Ok((None, None));
        }
        if repository.rate_limited {
            response = repository;
        }
    }
    if matches!(response.status, 401 | 403 | 404) {
        token = get_token();
        if cancelled() {
            return Err("The update check was cancelled.".into());
        }
        if let Some(token) = token.as_deref() {
            response = request(&url, Some(token))?;
        }
    }
    if response.status == 404 && token.is_some() {
        let repository = request(api, token.as_deref())?.check_rate_limit()?;
        if repository == 200 {
            return Ok((None, token));
        }
    }
    let release = read_latest_release_response(response.check_rate_limit()?, destination)?;
    Ok((Some(release), token))
}

struct MetadataResponse {
    status: u16,
    rate_limited: bool,
}

impl MetadataResponse {
    fn check_rate_limit(self) -> Result<u16, StagingError> {
        if self.rate_limited {
            return Err(StagingError::RateLimited(self.status));
        }
        Ok(self.status)
    }
}

fn fetch_release_metadata(
    url: &str,
    destination: &Path,
    token: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<MetadataResponse, StagingError> {
    let status = fetch(
        url,
        destination,
        token,
        Response::Metadata,
        false,
        None,
        cancelled,
    )?;
    let rate_limited = status == 429 || (status == 403 && rate_limited_403(destination)?);
    Ok(MetadataResponse {
        status,
        rate_limited,
    })
}

fn rate_limited_403(destination: &Path) -> Result<bool, StagingError> {
    let mut headers = Vec::new();
    File::open(destination.with_extension("headers"))
        .and_then(|file| {
            file.take(MAX_RELEASE_RESPONSE_SIZE)
                .read_to_end(&mut headers)
        })
        .map_err(|error| format!("Could not read the GitHub response headers ({error})."))?;
    let headers = String::from_utf8_lossy(&headers);
    // curl also dumps headers from intermediate redirects and proxy connections.
    let final_response = headers
        .rsplit("\r\n\r\n")
        .find(|response| response.starts_with("HTTP/"))
        .unwrap_or_default();
    if final_response
        .lines()
        .filter_map(|line| line.split_once(':'))
        .any(|(name, value)| {
            (name.eq_ignore_ascii_case("x-ratelimit-remaining") && value.trim() == "0")
                || (name.eq_ignore_ascii_case("retry-after") && value.trim().parse::<u64>().is_ok())
        })
    {
        return Ok(true);
    }
    let body = fs::read(destination)
        .map_err(|error| format!("Could not read the GitHub error response ({error})."))?;
    Ok(serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|body| {
            let message = body.get("message")?.as_str()?.to_ascii_lowercase();
            Some(
                message.contains("api rate limit exceeded")
                    || message.contains("secondary rate limit"),
            )
        })
        .unwrap_or(false))
}

fn read_latest_release_response(status: u16, destination: &Path) -> Result<Release, StagingError> {
    if matches!(status, 401 | 404) {
        return Err("GitHub Releases is unavailable. For a private repository, run gh auth login and use an account with access.".into());
    }
    if status != 200 {
        return Err(format!("GitHub could not check for updates (HTTP {status}).").into());
    }
    let json =
        fs::read(destination).map_err(|error| format!("Could not read the release ({error})."))?;
    serde_json::from_slice(&json).map_err(|_| "GitHub returned unreadable release metadata.".into())
}

fn release_for_version(
    api: &str,
    destination: &Path,
    offer: &UpdateOffer,
    get_token: impl FnOnce() -> Option<String>,
    cancelled: impl Fn() -> bool + Copy,
) -> Result<(Option<Release>, Option<String>), StagingError> {
    let url = format!("{api}/releases/tags/{}", offer.tag);
    let request = |token| fetch_release_metadata(&url, destination, token, cancelled);
    let mut token = None;
    let mut response = request(None)?;
    if matches!(response.status, 401 | 403 | 404) {
        token = get_token();
        if cancelled() {
            return Err("The update check was cancelled.".into());
        }
        if let Some(token) = token.as_deref() {
            response = request(Some(token))?;
        }
    }
    let status = response.check_rate_limit()?;
    if status == 404 {
        return Ok((None, token));
    }
    if status != 200 {
        return Err(format!(
            "GitHub could not load Atelier {} (HTTP {status}).",
            offer.version
        )
        .into());
    }
    let json = fs::read(destination)
        .map_err(|error| format!("Could not read the selected Atelier release ({error})."))?;
    let release = serde_json::from_slice(&json)
        .map_err(|_| "GitHub returned unreadable metadata for the selected Atelier release.")?;
    Ok((Some(release), token))
}

fn validate_selected_release(
    release: &Release,
    expected: &Version,
    package: Package,
    installed: &Version,
    installed_preview: Option<&Version>,
) -> Result<(), String> {
    let actual = Version::parse(
        release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name),
    )
    .map_err(|_| "The selected Atelier release has an invalid version tag.")?;
    if &actual != expected {
        return Err("GitHub returned a different version than the one selected.".into());
    }
    let current = installed_preview.unwrap_or(installed);
    let permitted_channel = if release.prerelease {
        package.extension == "zip" && installed_preview.is_some() && is_macos_preview(&actual)
    } else {
        actual.pre.is_empty()
    };
    if release.draft || !permitted_channel || !actual.cmp_precedence(current).is_gt() {
        return Err(format!(
            "Atelier {expected} is no longer an eligible update for this installation."
        ));
    }
    if release.asset(package).is_none() {
        return Err(format!(
            "Atelier {expected} has no package for this system."
        ));
    }
    Ok(())
}

fn fetch_macos_previews(
    api: &str,
    destination: &Path,
    token: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Release>, StagingError> {
    const PAGE_SIZE: usize = 30;
    let mut page = 1u32;
    let mut releases = Vec::new();
    loop {
        let url = format!("{api}/releases?per_page={PAGE_SIZE}&page={page}");
        let status =
            fetch_release_metadata(&url, destination, token, &cancelled)?.check_rate_limit()?;
        if status != 200 {
            return Err(
                format!("GitHub could not check for macOS Previews (HTTP {status}).").into(),
            );
        }
        let json = fs::read(destination)
            .map_err(|error| format!("Could not read macOS Preview page {page} ({error})."))?;
        let mut batch: Vec<Release> = serde_json::from_slice(&json)
            .map_err(|_| "GitHub returned unreadable macOS Preview metadata.".to_string())?;
        let end_reached = batch.len() < PAGE_SIZE;
        releases.append(&mut batch);
        if end_reached {
            return Ok(releases);
        }
        page = page
            .checked_add(1)
            .ok_or("GitHub returned too many macOS Preview pages.")?;
    }
}

impl Asset {
    fn checksum(&self) -> Result<&str, String> {
        self.digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| "GitHub did not provide a SHA-256 checksum for this package.".into())
    }

    fn verify(&self, path: &Path, cancelled: impl Fn() -> bool) -> Result<(), String> {
        let read_error = |error| format!("Could not read the downloaded package ({error}).");
        let file = File::open(path).map_err(read_error)?;
        if file.metadata().map_err(read_error)?.len() != self.size {
            return Err("The downloaded package size does not match the release.".into());
        }
        let mut reader = BufReader::new(file);
        let mut hash = Sha256::new();
        loop {
            if cancelled() {
                return Err("The update was cancelled.".into());
            }
            let bytes = reader.fill_buf().map_err(read_error)?;
            if bytes.is_empty() {
                break;
            }
            hash.update(bytes);
            let len = bytes.len();
            reader.consume(len);
        }
        if !hoh_protocol::approval::hex(&hash.finalize()).eq_ignore_ascii_case(self.checksum()?) {
            return Err("The downloaded package does not match the GitHub checksum.".into());
        }
        Ok(())
    }
}

fn validate_bundle_layout(bundle: &Path, package: Package, version: &Version) -> io::Result<()> {
    let marker = Path::new(package.version_file);
    package_directory(bundle, marker.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let bin = package_directory(bundle, Path::new(package.binary_dir))?;
    let version_marker = read_install_metadata(&bundle.join(marker))?;
    let mut base_version = version.clone();
    if package.extension == "zip" {
        base_version.pre = semver::Prerelease::EMPTY;
        let preview = installed_macos_preview(bundle, &base_version);
        if preview.as_ref().unwrap_or(&base_version) != version {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if version_marker.trim() != base_version.to_string() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for program in ["hoh-desktop", "hoh"] {
        let metadata = bin.join(program).symlink_metadata()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o100 == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn managed_linux_bundle_files(bundle: &Path) -> io::Result<Option<Vec<PathBuf>>> {
    if !bundle.symlink_metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a directory",
        ));
    }
    let mut files = Vec::new();
    for entry in bundle.read_dir()? {
        let entry = entry?;
        if !matches!(
            entry.file_name().to_str(),
            Some("hoh-desktop" | "hoh" | ".hoh-release" | "LICENSE" | "NOTICE")
        ) || !entry.file_type()?.is_file()
        {
            return Ok(None);
        }
        files.push(entry.path());
    }
    Ok(Some(files))
}

#[cfg(target_os = "linux")]
fn require_managed_linux_bundle(bundle: &Path) -> io::Result<Vec<PathBuf>> {
    managed_linux_bundle_files(bundle)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "the HoH installation contains user-managed files",
        )
    })
}

fn validate_bundle(
    bundle: &Path,
    package: Package,
    version: &Version,
    cancelled: impl Fn() -> bool,
) -> Result<(), StagingError> {
    if cancelled() {
        return Err("The update was cancelled.".into());
    }
    validate_bundle_layout(bundle, package, version).map_err(|_| INVALID_PACKAGE)?;
    #[cfg(target_os = "macos")]
    {
        let error = |error| {
            format!("macOS could not verify the signature of the new app bundle ({error}).")
        };
        let mut child = Command::new("/usr/bin/codesign")
            .process_group(0)
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(error)?;
        let deadline = Instant::now() + Duration::from_secs(45);
        let status =
            install::wait_for_child_group(&mut child, || cancelled() || Instant::now() >= deadline)
                .map_err(|failure| match failure {
                    install::ChildWaitError::Interrupted if cancelled() => {
                        "The update was cancelled.".into()
                    }
                    install::ChildWaitError::Interrupted => {
                        "macOS signature verification took too long.".into()
                    }
                    install::ChildWaitError::ShutdownUnconfirmed(error) => {
                        StagingError::ShutdownUnconfirmed(format!(
                            "Could not confirm that macOS signature verification stopped ({error})."
                        ))
                    }
                })?;
        if !status.success() {
            return Err("macOS could not verify the signature of the new app bundle.".into());
        }
    }
    Ok(())
}

// Swap the app and engine as a single unit. A failed swap leaves the current installation intact.
fn swap_directories(installed: &Path, staged: &Path) -> io::Result<()> {
    let installed = CString::new(installed.as_os_str().as_bytes())?;
    let staged = CString::new(staged.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            installed.as_ptr(),
            libc::AT_FDCWD,
            staged.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            installed.as_ptr(),
            libc::AT_FDCWD,
            staged.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn update(
    executable: &Path,
    installed_version: &Version,
    installation: &Installation,
    progress: Option<(Version, impl Fn(UpdateProgress))>,
) -> Result<UpdateOutcome, UpdateError> {
    let Some(package) = package_for(std::env::consts::OS, std::env::consts::ARCH) else {
        return Ok(UpdateOutcome::UnsupportedInstall);
    };
    let Some(installed) = package.installed_at(executable) else {
        return Ok(UpdateOutcome::UnsupportedInstall);
    };
    if !installation.can_update() {
        return Ok(UpdateOutcome::UnsupportedInstall);
    }
    let preview = if package.extension == "zip" {
        installed_macos_preview(installed, installed_version)
    } else {
        None
    };
    let cancelled = || installation.cancelled();
    let metadata = tempfile::tempdir()
        .map_err(|error| format!("Could not prepare the update check ({error})."))?;
    let repo = release_repository()?;
    let api = format!("https://api.github.com/repos/{repo}");
    let selected = if let Some((version, _)) = &progress {
        Some(installation.offer_for(version).ok_or_else(|| {
            format!("Check for updates again before installing Atelier {version}.")
        })?)
    } else {
        None
    };
    let release_result = match selected.as_ref() {
        Some(offer) => release_for_version(
            &api,
            &metadata.path().join("release.json"),
            offer,
            || github_token(cancelled),
            cancelled,
        ),
        None => latest_release(
            &api,
            &metadata.path().join("release.json"),
            || github_token(cancelled),
            cancelled,
        ),
    };
    let release = release_result;
    let ((release, token), metadata) = retain_if_shutdown_unconfirmed(release, metadata)?;
    let selection = if let Some(offer) = selected {
        let expected = &offer.version;
        let release = release.ok_or_else(|| {
            format!("The selected Atelier {expected} release is no longer available.")
        })?;
        if !offer.matches(&release, package) {
            return Err(format!(
                "The Atelier {expected} release changed. Check for updates again."
            )
            .into());
        }
        validate_selected_release(
            &release,
            expected,
            package,
            installed_version,
            preview.as_ref(),
        )?;
        UpdateSelection::Installable(release, offer.version)
    } else {
        select_update(
            release,
            package,
            installed_version,
            preview.as_ref(),
            || {
                let previews = fetch_macos_previews(
                    &api,
                    &metadata.path().join("previews.json"),
                    token.as_deref(),
                    cancelled,
                );
                let (previews, _) = retain_if_shutdown_unconfirmed(previews, metadata)?;
                Ok(previews)
            },
        )?
    };
    let (release, version) = match selection {
        UpdateSelection::Installable(release, version) => (release, version),
        UpdateSelection::Unavailable(release, version) => {
            installation.record_offer(Some(UpdateOffer::new(&release, &version, package)));
            return Ok(UpdateOutcome::NoCompatiblePackage(version));
        }
        UpdateSelection::PreviewAvailable(release, version) => {
            installation.record_offer(Some(UpdateOffer::new(&release, &version, package)));
            return Ok(UpdateOutcome::MacosPreviewAvailable(version));
        }
        UpdateSelection::Status(status) => {
            installation.record_offer(None);
            return Ok(status);
        }
    };
    let asset = release
        .asset(package)
        .ok_or("The update package is missing.")?;
    #[cfg(target_os = "linux")]
    let inspection_error = |error| format!("Could not inspect the HoH installation ({error}).");
    #[cfg(target_os = "linux")]
    if managed_linux_bundle_files(installed)
        .map_err(inspection_error)?
        .is_none()
    {
        installation.record_offer(Some(UpdateOffer::new(&release, &version, package)));
        return Ok(UpdateOutcome::ManualUpdateAvailable(version));
    }
    if asset.size == 0 || asset.size > MAX_ASSET_SIZE {
        return Err("The update package has an unexpected size.".into());
    }
    asset.checksum()?;
    let Some((expected, progress)) = progress else {
        installation.record_offer(Some(UpdateOffer::new(&release, &version, package)));
        return Ok(UpdateOutcome::Available(version));
    };
    if expected != version {
        return Ok(UpdateOutcome::Available(version));
    }
    extract::check_update_dependencies()?;

    let parent = installed
        .parent()
        .ok_or("Could not locate the HoH installation.")?;
    if recovery::Recovery::check_exchange_permissions(installed, parent).is_err()
        || install::publish_recovery_launcher(installed, package).is_err()
    {
        return Ok(UpdateOutcome::ManualUpdateAvailable(version));
    }
    let gate = install::update_gate(installed).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            "Another Atelier process is preparing or installing an update.".to_owned()
        } else {
            format!("Could not lock the Atelier update ({error}).")
        }
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".hoh-update-")
        .tempdir_in(parent)
        .map_err(|error| format!("Could not prepare the HoH installation folder ({error})."))?;
    let name = package.asset_name();
    let url = if token.is_some() {
        format!("{api}/releases/assets/{}", asset.id)
    } else {
        format!(
            "https://github.com/{repo}/releases/download/{}/{name}",
            release.tag_name
        )
    };
    let (partial, _) = resume_archive_path(installed, &url, asset, package)?;
    let received_bytes = partial
        .metadata()
        .map(|metadata| metadata.len())
        .unwrap_or_default()
        .min(asset.size);
    extract::check_download_space(
        staging.path(),
        extract::required_download_bytes(asset.size, received_bytes),
    )?;
    progress(UpdateProgress::Downloading {
        version: version.clone(),
        received_bytes,
        total_bytes: asset.size,
    });
    // Keep the verified archive in the private recovery cache until extraction
    // and package validation complete. If the disk-space check fails, the next
    // attempt can verify and reuse these bytes instead of downloading them again.
    let report_progress = |received_bytes: u64| {
        progress(UpdateProgress::Downloading {
            version: version.clone(),
            received_bytes: received_bytes.min(asset.size),
            total_bytes: asset.size,
        });
    };
    let download = download_archive(
        &url,
        &partial,
        token.as_deref(),
        asset,
        Some(&gate),
        &report_progress,
        cancelled,
    );
    let ((), staging) = retain_if_shutdown_unconfirmed(download, staging)?;
    if let Err(error) = asset.verify(&partial, cancelled) {
        if error != "The update was cancelled." {
            let _ = fs::remove_file(&partial);
            let _ = fs::remove_file(partial.parent().unwrap().join("manifest.json"));
            let _ = fs::remove_dir(partial.parent().unwrap());
        }
        return Err(error.into());
    }
    progress(UpdateProgress::Installing {
        version: version.clone(),
    });
    let unpacked = staging.path().join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|error| format!("Could not prepare the package extractor ({error})."))?;
    let extracted = extract::extract(&partial, &unpacked, cancelled);
    let ((), staging) = retain_if_shutdown_unconfirmed(extracted, staging)?;
    let bundle = package.staged_in(&unpacked).map_err(|_| INVALID_PACKAGE)?;
    let validated = validate_bundle(&bundle, package, &version, cancelled);
    let ((), staging) = retain_if_shutdown_unconfirmed(validated, staging)?;
    #[cfg(target_os = "linux")]
    extract::preserve_access_modes(installed, &bundle).map_err(|error| {
        format!("Could not preserve permissions for the HoH installation ({error}).")
    })?;
    candidate::qualify(bundle.join(package.binary_dir).join("hoh"), cancelled)?;
    #[cfg(target_os = "linux")]
    if managed_linux_bundle_files(installed)
        .map_err(inspection_error)?
        .is_none()
    {
        return Ok(UpdateOutcome::ManualUpdateAvailable(version));
    }
    let download_cache = partial
        .parent()
        .ok_or("Could not locate update recovery.")?;
    fs::remove_file(&partial)
        .and_then(|()| fs::remove_file(download_cache.join("manifest.json")))
        .and_then(|()| fs::remove_dir(download_cache))
        .map_err(|error| format!("Could not finish update recovery ({error})."))?;
    installation.handoff(executable, installed, staging, package, gate)?;
    Ok(UpdateOutcome::Restarting(version))
}

async fn run_update(
    window: tauri::WebviewWindow,
    request: Option<(Version, Channel<UpdateProgress>)>,
) -> Result<UpdateOutcome, UpdateError> {
    if window.label() != "main" {
        return Err("Updates are available in the main window.".into());
    }
    let app = window.app_handle();
    let installation = app.state::<Installation>();
    let installing = request.is_some();
    let installed_version = app.package_info().version.clone();
    if !installing && installation.take_recovered() {
        return Ok(UpdateOutcome::RolledBack(installed_version));
    }
    let executable =
        std::env::current_exe().map_err(|error| format!("Could not locate HoH ({error})."))?;
    installation.begin()?;
    let worker_app = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        update(
            &executable,
            &installed_version,
            &worker_app.state::<Installation>(),
            request.map(|(version, channel)| {
                (version, move |progress| {
                    let _ = channel.send(progress);
                })
            }),
        )
    })
    .await
    .map_err(|_| "HoH could not complete the update request.");
    if installation.finish() {
        app.exit(0);
    }
    outcome?
}

#[tauri::command]
pub fn desktop_ui_ready(window: tauri::WebviewWindow, legacy: bool, view: u32, ready: bool) {
    let legacy_shell =
        crate::native::legacy_shell_requested(std::env::var_os("HOH_WINDOW_SHELL").as_deref());
    if window.label() == "main" && legacy == legacy_shell {
        window.state::<Installation>().ui_status(view, ready);
    }
}

#[tauri::command]
pub fn open_update_releases(
    window: tauri::WebviewWindow,
    macos_preview: Option<Version>,
    version: Option<Version>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Releases are available in the main window.".into());
    }
    let repo = release_repository()?;
    let url = update_releases_url(&repo, macos_preview, version, |version| {
        window.state::<Installation>().offer_for(version)
    })?;
    crate::opener::open(OsStr::new(&url))
}

fn update_releases_url(
    repo: &str,
    macos_preview: Option<Version>,
    version: Option<Version>,
    offer_for: impl FnOnce(&Version) -> Option<UpdateOffer>,
) -> Result<String, String> {
    let version = match (macos_preview, version) {
        (Some(version), None) if is_macos_preview(&version) => version,
        (Some(_), _) => return Err("Invalid macOS Preview version.".into()),
        (None, Some(version)) if version.pre.is_empty() || is_macos_preview(&version) => version,
        (None, Some(_)) => return Err("Invalid release version.".into()),
        (None, None) => return Ok(format!("https://github.com/{repo}/releases")),
    };
    let tag = offer_for(&version).map_or_else(|| format!("v{version}"), |offer| offer.tag);
    Ok(format!("https://github.com/{repo}/releases/tag/{tag}"))
}

#[tauri::command]
pub async fn check_for_update(window: tauri::WebviewWindow) -> Result<UpdateOutcome, UpdateError> {
    run_update(window, None).await
}

#[tauri::command]
pub async fn auto_update(
    window: tauri::WebviewWindow,
    expected_version: Version,
    on_progress: Channel<UpdateProgress>,
) -> Result<UpdateOutcome, UpdateError> {
    run_update(window, Some((expected_version, on_progress))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_progress_uses_the_field_names_consumed_by_the_desktop_ui() {
        assert_eq!(
            serde_json::to_value(UpdateProgress::Downloading {
                version: Version::new(0, 1, 8),
                received_bytes: 512,
                total_bytes: 4096,
            })
            .unwrap(),
            serde_json::json!({"kind": "downloading", "version": "0.1.8", "receivedBytes": 512, "totalBytes": 4096})
        );
    }

    struct HttpReply {
        path: &'static str,
        header: Option<&'static str>,
        status: u16,
        response_headers: &'static str,
        body: &'static [u8],
    }

    fn serve_responses(replies: Vec<HttpReply>) -> (String, std::thread::JoinHandle<()>) {
        use std::{net::TcpListener, thread};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                assert_eq!(request.trim_end(), format!("GET {} HTTP/1.1", reply.path));
                let mut matching_header = false;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    matching_header |= reply
                        .header
                        .is_some_and(|header| line.trim_end().eq_ignore_ascii_case(header));
                    if reply.header.is_none() {
                        assert!(!line.to_ascii_lowercase().starts_with("range:"));
                        assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
                    }
                }
                assert_eq!(matching_header, reply.header.is_some());
                let mut response = format!(
                    "HTTP/1.1 {} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                    reply.status,
                    reply.body.len(),
                    reply.response_headers,
                )
                .into_bytes();
                response.extend_from_slice(reply.body);
                stream.write_all(&response).unwrap();
            }
        });
        (format!("http://{address}"), server)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn plugin_download_recovers_from_a_rejected_saved_token() {
        for raw in [false, true] {
            let (api, server) = serve_responses(vec![
                HttpReply {
                    path: "/public-plugin",
                    header: Some("Authorization: Bearer expired-fixture"),
                    status: 401,
                    response_headers: "",
                    body: b"Bad credentials",
                },
                HttpReply {
                    path: "/public-plugin",
                    header: None,
                    status: 200,
                    response_headers: "",
                    body: b"public plugin bytes",
                },
            ]);
            let mut token = Some("expired-fixture".to_owned());
            let bytes = download_github_plugin_resource(
                &format!("{api}/public-plugin"),
                1024,
                &mut token,
                raw,
            )
            .expect("a rejected saved token must not block public plugins");
            assert_eq!(bytes, b"public plugin bytes");
            assert!(token.is_none(), "do not reuse the rejected credential");
            server.join().unwrap();
        }
    }

    #[test]
    fn github_metadata_distinguishes_rate_limits_from_other_http_errors() {
        let path = "/releases/latest";
        for (status, response_headers, body, rate_limited) in [
            (403, "X-RateLimit-Remaining: 0\r\n", b"".as_slice(), true),
            (403, "Retry-After: 60\r\n", b"".as_slice(), true),
            (
                403,
                "X-RateLimit-Remaining: 42\r\n",
                br#"{"message":"You have exceeded a secondary rate limit."}"#.as_slice(),
                true,
            ),
            (
                403,
                "",
                br#"{"message":"API rate limit exceeded for 127.0.0.1."}"#.as_slice(),
                true,
            ),
            (
                403,
                "X-RateLimit-Remaining: 42\r\n",
                br#"{"message":"Resource not accessible."}"#.as_slice(),
                false,
            ),
            (429, "", b"".as_slice(), true),
            (503, "Retry-After: 60\r\n", b"".as_slice(), false),
        ] {
            let stage = tempfile::tempdir().unwrap();
            let destination = stage.path().join("release.json");
            let (api, server) = serve_responses(vec![HttpReply {
                path,
                header: None,
                status,
                response_headers,
                body,
            }]);
            let response = latest_release(&api, &destination, || None, || false);
            let error = match retain_if_shutdown_unconfirmed(response, stage) {
                Err(error) => serde_json::to_value(error).unwrap(),
                Ok(_) => panic!("HTTP {status} was accepted as release metadata"),
            };
            server.join().unwrap();
            if rate_limited {
                assert_eq!(error, serde_json::json!({"githubRateLimitStatus": status}));
            } else {
                assert_eq!(
                    error,
                    format!("GitHub could not check for updates (HTTP {status}).")
                );
            }
        }
    }

    #[test]
    fn selected_release_retries_private_404_for_the_exact_offered_tag() {
        const BARE: &str = "/releases/tags/1.2.4";
        const RELEASE: &[u8] = br#"{"tag_name":"1.2.4","draft":false,"prerelease":false,"assets":[{"id":1,"name":"HoH-linux-x86_64.tar.zst","state":"uploaded","size":256}]}"#;
        let package = package_for("linux", "x86_64").unwrap();
        let actual: Release = serde_json::from_slice(RELEASE).unwrap();
        let offer = UpdateOffer::new(&actual, &Version::new(1, 2, 4), package);
        for private in [false, true] {
            let mut replies = Vec::new();
            if private {
                replies.push(HttpReply {
                    path: BARE,
                    header: None,
                    status: 404,
                    response_headers: "",
                    body: b"",
                });
            }
            replies.push(HttpReply {
                path: BARE,
                header: private.then_some("Authorization: Bearer fixture"),
                status: 200,
                response_headers: "",
                body: RELEASE,
            });
            let (api, server) = serve_responses(replies);
            let root = tempfile::tempdir().unwrap();
            let (release, token) = release_for_version(
                &api,
                &root.path().join("release.json"),
                &offer,
                || {
                    assert!(private, "public tags should not require credentials");
                    Some("fixture".into())
                },
                || false,
            )
            .unwrap();
            assert!(offer.matches(&release.unwrap(), package));
            assert_eq!(token.as_deref(), private.then_some("fixture"));
            server.join().unwrap();
        }
        let mut alias: Release = serde_json::from_slice(RELEASE).unwrap();
        alias.tag_name = "v1.2.4".into();
        assert!(!offer.matches(&alias, package));
        alias.tag_name = "1.2.4".into();
        alias.assets[0].digest = Some("different digest".into());
        assert!(!offer.matches(&alias, package));
    }

    #[test]
    fn download_restarts_once_after_rejected_range_and_preserves_partial_after_server_error() {
        const PATH: &str = "/release.tar.zst";
        const PAYLOAD: &[u8] = b"complete archive";
        for status in [200, 416, 503] {
            let mut replies = vec![HttpReply {
                path: PATH,
                header: Some("Range: bytes=4-"),
                status,
                response_headers: "",
                body: if status == 200 {
                    PAYLOAD
                } else {
                    b"http error"
                },
            }];
            if status != 503 {
                replies.push(HttpReply {
                    path: PATH,
                    header: None,
                    status: 200,
                    response_headers: "",
                    body: PAYLOAD,
                });
            }
            let (api, server) = serve_responses(replies);
            let root = tempfile::tempdir().unwrap();
            let partial = root.path().join("archive.part");
            fs::write(&partial, &PAYLOAD[..4]).unwrap();
            let asset = Asset {
                id: 1,
                name: "archive".into(),
                state: "uploaded".into(),
                size: PAYLOAD.len() as u64,
                digest: Some(format!(
                    "sha256:{}",
                    hoh_protocol::approval::hex(&Sha256::digest(PAYLOAD))
                )),
            };

            let result = download_archive(
                &format!("{api}{PATH}"),
                &partial,
                None,
                &asset,
                None,
                &|_| {},
                || false,
            );
            if status == 503 {
                assert!(
                    matches!(result, Err(StagingError::Failed(message)) if message.contains("HTTP 503"))
                );
                assert_eq!(fs::read(&partial).unwrap(), &PAYLOAD[..4]);
            } else {
                result.unwrap();
                asset.verify(&partial, || false).unwrap();
                assert_eq!(fs::read(&partial).unwrap(), PAYLOAD);
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn archive_download_resumes_a_partial_loopback_response() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
        };

        let payload = b"synthetic release archive with a stable tail".to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let expected = payload.clone();
        let server = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request);
                if attempt == 0 {
                    assert!(!request.lines().any(|line| line.starts_with("Range:")));
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        expected.len()
                    )
                    .unwrap();
                    stream.write_all(&expected[..expected.len() / 2]).unwrap();
                } else {
                    let offset = request
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("Range: bytes=")?
                                .trim()
                                .strip_suffix('-')?
                                .parse::<usize>()
                                .ok()
                        })
                        .expect("resume request includes a byte range");
                    assert_eq!(offset, expected.len() / 2);
                    write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n", expected.len() - offset, offset, expected.len() - 1, expected.len()).unwrap();
                    stream.write_all(&expected[offset..]).unwrap();
                }
            }
        });
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("archive.part");
        let url = format!("http://{address}/release.tar.zst");
        assert!(
            fetch(
                &url,
                &archive,
                None,
                Response::Archive(payload.len() as u64, None),
                false,
                None,
                || false
            )
            .is_err()
        );
        assert_eq!(
            fs::metadata(&archive).unwrap().len(),
            (payload.len() / 2) as u64
        );
        let status = fetch(
            &url,
            &archive,
            None,
            Response::Archive(payload.len() as u64, None),
            true,
            None,
            || false,
        )
        .unwrap_or_else(|_| panic!("the resumed loopback transfer succeeds"));
        assert_eq!(status, 206);
        server.join().unwrap();
        assert_eq!(fs::read(archive).unwrap(), payload);
    }

    #[test]
    fn macos_preview_search_reads_a_release_beyond_the_first_page() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            thread,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for page in 1..=2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request);
                let expected_page = format!("page={page}");
                assert!(
                    request
                        .lines()
                        .next()
                        .unwrap()
                        .contains(expected_page.as_str())
                );
                let releases = if page == 1 {
                    (0..30)
                        .map(|index| {
                            serde_json::json!({
                                "tag_name": format!("v0.1.8-macos-preview.{index}"),
                                "draft": false,
                                "prerelease": true,
                                "assets": [],
                            })
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![serde_json::json!({
                        "tag_name": "v0.1.9-macos-preview.1",
                        "draft": false,
                        "prerelease": true,
                        "assets": [],
                    })]
                };
                let body = serde_json::to_vec(&releases).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let root = tempfile::tempdir().unwrap();
        let releases = fetch_macos_previews(
            &format!("http://{address}"),
            &root.path().join("previews.json"),
            None,
            || false,
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(releases.len(), 31);
        assert_eq!(releases.last().unwrap().tag_name, "v0.1.9-macos-preview.1");
    }

    #[test]
    fn archive_resume_is_bound_to_release_origin_digest_and_length() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("app");
        fs::create_dir(&installed).unwrap();
        let asset = Asset {
            id: 7,
            name: "HoH-linux-x86_64.tar.zst".into(),
            state: "uploaded".into(),
            size: 12,
            digest: Some(format!("sha256:{}", "a".repeat(64))),
        };
        let package = package_for("linux", "x86_64").unwrap();
        let url = "https://github.com/alexandrie-dev/alexandrie-atelier/releases/download/v1/HoH-linux-x86_64.tar.zst";
        let (part, resume) = resume_archive_path(&installed, url, &asset, package).unwrap();
        assert!(!resume);
        fs::write(&part, b"verifieddata").unwrap();
        let (_, resume) = resume_archive_path(&installed, url, &asset, package).unwrap();
        assert!(resume);
        assert_eq!(fs::read(&part).unwrap(), b"verifieddata");

        let changed_url =
            "https://github.com/elsewhere/project/releases/download/v1/HoH-linux-x86_64.tar.zst";
        let (part, resume) = resume_archive_path(&installed, changed_url, &asset, package).unwrap();
        assert!(!resume);
        assert_eq!(fs::metadata(part).unwrap().len(), 0);
        assert!(
            resume_archive_path(&installed, "http://example.test/archive", &asset, package)
                .is_err()
        );
    }

    #[test]
    fn completed_cached_archive_requires_no_additional_download_space() {
        assert_eq!(extract::required_download_bytes(128, 0), 128);
        assert_eq!(extract::required_download_bytes(128, 64), 64);
        assert_eq!(extract::required_download_bytes(128, 128), 0);
        assert_eq!(extract::required_download_bytes(128, 256), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_bundle_inspection_distinguishes_errors_from_extra_entries() {
        let parent = tempfile::tempdir().unwrap();
        let bundle = parent.path().join("app");
        assert_eq!(
            managed_linux_bundle_files(&bundle).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join(".hoh-release"), b"0.0.1").unwrap();
        assert!(managed_linux_bundle_files(&bundle).unwrap().is_some());

        let link = bundle.join("hoh");
        std::os::unix::fs::symlink("external", &link).unwrap();
        assert!(managed_linux_bundle_files(&bundle).unwrap().is_none());
    }

    #[test]
    fn staging_survives_an_unconfirmed_helper_exit() {
        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        let archive = staging.path().join("release.tar.zst");
        fs::write(&archive, b"partial download").unwrap();
        let error = StagingError::ShutdownUnconfirmed("curl did not stop".into());

        assert!(retain_if_shutdown_unconfirmed::<()>(Err(error), staging).is_err());
        assert!(archive.is_file());
    }

    #[test]
    fn release_must_be_stable_and_newer() {
        let installed = Version::new(0, 0, 1);
        let mut release = Release {
            tag_name: "v0.0.2".into(),
            draft: false,
            prerelease: false,
            assets: Vec::new(),
        };
        assert_eq!(
            available_version(&release, &installed).unwrap(),
            Some(Version::new(0, 0, 2))
        );
        release.prerelease = true;
        assert_eq!(available_version(&release, &installed).unwrap(), None);
        release.prerelease = false;
        for tag in ["v0.0.0", "v0.0.1", "v0.0.1+rebuilt", "v0.0.3-beta.1"] {
            release.tag_name = tag.into();
            assert_eq!(available_version(&release, &installed).unwrap(), None);
        }
    }

    #[test]
    fn stable_release_check_distinguishes_invalid_metadata_from_no_upgrade() {
        let installed = Version::parse("1.2.3+local").unwrap();
        let release = |tag: &str, draft, prerelease| Release {
            tag_name: tag.into(),
            draft,
            prerelease,
            assets: Vec::new(),
        };
        for (tag, draft, prerelease) in [
            ("v1.2", false, false),
            ("stable", false, false),
            ("v1.2.03", false, false),
        ] {
            let error =
                available_version(&release(tag, draft, prerelease), &installed).unwrap_err();
            assert!(error.contains("semantic version"), "{tag}: {error}");
        }
        for (tag, draft, prerelease) in [
            ("v1.2.3+repackaged", false, false),
            ("v1.2.2", false, false),
            ("v1.2.4", true, false),
            ("v1.2.4", false, true),
        ] {
            assert_eq!(
                available_version(&release(tag, draft, prerelease), &installed).unwrap(),
                None,
                "{tag}, draft={draft}, prerelease={prerelease}"
            );
        }
        assert_eq!(
            available_version(&release("1.2.4", false, false), &installed).unwrap(),
            Some(Version::new(1, 2, 4))
        );
    }

    #[test]
    fn latest_release_refuses_non_success_statuses_even_with_release_metadata() {
        let stage = tempfile::tempdir().unwrap();
        let path = stage.path().join("release.json");
        let release = br#"{"tag_name":"v1.2.4","draft":false,"prerelease":false,"assets":[]}"#;
        fs::write(&path, release).unwrap();
        for (status, diagnostic) in [
            (401, "GitHub Releases is unavailable"),
            (403, "HTTP 403"),
            (404, "GitHub Releases is unavailable"),
            (429, "HTTP 429"),
            (500, "HTTP 500"),
        ] {
            let Err(error) = read_latest_release_response(status, &path) else {
                panic!("HTTP {status} was accepted as release metadata");
            };
            let StagingError::Failed(message) = error else {
                panic!("HTTP {status} did not return a regular update error");
            };
            assert!(message.contains(diagnostic), "HTTP {status}: {message}");
            assert_eq!(fs::read(&path).unwrap(), release);
        }

        fs::write(&path, br#"{"message":"API rate limit exceeded"}"#).unwrap();
        let Err(StagingError::Failed(error)) = read_latest_release_response(200, &path) else {
            panic!("an error envelope was accepted as release metadata");
        };
        assert_eq!(error, "GitHub returned unreadable release metadata.");
        fs::write(&path, release).unwrap();
        let Ok(recovered) = read_latest_release_response(200, &path) else {
            panic!("valid release metadata was rejected on retry");
        };
        assert_eq!(recovered.tag_name, "v1.2.4");
    }

    #[test]
    fn download_space_check_distinguishes_capacity_from_an_unavailable_stage() {
        let fixture = tempfile::tempdir().unwrap();
        let stage = fixture.path().join("stage");
        fs::create_dir(&stage).unwrap();
        let old = fixture.path().join("installed-version");
        fs::write(&old, b"1.2.3").unwrap();
        assert!(extract::check_download_space(&stage, 0).is_ok());
        let insufficient = extract::check_download_space(&stage, u64::MAX).unwrap_err();
        assert!(
            insufficient.contains("not enough disk space"),
            "{insufficient}"
        );
        let missing =
            extract::check_download_space(&fixture.path().join("missing"), 0).unwrap_err();
        assert!(missing.contains("Could not check space"), "{missing}");
        assert_eq!(fs::read(&old).unwrap(), b"1.2.3");
        assert!(fs::read_dir(stage).unwrap().next().is_none());
    }

    fn release_with_package(tag: &str, package: Package, prerelease: bool) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease,
            assets: vec![Asset {
                id: 1,
                name: package.asset_name(),
                state: "uploaded".into(),
                size: 256,
                digest: Some(format!("sha256:{}", "a".repeat(64))),
            }],
        }
    }

    #[test]
    fn selected_release_must_still_be_newer_and_on_the_installed_channel() {
        let stable = Version::new(1, 2, 3);
        let preview = Version::parse("1.2.3-macos-preview.1").unwrap();
        let mac = package_for("macos", "aarch64").unwrap();
        let linux = package_for("linux", "x86_64").unwrap();
        for (tag, prerelease, draft, package, installed_preview, allowed) in [
            ("1.2.4", false, false, linux, None, true),
            ("1.2.2", false, false, linux, None, false),
            ("1.2.3", false, false, linux, None, false),
            ("1.2.4", false, true, linux, None, false),
            ("1.2.4", true, false, linux, None, false),
            ("1.2.4-beta", false, false, linux, None, false),
            ("1.2.4-macos-preview.1", true, false, mac, None, false),
            (
                "1.2.3-macos-preview.2",
                true,
                false,
                mac,
                Some(&preview),
                true,
            ),
            ("1.2.3", false, false, mac, Some(&preview), true),
            ("1.2.4-beta", true, false, mac, Some(&preview), false),
        ] {
            let mut release = release_with_package(tag, package, prerelease);
            release.draft = draft;
            let expected = Version::parse(tag).unwrap();
            assert_eq!(
                validate_selected_release(&release, &expected, package, &stable, installed_preview)
                    .is_ok(),
                allowed,
                "{tag}, draft={draft}, prerelease={prerelease}"
            );
        }
        let release = release_with_package("v1.2.4", linux, false);
        assert!(
            validate_selected_release(&release, &Version::new(1, 2, 5), linux, &stable, None)
                .is_err()
        );
    }

    #[test]
    fn selects_the_newest_usable_macos_preview_with_its_package() {
        let mac = package_for("macos", "aarch64").unwrap();
        let preview = |tag: &str| release_with_package(tag, mac, true);
        let mut draft = preview("v0.2.0-macos-preview");
        draft.draft = true;
        let mut wrong_platform = preview("v0.2.1-macos-preview");
        wrong_platform.assets[0].name = "HoH-linux-x86_64.tar.zst".into();
        let mut incomplete = preview("v0.2.2-macos-preview");
        incomplete.assets[0].state = "starter".into();
        let mut unchecked = preview("v0.2.3-macos-preview");
        unchecked.assets[0].digest = None;
        let mut stable = preview("v0.2.4-macos-preview");
        stable.prerelease = false;
        let mut oversized = preview("v0.2.5-macos-preview");
        oversized.assets[0].size = MAX_ASSET_SIZE + 1;
        let mut newest = preview("v0.1.1-macos-preview.10");
        newest.assets[0].id = 10;
        let releases = vec![
            preview("v0.1.1-macos-preview.2"),
            preview("v0.1.1-macos-preview"),
            newest,
            draft,
            wrong_platform,
            incomplete,
            unchecked,
            stable,
            oversized,
            preview("v0.2.5-beta.1"),
            preview("v0.2.6-macos-preview.extra"),
            preview("v0.2.7-macos-preview+rebuilt"),
        ];
        let installed = Version::parse("0.1.1-macos-preview.2").unwrap();
        let (release, version) = select_macos_preview(releases, mac, &installed).unwrap();
        assert_eq!(version, Version::parse("0.1.1-macos-preview.10").unwrap());
        assert_eq!(release.tag_name, "v0.1.1-macos-preview.10");
        assert_eq!(release.asset(mac).unwrap().id, 10);
    }

    #[test]
    fn installed_preview_can_install_a_new_revision_or_move_to_stable() {
        let mac = package_for("macos", "aarch64").unwrap();
        let linux = package_for("linux", "x86_64").unwrap();
        let base = Version::new(0, 1, 2);
        let installed = Version::parse("0.1.2-macos-preview.1").unwrap();
        let next = Version::parse("0.1.2-macos-preview.2").unwrap();
        let previews = || {
            Ok(vec![release_with_package(
                "v0.1.2-macos-preview.2",
                mac,
                true,
            )])
        };
        for stable in [
            None,
            Some(release_with_package("v0.1.1", mac, false)),
            Some(release_with_package("v0.1.2", linux, false)),
        ] {
            assert!(matches!(
                select_update(stable, mac, &base, Some(&installed), previews).unwrap(),
                UpdateSelection::Installable(release, version)
                    if release.tag_name == "v0.1.2-macos-preview.2" && version == next
            ));
        }
        let stable = Some(release_with_package("v0.1.2", mac, false));
        assert!(matches!(
            select_update(stable, mac, &base, Some(&installed), || {
                panic!("a compatible stable update takes priority")
            })
            .unwrap(),
            UpdateSelection::Installable(release, version)
                if release.tag_name == "v0.1.2" && version == base
        ));
        let linux_only = Some(release_with_package("v0.1.3", linux, false));
        for stable in [None, linux_only] {
            assert!(matches!(
                select_update(stable, mac, &base, Some(&next), previews).unwrap(),
                UpdateSelection::Status(UpdateOutcome::UpToDate)
            ));
        }
    }

    #[test]
    fn other_installations_stay_on_the_stable_feed_for_in_app_updates() {
        let mac = package_for("macos", "aarch64").unwrap();
        let linux = package_for("linux", "x86_64").unwrap();
        let installed = Version::new(0, 1, 1);
        let stable = || Some(release_with_package("v0.1.2", linux, false));
        for tag in ["v0.1.2-macos-preview.2", "0.1.2-macos-preview.2"] {
            let selection = select_update(stable(), mac, &installed, None, || {
                Ok(vec![release_with_package(tag, mac, true)])
            })
            .unwrap();
            let UpdateSelection::PreviewAvailable(release, version) = selection else {
                panic!("a markerless macOS installation must open the selected Preview manually");
            };
            let offer = UpdateOffer::new(&release, &version, mac);
            let repo = "atelier-test/releases";
            let url = update_releases_url(repo, Some(version.clone()), None, |requested| {
                assert_eq!(requested, &version);
                Some(offer)
            })
            .unwrap();
            assert_eq!(url, format!("https://github.com/{repo}/releases/tag/{tag}"));
            assert_eq!(
                serde_json::to_value(UpdateOutcome::MacosPreviewAvailable(version)).unwrap(),
                serde_json::json!({"kind": "macosPreviewAvailable", "version": "0.1.2-macos-preview.2"}),
            );
        }
        assert!(matches!(
            select_update(stable(), linux, &installed, None, || {
                panic!("Linux must not check macOS previews")
            })
            .unwrap(),
            UpdateSelection::Installable(_, version) if version == Version::new(0, 1, 2)
        ));
        assert!(matches!(
            select_update(None, linux, &installed, None, || {
                panic!("Linux must not check macOS previews")
            })
            .unwrap(),
            UpdateSelection::Status(UpdateOutcome::NoRelease)
        ));
    }

    #[test]
    fn selects_the_newest_usable_macos_preview_for_manual_installation() {
        let mac = package_for("macos", "aarch64").unwrap();
        let releases = || {
            vec![
                release_with_package("v0.1.1-macos-preview.2", mac, true),
                release_with_package("v0.1.1-macos-preview", mac, true),
            ]
        };
        let expected = serde_json::json!({"kind": "macosPreviewAvailable", "version": "0.1.1-macos-preview.2"});
        for installed in ["0.1.0", "0.1.1-macos-preview"] {
            let installed = Version::parse(installed).unwrap();
            let (_, version) = select_macos_preview(releases(), mac, &installed).unwrap();
            assert_eq!(
                serde_json::to_value(UpdateOutcome::MacosPreviewAvailable(version)).unwrap(),
                expected
            );
        }
        assert!(select_macos_preview(releases(), mac, &Version::new(0, 1, 1)).is_none());
    }

    #[test]
    fn macos_preview_uses_numeric_revision_order_in_unsorted_release_data() {
        let mac = package_for("macos", "aarch64").unwrap();
        let preview = |tag: &str| release_with_package(tag, mac, true);
        let releases = || {
            let mut missing_target = preview("v0.1.1-macos-preview.22");
            missing_target.assets[0].name = "HoH-linux-x86_64.tar.zst".into();
            vec![
                preview("v0.1.1-macos-preview.9"),
                preview("v0.1.1-beta.99"),
                preview("v0.1.1-macos-preview.10"),
                missing_target,
                preview("v0.1.1-macos-preview.2"),
            ]
        };
        let newest = Version::parse("0.1.1-macos-preview.10").unwrap();
        let older = Version::parse("0.1.1-macos-preview.2").unwrap();
        let mut reversed = releases();
        reversed.reverse();
        for candidates in [releases(), reversed] {
            let (_, version) = select_macos_preview(candidates, mac, &older).unwrap();
            assert_eq!(version, newest);
        }
        assert!(select_macos_preview(releases(), mac, &newest).is_none());
    }

    #[test]
    fn duplicate_preview_versions_only_count_with_a_usable_target_asset() {
        let mac = package_for("macos", "aarch64").unwrap();
        let linux = package_for("linux", "x86_64").unwrap();
        let tag = "v0.2.0-macos-preview.2";
        let invalid = || {
            let mut no_digest = release_with_package("v0.2.0-macos-preview.3", mac, true);
            no_digest.assets[0].digest = None;
            vec![release_with_package(tag, linux, true), no_digest]
        };
        let candidates = || {
            let mut releases = invalid();
            let mut matching = release_with_package(tag, mac, true);
            matching.assets[0].id = 2;
            releases.push(matching);
            releases.push(release_with_package("v0.2.0-macos-preview.1", mac, true));
            releases
        };
        let installed = Version::parse("0.2.0-macos-preview.1").unwrap();
        let selected = Version::parse("0.2.0-macos-preview.2").unwrap();
        assert!(select_macos_preview(invalid(), mac, &installed).is_none());
        let (release, version) = select_macos_preview(candidates(), mac, &installed).unwrap();
        assert_eq!(version, selected);
        assert_eq!(release.asset(mac).unwrap().id, 2);
        assert!(select_macos_preview(candidates(), mac, &selected).is_none());
    }

    #[test]
    fn installed_preview_revision_comes_from_the_bundle_with_matching_base_version() {
        let bundle = tempfile::tempdir().unwrap();
        let marker = bundle.path().join(MACOS_PREVIEW_MARKER);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let base = Version::new(0, 1, 1);
        assert_eq!(installed_macos_preview(bundle.path(), &base), None);
        fs::write(&marker, "0.1.1-macos-preview.2\n").unwrap();
        assert_eq!(
            installed_macos_preview(bundle.path(), &base),
            Some(Version::parse("0.1.1-macos-preview.2").unwrap())
        );
        for invalid in [
            "0.1.0-macos-preview.2",
            "0.1.1-beta",
            "0.1.1",
            "0.1.1-macos-preview.02",
        ] {
            fs::write(&marker, invalid).unwrap();
            assert_eq!(installed_macos_preview(bundle.path(), &base), None);
        }
    }

    #[test]
    fn release_must_have_the_completed_asset_for_the_current_target() {
        let release: Release = serde_json::from_value(serde_json::json!({
            "tag_name": "v0.2.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "id": 1, "name": "HoH-linux-x86_64.tar.zst", "state": "uploaded", "size": 12 },
                { "id": 2, "name": "HoH-linux-aarch64.tar.zst", "state": "starter", "size": 0 },
                { "id": 3, "name": "HoH-macos-arm64.zip", "state": "uploaded", "size": 12 },
            ],
        }))
        .unwrap();
        assert_eq!(
            release
                .asset(package_for("linux", "x86_64").unwrap())
                .unwrap()
                .id,
            1
        );
        assert!(
            release
                .asset(package_for("linux", "aarch64").unwrap())
                .is_none()
        );
        assert_eq!(
            release
                .asset(package_for("macos", "aarch64").unwrap())
                .unwrap()
                .id,
            3
        );
        assert!(package_for("macos", "x86_64").is_none());
    }

    #[test]
    fn checksum_detects_a_same_size_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("package");
        let bytes = b"original";
        let asset = Asset {
            id: 1,
            name: "package".into(),
            state: "uploaded".into(),
            size: bytes.len() as u64,
            digest: Some(format!(
                "sha256:{}",
                hoh_protocol::approval::hex(&Sha256::digest(bytes))
            )),
        };
        fs::write(&file, bytes).unwrap();
        assert!(asset.verify(&file, || false).is_ok());
        fs::write(&file, b"modified").unwrap();
        assert!(asset.verify(&file, || false).is_err());
    }

    #[test]
    fn rejected_staged_asset_is_cleaned_and_a_verified_retry_leaves_installation_intact() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("installed-version");
        fs::write(&installed, b"0.1.0").unwrap();
        let archive = b"expected release bytes";
        let asset = Asset {
            id: 1,
            name: "release.tar.zst".into(),
            state: "uploaded".into(),
            size: archive.len() as u64,
            digest: Some(format!(
                "sha256:{}",
                hoh_protocol::approval::hex(&Sha256::digest(archive))
            )),
        };
        let attempt = |bytes: &[u8]| {
            let dir = tempfile::tempdir_in(root.path()).unwrap();
            let path = dir.path().join(&asset.name);
            fs::write(&path, bytes).unwrap();
            let checked = asset
                .verify(&path, || false)
                .map(|()| path.clone())
                .map_err(StagingError::from);
            (path, retain_if_shutdown_unconfirmed(checked, dir))
        };
        for invalid in [b"short transfer".as_slice(), b"changed release bytes"] {
            let (rejected, result) = attempt(invalid);
            assert!(result.is_err());
            assert!(!rejected.parent().unwrap().exists());
            assert_eq!(fs::read(&installed).unwrap(), b"0.1.0");
        }

        let (retried, result) = attempt(archive);
        let (verified, hold) = result.unwrap();
        assert_eq!(verified, retried);
        assert_eq!(fs::read(&verified).unwrap(), archive);
        assert_eq!(fs::read(&installed).unwrap(), b"0.1.0");
        drop(hold);
        assert!(!verified.exists());
    }

    fn write_bundle_layout(bundle: &Path, package: Package) {
        let marker = bundle.join(package.version_file);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, b"0.0.1\n").unwrap();
        let bin = bundle.join(package.binary_dir);
        fs::create_dir_all(&bin).unwrap();
        for program in ["hoh-desktop", "hoh"] {
            let path = bin.join(program);
            fs::write(&path, b"executable").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn staged_linux_bundle_accepts_additional_release_files() {
        let directory = tempfile::tempdir().unwrap();
        let package = package_for("linux", "x86_64").unwrap();
        let bundle = directory.path().join(package.install_dir);
        write_bundle_layout(&bundle, package);
        fs::write(bundle.join("README.md"), b"release notes").unwrap();

        assert!(validate_bundle(&bundle, package, &Version::new(0, 0, 1), || false).is_ok());
    }

    #[test]
    fn staged_linux_bundle_rejects_a_symlinked_package_directory() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let unpacked = directory.path().join("unpacked");
        let outside = directory.path().join("outside");
        let package = package_for("linux", "x86_64").unwrap();
        let bundle = outside.join(package.install_dir);
        write_bundle_layout(&bundle, package);
        assert!(validate_bundle_layout(&bundle, package, &Version::new(0, 0, 1)).is_ok());
        fs::create_dir(&unpacked).unwrap();
        symlink(&outside, unpacked.join(package.name)).unwrap();

        assert_eq!(
            package.staged_in(&unpacked).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn staged_macos_bundle_must_match_the_selected_preview_revision() {
        let directory = tempfile::tempdir().unwrap();
        let package = package_for("macos", "aarch64").unwrap();
        let bundle = directory.path().join("Atelier.app");
        let base = Version::new(0, 0, 1);
        let selected = Version::parse("0.0.1-macos-preview.10").unwrap();
        write_bundle_layout(&bundle, package);
        assert!(validate_bundle_layout(&bundle, package, &selected).is_err());

        let marker = bundle.join(MACOS_PREVIEW_MARKER);
        fs::write(&marker, "0.0.1-macos-preview.9\n").unwrap();
        assert!(validate_bundle_layout(&bundle, package, &selected).is_err());

        fs::write(&marker, format!("{selected}\n")).unwrap();
        assert!(validate_bundle_layout(&bundle, package, &selected).is_ok());
        assert!(validate_bundle_layout(&bundle, package, &base).is_err());

        fs::write(bundle.join(package.version_file), "0.0.2\n").unwrap();
        assert!(validate_bundle_layout(&bundle, package, &selected).is_err());
    }

    #[test]
    fn staged_macos_bundle_rejects_symlinked_contents_and_subdirectories() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let unpacked = directory.path().join("unpacked");
        let package = package_for("macos", "aarch64").unwrap();
        let bundle = unpacked.join("Atelier.app");
        let version = Version::new(0, 0, 1);
        write_bundle_layout(&bundle, package);
        assert_eq!(package.staged_in(&unpacked).unwrap(), bundle);
        assert!(validate_bundle_layout(&bundle, package, &version).is_ok());

        let outside = directory.path().join("outside");
        for name in ["Contents", "Contents/MacOS", "Contents/Resources"] {
            let path = bundle.join(name);
            fs::rename(&path, &outside).unwrap();
            symlink(&outside, &path).unwrap();
            assert_eq!(
                validate_bundle_layout(&bundle, package, &version)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            fs::remove_file(&path).unwrap();
            fs::rename(&outside, &path).unwrap();
        }

        let legacy = unpacked.join(package.install_dir);
        fs::rename(&bundle, &legacy).unwrap();
        assert_eq!(package.staged_in(&unpacked).unwrap(), legacy);
        symlink(&legacy, &bundle).unwrap();
        assert_eq!(
            package.staged_in(&unpacked).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn swap_replaces_app_and_engine_together() {
        let directory = tempfile::tempdir().unwrap();
        let installed = directory.path().join("installed");
        let staged = directory.path().join("staged");
        fs::create_dir(&installed).unwrap();
        fs::create_dir(&staged).unwrap();
        for program in ["hoh-desktop", "hoh"] {
            fs::write(installed.join(program), b"old").unwrap();
            fs::write(staged.join(program), b"new").unwrap();
        }
        swap_directories(&installed, &staged).unwrap();
        for program in ["hoh-desktop", "hoh"] {
            assert_eq!(fs::read(installed.join(program)).unwrap(), b"new");
            assert_eq!(fs::read(staged.join(program)).unwrap(), b"old");
        }
    }
}
