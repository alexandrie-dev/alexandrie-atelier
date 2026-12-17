use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::Path,
    process::Command,
};

use crate::github_download::{FIRST_NON_STDIO_FD, inherit_fd};

pub(super) struct InstanceLock(File);

impl InstanceLock {
    pub(super) fn acquire() -> io::Result<Option<Self>> {
        crate::desktop_lock::acquire().map(|lock| lock.map(Self))
    }

    pub(super) fn inherit(argument: Option<&OsStr>) -> io::Result<Self> {
        let file = File::from(take_fd(argument)?);
        let expected = crate::desktop_lock::open_lock()?.metadata()?;
        let inherited = file.metadata()?;
        if (inherited.dev(), inherited.ino()) != (expected.dev(), expected.ino()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        file.try_lock()?;
        Ok(Self(file))
    }

    pub(super) fn restart_command(&self, executable: &Path, mode: &str) -> io::Result<Command> {
        let mut command = Command::new(executable);
        command.arg(mode);
        pass_fd(&mut command, &self.0)?;
        Ok(command)
    }
}

pub(super) fn pass_fd(command: &mut Command, file: &impl AsRawFd) -> io::Result<()> {
    let descriptor = inherit_fd(command, file)?;
    command.arg(descriptor.to_string());
    Ok(())
}

pub(super) fn take_fd(argument: Option<&OsStr>) -> io::Result<OwnedFd> {
    let descriptor = argument
        .and_then(OsStr::to_str)
        .and_then(|value| value.parse::<RawFd>().ok())
        .filter(|descriptor| *descriptor >= FIRST_NON_STDIO_FD)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::FD_CLOEXEC != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if unsafe { libc::fcntl(descriptor, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor) })
}
