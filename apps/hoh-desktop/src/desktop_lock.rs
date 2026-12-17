//! Both Linux shells must hold the same lock for the entire engine lifetime.
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::unix::fs::OpenOptionsExt,
};

pub(crate) fn open_lock() -> io::Result<File> {
    let home = std::env::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory unavailable"))?;
    #[cfg(target_os = "linux")]
    let directory = home.join(".local/state/local.hoh.desktop");
    #[cfg(target_os = "macos")]
    let directory = home.join("Library/Application Support/local.hoh.desktop");
    fs::create_dir_all(&directory)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("desktop.lock"))
}

pub(crate) fn acquire() -> io::Result<Option<File>> {
    let file = open_lock()?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
