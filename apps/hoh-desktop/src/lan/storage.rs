use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

use super::Result;

const MAX_FILE_BYTES: u64 = 256 * 1024;
pub const HOST_PROFILE: &str = "host.json";
pub const CLIENT_PROFILE: &str = "client.json";

#[derive(Clone)]
pub struct Store(PathBuf);

impl Store {
    pub fn new(app_data: &Path) -> Self {
        Self(app_data.join("lan-access"))
    }

    fn open_dir(&self) -> io::Result<File> {
        match DirBuilder::new().mode(0o700).create(&self.0) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&self.0)?;
        owner_only(&file, 0o700)?;
        Ok(file)
    }

    pub fn host_lock(&self) -> Result<File> {
        self.open_dir()?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.0.join("sharing.lock"))?;
        owner_only_file(&file)?;
        // SAFETY: flock borrows the open descriptor. Closing the file releases the lock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Another Atelier window is already sharing this profile.".into());
        }
        Ok(file)
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        self.open_dir()?;
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.0.join(name))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        owner_only_file(&file)?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err("LAN credentials file exceeds the size limit.".into());
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    pub fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        let dir = self.open_dir()?;
        let bytes = Zeroizing::new(serde_json::to_vec(value)?);
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err("LAN credentials file exceeds the size limit.".into());
        }
        let mut pending = tempfile::NamedTempFile::new_in(&self.0)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        pending.persist(self.0.join(name))?;
        // Keep the committed in-memory registry and disk in agreement after rename.
        // macOS may reject fsync on directories.
        let _ = dir.sync_all();
        Ok(())
    }

    pub fn forget_client(&self) -> Result<()> {
        let dir = self.open_dir()?;
        match std::fs::remove_file(self.0.join(CLIENT_PROFILE)) {
            Ok(()) => {
                let _ = dir.sync_all();
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }
}

fn owner_only(file: &File, mode: u32) -> io::Result<()> {
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no inputs or preconditions.
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o777 != mode {
        return Err(io::Error::other(
            "LAN credentials require owner-only access.",
        ));
    }
    Ok(())
}

fn owner_only_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::other(
            "LAN credentials must be a regular, private file.",
        ));
    }
    owner_only(file, 0o600)
}
