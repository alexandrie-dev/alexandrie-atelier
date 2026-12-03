#[cfg(target_os = "linux")]
use super::require_managed_linux_bundle;
use super::{
    Package, candidate::initialize_engine_status, open_regular_file, read_install_metadata,
    swap_directories,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt, symlink},
        },
    },
    path::{Path, PathBuf},
};

const PENDING: &str = "pending.json";
const ENGINE_STATUS: &str = "candidate-engine";
const DECISION: &str = "decision";
const ROLLBACK_SUFFIX: &str = "-rollback";
const BACKUP_SUFFIX: &str = "-rollback-bundle";
const RETIRED_PREFIX: &str = ".hoh-retired-";

#[derive(Deserialize, Serialize)]
struct PendingSwap {
    previous: u64,
    candidate: u64,
    #[serde(default)]
    marker_lease: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Pending,
    Committed,
    Rollback,
    UserQuit,
}

pub(super) struct Recovery {
    directory: PathBuf,
    backup: PathBuf,
    pending: PendingSwap,
}

pub(super) fn sibling_path(installed: &Path, suffix: &str) -> io::Result<PathBuf> {
    let name = installed.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let key = Sha256::digest(name.as_bytes());
    let key = hoh_protocol::approval::hex(&key[..12]);
    let parent = installed.parent().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(parent.join(format!(".hoh-{key}{suffix}")))
}

pub(super) fn is_backup(bundle: &Path) -> bool {
    if bundle
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with(RETIRED_PREFIX) || is_recovery_name(name, BACKUP_SUFFIX)
        })
    {
        return true;
    }
    bundle
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with(RETIRED_PREFIX) || is_recovery_name(name, ROLLBACK_SUFFIX)
        })
}

fn is_recovery_name(name: &str, suffix: &str) -> bool {
    name.strip_prefix(".hoh-")
        .and_then(|name| name.strip_suffix(suffix))
        .is_some_and(|key| key.len() == 24 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

impl Recovery {
    pub(super) fn find_installation_for_backup(
        backup: &Path,
        package: Package,
    ) -> io::Result<PathBuf> {
        let parent = parent(backup)?;
        let mut matched = None;
        for entry in parent.read_dir()? {
            let entry = entry?;
            let installed = entry.path();
            if !entry.file_type()?.is_dir() || sibling_path(&installed, BACKUP_SUFFIX)? != backup {
                continue;
            }
            let executable = installed.join(package.binary_dir).join("hoh-desktop");
            if package.installed_at(&executable).is_none() {
                continue;
            }
            let Some(recovery) = Self::open(&installed, package)? else {
                continue;
            };
            if recovery.backup() != backup || !recovery.is_swapped(&installed)? {
                continue;
            }
            if matched.replace(installed).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "more than one installation matches the pending update recovery",
                ));
            }
        }
        matched.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the recovery launcher could not verify this backup against an installed bundle",
            )
        })
    }

    pub(super) fn check_exchange_permissions(
        installed: &Path,
        staged: Option<&Path>,
    ) -> io::Result<()> {
        let directory = parent(installed)?;
        let check_access = |path: &Path, mode| {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
            if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), mode, libc::AT_EACCESS) } < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        check_access(directory, libc::R_OK | libc::W_OK | libc::X_OK)?;
        #[cfg(target_os = "linux")]
        if let Some(staged) = staged {
            check_access(staged, libc::W_OK)?;
        }
        let metadata = directory.metadata()?;
        let sticky = u64::from(metadata.mode()) & u64::from(libc::S_ISVTX) != 0;
        let user = unsafe { libc::geteuid() };
        for path in [
            Some(installed),
            staged,
            Some(sibling_path(installed, ROLLBACK_SUFFIX)?.as_path()),
            Some(sibling_path(installed, BACKUP_SUFFIX)?.as_path()),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(entry) = directory_metadata(path)?
                && sticky
                && user != 0
                && user != metadata.uid()
                && user != entry.uid()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    }

    pub(super) fn open(installed: &Path, package: Package) -> io::Result<Option<Self>> {
        let directory = sibling_path(installed, ROLLBACK_SUFFIX)?;
        if directory_metadata(&directory)?.is_none() {
            return Ok(None);
        }
        let metadata = match read_install_metadata(&directory.join(PENDING)) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let pending = serde_json::from_str(&metadata)?;
        let sibling = sibling_path(installed, BACKUP_SUFFIX)?;
        let backup = if directory_metadata(&sibling)?.is_some() {
            sibling
        } else {
            directory.join(package.install_dir)
        };
        Ok(Some(Self {
            directory,
            backup,
            pending,
        }))
    }

    pub(super) fn publish(
        installed: &Path,
        staging: &Path,
        package: Package,
    ) -> io::Result<(Self, File)> {
        #[cfg(target_os = "linux")]
        require_managed_linux_bundle(installed)?;
        let directory = sibling_path(installed, ROLLBACK_SUFFIX)?;
        if Self::open(installed, package)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an earlier update is pending",
            ));
        }
        if directory_metadata(&directory)?.is_some() {
            retire_recovery_directory(&directory, package)?;
        }
        let backup = sibling_path(installed, BACKUP_SUFFIX)?;
        if directory_metadata(&backup)?.is_some() {
            retire_directory(&backup, remove_displaced_bundle)?;
        }
        let unpacked = staging.join("unpacked");
        let staged_bundle = staging.join(package.install_dir);
        fs::rename(package.staged_in(&unpacked)?, &staged_bundle)?;
        fs::remove_dir_all(unpacked)?;
        let candidate = package.open_lease(&staged_bundle)?;
        candidate.try_lock()?;
        sync_tree(&staged_bundle)?;
        let pending = PendingSwap {
            previous: installed.symlink_metadata()?.ino(),
            candidate: staged_bundle.symlink_metadata()?.ino(),
            marker_lease: cfg!(target_os = "linux"),
        };
        let mut marker = File::create_new(staging.join(PENDING))?;
        marker.set_permissions(fs::Permissions::from_mode(0o644))?;
        marker.write_all(&serde_json::to_vec(&pending)?)?;
        marker.sync_all()?;
        fs::set_permissions(staging, fs::Permissions::from_mode(0o755))?;
        sync_directory(staging)?;
        fs::rename(staging, &directory)?;
        sync_directory(parent(installed)?)?;
        fs::rename(directory.join(package.install_dir), &backup)?;
        sync_directory(&directory)?;
        sync_directory(parent(installed)?)?;
        Ok((
            Self {
                directory,
                backup,
                pending,
            },
            candidate,
        ))
    }

    pub(super) fn backup(&self) -> &Path {
        &self.backup
    }

    #[cfg(target_os = "linux")]
    pub(super) fn marker_lease(&self) -> bool {
        self.pending.marker_lease
    }

    pub(super) fn prepare_engine_status(&self) -> io::Result<File> {
        let temporary = tempfile::NamedTempFile::new_in(&self.directory)?;
        let status = temporary.as_file();
        status.set_permissions(fs::Permissions::from_mode(0o644))?;
        initialize_engine_status(status)?;
        let status = temporary
            .persist_noclobber(self.directory.join(ENGINE_STATUS))
            .map_err(|error| error.error)?;
        sync_directory(&self.directory)?;
        Ok(status)
    }

    pub(super) fn engine_status(&self) -> io::Result<Option<File>> {
        match open_regular_file(&self.directory.join(ENGINE_STATUS)) {
            Ok(status) => Ok(Some(status)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn decision_path(&self) -> PathBuf {
        self.directory.join(DECISION)
    }

    pub(super) fn commit(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        require_managed_linux_bundle(self.backup())?;
        let path = self.decision_path();
        symlink("commit", &path)?;
        if let Err(error) = sync_directory(&self.directory) {
            fs::remove_file(&path)?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn request_user_quit(&self) -> io::Result<()> {
        symlink("user-quit", self.decision_path())
    }

    pub(super) fn decision(&self) -> io::Result<Decision> {
        match fs::read_link(self.decision_path()) {
            Ok(decision) if decision == Path::new("commit") => Ok(Decision::Committed),
            Ok(decision) if decision == Path::new("rollback") => Ok(Decision::Rollback),
            Ok(decision) if decision == Path::new("user-quit") => Ok(Decision::UserQuit),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Decision::Pending),
            Err(error) => Err(error),
        }
    }

    pub(super) fn is_swapped(&self, installed: &Path) -> io::Result<bool> {
        let active = directory_metadata(installed)?.ok_or(io::ErrorKind::NotFound)?;
        let backup = directory_metadata(self.backup())?.ok_or(io::ErrorKind::NotFound)?;
        if active.dev() != backup.dev() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let inodes = (active.ino(), backup.ino());
        if inodes == (self.pending.candidate, self.pending.previous) {
            Ok(true)
        } else if inodes == (self.pending.previous, self.pending.candidate) {
            Ok(false)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the pending update directories have changed",
            ))
        }
    }

    pub(super) fn install_candidate(&self, installed: &Path) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        require_managed_linux_bundle(installed)?;
        swap_directories(installed, self.backup())
    }

    pub(super) fn restore_previous(&self, installed: &Path) -> io::Result<()> {
        swap_directories(installed, self.backup())
    }

    pub(super) fn sync_exchange(&self, installed: &Path) -> io::Result<()> {
        sync_directory(&self.directory)?;
        sync_directory(parent(installed)?)
    }

    pub(super) fn finish(&self, package: Package) -> io::Result<()> {
        retire_recovery_directory(&self.directory, package)?;
        if self.backup.parent() != Some(self.directory.as_path()) {
            retire_directory(&self.backup, remove_displaced_bundle)?;
        }
        Ok(())
    }
}

fn directory_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => Ok(Some(metadata)),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn retire_recovery_directory(directory: &Path, _package: Package) -> io::Result<()> {
    retire_directory(directory, |retired| {
        #[cfg(target_os = "linux")]
        {
            let legacy_backup = retired.join(_package.install_dir);
            if directory_metadata(&legacy_backup)?.is_some() {
                remove_displaced_bundle(&legacy_backup)?;
            }
            for name in [PENDING, ENGINE_STATUS, DECISION] {
                match fs::remove_file(retired.join(name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            fs::remove_dir(retired)
        }
        #[cfg(target_os = "macos")]
        fs::remove_dir_all(retired)
    })
}

fn remove_displaced_bundle(bundle: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        for file in require_managed_linux_bundle(bundle)? {
            if !file.symlink_metadata()?.is_file() {
                return Err(io::ErrorKind::DirectoryNotEmpty.into());
            }
            fs::remove_file(file)?;
        }
        fs::remove_dir(bundle)
    }
    #[cfg(target_os = "macos")]
    fs::remove_dir_all(bundle)
}

fn retire_directory(
    directory: &Path,
    cleanup: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let parent = parent(directory)?;
    let retired = tempfile::Builder::new()
        .prefix(RETIRED_PREFIX)
        .tempdir_in(parent)?;
    fs::rename(directory, retired.path())?;
    let retired = retired.keep();
    sync_directory(parent)?;
    if let Err(error) = cleanup(&retired) {
        eprintln!("HoH could not delete {}: {error}", retired.display());
    }
    Ok(())
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

fn sync_directory(path: &Path) -> io::Result<()> {
    let directory = File::open(path)?;
    loop {
        if unsafe { libc::fsync(directory.as_raw_fd()) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn sync_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            File::open(entry.path())?.sync_all()?;
        }
    }
    sync_directory(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn publish_leaves_a_prepared_plugin_in_the_installation() {
        let parent = tempfile::tempdir().unwrap();
        let package = super::super::package_for("linux", "x86_64").unwrap();
        let installed = parent.path().join(package.install_dir);
        let staging = parent.path().join(".hoh-update-test");
        let plugin = installed.join("my-plugin");
        fs::create_dir_all(&plugin).unwrap();
        let manifest = plugin.join("hoh-package.json");
        fs::write(&manifest, b"prepared plugin").unwrap();
        fs::create_dir(&staging).unwrap();

        let result = Recovery::publish(&installed, &staging, package);
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Unsupported));
        assert_eq!(fs::read(manifest).unwrap(), b"prepared plugin");
        assert!(staging.is_dir());
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn initial_exchange_rechecks_the_installation_after_publication() {
        let parent = tempfile::tempdir().unwrap();
        let package = super::super::package_for("linux", "x86_64").unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let (recovery, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();
        let plugin = installed.join("prepared-plugin");
        fs::write(&plugin, b"plugin").unwrap();

        let error = recovery.install_candidate(&installed).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(!recovery.is_swapped(&installed).unwrap());

        recovery.finish(package).unwrap();
        assert_eq!(fs::read(plugin).unwrap(), b"plugin");
        assert!(!recovery.backup().exists());
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn commit_rejects_a_plugin_displaced_by_the_exchange() {
        let parent = tempfile::tempdir().unwrap();
        let package = super::super::package_for("linux", "x86_64").unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let (recovery, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();
        require_managed_linux_bundle(&installed).unwrap();
        fs::create_dir(installed.join("my-plugin")).unwrap();
        fs::write(installed.join("my-plugin/hoh-package.json"), b"plugin").unwrap();
        swap_directories(&installed, recovery.backup()).unwrap();
        assert_eq!(
            recovery.commit().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert!(recovery.decision().unwrap() == Decision::Pending);

        recovery.restore_previous(&installed).unwrap();
        recovery.sync_exchange(&installed).unwrap();
        recovery.finish(package).unwrap();
        assert_eq!(
            fs::read(installed.join("my-plugin/hoh-package.json")).unwrap(),
            b"plugin"
        );
        assert!(retired_directories(parent.path()).is_empty());
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cleanup_preserves_a_plugin_added_after_commit() {
        let parent = tempfile::tempdir().unwrap();
        let package = super::super::package_for("linux", "x86_64").unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let (recovery, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();
        recovery.install_candidate(&installed).unwrap();
        recovery.commit().unwrap();
        let plugin = recovery.backup().join("my-plugin");
        fs::create_dir(&plugin).unwrap();
        fs::write(plugin.join("hoh-package.json"), b"plugin").unwrap();

        recovery.finish(package).unwrap();

        let retired = retired_directories(parent.path());
        assert_eq!(retired.len(), 1);
        assert_eq!(
            fs::read(retired[0].join("my-plugin/hoh-package.json")).unwrap(),
            b"plugin"
        );
        assert!(!recovery.backup().exists());
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn publish_preserves_stale_sibling_and_nested_backups() {
        let parent = tempfile::tempdir().unwrap();
        let package = super::super::package_for("linux", "x86_64").unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let backup = sibling_path(&installed, BACKUP_SUFFIX).unwrap();
        let legacy_backup = sibling_path(&installed, ROLLBACK_SUFFIX)
            .unwrap()
            .join(package.install_dir);
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("sibling-plugin"), b"sibling").unwrap();
        fs::create_dir_all(&legacy_backup).unwrap();
        fs::write(legacy_backup.join("nested-plugin"), b"nested").unwrap();

        let (recovery, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();
        recovery.install_candidate(&installed).unwrap();
        recovery.finish(package).unwrap();

        let retired = retired_directories(parent.path());
        assert_eq!(retired.len(), 2);
        assert!(retired.iter().any(|directory| {
            fs::read(directory.join("sibling-plugin")).is_ok_and(|contents| contents == b"sibling")
        }));
        assert!(retired.iter().any(|directory| {
            fs::read(directory.join(package.install_dir).join("nested-plugin"))
                .is_ok_and(|contents| contents == b"nested")
        }));
        assert!(!backup.exists());
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    fn retired_directories(parent: &Path) -> Vec<PathBuf> {
        fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| {
                entry
                    .file_name()
                    .as_bytes()
                    .starts_with(RETIRED_PREFIX.as_bytes())
            })
            .map(|entry| entry.path())
            .collect()
    }

    #[test]
    fn user_quit_and_commit_are_mutually_exclusive() {
        let directory = tempfile::tempdir().unwrap();
        let recovery = Recovery {
            directory: directory.path().to_owned(),
            backup: directory.path().join("backup"),
            pending: PendingSwap {
                previous: 1,
                candidate: 2,
                marker_lease: false,
            },
        };
        fs::create_dir(recovery.backup()).unwrap();
        recovery.request_user_quit().unwrap();
        assert_eq!(
            recovery.commit().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(recovery.decision().unwrap() == Decision::UserQuit);

        fs::remove_file(recovery.decision_path()).unwrap();
        recovery.commit().unwrap();
        assert_eq!(
            recovery.request_user_quit().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(recovery.decision().unwrap() == Decision::Committed);
    }

    #[test]
    fn read_only_parent_is_detected_before_staging_exists() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let parent = tempfile::tempdir().unwrap();
        let installed = parent.path().join("Atelier.app");
        fs::create_dir(&installed).unwrap();
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let result = Recovery::check_exchange_permissions(&installed, None);
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn recovery_exchanges_sibling_bundles_without_widening_modes() {
        let parent = tempfile::tempdir().unwrap();
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o2775)).unwrap();
        let (os, arch) = if cfg!(target_os = "macos") {
            ("macos", "aarch64")
        } else {
            ("linux", "x86_64")
        };
        let package = super::super::package_for(os, arch).unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let candidate = package.staged_in(&staging.join("unpacked")).unwrap();

        Recovery::check_exchange_permissions(&installed, Some(&candidate)).unwrap();
        let previous = installed.metadata().unwrap().ino();
        let (published, _next) = Recovery::publish(&installed, &staging, package).unwrap();
        assert_eq!(published.backup().parent(), installed.parent());
        assert!(is_backup(published.backup()));
        published.install_candidate(&installed).unwrap();

        let reopened = Recovery::open(&installed, package).unwrap().unwrap();
        assert!(reopened.is_swapped(&installed).unwrap());
        assert_eq!(reopened.backup().metadata().unwrap().mode() & 0o777, 0o755);
        reopened.restore_previous(&installed).unwrap();
        assert_eq!(installed.metadata().unwrap().ino(), previous);
        reopened.finish(package).unwrap();
        assert!(!published.backup().exists());
    }

    #[test]
    fn opening_a_journal_before_the_candidate_move_preserves_the_installation() {
        let parent = tempfile::tempdir().unwrap();
        let package =
            super::super::package_for(std::env::consts::OS, std::env::consts::ARCH).unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let previous = installed.metadata().unwrap().ino();
        let (published, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();

        // Recreate the durable state between journal publication and the sibling rename.
        let nested = published.directory.join(package.install_dir);
        fs::rename(published.backup(), &nested).unwrap();
        let reopened = Recovery::open(&installed, package).unwrap().unwrap();
        assert_eq!(reopened.backup(), nested);
        assert!(!reopened.is_swapped(&installed).unwrap());
        reopened.finish(package).unwrap();
        assert_eq!(installed.metadata().unwrap().ino(), previous);
        assert!(Recovery::open(&installed, package).unwrap().is_none());
    }

    #[test]
    fn finds_only_the_installation_bound_to_the_exchanged_backup() {
        let parent = tempfile::tempdir().unwrap();
        let package =
            super::super::package_for(std::env::consts::OS, std::env::consts::ARCH).unwrap();
        let (installed, staging) = prepare_update(parent.path(), package);
        let (recovery, _candidate) = Recovery::publish(&installed, &staging, package).unwrap();
        assert_eq!(
            Recovery::find_installation_for_backup(recovery.backup(), package)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        recovery.install_candidate(&installed).unwrap();
        assert_eq!(
            Recovery::find_installation_for_backup(recovery.backup(), package).unwrap(),
            installed
        );
        recovery.restore_previous(&installed).unwrap();
        assert_eq!(
            Recovery::find_installation_for_backup(recovery.backup(), package)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        recovery.finish(package).unwrap();
    }

    fn prepare_update(parent: &Path, package: Package) -> (PathBuf, PathBuf) {
        let installed = parent.join(package.install_dir);
        let staging = parent.join(".hoh-update-test");
        let unpacked = staging.join("unpacked");
        let candidate_parent = if package.extension == "zip" {
            unpacked
        } else {
            unpacked.join(package.name)
        };
        let candidate = candidate_parent.join(package.install_dir);
        for bundle in [&installed, &candidate] {
            let marker = bundle.join(package.version_file);
            fs::create_dir_all(marker.parent().unwrap()).unwrap();
            fs::write(marker, b"0.0.1\n").unwrap();
        }
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
        (installed, staging)
    }
}
