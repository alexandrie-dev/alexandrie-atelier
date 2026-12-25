//! Desktop-only installs. The renderer chooses an agent, never a URL, command or path.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Driver {
    ClaudeAgent,
    Codex,
    Pi,
    Kimi,
}

impl Driver {
    fn name(self) -> &'static str {
        match self {
            Self::ClaudeAgent => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::Kimi => "kimi",
        }
    }

    fn program(self, dir: &Path) -> PathBuf {
        let suffix = if cfg!(windows) && matches!(self, Self::Pi) {
            ".cmd"
        } else {
            env::consts::EXE_SUFFIX
        };
        dir.join("bin").join(format!("{}{suffix}", self.name()))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    driver: Driver,
    action: Action,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Install,
    Locate,
}

#[derive(Deserialize)]
struct Artifact {
    url: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Platform {
    claude: Artifact,
    codex: Artifact,
    kimi: Artifact,
    node: Artifact,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    platforms: HashMap<String, Platform>,
    pi_package: Artifact,
    pi_lock: Artifact,
    pi_integrity: HashMap<String, String>,
}

fn root(home: &Path) -> PathBuf {
    home.join("harnesses")
}

// Include future installs from the first engine launch. Existing commands keep precedence.
pub(crate) fn add_to_path(command: &mut Command, home: &Path) {
    let path = command
        .get_envs()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .and_then(|(_, v)| v.map(|value| value.to_owned()))
        .or_else(|| env::var_os("PATH"))
        .unwrap_or_default();
    let bins = [Driver::Pi, Driver::ClaudeAgent, Driver::Codex, Driver::Kimi]
        .map(|driver| root(home).join(driver.name()).join("bin"));
    if let Ok(value) = env::join_paths(env::split_paths(&path).chain(bins)) {
        command.env("PATH", value);
    }
}

pub(crate) fn setup(home: &Path, request: Request) -> Result<Option<PathBuf>, String> {
    let driver = request.driver;
    let target = root(home).join(driver.name());
    let program = driver.program(&target);
    if matches!(request.action, Action::Locate) {
        return Ok(program.is_file().then_some(program));
    }
    let catalog: Catalog = serde_json::from_str(include_str!("harness_setup/releases.json"))
        .map_err(|_| "Invalid installer catalog.")?;
    let platform = catalog
        .platforms
        .get(&format!("{}-{}", env::consts::OS, env::consts::ARCH))
        .ok_or("Automatic installation is not available on this platform.")?;
    publish(&root(home), driver, |temp, package| {
        let binary = driver.program(package);
        fs::create_dir_all(package.join("bin")).map_err(storage)?;
        match driver {
            Driver::Pi => install_pi(&catalog, &platform.node, temp, package, &binary)?,
            Driver::Codex => {
                let archive = temp.join("codex.tar.gz");
                download(&platform.codex, &archive)?;
                extract(&archive, package)?;
                executable(
                    &package
                        .join("bin")
                        .join(format!("codex-code-mode-host{}", env::consts::EXE_SUFFIX)),
                )?;
            }
            Driver::ClaudeAgent => download(&platform.claude, &binary)?,
            Driver::Kimi => download(&platform.kimi, &binary)?,
        }
        executable(&binary)
    })?;
    Ok(Some(program))
}

fn storage(err: io::Error) -> String {
    format!("Could not store the CLI in the Atelier profile ({err}).")
}

fn publish(
    root: &Path,
    driver: Driver,
    prepare: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<(), String> {
    fs::create_dir_all(root).map_err(storage)?;
    let target = root.join(driver.name());
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(target.with_extension("lock"))
        .map_err(storage)?;
    lock.try_lock()
        .map_err(|_| "Installation is already in progress.")?;
    if driver.program(&target).is_file() {
        return Ok(());
    }
    if target.try_exists().map_err(storage)? {
        return Err("The existing Atelier installation is incomplete. Check the harness folder in your profile.".into());
    }
    // A previous desktop shutdown may have interrupted a download. Only remove
    // this driver's abandoned staging directories while holding its lock.
    let staging = target.with_extension("staging");
    if staging.try_exists().map_err(storage)? {
        fs::remove_dir_all(&staging).map_err(storage)?;
    }
    fs::create_dir(&staging).map_err(storage)?;
    let temp = tempfile::tempdir_in(staging).map_err(storage)?;
    let package = temp.path().join("package");
    prepare(temp.path(), &package)?;
    fs::rename(package, target).map_err(storage)
}

fn executable(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("The downloaded package is missing an executable.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(storage)?;
    }
    Ok(())
}

fn tool(name: &str) -> Result<PathBuf, String> {
    #[cfg(windows)]
    let dir = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("Windows system directory is unavailable.")?
        .join("System32");
    #[cfg(unix)]
    let dir = Path::new("/usr/bin");
    Ok(dir.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
}

fn run(command: &mut Command, dir: &Path, error: &str) -> Result<(), String> {
    // Keep project settings, npm credentials and shell startup hooks out of the installer.
    command
        .env_clear()
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
        for name in ["SystemRoot", "TEMP", "TMP", "ComSpec"] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    for name in ["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    let status = command.status().map_err(|err| format!("{error} ({err})"))?;
    if !status.success() {
        return Err(format!("{error} ({status})"));
    }
    Ok(())
}

fn download(artifact: &Artifact, path: &Path) -> Result<(), String> {
    run(
        Command::new(tool("curl")?)
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "30",
                "--speed-limit",
                "1",
                "--speed-time",
                "60",
                "--output",
            ])
            .arg(path)
            .arg(&artifact.url),
        path.parent().unwrap(),
        "Download failed. Check your connection and that curl is installed.",
    )?;
    verify(fs::File::open(path).map_err(storage)?, &artifact.sha256)
}

fn verify(mut file: impl Read, expected: &str) -> Result<(), String> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let size = file.read(&mut buffer).map_err(storage)?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    if hoh_protocol::approval::hex(&digest.finalize()) != expected {
        return Err("The download failed SHA-256 verification. Nothing was installed.".into());
    }
    Ok(())
}

fn extract(archive: &Path, dir: &Path) -> Result<(), String> {
    run(
        Command::new(tool("tar")?).arg("-xf").arg(archive),
        dir,
        "Could not extract the verified package. Check disk space and that tar is installed.",
    )
}

fn install_pi(
    catalog: &Catalog,
    node: &Artifact,
    temp: &Path,
    package: &Path,
    binary: &Path,
) -> Result<(), String> {
    let archive = temp.join(if cfg!(windows) {
        "node.zip"
    } else {
        "node.tar.gz"
    });
    download(node, &archive)?;
    extract(&archive, temp)?;
    let directory = fs::read_dir(temp)
        .map_err(storage)?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("node-v") && e.path().is_dir())
        .ok_or("Missing Node.js runtime.")?;
    let runtime = package.join("runtime");
    fs::rename(directory.path(), &runtime).map_err(storage)?;
    download(&catalog.pi_package, &package.join("package.json"))?;
    let lock = package.join("package-lock.json");
    download(&catalog.pi_lock, &lock)?;
    // Pi publishes its own workspace packages without integrity fields. Pin these too.
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&lock).map_err(storage)?)
            .map_err(|_| "Invalid Pi lockfile.")?;
    for (name, integrity) in &catalog.pi_integrity {
        manifest["packages"][name]["integrity"] = integrity.as_str().into();
    }
    fs::write(lock, manifest.to_string()).map_err(storage)?;
    let (node, npm) = if cfg!(windows) {
        ("node.exe", "node_modules/npm/bin/npm-cli.js")
    } else {
        ("bin/node", "lib/node_modules/npm/bin/npm-cli.js")
    };
    run(
        Command::new(runtime.join(node))
            .arg(runtime.join(npm))
            .args([
                "ci",
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--no-update-notifier",
                // Retry a stalled registry request without restarting the whole install.
                "--fetch-timeout=60000",
                "--fetch-retries=2",
                "--cache",
            ])
            .arg(temp.join("cache")),
        package,
        "Could not install Pi packages. Check access to registry.npmjs.org.",
    )?;
    if !package
        .join("node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js")
        .is_file()
    {
        return Err("Missing Pi entry point.".into());
    }
    #[cfg(unix)]
    let launcher = r#"#!/bin/sh
root="${0%/*}/.."
exec "$root/runtime/bin/node" "$root/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js" "$@"
"#;
    #[cfg(windows)]
    let launcher = r#"@"%~dp0..\runtime\node.exe" "%~dp0..\node_modules\@earendil-works\pi-coding-agent\dist\bundle\cli.js" %*
"#;
    fs::write(binary, launcher).map_err(storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_known_harnesses_and_actions_are_accepted() {
        for params in [
            json!({"driver":"../pi","action":"install"}),
            json!({"driver":"pi","action":"install","url":"https://example.com"}),
            json!({"driver":"codex","action":"execute"}),
        ] {
            assert!(serde_json::from_value::<Request>(params).is_err());
        }
    }

    #[test]
    fn failed_or_concurrent_install_does_not_expose_a_partial_cli() {
        let home = tempfile::tempdir().unwrap();
        let driver = Driver::Pi;
        let root = root(home.path());
        let target = driver.program(&root.join("pi"));
        let attempt = publish(&root, driver, |_, stage| {
            fs::create_dir_all(stage.join("bin")).unwrap();
            fs::write(driver.program(stage), b"bad").unwrap();
            assert!(!target.exists());
            assert!(publish(&root, driver, |_, _| panic!()).is_err());
            verify(b"bad".as_slice(), "wrong")
        });
        assert!(attempt.unwrap_err().contains("SHA-256"));
        assert!(!target.exists());
        let mut command = Command::new("hoh");
        command.env("PATH", home.path());
        add_to_path(&mut command, home.path());
        let path = command
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .unwrap()
            .1
            .unwrap();
        let dirs: Vec<_> = env::split_paths(path).collect();
        assert_eq!(dirs[0], home.path());
        assert!(
            dirs.iter()
                .any(|dir| Some(dir.as_path()) == target.parent())
        );
        publish(&root, driver, |_, stage| {
            fs::create_dir_all(stage.join("bin")).unwrap();
            fs::write(driver.program(stage), b"ok").unwrap();
            Ok(())
        })
        .unwrap();
        publish(&root, driver, |_, _| panic!()).unwrap();
        assert_eq!(fs::read(target).unwrap(), b"ok");
    }

    #[test]
    #[ignore = "downloads official releases into an isolated temporary profile"]
    fn real_install() {
        let home = tempfile::tempdir().unwrap();
        for driver in [Driver::Pi, Driver::Codex, Driver::ClaudeAgent, Driver::Kimi] {
            let path = setup(
                home.path(),
                Request {
                    driver,
                    action: Action::Install,
                },
            )
            .unwrap()
            .unwrap();
            assert_eq!(
                setup(
                    home.path(),
                    Request {
                        driver,
                        action: Action::Locate
                    }
                )
                .unwrap(),
                Some(path.clone())
            );
            let output = Command::new(path)
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", "/usr/bin:/bin")
                .current_dir(home.path())
                .arg("--version")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            println!(
                "{}: {}",
                driver.name(),
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }
}
