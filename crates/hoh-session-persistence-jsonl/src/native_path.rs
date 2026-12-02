//! Host paths for persisted files. Existing Unix spellings match Node's path.posix.
#[cfg(unix)]
pub(crate) use hoh_util_workspace_path::node_path::{basename, dirname, join, resolve};

#[cfg(windows)]
pub(crate) use self::windows::{basename, dirname, join};

pub(crate) fn is_absolute(path: &str) -> bool {
    hoh_util_workspace_path::node_path::is_absolute(path)
        || cfg!(windows) && std::path::Path::new(path).is_absolute()
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::OsStr,
        path::{Path, PathBuf},
    };

    pub(crate) fn join(parts: &[&str]) -> String {
        parts
            .iter()
            .collect::<PathBuf>()
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn basename(path: &str) -> &str {
        Path::new(path)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("")
    }

    pub(crate) fn dirname(path: &str) -> String {
        Path::new(path)
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_string_lossy()
            .into_owned()
    }
}
