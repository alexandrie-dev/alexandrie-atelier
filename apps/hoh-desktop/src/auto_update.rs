mod candidate;
mod extract;
mod install;
mod instance;
mod recovery;
pub use install::{Installation, report_helper_error};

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
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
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

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum UpdateOutcome {
    UnsupportedInstall,
    NoRelease,
    UpToDate,
    RolledBack {
        version: Version,
        #[serde(skip_serializing_if = "String::is_empty")]
        details: String,
    },
    NoCompatiblePackage {
        version: Version,
        tag: String,
    },
    Available {
        version: Version,
        tag: String,
    },
    ManualUpdateAvailable {
        version: Version,
        tag: String,
    },
    MacosPreviewAvailable {
        version: Version,
    },
    Restarting {
        version: Version,
    },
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
            if !asset.is_usable() {
                return None;
            }
            let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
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
    Status(UpdateOutcome),
}

fn select_update(
    release: Option<Release>,
    package: Package,
    installed: &Version,
    installed_preview: Option<&Version>,
    macos_previews: impl FnOnce() -> Result<Vec<Release>, String>,
) -> Result<UpdateSelection, String> {
    let current = installed_preview.unwrap_or(installed);
    let fallback = if let Some(release) = release {
        match (
            release.asset(package),
            available_version(&release, current)?,
        ) {
            (Some(asset), Some(version)) => {
                if installed_preview.is_some()
                    && !asset.is_usable()
                    && let Some((preview, version)) =
                        select_macos_preview(macos_previews()?, package, current)
                {
                    return Ok(UpdateSelection::Installable(preview, version));
                }
                return Ok(UpdateSelection::Installable(release, version));
            }
            (Some(_), None) if installed_preview.is_none() => {
                return Ok(UpdateSelection::Status(UpdateOutcome::UpToDate));
            }
            (None, Some(version)) if installed_preview.is_none() => {
                UpdateOutcome::NoCompatiblePackage {
                    version,
                    tag: release.tag_name,
                }
            }
            _ => UpdateOutcome::UpToDate,
        }
    } else if installed_preview.is_some() {
        UpdateOutcome::UpToDate
    } else {
        UpdateOutcome::NoRelease
    };
    if package.extension != "zip" {
        return Ok(UpdateSelection::Status(fallback));
    }
    let Some((release, version)) = select_macos_preview(macos_previews()?, package, current) else {
        return Ok(UpdateSelection::Status(fallback));
    };
    if installed_preview.is_none() {
        return Ok(UpdateSelection::Status(
            UpdateOutcome::MacosPreviewAvailable { version },
        ));
    }
    Ok(UpdateSelection::Installable(release, version))
}

enum Response<'a> {
    Metadata,
    Archive(u64, &'a File),
    #[cfg(target_os = "linux")]
    PluginFile(u64),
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
    RangeRejected,
    Failed(String),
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

fn retain_if_shutdown_unconfirmed<T>(
    result: Result<T, StagingError>,
    staging: tempfile::TempDir,
) -> Result<(T, tempfile::TempDir), String> {
    match result {
        Ok(value) => Ok((value, staging)),
        Err(StagingError::RangeRejected) => {
            Err("The server could not resume the update download.".into())
        }
        Err(StagingError::Failed(error)) => Err(error),
        Err(StagingError::ShutdownUnconfirmed(error)) => {
            let retained = staging.keep();
            Err(format!(
                "{error} Staging was retained at {}.",
                retained.display()
            ))
        }
    }
}

fn download_directory(installed: &Path, uid: libc::uid_t) -> io::Result<PathBuf> {
    let legacy = recovery::sibling_path(installed, "-download")?;
    match legacy.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && metadata.uid() == uid => Ok(legacy),
        Ok(_) => recovery::sibling_path(installed, &format!("-download-{uid}")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            recovery::sibling_path(installed, &format!("-download-{uid}"))
        }
        Err(error) => Err(error),
    }
}

fn clear_download_cache(partial: &Path) -> io::Result<()> {
    let directory = partial.parent().ok_or(io::ErrorKind::InvalidInput)?;
    for file in [partial, &directory.join("manifest.json")] {
        match fs::remove_file(file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    match fs::remove_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        result => result,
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
    let uid = unsafe { libc::geteuid() };
    let directory = download_directory(installed, uid)
        .map_err(|error| format!("Could not prepare update recovery ({error})."))?;
    match directory.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && metadata.uid() == uid => {
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("Could not secure the update download ({error})."))?;
        }
        Ok(_) => {
            return Err(
                "The update download location must be a directory owned by this user.".into(),
            );
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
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
        Response::Metadata => ("application/vnd.github+json", Some(20), 2 * 1024 * 1024),
        Response::Archive(size, gate) => {
            // A downloader can outlive the desktop. Keep the installation gate locked
            // until that process can no longer modify the partial archive.
            instance::inherit_fd(&mut command, gate)
                .map_err(|error| format!("Could not guard the update download ({error})."))?;
            ("application/octet-stream", None, size)
        }
        #[cfg(target_os = "linux")]
        Response::PluginFile(size) => ("application/vnd.github.raw+json", Some(20), size),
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
    if token.is_some() {
        // Send the credential over stdin. curl drops Authorization on cross-host redirects.
        command.args(["--header", "@-"]).stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    #[cfg(target_os = "linux")]
    let follow_redirects = !matches!(response, Response::PluginFile(_));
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
    if matches!(response, Response::Archive(..)) {
        // Never save an HTTP error page as the prefix of a resumable archive.
        command.arg("--fail");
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
    if resume && status.code() == Some(33) {
        return Err(StagingError::RangeRejected);
    }
    // With --fail, curl exits 22 for HTTP errors but still writes the status to stdout.
    let http_error = matches!(response, Response::Archive(..)) && status.code() == Some(22);
    if (!status.success() && !http_error) || header.is_some_and(|result| result.is_err()) {
        return Err("Could not download from GitHub. Check your connection and try again.".into());
    }
    if fs::metadata(destination).map_or(true, |file| file.len() > limit) {
        return Err("The GitHub response was missing or exceeded the download limit.".into());
    }
    let mut bytes = String::new();
    child
        .stdout
        .take()
        .expect("curl stdout is piped")
        .read_to_string(&mut bytes)
        .map_err(|error| format!("Could not read the GitHub response status ({error})."))?;
    bytes
        .parse()
        .map_err(|_| "Could not read the GitHub response status.".into())
}

fn download_archive(
    url: &str,
    partial: &Path,
    gate: &File,
    token: Option<&str>,
    size: u64,
    resume: bool,
    progress: &dyn Fn(u64),
    cancelled: impl Fn() -> bool + Copy,
) -> Result<(), StagingError> {
    let request = |resume| {
        fetch(
            url,
            partial,
            token,
            Response::Archive(size, gate),
            resume,
            Some(progress),
            cancelled,
        )
    };
    let http_error = |status| format!("GitHub could not serve the update package (HTTP {status}).");
    if resume {
        match request(true) {
            Ok(206) => return Ok(()),
            Ok(200 | 416) | Err(StagingError::RangeRejected) => {
                if cancelled() {
                    return Err("The update was cancelled.".into());
                }
                OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(partial)
                    .map_err(|error| format!("Could not restart the update download ({error})."))?;
            }
            Ok(status) => return Err(http_error(status).into()),
            Err(error) => return Err(error),
        }
    }
    match request(false)? {
        200 => Ok(()),
        status => Err(http_error(status).into()),
    }
}

fn github_token(cancelled: impl Fn() -> bool) -> Option<String> {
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
    let staging = tempfile::tempdir().map_err(|_| "Could not prepare the plugin download.")?;
    let destination = staging.path().join("download");
    let mut result = fetch(
        url,
        &destination,
        token.as_deref(),
        Response::PluginFile(limit),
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
                Response::PluginFile(limit),
                false,
                None,
                || false,
            );
        }
    }
    let (status, _staging) = retain_if_shutdown_unconfirmed(result, staging)?;
    match status {
        200 => fs::read(destination).map_err(|_| "Could not read the downloaded plugin file.".into()),
        401 | 403 | 404 => Err(
            "GitHub could not provide this plugin. For the private catalog, run gh auth login with an account that has access to alexandrie-dev/ah-plugins."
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
    cancelled: impl Fn() -> bool + Copy,
) -> Result<(Option<Release>, Option<String>), StagingError> {
    let url = format!("{api}/releases/latest");
    let mut token = None;
    let mut status = fetch(
        &url,
        destination,
        None,
        Response::Metadata,
        false,
        None,
        cancelled,
    )?;
    if status == 404
        && fetch(
            api,
            destination,
            None,
            Response::Metadata,
            false,
            None,
            cancelled,
        )? == 200
    {
        return Ok((None, None));
    }
    if matches!(status, 401 | 403 | 404) {
        token = github_token(cancelled);
        if cancelled() {
            return Err("The update check was cancelled.".into());
        }
        if let Some(token) = token.as_deref() {
            status = fetch(
                &url,
                destination,
                Some(token),
                Response::Metadata,
                false,
                None,
                cancelled,
            )?;
        }
    }
    if status == 404
        && token.is_some()
        && fetch(
            api,
            destination,
            token.as_deref(),
            Response::Metadata,
            false,
            None,
            cancelled,
        )? == 200
    {
        return Ok((None, token));
    }
    let release = read_latest_release_response(status, destination)?;
    Ok((Some(release), token))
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

struct SelectedRelease {
    version: Version,
    tag: Option<String>,
}

fn tag_matches_version(tag: &str, version: &Version) -> bool {
    tag.strip_prefix('v').unwrap_or(tag) == version.to_string()
}

fn release_for_version(
    api: &str,
    destination: &Path,
    selected: &SelectedRelease,
    cancelled: impl Fn() -> bool + Copy,
    get_token: impl FnOnce() -> Option<String>,
) -> Result<(Option<Release>, Option<String>), StagingError> {
    let mut get_token = Some(get_token);
    let mut token: Option<String> = None;
    let expected = &selected.version;
    let tags = match &selected.tag {
        Some(tag) if tag_matches_version(tag, expected) => vec![tag.clone()],
        Some(_) => return Err("Invalid release tag.".into()),
        None => {
            let mut tags = vec![format!("v{expected}")];
            if expected.pre.is_empty() {
                tags.push(expected.to_string());
            }
            tags
        }
    };
    for tag in tags {
        let url = format!("{api}/releases/tags/{tag}");
        let request = |token: Option<&str>| {
            fetch(
                &url,
                destination,
                token,
                Response::Metadata,
                false,
                None,
                cancelled,
            )
        };
        let mut status = request(token.as_deref())?;
        if matches!(status, 401 | 403 | 404)
            && let Some(authenticate) = get_token.take()
        {
            token = authenticate();
            if cancelled() {
                return Err("The update check was cancelled.".into());
            }
            if token.is_some() {
                status = request(token.as_deref())?;
            }
        }
        if status == 404 {
            continue;
        }
        if status != 200 {
            return Err(
                format!("GitHub could not load Atelier {expected} (HTTP {status}).").into(),
            );
        }
        let json = fs::read(destination)
            .map_err(|error| format!("Could not read the selected Atelier release ({error})."))?;
        let release: Release = serde_json::from_slice(&json)
            .map_err(|_| "GitHub returned unreadable metadata for the selected Atelier release.")?;
        if release.tag_name != tag {
            return Err("GitHub returned a different tag than the selected release.".into());
        }
        return Ok((Some(release), token));
    }
    Ok((None, token))
}

fn select_pinned_update(
    release: Option<Release>,
    expected: &Version,
    package: Package,
    installed: &Version,
    installed_preview: Option<&Version>,
) -> Result<UpdateSelection, String> {
    let release = release.ok_or_else(|| {
        format!("The selected Atelier {expected} release is no longer available.")
    })?;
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
    if release.asset(package).is_none() {
        return Err(format!(
            "Atelier {expected} has no package for this system."
        ));
    }
    // Reapply discovery policy to this tag, even if a different release is now Latest.
    let (stable, previews) = if release.prerelease {
        (None, vec![release])
    } else {
        (Some(release), Vec::new())
    };
    match select_update(stable, package, installed, installed_preview, || {
        Ok(previews)
    })? {
        selection @ UpdateSelection::Installable(..) => Ok(selection),
        UpdateSelection::Status(_) => Err(format!(
            "Atelier {expected} is no longer an eligible update for this installation."
        )),
    }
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
        let status = fetch(
            &url,
            destination,
            token,
            Response::Metadata,
            false,
            None,
            &cancelled,
        )?;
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
    fn is_usable(&self) -> bool {
        (1..=MAX_ASSET_SIZE).contains(&self.size) && self.checksum().is_ok()
    }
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
        match read_install_metadata(&bundle.join(MACOS_PREVIEW_MARKER)) {
            Ok(marker) if is_macos_preview(version) && marker.trim() == version.to_string() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound && version.pre.is_empty() => {}
            _ => return Err(io::ErrorKind::InvalidData.into()),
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
    progress: Option<(SelectedRelease, impl Fn(UpdateProgress))>,
) -> Result<UpdateOutcome, String> {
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
    let selected = progress.as_ref().map(|(selected, _)| selected);
    let release_result = match selected {
        Some(selected) => release_for_version(
            &api,
            &metadata.path().join("release.json"),
            selected,
            cancelled,
            || github_token(cancelled),
        ),
        None => latest_release(&api, &metadata.path().join("release.json"), cancelled),
    };
    let release = release_result;
    let ((release, token), metadata) = retain_if_shutdown_unconfirmed(release, metadata)?;
    let selection = if let Some(selected) = selected {
        select_pinned_update(
            release,
            &selected.version,
            package,
            installed_version,
            preview.as_ref(),
        )?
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
        UpdateSelection::Status(status) => return Ok(status),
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
        return Ok(UpdateOutcome::ManualUpdateAvailable {
            version,
            tag: release.tag_name,
        });
    }
    if asset.size == 0 || asset.size > MAX_ASSET_SIZE {
        return Err("The update package has an unexpected size.".into());
    }
    asset.checksum()?;
    let parent = installed
        .parent()
        .ok_or("Could not locate the HoH installation.")?;
    if recovery::Recovery::check_exchange_permissions(installed, None).is_err()
        || install::publish_recovery_launcher(installed, package).is_err()
    {
        return Ok(UpdateOutcome::ManualUpdateAvailable {
            version,
            tag: release.tag_name,
        });
    }
    let Some((_, progress)) = progress else {
        return Ok(UpdateOutcome::Available {
            version,
            tag: release.tag_name,
        });
    };
    extract::check_update_dependencies()?;

    let gate = install::update_gate(installed).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            "Another Atelier process is applying an update.".to_owned()
        } else {
            format!("Could not lock the installation for updating ({error}).")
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
    let (partial, resume) = resume_archive_path(installed, &url, asset, package)?;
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
    let archive = partial.clone();
    let staging = if received_bytes == asset.size {
        staging
    } else {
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
            &gate,
            token.as_deref(),
            asset.size,
            resume,
            &report_progress,
            cancelled,
        );
        let ((), staging) = retain_if_shutdown_unconfirmed(download, staging)?;
        staging
    };
    if let Err(error) = asset.verify(&partial, cancelled) {
        if error != "The update was cancelled." {
            let _ = clear_download_cache(&partial);
        }
        return Err(error);
    }
    progress(UpdateProgress::Installing {
        version: version.clone(),
    });
    let unpacked = staging.path().join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|error| format!("Could not prepare the package extractor ({error})."))?;
    let extracted = extract::extract(&archive, &unpacked, cancelled);
    let ((), staging) = retain_if_shutdown_unconfirmed(extracted, staging)?;
    let bundle = package.staged_in(&unpacked).map_err(|_| INVALID_PACKAGE)?;
    let validated = validate_bundle(&bundle, package, &version, cancelled);
    let ((), staging) = retain_if_shutdown_unconfirmed(validated, staging)?;
    clear_download_cache(&partial)
        .map_err(|error| format!("Could not finish update recovery ({error})."))?;
    extract::preserve_access_modes(installed, &bundle).map_err(|error| {
        format!("Could not preserve permissions for the HoH installation ({error}).")
    })?;
    candidate::qualify(bundle.join(package.binary_dir).join("hoh"), cancelled)?;
    #[cfg(target_os = "linux")]
    if managed_linux_bundle_files(installed)
        .map_err(inspection_error)?
        .is_none()
    {
        return Ok(UpdateOutcome::ManualUpdateAvailable {
            version,
            tag: release.tag_name,
        });
    }
    installation.handoff(executable, installed, staging, package, gate)?;
    Ok(UpdateOutcome::Restarting { version })
}

async fn run_update(
    window: tauri::WebviewWindow,
    request: Option<(SelectedRelease, Channel<UpdateProgress>)>,
) -> Result<UpdateOutcome, String> {
    if window.label() != "main" {
        return Err("Updates are available in the main window.".into());
    }
    let app = window.app_handle();
    let installation = app.state::<Installation>();
    let installing = request.is_some();
    let installed_version = app.package_info().version.clone();
    if !installing && let Some(details) = installation.take_recovered() {
        return Ok(UpdateOutcome::RolledBack {
            version: installed_version,
            details,
        });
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
            request.map(|(selected, channel)| {
                (selected, move |progress| {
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
    tag: Option<String>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Releases are available in the main window.".into());
    }
    let url = release_page(release_repository()?, macos_preview, version, tag)?;
    crate::opener::open(OsStr::new(&url))
}

fn release_page(
    repo: &str,
    macos_preview: Option<Version>,
    version: Option<Version>,
    tag: Option<String>,
) -> Result<String, String> {
    let releases = format!("https://github.com/{repo}/releases");
    match (macos_preview, version, tag) {
        (Some(version), None, None) if is_macos_preview(&version) => {
            Ok(format!("{releases}/tag/v{version}"))
        }
        (None, Some(version), tag) => {
            let tag = tag.unwrap_or_else(|| format!("v{version}"));
            if !tag_matches_version(&tag, &version) {
                return Err("Invalid release tag.".into());
            }
            Ok(format!("{releases}/tag/{tag}"))
        }
        (None, None, None) => Ok(releases),
        _ => Err("Invalid release version.".into()),
    }
}

#[tauri::command]
pub async fn check_for_update(window: tauri::WebviewWindow) -> Result<UpdateOutcome, String> {
    run_update(window, None).await
}

#[tauri::command]
pub async fn auto_update(
    window: tauri::WebviewWindow,
    expected_version: Version,
    expected_tag: Option<String>,
    on_progress: Channel<UpdateProgress>,
) -> Result<UpdateOutcome, String> {
    let selected = SelectedRelease {
        version: expected_version,
        tag: expected_tag,
    };
    run_update(window, Some((selected, on_progress))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_page_preserves_the_discovered_tag_and_build_metadata() {
        let version = Version::parse("1.2.3+build.2").unwrap();
        for tag in ["v1.2.3+build.2", "1.2.3+build.2"] {
            assert_eq!(
                release_page("owner/repo", None, Some(version.clone()), Some(tag.into())).unwrap(),
                format!("https://github.com/owner/repo/releases/tag/{tag}")
            );
        }
        assert!(
            release_page(
                "owner/repo",
                None,
                Some(version),
                Some("v1.2.3+build.1".into())
            )
            .is_err()
        );
    }

    #[test]
    fn cached_download_cleanup_preserves_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let partial = cache.join("archive.part");
        fs::write(&partial, b"archive").unwrap();
        fs::write(cache.join("manifest.json"), b"{}").unwrap();
        fs::write(cache.join(".DS_Store"), b"finder").unwrap();
        clear_download_cache(&partial).unwrap();
        assert!(!partial.exists());
        assert!(!cache.join("manifest.json").exists());
        assert_eq!(fs::read(cache.join(".DS_Store")).unwrap(), b"finder");
    }

    #[test]
    fn shared_installations_reuse_only_the_cache_owned_by_this_user() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("Atelier.app");
        let uid = unsafe { libc::geteuid() };
        let other_uid = uid.wrapping_add(1);
        let private = download_directory(&installed, uid).unwrap();
        let other = download_directory(&installed, other_uid).unwrap();
        assert_ne!(private, other);
        let legacy = recovery::sibling_path(&installed, "-download").unwrap();
        fs::create_dir(&legacy).unwrap();
        assert_eq!(download_directory(&installed, uid).unwrap(), legacy);
        assert_eq!(download_directory(&installed, other_uid).unwrap(), other);
    }

    #[test]
    fn a_preview_installation_can_use_a_valid_preview_when_stable_is_unusable() {
        let mac = package_for("macos", "aarch64").unwrap();
        let current = Version::parse("0.1.3-macos-preview.2").unwrap();
        let base = Version::new(0, 1, 3);
        let mut stable = release_with_package("v0.1.4", mac, false);
        stable.assets[0].digest = None;
        let selection = select_update(Some(stable), mac, &base, Some(&current), || {
            Ok(vec![release_with_package(
                "v0.1.4-macos-preview.1",
                mac,
                true,
            )])
        })
        .unwrap();
        assert!(
            matches!(selection, UpdateSelection::Installable(release, _) if release.prerelease)
        );
    }

    #[test]
    fn download_progress_and_rollback_details_match_the_desktop_protocol() {
        let version = Version::new(0, 1, 5);
        let progress = UpdateProgress::Downloading {
            version: version.clone(),
            received_bytes: 512,
            total_bytes: 4096,
        };
        assert_eq!(
            serde_json::to_value(progress).unwrap(),
            serde_json::json!({"kind":"downloading","version":"0.1.5","receivedBytes":512,"totalBytes":4096})
        );
        for details in ["", "The updated window closed before it was ready."] {
            let result = UpdateOutcome::RolledBack {
                version: version.clone(),
                details: details.to_owned(),
            };
            let mut expected = serde_json::json!({"kind":"rolledBack","version":"0.1.5"});
            if !details.is_empty() {
                expected["details"] = details.into();
            }
            assert_eq!(serde_json::to_value(result).unwrap(), expected);
        }
    }

    fn http_fixture(
        requests: usize,
        respond: impl Fn(usize, &str) -> (u16, Vec<u8>) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::{io::BufRead, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for index in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                let (status, body) = respond(index, &request);
                write!(
                    stream,
                    "HTTP/1.1 {status} Response\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                // curl may close a connection as soon as the range or status is rejected.
                let _ = stream.write_all(&body);
            }
        });
        (format!("http://{address}"), server)
    }

    #[test]
    fn download_restarts_once_when_server_ignores_range_or_replies_416() {
        let payload = b"complete release archive";
        for first_status in [200, 416] {
            let (url, server) = http_fixture(2, move |index, request| {
                let ranged = request.to_ascii_lowercase().contains("range: bytes=4-");
                assert_eq!(ranged, index == 0);
                if index == 0 && first_status == 416 {
                    (416, Vec::new())
                } else {
                    (200, payload.to_vec())
                }
            });
            let root = tempfile::tempdir().unwrap();
            let partial = root.path().join("archive.part");
            fs::write(&partial, &payload[..4]).unwrap();
            download_archive(
                &url,
                &partial,
                &tempfile::tempfile().unwrap(),
                None,
                payload.len() as u64,
                true,
                &|_| {},
                || false,
            )
            .unwrap();
            server.join().unwrap();
            assert_eq!(fs::read(partial).unwrap(), payload);
        }
    }

    #[test]
    fn http_error_does_not_save_an_error_body_as_an_archive_prefix() {
        let (url, server) = http_fixture(1, |_, _| (503, b"temporarily unavailable".to_vec()));
        let root = tempfile::tempdir().unwrap();
        let partial = root.path().join("archive.part");
        fs::write(&partial, []).unwrap();
        let result = download_archive(
            &url,
            &partial,
            &tempfile::tempfile().unwrap(),
            None,
            100,
            false,
            &|_| {},
            || false,
        );
        assert!(matches!(result, Err(StagingError::Failed(error)) if error.contains("503")));
        server.join().unwrap();
        assert_eq!(fs::metadata(partial).unwrap().len(), 0);
    }

    #[test]
    fn exact_selected_tag_never_switches_to_a_semver_alias() {
        let version = Version::new(1, 0, 0);
        let selected = SelectedRelease {
            version,
            tag: Some("1.0.0".into()),
        };
        for status in [200, 404] {
            let (api, server) = http_fixture(1, move |_, request| {
                assert!(request.starts_with("GET /releases/tags/1.0.0 HTTP/"));
                // The prefixed tag is a separate release even when both parse to 1.0.0.
                (
                    status,
                    br#"{"tag_name":"v1.0.0","draft":false,"prerelease":false,"assets":[]}"#
                        .to_vec(),
                )
            });
            let root = tempfile::tempdir().unwrap();
            let result = release_for_version(
                &api,
                &root.path().join("release.json"),
                &selected,
                || false,
                || None,
            );
            server.join().unwrap();
            if status == 404 {
                assert!(matches!(result, Ok((None, _))));
            } else {
                assert!(
                    matches!(result, Err(StagingError::Failed(error)) if error.contains("different tag"))
                );
            }
        }
    }

    #[test]
    fn selected_private_release_authenticates_on_404_and_supports_bare_stable_tag() {
        let (api, server) = http_fixture(3, |index, request| {
            assert_eq!(
                request.contains("Authorization: Bearer fixture"),
                index != 0
            );
            let path = if index < 2 {
                "/releases/tags/v1.0.0"
            } else {
                "/releases/tags/1.0.0"
            };
            assert!(request.starts_with(&format!("GET {path} HTTP/")));
            if index < 2 {
                (404, Vec::new())
            } else {
                (
                    200,
                    br#"{"tag_name":"1.0.0","draft":false,"prerelease":false,"assets":[]}"#
                        .to_vec(),
                )
            }
        });
        let root = tempfile::tempdir().unwrap();
        let expected = Version::new(1, 0, 0);
        let (release, token) = release_for_version(
            &api,
            &root.path().join("release.json"),
            &SelectedRelease {
                version: expected,
                tag: None,
            },
            || false,
            || Some("fixture".into()),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(token.as_deref(), Some("fixture"));
        assert_eq!(release.unwrap().tag_name, "1.0.0");
    }

    #[test]
    fn pinned_release_rechecks_track_draft_and_version_before_installing() {
        let mac = package_for("macos", "aarch64").unwrap();
        let installed = Version::new(0, 1, 4);
        let preview = Version::parse("0.1.4-macos-preview.2").unwrap();
        for (tag, prerelease, draft, current_preview, eligible) in [
            ("0.1.5", false, false, None, true),
            ("v0.1.5", false, true, None, false),
            ("v0.1.5", true, false, None, false),
            ("v0.1.3", false, false, None, false),
            ("v0.1.4", false, false, None, false),
            ("v0.1.4", false, false, Some(&preview), true),
            ("v0.1.5-macos-preview.1", true, false, None, false),
            ("v0.1.5-macos-preview.1", true, false, Some(&preview), true),
            ("v0.1.4-macos-preview.1", true, false, Some(&preview), false),
        ] {
            let mut release = release_with_package(tag, mac, prerelease);
            release.draft = draft;
            let expected = Version::parse(tag.trim_start_matches('v')).unwrap();
            let result =
                select_pinned_update(Some(release), &expected, mac, &installed, current_preview);
            assert_eq!(
                matches!(result, Ok(UpdateSelection::Installable(..))),
                eligible,
                "{tag}"
            );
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
                Response::Archive(payload.len() as u64, &tempfile::tempfile().unwrap()),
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
            Response::Archive(payload.len() as u64, &tempfile::tempfile().unwrap()),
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
        let selection = select_update(stable(), mac, &installed, None, || {
            Ok(vec![release_with_package(
                "v0.1.2-macos-preview.2",
                mac,
                true,
            )])
        })
        .unwrap();
        let UpdateSelection::Status(outcome) = selection else {
            panic!("a markerless macOS installation must not auto-install a Preview");
        };
        assert_eq!(
            serde_json::to_value(outcome).unwrap(),
            serde_json::json!({"kind": "macosPreviewAvailable", "version": "0.1.2-macos-preview.2"}),
        );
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
                serde_json::to_value(UpdateOutcome::MacosPreviewAvailable { version }).unwrap(),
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
        assert!(validate_bundle_layout(&bundle, package, &base).is_ok());
        for malformed in ["garbage", "0.0.2-macos-preview.1"] {
            fs::write(&marker, malformed).unwrap();
            assert!(validate_bundle_layout(&bundle, package, &base).is_err());
        }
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
