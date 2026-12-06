use crate::native::Host;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindow, ipc::Channel};

const VERSION: &str = "0.1.1";
const PROJECT: &str = "alexandrie-dev/ah-plugins";
const MARKER: &str = "atelier-memory-managed.json";
const SETTINGS: &str = "atelier-memory.json";
const MAX_SETTINGS: u64 = 64 * 1024;
const MAX_ARCHIVE: u64 = 24 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    title: &'static str,
    commands: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    version: &'static str,
    platform: &'static str,
    endpoint: Option<String>,
    credential_ref: Option<String>,
    steps: Vec<Step>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    step: usize,
    command: String,
    received_bytes: Option<u64>,
    total_bytes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Connection {
    endpoint: String,
    credential_ref: Option<String>,
}

struct Package {
    target: &'static str,
    entry: String,
    size: u64,
    digest: &'static str,
    download_url: String,
}

impl Package {
    fn current() -> Result<Self, String> {
        // Match the native smoke-tested artifacts published for this release.
        let (target, size, digest) =
            match (std::env::consts::OS, std::env::consts::ARCH) {
                ("linux", "x86_64") => (
                    "linux-x86_64",
                    2_613_052,
                    "01febdfd51f7355135351275df39088409f5ae08107c3329aeb544cae5197ae5",
                ),
                ("linux", "aarch64") => (
                    "linux-aarch64",
                    2_420_983,
                    "02c9f16e3109cb2f4f4f0fcd326a49e8a35ef42cf29f939c1d18ced96891a42b",
                ),
                ("macos", "aarch64") => (
                    "darwin-arm64",
                    2_430_184,
                    "b9ca3bc0e0a2c6b9713f35a66a21a349fb5bb88425a2b26ea8ee84657a7b7b35",
                ),
                ("windows", "x86_64") => (
                    "windows-x86_64",
                    2_106_712,
                    "37bfd17ffddb5f39bc4123335796e142f42a9e8a533aa9c34a5b22b0a510d5a8",
                ),
                _ => return Err(
                    "Mem0 supports Linux x86-64 and ARM64, macOS Apple Silicon, and Windows x64."
                        .into(),
                ),
            };
        let asset = format!("atelier-mem0-{VERSION}-{target}.tar.gz");
        Ok(Self {
            target,
            size,
            digest,
            entry: format!("mem0/bin/atelier-mem0{}", std::env::consts::EXE_SUFFIX),
            download_url: format!(
                "https://github.com/{PROJECT}/releases/download/mem0-v{VERSION}/{asset}"
            ),
        })
    }

    fn fetch_archive(&self) -> Operation {
        curl(&self.download_url, self.size, "release.tar.gz")
    }

    fn extract(&self) -> Operation {
        Operation::new("tar", &["-xOzf", "release.tar.gz", &self.entry])
    }

    fn start(&self, home: &Path, binary: &Path) -> String {
        format!("{:?} serve {:?} --managed-stdio", binary, home)
    }

    fn plan(&self, home: &Path) -> Result<Plan, String> {
        let (_, settings) = read_settings(home)?;
        Ok(Plan {
            version: VERSION,
            platform: self.target,
            endpoint: settings["endpoint"].as_str().map(str::to_owned),
            credential_ref: settings["credentialRef"].as_str().map(str::to_owned),
            steps: vec![
                Step {
                    title: "Download release",
                    commands: vec![self.fetch_archive().display()],
                },
                Step {
                    title: "Extract verified release",
                    commands: vec![self.extract().display()],
                },
                Step {
                    title: "Start Mem0",
                    commands: vec![self.start(
                        home,
                        &home.join(format!(
                            "atelier-mem0-<SHA256>{}",
                            std::env::consts::EXE_SUFFIX
                        )),
                    )],
                },
            ],
        })
    }
}

struct Operation {
    executable: String,
    args: Vec<String>,
}

impl Operation {
    fn new(command: &str, args: &[&str]) -> Self {
        Self {
            executable: format!("{command}{}", std::env::consts::EXE_SUFFIX),
            args: args.iter().map(|arg| (*arg).into()).collect(),
        }
    }

    fn display(&self) -> String {
        let mut command = self.executable.clone();
        for arg in &self.args {
            command.push(' ');
            if arg
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_:./".contains(&byte))
            {
                command.push_str(arg);
            } else {
                command.push_str(&format!("{arg:?}"));
            }
        }
        command
    }

    fn command(&self, directory: &Path) -> Result<Command, String> {
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let root =
                std::env::var_os("SystemRoot").ok_or("Windows system directory is unavailable.")?;
            let mut command =
                Command::new(PathBuf::from(root).join("System32").join(&self.executable));
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new(Path::new("/usr/bin").join(&self.executable));
        command
            .args(&self.args)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        Ok(command)
    }

    fn run(
        &self,
        directory: &Path,
        stdout: Stdio,
        limit: Duration,
        mut on_tick: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let mut child = self
            .command(directory)?
            .stdout(stdout)
            .spawn()
            .map_err(|error| format!("Could not start {} ({error}).", self.executable))?;
        let deadline = Instant::now() + limit;
        loop {
            let status = match child.try_wait() {
                Ok(status) => status,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("Could not check {} ({error}).", self.executable));
                }
            };
            if let Err(error) = on_tick() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            if let Some(status) = status {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("{} exited with {status}.", self.executable))
                };
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} timed out.", self.executable));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn curl(url: &str, max_bytes: u64, destination: &str) -> Operation {
    Operation::new(
        "curl",
        &[
            "--disable",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            "90",
            "--max-redirs",
            "5",
            "--max-filesize",
            &max_bytes.to_string(),
            "--output",
            destination,
            "--",
            url,
        ],
    )
}

fn bytes(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    use io::Read;
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > max {
        return Err("Unexpected file type or size in Mem0 setup.".into());
    }
    let mut result = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(max + 1).read_to_end(&mut result))
        .map_err(|error| error.to_string())?;
    if result.len() as u64 > max {
        return Err("A Mem0 setup file exceeded the size limit.".into());
    }
    Ok(result)
}

fn optional_bytes(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => bytes(path, limit).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn read_settings(home: &Path) -> Result<(Option<Vec<u8>>, Value), String> {
    let saved = optional_bytes(&home.join(SETTINGS), MAX_SETTINGS)?;
    let value = match &saved {
        Some(content) => serde_json::from_slice::<Value>(content)
            .map_err(|_| "Mem0 settings contain invalid JSON.")?,
        None => json!({}),
    };
    if !value.is_object() {
        return Err("Mem0 settings must be a JSON object.".into());
    }
    Ok((saved, value))
}

fn put_file(home: &Path, name: &str, content: &[u8], executable: bool) -> Result<(), String> {
    use io::Write;
    let mut file = tempfile::NamedTempFile::new_in(home).map_err(|error| error.to_string())?;
    file.write_all(content).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist(home.join(name))
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn restore(home: &Path, name: &str, saved: Option<Vec<u8>>) -> Result<(), String> {
    match saved {
        Some(content) => put_file(home, name, &content, false),
        None => fs::remove_file(home.join(name)).map_err(|error| error.to_string()),
    }
}

fn record_settings(value: &mut Value, connection: Connection) -> Result<Vec<u8>, String> {
    let url =
        url::Url::parse(connection.endpoint.trim()).map_err(|_| "Enter a Mem0 REST API URL.")?;
    let local = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(domain)) => domain == "localhost",
        None => false,
    };
    if url.host().is_none()
        || !(url.scheme() == "https" || url.scheme() == "http" && local)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 2048
    {
        return Err("Use an HTTPS Mem0 URL or local HTTP without credentials in the URL.".into());
    }
    let credential = connection
        .credential_ref
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if credential.is_some_and(|value| {
        !value.starts_with("MEM0_")
            || value.len() > 128
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }) {
        return Err(
            "Use a dedicated Mem0 credential reference starting with MEM0_ and containing only letters, numbers and underscores.".into(),
        );
    }
    value["enabled"] = json!(true);
    value["endpoint"] = json!(url.as_str());
    match credential {
        Some(reference) => value["credentialRef"] = json!(reference),
        None => {
            value
                .as_object_mut()
                .expect("settings object")
                .remove("credentialRef");
        }
    }
    serde_json::to_vec_pretty(value).map_err(|error| error.to_string())
}

fn download(package: &Package, staged: &Path, progress: &impl Fn(Progress)) -> Result<(), String> {
    let command = package.fetch_archive();
    let path = staged.join("release.tar.gz");
    let display = command.display();
    let mut previous = None;
    command.run(staged, Stdio::null(), Duration::from_secs(95), || {
        let received = fs::metadata(&path).map_or(0, |file| file.len().min(package.size));
        if fs::metadata(&path).is_ok_and(|file| file.len() > package.size) {
            return Err("The download exceeded the size of the pinned Mem0 archive.".into());
        }
        if previous != Some(received) {
            previous = Some(received);
            progress(Progress {
                step: 0,
                command: display.clone(),
                received_bytes: Some(received),
                total_bytes: Some(package.size),
            });
        }
        Ok(())
    })?;
    let archive = bytes(&path, MAX_ARCHIVE)?;
    if archive.len() as u64 != package.size
        || hoh_protocol::approval::hex(&Sha256::digest(archive)) != package.digest
    {
        return Err("The downloaded Mem0 archive failed SHA-256 verification.".into());
    }
    Ok(())
}

fn install(
    home: &Path,
    connection: Connection,
    progress: impl Fn(Progress),
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let setup = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("atelier-memory-setup.lock"))
        .map_err(|error| error.to_string())?;
    setup.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => "Mem0 setup is already running for this profile.".into(),
        fs::TryLockError::Error(error) => error.to_string(),
    })?;
    let package = Package::current()?;
    let (_, mut settings) = read_settings(home)?;
    record_settings(
        &mut settings,
        Connection {
            endpoint: connection.endpoint.clone(),
            credential_ref: connection.credential_ref.clone(),
        },
    )?;
    let staging = tempfile::tempdir_in(home).map_err(|error| error.to_string())?;
    download(&package, staging.path(), &progress)?;
    let command = package.extract();
    progress(Progress {
        step: 1,
        command: command.display(),
        received_bytes: None,
        total_bytes: None,
    });
    let binary =
        tempfile::NamedTempFile::new_in(staging.path()).map_err(|error| error.to_string())?;
    command.run(
        staging.path(),
        Stdio::from(binary.reopen().map_err(|error| error.to_string())?),
        Duration::from_secs(30),
        || {
            if fs::metadata(binary.path()).is_ok_and(|file| file.len() > MAX_ARCHIVE) {
                return Err("The extracted Mem0 executable exceeded its size limit.".into());
            }
            Ok(())
        },
    )?;
    let binary = bytes(binary.path(), MAX_ARCHIVE)?;
    if binary.is_empty() {
        return Err("The extracted Mem0 executable is empty.".into());
    }

    let digest = hoh_protocol::approval::hex(&Sha256::digest(&binary));
    let name = format!("atelier-mem0-{digest}{}", std::env::consts::EXE_SUFFIX);
    let executable = home.join(&name);
    if optional_bytes(&executable, MAX_ARCHIVE)?.as_deref() != Some(&binary) {
        put_file(home, &name, &binary, true)?;
    }
    let old_marker = optional_bytes(&home.join(MARKER), MAX_SETTINGS)?;
    let (old_settings, mut settings) = read_settings(home)?;
    let settings = record_settings(&mut settings, connection)?;
    let mut activation = [0; 16];
    getrandom::fill(&mut activation).map_err(|error| error.to_string())?;
    let marker = serde_json::to_vec(&json!({
        "version": VERSION,
        "executable_sha256": digest,
        "activation": hoh_protocol::approval::hex(&activation),
    }))
    .map_err(|error| error.to_string())?;
    progress(Progress {
        step: 2,
        command: package.start(home, &executable),
        received_bytes: None,
        total_bytes: None,
    });

    put_file(home, SETTINGS, &settings, false)?;
    let activate = put_file(home, MARKER, &marker, false).and_then(|()| verify());
    if let Err(error) = activate {
        let settings_result = restore(home, SETTINGS, old_settings);
        let marker_result = if home.join(MARKER).exists() || old_marker.is_some() {
            restore(home, MARKER, old_marker)
        } else {
            Ok(())
        };
        settings_result.and(marker_result).map_err(|restore| {
            format!("{error} Could not restore the previous configuration ({restore}).")
        })?;
        return Err(error);
    }
    Ok(())
}

fn engine_home(window: &WebviewWindow) -> Result<PathBuf, String> {
    if window.label() != "main" {
        return Err("Mem0 setup is only available to the main Atelier window.".into());
    }
    #[cfg(windows)]
    let profile = window.app_handle().path().app_local_data_dir();
    #[cfg(not(windows))]
    let profile = window.app_handle().path().app_data_dir();
    profile
        .map(|path| path.join("engine"))
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn memory_setup_plan(window: WebviewWindow) -> Result<Plan, String> {
    Package::current()?.plan(&engine_home(&window)?)
}

#[tauri::command]
pub async fn memory_setup(
    window: WebviewWindow,
    connection: Connection,
    on_progress: Channel<Progress>,
) -> Result<(), String> {
    let home = engine_home(&window)?;
    let engine = window.state::<Host>().engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        install(&home, connection, |event| { let _ = on_progress.send(event); }, || {
            let result = engine.request("hoh/plugins/list", json!({}))?;
            if result.as_array().is_some_and(|plugins| plugins.iter().any(|plugin|
                plugin["id"] == "mem0" && plugin["manifest"]["version"] == VERSION
            )) {
                Ok(())
            } else {
                Err("Atelier could not start the installed Mem0 service. Check the connection settings and try again.".into())
            }
        })
    }).await.map_err(|_| "Mem0 setup was interrupted.")?
}
