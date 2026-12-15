//! A local candidate is a file under a known provider root, never a path
//! selected by the renderer or supplied by the transcript.
use super::Transcript;
use hoh_error::BoxError;
use hoh_protocol::{SessionImportCandidate, SessionImportScanResult};
#[cfg(any(test, not(unix)))]
use std::fs;
use std::fs::File;
use std::io::{BufReader, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

struct Root {
    base: PathBuf,
    prefix: PathBuf,
}

fn roots(provider: &str) -> Result<Vec<Root>, BoxError> {
    // Isolated windows may give the native CLI a different HOME. Their
    // folder browser boundary applies to session discovery as well.
    let isolated = std::env::var_os("HOH_WINDOW_HOME").map(PathBuf::from);
    let home = match isolated.as_ref() {
        Some(root) if root.is_absolute() && root.is_dir() => root.canonicalize()?,
        Some(_) => return Err("Invalid window home".into()),
        None => std::env::home_dir().ok_or("Home directory unavailable")?,
    };
    let dir = |variable: &str, default: &str| {
        std::env::var_os(variable)
            .filter(|_| isolated.is_none())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(default))
    };
    let dirs = match provider {
        "codex" => {
            let base = dir("CODEX_HOME", ".codex");
            vec![base.join("sessions"), base.join("archived_sessions")]
        }
        "claude" => vec![dir("CLAUDE_CONFIG_DIR", ".claude").join("projects")],
        "pi" => vec![dir("PI_CODING_AGENT_DIR", ".pi/agent").join("sessions")],
        "kimi" => vec![
            dir("KIMI_CODE_HOME", ".kimi-code").join("sessions"),
            dir("KIMI_SHARE_DIR", ".kimi").join("sessions"),
        ],
        _ => return Err("Unknown session source".into()),
    };
    let mut roots = Vec::new();
    for dir in dirs {
        // In an isolated window even the provider directory (e.g. .codex)
        // is untrusted. Resolve it beneath the window root on every open.
        roots.push(if isolated.is_some() {
            Root {
                base: home.clone(),
                prefix: dir.strip_prefix(&home)?.to_owned(),
            }
        } else {
            Root {
                base: dir,
                prefix: PathBuf::new(),
            }
        });
    }
    Ok(roots)
}

fn allowed(provider: &str, path: &Path) -> bool {
    if path.extension().is_none_or(|ext| ext != "jsonl")
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    match provider {
        "codex" => name.starts_with("rollout-"),
        "claude" => path.components().count() == 2 && !name.starts_with("agent-"),
        "pi" => true,
        "kimi" => {
            (name == "context.jsonl" && path.components().count() == 3)
                || (path.components().count() == 5 && path.ends_with("agents/main/wire.jsonl"))
        }
        _ => false,
    }
}

#[cfg(unix)]
fn open(root: &Root, path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut fd = open(&root.base, flags | OFlags::DIRECTORY, Mode::empty())?;
    for part in root.prefix.components().chain(path.components()) {
        let Component::Normal(name) = part else {
            return Err(ErrorKind::InvalidInput.into());
        };
        fd = openat(&fd, name, flags, Mode::empty())?;
    }
    Ok(fd.into())
}

#[cfg(unix)]
fn children(root: &Root, path: &Path) -> std::io::Result<Vec<(PathBuf, bool)>> {
    use rustix::fs::{AtFlags, Dir, FileType, statat};
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    // Use the same descriptor walk as the final read. In particular a
    // directory replaced by a symlink during a scan must not be followed.
    let directory = open(root, path)?;
    let mut entries = Vec::new();
    for entry in Dir::read_from(&directory)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let Ok(meta) = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) else {
                    continue;
                };
                FileType::from_raw_mode(meta.st_mode)
            }
            kind => kind,
        };
        if matches!(kind, FileType::Directory | FileType::RegularFile) {
            entries.push((path.join(name), kind == FileType::Directory));
        }
    }
    Ok(entries)
}

#[cfg(not(unix))]
fn checked_path(root: &Root, path: &Path) -> std::io::Result<PathBuf> {
    let dir = root.base.join(&root.prefix).canonicalize()?;
    let full = dir.join(path).canonicalize()?;
    if !dir.starts_with(root.base.canonicalize()?) || !full.starts_with(dir) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(full)
}

#[cfg(not(unix))]
fn open(root: &Root, path: &Path) -> std::io::Result<File> {
    File::open(checked_path(root, path)?)
}

#[cfg(not(unix))]
fn children(root: &Root, path: &Path) -> std::io::Result<Vec<(PathBuf, bool)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(checked_path(root, path)?)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_file() || kind.is_dir() {
            entries.push((path.join(entry.file_name()), kind.is_dir()));
        }
    }
    Ok(entries)
}

fn read(root: &Root, provider: &str, path: &Path) -> Result<Transcript, BoxError> {
    if !allowed(provider, path) {
        return Err("Invalid session path".into());
    }
    let file = open(root, path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err("Expected a regular file".into());
    }
    let at = meta.modified()?.duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let chat = Transcript::parse(BufReader::new(file), at)?;
    if chat.provider != provider {
        return Err("Session format changed".into());
    }
    Ok(chat)
}

pub(super) fn selected(provider: &str, locator: &str) -> Result<Transcript, BoxError> {
    let (index, relative) = locator.split_once('/').ok_or("Missing session locator")?;
    let dirs = roots(provider)?;
    let root = dirs
        .get(index.parse::<usize>()?)
        .ok_or("Unknown session root")?;
    read(root, provider, Path::new(relative))
}

pub(super) fn scan(provider: &str, cursor: &str) -> Result<SessionImportScanResult, BoxError> {
    scan_roots(provider, cursor, &roots(provider)?)
}

fn scan_roots(
    provider: &str,
    cursor: &str,
    dirs: &[Root],
) -> Result<SessionImportScanResult, BoxError> {
    // A session can be updated or removed between requests. Resume by
    // immutable relative name, never by mtime or the previous file's index.
    let (first, after) = if cursor.is_empty() {
        (0, Path::new(""))
    } else {
        let (index, path) = cursor.split_once('/').ok_or("Invalid session cursor")?;
        let index = index.parse::<usize>()?;
        let path = Path::new(path);
        if index >= dirs.len() || !allowed(provider, path) {
            return Err("Invalid session cursor".into());
        }
        (index, path)
    };
    const PAGE: usize = 32;
    let mut candidates: Vec<SessionImportCandidate> = Vec::new();
    let mut next_cursor = String::new();
    let mut count = 0;
    let mut skipped = 0;
    for (index, root) in dirs.iter().enumerate().skip(first) {
        let mut stack = vec![(PathBuf::new(), true)];
        while let Some((path, is_dir)) = stack.pop() {
            // Sorted depth-first walk in descending path order. Parents
            // compare before their descendants, so the cursor branch survives.
            if index == first && !after.as_os_str().is_empty() && path.as_path() >= after {
                continue;
            }
            if is_dir {
                match children(root, &path) {
                    Ok(mut entries) => {
                        entries.sort_unstable();
                        stack.extend(entries);
                    }
                    Err(e) if path.as_os_str().is_empty() && e.kind() == ErrorKind::NotFound => (),
                    Err(_) => skipped += 1,
                }
                continue;
            }
            if !allowed(provider, &path) {
                continue;
            }
            let Some(name) = path.to_str() else {
                skipped += 1;
                continue;
            };
            if count == PAGE {
                return Ok(SessionImportScanResult {
                    candidates,
                    next_cursor,
                    skipped,
                });
            }
            next_cursor = format!("{index}/{name}");
            count += 1;
            match read(root, provider, &path) {
                Ok(chat) => candidates.push(chat.preview(next_cursor.clone())),
                Err(_) => skipped += 1,
            }
        }
    }
    Ok(SessionImportScanResult {
        candidates,
        next_cursor: String::new(),
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_regular_session_files_below_the_source_root_are_importable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("projects");
        let source = Root {
            base: temp.path().into(),
            prefix: "projects".into(),
        };
        fs::create_dir_all(root.join("project")).unwrap();
        let contents = r#"{"type":"user","message":{"role":"user","content":"safe"}}"#;
        fs::write(root.join("project/chat.jsonl"), contents).unwrap();
        fs::write(temp.path().join("outside.jsonl"), contents).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                temp.path().join("outside.jsonl"),
                root.join("project/link.jsonl"),
            )
            .unwrap();
            assert!(read(&source, "claude", Path::new("project/link.jsonl")).is_err());
        }
        assert!(read(&source, "claude", Path::new("../outside.jsonl")).is_err());
        let page = scan_roots("claude", "", std::slice::from_ref(&source)).unwrap();
        assert_eq!(page.candidates.len(), 1);
        assert_eq!(page.candidates[0].title, "safe");
    }

    #[cfg(unix)]
    #[test]
    fn isolated_scan_rejects_replaced_provider_directory() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("projects/p")).unwrap();
        fs::write(
            outside.path().join("projects/p/chat.jsonl"),
            r#"{"type":"user","message":{"role":"user","content":"private"}}"#,
        )
        .unwrap();
        let root = Root {
            base: temp.path().into(),
            prefix: ".claude/projects".into(),
        };
        std::os::unix::fs::symlink(outside.path(), temp.path().join(".claude")).unwrap();
        assert!(read(&root, "claude", Path::new("p/chat.jsonl")).is_err());
        assert!(
            scan_roots("claude", "", &[root])
                .unwrap()
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn pagination_survives_session_updates_and_cursor_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let roots = [Root {
            base: temp.path().into(),
            prefix: PathBuf::new(),
        }];
        let dir = temp.path().join("project");
        fs::create_dir_all(&dir).unwrap();
        let write = |n| {
            fs::write(
                dir.join(format!("{n:02}.jsonl")),
                format!(
                    r#"{{"type":"user","message":{{"role":"user","content":"question {n}"}}}}"#
                ),
            )
            .unwrap()
        };
        for n in 0..34 {
            write(n);
        }
        let page = scan_roots("claude", "", &roots).unwrap();
        assert_eq!(page.candidates.len(), 32);
        assert!(page.next_cursor.ends_with("02.jsonl"));
        fs::remove_file(dir.join("02.jsonl")).unwrap();
        write(0);
        let last = scan_roots("claude", &page.next_cursor, &roots).unwrap();
        assert_eq!(
            last.candidates
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>(),
            ["question 1", "question 0"]
        );
        assert!(last.next_cursor.is_empty());
    }
}
