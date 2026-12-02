//! macOS restrictions on canonical workspace paths shared by the engine and desktop.

use std::path::Path;

pub fn protected_folder(folder: &Path, user_home: Option<&Path>, user_temp: Option<&Path>) -> bool {
    if crate::protected_folder(folder, user_home) {
        return true;
    }
    if darwin_after_prefix(folder, Path::new("/private/var")).is_some() {
        return !user_temp
            .and_then(|temp| darwin_after_prefix(folder, temp))
            .is_some_and(|mut tail| tail.next().is_some());
    }
    if ["/System", "/Library", "/private/etc"]
        .iter()
        .any(|path| darwin_after_prefix(folder, Path::new(path)).is_some())
        || darwin_after_prefix(folder, Path::new("/private"))
            .is_some_and(|mut tail| tail.next().is_none())
    {
        return true;
    }
    let Some(user_home) = user_home else {
        return darwin_after_prefix(folder, Path::new("/Users")).is_some();
    };
    protected_home(folder, user_home)
}

/// The engine forbids the home itself, hidden directories immediately below it and Library.
fn protected_home(folder: &Path, user_home: &Path) -> bool {
    darwin_after_prefix(folder, user_home).is_some_and(|mut tail| {
        tail.next().is_none_or(|name| {
            let name = name.as_os_str().as_encoded_bytes();
            name.starts_with(b".") || name.eq_ignore_ascii_case(b"Library")
        })
    })
}

fn darwin_after_prefix<'a>(path: &'a Path, prefix: &Path) -> Option<std::path::Components<'a>> {
    let mut tail = path.components();
    prefix
        .components()
        .all(|part| {
            tail.next().is_some_and(|candidate| {
                part.as_os_str()
                    .as_encoded_bytes()
                    .eq_ignore_ascii_case(candidate.as_os_str().as_encoded_bytes())
            })
        })
        .then_some(tail)
}

/// Trust the operating system's per-user temporary directory independently of the caller's TMPDIR.
#[cfg(target_os = "macos")]
pub fn user_temp() -> Option<&'static Path> {
    use std::{path::PathBuf, process::Command, sync::OnceLock};
    static TEMP: OnceLock<Option<PathBuf>> = OnceLock::new();
    TEMP.get_or_init(|| {
        let output = Command::new("/usr/bin/getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .env_clear()
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let path = Path::new(std::str::from_utf8(&output.stdout).ok()?.trim_end())
            .canonicalize()
            .ok()?;
        path.starts_with("/private/var/folders").then_some(path)
    })
    .as_deref()
}
