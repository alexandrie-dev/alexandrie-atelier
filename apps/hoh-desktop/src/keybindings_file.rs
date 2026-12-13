use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::Path,
};

use serde::Serialize;
use sha2::{Digest, Sha256};
#[cfg(feature = "desktop")]
use std::path::PathBuf;
#[cfg(feature = "desktop")]
use tauri::Manager;

pub(crate) const NAME: &str = "keybindings.json";
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
pub struct KeybindingsFileSnapshot {
    path: String,
    revision: Option<String>,
    contents: Option<String>,
    #[serde(rename = "readError", skip_serializing_if = "Option::is_none")]
    read_error: Option<&'static str>,
}

#[cfg(feature = "desktop")]
fn configuration_file(window: &tauri::WebviewWindow) -> Result<PathBuf, String> {
    if window.label() != "main" {
        return Err("Keybindings are available in the main window only.".into());
    }
    let config = window
        .app_handle()
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?;
    Ok(config.join(NAME))
}

fn regular_file(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        crate::platform::windows::open_regular_file(options, path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        let file = options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(path)?;
        let metadata = file.metadata()?;
        if metadata.is_file() && metadata.nlink() == 1 {
            Ok(file)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a regular config file.",
            ))
        }
    }
}

pub(crate) fn snapshot(path: &Path) -> io::Result<KeybindingsFileSnapshot> {
    let path_text = path.to_str().ok_or(io::ErrorKind::InvalidData)?.to_owned();
    let file = match regular_file(OpenOptions::new().read(true), path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(KeybindingsFileSnapshot {
                path: path_text,
                revision: None,
                contents: None,
                read_error: None,
            });
        }
        Err(error) => return Err(error),
    };
    let mut buffer = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut buffer)?;
    let revision = Some(hoh_protocol::approval::hex(&Sha256::digest(&buffer)));
    let (contents, read_error) = if buffer.len() > MAX_BYTES {
        (None, Some("The keybindings file exceeds 2 MiB."))
    } else {
        match String::from_utf8(buffer) {
            Ok(text) => (Some(text), None),
            Err(_) => (None, Some("The keybindings file must use UTF-8.")),
        }
    };
    Ok(KeybindingsFileSnapshot {
        path: path_text,
        revision,
        contents,
        read_error,
    })
}

pub(crate) fn write(
    path: &Path,
    expected_revision: Option<String>,
    contents: String,
) -> io::Result<Option<KeybindingsFileSnapshot>> {
    if contents.len() > MAX_BYTES
        || serde_json::from_str::<Vec<serde_json::Value>>(&contents).is_err()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The keybindings file must be a JSON array under 2 MiB.",
        ));
    }
    fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let lock = regular_file(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        &path.with_extension("lock"),
    )?;
    lock.lock()?;
    if snapshot(path)?.revision != expected_revision {
        return Ok(None);
    }
    crate::host_config::write_atomic(path, contents.as_bytes())?;
    snapshot(path).map(Some)
}

pub(crate) fn open(path: &Path, editor: &str) -> Result<(), String> {
    let file = regular_file(OpenOptions::new().read(true), path)
        .map_err(|error| format!("Could not open keybindings.json: {error}"))?;
    if editor == "file-manager" {
        return crate::opener::open(path.as_os_str());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::MetadataExt;

        let parent = path.parent().ok_or("The keybindings folder is missing.")?;
        let root = parent.canonicalize().map_err(|error| error.to_string())?;
        let metadata = root.metadata().map_err(|error| error.to_string())?;
        let target = root.join(NAME);
        let target_metadata = target
            .symlink_metadata()
            .map_err(|error| error.to_string())?;
        let original = file.metadata().map_err(|error| error.to_string())?;
        if !target_metadata.is_file()
            || original.dev() != target_metadata.dev()
            || original.ino() != target_metadata.ino()
        {
            return Err("The keybindings file changed before opening it. Try again.".into());
        }
        let identity = crate::image_asset::ProjectRootIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        return crate::project_files::open_editor(
            &root,
            identity,
            NAME,
            editor,
            None,
            &crate::project_files::PrivateDirectory::default(),
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = file;
        Err("The selected editor is not available in this window.".into())
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn keybindings_read(
    window: tauri::WebviewWindow,
) -> Result<KeybindingsFileSnapshot, String> {
    let path = configuration_file(&window)?;
    tauri::async_runtime::spawn_blocking(move || snapshot(&path).map_err(|error| error.to_string()))
        .await
        .map_err(|_| "The keybindings read was interrupted.".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn keybindings_write(
    window: tauri::WebviewWindow,
    revision: Option<String>,
    contents: String,
) -> Result<Option<KeybindingsFileSnapshot>, String> {
    let path = configuration_file(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        write(&path, revision, contents).map_err(|error| error.to_string())
    })
    .await
    .map_err(|_| "The keybindings write was interrupted.".to_owned())?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn keybindings_open(window: tauri::WebviewWindow, editor: String) -> Result<(), String> {
    let path = configuration_file(&window)?;
    tauri::async_runtime::spawn_blocking(move || open(&path, &editor))
        .await
        .map_err(|_| "Opening keybindings was interrupted.".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_widget_edits_cannot_replace_a_newer_file() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(NAME);
        let first = write(&path, None, "[]\n".into()).unwrap().unwrap();
        fs::write(&path, "[1]").unwrap();
        assert!(
            write(&path, first.revision, "[2]\n".into())
                .unwrap()
                .is_none()
        );
        assert_eq!(snapshot(&path).unwrap().contents.as_deref(), Some("[1]"));
    }

    #[test]
    fn unreadable_utf8_has_a_path_and_is_not_reported_as_missing() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(NAME);
        fs::write(&path, [0xff]).unwrap();
        let broken = snapshot(&path).unwrap();
        assert_eq!(broken.path, path.to_str().unwrap());
        assert!(broken.revision.is_some() && broken.contents.is_none());
        assert!(broken.read_error.is_some());
        assert!(write(&path, None, "[]\n".into()).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symbolic_links_and_preserves_the_original_file() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(NAME);
        let outside = fixture.path().join("outside");
        fs::write(&outside, "unchanged").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(snapshot(&path).is_err());
        assert!(write(&path, None, "[]\n".into()).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "unchanged");
    }
}
