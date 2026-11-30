use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn executable(path: &Path) -> bool {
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

/// Finder does not source nvm's shell setup. Find Pi and its Node together in a user installation.
pub(super) fn launch(path: &OsStr, nvm_dir: &Path) -> Option<(PathBuf, String)> {
    let absolute_path = || std::env::split_paths(path).filter(|entry| entry.is_absolute());
    if !nvm_dir.is_absolute() || absolute_path().any(|entry| executable(&entry.join("pi"))) {
        return None;
    }
    let (_, bin) = fs::read_dir(nvm_dir.join("versions/node"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = node_version(&entry.file_name())?;
            let bin = entry.path().join("bin");
            (executable(&bin.join("pi")) && executable(&bin.join("node"))).then_some((version, bin))
        })
        .max()?;
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(absolute_path()))
        .ok()?
        .into_string()
        .ok()?;
    Some((bin.join("pi"), path))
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
        let (program, path) = launch(OsStr::new("/usr/bin:/bin"), &nvm).unwrap();
        assert_eq!(program, bin.join("pi"));
        assert_eq!(std::env::split_paths(&path).next(), Some(bin));

        let global = home.path().join("bin");
        fs::create_dir(&global).unwrap();
        command(&global.join("pi"));
        assert!(launch(global.as_os_str(), &nvm).is_none());
    }
}
