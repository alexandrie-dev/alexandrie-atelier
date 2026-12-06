//! Explicit, journal-only import from a user-selected CLI DSH_HOME.
//!
//! The importer never walks outside the selected `sessions` directory, follows no
//! symlinks, and copies only recognized JSONL generations. Provider settings,
//! credentials, attachments, and other profile files are deliberately ignored.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_HEADER_BYTES: usize = 1024 * 1024;
const MAX_PREVIEW_BYTES: u64 = 128 * 1024;
const MAX_JOURNAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EVENT_LINE_BYTES: usize = 64 * 1024 * 1024;
const MAX_SESSIONS: usize = 20_000;
static STAGING_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportCandidate {
    pub id: String,
    pub created_at: Option<i64>,
    pub project: String,
    pub title: String,
    pub status: CandidateStatus,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "message")]
pub enum CandidateStatus {
    Ready,
    AlreadyPresent,
    Conflict(String),
    Unavailable(String),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub id: String,
    pub status: String,
    pub message: Option<String>,
}

#[derive(Clone)]
struct SourceJournal {
    id: String,
    created_at: Option<i64>,
    title: String,
    project: String,
    target_project: String,
    target_id: String,
    files: Vec<(PathBuf, String)>,
    unavailable_reason: Option<String>,
}

#[derive(Default)]
struct JournalInspection {
    title_fallback: Option<String>,
    has_explicit_title: bool,
    unavailable_reason: Option<String>,
}

const MAX_TITLE_CHARS: usize = 120;

fn bounded_title(value: &Value) -> Option<String> {
    let mut title = String::new();
    let mut pending_space = false;
    let mut count = 0;
    for character in value.as_str()?.chars() {
        if character.is_whitespace() {
            pending_space = !title.is_empty();
        } else {
            if pending_space && count < MAX_TITLE_CHARS {
                title.push(' ');
                count += 1;
            }
            pending_space = false;
            if count >= MAX_TITLE_CHARS {
                break;
            }
            title.push(character);
            count += 1;
        }
    }
    (!title.is_empty()).then_some(title)
}

fn inspect_event(value: &Value, version: u64, inspection: &mut JournalInspection) {
    if version == 4 && value.get("type").and_then(Value::as_str) == Some("assistant/message") {
        let source_kind = value
            .pointer("/data/message/source/kind")
            .and_then(Value::as_str);
        if !source_kind.is_some_and(|kind| !kind.is_empty() && kind != "plugin") {
            inspection.unavailable_reason.get_or_insert_with(|| {
                "This v4 chat has an assistant message without a supported source. It was not imported.".into()
            });
        }
    }

    if value.get("type").and_then(Value::as_str) == Some("session/title") {
        inspection.title_fallback = value.pointer("/data/title").and_then(bounded_title);
        inspection.has_explicit_title = inspection.title_fallback.is_some();
    } else if inspection.title_fallback.is_none()
        && value.get("type").and_then(Value::as_str) == Some("user/message")
    {
        inspection.title_fallback = value
            .pointer("/data/message/content")
            .or_else(|| value.pointer("/data/content"))
            .and_then(Value::as_array)
            .and_then(|blocks| {
                blocks.iter().find_map(|block| {
                    (block.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| block.get("text").and_then(bounded_title))
                        .flatten()
                })
            });
    }
}

fn is_generation_name(name: &str) -> bool {
    if matches!(name, "session.jsonl" | "session.jsonl.zstd") {
        return true;
    }
    let Some(value) = name.strip_prefix("session.v") else {
        return false;
    };
    let value = value
        .strip_suffix(".jsonl.zstd")
        .or_else(|| value.strip_suffix(".jsonl"));
    value
        .and_then(|version| version.parse::<u64>().ok())
        .is_some_and(|version| (1..=4).contains(&version))
}

fn encoded_segment(raw: &str) -> String {
    if raw == "." {
        return "~002E".into();
    }
    if raw == ".." {
        return "~002E~002E".into();
    }
    let mut out = String::new();
    for unit in raw.encode_utf16() {
        if (unit < 128 && (unit as u8).is_ascii_alphanumeric())
            || [b'.' as u16, b'_' as u16, b'-' as u16].contains(&unit)
        {
            out.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "~{unit:04X}");
        }
    }
    out
}

fn project_key(cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.filter(|value| !value.is_empty()) else {
        return "_no-cwd".into();
    };
    let mut readable = String::new();
    let mut separator = false;
    for unit in cwd.encode_utf16() {
        if [b'/' as u16, b'\\' as u16, b':' as u16].contains(&unit) {
            if !separator {
                readable.push('-');
            }
            separator = true;
        } else if (unit < 128 && (unit as u8).is_ascii_alphanumeric())
            || [b'.' as u16, b'_' as u16, b'-' as u16].contains(&unit)
        {
            readable.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
            separator = false;
        } else {
            use std::fmt::Write as _;
            let _ = write!(readable, "~{unit:04X}");
            separator = false;
        }
    }
    let slug = readable.trim_start_matches('-');
    let slug = if slug.is_empty() { "root" } else { slug };
    let clipped: String = slug.chars().take(251).collect();
    format!("--{clipped}--")
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        crate::platform::windows::is_reparse_point(metadata)
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn is_regular_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && !is_link(metadata)
}

fn open_journal(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(not(windows))]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?
    };
    #[cfg(windows)]
    let file = crate::platform::windows::open_regular_file(&mut options, path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_JOURNAL_BYTES {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

#[cfg(not(windows))]
pub(crate) fn publish_directory(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let source = CString::new(source.as_os_str().as_bytes())?;
    let target = CString::new(target.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let outcome = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let outcome = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if outcome == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn publish_directory(source: &Path, target: &Path) -> std::io::Result<()> {
    // The staged journal is on the destination volume with its contents flushed.
    crate::platform::windows::move_write_through(source, target, false)
}

#[cfg(not(windows))]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}

fn journal_digest(path: &Path) -> std::io::Result<sha2::digest::Output<Sha256>> {
    let mut reader = open_journal(path)?.take(MAX_JOURNAL_BYTES + 1);
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if reader.limit() == 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(digest.finalize())
}

fn validate_log(path: &Path, expected_id: Option<&str>) -> Result<Value, String> {
    let file = open_journal(path).map_err(|_| "A selected journal could not be opened.")?;
    let is_zstd = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".zstd"));
    let reader: Box<dyn BufRead> = if is_zstd {
        Box::new(std::io::BufReader::new(
            zstd::stream::read::Decoder::new(file)
                .map_err(|_| "A selected journal has an invalid Zstandard frame.")?,
        ))
    } else {
        Box::new(std::io::BufReader::new(file))
    };
    let mut prefix = Vec::new();
    reader
        .take((MAX_HEADER_BYTES + 1) as u64)
        .read_until(b'\n', &mut prefix)
        .map_err(|_| "A selected journal header could not be read.")?;
    if prefix.len() > MAX_HEADER_BYTES {
        return Err("A selected journal header exceeds 1 MiB.".into());
    }
    if prefix.pop() != Some(b'\n') {
        return Err("A selected journal has no complete JSONL header.".into());
    }
    let header: Value = serde_json::from_slice(&prefix)
        .map_err(|_| "A selected journal has an invalid JSON header.".to_owned())?;
    let id = header
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("A selected journal header has no session ID.")?;
    if id.len() > 512 || id.chars().any(char::is_control) {
        return Err("A selected journal has an unsupported chat ID.".into());
    }
    if expected_id.is_some_and(|expected| expected != id) {
        return Err("The session folder and journal header have different IDs.".into());
    }
    let version = header
        .get("version")
        .and_then(Value::as_u64)
        .ok_or("A selected journal header has no supported format version.")?;
    if version == 4
        && (header["type"] != "session"
            || !header["isSeeded"].is_boolean()
            || !header["delegationDepth"]
                .as_u64()
                .is_some_and(|depth| depth <= 9_007_199_254_740_991))
    {
        return Err("The version 4 journal header is incomplete.".into());
    }
    if version > 4 {
        return Err("This journal format is newer than Atelier supports.".into());
    }
    if !header
        .get("createdAt")
        .and_then(Value::as_u64)
        .is_some_and(|time| time <= 9_007_199_254_740_991)
    {
        return Err("A selected journal has an invalid creation date.".into());
    }
    if let Some(cwd) = header.get("cwd") {
        if !cwd.is_null()
            && !cwd
                .as_str()
                .is_some_and(|value| !value.is_empty() && !value.contains('\0'))
        {
            return Err("A selected journal has an invalid project path.".into());
        }
    }
    Ok(header)
}

fn inspect_log(
    path: &Path,
    expected_id: &str,
    version: u64,
    preview: bool,
) -> Result<JournalInspection, String> {
    let file = open_journal(path).map_err(|_| "A selected journal could not be opened.")?;
    let is_zstd = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".zstd"));
    let reader: Box<dyn Read> = if is_zstd {
        Box::new(
            zstd::stream::read::Decoder::new(file)
                .map_err(|_| "A selected journal has a corrupt Zstandard frame.".to_owned())?,
        )
    } else {
        Box::new(file)
    };
    let mut reader = std::io::BufReader::new(reader);
    let mut total = 0u64;
    let mut line = Vec::new();
    let mut first = true;
    let mut inspection = JournalInspection::default();
    loop {
        line.clear();
        let budget = if preview {
            if total >= MAX_PREVIEW_BYTES {
                break;
            }
            MAX_PREVIEW_BYTES - total
        } else {
            (MAX_EVENT_LINE_BYTES + 1) as u64
        };
        let count = (&mut reader)
            .take(budget)
            .read_until(b'\n', &mut line)
            .map_err(|_| "A selected journal is truncated or corrupt.".to_owned())?;
        if count == 0 {
            break;
        }
        total = total.saturating_add(count as u64);
        if total > MAX_EXPANDED_BYTES || line.len() > MAX_EVENT_LINE_BYTES {
            return Err("A selected journal expands beyond the supported size.".into());
        }
        let terminated = line.last() == Some(&b'\n');
        if preview && !terminated && total >= MAX_PREVIEW_BYTES {
            return Ok(inspection);
        }
        if terminated {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty() {
            return Err("A selected journal contains an empty record.".into());
        }
        match serde_json::from_slice::<Value>(&line) {
            Ok(value) if value.is_object() => {
                if first && value.get("id").and_then(Value::as_str) != Some(expected_id) {
                    return Err("A selected journal header changed during import.".into());
                }
                if !first {
                    inspect_event(&value, version, &mut inspection);
                }
                first = false;
            }
            // The persistence reader can recover one torn final event. Retain the source bytes;
            // every complete record before it must still be valid JSON.
            Err(_)
                if !terminated
                    && reader
                        .fill_buf()
                        .map_err(|_| "A selected journal is truncated or corrupt.".to_owned())?
                        .is_empty() =>
            {
                break;
            }
            _ => return Err("A selected journal contains an invalid JSONL record.".into()),
        }
    }
    if first {
        return Err("A selected journal is empty.".into());
    }
    Ok(inspection)
}

fn selected_sessions_root(profile: &Path) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(profile)
        .map_err(|_| "Choose a readable CLI profile folder.".to_owned())?;
    if !is_regular_directory(&metadata) {
        return Err("The selected CLI profile must be a folder, not a symbolic link.".into());
    }
    let nested = profile.join("sessions");
    let root = if fs::symlink_metadata(&nested).is_ok() {
        nested
    } else {
        profile.to_path_buf()
    };
    let canonical = root
        .canonicalize()
        .map_err(|_| "The selected folder has no readable sessions directory.".to_owned())?;
    let canonical_profile = profile
        .canonicalize()
        .map_err(|_| "Choose a readable CLI profile folder.".to_owned())?;
    if !canonical.starts_with(&canonical_profile) {
        return Err("The sessions directory points outside the selected profile.".into());
    }
    let root_meta = fs::symlink_metadata(&root)
        .map_err(|_| "The selected sessions folder is unavailable.".to_owned())?;
    if !is_regular_directory(&root_meta) {
        return Err("The sessions path must be a regular folder.".into());
    }
    Ok(canonical)
}

fn gather(profile: &Path) -> Result<Vec<SourceJournal>, String> {
    let root = selected_sessions_root(profile)?;
    let projects = fs::read_dir(&root)
        .map_err(|_| "The selected sessions folder could not be read.".to_owned())?;
    let mut result = Vec::new();
    for project_entry in projects {
        let project_entry =
            project_entry.map_err(|_| "A sessions entry could not be read.".to_owned())?;
        let project_meta = project_entry
            .metadata()
            .map_err(|_| "A sessions entry could not be inspected.".to_owned())?;
        if !is_regular_directory(&project_meta) || project_entry.file_name() == "trash" {
            continue;
        }
        let project_path = project_entry.path();
        let project_name = project_entry.file_name().to_string_lossy().into_owned();
        let entries = fs::read_dir(&project_path)
            .map_err(|_| "A project journal folder could not be read.".to_owned())?;
        for entry in entries {
            let entry = entry.map_err(|_| "A journal entry could not be read.".to_owned())?;
            let metadata = entry
                .metadata()
                .map_err(|_| "A journal entry could not be inspected.".to_owned())?;
            if is_link(&metadata) {
                continue;
            }
            let mut files = Vec::new();
            let session_id;
            if metadata.is_dir() {
                session_id = entry.file_name().to_string_lossy().into_owned();
                for log in fs::read_dir(entry.path())
                    .map_err(|_| "A session folder could not be read.".to_owned())?
                {
                    let log = log.map_err(|_| "A journal file could not be read.".to_owned())?;
                    if !log
                        .file_type()
                        .map_err(|_| "A journal file could not be inspected.".to_owned())?
                        .is_file()
                        || !is_generation_name(&log.file_name().to_string_lossy())
                    {
                        continue;
                    }
                    files.push((log.path(), log.file_name().to_string_lossy().into_owned()));
                }
            } else if metadata.is_file() && is_generation_name(&entry.file_name().to_string_lossy())
            {
                // Historical flat layout: <project>/<session.vN.jsonl[.zstd]>.
                session_id = String::new();
                files.push((
                    entry.path(),
                    entry.file_name().to_string_lossy().into_owned(),
                ));
            } else {
                continue;
            }
            if files.is_empty() {
                continue;
            }
            files.sort_by(|a, b| a.1.cmp(&b.1));
            if files.iter().any(|(_, name)| name.ends_with(".zstd"))
                && files.iter().any(|(_, name)| !name.ends_with(".zstd"))
            {
                return Err(
                    "A source chat contains conflicting compressed and uncompressed generations."
                        .into(),
                );
            }
            let Ok(header) = validate_log(&files[0].0, None) else {
                // A damaged chat must not hide readable neighbors in this profile.
                continue;
            };
            let id = header["id"]
                .as_str()
                .ok_or("A selected journal header has no session ID.")?
                .to_owned();
            if !session_id.is_empty() && session_id != encoded_segment(&id) {
                return Err("The session folder and journal header have different IDs.".into());
            }
            if files.len() > 2 {
                return Err("A session has too many journal generations to import safely.".into());
            }
            let version = header["version"].as_u64().unwrap_or_default();
            let mut unavailable_reason = None;
            let mut title_fallback = None;
            for (file, _) in &files {
                let generation_version = match validate_log(file, Some(&id)) {
                    Ok(generation_header) => {
                        generation_header["version"].as_u64().unwrap_or(version)
                    }
                    Err(_) => {
                        unavailable_reason.get_or_insert_with(|| {
                            "A selected journal generation has an invalid header. It was not imported.".to_owned()
                        });
                        continue;
                    }
                };
                match inspect_log(file, &id, generation_version, true) {
                    Ok(inspection) => {
                        if unavailable_reason.is_none() {
                            unavailable_reason = inspection.unavailable_reason;
                        }
                        if title_fallback.is_none() || inspection.has_explicit_title {
                            title_fallback = inspection.title_fallback;
                        }
                    }
                    Err(message) => {
                        unavailable_reason.get_or_insert(message);
                    }
                }
            }
            let cwd = header.get("cwd").and_then(Value::as_str);
            let target_project = project_key(cwd);
            let title = header
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or(title_fallback.as_deref())
                .unwrap_or(&id)
                .to_owned();
            let created_at = header.get("createdAt").and_then(Value::as_i64);
            result.push(SourceJournal {
                id: id.clone(),
                created_at,
                title,
                project: if cwd.is_some() {
                    project_name.clone()
                } else {
                    "No project".into()
                },
                target_project,
                target_id: encoded_segment(&id),
                files,
                unavailable_reason,
            });
            if result.len() > MAX_SESSIONS {
                return Err(
                    "The selected profile contains too many chats to preview at once.".into(),
                );
            }
        }
    }
    result.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.title.cmp(&b.title))
    });
    Ok(result)
}

fn logs_equal(source: &SourceJournal, target: &Path) -> bool {
    if !fs::symlink_metadata(target).is_ok_and(|metadata| is_regular_directory(&metadata)) {
        return false;
    }
    let Ok(entries) = fs::read_dir(target) else {
        return false;
    };
    let mut existing = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_generation_name(&name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if !kind.is_file() || kind.is_symlink() {
            return false;
        }
        existing.push((entry.path(), name));
    }
    existing.sort_by(|a, b| a.1.cmp(&b.1));
    if existing.len() != source.files.len()
        || existing.iter().zip(&source.files).any(|(a, b)| a.1 != b.1)
    {
        return false;
    }
    existing
        .iter()
        .zip(&source.files)
        .all(|(destination, origin)| {
            let Ok(left_hash) = journal_digest(&destination.0) else {
                return false;
            };
            let Ok(right_hash) = journal_digest(&origin.0) else {
                return false;
            };
            left_hash == right_hash
        })
}

fn existing_ids(root: &Path, id: &str) -> Result<Vec<PathBuf>, String> {
    let Ok(projects) = fs::read_dir(root) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for project in projects {
        let project =
            project.map_err(|_| "Atelier chat storage could not be inspected.".to_owned())?;
        let metadata = project
            .metadata()
            .map_err(|_| "Atelier chat storage could not be inspected.".to_owned())?;
        if !is_regular_directory(&metadata) {
            continue;
        }
        let target = project.path().join(encoded_segment(id));
        if fs::symlink_metadata(&target).is_ok() {
            found.push(target);
        }
        // Also recognize an imported historical flat journal by its header ID.
        for entry in fs::read_dir(project.path())
            .map_err(|_| "Atelier chat storage could not be inspected.".to_owned())?
        {
            let entry =
                entry.map_err(|_| "Atelier chat storage could not be inspected.".to_owned())?;
            if entry.file_type().is_ok_and(|kind| kind.is_file())
                && is_generation_name(&entry.file_name().to_string_lossy())
            {
                if validate_log(&entry.path(), None)
                    .is_ok_and(|header| header["id"].as_str() == Some(id))
                {
                    found.push(project.path());
                    break;
                }
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

fn destination_status(root: &Path, source: &SourceJournal) -> Result<CandidateStatus, String> {
    let existing = existing_ids(root, &source.id)?;
    if existing.is_empty() {
        return Ok(CandidateStatus::Ready);
    }
    if existing.iter().all(|path| logs_equal(source, path)) {
        Ok(CandidateStatus::AlreadyPresent)
    } else {
        Ok(CandidateStatus::Conflict(
            "A different journal with this chat ID already exists. Nothing was replaced.".into(),
        ))
    }
}

pub fn scan(profile: &Path, destination_sessions: &Path) -> Result<Vec<ImportCandidate>, String> {
    let sources = gather(profile)?;
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for source in &sources {
        *counts.entry(source.id.clone()).or_default() += 1;
    }
    sources.into_iter().map(|source| {
        let status = if let Some(reason) = &source.unavailable_reason {
            CandidateStatus::Unavailable(reason.clone())
        } else if counts.get(&source.id).copied().unwrap_or_default() > 1 {
            CandidateStatus::Conflict("The selected profile contains multiple journals with this chat ID. Nothing was imported.".into())
        } else { destination_status(destination_sessions, &source)? };
        Ok(ImportCandidate {
            id: source.id.clone(), created_at: source.created_at, project: source.project.clone(), title: source.title.clone(), status,
        })
    }).collect()
}

fn copy_source(source: &SourceJournal, root: &Path) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|_| "Atelier could not prepare chat storage.".to_owned())?;
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "Atelier chat storage could not be resolved.".to_owned())?;
    let project = root.join(&source.target_project);
    match fs::symlink_metadata(&project) {
        Ok(metadata) if is_regular_directory(&metadata) => {}
        Ok(_) => return Err("Atelier chat storage contains an unsafe project folder.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&project)
            .map_err(|_| "Atelier could not prepare chat storage.".to_owned())?,
        Err(_) => return Err("Atelier could not inspect chat storage.".into()),
    }
    if !project
        .canonicalize()
        .is_ok_and(|path| path.starts_with(&canonical_root))
    {
        return Err("Atelier chat storage points outside its profile.".into());
    }
    let target = project.join(&source.target_id);
    if fs::symlink_metadata(&target).is_ok() {
        return Err("A chat with this ID appeared during import. Nothing was replaced.".into());
    }
    let token = STAGING_ID.fetch_add(1, Ordering::Relaxed);
    let staging = project.join(format!(".atelier-import-{}-{token}", std::process::id()));
    fs::create_dir(&staging)
        .map_err(|_| "Atelier could not create a temporary import folder.".to_owned())?;
    let outcome = (|| {
        for (origin, name) in &source.files {
            let mut input = open_journal(origin)
                .map_err(|_| "A source journal changed during import.")?
                .take(MAX_JOURNAL_BYTES + 1);
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(staging.join(name))
                .map_err(|_| "Atelier could not write the imported journal.".to_owned())?;
            std::io::copy(&mut input, &mut output)
                .map_err(|_| "Atelier could not copy the full journal.")?;
            if input.limit() == 0 {
                return Err("A source journal grew beyond the supported size.".into());
            }
            output
                .sync_all()
                .map_err(|_| "Atelier could not finish writing the imported journal.".to_owned())?;
            // Validate the copied bytes, not just the source header, before publishing them.
            let copied = staging.join(name);
            let version = validate_log(&copied, Some(&source.id))?["version"]
                .as_u64()
                .unwrap_or_default();
            let inspection = inspect_log(&copied, &source.id, version, false)?;
            if let Some(message) = inspection.unavailable_reason {
                return Err(message);
            }
        }
        #[cfg(not(windows))]
        sync_directory(&staging).map_err(|_| "Atelier could not confirm the imported journal.")?;
        publish_directory(&staging, &target).map_err(|_| {
            "A chat with this ID appeared during import, or the journal could not be published."
                .to_owned()
        })?;
        #[cfg(not(windows))]
        sync_directory(&project).map_err(|_| "Atelier could not confirm the published journal.")?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    outcome
}

pub fn import(profile: &Path, destination_sessions: &Path, ids: &[String]) -> Vec<ImportResult> {
    let sources = match gather(profile) {
        Ok(sources) => sources,
        Err(message) => {
            return ids
                .iter()
                .map(|id| ImportResult {
                    id: id.clone(),
                    status: "failed".into(),
                    message: Some(message.clone()),
                })
                .collect();
        }
    };
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for source in &sources {
        *counts.entry(source.id.clone()).or_default() += 1;
    }
    ids.iter().map(|id| {
        if counts.get(id).copied().unwrap_or_default() > 1 {
            return ImportResult { id: id.clone(), status: "conflict".into(), message: Some("The selected profile contains multiple journals with this chat ID. Nothing was imported.".into()) };
        }
        let Some(source) = sources.iter().find(|source| &source.id == id) else {
            return ImportResult { id: id.clone(), status: "failed".into(), message: Some("This chat is no longer present in the selected profile.".into()) };
        };
        if let Some(message) = &source.unavailable_reason {
            return ImportResult { id: id.clone(), status: "failed".into(), message: Some(message.clone()) };
        }
        match destination_status(destination_sessions, source) {
            Ok(CandidateStatus::AlreadyPresent) => ImportResult { id: id.clone(), status: "alreadyPresent".into(), message: None },
            Ok(CandidateStatus::Conflict(message)) => ImportResult { id: id.clone(), status: "conflict".into(), message: Some(message) },
            Ok(CandidateStatus::Ready) => match copy_source(source, destination_sessions) {
                Ok(()) => ImportResult { id: id.clone(), status: "imported".into(), message: None },
                Err(message) => ImportResult { id: id.clone(), status: "failed".into(), message: Some(message) },
            },
            Ok(CandidateStatus::Unavailable(message)) | Err(message) => ImportResult { id: id.clone(), status: "failed".into(), message: Some(message) },
        }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_one_long_journal_and_never_replaces_a_conflicting_copy() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let id = "cli-chat";
        let journal = source
            .path()
            .join("sessions/_no-cwd/cli-chat/session.v4.jsonl");
        let header = r#"{"type":"session","version":4,"id":"cli-chat","createdAt":1795000000000,"isSeeded":false,"delegationDepth":0}"#;
        let row = format!(
            "{{\"type\":\"assistant/message\",\"seq\":0,\"time\":1795000000000,\"data\":{{\"message\":{{\"source\":{{\"kind\":\"model\"}}}},\"excerpt\":\"{}\"}}}}",
            "a".repeat(1_100_000)
        );
        let journal_bytes = format!("{header}\n{row}\n");
        fs::create_dir_all(journal.parent().unwrap()).unwrap();
        fs::write(&journal, &journal_bytes).unwrap();
        assert!(matches!(
            scan(source.path(), destination.path()).unwrap()[0].status,
            CandidateStatus::Ready
        ));
        assert_eq!(
            import(source.path(), destination.path(), &[id.into()])[0].status,
            "imported"
        );
        assert_eq!(
            import(source.path(), destination.path(), &[id.into()])[0].status,
            "alreadyPresent"
        );
        let target = destination.path().join("_no-cwd/cli-chat/session.v4.jsonl");
        assert_eq!(fs::read_to_string(&target).unwrap(), journal_bytes);
        fs::write(&journal, format!("{header}\n{{}}\n")).unwrap();
        assert_eq!(
            import(source.path(), destination.path(), &[id.into()])[0].status,
            "conflict"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), journal_bytes);
    }

    #[test]
    fn even_an_empty_existing_destination_is_never_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("old");
        let second = temp.path().join("incoming");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(second.join("journal"), b"new").unwrap();
        assert_eq!(
            publish_directory(&second, &first).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(second.join("journal").exists());
        assert!(!first.join("journal").exists());
    }
}
