//! Native file and editor actions for a project authorized by the HoH engine.

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    path: String,
    kind: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntries {
    entries: Vec<ProjectEntry>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectText {
    relative_path: String,
    contents: String,
    byte_length: u64,
    truncated: bool,
    exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectWriteText {
    pub(crate) cwd: String,
    path: String,
    contents: String,
    expected_file_revision: String,
    identity: Option<crate::git_workspace::CheckoutIdentity>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectWriteResult {
    relative_path: String,
    file_revision: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedProjectPlan {
    relative_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContentSearch {
    pub(crate) cwd: String,
    query: String,
    limit: usize,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContentHits {
    matches: Vec<ProjectContentHit>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    regex_fallback_error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectContentHit {
    path: String,
    line_number: usize,
    line_content: String,
    match_ranges: Vec<ContentRange>,
}

#[derive(Debug, Serialize)]
struct ContentRange {
    start: usize,
    end: usize,
}

#[derive(Debug, Serialize)]
pub struct FileError {
    pub(crate) failure: &'static str,
    pub(crate) message: String,
    #[serde(rename = "recoveryPath", skip_serializing_if = "Option::is_none")]
    recovery_path: Option<String>,
}

impl FileError {
    pub(crate) fn operation(message: impl Into<String>) -> Self {
        Self::new("operation_failed", message)
    }

    fn new(failure: &'static str, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
            recovery_path: None,
        }
    }
}

#[derive(Deserialize)]
pub struct EditorPosition {
    line: Option<u32>,
    column: Option<u32>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::PrivateDirectory;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::open_project_entry;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::open_project_file;
#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    any(feature = "desktop", feature = "electron")
))]
pub(crate) use unix::{
    available_editors, list, open_editor, open_project_directory, project_root, read_icon,
    read_preview, save_plan, search_contents, write_text,
};

#[cfg(target_os = "macos")]
pub(crate) mod macos;

#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", any(feature = "desktop", feature = "electron"))
))]
fn entry_stat(parent: &std::fs::File, name: &std::ffi::CStr) -> std::io::Result<libc::stat> {
    use std::{io, mem::MaybeUninit, os::fd::AsRawFd};

    let mut metadata = MaybeUninit::uninit();
    // SAFETY: the parent descriptor and filename are live. fstatat initializes metadata on success.
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            metadata.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat returned success.
    Ok(unsafe { metadata.assume_init() })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    #[cfg(any(feature = "desktop", feature = "electron"))]
    use super::entry_stat;
    #[cfg(target_os = "macos")]
    use super::macos::{descriptor_path, visit_directory};
    #[cfg(target_os = "macos")]
    pub(crate) use super::macos::{open_project_directory, open_project_entry};
    use super::{
        ContentRange, EditorPosition, FileError, ProjectContentHit, ProjectContentHits,
        ProjectContentSearch, ProjectEntries, ProjectEntry, ProjectText,
    };
    use crate::engine::Engine;
    use crate::image_asset::ProjectRootIdentity;
    #[cfg(target_os = "linux")]
    use crate::image_asset::descriptor_path;
    #[cfg(target_os = "linux")]
    pub(crate) use crate::image_asset::{open_project_directory, open_project_entry};
    use hoh_protocol::WorkspaceResolveResult;
    use serde_json::json;
    use std::ffi::OsString;
    use std::fs::{self, File, Metadata};
    use std::io::{self, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf};
    use std::process::{Command, Stdio};

    const MAX_PATH_BYTES: usize = 4096;
    const MAX_TEXT_BYTES: u64 = 1024 * 1024;
    const MAX_DIRECTORY_ENTRIES: usize = 4096;

    /// The desktop's temporary secret directory may be nested under a user-selected workspace.
    #[derive(Default)]
    pub(crate) struct PrivateDirectory {
        paths: Vec<PathBuf>,
    }

    impl PrivateDirectory {
        pub(crate) fn new(configured: &Path) -> Self {
            let resolved = fs::canonicalize(configured).ok().or_else(|| {
                // The secret directory is created on the first write.
                let parent = fs::canonicalize(configured.parent()?).ok()?;
                Some(parent.join(configured.file_name()?))
            });
            let mut paths = vec![configured.to_owned()];
            if let Some(resolved) = resolved
                && resolved != configured
            {
                paths.push(resolved);
            }
            Self { paths }
        }

        pub(crate) fn contains(&self, path: &Path) -> bool {
            self.paths
                .iter()
                .any(|directory| path_starts_with(path, directory))
        }

        pub(crate) fn overlaps(&self, path: &Path) -> bool {
            self.contains(path)
                || self
                    .paths
                    .iter()
                    .any(|directory| path_starts_with(directory, path))
        }
    }

    fn path_starts_with(path: &Path, prefix: &Path) -> bool {
        if cfg!(target_os = "macos") {
            let mut parts = path.components();
            prefix.components().all(|other| {
                parts.next().is_some_and(|part| {
                    part.as_os_str()
                        .as_encoded_bytes()
                        .eq_ignore_ascii_case(other.as_os_str().as_encoded_bytes())
                })
            })
        } else {
            path.starts_with(prefix)
        }
    }

    /// The input is a lookup key. The engine returns the resolved path and the identity
    /// that must match the directory opened by the desktop host.
    pub(crate) fn project_root(
        engine: &Engine,
        cwd: &str,
    ) -> Result<(PathBuf, ProjectRootIdentity), String> {
        if cwd.len() > MAX_PATH_BYTES || !Path::new(cwd).is_absolute() {
            return Err("The project folder must be an absolute path.".into());
        }
        let answer: WorkspaceResolveResult =
            serde_json::from_value(engine.request("hoh/workspace/resolve", json!({ "cwd": cwd }))?)
                .map_err(|_| "The project folder identity is unknown.".to_owned())?;
        let root = PathBuf::from(answer.cwd);
        if root != Path::new(cwd) {
            return Err("The project folder has changed. Open the project again.".into());
        }
        if root
            .components()
            .any(|part| matches!(part, Component::Normal(name) if hidden_component(name)))
        {
            return Err("The project folder is protected.".into());
        }
        let parse = |part: &str| {
            part.parse::<u64>()
                .map_err(|_| "The project folder identity is invalid.".to_owned())
        };
        let identity = ProjectRootIdentity {
            device: parse(&answer.root_identity.device)?,
            inode: parse(&answer.root_identity.inode)?,
        };
        Ok((root, identity))
    }

    fn hidden_component(component: &std::ffi::OsStr) -> bool {
        [
            ".git",
            ".claude",
            ".codex",
            ".ssh",
            ".gnupg",
            crate::image_asset::IMAGE_SNAPSHOT_DIRECTORY,
        ]
        .iter()
        .any(|name| {
            if cfg!(target_os = "macos") {
                component
                    .as_encoded_bytes()
                    .eq_ignore_ascii_case(name.as_bytes())
            } else {
                component == *name
            }
        })
    }

    fn relative_path(
        root: &Path,
        path: &str,
        private: &PrivateDirectory,
    ) -> Result<PathBuf, FileError> {
        let refused = || {
            FileError::new(
                "workspace_path_outside_root",
                "The path must refer to a file or folder inside the project.",
            )
        };
        if path.len() > MAX_PATH_BYTES || path.contains(['\0', '\\']) {
            return Err(refused());
        }
        let path = Path::new(path);
        let path = if path.is_absolute() {
            path.strip_prefix(root).map_err(|_| refused())?
        } else {
            path
        };
        let mut relative = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(name) if !hidden_component(name) => relative.push(name),
                _ => return Err(refused()),
            }
        }
        if private.contains(&root.join(&relative)) {
            return Err(refused());
        }
        Ok(relative)
    }

    #[cfg(target_os = "linux")]
    fn fd_path(handle: &File) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()))
    }

    fn matches_path(handle: &File, expected: &Path) -> Result<(), FileError> {
        if descriptor_path(handle, "project entry").ok().as_deref() != Some(expected) {
            return Err(FileError::operation(
                "The project entry changed while it was open.",
            ));
        }
        Ok(())
    }

    fn entry_error(error: io::Error) -> FileError {
        if matches!(error.raw_os_error(), Some(libc::ELOOP | libc::EXDEV)) {
            return FileError::new(
                "resolved_path_outside_root",
                "The path crosses a symbolic link or filesystem boundary.",
            );
        }
        FileError::operation(format!("The project entry could not be opened: {error}"))
    }

    fn open_entry(directory: &File, relative: &Path, root: &Path) -> io::Result<File> {
        let lookup = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let entry = open_project_entry(directory, lookup)?;
        matches_path(&entry, &root.join(relative))
            .map_err(|error| io::Error::other(error.message))?;
        Ok(entry)
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    struct StagedFile<'a> {
        directory: &'a File,
        name: std::ffi::CString,
        file: File,
        published: bool,
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    impl<'a> StagedFile<'a> {
        fn create(directory: &'a File, prefix: &str, bytes: &[u8]) -> Result<Self, FileError> {
            use std::{io::Write, os::fd::FromRawFd};

            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| FileError::operation("Could not stage the file in the workspace."))?;
            let name =
                std::ffi::CString::new(format!("{prefix}{}", hoh_protocol::approval::hex(&random)))
                    .expect("temporary filename is ASCII");
            // SAFETY: the live directory and NUL-terminated name are valid. Exclusive creation
            // cannot open another entry. Only the returned descriptor is written.
            let descriptor = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDWR
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if descriptor < 0 {
                return Err(entry_error(io::Error::last_os_error()));
            }
            // SAFETY: openat returned a new descriptor owned by this file.
            let file = unsafe { File::from_raw_fd(descriptor) };
            let mut staged = Self {
                directory,
                name,
                file,
                published: false,
            };
            staged.file.write_all(bytes).map_err(entry_error)?;
            Ok(staged)
        }

        fn check_path(&self, parent: &Path) -> Result<(), FileError> {
            matches_path(
                &self.file,
                &parent.join(self.name.to_str().expect("ASCII filename")),
            )
        }
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    impl Drop for StagedFile<'_> {
        fn drop(&mut self) {
            if !self.published {
                // SAFETY: this is the temporary filename created in the live directory.
                unsafe { libc::unlinkat(self.directory.as_raw_fd(), self.name.as_ptr(), 0) };
            }
        }
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn check_replacement_attributes(file: &File) -> Result<(), FileError> {
        // SAFETY: fd is live. A zero-sized buffer asks for the number of bytes needed.
        let fd = file.as_raw_fd();
        #[cfg(target_os = "linux")]
        let extended = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0) };
        #[cfg(target_os = "macos")]
        let extended = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0, 0) };
        if extended < 0 && io::Error::last_os_error().raw_os_error() != Some(libc::ENOTSUP) {
            return Err(FileError::operation(
                "Could not check the file's extended attributes.",
            ));
        }
        if extended > 0 {
            return Err(FileError::operation(
                "Open this file in an external editor to preserve its extended attributes.",
            ));
        }
        Ok(())
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn open_plan_parent(
        root_handle: &File,
        root: &Path,
        relative: &Path,
    ) -> Result<File, FileError> {
        let mut directory = open_entry(root_handle, Path::new(""), root).map_err(entry_error)?;
        let mut directory_path = root.to_path_buf();
        for component in relative.components() {
            let child = Path::new(component.as_os_str());
            let next = match open_entry(&directory, child, &directory_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let name = std::ffi::CString::new(child.as_os_str().as_encoded_bytes())
                        .map_err(|_| FileError::operation("The plan folder name is invalid."))?;
                    matches_path(root_handle, root)?;
                    matches_path(&directory, &directory_path)?;
                    // SAFETY: this is a live directory descriptor and a single literal name.
                    let created =
                        unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o777) };
                    if created != 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::AlreadyExists {
                            return Err(FileError::operation(format!(
                                "Could not create the plan folder ({error})."
                            )));
                        }
                    }
                    // A concurrent creator may have used this name. Reopen through the same
                    // confined lookup before traversing it.
                    open_entry(&directory, child, &directory_path)
                }
                result => result,
            }
            .map_err(entry_error)?;
            if !next.metadata().map_err(entry_error)?.is_dir() {
                return Err(FileError::operation(
                    "An existing file blocks the plan folder.",
                ));
            }
            directory = next;
            directory_path.push(child);
        }
        Ok(directory)
    }

    /// Save a new Markdown plan, creating missing parent folders beneath the authorized root.
    /// Publishing does not overwrite an existing entry.
    #[cfg(any(feature = "desktop", feature = "electron"))]
    pub(crate) fn save_plan(
        root: &Path,
        identity: ProjectRootIdentity,
        path: &str,
        contents: &str,
        private: &PrivateDirectory,
    ) -> Result<super::SavedProjectPlan, FileError> {
        if Path::new(path).is_absolute() || path.ends_with('/') {
            return Err(FileError::operation(
                "Enter a relative path for a new Markdown file.",
            ));
        }
        let relative = relative_path(root, path, private)?;
        if !relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            return Err(FileError::operation(
                "Choose a Markdown filename ending in .md.",
            ));
        }
        if contents.len() as u64 > MAX_TEXT_BYTES || contents.contains('\0') {
            return Err(FileError::operation(
                "The plan must be UTF-8 text no larger than 1 MiB.",
            ));
        }
        let filename =
            std::ffi::CString::new(relative.file_name().unwrap_or_default().as_encoded_bytes())
                .map_err(|_| FileError::operation("The plan filename is invalid."))?;
        let root_handle = open_project_directory(root, identity).map_err(FileError::operation)?;
        let parent_path = relative.parent().unwrap_or(Path::new(""));
        let directory = open_plan_parent(&root_handle, root, parent_path)?;
        let staged = StagedFile::create(&directory, ".atelier-plan-", contents.as_bytes())?;
        staged.file.sync_all().map_err(entry_error)?;
        matches_path(&root_handle, root)?;
        let parent_path = root.join(parent_path);
        matches_path(&directory, &parent_path)?;
        staged.check_path(&parent_path)?;
        let parent = directory.as_raw_fd();
        // SAFETY: both names are literal components in the same live directory. linkat
        // publishes atomically, fails for an existing destination, and does not follow links.
        let linked =
            unsafe { libc::linkat(parent, staged.name.as_ptr(), parent, filename.as_ptr(), 0) };
        if linked < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::AlreadyExists {
                Err(FileError::operation(
                    "A file already exists at that path. Choose a new filename.",
                ))
            } else {
                Err(entry_error(error))
            };
        }
        Ok(super::SavedProjectPlan {
            relative_path: relative.to_string_lossy().into_owned(),
        })
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    pub(crate) fn write_text(
        root: &Path,
        root_identity: ProjectRootIdentity,
        input: super::ProjectWriteText,
        private: &PrivateDirectory,
    ) -> Result<super::ProjectWriteResult, FileError> {
        write_text_before_publish(root, root_identity, input, private, || {})
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn exchange_names(
        directory: &File,
        first: &std::ffi::CStr,
        second: &std::ffi::CStr,
    ) -> io::Result<()> {
        let fd = directory.as_raw_fd();
        // SAFETY: both names are literal components in a live, pinned directory.
        #[cfg(target_os = "linux")]
        let exchanged = unsafe {
            libc::renameat2(
                fd,
                first.as_ptr(),
                fd,
                second.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        #[cfg(target_os = "macos")]
        let exchanged = unsafe {
            libc::renameatx_np(fd, first.as_ptr(), fd, second.as_ptr(), libc::RENAME_SWAP)
        };
        if exchanged == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn same_replacement_contents(
        file: &File,
        before: &Metadata,
        observed: &Metadata,
        contents: &[u8],
    ) -> io::Result<bool> {
        use std::os::unix::fs::FileExt;

        // The exchange can update ctime. Check the inode, effective metadata and bytes,
        // then use ctime to detect changes during this read.
        if !unchanged_except_ctime(before, observed)
            || before.mode() != observed.mode()
            || before.uid() != observed.uid()
            || before.gid() != observed.gid()
        {
            return Ok(false);
        }
        let mut bytes = vec![0; contents.len()];
        file.read_exact_at(&mut bytes, 0)?;
        Ok(bytes == contents
            && check_replacement_attributes(file).is_ok()
            && unchanged(observed, &file.metadata()?))
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn write_text_before_publish(
        root: &Path,
        root_identity: ProjectRootIdentity,
        input: super::ProjectWriteText,
        private: &PrivateDirectory,
        before_publish: impl FnOnce(),
    ) -> Result<super::ProjectWriteResult, FileError> {
        use std::{ffi::CString, os::unix::fs::PermissionsExt};

        let super::ProjectWriteText {
            path,
            contents,
            expected_file_revision,
            identity,
            ..
        } = input;
        if Path::new(&path).is_absolute() || path.ends_with('/') {
            return Err(FileError::operation(
                "Enter a path relative to the selected workspace.",
            ));
        }
        let relative = relative_path(root, &path, private)?;
        let name = relative
            .file_name()
            .ok_or("Select a file to edit.")
            .map_err(FileError::operation)?;
        if contents.len() as u64 > MAX_TEXT_BYTES || contents.contains('\0') {
            return Err(FileError::operation(
                "The file must be UTF-8 text no larger than 1 MiB.",
            ));
        }
        let filename = CString::new(name.as_encoded_bytes())
            .map_err(|_| FileError::operation("The filename is invalid."))?;
        let root_handle =
            open_project_directory(root, root_identity).map_err(FileError::operation)?;
        if let Some(identity) = identity {
            crate::git_workspace::require_checkout_identity(&root_handle, root, &identity)
                .map_err(FileError::operation)?;
        }
        let parent_relative = relative.parent().unwrap_or(Path::new(""));
        let parent_path = root.join(parent_relative);
        let parent = open_entry(&root_handle, parent_relative, root).map_err(entry_error)?;
        // The metadata-only Linux descriptor pins every path component. Open the same directory
        // for advisory locking. The directory lock serializes independent Atelier saves.
        #[cfg(target_os = "linux")]
        let parent = File::open(fd_path(&parent)).map_err(entry_error)?;
        parent.lock().map_err(entry_error)?;

        let conflict = || {
            FileError::new(
                "file_changed",
                "The file changed on disk. Reload it to edit the latest version.",
            )
        };
        let open_current = || {
            open_entry(&parent, Path::new(name), &parent_path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    conflict()
                } else {
                    entry_error(error)
                }
            })
        };
        let handle = open_current()?;
        let before = handle.metadata().map_err(entry_error)?;
        if !before.is_file() || before.nlink() != 1 || before.len() > MAX_TEXT_BYTES {
            return Err(FileError::operation(
                "Only regular text files within the preview limit can be edited.",
            ));
        }
        let file = open_regular(&handle, &before).map_err(entry_error)?;
        let mut original = Vec::new();
        (&file)
            .take(MAX_TEXT_BYTES + 1)
            .read_to_end(&mut original)
            .map_err(entry_error)?;
        if !unchanged(&before, &file.metadata().map_err(entry_error)?)
            || original.len() as u64 != before.len()
            || text_revision(&before, &original) != expected_file_revision
        {
            return Err(conflict());
        }
        if original.contains(&0) || std::str::from_utf8(&original).is_err() {
            return Err(FileError::new(
                "binary_file",
                "This file is not UTF-8 text.",
            ));
        }
        let fd = parent.as_raw_fd();
        // SAFETY: fd is an open directory and filename is a single NUL-terminated name.
        if before.mode() & 0o7000 != 0
            || unsafe {
                libc::faccessat(
                    fd,
                    filename.as_ptr(),
                    libc::W_OK,
                    libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
        {
            return Err(FileError::operation("The file does not allow editing."));
        }
        // Replacement must neither discard the original attributes nor substitute inherited ones.
        check_replacement_attributes(&file)?;

        const BOM: &[u8] = b"\xef\xbb\xbf";
        let mut bytes = contents.into_bytes();
        if original.starts_with(BOM) && !bytes.starts_with(BOM) {
            if bytes.len() as u64 + BOM.len() as u64 > MAX_TEXT_BYTES {
                return Err(FileError::operation("The saved text exceeds 1 MiB."));
            }
            bytes.splice(..0, BOM.iter().copied());
        }
        let mut staged = StagedFile::create(&parent, ".atelier-file-", &bytes)?;
        let staged_meta = staged.file.metadata().map_err(entry_error)?;
        if staged_meta.uid() != before.uid() || staged_meta.gid() != before.gid() {
            // SAFETY: this is the new file owned by the active staging object.
            if unsafe { libc::fchown(staged.file.as_raw_fd(), before.uid(), before.gid()) } != 0 {
                return Err(FileError::operation(
                    "Could not preserve the file owner and group.",
                ));
            }
        }
        staged
            .file
            .set_permissions(std::fs::Permissions::from_mode(before.mode() & 0o777))
            .map_err(entry_error)?;
        check_replacement_attributes(&staged.file)?;
        staged.file.sync_all().map_err(entry_error)?;
        let prepared = staged.file.metadata().map_err(entry_error)?;
        matches_path(&root_handle, root)?;
        matches_path(&parent, &parent_path)?;
        staged.check_path(&parent_path)?;
        if !unchanged(&before, &open_current()?.metadata().map_err(entry_error)?) {
            return Err(conflict());
        }
        before_publish();
        // Exchange keeps the entry present at publication under the staging name.
        if let Err(error) = exchange_names(&parent, &staged.name, &filename) {
            return Err(match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR | libc::EISDIR) => conflict(),
                Some(libc::ENOSYS | libc::ENOTSUP | libc::EINVAL) => FileError::operation(
                    "This filesystem does not support safe replacement. Open the file in an external editor.",
                ),
                _ => entry_error(error),
            });
        }
        // The temporary name now belongs to the displaced entry. Keep it on any uncertainty.
        staged.published = true;
        let recovery_name = Path::new(staged.name.to_str().expect("ASCII filename"));
        let recovery_error = || FileError {
            failure: "file_changed",
            message:
                "Atelier saved its version and kept the previous disk version in a recovery file."
                    .into(),
            recovery_path: Some(
                parent_relative
                    .join(recovery_name)
                    .to_string_lossy()
                    .into_owned(),
            ),
        };

        let destination = parent_path.join(name);
        let displaced_entry = entry_stat(&parent, &staged.name).map_err(|_| recovery_error())?;
        if displaced_entry.st_mode & libc::S_IFMT != libc::S_IFREG || displaced_entry.st_nlink != 1
        {
            let names_displaced_entry = |name: &std::ffi::CStr| {
                entry_stat(&parent, name).is_ok_and(|entry| {
                    entry.st_dev == displaced_entry.st_dev && entry.st_ino == displaced_entry.st_ino
                })
            };
            // The exchange can move a directory or link. Restore it while both names
            // still match. If another operation intervenes, keep the entries for recovery.
            if names_displaced_entry(&staged.name)
                && matches_path(&staged.file, &destination).is_ok()
                && exchange_names(&parent, &staged.name, &filename).is_ok()
                && names_displaced_entry(&filename)
            {
                let draft_matches = staged.file.metadata().and_then(|observed| {
                    same_replacement_contents(&staged.file, &prepared, &observed, &bytes)
                });
                if matches!(draft_matches, Ok(true)) && staged.check_path(&parent_path).is_ok() {
                    staged.published = false;
                    return Err(conflict());
                }
            }
            return Err(FileError::operation(format!(
                "The entry at this path changed during the save. Check the workspace for the original and {}. Your draft is still here.",
                recovery_name.display(),
            )));
        }

        let displaced_matches = || -> io::Result<bool> {
            let displaced = open_entry(&parent, recovery_name, &parent_path)?;
            let metadata = displaced.metadata()?;
            Ok(
                same_replacement_contents(&file, &before, &metadata, &original)?
                    && matches_path(&displaced, &parent_path.join(recovery_name)).is_ok(),
            )
        };
        matches_path(&staged.file, &destination).map_err(|_| recovery_error())?;
        let published = staged.file.metadata().map_err(|_| recovery_error())?;
        if !matches!(displaced_matches(), Ok(true)) {
            return Err(recovery_error());
        }
        // SAFETY: the live directory and NUL-terminated name identify the verified original.
        if unsafe { libc::unlinkat(fd, staged.name.as_ptr(), 0) } != 0 {
            return Err(recovery_error());
        }

        Ok(super::ProjectWriteResult {
            relative_path: relative.to_string_lossy().into_owned(),
            file_revision: text_revision(&published, &bytes),
        })
    }

    #[cfg(target_os = "linux")]
    fn visit_directory(
        directory: &File,
        limit: usize,
        mut visit: impl FnMut(OsString, &'static str),
    ) -> io::Result<bool> {
        for (index, child) in fs::read_dir(fd_path(directory))?.enumerate() {
            if index == limit {
                return Ok(true);
            }
            let Ok(child) = child else { continue };
            let Ok(kind) = child.file_type() else {
                continue;
            };
            if kind.is_dir() {
                visit(child.file_name(), "directory");
            } else if kind.is_file() {
                visit(child.file_name(), "file");
            }
        }
        Ok(false)
    }

    pub(crate) fn list(
        root: &Path,
        identity: ProjectRootIdentity,
        path: &str,
        private: &PrivateDirectory,
    ) -> Result<ProjectEntries, FileError> {
        let relative = relative_path(root, path, private)?;
        let directory = open_project_directory(root, identity).map_err(FileError::operation)?;
        let entry = open_entry(&directory, &relative, root).map_err(entry_error)?;
        let mut entries = Vec::new();
        let truncated = visit_directory(&entry, MAX_DIRECTORY_ENTRIES, |name, kind| {
            if hidden_component(&name) {
                return;
            }
            let path = relative.join(name);
            if private.contains(&root.join(&path)) {
                return;
            }
            let Some(path) = path.to_str().filter(|path| {
                path.trim() == *path && !path.contains('\\') && path.len() <= MAX_PATH_BYTES
            }) else {
                return;
            };
            entries.push(ProjectEntry {
                path: path.into(),
                kind,
            });
        })
        .map_err(|error| {
            FileError::operation(format!("The project folder could not be read: {error}"))
        })?;
        matches_path(&directory, root)?;
        matches_path(&entry, &root.join(relative))?;
        entries.sort_unstable_by(|left, right| left.path.cmp(&right.path));
        Ok(ProjectEntries { entries, truncated })
    }

    pub(crate) fn search_contents(
        root: &Path,
        identity: ProjectRootIdentity,
        private: &PrivateDirectory,
        search: &ProjectContentSearch,
        cancelled: impl Fn() -> bool,
    ) -> Result<ProjectContentHits, FileError> {
        use std::collections::VecDeque;

        const MAX_ENTRIES: usize = 25_000;
        const MAX_BYTES: usize = 64 * 1024 * 1024;
        const MAX_RESULT_BYTES: usize = 2 * 1024 * 1024;
        if search.query.is_empty()
            || search.query.encode_utf16().count() > 256
            || !(1..=500).contains(&search.limit)
        {
            return Err(FileError::operation(
                "Invalid project content search query.",
            ));
        }
        let directory = open_project_directory(root, identity).map_err(FileError::operation)?;
        let ignored = if private.overlaps(root) {
            Default::default()
        } else {
            crate::git_workspace::ignored_content_paths(directory, root)
                .map_err(FileError::operation)?
        };
        let compile = |pattern: &str| {
            regex::RegexBuilder::new(pattern)
                .case_insensitive(!search.case_sensitive)
                .size_limit(1024 * 1024)
                .build()
        };
        let literal = regex::escape(&search.query);
        let (pattern, regex_fallback_error) = match compile(if search.use_regex {
            &search.query
        } else {
            &literal
        }) {
            Ok(pattern) => (pattern, None),
            Err(error) if search.use_regex => (
                compile(&literal).map_err(|error| FileError::operation(error.to_string()))?,
                Some(error.to_string()),
            ),
            Err(error) => return Err(FileError::operation(error.to_string())),
        };
        let word_char = |character: char| character.is_alphanumeric() || character == '_';
        let mut result = ProjectContentHits {
            matches: Vec::new(),
            truncated: false,
            regex_fallback_error,
        };
        let mut pending = VecDeque::from([String::new()]);
        let mut entries = 0;
        let mut bytes = 0;
        let mut result_bytes = 0;
        while let Some(path) = pending.pop_front() {
            let directory = match list(root, identity, &path, private) {
                Ok(directory) => directory,
                Err(error) if path.is_empty() => return Err(error),
                Err(_) => continue,
            };
            result.truncated |= directory.truncated;
            for entry in directory.entries {
                if cancelled() {
                    return Err(FileError::operation(
                        "Project search was replaced by a newer search.",
                    ));
                }
                if ignored.contains(&entry.path) {
                    continue;
                }
                if entries >= MAX_ENTRIES || bytes >= MAX_BYTES {
                    result.truncated = true;
                    return Ok(result);
                }
                entries += 1;
                if entry.kind == "directory" {
                    pending.push_back(entry.path);
                    continue;
                }
                let Ok(file) = read_text(root, identity, &entry.path, false, private) else {
                    continue;
                };
                bytes += file.contents.len();
                result.truncated |= file.truncated;
                for (line, content) in file.contents.lines().enumerate() {
                    let mut ranges = Vec::new();
                    let mut byte_offset = 0;
                    let mut utf16_offset = 0;
                    for hit in pattern.find_iter(content) {
                        if hit.is_empty() {
                            continue;
                        }
                        if search.whole_word
                            && (content[..hit.start()]
                                .chars()
                                .next_back()
                                .is_some_and(word_char)
                                || content[hit.end()..].chars().next().is_some_and(word_char))
                        {
                            continue;
                        }
                        if ranges.len() >= 512 {
                            result.truncated = true;
                            break;
                        }
                        let start =
                            utf16_offset + content[byte_offset..hit.start()].encode_utf16().count();
                        let end = start + hit.as_str().encode_utf16().count();
                        ranges.push(ContentRange { start, end });
                        byte_offset = hit.end();
                        utf16_offset = end;
                    }
                    if ranges.is_empty() {
                        continue;
                    }
                    result_bytes += content.len() + entry.path.len() + ranges.len() * 32;
                    if result.matches.len() >= search.limit || result_bytes > MAX_RESULT_BYTES {
                        result.truncated = true;
                        return Ok(result);
                    }
                    result.matches.push(ProjectContentHit {
                        path: entry.path.clone(),
                        line_number: line + 1,
                        line_content: content.to_owned(),
                        match_ranges: ranges,
                    });
                }
            }
        }
        Ok(result)
    }

    fn unchanged_except_ctime(before: &Metadata, after: &Metadata) -> bool {
        before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.nlink() == after.nlink()
            && before.len() == after.len()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
    }

    fn unchanged(before: &Metadata, after: &Metadata) -> bool {
        unchanged_except_ctime(before, after)
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    }

    fn text_revision(metadata: &Metadata, bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};

        let mut hash = Sha256::new();
        hash.update(metadata.dev().to_le_bytes());
        hash.update(metadata.ino().to_le_bytes());
        hash.update(metadata.mtime().to_le_bytes());
        hash.update(metadata.mtime_nsec().to_le_bytes());
        hash.update(metadata.ctime().to_le_bytes());
        hash.update(metadata.ctime_nsec().to_le_bytes());
        hash.update(bytes);
        hoh_protocol::approval::hex(&hash.finalize())
    }

    fn open_regular(handle: &File, metadata: &Metadata) -> io::Result<File> {
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the project entry is not a single-link regular file",
            ));
        }
        #[cfg(target_os = "linux")]
        let file = File::open(fd_path(handle))?;
        #[cfg(target_os = "macos")]
        let file = handle.try_clone()?;
        if !unchanged(metadata, &file.metadata()?) {
            return Err(io::Error::other(
                "the project file changed while it was opened",
            ));
        }
        Ok(file)
    }

    /// Open a regular file below an already authorized project descriptor.
    pub(crate) fn open_project_file(directory: &File, relative: &Path) -> io::Result<File> {
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(name) if !hidden_component(name)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid project file path",
            ));
        }
        let entry = open_project_entry(directory, relative)?;
        open_regular(&entry, &entry.metadata()?)
    }

    /// External previews borrow the authorized chat context, never a project
    /// grant for the target directory. Project queries still use read_text.
    pub(crate) fn read_preview(
        root: &Path,
        identity: ProjectRootIdentity,
        path: &str,
        allow_missing: bool,
        external_preview: bool,
        private: &PrivateDirectory,
    ) -> Result<ProjectText, FileError> {
        if !external_preview {
            return read_text(root, identity, path, allow_missing, private);
        }

        let candidate = crate::image_asset::external_file_path(path)
            .filter(|file| {
                !allow_missing
                    && !file.starts_with(root)
                    && !crate::image_asset::system_pseudo_path(file)
            })
            .ok_or_else(|| FileError::operation("Invalid external file preview."))?;
        // Check protected components in the entire path, including the parent.
        relative_path(Path::new("/"), path, private)?;
        open_project_directory(root, identity).map_err(FileError::operation)?;
        let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name()) else {
            return Err(FileError::operation("Missing file name."));
        };
        let directory =
            crate::image_asset::open_preview_directory(parent).map_err(FileError::operation)?;
        let mut preview = read_text_at(parent, directory, name.into(), false)?;
        preview.file_revision = None;
        Ok(preview)
    }

    pub(crate) fn read_text(
        root: &Path,
        identity: ProjectRootIdentity,
        path: &str,
        allow_missing: bool,
        private: &PrivateDirectory,
    ) -> Result<ProjectText, FileError> {
        let relative = relative_path(root, path, private)?;
        let directory = open_project_directory(root, identity).map_err(FileError::operation)?;
        read_text_at(root, directory, relative, allow_missing)
    }

    fn read_text_at(
        root: &Path,
        directory: File,
        relative: PathBuf,
        allow_missing: bool,
    ) -> Result<ProjectText, FileError> {
        let relative_path = if relative.as_os_str().is_empty() {
            ".".into()
        } else {
            relative.to_string_lossy().into_owned()
        };
        let handle = match open_entry(&directory, &relative, root) {
            Ok(handle) => handle,
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                return Ok(ProjectText {
                    relative_path,
                    contents: String::new(),
                    byte_length: 0,
                    truncated: false,
                    exists: false,
                    file_revision: None,
                });
            }
            Err(error) => return Err(entry_error(error)),
        };
        let before = handle.metadata().map_err(entry_error)?;
        if !before.is_file() {
            return Err(FileError::new(
                "path_not_file",
                "The project entry is not a regular file.",
            ));
        }
        if before.nlink() != 1 {
            return Err(FileError::operation(
                "Files with multiple hard links cannot be previewed.",
            ));
        }
        let mut bytes = Vec::new();
        let file = open_regular(&handle, &before).map_err(entry_error)?;
        (&file)
            .take(MAX_TEXT_BYTES)
            .read_to_end(&mut bytes)
            .map_err(entry_error)?;
        let after = file.metadata().map_err(entry_error)?;
        let truncated = after.len() > MAX_TEXT_BYTES;
        if !unchanged(&before, &after) || bytes.len() as u64 != after.len().min(MAX_TEXT_BYTES) {
            return Err(FileError::operation(
                "The project file changed while it was being read.",
            ));
        }
        matches_path(&directory, root)?;
        matches_path(&handle, &root.join(relative))?;
        let binary = || {
            FileError::new(
                "binary_file",
                "This file cannot be previewed as UTF-8 text.",
            )
        };
        if bytes.contains(&0) {
            return Err(binary());
        }
        let file_revision = (!truncated).then(|| text_revision(&before, &bytes));
        let contents = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) if truncated && error.utf8_error().error_len().is_none() => {
                let end = error.utf8_error().valid_up_to();
                let mut bytes = error.into_bytes();
                bytes.truncate(end);
                String::from_utf8(bytes).map_err(|_| binary())?
            }
            Err(_) => return Err(binary()),
        };
        Ok(ProjectText {
            relative_path,
            contents,
            byte_length: before.len(),
            truncated,
            exists: true,
            file_revision,
        })
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    pub(crate) fn read_icon(
        root: &Path,
        identity: ProjectRootIdentity,
        path: Option<&str>,
        private: &PrivateDirectory,
    ) -> Result<Option<crate::image_asset::ImageAsset>, FileError> {
        const COMMON_ICONS: &[&str] = &[
            "favicon.png",
            "public/favicon.png",
            "app/favicon.png",
            "app/icon.png",
            "src/app/icon.png",
            "assets/icon.png",
            "assets/logo.png",
        ];
        const MAX_ICON_BYTES: u64 = 1024 * 1024;
        if crate::image_asset::system_pseudo_path(root) {
            return Err(FileError::operation("Choose an image inside the project."));
        }
        let directory = open_project_directory(root, identity).map_err(FileError::operation)?;
        let read = |path: &str| {
            if Path::new(path).is_absolute() {
                return Err(FileError::operation("Choose an image inside the project."));
            }
            let relative = relative_path(root, path, private)?;
            let full = root.join(&relative);
            let handle = open_entry(&directory, &relative, root).map_err(entry_error)?;
            let before = handle.metadata().map_err(entry_error)?;
            if !before.is_file()
                || before.nlink() != 1
                || !(1..=MAX_ICON_BYTES).contains(&before.len())
            {
                return Err(FileError::operation(
                    "Choose a regular image file up to 1 MiB.",
                ));
            }
            let file = open_regular(&handle, &before).map_err(entry_error)?;
            let mut bytes = Vec::new();
            (&file)
                .take(MAX_ICON_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(entry_error)?;
            let after = file.metadata().map_err(entry_error)?;
            if !unchanged(&before, &after) || after.len() != bytes.len() as u64 {
                return Err(FileError::operation(
                    "The project icon changed while it was being read.",
                ));
            }
            matches_path(&directory, root)?;
            matches_path(&handle, &full)?;
            crate::image_asset::validate_project_icon(bytes, full, before)
                .map_err(FileError::operation)
        };
        match path {
            Some(path) => read(path).map(Some),
            None => Ok(COMMON_ICONS.iter().find_map(|path| read(path).ok())),
        }
    }

    #[derive(Clone, Copy)]
    enum Launch {
        Path,
        Goto,
        LineColumn,
        FileManager,
    }

    struct Editor {
        id: &'static str,
        commands: &'static [&'static str],
        base_args: &'static [&'static str],
        launch: Launch,
    }

    impl Editor {
        const fn simple(
            id: &'static str,
            commands: &'static [&'static str],
            launch: Launch,
        ) -> Self {
            Self {
                id,
                commands,
                base_args: &[],
                launch,
            }
        }
    }

    // IDs and launch shapes correspond to the installed T3 Open In menu contracts.
    const EDITORS: &[Editor] = &[
        Editor {
            id: "cursor",
            commands: &["cursor"],
            base_args: &["--classic"],
            launch: Launch::Goto,
        },
        Editor::simple("trae", &["trae"], Launch::Goto),
        Editor {
            id: "kiro",
            commands: &["kiro"],
            base_args: &["ide"],
            launch: Launch::Goto,
        },
        Editor::simple("vscode", &["code"], Launch::Goto),
        Editor::simple("vscode-insiders", &["code-insiders"], Launch::Goto),
        Editor::simple("vscodium", &["codium"], Launch::Goto),
        Editor::simple("zed", &["zed", "zeditor"], Launch::Path),
        Editor::simple("antigravity", &["antigravity-ide", "agy-ide"], Launch::Goto),
        Editor::simple("idea", &["idea"], Launch::LineColumn),
        Editor::simple("aqua", &["aqua"], Launch::LineColumn),
        Editor::simple("clion", &["clion"], Launch::LineColumn),
        Editor::simple("datagrip", &["datagrip"], Launch::LineColumn),
        Editor::simple("dataspell", &["dataspell"], Launch::LineColumn),
        Editor::simple("goland", &["goland"], Launch::LineColumn),
        Editor::simple("phpstorm", &["phpstorm"], Launch::LineColumn),
        Editor::simple("pycharm", &["pycharm"], Launch::LineColumn),
        Editor::simple("rider", &["rider"], Launch::LineColumn),
        Editor::simple("rubymine", &["rubymine"], Launch::LineColumn),
        Editor::simple("rustrover", &["rustrover"], Launch::LineColumn),
        Editor::simple("webstorm", &["webstorm"], Launch::LineColumn),
        #[cfg(target_os = "linux")]
        Editor::simple("file-manager", &["xdg-open"], Launch::FileManager),
        #[cfg(target_os = "macos")]
        Editor::simple("file-manager", &["/usr/bin/open"], Launch::FileManager),
    ];

    fn executable(commands: &[&str]) -> Option<PathBuf> {
        let available = |path: &Path| {
            fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
        };
        let search = std::env::var_os("PATH").unwrap_or_default();
        commands.iter().find_map(|command| {
            let path = Path::new(command);
            if path.is_absolute() {
                return available(path).then(|| path.to_owned());
            }
            let paths = std::env::split_paths(&search);
            // Finder launches with a short PATH. Use the same package-manager locations
            // that make provider binaries visible when HoH is launched as an app bundle.
            #[cfg(target_os = "macos")]
            let paths = paths.chain([
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ]);
            paths
                .filter(|directory| directory.is_absolute())
                .map(|directory| directory.join(command))
                .find(|path| available(path))
        })
    }

    pub(crate) fn available_editors() -> Vec<&'static str> {
        EDITORS
            .iter()
            .filter(|editor| executable(editor.commands).is_some())
            .map(|editor| editor.id)
            .collect()
    }

    fn diagnostic_target(path: &str) -> Option<(&str, EditorPosition)> {
        let positive = |text: &str| text.parse::<u32>().ok().filter(|value| *value > 0);
        let (prefix, last) = path.rsplit_once(':')?;
        let (path, line, column) = if let Some((first, end)) = last.split_once('-') {
            positive(end)?;
            (prefix, positive(first)?, None)
        } else if let Some((path, line)) = prefix.rsplit_once(':')
            && let Some(line) = positive(line)
        {
            (path, line, Some(positive(last)?))
        } else {
            (prefix, positive(last)?, None)
        };
        Some((
            path,
            EditorPosition {
                line: Some(line),
                column,
            },
        ))
    }

    fn editor_args(
        editor: &Editor,
        root: &Path,
        target: &Path,
        is_folder: bool,
        position: Option<EditorPosition>,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = editor.base_args.iter().map(OsString::from).collect();
        let arg = target.as_os_str().to_owned();
        if matches!(editor.launch, Launch::FileManager) {
            args.push(if is_folder || cfg!(target_os = "macos") {
                arg
            } else {
                target.parent().unwrap_or(root).as_os_str().to_owned()
            });
        } else if is_folder {
            if matches!(editor.launch, Launch::Goto) {
                args.push("--new-window".into());
            }
            args.push(arg);
        } else if let Some(line) = position
            .as_ref()
            .and_then(|position| position.line)
            .filter(|line| *line > 0)
        {
            let column = position
                .and_then(|position| position.column)
                .filter(|column| *column > 0);
            match editor.launch {
                Launch::Goto
                    if target
                        .to_string_lossy()
                        .split(':')
                        .skip(1)
                        .any(|part| part.parse::<u32>().is_ok()) =>
                {
                    // VS Code cannot distinguish a numeric colon segment in a legal filename from a position.
                    args.push(arg);
                }
                Launch::Goto | Launch::Path => {
                    let mut located = arg;
                    located.push(format!(":{line}"));
                    if let Some(column) = column {
                        located.push(format!(":{column}"));
                    }
                    if matches!(editor.launch, Launch::Goto) {
                        args.push("--goto".into());
                    }
                    args.push(located);
                }
                Launch::LineColumn => {
                    args.push(root.as_os_str().to_owned());
                    args.extend(["--line".into(), line.to_string().into()]);
                    if let Some(column) = column {
                        args.extend(["--column".into(), column.to_string().into()]);
                    }
                    args.push(arg);
                }
                Launch::FileManager => unreachable!("file manager arguments were handled above"),
            }
        } else {
            args.push(arg);
        }
        args
    }

    pub(crate) fn open_editor(
        root: &Path,
        identity: ProjectRootIdentity,
        path: &str,
        editor_id: &str,
        position: Option<EditorPosition>,
        private: &PrivateDirectory,
    ) -> Result<(), String> {
        let editor = EDITORS
            .iter()
            .find(|editor| editor.id == editor_id)
            .ok_or("Unknown editor.")?;
        let command = executable(editor.commands).ok_or("The editor is not installed.")?;
        let directory = open_project_directory(root, identity)?;
        let relative = relative_path(root, path, private).map_err(|error| error.message)?;
        let (entry, relative, position) = match open_entry(&directory, &relative, root) {
            Ok(entry) => (entry, relative, position),
            Err(error) if error.kind() == io::ErrorKind::NotFound && position.is_none() => {
                let (path, position) =
                    diagnostic_target(path).ok_or_else(|| entry_error(error).message)?;
                let relative = relative_path(root, path, private).map_err(|error| error.message)?;
                let entry = open_entry(&directory, &relative, root)
                    .map_err(|error| entry_error(error).message)?;
                (entry, relative, Some(position))
            }
            Err(error) => return Err(entry_error(error).message),
        };
        let target = root.join(relative);
        let metadata = entry
            .metadata()
            .map_err(|error| entry_error(error).message)?;
        if !metadata.is_dir() && !(metadata.is_file() && metadata.nlink() == 1) {
            return Err("The project entry is not a regular file or folder.".into());
        }
        if metadata.is_dir() && private.overlaps(&target) {
            return Err("The folder contains HoH private data.".into());
        }
        matches_path(&entry, &target).map_err(|error| error.message)?;
        let mut child = Command::new(command)
            .args(editor_args(
                editor,
                root,
                &target,
                metadata.is_dir(),
                position,
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("The editor could not be launched: {error}"))?;
        // Reap the launcher without holding the Tauri request open for the life of the editor.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::symlink;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);

        struct Fixture(PathBuf);

        impl Fixture {
            fn new() -> Self {
                let directory = std::env::temp_dir().canonicalize().unwrap().join(format!(
                    "hoh-project-files-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                fs::create_dir(&directory).unwrap();
                Self(directory)
            }
            fn identity(path: &Path) -> ProjectRootIdentity {
                let metadata = fs::metadata(path).unwrap();
                ProjectRootIdentity {
                    device: metadata.dev(),
                    inode: metadata.ino(),
                }
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        #[cfg(any(feature = "desktop", feature = "electron"))]
        #[test]
        fn save_plan_creates_markdown_once_inside_the_authorized_folder() {
            let fixture = Fixture::new();
            let workspace = fixture.0.join("workspace");
            let outside = fixture.0.join("outside");
            fs::create_dir_all(workspace.join("docs")).unwrap();
            fs::create_dir(&outside).unwrap();
            fs::create_dir(workspace.join(".git")).unwrap();
            let identity = Fixture::identity(&workspace);
            let private = PrivateDirectory::new(&workspace.join("private"));
            fs::create_dir(workspace.join("private")).unwrap();
            symlink(&outside, workspace.join("linked")).unwrap();
            let markdown = "# Plan\n\nExample instructions.\n";

            let first =
                save_plan(&workspace, identity, "docs/plan.md", markdown, &private).unwrap();
            assert_eq!(first.relative_path, "docs/plan.md");
            for path in [
                "docs/plan.md",
                "../outside/plan.md",
                "linked/plan.md",
                "/tmp/plan.md",
                "docs/no.sh",
                ".git/config.md",
                "private/plan.md",
            ] {
                assert!(
                    save_plan(&workspace, identity, path, "replacement", &private).is_err(),
                    "{path}"
                );
            }
            assert_eq!(
                fs::read_to_string(workspace.join("docs/plan.md")).unwrap(),
                markdown
            );
            assert_eq!(fs::read_dir(workspace.join("docs")).unwrap().count(), 1);
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            let stale = fixture.0.join("stale");
            fs::rename(&workspace, &stale).unwrap();
            fs::create_dir(&workspace).unwrap();
            assert!(
                save_plan(&workspace, identity, "untrusted/new.md", markdown, &private).is_err()
            );
            assert!(!workspace.join("untrusted").exists());
        }

        #[test]
        #[cfg(any(feature = "desktop", feature = "electron"))]
        fn save_plan_creates_missing_parents_and_refuses_a_replaced_directory() {
            let fixture = Fixture::new();
            let workspace = fixture.0.join("workspace");
            let outside = fixture.0.join("outside");
            fs::create_dir_all(workspace.join("docs")).unwrap();
            fs::create_dir(&outside).unwrap();
            let identity = Fixture::identity(&workspace);
            let private = PrivateDirectory::default();
            let path = "docs/plans/feature/draft.md";
            let markdown = "# Plan";

            let saved = save_plan(&workspace, identity, path, markdown, &private).unwrap();
            assert_eq!(saved.relative_path, path);
            assert!(save_plan(&workspace, identity, path, "replacement", &private).is_err());
            assert_eq!(fs::read_to_string(workspace.join(path)).unwrap(), markdown);

            let retained = workspace.join("retained");
            fs::rename(workspace.join("docs/plans"), &retained).unwrap();
            symlink(&outside, workspace.join("docs/plans")).unwrap();
            let error = save_plan(
                &workspace,
                identity,
                "docs/plans/missing/other.md",
                markdown,
                &private,
            )
            .expect_err("a replacement symlink must not redirect directory creation");
            assert_eq!(error.failure, "resolved_path_outside_root");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            assert_eq!(
                fs::read_to_string(retained.join("feature/draft.md")).unwrap(),
                markdown
            );
        }

        #[test]
        #[cfg(any(feature = "desktop", feature = "electron"))]
        fn editor_saves_only_matching_existing_text_and_keeps_plan_exclusive() {
            use std::{os::unix::fs::PermissionsExt, sync::Barrier};

            let fixture = Fixture::new();
            let root = fixture.0.join("workspace");
            fs::create_dir(&root).unwrap();
            let real = root.join("notes.txt");
            fs::write(&real, b"\xef\xbb\xbfInitial text\n").unwrap();
            fs::set_permissions(&real, fs::Permissions::from_mode(0o740)).unwrap();
            let outside = fixture.0.join("outside.txt");
            fs::write(&outside, "unchanged").unwrap();
            symlink(&outside, root.join("link.txt")).unwrap();
            let identity = Fixture::identity(&root);
            let private = PrivateDirectory::default();
            let version = read_text(&root, identity, "notes.txt", false, &private)
                .unwrap()
                .file_revision
                .unwrap();

            let write = |path: &str, contents: &str, version: &str| {
                write_text(
                    &root,
                    identity,
                    super::super::ProjectWriteText {
                        cwd: root.to_string_lossy().into_owned(),
                        path: path.into(),
                        contents: contents.into(),
                        expected_file_revision: version.into(),
                        identity: None,
                    },
                    &private,
                )
            };
            for path in [
                "missing.txt",
                "link.txt",
                "../outside.txt",
                ".git/config",
                ".ssh/key",
            ] {
                assert!(write(path, "blocked", &version).is_err(), "{path}");
            }
            assert_eq!(fs::read_to_string(&outside).unwrap(), "unchanged");

            let barrier = Barrier::new(2);
            let concurrent = |contents: &str| {
                barrier.wait();
                write("notes.txt", contents, &version)
            };
            let (left, right) = std::thread::scope(|scope| {
                let left = scope.spawn(|| concurrent("first"));
                let right = scope.spawn(|| concurrent("second"));
                (left.join().unwrap(), right.join().unwrap())
            });
            let one = match (left, right) {
                (Ok(saved), Err(error)) | (Err(error), Ok(saved)) => {
                    assert_eq!(error.failure, "file_changed");
                    saved
                }
                (left, right) => {
                    panic!("Expected exactly one successful replacement: {left:?} {right:?}")
                }
            };
            assert_eq!(
                read_text(&root, identity, "notes.txt", false, &private)
                    .unwrap()
                    .file_revision
                    .as_deref(),
                Some(one.file_revision.as_str())
            );
            assert_eq!(fs::metadata(&real).unwrap().mode() & 0o777, 0o740);
            assert!(fs::read(&real).unwrap().starts_with(b"\xef\xbb\xbf"));
            assert!(!root.join("missing.txt").exists());
            assert!(fs::read_dir(&root).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".atelier-file-")
            }));

            save_plan(&root, identity, "new.md", "first plan", &private).unwrap();
            assert!(save_plan(&root, identity, "new.md", "must not overwrite", &private).is_err());
            assert_eq!(
                fs::read_to_string(root.join("new.md")).unwrap(),
                "first plan"
            );
        }

        #[test]
        #[cfg(any(feature = "desktop", feature = "electron"))]
        fn editor_preserves_external_text_changed_during_publish() {
            for replace in [false, true] {
                let fixture = Fixture::new();
                let root = fixture.0.join("workspace");
                fs::create_dir_all(root.join("nested")).unwrap();
                let path = root.join("nested/notes.txt");
                fs::write(&path, "original").unwrap();
                let original_mtime = fs::metadata(&path).unwrap().modified().unwrap();
                let identity = Fixture::identity(&root);
                let private = PrivateDirectory::default();
                let revision = read_text(&root, identity, "nested/notes.txt", false, &private)
                    .unwrap()
                    .file_revision
                    .unwrap();

                let error = write_text_before_publish(
                    &root,
                    identity,
                    super::super::ProjectWriteText {
                        cwd: root.to_string_lossy().into_owned(),
                        path: "nested/notes.txt".into(),
                        contents: "Atelier draft".into(),
                        expected_file_revision: revision,
                        identity: None,
                    },
                    &private,
                    || {
                        if replace {
                            let external = root.join("nested/editor.tmp");
                            fs::write(&external, "external").unwrap();
                            fs::rename(external, &path).unwrap();
                        } else {
                            fs::write(&path, "external").unwrap();
                            File::open(&path)
                                .unwrap()
                                .set_times(std::fs::FileTimes::new().set_modified(original_mtime))
                                .unwrap();
                        }
                    },
                )
                .expect_err("a late external edit must produce a conflict");

                assert_eq!(error.failure, "file_changed");
                assert_eq!(fs::read_to_string(&path).unwrap(), "Atelier draft");
                let json = serde_json::to_value(error).unwrap();
                let recovery = json["recoveryPath"]
                    .as_str()
                    .expect("recovery path in the error");
                assert!(recovery.starts_with("nested/.atelier-file-"));
                assert_eq!(fs::read_to_string(root.join(recovery)).unwrap(), "external");
            }
        }

        #[test]
        #[cfg(any(feature = "desktop", feature = "electron"))]
        fn editor_keeps_late_directory_and_links_at_original_path() {
            for kind in ["directory", "symlink", "hard link"] {
                let fixture = Fixture::new();
                let root = fixture.0.join("workspace");
                fs::create_dir(&root).unwrap();
                let path = root.join("notes.txt");
                fs::write(&path, "original").unwrap();
                let outside = fixture.0.join("outside.txt");
                fs::write(&outside, "external").unwrap();
                let replacement = root.join("replacement");
                match kind {
                    "directory" => {
                        fs::create_dir(&replacement).unwrap();
                        fs::write(replacement.join("child"), "nested data").unwrap();
                    }
                    "symlink" => symlink(&outside, &replacement).unwrap(),
                    "hard link" => fs::hard_link(&outside, &replacement).unwrap(),
                    _ => unreachable!(),
                }
                let expected = fs::symlink_metadata(&replacement).unwrap();
                let identity = Fixture::identity(&root);
                let private = PrivateDirectory::default();
                let revision = read_text(&root, identity, "notes.txt", false, &private)
                    .unwrap()
                    .file_revision
                    .unwrap();

                let error = write_text_before_publish(
                    &root,
                    identity,
                    super::super::ProjectWriteText {
                        cwd: root.to_string_lossy().into_owned(),
                        path: "notes.txt".into(),
                        contents: "Atelier draft".into(),
                        expected_file_revision: revision,
                        identity: None,
                    },
                    &private,
                    || {
                        fs::remove_file(&path).unwrap();
                        fs::rename(&replacement, &path).unwrap();
                    },
                )
                .expect_err("a late entry of an unsupported type must cause a conflict");

                let actual = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    (actual.ino(), actual.file_type(), actual.nlink()),
                    (expected.ino(), expected.file_type(), expected.nlink()),
                    "{kind} must stay at the edited path"
                );
                if kind == "directory" {
                    assert_eq!(
                        fs::read_to_string(path.join("child")).unwrap(),
                        "nested data"
                    );
                }
                assert_eq!(fs::read_to_string(&outside).unwrap(), "external");
                assert_eq!(error.failure, "file_changed");
                assert!(error.recovery_path.is_none());
                assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
            }
        }

        #[test]
        fn content_search_respects_ignored_and_protected_paths_and_uses_utf16_ranges() {
            let fixture = Fixture::new();
            let root = fixture.0.join("project");
            fs::create_dir_all(root.join(".codex")).unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "-q", "--template="])
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .current_dir(&root)
                    .status()
                    .unwrap()
                    .success()
            );
            fs::write(root.join(".gitignore"), "*.log\n").unwrap();
            fs::write(root.join("hidden.log"), "Fox").unwrap();
            fs::write(root.join(".codex/notes"), "Fox").unwrap();
            fs::write(root.join("notes.md"), "intro\n🦊 Fox foxes [shown]\n").unwrap();
            fs::write(fixture.0.join("outside"), "Fox").unwrap();
            symlink(fixture.0.join("outside"), root.join("escape")).unwrap();
            let identity = Fixture::identity(&root);
            let search = ProjectContentSearch {
                cwd: root.to_string_lossy().into_owned(),
                query: "fox".to_owned(),
                limit: 3,
                case_sensitive: false,
                whole_word: true,
                use_regex: false,
            };
            let result = search_contents(
                &root,
                identity,
                &PrivateDirectory::default(),
                &search,
                || false,
            )
            .unwrap();
            assert!(!result.truncated);
            let [hit] = result.matches.as_slice() else {
                panic!("expected one whole-word match: {result:?}")
            };
            assert_eq!(hit.path, "notes.md");
            assert_eq!(hit.line_number, 2);
            assert_eq!(hit.match_ranges.len(), 1);
            assert_eq!((hit.match_ranges[0].start, hit.match_ranges[0].end), (3, 6));

            let bracket = ProjectContentSearch {
                query: "[".to_owned(),
                whole_word: false,
                use_regex: true,
                ..search
            };
            let result = search_contents(
                &root,
                identity,
                &PrivateDirectory::default(),
                &bracket,
                || false,
            )
            .unwrap();
            assert!(result.regex_fallback_error.is_some());
            assert_eq!(result.matches[0].line_content, "🦊 Fox foxes [shown]");
        }

        #[test]
        fn opens_nested_project_paths_without_exposing_other_roots() {
            let fixture = Fixture::new();
            let root = fixture.0.join("project");
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir(root.join(".codex")).unwrap();
            fs::write(root.join(".codex/token"), "hidden").unwrap();
            let archive = crate::image_asset::IMAGE_SNAPSHOT_DIRECTORY;
            let archived_file = format!("{archive}/saved.image");
            fs::create_dir(root.join(archive)).unwrap();
            fs::write(root.join(&archived_file), "snapshot mock").unwrap();
            #[cfg(target_os = "macos")]
            assert!(
                read_text(
                    &root,
                    Fixture::identity(&root),
                    ".CODEX/token",
                    false,
                    &PrivateDirectory::default()
                )
                .is_err()
            );
            fs::write(root.join("src/main.txt"), "привет").unwrap();
            fs::write(fixture.0.join("secret"), "secret").unwrap();
            fs::hard_link(fixture.0.join("secret"), root.join("hardlink")).unwrap();
            symlink(&fixture.0, root.join("escape")).unwrap();
            let identity = Fixture::identity(&root);
            let entries = list(&root, identity, "src", &PrivateDirectory::default()).unwrap();
            assert_eq!(entries.entries[0].path, "src/main.txt");
            assert_eq!(
                read_text(
                    &root,
                    identity,
                    "src/main.txt",
                    false,
                    &PrivateDirectory::default()
                )
                .unwrap()
                .contents,
                "привет"
            );
            for path in [
                "../secret",
                "escape/secret",
                "hardlink",
                ".codex/token",
                &archived_file,
            ] {
                assert!(
                    read_text(&root, identity, path, true, &PrivateDirectory::default()).is_err(),
                    "accepted {path}"
                );
            }
            assert!(list(&root, identity, "escape", &PrivateDirectory::default()).is_err());
            assert!(
                !list(&root, identity, "", &PrivateDirectory::default())
                    .unwrap()
                    .entries
                    .iter()
                    .any(|entry| entry.path == ".codex"
                        || entry.path == "escape"
                        || entry.path == archive)
            );
        }

        #[test]
        fn project_listing_returns_immediate_entries_and_rejects_protected_paths() {
            let fixture = Fixture::new();
            let root = fixture.0.join("project");
            fs::create_dir_all(root.join(".git/refs")).unwrap();
            fs::create_dir(root.join("empty")).unwrap();
            fs::create_dir(root.join("nested")).unwrap();
            fs::write(root.join(".gitignore"), "*.log\n").unwrap();
            fs::write(root.join("ignored.log"), "local output").unwrap();
            fs::write(root.join("nested/child.txt"), "child").unwrap();
            symlink(&fixture.0, root.join("escape")).unwrap();
            let identity = Fixture::identity(&root);
            let private = PrivateDirectory::default();

            let result = list(&root, identity, "", &private).unwrap();
            assert!(!result.truncated);
            let entries: Vec<_> = result
                .entries
                .iter()
                .map(|entry| (entry.path.as_str(), entry.kind))
                .collect();
            assert_eq!(
                entries,
                [
                    (".gitignore", "file"),
                    ("empty", "directory"),
                    ("ignored.log", "file"),
                    ("nested", "directory")
                ]
            );
            for path in ["../", ".git", ".git/refs", "escape", "escape/project"] {
                assert!(list(&root, identity, path, &private).is_err(), "{path}");
            }
            assert!(
                list(&root, identity, "empty", &private)
                    .unwrap()
                    .entries
                    .is_empty()
            );
        }

        #[test]
        fn project_entries_classify_by_native_kind_instead_of_filename_suffix() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            fs::write(root.join("Makefile"), "all:").unwrap();
            fs::write(root.join(".gitignore"), "*.o").unwrap();
            fs::create_dir(root.join("notes.txt")).unwrap();
            let listing = list(
                root,
                Fixture::identity(root),
                "",
                &PrivateDirectory::default(),
            )
            .unwrap();
            let entries: Vec<_> = listing
                .entries
                .iter()
                .map(|entry| (entry.path.as_str(), entry.kind))
                .collect();
            assert_eq!(
                entries,
                [
                    (".gitignore", "file"),
                    ("Makefile", "file"),
                    ("notes.txt", "directory")
                ]
            );
        }

        #[test]
        fn reads_relative_utf8_bom_and_whitespace_paths_exactly() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            fs::create_dir(root.join("src")).unwrap();
            for (relative, contents) in [
                ("src/answer.ts", "A café 🐈\n"),
                ("src/notes.txt", "\u{feff}café\n"),
                ("src/ report.txt", "leading space\n"),
                ("src/report.txt ", "trailing space\n"),
                ("src/\treport.txt\t", "tabs\n"),
                ("src/ ", "whitespace-only basename\n"),
            ] {
                fs::write(root.join(relative), contents).unwrap();
                let text = read_text(
                    root,
                    Fixture::identity(root),
                    relative,
                    false,
                    &PrivateDirectory::default(),
                )
                .unwrap();
                assert_eq!(text.relative_path, relative);
                assert_eq!(text.contents, contents);
                assert_eq!(text.byte_length, contents.len() as u64);
                assert!(!text.truncated);
                assert!(text.exists);
            }
        }

        #[test]
        fn preview_trims_only_an_incomplete_scalar_at_its_byte_limit() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            for scalar in ["€", "🐈"] {
                for bytes_before_cap in 1..=scalar.len() {
                    let prefix = "a".repeat(MAX_TEXT_BYTES as usize - bytes_before_cap);
                    let contents = format!("{prefix}{scalar}\n");
                    fs::write(root.join("notes"), &contents).unwrap();
                    let text = read_text(
                        root,
                        Fixture::identity(root),
                        "notes",
                        false,
                        &PrivateDirectory::default(),
                    )
                    .unwrap();
                    let expected_len = if bytes_before_cap == scalar.len() {
                        MAX_TEXT_BYTES as usize
                    } else {
                        prefix.len()
                    };
                    assert_eq!(text.contents, &contents[..expected_len]);
                    assert_eq!(text.byte_length, contents.len() as u64);
                    assert!(text.truncated);
                }
            }
        }

        #[test]
        fn preview_rejects_late_nul_and_invalid_utf8_without_returning_the_text_prefix() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            for malformed in [0, 0xff] {
                let mut bytes = b"fixture file contents".repeat(1024);
                bytes.push(malformed);
                fs::write(root.join("invalid"), bytes).unwrap();
                let error = read_text(
                    root,
                    Fixture::identity(root),
                    "invalid",
                    false,
                    &PrivateDirectory::default(),
                )
                .unwrap_err();
                assert_eq!(error.failure, "binary_file");
                assert!(!error.message.contains("fixture file contents"));
            }
        }

        #[test]
        fn optional_project_read_distinguishes_an_absent_leaf_from_an_outside_link() {
            let fixture = Fixture::new();
            let root = fixture.0.join("project");
            let outside = fixture.0.join("outside");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&outside).unwrap();
            symlink(&outside, root.join("linked")).unwrap();
            let identity = Fixture::identity(&root);
            let private = PrivateDirectory::default();
            let missing = read_text(&root, identity, "missing.txt", true, &private).unwrap();
            assert!(!missing.exists);
            assert!(read_text(&root, identity, "linked/missing.txt", true, &private).is_err());
        }

        #[test]
        fn preview_rejects_a_named_pipe_without_waiting_for_a_writer() {
            let fixture = Fixture::new();
            let root = fixture.0.clone();
            let pipe =
                std::ffi::CString::new(root.join("pipe").as_os_str().as_encoded_bytes()).unwrap();
            // The fixture owns the path and the C string outlives mkfifo.
            assert_eq!(
                unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) },
                0,
                "{}",
                io::Error::last_os_error()
            );
            let (send, receive) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                let result = read_text(
                    &root,
                    Fixture::identity(&root),
                    "pipe",
                    false,
                    &PrivateDirectory::default(),
                );
                send.send(result).unwrap();
            });
            let error = receive
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("project preview blocked on a named pipe")
                .unwrap_err();
            assert_eq!(error.failure, "path_not_file");
            reader.join().unwrap();
        }

        #[test]
        fn reports_missing_and_directory_results_and_caps_utf8_preview() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            let identity = Fixture::identity(root);
            let mut content = vec![b'a'; MAX_TEXT_BYTES as usize - 1];
            content.extend_from_slice("я".as_bytes());
            fs::write(root.join("large"), &content).unwrap();
            fs::write(root.join("empty"), "").unwrap();
            fs::write(root.join("binary"), [0x00, 0xff]).unwrap();
            assert!(
                read_text(root, identity, "empty", false, &PrivateDirectory::default())
                    .unwrap()
                    .contents
                    .is_empty()
            );
            assert_eq!(
                read_text(
                    root,
                    identity,
                    "binary",
                    false,
                    &PrivateDirectory::default()
                )
                .unwrap_err()
                .failure,
                "binary_file"
            );
            assert_eq!(
                read_text(root, identity, ".", false, &PrivateDirectory::default())
                    .unwrap_err()
                    .failure,
                "path_not_file"
            );
            assert!(
                !read_text(
                    root,
                    identity,
                    "missing",
                    true,
                    &PrivateDirectory::default()
                )
                .unwrap()
                .exists
            );
            let text =
                read_text(root, identity, "large", false, &PrivateDirectory::default()).unwrap();
            assert!(text.truncated);
            assert_eq!(text.byte_length, content.len() as u64);
            assert_eq!(text.contents.len(), MAX_TEXT_BYTES as usize - 1);
        }

        #[test]
        fn excludes_the_configured_private_directory_inside_a_project() {
            let fixture = Fixture::new();
            let root = fixture.0.as_path();
            let runtime = root.join("runtime");
            let secrets = runtime.join("private");
            fs::create_dir_all(&secrets).unwrap();
            fs::write(secrets.join("secret"), "fixture private data").unwrap();
            fs::write(runtime.join("private-notes.txt"), "fixture notes").unwrap();

            // Resolve configured runtime directory aliases before comparing against the project.
            symlink(&runtime, root.join("runtime-alias")).unwrap();
            let private = PrivateDirectory::new(&root.join("runtime-alias/private"));
            let identity = Fixture::identity(root);
            let observed = list(root, identity, "runtime", &private).unwrap();
            assert_eq!(observed.entries.len(), 1);
            assert_eq!(observed.entries[0].path, "runtime/private-notes.txt");
            assert!(list(root, identity, "runtime/private", &private).is_err());
            assert!(read_text(root, identity, "runtime/private/secret", false, &private).is_err());
            assert_eq!(
                read_text(root, identity, "runtime/private-notes.txt", false, &private)
                    .unwrap()
                    .contents,
                "fixture notes"
            );
            assert!(private.overlaps(root));
            assert!(private.overlaps(&secrets));
            assert!(!private.overlaps(&root.join("project")));
        }

        #[test]
        fn binds_reads_to_the_authorized_root_identity() {
            let fixture = Fixture::new();
            let root = fixture.0.join("project");
            fs::create_dir(&root).unwrap();
            let identity = Fixture::identity(&root);
            fs::rename(&root, fixture.0.join("old-project")).unwrap();
            fs::create_dir(&root).unwrap();
            fs::write(root.join("newfile"), "private").unwrap();
            assert!(list(&root, identity, "", &PrivateDirectory::default()).is_err());
            assert!(
                read_text(
                    &root,
                    identity,
                    "newfile",
                    false,
                    &PrivateDirectory::default()
                )
                .is_err()
            );
        }

        #[test]
        fn replacing_one_authorized_root_does_not_change_another_roots_readable_files() {
            let fixture = Fixture::new();
            let first = fixture.0.join("first");
            let second = fixture.0.join("second");
            for (root, text) in [(&first, "first contents"), (&second, "second contents")] {
                fs::create_dir(root).unwrap();
                fs::write(root.join("report.txt"), text).unwrap();
            }
            let first_identity = Fixture::identity(&first);
            let second_identity = Fixture::identity(&second);
            let private = PrivateDirectory::default();
            fs::rename(&first, fixture.0.join("original-first")).unwrap();
            fs::create_dir(&first).unwrap();
            fs::write(first.join("report.txt"), "replacement first contents").unwrap();

            for allow_missing in [false, true] {
                assert!(
                    read_text(
                        &first,
                        first_identity,
                        "report.txt",
                        allow_missing,
                        &private
                    )
                    .is_err()
                );
                assert_eq!(
                    read_text(
                        &second,
                        second_identity,
                        "report.txt",
                        allow_missing,
                        &private
                    )
                    .unwrap()
                    .contents,
                    "second contents"
                );
            }
        }

        #[test]
        fn project_listing_recovers_when_a_child_directory_reappears() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let child = root.join("docs");
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let listing = || list(root, identity, "docs", &private);

            fs::create_dir(&child).unwrap();
            fs::write(child.join("old.txt"), "old").unwrap();
            assert_eq!(listing().unwrap().entries[0].path, "docs/old.txt");

            fs::rename(&child, root.join("previous-docs")).unwrap();
            assert!(listing().is_err());

            fs::create_dir(&child).unwrap();
            fs::write(child.join("current.txt"), "new").unwrap();
            let entries = listing().unwrap().entries;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].path, "docs/current.txt");
        }

        #[test]
        fn project_queries_observe_file_and_directory_replacements() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let child = root.join("notes");
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let listing = || list(root, identity, "", &private).unwrap().entries;

            fs::create_dir(&child).unwrap();
            assert_eq!(listing()[0].kind, "directory");
            fs::remove_dir(&child).unwrap();
            fs::write(&child, "notes").unwrap();

            let entries = listing();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].path, "notes");
            assert_eq!(entries[0].kind, "file");
            assert!(list(root, identity, "notes", &private).is_err());
            assert_eq!(
                read_text(root, identity, "notes", false, &private)
                    .unwrap()
                    .contents,
                "notes"
            );

            fs::remove_file(&child).unwrap();
            fs::create_dir(&child).unwrap();
            assert_eq!(listing()[0].kind, "directory");
            assert_eq!(
                read_text(root, identity, "notes", false, &private)
                    .unwrap_err()
                    .failure,
                "path_not_file"
            );
        }

        #[test]
        fn project_listing_flags_the_entry_limit_and_recovers_below_it() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let listing = || list(root, identity, "", &private).unwrap();
            for index in 0..MAX_DIRECTORY_ENTRIES {
                fs::write(root.join(format!("page-{index:04}.txt")), "").unwrap();
            }

            let extra = root.join("overflow");
            fs::create_dir(&extra).unwrap();
            let capped = listing();
            assert!(capped.truncated);
            assert_eq!(capped.entries.len(), MAX_DIRECTORY_ENTRIES);

            fs::remove_dir(extra).unwrap();
            let complete = listing();
            assert!(!complete.truncated);
            assert_eq!(complete.entries.len(), MAX_DIRECTORY_ENTRIES);
            for (index, entry) in complete.entries.iter().enumerate() {
                assert_eq!(entry.path, format!("page-{index:04}.txt"));
                assert_eq!(entry.kind, "file");
            }
        }

        #[test]
        fn optional_project_read_observes_creation_and_deletion() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let file = root.join("report.txt");
            let read = || read_text(root, identity, "report.txt", true, &private).unwrap();

            let initial = read();
            assert!(!initial.exists);
            assert!(initial.contents.is_empty());
            assert_eq!(initial.byte_length, 0);

            fs::write(&file, "draft").unwrap();
            let created = read();
            assert!(created.exists);
            assert_eq!(created.contents, "draft");
            assert_eq!(created.byte_length, 5);

            fs::remove_file(file).unwrap();
            let deleted = read();
            assert!(!deleted.exists);
            assert!(deleted.contents.is_empty());
            assert_eq!(deleted.byte_length, 0);
        }

        #[test]
        fn authorized_project_read_rejects_an_unselected_directory_alias() {
            let fixture = Fixture::new();
            let root = fixture.0.join("checkout");
            let alias = fixture.0.join("shortcut");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("report.txt"), "draft").unwrap();
            symlink(&root, &alias).unwrap();
            let identity = Fixture::identity(&root);
            let private = PrivateDirectory::default();

            assert_eq!(
                read_text(&root, identity, "report.txt", false, &private)
                    .unwrap()
                    .contents,
                "draft"
            );
            assert!(list(&alias, identity, "", &private).is_err());
            assert!(read_text(&alias, identity, "report.txt", false, &private).is_err());
        }

        #[test]
        fn project_reads_keep_numeric_colons_and_percent_sequences_literal() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let files = [
                ("report", "plain"),
                ("report:123", "literal colon"),
                ("file name.txt", "literal space"),
                ("file%20name.txt", "literal percent"),
            ];
            for (name, contents) in files {
                fs::write(root.join(name), contents).unwrap();
            }

            for (name, contents) in files {
                let result = read_text(root, identity, name, false, &private).unwrap();
                assert_eq!(result.relative_path, name);
                assert_eq!(result.contents, contents);
            }
        }

        #[test]
        fn project_reads_return_fresh_bytes_after_same_length_edits_and_replacement() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let file = root.join("notes.txt");
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let read = |expected| {
                let result = read_text(root, identity, "notes.txt", false, &private).unwrap();
                assert_eq!(result.byte_length, 5);
                assert_eq!(result.contents, expected);
            };

            fs::write(&file, "first").unwrap();
            read("first");
            fs::write(&file, "other").unwrap();
            read("other");
            let replacement = root.join("replacement.txt");
            fs::write(&replacement, "third").unwrap();
            fs::rename(replacement, file).unwrap();
            read("third");
        }

        #[test]
        fn project_listing_and_read_treat_a_tilde_as_a_literal_child() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            fs::create_dir(root.join("~")).unwrap();
            fs::write(root.join("~/notes.txt"), "inside project").unwrap();
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();

            let entries = list(root, identity, "~", &private).unwrap().entries;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].path, "~/notes.txt");
            assert_eq!(
                read_text(root, identity, "~/notes.txt", false, &private)
                    .unwrap()
                    .contents,
                "inside project"
            );
        }

        #[test]
        fn removing_a_folder_leaves_a_sibling_with_the_same_prefix_readable() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            for (name, contents) in [("docs", "remove"), ("docs-old", "keep")] {
                fs::create_dir(root.join(name)).unwrap();
                fs::write(root.join(name).join("readme.txt"), contents).unwrap();
            }
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let listing = || list(root, identity, "", &private).unwrap().entries;

            assert_eq!(listing().len(), 2);
            fs::remove_dir_all(root.join("docs")).unwrap();
            let after = listing();
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].path, "docs-old");
            assert_eq!(
                read_text(root, identity, "docs-old/readme.txt", false, &private)
                    .unwrap()
                    .contents,
                "keep"
            );
        }

        #[test]
        fn project_reads_accept_nested_absolute_paths_but_refuse_a_shared_prefix_sibling() {
            let fixture = Fixture::new();
            let root = fixture.0.join("repo");
            let sibling = fixture.0.join("repo-other");
            for (folder, contents) in [(&root, "selected"), (&sibling, "sibling")] {
                fs::create_dir_all(folder.join("src")).unwrap();
                fs::write(folder.join("src/notes.txt"), contents).unwrap();
            }
            let private = PrivateDirectory::default();
            let identity = Fixture::identity(&root);
            let absolute = root.join("src/notes.txt");
            for path in ["src/notes.txt", absolute.to_str().unwrap()] {
                let read = read_text(&root, identity, path, false, &private).unwrap();
                assert_eq!(read.relative_path, "src/notes.txt");
                assert_eq!(read.contents, "selected");
            }
            let outside = sibling.join("src/notes.txt");
            assert_eq!(
                read_text(&root, identity, outside.to_str().unwrap(), false, &private)
                    .unwrap_err()
                    .failure,
                "workspace_path_outside_root"
            );
            assert_eq!(
                read_text(
                    &sibling,
                    Fixture::identity(&sibling),
                    "src/notes.txt",
                    false,
                    &private
                )
                .unwrap()
                .contents,
                "sibling"
            );
        }

        #[test]
        fn external_preview_checks_the_full_path_and_the_chat_root() {
            let fixture = Fixture::new();
            let root = fixture.0.join("chat");
            let sibling = fixture.0.join("chat-feature");
            let secrets = sibling.join("private");
            let protected = sibling.join(".ssh");
            for dir in [&root, &secrets, &protected] {
                fs::create_dir_all(dir).unwrap();
                fs::write(dir.join("notes"), "protected").unwrap();
            }
            let private = PrivateDirectory::new(&secrets);
            let identity = Fixture::identity(&root);
            let path = sibling.join("example.py");
            fs::write(&path, "print(42)").unwrap();
            symlink(&sibling, fixture.0.join("alias")).unwrap();
            symlink(&path, sibling.join("link")).unwrap();
            let preview = |file: &Path| {
                read_preview(
                    &root,
                    identity,
                    file.to_str().unwrap(),
                    false,
                    true,
                    &private,
                )
            };
            let source = preview(&path).unwrap();
            assert_eq!(source.contents, "print(42)");
            assert!(source.file_revision.is_none());
            for refused in [
                root.join("notes"),
                secrets.join("notes"),
                protected.join("notes"),
                fixture.0.join("alias/example.py"),
                sibling.join("link"),
                root.join("../chat-feature/example.py"),
                PathBuf::from("example.py"),
                PathBuf::from("/proc/version"),
            ] {
                assert!(preview(&refused).is_err(), "{refused:?}");
            }
            fs::rename(&root, fixture.0.join("old-chat")).unwrap();
            fs::create_dir(&root).unwrap();
            assert!(preview(&path).is_err());
        }

        #[test]
        fn project_path_limit_rejects_an_overlong_path_before_optional_read() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let path = "é".repeat(MAX_PATH_BYTES / 2);
            let bounded = relative_path(root, &path, &private).unwrap();
            assert_eq!(bounded.to_str().unwrap(), path);
            let oversized = format!("{path}a");
            assert_eq!(
                read_text(root, identity, &oversized, true, &private)
                    .unwrap_err()
                    .failure,
                "workspace_path_outside_root"
            );
        }

        #[test]
        fn nested_listings_keep_same_named_children_scoped_to_their_branches() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            for subtree in ["src/tools/docs", "tests/tools/docs", "archive/tools/docs"] {
                fs::create_dir_all(root.join(subtree)).unwrap();
                fs::write(root.join(subtree).join("readme.txt"), subtree).unwrap();
                fs::write(root.join(subtree).join("notes.txt"), "notes").unwrap();
            }

            for subtree in ["src/tools/docs", "tests/tools/docs", "archive/tools/docs"] {
                let parent = Path::new(subtree).parent().unwrap().to_str().unwrap();
                let children = list(root, identity, parent, &private).unwrap().entries;
                assert_eq!(children.len(), 1);
                assert_eq!(children[0].path, subtree);
                assert_eq!(children[0].kind, "directory");

                let contents = list(root, identity, subtree, &private).unwrap().entries;
                let paths: Vec<_> = contents.iter().map(|entry| entry.path.as_str()).collect();
                assert_eq!(
                    paths,
                    [
                        format!("{subtree}/notes.txt"),
                        format!("{subtree}/readme.txt")
                    ]
                );
                assert_eq!(
                    read_text(
                        root,
                        identity,
                        &format!("{subtree}/readme.txt"),
                        false,
                        &private
                    )
                    .unwrap()
                    .contents,
                    subtree
                );
            }
        }

        #[test]
        fn capped_nested_listing_leaves_sibling_entries_and_reads_intact() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let wide = "src/wide";
            let sibling = "src/sibling";
            for directory in [wide, sibling] {
                fs::create_dir_all(root.join(directory)).unwrap();
                fs::write(root.join(directory).join("readme.txt"), directory).unwrap();
            }
            for index in 0..MAX_DIRECTORY_ENTRIES {
                fs::write(root.join(wide).join(format!("page-{index:04}.txt")), "").unwrap();
            }
            let listing = |path| list(root, identity, path, &private).unwrap();
            let capped = listing(wide);
            assert!(capped.truncated);
            assert_eq!(capped.entries.len(), MAX_DIRECTORY_ENTRIES);
            assert!(
                capped
                    .entries
                    .iter()
                    .all(|entry| entry.path.starts_with("src/wide/"))
            );

            let assert_sibling = || {
                let listing = listing(sibling);
                assert!(!listing.truncated);
                assert_eq!(listing.entries.len(), 1);
                assert_eq!(listing.entries[0].path, "src/sibling/readme.txt");
                let text =
                    read_text(root, identity, "src/sibling/readme.txt", false, &private).unwrap();
                assert_eq!(text.contents, sibling);
            };
            assert_sibling();
            fs::remove_file(root.join(wide).join("page-0000.txt")).unwrap();
            let complete = listing(wide);
            assert!(!complete.truncated);
            assert_eq!(complete.entries.len(), MAX_DIRECTORY_ENTRIES);
            assert_eq!(complete.entries.last().unwrap().path, "src/wide/readme.txt");
            assert_sibling();
        }

        #[test]
        fn project_source_read_keeps_fragment_like_names_and_markup_literal() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            fs::create_dir(root.join("src")).unwrap();
            let files = [
                ("src/guide", "Plain sibling"),
                (
                    "src/guide#topic.txt",
                    "\t<div>café &amp; text</div> \n\nLast line  ",
                ),
                ("src/guide?draft.txt", "  # Header\r\n\t**literal**"),
            ];
            for (path, body) in files {
                fs::write(root.join(path), body).unwrap();
            }
            let listing = list(root, identity, "src", &private).unwrap();
            assert_eq!(
                listing
                    .entries
                    .iter()
                    .map(|entry| entry.path.as_str())
                    .collect::<Vec<_>>(),
                files.map(|(path, _)| path),
            );
            for (path, body) in files {
                let text = read_text(root, identity, path, false, &private).unwrap();
                assert_eq!(text.relative_path, path);
                assert_eq!(text.contents, body);
                assert_eq!(text.byte_length, body.len() as u64);
                assert!(!text.truncated);
            }
        }

        #[test]
        fn source_preview_preserves_crlf_and_an_unterminated_last_line_at_the_byte_limit() {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let identity = Fixture::identity(root);
            let private = PrivateDirectory::default();
            let path = "source.txt";
            let body = "record\r\n".repeat((MAX_TEXT_BYTES as usize - 4) / 8) + "last";
            assert!(body.len() <= MAX_TEXT_BYTES as usize);
            let exact = format!("{body}{}", "x".repeat(MAX_TEXT_BYTES as usize - body.len()));
            fs::write(root.join(path), &exact).unwrap();

            let read = || read_text(root, identity, path, false, &private).unwrap();
            let complete = read();
            assert_eq!(complete.contents, exact);
            assert_eq!(complete.byte_length, MAX_TEXT_BYTES);
            assert!(!complete.truncated);

            fs::write(root.join(path), format!("{exact} continued")).unwrap();
            let capped = read();
            assert_eq!(capped.contents, exact);
            assert_eq!(
                capped.byte_length,
                MAX_TEXT_BYTES + " continued".len() as u64
            );
            assert!(capped.truncated);
        }

        #[test]
        fn editor_lookup_uses_absolute_paths_and_skips_non_executable_candidates() {
            use std::os::unix::fs::PermissionsExt;

            const CHILD: &str = "HOH_TEST_EDITOR_SEARCH_ROOT";
            const EDITOR: &str = "hoh-editor-search-fixture";
            if let Some(root) = std::env::var_os(CHILD) {
                let root = PathBuf::from(root);
                let preferred = root.join("first").join(EDITOR);
                let fallback = root.join("second").join(EDITOR);
                assert_eq!(executable(&[EDITOR]), Some(fallback));
                fs::set_permissions(&preferred, fs::Permissions::from_mode(0o700)).unwrap();
                assert_eq!(executable(&[EDITOR]), Some(preferred));
                return;
            }

            let fixture = Fixture::new();
            let root = &fixture.0;
            let first = root.join("first");
            let second = root.join("second");
            for folder in [root.join("relative"), first.clone(), second.clone()] {
                fs::create_dir(&folder).unwrap();
                let file = folder.join(EDITOR);
                fs::write(&file, "").unwrap();
                let mode = if folder == first { 0o600 } else { 0o700 };
                fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            }

            let path = std::env::join_paths([PathBuf::from("relative"), first, second]).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "project_files::unix::tests::editor_lookup_uses_absolute_paths_and_skips_non_executable_candidates"])
                .current_dir(root)
                .env(CHILD, root)
                .env("PATH", path)
                .output()
                .unwrap();
            let output = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && output.contains("1 passed"),
                "{output}"
            );
        }

        #[test]
        fn native_editor_opens_a_real_folder_and_literal_document_but_refuses_a_missing_file() {
            use std::{
                os::unix::fs::PermissionsExt,
                time::{Duration, Instant},
            };

            const CHILD: &str = "HOH_TEST_EDITOR_OPEN_ROOT";
            if let Some(root) = std::env::var_os(CHILD) {
                let root = PathBuf::from(root);
                let identity = Fixture::identity(&root);
                let private = PrivateDirectory::default();
                let open = |path| open_editor(&root, identity, path, "vscode", None, &private);
                let document = "Résumé & notes.pdf";
                let check = |expected: &[&str]| {
                    let log = root.join("args");
                    let mut expected = expected.join("\0").into_bytes();
                    expected.push(0);
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        if fs::read(&log).is_ok_and(|bytes| bytes == expected) {
                            fs::remove_file(log).unwrap();
                            break;
                        }
                        assert!(
                            Instant::now() < deadline,
                            "editor did not record expected arguments"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                };

                assert!(open("missing.pdf").is_err());
                open("notes").unwrap();
                check(&["--new-window", root.join("notes").to_str().unwrap()]);
                open(document).unwrap();
                check(&[root.join(document).to_str().unwrap()]);
                return;
            }

            let fixture = Fixture::new();
            let root = &fixture.0;
            let bin = root.join("bin");
            fs::create_dir(&bin).unwrap();
            fs::create_dir(root.join("notes")).unwrap();
            fs::write(root.join("Résumé & notes.pdf"), b"%PDF-1.0\n").unwrap();
            let editor = bin.join("code");
            fs::write(
                &editor,
                "#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$HOH_TEST_EDITOR_OPEN_ROOT/args\"\n",
            )
            .unwrap();
            fs::set_permissions(editor, fs::Permissions::from_mode(0o700)).unwrap();
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "project_files::unix::tests::native_editor_opens_a_real_folder_and_literal_document_but_refuses_a_missing_file"])
                .env(CHILD, root)
                .env("PATH", bin)
                .output()
                .unwrap();
            let output = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success() && output.contains("1 passed"),
                "{output}"
            );
        }

        #[test]
        fn constructs_editor_arguments_for_spaces_and_numeric_colons() {
            let vs_code = EDITORS.iter().find(|editor| editor.id == "vscode").unwrap();
            assert_eq!(vs_code.commands, &["code"]);
            let root = Path::new("/tmp/work area");
            let (_, position) = diagnostic_target("/tmp/work area/read me:41:7").unwrap();
            assert_eq!(
                editor_args(vs_code, root, &root.join("read me"), false, Some(position)),
                ["--goto", "/tmp/work area/read me:41:7"]
            );
            let (_, position) = diagnostic_target("/tmp/work area/read me:10-15").unwrap();
            assert_eq!(
                editor_args(
                    vs_code,
                    root,
                    &root.join("legal:2026"),
                    false,
                    Some(position)
                ),
                ["/tmp/work area/legal:2026"]
            );
            assert_eq!(
                editor_args(vs_code, root, &root.join("legal:2026"), true, None),
                ["--new-window", "/tmp/work area/legal:2026"]
            );
            let file_manager = EDITORS
                .iter()
                .find(|editor| editor.id == "file-manager")
                .unwrap();
            let file = root.join("quarterly report.pdf");
            let expected = if cfg!(target_os = "macos") {
                &file
            } else {
                root
            };
            assert_eq!(
                editor_args(file_manager, root, &file, false, None),
                [expected.as_os_str().to_owned()]
            );
        }
    }
}
