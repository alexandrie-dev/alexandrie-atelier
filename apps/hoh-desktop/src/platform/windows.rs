use std::{
    ffi::OsStr,
    fs, io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        },
        UI::{
            Shell::{
                FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog,
                IFileOpenDialog, SIGDN_FILESYSPATH, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{PCWSTR, w},
};

/// The shell uses an STA and may already have initialized one on the UI thread.
struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        // SAFETY: this changes COM initialization only for the current thread.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        }
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balance this thread's successful CoInitializeEx, including S_FALSE.
        unsafe { CoUninitialize() };
    }
}

/// Inherit access from the user's Local AppData directory. Reject directories that
/// redirect engine data, including directory junctions.
pub(crate) fn create_app_data_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Atelier's app data directory must be a local directory",
    ))
}

pub(crate) fn pick_folder(window: &tauri::WebviewWindow) -> Result<Option<String>, String> {
    let unavailable = |_| "Выбор папки недоступен".to_owned();
    let owner = window.hwnd().map_err(|_| "Нет родительского окна")?;
    let _apartment = Apartment::enter().map_err(unavailable)?;
    // SAFETY: Tauri calls this on the owning UI thread with a live parent window.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(unavailable)?;
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(unavailable)?
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_NOCHANGEDIR,
            )
            .map_err(unavailable)?;
        dialog
            .SetTitle(w!("Папка для работы"))
            .map_err(unavailable)?;
        match dialog.Show(Some(owner)) {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(error) => return Err(unavailable(error)),
        }
        let item = dialog.GetResult().map_err(unavailable)?;
        let name = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(unavailable)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        path.map(Some)
            .map_err(|_| "Имя папки должно быть в UTF-8".into())
    }
}

/// The checked URL or file path is passed in the file parameter to the shell
/// association handler. There is no command string.
pub(crate) fn open(argument: &OsStr) -> Result<(), String> {
    let unavailable = || "Не удалось открыть ссылку или файл".to_owned();
    let _apartment = Apartment::enter().map_err(|_| unavailable())?;
    let target = dunce::simplified(Path::new(argument));
    let mut target: Vec<_> = target.as_os_str().encode_wide().collect();
    if target.contains(&0) {
        return Err(unavailable());
    }
    target.push(0);
    // SAFETY: target is a live null-terminated string. Other arguments are optional.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (result.0 as isize > 32)
        .then_some(())
        .ok_or_else(unavailable)
}
