//! Kernel write ownership. The stable lock file is never unlinked.
use crate::{
    Result,
    io::{FileSystem, IoHook, IoOperation, NodeFileError, fs_error, is_not_found, lock},
};
use hoh_session::SessionId;
use hoh_session_persistence::SessionAlreadyOwnedError;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{fs::File, sync::Mutex};
pub const LEASE_FILENAME: &str = "session.lock";
pub struct SessionWriteLease {
    file: Mutex<Option<File>>,
    fs: FileSystem,
    path: String,
}
impl SessionWriteLease {
    pub async fn acquire(dir: &str, id: &SessionId) -> Result<Self> {
        Self::acquire_with_io_hook(dir, id, None).await
    }
    pub async fn acquire_with_io_hook(
        dir: &str,
        id: &SessionId,
        hook: Option<IoHook>,
    ) -> Result<Self> {
        let fs = FileSystem { hook };
        #[cfg(unix)]
        let path = crate::native_path::join(&[dir, LEASE_FILENAME]);
        fs.mkdir(dir).await?;
        // Pin the session directory without following a final symlink before creating the lock.
        #[cfg(unix)]
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW).bits() as i32,
            )
            .open(dir)?;
        #[cfg(windows)]
        let directory = crate::windows::pin_directory(std::path::Path::new(dir))?;
        // Windows cannot rename a directory with an open descendant. Keep the
        // lease in the project directory so a trash move retains ownership.
        #[cfg(windows)]
        let (_project, lease) = {
            let session = crate::windows::path_for_handle(&directory)?;
            let project = session
                .parent()
                .ok_or_else(|| std::io::Error::other("session directory has no parent"))?;
            let project = crate::windows::pin_directory(project)?;
            let session_name = session
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or_else(|| std::io::Error::other("session directory has no UTF-8 name"))?;
            let lease = crate::windows::path_for_handle(&project)?
                .join(format!(".{session_name}-{LEASE_FILENAME}"));
            (project, lease)
        };
        #[cfg(windows)]
        let path = lease.to_string_lossy().into_owned();
        for _ in 0..3 {
            fs.hook(IoOperation::Open, &path, None, false, None).await?;
            #[cfg(unix)]
            let directory = directory.try_clone()?;
            #[cfg(unix)]
            let opening = tokio::task::spawn_blocking(move || {
                use rustix::fs::{Mode, OFlags, openat};
                // Never follow a lock symlink or modify an existing file before ownership.
                openat(
                    directory,
                    LEASE_FILENAME,
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::NOFOLLOW
                        | OFlags::NONBLOCK
                        | OFlags::CLOEXEC,
                    Mode::from_bits_truncate(0o666),
                )
                .map(File::from)
                .map_err(std::io::Error::from)
            });
            #[cfg(windows)]
            let opening = {
                let lease = lease.clone();
                tokio::task::spawn_blocking(move || crate::windows::open_lease(&lease))
            };
            let file = opening
                .await?
                .map_err(|e| fs_error(e, "open", &path, None))?;
            fs.hook(IoOperation::Open, &path, None, true, None).await?;
            let checked = async {
                fs.hook(IoOperation::Flock, &path, None, false, None)
                    .await?;
                let (file, result) = tokio::task::spawn_blocking(move || {
                    #[cfg(unix)]
                    let result = hoh_node_addon_system::try_lock_exclusive(&file)
                        .and_then(|()| file.metadata());
                    #[cfg(windows)]
                    let result = file
                        .try_lock()
                        .map_err(std::io::Error::from)
                        .and_then(|()| crate::windows::identity(&file));
                    (file, result)
                })
                .await?;
                let held = result.map_err(|e| fs_error(e, "flock", &path, None))?;
                #[cfg(unix)]
                if !held.is_file() {
                    return Err(std::io::Error::other(format!(
                        "session lock is not a regular file: {path}"
                    ))
                    .into());
                }
                fs.hook(IoOperation::Flock, &path, None, true, None).await?;
                #[cfg(unix)]
                let current = fs
                    .metadata(&path)
                    .await
                    .map(|meta| (meta.dev(), meta.ino()));
                #[cfg(unix)]
                let held = (held.dev(), held.ino());
                #[cfg(windows)]
                let current = fs
                    .identity(&path)
                    .await
                    .map(|identity| (identity.dev, identity.ino));
                #[cfg(windows)]
                let held = (held.dev, held.ino);
                let current = match current {
                    Ok(current) => Some(current),
                    Err(e) if is_not_found(e.as_ref()) => None,
                    Err(e) => return Err(e),
                };
                if current == Some(held) {
                    Ok(Some(file))
                } else {
                    drop(file);
                    fs.hook(IoOperation::Close, &path, None, false, None)
                        .await?;
                    fs.hook(IoOperation::Close, &path, None, true, None).await?;
                    Ok(None)
                }
            }
            .await;
            match checked {
                Ok(Some(file)) => {
                    return Ok(Self {
                        file: Mutex::new(Some(file)),
                        fs,
                        path,
                    });
                }
                Ok(None) => {}
                Err(failure) => {
                    // The descriptor has left the failed attempt; source awaits close before rethrow.
                    fs.hook(IoOperation::Close, &path, None, false, None)
                        .await?;
                    fs.hook(IoOperation::Close, &path, None, true, None).await?;
                    let contention = failure
                        .downcast_ref::<NodeFileError>()
                        .is_some_and(|e| matches!(e.code, Some("EAGAIN" | "EWOULDBLOCK")))
                        || failure
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock);
                    if contention {
                        return Err(Box::new(SessionAlreadyOwnedError::new(id.clone())));
                    }
                    return Err(failure);
                }
            }
        }
        Err(Box::new(SessionAlreadyOwnedError::new(id.clone())))
    }
    pub async fn release(&self) -> Result<()> {
        let file = lock(&self.file).take();
        if file.is_none() {
            return Ok(());
        }
        drop(file);
        self.fs
            .hook(IoOperation::Close, &self.path, None, false, None)
            .await?;
        self.fs
            .hook(IoOperation::Close, &self.path, None, true, None)
            .await
    }
}
