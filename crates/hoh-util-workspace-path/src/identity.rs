//! OS file identity in the two-field format used for persisted workspace bindings.

use std::{fs::Metadata, io, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryIdentity {
    pub device: u64,
    pub inode: u64,
}

/// A link or reparse point is not suitable as the final component of a bound path.
#[cfg(windows)]
pub fn is_path_redirect(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub fn is_path_redirect(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(any(unix, windows))]
fn require_directory(metadata: &Metadata) -> io::Result<()> {
    if !metadata.is_dir() || is_path_redirect(metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "workspace identity requires a directory without a final link",
        ));
    }
    Ok(())
}

/// Records a directory's native identity without following a final link.
/// Callers accepting a project path should first validate its canonical spelling.
#[cfg(unix)]
pub fn directory_identity(path: &Path) -> io::Result<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path)?;
    require_directory(&metadata)?;
    Ok(DirectoryIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(windows)]
pub fn directory_identity(path: &Path) -> io::Result<DirectoryIdentity> {
    use std::{
        fs::OpenOptions,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FileIdInfo, GetFileInformationByHandleEx,
    };

    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    require_directory(&directory.metadata()?)?;

    let mut info = FILE_ID_INFO::default();
    // SAFETY: the file owns the handle and the output points to a correctly sized FILE_ID_INFO.
    #[allow(unsafe_code)]
    let result = unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    // FileIdInfo returns the full ID (including on ReFS). Accept it only if the legacy
    // dev+ino record can represent it losslessly. Zero does not establish an identity.
    let inode = u64::try_from(u128::from_le_bytes(info.FileId.Identifier))
        .ok()
        .filter(|inode| *inode != 0)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "workspace file identity cannot be represented on this volume",
            )
        })?;
    Ok(DirectoryIdentity {
        device: info.VolumeSerialNumber,
        inode,
    })
}

#[cfg(not(any(unix, windows)))]
pub fn directory_identity(_path: &Path) -> io::Result<DirectoryIdentity> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "workspace identity is unavailable on this platform",
    ))
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_directory_changes_its_identity_at_the_original_path() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("project");
        let previous = temp.path().join("previous");
        std::fs::create_dir(&path).unwrap();
        let original = directory_identity(&path).unwrap();
        assert_eq!(directory_identity(&path).unwrap(), original);

        std::fs::rename(&path, &previous).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_ne!(directory_identity(&path).unwrap(), original);

        let file = temp.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(directory_identity(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_final_symlink_does_not_supply_a_directory_identity() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        assert!(directory_identity(&link).is_err());
    }
}
