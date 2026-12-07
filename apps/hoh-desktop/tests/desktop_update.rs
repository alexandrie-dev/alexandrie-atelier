#![cfg(all(target_os = "linux", feature = "desktop"))]

use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const OLD: &str = env!("CARGO_PKG_VERSION");
const NEW: &str = "99.0.0";

const READY_CANDIDATE: &str = r#"#!/bin/bash
set -eu
test "$1" = '--hoh-update-candidate-fd'
lifecycle=$3
IFS= read -r -n 1 -u "$lifecycle" request
test "$request" = $'\001'
printf '\000\000\000\000\000\000\000\001' >&"$lifecycle"
IFS= read -r -n 1 -u "$lifecycle" committed
test "$committed" = $'\002'
printf 'acknowledged\n' > "$HOME/commit-receipt"
"#;

struct InstallationFixture {
    root: tempfile::TempDir,
    active: PathBuf,
    staged: PathBuf,
    user_data: PathBuf,
}

impl InstallationFixture {
    fn new(candidate: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join("app");
        let staged = root.path().join(".hoh-update-fixture");
        let candidate_bundle = staged
            .join("unpacked")
            .join(format!("HoH-linux-{}", std::env::consts::ARCH))
            .join("app");
        fs::create_dir(&active).unwrap();
        fs::create_dir_all(&candidate_bundle).unwrap();
        fs::copy(
            env!("CARGO_BIN_EXE_hoh-desktop"),
            active.join("hoh-desktop"),
        )
        .unwrap();
        fs::write(active.join(".hoh-release"), format!("{OLD}\n")).unwrap();
        fs::write(active.join("hoh"), b"previous engine").unwrap();
        fs::write(candidate_bundle.join(".hoh-release"), format!("{NEW}\n")).unwrap();
        fs::write(candidate_bundle.join("hoh"), b"updated engine").unwrap();
        let candidate_binary = candidate_bundle.join("hoh-desktop");
        fs::write(&candidate_binary, candidate).unwrap();
        fs::set_permissions(&candidate_binary, fs::Permissions::from_mode(0o700)).unwrap();

        let user_data = root.path().join("profile/data/local.hoh.desktop");
        fs::create_dir_all(&user_data).unwrap();
        fs::write(user_data.join("chat.json"), b"existing conversation").unwrap();
        Self {
            root,
            active,
            staged,
            user_data,
        }
    }

    fn update(&self, parent_exited_cleanly: bool, expect_commit: bool) -> Output {
        let home = self.root.path().join("profile");
        let state = home.join(".local/state/local.hoh.desktop");
        fs::create_dir_all(&state).unwrap();
        let instance = create_lock(&state.join("desktop.lock"));
        let hash = hoh_protocol::approval::hex(&Sha256::digest(b"app")[..12]);
        let gate = create_lock(&self.root.path().join(format!(".hoh-{hash}-update.lock")));
        let lease = File::open(self.active.join(".hoh-release")).unwrap();
        lease.try_lock().unwrap();
        let (mut parent, worker) = UnixStream::pair().unwrap();
        let fds = [instance.as_raw_fd(), gate.as_raw_fd()];
        let diagnostics = self.root.path().join("worker.stderr");
        let mut command = Command::new(self.active.join("hoh-desktop"));
        command
            .process_group(0)
            .arg("--hoh-update-worker")
            .args(fds.map(|fd| fd.to_string()))
            .arg(&self.staged)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .stdin(lease)
            .stdout(Stdio::from(OwnedFd::from(worker)))
            .stderr(if expect_commit {
                Stdio::piped()
            } else {
                File::create(&diagnostics).unwrap().into()
            });
        unsafe {
            command.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        drop(command);
        if parent_exited_cleanly {
            parent.write_all(&[1]).unwrap();
        }
        drop(parent);
        if expect_commit {
            return child.wait_with_output().unwrap();
        }
        let process_group = -(child.id() as i32);
        let status = child.wait().unwrap();
        // A recovered desktop is headless here and cannot block on the worker's diagnostics.
        unsafe { libc::kill(process_group, libc::SIGTERM) };
        Output {
            status,
            stdout: Vec::new(),
            stderr: fs::read(diagnostics).unwrap(),
        }
    }

    fn assert_installation(&self, version: &str, engine: &[u8]) {
        assert_eq!(
            fs::read_to_string(self.active.join(".hoh-release"))
                .unwrap()
                .trim(),
            version
        );
        assert_eq!(fs::read(self.active.join("hoh")).unwrap(), engine);
        assert_eq!(
            fs::read(self.user_data.join("chat.json")).unwrap(),
            b"existing conversation"
        );
        assert!(!self.staged.exists());
        for entry in self.root.path().read_dir().unwrap() {
            let entry = entry.unwrap();
            assert!(
                !entry.file_name().to_string_lossy().contains("-rollback"),
                "{}",
                entry.path().display()
            );
        }
    }
}

fn create_lock(path: &Path) -> File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    file.try_lock().unwrap();
    file
}

#[test]
fn worker_exchanges_both_binaries_only_after_the_parent_and_candidate_confirm() {
    let update = InstallationFixture::new(READY_CANDIDATE);
    let result = update.update(true, true);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    update.assert_installation(NEW, b"updated engine");
    assert_eq!(
        fs::read(update.root.path().join("profile/commit-receipt")).unwrap(),
        b"acknowledged\n"
    );

    let missing_shutdown = InstallationFixture::new(READY_CANDIDATE);
    let result = missing_shutdown.update(false, false);
    assert!(!result.status.success());
    let diagnostics = String::from_utf8_lossy(&result.stderr);
    assert!(
        diagnostics.contains("could not confirm the previous Atelier shut down"),
        "{diagnostics}"
    );
    missing_shutdown.assert_installation(OLD, b"previous engine");
}

#[test]
fn worker_restores_the_complete_previous_release_when_the_candidate_exits_during_startup() {
    let update = InstallationFixture::new("#!/bin/sh\nexit 1\n");
    let old_inode = fs::metadata(&update.active).unwrap();
    let result = update.update(true, false);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    update.assert_installation(OLD, b"previous engine");
    use std::os::unix::fs::MetadataExt;
    assert_eq!(fs::metadata(&update.active).unwrap().ino(), old_inode.ino());
    assert!(!update.root.path().join("profile/commit-receipt").exists());
}
