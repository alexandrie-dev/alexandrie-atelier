//! Native operations used behind the trusted desktop commands.

use std::path::Path;

#[cfg(windows)]
pub(crate) mod windows;

#[cfg(windows)]
use windows::pick_local_folder;

#[cfg(all(feature = "desktop", target_os = "linux"))]
fn pick_local_folder(
    window: &tauri::WebviewWindow,
    title: &str,
    initial_path: Option<&Path>,
) -> Result<Option<String>, String> {
    use gtk::prelude::*;

    let parent = window
        .gtk_window()
        .map_err(|_| "Нет родительского окна".to_owned())?;
    let dialog = gtk::FileChooserNative::new(
        Some(title),
        Some(&parent),
        gtk::FileChooserAction::SelectFolder,
        Some("Выбрать"),
        Some("Отмена"),
    );
    dialog.set_local_only(true);
    if let Some(path) = initial_path {
        dialog.set_current_folder(path);
    }
    let result = (dialog.run() == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten()
        .map(|path| {
            path.into_os_string()
                .into_string()
                .map_err(|_| "Имя папки должно быть в UTF-8".to_owned())
        })
        .transpose();
    dialog.destroy();
    result
}

#[cfg(all(feature = "desktop", target_os = "macos"))]
fn pick_local_folder(
    _: &tauri::WebviewWindow,
    title: &str,
    initial_path: Option<&Path>,
) -> Result<Option<String>, String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSString, NSURL};
    use std::ffi::CStr;

    let main = MainThreadMarker::new().ok_or("Выбор папки прерван")?;
    let panel = NSOpenPanel::openPanel(main);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setAllowsMultipleSelection(false);
    if let Some(path) = initial_path.and_then(Path::to_str) {
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath_isDirectory(
            &NSString::from_str(path),
            true,
        )));
    }
    if panel.runModal() != NSModalResponseOK {
        return Ok(None);
    }
    let url = panel.URL().ok_or("Выбранная папка недоступна")?;
    // NSURL keeps its null-terminated file-system representation live for the conversion.
    let path = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
    path.to_str()
        .map(|path| Some(path.to_owned()))
        .map_err(|_| "Имя папки должно быть в UTF-8".to_owned())
}

#[cfg(all(
    feature = "desktop",
    not(any(target_os = "linux", target_os = "macos", windows))
))]
fn pick_local_folder(
    _: &tauri::WebviewWindow,
    _: &str,
    _: Option<&Path>,
) -> Result<Option<String>, String> {
    Err("Системный выбор папки недоступен на этой платформе".into())
}

pub(crate) fn pick_folder(
    window: &tauri::WebviewWindow,
    initial_path: Option<&Path>,
) -> Result<Option<String>, String> {
    pick_local_folder(window, "Папка для работы", initial_path)
}

pub(crate) fn pick_cli_profile(window: &tauri::WebviewWindow) -> Result<Option<String>, String> {
    pick_local_folder(window, "Папка профиля CLI", None)
}

#[cfg(all(feature = "desktop", target_os = "linux"))]
pub(crate) fn pick_json_export(
    window: &tauri::WebviewWindow,
    filename: &str,
    title: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    use gtk::prelude::*;

    let parent = window
        .gtk_window()
        .map_err(|_| "Could not open the export dialog.")?;
    let dialog = gtk::FileChooserNative::new(
        Some(title),
        Some(&parent),
        gtk::FileChooserAction::Save,
        Some("Save"),
        Some("Cancel"),
    );
    dialog.set_current_name(filename);
    dialog.set_local_only(true);
    dialog.set_do_overwrite_confirmation(true);
    let path = (dialog.run() == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten();
    dialog.destroy();
    Ok(path)
}

#[cfg(all(feature = "desktop", target_os = "macos"))]
pub(crate) fn pick_json_export(
    _: &tauri::WebviewWindow,
    filename: &str,
    title: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
    use objc2_foundation::NSString;
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};

    let main = MainThreadMarker::new().ok_or("Could not open the export dialog.")?;
    let panel = NSSavePanel::savePanel(main);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setNameFieldStringValue(&NSString::from_str(filename));
    panel.setCanCreateDirectories(true);
    if panel.runModal() != NSModalResponseOK {
        return Ok(None);
    }
    let url = panel.URL().ok_or("Could not open the chosen file.")?;
    let path = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
    Ok(Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
        path.to_bytes(),
    ))))
}
