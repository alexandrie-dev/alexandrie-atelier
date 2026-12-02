use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn node_version(name: &OsStr) -> Option<(u32, u32, u32)> {
    let mut parts = name.to_str()?.strip_prefix('v')?.split('.');
    let version = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    (parts.next().is_none() && version >= (22, 19, 0)).then_some(version)
}

fn nvm_pi(nvm_dir: &Path) -> Option<PathBuf> {
    fs::read_dir(nvm_dir.join("versions/node"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = node_version(&entry.file_name())?;
            let bin = entry.path().join("bin");
            let pi = bin.join("pi");
            (is_executable(&pi) && is_executable(&bin.join("node"))).then_some((version, pi))
        })
        .max()
        .map(|(_, pi)| pi)
}

/// Finder does not source a login shell. Resolve the CLI and its runtime before setting the
/// subprocess working directory, so the version probe and the chat cannot pick different CLIs.
pub(super) fn launch(
    executable: &Path,
    path: &OsStr,
    agent_dir: Option<&Path>,
    nvm_dir: Option<&Path>,
) -> (PathBuf, String) {
    let path_dirs = || std::env::split_paths(path).filter(|entry| entry.is_absolute());
    let program = if executable.parent() == Some(Path::new("")) {
        path_dirs()
            .map(|dir| dir.join(executable))
            .find(|pi| is_executable(pi))
    } else {
        std::path::absolute(executable).ok()
    };
    let program = program
        .or_else(|| {
            if executable != Path::new("pi") {
                return None;
            }
            // The official installer leaves its launcher here if no writable bin was on PATH.
            agent_dir
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("bin/pi"))
                .filter(|pi| is_executable(pi))
                .or_else(|| nvm_dir.filter(|dir| dir.is_absolute()).and_then(nvm_pi))
        })
        .unwrap_or_else(|| executable.to_owned());
    let node_bin = program
        .parent()
        .filter(|dir| dir.is_absolute() && is_executable(&dir.join("node")))
        .filter(|dir| !path_dirs().any(|entry| entry == *dir));
    let path = std::env::join_paths(node_bin.map(Path::to_owned).into_iter().chain(path_dirs()))
        .ok()
        .and_then(|path| path.into_string().ok())
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/usr/bin:/bin".into());
    (program, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(path: &Path) {
        fs::write(path, "").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn prefers_path_then_finds_the_newest_supported_node_with_pi() {
        let home = tempfile::tempdir().unwrap();
        let nvm = home.path().join(".nvm");
        for (version, pi) in [
            ("v22.18.9", true),
            ("v22.19.0", true),
            ("v22.20.0", true),
            ("v24.1.0", false),
        ] {
            let bin = nvm.join("versions/node").join(version).join("bin");
            fs::create_dir_all(&bin).unwrap();
            command(&bin.join("node"));
            if pi {
                command(&bin.join("pi"));
            }
        }
        let bin = nvm.join("versions/node/v22.20.0/bin");
        let (program, path) = launch(
            Path::new("pi"),
            OsStr::new("/usr/bin:/bin"),
            None,
            Some(&nvm),
        );
        assert_eq!(program, bin.join("pi"));
        assert_eq!(std::env::split_paths(&path).next(), Some(bin));

        let global = home.path().join("bin");
        fs::create_dir(&global).unwrap();
        command(&global.join("pi"));
        let (program, _) = launch(Path::new("pi"), global.as_os_str(), None, Some(&nvm));
        assert_eq!(program, global.join("pi"));
    }

    #[test]
    fn finder_can_use_the_managed_launcher_and_explicit_npm_install() {
        let home = tempfile::tempdir().unwrap();
        let agent_dir = home.path().join(".pi/agent");
        let managed = agent_dir.join("bin");
        let npm = home.path().join("custom npm/bin");
        for dir in [&managed, &npm] {
            fs::create_dir_all(dir).unwrap();
            command(&dir.join("pi"));
        }
        command(&npm.join("node"));
        let finder_path = OsStr::new(".:relative:/usr/bin:/bin");
        let (program, path) = launch(Path::new("pi"), finder_path, Some(&agent_dir), None);
        assert_eq!(program, managed.join("pi"));
        assert_eq!(path, "/usr/bin:/bin");

        let explicit = npm.join("pi");
        let (program, path) = launch(&explicit, finder_path, Some(&agent_dir), None);
        assert_eq!(program, explicit);
        let directories: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(
            directories,
            [npm, PathBuf::from("/usr/bin"), PathBuf::from("/bin")]
        );
    }

    #[test]
    fn pi_on_path_keeps_the_users_node_order() {
        let home = tempfile::tempdir().unwrap();
        let selected_node = home.path().join("node-24");
        let global = home.path().join("global");
        for dir in [&selected_node, &global] {
            fs::create_dir(dir).unwrap();
            command(&dir.join("node"));
        }
        let pi = global.join("pi");
        command(&pi);
        let path = std::env::join_paths([selected_node, global]).unwrap();
        let (program, resolved_path) = launch(Path::new("pi"), &path, None, None);
        assert_eq!(program, pi);
        assert_eq!(resolved_path.as_str(), path.to_str().unwrap());
    }
}
