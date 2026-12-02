//! Find an installed Codex CLI together with its local Code Mode host.

use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use hoh_external_harness::{HarnessFailure, HarnessResult, code};
use rustix::fs::{Mode, OFlags, open};
use serde_json::Value;

use crate::{CodexConfig, version};

const HOST: &str = "codex-code-mode-host";
const STANDALONE_BIN: &str = "packages/standalone/current/bin";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

impl CodexConfig {
    pub(crate) async fn with_installation(mut self) -> HarnessResult<Self> {
        if self.executable != Path::new("codex") {
            // Keep an explicit choice, but diagnose incomplete native installations before launch.
            if self.executable.is_absolute() {
                self.executable = launch_path(&self, &self.executable)
                    .await
                    ?
                    .ok_or_else(missing_host)?;
            }
            return Ok(self);
        }

        let path = self.env("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        let codex_home = self.env("CODEX_HOME").map(PathBuf::from).or_else(|| {
            self.env("HOME")
                .map(|home| PathBuf::from(home).join(".codex"))
        });
        let standalone = codex_home.map(|home| home.join(STANDALONE_BIN));
        let mut incomplete = false;
        for directory in std::env::split_paths(&path).chain(standalone) {
            // A workspace must not supply the CLI via a relative PATH entry.
            if !directory.is_absolute() {
                continue;
            }
            let launcher = directory.join("codex");
            if !tokio::fs::metadata(&launcher)
                .await
                .is_ok_and(|metadata| is_executable_file(&metadata))
            {
                continue;
            }
            if let Some(program) = launch_path(&self, &launcher).await? {
                self.executable = program;
                return Ok(self);
            }
            incomplete = true;
        }
        if incomplete {
            Err(missing_host())
        } else {
            Err(HarnessFailure::new(
                code::NOT_INSTALLED,
                version::not_installed_message(),
            ))
        }
    }

    pub(crate) fn env(&self, name: &str) -> Option<OsString> {
        self.extra_env
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| OsString::from(value))
            .or_else(|| std::env::var_os(name))
    }
}

fn missing_host() -> HarnessFailure {
    HarnessFailure::new(
        code::NOT_INSTALLED,
        version::missing_code_mode_host_message(),
    )
}

async fn launch_path(
    config: &CodexConfig,
    launcher: &Path,
) -> Result<Option<PathBuf>, HarnessFailure> {
    let launcher = launcher.to_owned();
    let (program, needs_host_probe) =
        tokio::task::spawn_blocking(move || resolve_launcher(launcher))
            .await
            .map_err(|_| {
                HarnessFailure::new(code::PROTOCOL, "Could not inspect the Codex installation.")
            })?;
    if !needs_host_probe {
        return Ok(Some(program));
    }
    match requires_code_mode_host(config, &program).await? {
        true => Ok(None),
        false => Ok(Some(program)),
    }
}

fn resolve_launcher(launcher: PathBuf) -> (PathBuf, bool) {
    let Some(native) = native_codex(&launcher).or_else(|| npm_native_codex(&launcher)) else {
        // Keep custom wrappers for chat. Title generation requires a native executable.
        return (launcher, false);
    };
    if is_executable(&host_program(&native)) {
        return (native, false);
    }
    // macOS may report the path through which the CLI was launched.
    if cfg!(target_os = "macos") && is_executable(&launcher.with_file_name(HOST)) {
        return (launcher, false);
    }
    // Older CLIs can speak app-server without an external Code Mode process.
    (native, true)
}

fn npm_native_codex(launcher: &Path) -> Option<PathBuf> {
    let (platform, target) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
        ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
        ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
        _ => return None,
    };
    let entry = launcher.canonicalize().ok()?;
    if !entry.ends_with("@openai/codex/bin/codex.js") {
        return None;
    }
    let root = entry.parent()?.parent()?;
    let package = read_manifest(&root.join("package.json"))?;
    if package["name"] != "@openai/codex" || package["bin"]["codex"] != "bin/codex.js" {
        return None;
    }
    let version = package["version"].as_str()?;
    // npm can install an optional dependency under the package itself or hoist it beside it.
    let scopes = [root.join("node_modules/@openai"), root.parent()?.to_owned()];
    let (platform, target, platform_root) = match npm_platform_root(&scopes, platform).ok()? {
        Some(platform_root) => (platform, target, platform_root),
        None if cfg!(all(target_os = "macos", target_arch = "aarch64")) => (
            "darwin-x64",
            "x86_64-apple-darwin",
            npm_platform_root(&scopes, "darwin-x64").ok()??,
        ),
        None => return None,
    };
    let platform_version = format!("{version}-{platform}");
    let dependency = format!("npm:@openai/codex@{platform_version}");
    if package["optionalDependencies"][format!("@openai/codex-{platform}")] != dependency {
        return None;
    }
    let platform_package = read_manifest(&platform_root.join("package.json"))?;
    if platform_package["name"] != "@openai/codex"
        || platform_package["version"] != platform_version
    {
        return None;
    }
    let vendor = platform_root.join("vendor").join(target);
    let layout = read_manifest(&vendor.join("codex-package.json"))?;
    if layout["layoutVersion"] != 1
        || layout["version"] != version
        || layout["variant"] != "codex"
        || layout["target"] != target
        || layout["entrypoint"] != "bin/codex"
    {
        return None;
    }
    // Launch the same binary for chat, route verification, and the isolated title command.
    let program = native_codex(&vendor.join("bin/codex"))?;
    let (mut file, _) = open_regular_file(&program)?;
    let mut header = [0; 20];
    file.read_exact(&mut header).ok()?;
    npm_binary_matches_target(&header, target).then_some(program)
}

fn npm_binary_matches_target(header: &[u8; 20], target: &str) -> bool {
    // The npm variants ship one architecture per target. ELF e_machine starts at byte 18.
    match target {
        "x86_64-unknown-linux-musl" => {
            header.starts_with(b"\x7fELF\x02\x01") && header[18..20] == [62, 0]
        }
        "aarch64-unknown-linux-musl" => {
            header.starts_with(b"\x7fELF\x02\x01") && header[18..20] == [183, 0]
        }
        // Thin 64-bit, little-endian Mach-O, followed by the encoded CPU type.
        "x86_64-apple-darwin" => header.starts_with(b"\xcf\xfa\xed\xfe\x07\0\0\x01"),
        "aarch64-apple-darwin" => header.starts_with(b"\xcf\xfa\xed\xfe\x0c\0\0\x01"),
        _ => false,
    }
}

fn npm_platform_root(scopes: &[PathBuf], platform: &str) -> Result<Option<PathBuf>, ()> {
    let name = format!("codex-{platform}");
    let mut found = None;
    for scope in scopes {
        let candidate = scope.join(&name);
        match candidate.symlink_metadata() {
            Ok(_) if found.is_none() => found = Some(candidate),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            _ => return Err(()),
        }
    }
    Ok(found)
}

fn read_manifest(path: &Path) -> Option<Value> {
    let (file, metadata) = open_regular_file(path)?;
    if metadata.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn open_regular_file(path: &Path) -> Option<(File, Metadata)> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let descriptor = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(descriptor);
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata))
}

async fn requires_code_mode_host(
    config: &CodexConfig,
    program: &Path,
) -> Result<bool, HarnessFailure> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(["features", "list"])
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .envs(
            config
                .extra_env
                .iter()
                .filter(|(name, _)| !hoh_external_harness::supervisor::is_telegram_env(name))
                .map(|(name, value)| (name, value)),
        );
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TELEGRAM_") {
            command.env_remove(name);
        }
    }
    let output = match tokio::time::timeout(config.version_timeout, command.output()).await {
        Ok(Ok(output)) if output.status.success() => output,
        Ok(Ok(_)) => {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Could not verify Codex Code Mode compatibility: `codex features list` failed. Retry discovery.",
            ));
        }
        Ok(Err(_)) => {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Could not verify Codex Code Mode compatibility: `codex features list` could not run. Retry discovery.",
            ));
        }
        Err(_) => {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Could not verify Codex Code Mode compatibility: `codex features list` timed out. Retry discovery.",
            ));
        }
    };
    Ok(String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let mut columns = line.split_whitespace();
            columns.next() == Some("code_mode_host") && columns.last() == Some("true")
        }))
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| is_executable_file(&metadata))
}

fn is_executable_file(metadata: &Metadata) -> bool {
    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
}

fn native_codex(launcher: &Path) -> Option<PathBuf> {
    let program = launcher.canonicalize().ok()?;
    let name = program.file_name()?.to_str()?;
    if !matches!(
        name,
        "codex"
            | "codex-aarch64-apple-darwin"
            | "codex-x86_64-apple-darwin"
            | "codex-aarch64-unknown-linux-gnu"
            | "codex-x86_64-unknown-linux-gnu"
            | "codex-aarch64-unknown-linux-musl"
            | "codex-x86_64-unknown-linux-musl"
    ) || !is_native_executable(&program)
    {
        return None;
    }
    Some(program)
}

pub(crate) fn is_native_executable(program: &Path) -> bool {
    let Some((mut file, metadata)) = open_regular_file(program) else {
        return false;
    };
    let mut magic = [0; 4];
    if !is_executable_file(&metadata) || file.read_exact(&mut magic).is_err() {
        return false;
    }
    // ELF, Mach-O (either byte order and width), and universal macOS binaries.
    matches!(
        u32::from_be_bytes(magic),
        0x7f454c46
            | 0xfeedface
            | 0xcefaedfe
            | 0xfeedfacf
            | 0xcffaedfe
            | 0xcafebabe
            | 0xbebafeca
            | 0xcafebabf
            | 0xbfbafeca
    )
}

fn host_program(program: &Path) -> PathBuf {
    let executable_dir = program.parent().expect("resolved absolute executable path");
    let package = match executable_dir.file_name().and_then(|name| name.to_str()) {
        Some("bin" | "codex-resources") => executable_dir.parent(),
        Some("MacOS") if executable_dir.ends_with("CodexCLI.app/Contents/MacOS") => {
            executable_dir.ancestors().nth(3)
        }
        _ => None,
    }
    .filter(|root| root.join("codex-package.json").is_file() && root.join("bin").is_dir());

    if let Some(root) = package {
        let resource = root.join("codex-resources").join(HOST);
        if resource.is_file() {
            return resource;
        }
        let sibling = root.join("bin").join(HOST);
        if sibling.is_file() {
            return sibling;
        }
    }
    executable_dir.join(HOST)
}

#[cfg(test)]
mod tests {
    use super::npm_binary_matches_target;

    #[test]
    fn npm_payload_has_to_match_its_declared_platform_and_cpu() {
        let mut elf = [0; 20];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[18] = 62;
        let mut macho = [0; 20];
        macho[..8].copy_from_slice(b"\xcf\xfa\xed\xfe\x07\0\0\x01");
        assert!(npm_binary_matches_target(&elf, "x86_64-unknown-linux-musl"));
        assert!(!npm_binary_matches_target(&elf, "x86_64-apple-darwin"));
        assert!(npm_binary_matches_target(&macho, "x86_64-apple-darwin"));
        assert!(!npm_binary_matches_target(&macho, "aarch64-apple-darwin"));
        macho[4] = 12;
        assert!(npm_binary_matches_target(&macho, "aarch64-apple-darwin"));
    }
}
