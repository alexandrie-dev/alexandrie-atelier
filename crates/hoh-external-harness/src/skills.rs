use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Component, Path};

use hoh_error::BoxError;
use hoh_protocol::approval::hex;
use hoh_util_workspace_path::identity::is_path_redirect;
use sha2::{Digest, Sha256};

use crate::HarnessCommand;
use crate::trust::open_without_final_link;

const MAX_BYTES: u64 = 256 * 1024;
const UNREADABLE: &str = "The skill instruction file could not be read safely.";
const INVALID_TEXT: &str = "The skill instructions must be a UTF-8 text file under 256 KiB.";

pub(crate) fn preview_id(executor: &str, folder: &Path, skill: &HarnessCommand) -> Option<String> {
    let source = skill.source_file.as_deref()?;
    if !source.is_absolute()
        || source.components().any(|part| part == Component::ParentDir)
        || !source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        || (matches!(executor, "codex" | "claude")
            && source.file_name() != Some(std::ffi::OsStr::new("SKILL.md")))
    {
        return None;
    }

    // The catalog entry selects the file. A stale ID cannot open a different skill of the
    // same name after a provider, workspace or source change.
    let mut hash = Sha256::new();
    for field in [
        executor.as_bytes(),
        folder.as_os_str().as_encoded_bytes(),
        skill.name.as_bytes(),
        source.as_os_str().as_encoded_bytes(),
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    Some(hex(&hash.finalize()))
}

pub(crate) fn is_preview_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn read(source: &Path, folder: &Path, engine_home: &Path) -> Result<String, BoxError> {
    let before = std::fs::symlink_metadata(source).map_err(|_| UNREADABLE)?;
    let resolved = source.canonicalize().map_err(|_| UNREADABLE)?;
    let engine_home = engine_home
        .canonicalize()
        .unwrap_or_else(|_| engine_home.to_owned());
    if !valid_file(&before)
        || resolved.starts_with(engine_home)
        || (source.starts_with(folder) && !resolved.starts_with(folder))
    {
        return Err(UNREADABLE.into());
    }

    let file = open_without_final_link(&resolved).map_err(|_| UNREADABLE)?;
    let opened = file.metadata().map_err(|_| UNREADABLE)?;
    if !valid_file(&opened) || !same_file(&before, &opened) || !single_link(&file, &opened) {
        return Err(UNREADABLE.into());
    }
    if opened.len() > MAX_BYTES {
        return Err(INVALID_TEXT.into());
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > MAX_BYTES || bytes.contains(&0) {
        return Err(INVALID_TEXT.into());
    }
    let after = std::fs::symlink_metadata(source).map_err(|_| UNREADABLE)?;
    if !valid_file(&after)
        || !same_file(&opened, &after)
        || !single_link(&file, &after)
        || source.canonicalize().map_err(|_| UNREADABLE)? != resolved
    {
        return Err(UNREADABLE.into());
    }
    String::from_utf8(bytes).map_err(|_| INVALID_TEXT.into())
}

fn valid_file(metadata: &Metadata) -> bool {
    metadata.is_file() && !is_path_redirect(metadata)
}

#[cfg(unix)]
fn same_file(before: &Metadata, after: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev() && before.ino() == after.ino()
}

#[cfg(not(unix))]
fn same_file(before: &Metadata, after: &Metadata) -> bool {
    before.len() == after.len()
        && before.created().ok() == after.created().ok()
        && before.modified().ok() == after.modified().ok()
}

#[cfg(unix)]
fn single_link(_file: &File, metadata: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() == 1
}

#[cfg(windows)]
fn single_link(file: &File, _metadata: &Metadata) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the File owns the handle and the API writes to a correctly sized buffer.
    #[allow(unsafe_code)]
    let found = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    found != 0 && info.nNumberOfLinks == 1
}

#[cfg(not(any(unix, windows)))]
fn single_link(_file: &File, _metadata: &Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preview_identifies_the_catalog_source_without_serializing_its_path() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let mut skill = HarnessCommand {
            name: "same-name".into(),
            description: None,
            argument_hint: None,
            source_file: Some(folder.join("SKILL.md")),
        };
        let id = preview_id("codex", folder, &skill).unwrap();
        assert!(is_preview_id(&id));
        assert_ne!(
            preview_id("codex", &folder.join("other"), &skill),
            Some(id.clone())
        );
        assert_ne!(preview_id("pi", folder, &skill), Some(id.clone()));
        skill.source_file = Some(folder.join("other/SKILL.md"));
        assert_ne!(preview_id("codex", folder, &skill), Some(id));
        assert_eq!(
            serde_json::to_value(&skill).unwrap(),
            serde_json::json!({"name":"same-name"})
        );
        skill.source_file = Some(folder.join("standalone.md"));
        assert!(preview_id("pi", folder, &skill).is_some());
        assert!(preview_id("codex", folder, &skill).is_none());
        skill.source_file = None;
        assert!(preview_id("claude", folder, &skill).is_none());
    }

    #[test]
    fn only_bounded_utf8_instructions_are_returned() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let source = folder.join("SKILL.md");
        let engine_home = folder.join("engine");
        let markdown = "# Справка\n\n<script>literal</script>\n";
        fs::write(&source, markdown).unwrap();
        assert_eq!(read(&source, &folder, &engine_home).unwrap(), markdown);

        fs::write(&source, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(
            read(&source, &folder, &engine_home)
                .unwrap_err()
                .to_string(),
            INVALID_TEXT
        );
        fs::write(&source, [0xff]).unwrap();
        assert_eq!(
            read(&source, &folder, &engine_home)
                .unwrap_err()
                .to_string(),
            INVALID_TEXT
        );

        fs::create_dir(&engine_home).unwrap();
        let private = engine_home.join("SKILL.md");
        fs::write(&private, markdown).unwrap();
        assert!(read(&private, &folder, &engine_home).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn links_cannot_use_project_previews_to_read_other_files() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let project = base.join("project");
        fs::create_dir(&project).unwrap();
        let outside = base.join("SKILL.md");
        fs::write(&outside, "other file").unwrap();
        let engine_home = base.join("engine");

        let final_link = project.join("SKILL.md");
        symlink(&outside, &final_link).unwrap();
        assert!(read(&final_link, &project, &engine_home).is_err());
        let escape = project.join("escape");
        symlink(&base, &escape).unwrap();
        assert!(read(&escape.join("SKILL.md"), &project, &engine_home).is_err());
        fs::hard_link(&outside, project.join("hardlink.md")).unwrap();
        assert!(read(&project.join("hardlink.md"), &project, &engine_home).is_err());
    }
}
