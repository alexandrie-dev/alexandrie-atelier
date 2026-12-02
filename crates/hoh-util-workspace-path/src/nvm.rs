//! Resolve an installed nvm runtime from its alias files without starting a shell.

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn node_version(name: &OsStr) -> Option<[u32; 3]> {
    let mut parts = name.to_str()?.strip_prefix('v')?.split('.');
    let version = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(version)
}

fn default_selector(dir: &Path) -> Option<String> {
    let mut name = "default".to_owned();
    for _ in 0..16 {
        let leaf = name.strip_prefix("lts/").unwrap_or(&name);
        if matches!(leaf, "" | "." | "..")
            || !(name == "lts/*"
                || leaf
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)))
        {
            return None;
        }
        let file = dir.join("alias").join(&name);
        let Ok(metadata) = file.metadata() else {
            return Some(name);
        };
        if !metadata.is_file() || metadata.len() > 1024 {
            return None;
        }
        name = fs::read_to_string(file).ok()?.trim().to_owned();
    }
    None
}

/// Prefer the default alias (including major/minor selectors and LTS aliases), then the
/// newest installed version with the required runtime and launcher.
pub fn bin(dir: &Path, minimum: [u32; 3], accept: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if !dir.is_absolute() {
        return None;
    }
    let selector = default_selector(dir).unwrap_or_default();
    if matches!(selector.as_str(), "system" | "none") {
        return None;
    }
    let prefix = selector
        .trim_start_matches('v')
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .ok();
    fs::read_dir(dir.join("versions/node"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = node_version(&entry.file_name())?;
            let bin = entry.path().join("bin");
            if version < minimum
                || !bin
                    .join("node")
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                || !accept(&bin)
            {
                return None;
            }
            let preferred = prefix
                .as_ref()
                .is_some_and(|prefix| version.starts_with(prefix));
            Some((preferred, version, bin))
        })
        .max()
        .map(|(_, _, bin)| bin)
}
