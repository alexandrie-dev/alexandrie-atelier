//! Keep each harness and its descendants in a per-session Windows Job Object.
#![allow(unsafe_code)]

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
    sync::{Arc, Mutex},
};
use tokio::process::Child;
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION,
            THREAD_SUSPEND_RESUME,
        },
    },
};

use super::lock;

#[derive(Clone)]
pub(super) struct Job(Arc<Mutex<Option<OwnedHandle>>>);

impl Job {
    pub(super) fn new() -> io::Result<Self> {
        // A null security-attributes pointer makes the returned handle non-inheritable.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Arc::new(Mutex::new(Some(job)))))
    }

    /// The caller creates the child suspended so it cannot start a process outside the job.
    pub(super) fn attach_and_resume(&self, child: &Child) -> io::Result<()> {
        let handle = child.raw_handle().ok_or(io::ErrorKind::NotFound)?;
        let pid = child.id().ok_or(io::ErrorKind::NotFound)?;
        let job = lock(&self.0);
        let job = job.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        resume_initial_thread(pid)
    }

    pub(super) fn close(&self) {
        let job = lock(&self.0).take();
        drop(job);
    }
}

fn resume_initial_thread(pid: u32) -> io::Result<()> {
    // Rust exposes the child process handle but closes CreateProcessW's thread handle.
    // The suspended process has one thread, and the Child keeps its process ID reserved.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        if entry.th32OwnerProcessID == pid {
            let raw = unsafe {
                OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                )
            };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
            if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
                return Err(io::ErrorKind::NotFound.into());
            }
            return match unsafe { ResumeThread(thread.as_raw_handle()) } {
                1 => Ok(()),
                u32::MAX => Err(io::Error::last_os_error()),
                _ => Err(io::Error::other("unexpected initial thread suspend count")),
            };
        }
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    Err(io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::{Frame, ProcessSpec, Supervisor, SupervisorLimits};
    use std::{path::PathBuf, time::Duration};
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    #[tokio::test]
    async fn closing_the_harness_job_stops_its_descendant() {
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let script = r#"
$child = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 120' -PassThru
[Console]::WriteLine(('{ "pid": ' + $child.Id + ' }'))
Start-Sleep -Seconds 120
"#;
        let supervisor = Supervisor::spawn(
            &ProcessSpec {
                program: powershell,
                args: ["-NoProfile", "-NonInteractive", "-Command", script]
                    .map(str::to_owned)
                    .to_vec(),
                cwd: None,
                cwd_identity: None,
                env: Vec::new(),
                env_remove: Vec::new(),
            },
            SupervisorLimits::default(),
            None,
        )
        .unwrap();
        let mut frames = supervisor.take_frames().unwrap();
        let Some(Frame::Message(message)) =
            tokio::time::timeout(Duration::from_secs(30), frames.recv())
                .await
                .unwrap()
        else {
            panic!("expected the child process ID")
        };
        let pid = u32::try_from(message["pid"].as_u64().unwrap()).unwrap();
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!raw.is_null(), "child must still be running");
        let child = unsafe { OwnedHandle::from_raw_handle(raw) };

        tokio::time::timeout(
            Duration::from_secs(10),
            supervisor.terminate(Duration::ZERO),
        )
        .await
        .unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(child.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0
        );
    }
}
