//! Windows handle operations for session storage. Directory handles that omit
//! FILE_SHARE_DELETE pin the directory while paths below it are opened.
#![allow(unsafe_code)]

use crate::io::JsonlPhysicalIdentity;
use std::{
    ffi::OsString,
    fs::{File, Metadata, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo, FileIdInfo, FileRenameInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, SetFileInformationByHandle,
};

const OPEN_REPARSE_POINT: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

pub(crate) fn require_regular(metadata: &Metadata) -> io::Result<()> {
    reject_reparse(metadata)?;
    if !metadata.is_file() {
        return Err(io::Error::other("expected a regular session file"));
    }
    Ok(())
}

fn reject_reparse(metadata: &Metadata) -> io::Result<()> {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("session path is a Windows reparse point"));
    }
    Ok(())
}

fn directory(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    let file = options.custom_flags(OPEN_REPARSE_POINT).open(path)?;
    let metadata = file.metadata()?;
    reject_reparse(&metadata)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "expected a session directory",
        ));
    }
    Ok(file)
}

pub(crate) fn pin_directory(path: &Path) -> io::Result<File> {
    directory(
        path,
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
    )
}

pub(crate) fn open_directory_for_sync(path: &Path) -> io::Result<File> {
    directory(path, OpenOptions::new().write(true))
}

pub(crate) fn path_for_handle(file: &File) -> io::Result<PathBuf> {
    // SAFETY: File keeps the handle valid across both calls, and the second
    // call is given the complete writable UTF-16 buffer it reports needing.
    let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), ptr::null_mut(), 0, 0) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = vec![0; length as usize];
    let used =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), length, 0) };
    if used == 0 {
        return Err(io::Error::last_os_error());
    }
    if used >= length {
        return Err(io::Error::other(
            "session directory path changed during query",
        ));
    }
    Ok(OsString::from_wide(&name[..used as usize]).into())
}

pub(crate) fn open_lease(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    require_regular(&file.metadata()?)?;
    Ok(file)
}

pub(crate) fn identity_for_path(path: &Path) -> io::Result<JsonlPhysicalIdentity> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    identity(&file)
}

pub(crate) fn identity(file: &File) -> io::Result<JsonlPhysicalIdentity> {
    let metadata = file.metadata()?;
    require_regular(&metadata)?;
    let mut info = FILE_ID_INFO::default();
    let mut times = FILE_BASIC_INFO::default();
    // SAFETY: Both information types are the exact writable layout expected by
    // their respective query. File keeps the handle valid for the calls.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            ptr::from_mut(&mut times).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(JsonlPhysicalIdentity {
        dev: info.VolumeSerialNumber,
        ino: u128::from_le_bytes(info.FileId.Identifier),
        size: metadata.len(),
        mtime_ns: i128::from(times.LastWriteTime) * 100,
        ctime_ns: i128::from(times.ChangeTime) * 100,
    })
}

pub(crate) fn move_to_trash(source: &Path, trash: &Path, name: &str) -> io::Result<()> {
    let trash_handle = pin_directory(trash)?;
    let parent = source
        .parent()
        .ok_or_else(|| io::Error::other("session directory has no parent"))?;
    let parent_handle = pin_directory(parent)?;
    let source_name = source
        .file_name()
        .ok_or_else(|| io::Error::other("session directory has no name"))?;
    let source = directory(
        &path_for_handle(&parent_handle)?.join(source_name),
        OpenOptions::new().access_mode(DELETE | FILE_READ_ATTRIBUTES),
    )?;
    let destination: Vec<u16> = path_for_handle(&trash_handle)?
        .join(name)
        .as_os_str()
        .encode_wide()
        .collect();
    let name_bytes = destination.len() * size_of::<u16>();
    let bytes = size_of::<FILE_RENAME_INFO>() + name_bytes;
    // u64 storage aligns the Win32 structure on x64 and keeps the optional
    // trailing terminator and all unused fields zero, including ReplaceIfExists.
    let mut storage = vec![0_u64; bytes.div_ceil(size_of::<u64>())];
    let rename = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: The buffer is aligned and large enough for the fixed header and
    // UTF-16 name. The source and target directory handles stay open for rename.
    let renamed = unsafe {
        (*rename).FileNameLength = name_bytes as u32;
        ptr::copy_nonoverlapping(
            destination.as_ptr(),
            ptr::addr_of_mut!((*rename).FileName).cast(),
            destination.len(),
        );
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfo,
            rename.cast(),
            bytes as u32,
        )
    };
    if renamed == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{io::FileSystem, lease::SessionWriteLease};
    use hoh_session_persistence::SessionAlreadyOwnedError;

    #[tokio::test]
    async fn keeps_the_write_lease_while_an_owned_session_moves_to_trash() {
        let root = tempfile::tempdir().unwrap();
        let session = root.path().join("project").join("session");
        let trash = root.path().join("trash");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::create_dir(&trash).unwrap();
        std::fs::write(session.join("session.jsonl"), "one line\n").unwrap();
        let path = session.to_str().unwrap();
        let id = "session".into();
        let lease = SessionWriteLease::acquire(path, &id).await.unwrap();
        assert!(matches!(
            SessionWriteLease::acquire(path, &id).await,
            Err(error) if error.is::<SessionAlreadyOwnedError>()
        ));

        FileSystem::default().sync_dir(path).await.unwrap();
        move_to_trash(&session, &trash, "record").unwrap();

        assert!(!session.exists());
        assert_eq!(
            std::fs::read_to_string(trash.join("record").join("session.jsonl")).unwrap(),
            "one line\n"
        );
        lease.release().await.unwrap();
    }

    #[test]
    fn file_identity_tracks_objects_instead_of_spellings() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let alias = root.path().join("alias");
        std::fs::write(&source, b"record").unwrap();
        std::fs::hard_link(&source, &alias).unwrap();
        let source_id = identity_for_path(&source).unwrap();
        assert_eq!(identity_for_path(&alias).unwrap(), source_id);

        std::fs::remove_file(&alias).unwrap();
        std::fs::write(&alias, b"record").unwrap();
        assert_ne!(identity_for_path(&alias).unwrap().ino, source_id.ino);
    }
}
