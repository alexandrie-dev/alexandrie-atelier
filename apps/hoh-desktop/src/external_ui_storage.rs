//! Persistent, package-scoped data for an external Workspace page.

use super::linux::{open_beneath, valid_id};
use serde::{Serialize, de::IgnoredAny};
use std::{
    ffi::CString,
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

pub(super) const MAX_DATA_BYTES: usize = 8 * 1024 * 1024;
const REVISION_BYTES: usize = 32;
const MAX_RECORD_BYTES: usize = REVISION_BYTES + 1 + MAX_DATA_BYTES;
const DATA_DIRECTORY: &str = "external_plugin_data";
const STATE_FILE: &str = "state";
pub(super) const CONFLICT: &str = "The plugin data has changed. Reload it before saving again.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StorageSnapshot {
    revision: Option<String>,
    data: Option<String>,
}

impl StorageSnapshot {
    fn empty() -> Self {
        Self {
            revision: None,
            data: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StorageRevision {
    revision: String,
}

pub(super) fn load(profile: &Path, package_id: &str) -> Result<StorageSnapshot, String> {
    match package_directory(profile, package_id, false)? {
        Some(dir) => read_snapshot(&dir),
        None => Ok(StorageSnapshot::empty()),
    }
}

pub(super) fn save(
    profile: &Path,
    package_id: &str,
    revision: Option<&str>,
    data: &str,
) -> Result<StorageRevision, String> {
    if revision.is_some_and(|value| !valid_revision(value)) {
        return Err("Invalid plugin storage revision.".into());
    }
    if !valid_data(data) {
        return Err("Plugin data must be valid JSON and at most 8 MiB in UTF-8.".into());
    }
    let dir = package_directory(profile, package_id, true)?
        .ok_or("The plugin storage directory is unavailable.")?;
    // Every writer opens and locks the same directory. An atomic rename lets
    // readers observe entire revisions without taking the write lock.
    lock_exclusive(&dir).map_err(|_| "The plugin storage could not be locked.")?;
    if read_snapshot(&dir)?.revision.as_deref() != revision {
        return Err(CONFLICT.into());
    }

    let mut random = [0; REVISION_BYTES / 2];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|_| "The plugin storage revision could not be generated.")?;
    let revision = hoh_protocol::approval::hex(&random);
    write_snapshot(&dir, &revision, data).map_err(|_| "The plugin data could not be saved.")?;
    Ok(StorageRevision { revision })
}

fn package_directory(
    profile: &Path,
    package_id: &str,
    create: bool,
) -> Result<Option<File>, String> {
    if !valid_id(package_id) {
        return Err("Invalid plugin ID for storage.".into());
    }
    let profile = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(profile)
        .map_err(|_| "The active HoH profile could not be opened.")?;
    let Some(data) = private_directory(&profile, DATA_DIRECTORY, create)? else {
        return Ok(None);
    };
    private_directory(&data, package_id, create)
}

fn private_directory(parent: &File, name: &str, create: bool) -> Result<Option<File>, String> {
    if create {
        let entry = CString::new(name).map_err(|_| "Invalid plugin storage directory name.")?;
        // SAFETY: the descriptor is open and entry is a single, NUL-terminated component.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), entry.as_ptr(), 0o700) } != 0
            && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
        {
            return Err("The plugin storage directory could not be created.".into());
        }
    }
    let dir = match open_beneath(parent, Path::new(name), libc::O_RDONLY | libc::O_DIRECTORY) {
        Ok(dir) => dir,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("The plugin storage directory could not be opened safely.".into()),
    };
    let meta = dir
        .metadata()
        .map_err(|_| "The plugin storage directory could not be inspected.")?;
    if !is_private(&meta) {
        return Err("The plugin storage directory must be private to the current user.".into());
    }
    if create {
        // Sync the parent even if another process made the entry concurrently.
        parent
            .sync_all()
            .map_err(|_| "The plugin storage directory could not be saved.")?;
    }
    Ok(Some(dir))
}

fn is_private(meta: &Metadata) -> bool {
    // SAFETY: geteuid has no inputs and does not access caller memory.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

fn valid_revision(revision: &str) -> bool {
    revision.len() == REVISION_BYTES
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn valid_data(data: &str) -> bool {
    data.len() <= MAX_DATA_BYTES && serde_json::from_str::<IgnoredAny>(data).is_ok()
}

fn read_snapshot(dir: &File) -> Result<StorageSnapshot, String> {
    let file = match open_beneath(
        dir,
        Path::new(STATE_FILE),
        libc::O_RDONLY | libc::O_NONBLOCK,
    ) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(StorageSnapshot::empty());
        }
        Err(_) => return Err("The plugin data could not be opened safely.".into()),
    };
    let meta = file
        .metadata()
        .map_err(|_| "The plugin data could not be inspected.")?;
    if !meta.is_file()
        || meta.nlink() != 1
        || !is_private(&meta)
        || meta.len() > MAX_RECORD_BYTES as u64
    {
        return Err(
            "The plugin data is not a private regular file within the storage limit.".into(),
        );
    }
    let mut record = String::new();
    file.take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_string(&mut record)
        .map_err(|_| "The plugin data could not be read.")?;
    let (revision, data) = record
        .split_once('\n')
        .filter(|(revision, data)| valid_revision(revision) && valid_data(data))
        .ok_or("The saved plugin data has an invalid format.")?;
    Ok(StorageSnapshot {
        revision: Some(revision.to_owned()),
        data: Some(data.to_owned()),
    })
}

fn lock_exclusive(dir: &File) -> io::Result<()> {
    loop {
        // SAFETY: dir owns a live descriptor and LOCK_EX is a valid operation.
        if unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn write_snapshot(dir: &File, revision: &str, data: &str) -> io::Result<()> {
    let temp = CString::new(format!(".{revision}.tmp"))?;
    let fd = dir.as_raw_fd();
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: fd and temp are live, and exclusive creation cannot open an existing path.
    let entry = unsafe { libc::openat(fd, temp.as_ptr(), flags, 0o600) };
    if entry < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat succeeded and this File takes ownership of the new descriptor.
    let mut file = unsafe { File::from_raw_fd(entry) };
    let result = (|| {
        file.write_all(revision.as_bytes())?;
        file.write_all(b"\n")?;
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        // SAFETY: both names are NUL-terminated single entries in the owned directory.
        if unsafe { libc::renameat(fd, temp.as_ptr(), fd, c"state".as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        dir.sync_all()
    })();
    if result.is_err() {
        // SAFETY: the name was created exclusively by this call in the open directory.
        unsafe { libc::unlinkat(fd, temp.as_ptr(), 0) };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, sync::Barrier, thread};

    #[test]
    fn persists_an_exact_json_snapshot_by_package_and_rotates_its_revision() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        assert_eq!(
            serde_json::to_value(load(path, "cabinet").unwrap()).unwrap(),
            serde_json::json!({ "revision": null, "data": null })
        );
        assert!(!path.join(DATA_DIRECTORY).exists());

        let data = " [ {\"title\":\"Отчёт\"}, 1, null ] \n";
        let first = save(path, "cabinet", None, data).unwrap().revision;
        let second = save(path, "cabinet", Some(&first), data).unwrap().revision;
        let snapshot = load(path, "cabinet").unwrap();
        assert_ne!(first, second);
        assert_eq!(snapshot.revision.as_deref(), Some(second.as_str()));
        assert_eq!(snapshot.data.as_deref(), Some(data));
        assert!(load(path, "another-plugin").unwrap().data.is_none());
        assert!(load(path, "../another-plugin").is_err());
        assert!(
            fs::metadata(path.join(DATA_DIRECTORY).join("cabinet").join(STATE_FILE))
                .unwrap()
                .mode()
                & 0o077
                == 0
        );
    }

    #[test]
    fn concurrent_writers_cannot_both_commit_the_same_revision() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        let initial = save(path, "cabinet", None, "0").unwrap().revision;
        let expected = initial.as_str();
        let start = Barrier::new(2);
        let write = |data| {
            start.wait();
            save(path, "cabinet", Some(expected), data)
        };
        let (left, right) = thread::scope(|scope| {
            let left = scope.spawn(|| write("1"));
            let right = scope.spawn(|| write("2"));
            (left.join().unwrap(), right.join().unwrap())
        });
        let (winner, data) = match (left, right) {
            (Ok(winner), Err(error)) if error == CONFLICT => (winner, "1"),
            (Err(error), Ok(winner)) if error == CONFLICT => (winner, "2"),
            _ => panic!("expected exactly one write to commit"),
        };
        let snapshot = load(path, "cabinet").unwrap();
        assert_eq!(snapshot.revision.as_deref(), Some(winner.revision.as_str()));
        assert_eq!(snapshot.data.as_deref(), Some(data));
    }

    #[test]
    fn rejects_links_in_storage_without_touching_the_target() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), path.join(DATA_DIRECTORY)).unwrap();
        assert!(load(path, "cabinet").is_err());
        assert!(save(path, "cabinet", None, "{} ").is_err());
        assert!(!outside.path().join("cabinet").exists());
        fs::remove_file(path.join(DATA_DIRECTORY)).unwrap();

        save(path, "cabinet", None, "{} ").unwrap();
        let state = path.join(DATA_DIRECTORY).join("cabinet").join(STATE_FILE);
        let target = outside.path().join("preserved");
        fs::rename(&state, &target).unwrap();
        fs::hard_link(&target, &state).unwrap();
        let original = fs::read(&target).unwrap();
        assert!(load(path, "cabinet").is_err());
        assert!(save(path, "cabinet", None, "null").is_err());
        fs::remove_file(&state).unwrap();
        symlink(&target, &state).unwrap();
        assert!(load(path, "cabinet").is_err());
        assert!(save(path, "cabinet", None, "null").is_err());
        assert_eq!(fs::read(&target).unwrap(), original);
    }

    #[test]
    fn rejects_invalid_or_oversized_data_before_creating_the_store() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        assert!(save(path, "cabinet", None, "{not json}").is_err());
        assert!(save(path, "cabinet", None, &" ".repeat(MAX_DATA_BYTES + 1)).is_err());
        assert!(!path.join(DATA_DIRECTORY).exists());
    }
}
