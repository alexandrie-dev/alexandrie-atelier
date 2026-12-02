//! Bounded, metadata-only discovery of existing Claude Code and Codex project folders.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 2_000;
const MAX_ENTRIES: usize = 10_000;
const MAX_DEPTH: usize = 8;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 32 * 1024;

#[derive(Deserialize)]
struct SessionRecordMetadata {
    cwd: Option<String>,
    payload: Option<SessionPayloadMetadata>,
}

#[derive(Deserialize)]
struct SessionPayloadMetadata {
    cwd: Option<String>,
}

#[derive(Default)]
struct Project {
    sources: Vec<&'static str>,
    thread_count: usize,
}

/// Return only project paths and small counts. Never return prompts, message text, or session IDs.
pub fn scan(home: &Path) -> Result<Value, String> {
    if !home.is_absolute() || !home.is_dir() {
        return Err("The window home folder does not exist or cannot be read.".into());
    }
    let mut projects = BTreeMap::<PathBuf, Project>::new();
    let mut budget = Budget::default();
    walk_profile(
        &home.join(".claude").join("projects"),
        "claudeAgent",
        &mut projects,
        &mut budget,
    );
    walk_profile(
        &home.join(".codex").join("sessions"),
        "codex",
        &mut projects,
        &mut budget,
    );

    let candidates = projects
        .into_iter()
        .filter_map(|(path, project)| {
            let canonical = path.canonicalize().ok()?;
            if !canonical.is_dir() {
                return None;
            }
            let title = canonical.file_name()?.to_string_lossy().trim().to_owned();
            if title.is_empty() {
                return None;
            }
            Some(json!({
                "path": canonical.to_string_lossy(),
                "title": title,
                "sources": project.sources,
                "threadCount": project.thread_count,
                "lastActiveAt": null,
                "alreadyImported": false,
            }))
        })
        .collect::<Vec<_>>();
    Ok(json!({ "candidates": candidates, "truncated": budget.truncated }))
}

#[derive(Default)]
struct Budget {
    entries: usize,
    files: usize,
    bytes: u64,
    truncated: bool,
}

fn walk_profile(
    root: &Path,
    source: &'static str,
    projects: &mut BTreeMap<PathBuf, Project>,
    budget: &mut Budget,
) {
    if !root.is_dir() {
        return;
    }
    let mut stack = vec![(root.to_owned(), 0usize)];
    while let Some((directory, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget.entries >= MAX_ENTRIES {
                budget.truncated = true;
                return;
            }
            budget.entries += 1;
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                } else {
                    budget.truncated = true;
                }
                continue;
            }
            if !kind.is_file()
                || path
                    .extension()
                    .is_none_or(|extension| extension != "jsonl")
            {
                continue;
            }
            if budget.files >= MAX_FILES || budget.bytes >= MAX_TOTAL_BYTES {
                budget.truncated = true;
                return;
            }
            budget.files += 1;
            let Ok(meta) = entry.metadata() else { continue };
            let allowance = MAX_FILE_BYTES.min(MAX_TOTAL_BYTES.saturating_sub(budget.bytes));
            let read_limit = meta.len().min(allowance);
            if meta.len() > allowance {
                budget.truncated = true;
            }
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let mut reader = BufReader::new(file).take(read_limit);
            let mut bytes_read = 0u64;
            let mut line = Vec::new();
            let mut cwd = None;
            loop {
                line.clear();
                let (size, oversized, eof) = match read_metadata_line(&mut reader, &mut line) {
                    Ok(result) => result,
                    Err(_) => break,
                };
                bytes_read += size as u64;
                if oversized {
                    budget.truncated = true;
                    break;
                }
                if size == 0 && eof {
                    break;
                }
                if let Ok(record) = serde_json::from_slice::<SessionRecordMetadata>(&line) {
                    if let Some(found) = record
                        .cwd
                        .or_else(|| record.payload.and_then(|payload| payload.cwd))
                        .map(|cwd| cwd.trim().to_owned())
                        .filter(|cwd| !cwd.is_empty())
                    {
                        cwd = Some(found);
                        break;
                    }
                }
            }
            budget.bytes = budget.bytes.saturating_add(bytes_read);
            if let Some(cwd) = cwd.filter(|cwd| Path::new(cwd).is_absolute()) {
                let path = PathBuf::from(cwd);
                let project = projects.entry(path).or_default();
                if !project.sources.contains(&source) {
                    project.sources.push(source);
                }
                project.thread_count += 1;
            }
        }
    }
}

/// Read no more than one bounded line at a time; large prompt records are discarded without
/// constructing a JSON value that could retain message text in memory.
fn read_metadata_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
) -> io::Result<(usize, bool, bool)> {
    let mut total = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((total, false, true));
        }
        let through_newline = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let remaining = MAX_LINE_BYTES.saturating_sub(line.len());
        let consumed = through_newline.min(remaining);
        line.extend_from_slice(&available[..consumed]);
        let complete = line.last() == Some(&b'\n');
        let oversized = consumed < through_newline;
        reader.consume(consumed);
        total += consumed;
        if complete || oversized {
            return Ok((total, oversized, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn scans_only_metadata_under_the_supplied_synthetic_home() {
        let home = std::env::temp_dir().join(format!(
            "hoh-agent-session-scan-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&home).unwrap();
        let project = home.join("work").join("site");
        fs::create_dir_all(&project).unwrap();
        let claude = home.join(".claude/projects/encoded");
        let codex = home.join(".codex/sessions/2026/01");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&codex).unwrap();
        fs::write(
            claude.join("session.jsonl"),
            format!(
                "{{\"type\":\"user\",\"cwd\":{}}}\n",
                serde_json::to_string(&project).unwrap()
            ),
        )
        .unwrap();
        fs::write(
            codex.join("rollout.jsonl"),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":{}}}}}\n",
                serde_json::to_string(&project).unwrap()
            ),
        )
        .unwrap();

        let result = scan(&home).unwrap();
        let candidates = result["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0]["path"], project.to_string_lossy().as_ref());
        assert_eq!(candidates[0]["threadCount"], 2);
        assert_eq!(candidates[0]["sources"], json!(["claudeAgent", "codex"]));
        assert!(candidates[0].get("sessionId").is_none());
        assert!(candidates[0].get("messages").is_none());
        fs::remove_dir_all(home).unwrap();
    }
}
