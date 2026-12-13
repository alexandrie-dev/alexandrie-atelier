//! Private, bounded copies of the external images shown in conversations.
#[cfg(any(feature = "desktop", feature = "electron", test))]
use super::IMAGE_SNAPSHOT_DIRECTORY;
use super::MAX_IMAGE_BYTES;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[cfg(any(feature = "desktop", feature = "electron", test))]
const MAX_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(any(feature = "desktop", feature = "electron", test))]
const MAX_ENTRIES: usize = 2048;
const PENDING: &str = "writing";

pub(crate) struct ImageSnapshots {
    directory: PathBuf,
    max_bytes: u64,
    max_entries: usize,
}

impl ImageSnapshots {
    #[cfg(any(feature = "desktop", feature = "electron", test))]
    pub(crate) fn new(app_data: &Path) -> Self {
        Self {
            directory: app_data.join(IMAGE_SNAPSHOT_DIRECTORY),
            max_bytes: MAX_BYTES,
            max_entries: MAX_ENTRIES,
        }
    }

    fn path(&self, session_id: &str, requested: &str) -> PathBuf {
        let mut hash = Sha256::new();
        hash.update((session_id.len() as u64).to_le_bytes());
        hash.update(session_id.as_bytes());
        hash.update(requested.as_bytes());
        self.directory.join(format!(
            "{}.image",
            hoh_protocol::approval::hex(&hash.finalize())
        ))
    }

    pub(super) fn remember(&self, session_id: &str, requested: &str, bytes: &[u8]) {
        let _ = self.save(self.path(session_id, requested), bytes);
    }

    fn save(&self, path: PathBuf, bytes: &[u8]) -> io::Result<()> {
        let size = bytes.len() as u64;
        if size == 0 || size > self.max_bytes || size > MAX_IMAGE_BYTES {
            return Ok(());
        }
        match DirBuilder::new().mode(0o700).create(&self.directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let directory = self.open_directory()?;
        lock_directory(&directory)?;
        if self.open_file(&path).is_ok() {
            // Keep the first validated copy, even when another run reuses the source path.
            return Ok(());
        }

        let pending = self.directory.join(PENDING);
        if let Err(error) = fs::remove_file(&pending)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        let result = (|| {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&pending)?;
            file.write_all(bytes)?;
            file.sync_data()?;
            self.make_room(size)?;
            fs::rename(&pending, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&pending);
        }
        result
    }

    fn make_room(&self, size: u64) -> io::Result<()> {
        let mut used = 0_u64;
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "image")
            {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            used = used.saturating_add(metadata.len());
            entries.push((metadata.modified()?, path, metadata.len()));
        }
        if entries.len() < self.max_entries && used.saturating_add(size) <= self.max_bytes {
            return Ok(());
        }
        entries.sort_unstable();
        let mut count = entries.len();
        for (_, path, entry_size) in entries {
            fs::remove_file(path)?;
            used = used.saturating_sub(entry_size);
            count -= 1;
            if count < self.max_entries && used.saturating_add(size) <= self.max_bytes {
                break;
            }
        }
        Ok(())
    }

    fn open_directory(&self) -> io::Result<File> {
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.directory)?;
        if !private(&directory.metadata()?) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(directory)
    }

    fn open_file(&self, path: &Path) -> io::Result<(File, Metadata)> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || !private(&metadata)
            || metadata.nlink() != 1
            || !(1..=MAX_IMAGE_BYTES).contains(&metadata.len())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((file, metadata))
    }

    pub(super) fn load(&self, session_id: &str, requested: &str) -> Option<(Vec<u8>, Metadata)> {
        let _directory = self.open_directory().ok()?;
        let (file, metadata) = self.open_file(&self.path(session_id, requested)).ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 == metadata.len()).then_some((bytes, metadata))
    }
}

// The same profile can be opened by multiple processes. Keep the staging name and budget
// exclusive until the directory handle closes, including after a crash.
fn lock_directory(directory: &File) -> io::Result<()> {
    loop {
        // SAFETY: the descriptor belongs to a live File and LOCK_EX is a valid flock operation.
        if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn private(metadata: &Metadata) -> bool {
    // SAFETY: geteuid takes no arguments and returns the current effective user ID.
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_asset::tests::Scratch;

    #[test]
    fn failed_snapshot_stage_can_retry_without_hiding_existing_images() {
        let scratch = Scratch::new("snapshot-stage-retry");
        let store = ImageSnapshots::new(&scratch.0);
        let session = "conversation";
        let retained_path = "/retained.png";
        let new_path = "/new.png";
        store.remember(session, retained_path, b"retained");

        let pending = store.directory.join(PENDING);
        fs::create_dir(&pending).unwrap();
        fs::write(pending.join("owner-data"), b"keep existing contents").unwrap();
        store.remember(session, new_path, b"unpublished");
        let reopened = ImageSnapshots::new(&scratch.0);
        assert!(reopened.load(session, new_path).is_none());
        assert_eq!(
            reopened.load(session, retained_path).unwrap().0,
            b"retained"
        );
        assert_eq!(
            fs::read(pending.join("owner-data")).unwrap(),
            b"keep existing contents"
        );

        fs::remove_dir_all(&pending).unwrap();
        reopened.remember(session, new_path, b"verified retry");
        assert_eq!(store.load(session, new_path).unwrap().0, b"verified retry");
        assert_eq!(store.load(session, retained_path).unwrap().0, b"retained");
        assert!(!pending.exists());
    }

    #[test]
    fn bounds_image_count_and_bytes() {
        let scratch = Scratch::new("snapshot-bound");
        let store = ImageSnapshots {
            max_bytes: 7,
            max_entries: 2,
            ..ImageSnapshots::new(&scratch.0)
        };
        store.remember("chat", "/a.png", b"one");
        store.remember("chat", "/b.png", b"two");
        store.remember("chat", "/c.png", b"four");
        let entries = fs::read_dir(&store.directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.metadata().unwrap().len())
                .sum::<u64>(),
            7
        );
        store.remember("chat", "/d.png", b"large");
        assert_eq!(fs::read_dir(&store.directory).unwrap().count(), 1);
        assert_eq!(store.load("chat", "/d.png").unwrap().0, b"large");
    }
}
