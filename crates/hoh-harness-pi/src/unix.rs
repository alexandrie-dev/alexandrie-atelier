use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn nvm_bin(nvm_dir: Option<&Path>, accept: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    hoh_util_workspace_path::nvm::bin(nvm_dir?, [22, 19, 0], accept)
}

fn is_managed_launcher(program: &Path) -> bool {
    program.is_absolute()
        && program.canonicalize().is_ok_and(|program| {
            program.ends_with("bin/pi")
                && program
                    .parent()
                    .and_then(Path::parent)
                    .is_some_and(|agent| agent.join("install/managed-install.json").is_file())
        })
}

fn uses_env_node(program: &Path) -> bool {
    use std::io::Read;
    if !program.is_absolute() || !is_executable(program) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(program) else {
        return false;
    };
    let mut bytes = [0; 128];
    let Ok(count) = file.read(&mut bytes) else {
        return false;
    };
    let line = bytes[..count]
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    matches!(
        line.strip_suffix(b"\r").unwrap_or(line),
        b"#!/usr/bin/env node" | b"#!/usr/bin/env -S node"
    )
}

fn fallback_node_path(
    program: &Path,
    path: &OsStr,
    nvm_dir: Option<&Path>,
    data_home: Option<&Path>,
    user_data: Option<&Path>,
) -> Option<String> {
    let managed_bin = if is_managed_launcher(program) {
        let runtime = Path::new("pi-node/current/bin");
        if data_home
            .is_some_and(|dir| dir.is_absolute() && is_executable(&dir.join(runtime).join("node")))
        {
            return None; // The launcher already puts its private runtime first.
        }
        // Atelier can relocate XDG_DATA_HOME while the installer's Node stays in ~/.local/share.
        user_data
            .map(|dir| dir.join(runtime))
            .filter(|dir| is_executable(&dir.join("node")))
    } else if uses_env_node(program) {
        None
    } else {
        return None;
    };
    let node_bin = managed_bin.or_else(|| nvm_bin(nvm_dir, |_| true))?;
    let path_dirs = || std::env::split_paths(path);
    if path_dirs()
        .find(|dir| is_executable(&dir.join("node")))
        .as_ref()
        == Some(&node_bin)
    {
        return None;
    }
    std::env::join_paths(
        std::iter::once(node_bin.clone()).chain(path_dirs().filter(|dir| *dir != node_bin)),
    )
    .ok()?
    .into_string()
    .ok()
}

pub(super) fn configured_dir(var: &str, relative: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(relative)))
}

pub(super) fn prepare_node_retry(spec: &mut hoh_external_harness::ProcessSpec) -> bool {
    let nvm_dir = configured_dir("NVM_DIR", ".nvm");
    let user_data = std::env::home_dir().map(|home| home.join(".local/share"));
    let data_home = configured_dir("XDG_DATA_HOME", ".local/share");
    let Some((_, path)) = spec.env.iter_mut().find(|(key, _)| key == "PATH") else {
        return false;
    };
    let Some(retry_path) = fallback_node_path(
        &spec.program,
        OsStr::new(path),
        nvm_dir.as_deref(),
        data_home.as_deref(),
        user_data.as_deref(),
    ) else {
        return false;
    };
    *path = retry_path;
    true
}

/// Desktop launchers do not source a login shell. Resolve the CLI and its runtime before setting the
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
                .or_else(|| {
                    nvm_bin(nvm_dir, |bin| is_executable(&bin.join("pi"))).map(|bin| bin.join("pi"))
                })
        })
        .unwrap_or_else(|| executable.to_owned());
    let node_bin = program
        .parent()
        .filter(|dir| dir.is_absolute() && is_executable(&dir.join("node")))
        .filter(|dir| !path_dirs().any(|entry| entry == *dir))
        .map(Path::to_owned);
    // npm may place the Pi shim outside its Node installation (for example ~/.local/bin).
    // Only supply a fallback runtime when the inherited search path has none.
    let fallback_node = if node_bin.is_none()
        && uses_env_node(&program)
        && !path_dirs().any(|dir| is_executable(&dir.join("node")))
    {
        nvm_bin(nvm_dir, |_| true)
    } else {
        None
    };
    let path = std::env::join_paths(node_bin.into_iter().chain(path_dirs()).chain(fallback_node))
        .ok()
        .and_then(|path| path.into_string().ok())
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/usr/bin:/bin".into());
    (program, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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

    #[test]
    fn npm_shim_keeps_its_location_and_finds_node_in_nvm() {
        let home = tempfile::tempdir().unwrap();
        let global = home.path().join(".local/bin");
        let nvm = home.path().join(".nvm");
        let node = nvm.join("versions/node/v22.19.0/bin");
        fs::create_dir_all(&global).unwrap();
        fs::create_dir_all(&node).unwrap();
        command(&global.join("pi"));
        fs::write(global.join("pi"), "#!/usr/bin/env node\n").unwrap();
        command(&node.join("node"));
        let (program, path) = launch(Path::new("pi"), global.as_os_str(), None, Some(&nvm));
        assert_eq!(program, global.join("pi"));
        assert_eq!(
            std::env::split_paths(&path).collect::<Vec<_>>(),
            [global.clone(), node.clone()]
        );
        let old = nvm.join("versions/node/v20.0.0/bin");
        fs::create_dir_all(&old).unwrap();
        command(&old.join("node"));
        let inherited = std::env::join_paths([old, global]).unwrap();
        let retry = fallback_node_path(&program, &inherited, Some(&nvm), None, None).unwrap();
        assert_eq!(std::env::split_paths(&retry).next(), Some(node));
    }

    #[test]
    fn finder_can_retry_a_managed_pi_launcher_with_nvm_node() {
        let home = tempfile::tempdir().unwrap();
        let agent = home.path().join(".pi/agent");
        let pi = agent.join("bin/pi");
        fs::create_dir_all(pi.parent().unwrap()).unwrap();
        command(&pi);
        fs::create_dir(agent.join("install")).unwrap();
        fs::write(agent.join("install/managed-install.json"), "{}").unwrap();

        let nvm = home.path().join(".nvm");
        let node_bin = nvm.join("versions/node/v24.22.3/bin");
        fs::create_dir_all(&node_bin).unwrap();
        command(&node_bin.join("node"));

        let links = home.path().join(".local/bin");
        let pi_link = links.join("pi");
        fs::create_dir_all(&links).unwrap();
        std::os::unix::fs::symlink(&pi, &pi_link).unwrap();
        let system = home.path().join("system/bin");
        fs::create_dir_all(&system).unwrap();
        for (dir, expected_pi) in [(&system, &pi), (&links, &pi_link)] {
            let (program, path) =
                launch(Path::new("pi"), dir.as_os_str(), Some(&agent), Some(&nvm));
            assert_eq!(&program, expected_pi);
            assert_eq!(path.as_str(), dir.to_str().unwrap());
            let retry =
                fallback_node_path(&program, OsStr::new(&path), Some(&nvm), None, None).unwrap();
            assert_eq!(
                std::env::split_paths(&retry).next().as_ref(),
                Some(&node_bin)
            );
            assert!(
                fallback_node_path(&program, OsStr::new(&retry), Some(&nvm), None, None).is_none()
            );
        }

        let data = home.path().join("data");
        let private_node = data.join("pi-node/current/bin/node");
        fs::create_dir_all(private_node.parent().unwrap()).unwrap();
        command(&private_node);
        assert!(
            fallback_node_path(&pi, system.as_os_str(), Some(&nvm), Some(&data), None).is_none()
        );
        let private_profile = home.path().join("atelier-data");
        let retry = fallback_node_path(
            &pi,
            system.as_os_str(),
            None,
            Some(&private_profile),
            Some(&data),
        )
        .unwrap();
        assert_eq!(
            std::env::split_paths(&retry).next(),
            Some(data.join("pi-node/current/bin"))
        );

        command(&system.join("node"));
        let path = std::env::join_paths([links.clone(), system.clone()]).unwrap();
        let (program, resolved_path) = launch(Path::new("pi"), &path, Some(&agent), Some(&nvm));
        assert_eq!(program, pi_link);
        assert_eq!(resolved_path.as_str(), path.to_str().unwrap());
        let retry = fallback_node_path(&program, &path, Some(&nvm), None, None).unwrap();
        let paths: Vec<_> = std::env::split_paths(&retry).collect();
        assert_eq!(paths, [node_bin, links, system]);
    }
}
