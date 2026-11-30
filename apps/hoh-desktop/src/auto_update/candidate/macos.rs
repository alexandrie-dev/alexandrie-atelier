use super::{
    START_TIME_OFFSET, engine_status, kill_and_wait, pass_fd, record_engine_status, take_fd,
    unconfirmed_engine_exit,
};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::unix::{fs::FileExt, net::UnixStream, process::CommandExt},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

pub(in crate::auto_update) const ENGINE_BOOTSTRAP: &str = "--hoh-update-engine-bootstrap";
const START_ENGINE: u8 = 1;

pub(super) fn spawn_engine(
    status: &File,
    executable: OsString,
    args: impl Iterator<Item = OsString>,
) -> io::Result<Child> {
    // The bootstrap cannot exec the engine until its PID and start time are durable. If the
    // guard dies before writing them, the socket closes without the start message.
    let (mut guard, bootstrap) = UnixStream::pair()?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(ENGINE_BOOTSTRAP).process_group(0);
    pass_fd(&mut command, &bootstrap)?;
    let mut child = command.arg(executable).args(args).spawn()?;
    drop(bootstrap);
    let pid = child.id() as libc::pid_t;
    let start = (|| {
        let started = process_start_time(pid)?.ok_or_else(unconfirmed_engine_exit)?;
        status.write_all_at(&started.to_ne_bytes(), START_TIME_OFFSET)?;
        record_engine_status(status, pid)?;
        guard.write_all(&[START_ENGINE])
    })();
    if let Err(error) = start {
        kill_and_wait(&mut child)?;
        record_engine_status(status, 0)?;
        return Err(error);
    }
    Ok(child)
}

pub(in crate::auto_update) fn run_bootstrap(
    mut args: impl Iterator<Item = OsString>,
) -> io::Result<()> {
    let mut guard = UnixStream::from(take_fd(args.next().as_deref())?);
    let executable = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let mut message = [0];
    guard.read_exact(&mut message)?;
    if message != [START_ENGINE] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    drop(guard);
    Err(Command::new(executable).args(args).exec())
}

pub(in crate::auto_update) fn await_engine_stop(
    status: &File,
    deadline: Instant,
) -> io::Result<()> {
    let pid = engine_status(status)?;
    if pid == 0 {
        return Ok(());
    }
    if pid < 0 {
        // Earlier bundles wrote only an unconfirmed sentinel. A marker without identity
        // can still be cleared during recovery after a verified reboot.
        return Err(unconfirmed_engine_exit());
    }
    let mut started = [0; size_of::<u64>()];
    status.read_exact_at(&mut started, START_TIME_OFFSET)?;
    let started = u64::from_ne_bytes(started);
    if started == 0 {
        return Err(unconfirmed_engine_exit());
    }
    loop {
        if process_start_time(pid)? != Some(started) {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(unconfirmed_engine_exit());
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn same_boot_recovery_distinguishes_live_exited_and_unconfirmed_engines() {
        let status = tempfile::tempfile().unwrap();
        super::super::initialize_engine_status(&status).unwrap();
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let started = process_start_time(pid).unwrap().unwrap();
        status
            .write_all_at(&started.to_ne_bytes(), START_TIME_OFFSET)
            .unwrap();
        record_engine_status(&status, pid).unwrap();
        assert!(await_engine_stop(&status, Instant::now()).is_err());

        drop(child.stdin.take());
        child.wait().unwrap();
        await_engine_stop(&status, Instant::now()).unwrap();

        // A legacy status lacks enough identity information for same-boot recovery.
        record_engine_status(&status, -1).unwrap();
        assert!(await_engine_stop(&status, Instant::now()).is_err());
    }
}

fn process_start_time(pid: libc::pid_t) -> io::Result<Option<u64>> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let length = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if length == size {
        let info = unsafe { info.assume_init() };
        if info.pbi_pid != pid as u32
            || info.pbi_start_tvsec == 0
            || info.pbi_start_tvusec >= 1_000_000
        {
            return Err(unconfirmed_engine_exit());
        }
        return info
            .pbi_start_tvsec
            .checked_mul(1_000_000)
            .and_then(|seconds| seconds.checked_add(info.pbi_start_tvusec))
            .map(Some)
            .ok_or_else(unconfirmed_engine_exit);
    }
    if unsafe { libc::kill(pid, 0) } < 0
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    {
        Ok(None)
    } else {
        Err(unconfirmed_engine_exit())
    }
}
