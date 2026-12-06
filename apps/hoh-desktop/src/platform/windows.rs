use std::{
    ffi::OsStr,
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING,
            MOVEFILE_WRITE_THROUGH, MoveFileExW,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        },
        UI::{
            Shell::{
                FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog,
                IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
                ShellExecuteW,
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
    if metadata.is_dir() && !is_reparse_point(&metadata) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Atelier's app data directory must be a local directory",
    ))
}

pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// Refuse the link or reparse point on the opened handle, with no check/open race.
pub(crate) fn open_regular_file(
    options: &mut fs::OpenOptions,
    path: &Path,
) -> io::Result<fs::File> {
    let file = options
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_file() && !is_reparse_point(&metadata) {
        return Ok(file);
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut buffer: Vec<_> = value.encode_wide().collect();
    if buffer.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    buffer.push(0);
    Ok(buffer)
}

/// Publish a file or directory within the same volume. A target directory is never overwritten.
pub(crate) fn move_write_through(
    source: &Path,
    target: &Path,
    replace_file: bool,
) -> io::Result<()> {
    let source = wide(source.as_os_str())?;
    let target = wide(target.as_os_str())?;
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace_file {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    // SAFETY: both paths are live, NUL-terminated UTF-16 buffers.
    unsafe { MoveFileExW(PCWSTR(source.as_ptr()), PCWSTR(target.as_ptr()), flags) }
        .map_err(|error| io::Error::from_raw_os_error((error.code().0 & 0xFFFF) as i32))
}

pub(crate) fn pick_local_folder(
    window: &tauri::WebviewWindow,
    title: &str,
    initial_path: Option<&Path>,
) -> Result<Option<String>, String> {
    let unavailable = |_| "Выбор папки недоступен".to_owned();
    let title = wide(OsStr::new(title)).map_err(|_| "Недопустимый заголовок папки")?;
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
            .SetTitle(PCWSTR(title.as_ptr()))
            .map_err(unavailable)?;
        if let Some(path) = initial_path.and_then(|path| wide(path.as_os_str()).ok()) {
            let folder: windows::core::Result<IShellItem> =
                SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None);
            if let Ok(folder) = folder {
                let _ = dialog.SetFolder(&folder);
            }
        }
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
    let target = wide(target.as_os_str()).map_err(|_| unavailable())?;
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
