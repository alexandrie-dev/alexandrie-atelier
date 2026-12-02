//! Folder browsing for the T3 client's «Add project → Local folder» (lead 22.11 20:43): the names of
//! the subfolders that match what the person typed, never files. Port of T3's
//! `apps/server/src/workspace/WorkspaceEntries.ts` (`browse`, `resolveBrowseTarget`) and
//! `os-jank.ts` (`expandHomePath`). Pure, so it is tested without a window; the Tauri command
//! (`native::browse_folders`) only answers the main window.
use serde::Serialize;
use std::cmp::Ordering;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub full_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub parent_path: String,
    pub entries: Vec<FolderEntry>,
}

/// `~` and `~/…` are the person's home folder.
fn expand_home(input: &str, home: &Path) -> PathBuf {
    if input == "~" {
        return home.to_owned();
    }
    match input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
    {
        Some(rest) => home.join(rest),
        None => PathBuf::from(input),
    }
}

fn explicit_relative(value: &str) -> bool {
    matches!(value, "." | "..")
        || ["./", "../", ".\\", "..\\"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

#[cfg(not(windows))]
fn windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// `path.resolve` without the file system: `.` and `..` are taken by their text.
fn resolve(base: &Path, path: &Path) -> PathBuf {
    #[cfg(not(windows))]
    let mut out = PathBuf::from("/");
    #[cfg(windows)]
    let mut out = PathBuf::new();
    for component in base.join(path).components() {
        match component {
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(name) => out.push(name),
            #[cfg(windows)]
            Component::RootDir | Component::Prefix(_) => out.push(component.as_os_str()),
            _ => {}
        }
    }
    out
}

/// The subfolders of the folder `partial` names (or that hold what it starts), filtered by the
/// typed tail. Bare paths use the project's folder when available, otherwise home.
/// `./` and `../` require a current project.
pub fn list_folders(
    partial: &str,
    cwd: Option<&str>,
    home: &Path,
) -> Result<FolderListing, String> {
    #[cfg(not(windows))]
    if windows_absolute(partial) {
        return Err(format!(
            "Windows paths are not supported on this computer: '{partial}'."
        ));
    }
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = Path::new(partial).components().next()
        && (!Path::new(partial).is_absolute()
            || matches!(
                prefix.kind(),
                std::path::Prefix::DeviceNS(_) | std::path::Prefix::Verbatim(_)
            ))
    {
        return Err(format!(
            "Only absolute drive and share paths can be browsed: '{partial}'."
        ));
    }
    let target = if explicit_relative(partial) {
        let cwd = cwd.filter(|cwd| !cwd.is_empty()).ok_or_else(|| {
            format!("A current project is required to browse relative workspace path '{partial}'.")
        })?;
        resolve(&expand_home(cwd, home), Path::new(partial))
    } else {
        let use_home = partial == "~" || partial.starts_with("~/") || partial.starts_with("~\\");
        let base = cwd
            .filter(|cwd| !use_home && !cwd.is_empty())
            .map(|cwd| expand_home(cwd, home))
            .unwrap_or_else(|| home.to_path_buf());
        resolve(&base, &expand_home(partial, home))
    };
    let ends_with_separator = partial.ends_with(['/', '\\']) || partial == "~";
    let (parent, prefix) = if ends_with_separator {
        (target, String::new())
    } else {
        let prefix = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        (
            target.parent().map(Path::to_path_buf).unwrap_or(target),
            prefix,
        )
    };
    let read = match std::fs::read_dir(&parent) {
        Ok(read) => read,
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            return Err(format!(
                "Access denied while reading '{}'. Type the full folder path to add it directly, or choose a folder you can access.",
                parent.display()
            ));
        }
        Err(_) => return Err(format!("Unable to read folder '{}'.", parent.display())),
    };
    let show_hidden = ends_with_separator || prefix.starts_with('.');
    let lower_prefix = prefix.to_lowercase();
    let mut entries: Vec<FolderEntry> = read
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| {
                kind.is_dir()
                    || (kind.is_symlink()
                        && std::fs::metadata(entry.path()).is_ok_and(|target| target.is_dir()))
            })
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.to_lowercase().starts_with(&lower_prefix)
                && (show_hidden || !name.starts_with('.'))
        })
        .map(|name| FolderEntry {
            full_path: parent.join(&name).display().to_string(),
            name,
        })
        .collect();
    entries.sort_by(|left, right| compare_names(&left.name, &right.name));
    Ok(FolderListing {
        parent_path: parent.display().to_string(),
        entries,
    })
}

/// Close to `localeCompare`: letters before case, then the exact text.
fn compare_names(left: &str, right: &str) -> Ordering {
    left.to_lowercase()
        .cmp(&right.to_lowercase())
        .then_with(|| left.cmp(right))
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_folder_resolution_keeps_drives_and_network_shares() {
        let home = Path::new(r"C:\Users\Ada");
        assert_eq!(
            resolve(home, Path::new(r"D:\Work\..\Team")),
            Path::new(r"D:\Team")
        );
        assert_eq!(
            resolve(home, Path::new(r"\\server\share\..\Team")),
            Path::new(r"\\server\share\Team"),
        );
        assert!(list_folders(r"C:relative", None, home).is_err());
    }

    #[test]
    fn folder_browse_prefers_the_project_and_preserves_explicit_home_paths() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("checkout");
        for folder in [home.path().join("Docs-home"), project.join("Docs-project")] {
            std::fs::create_dir_all(folder).unwrap();
        }

        for (query, cwd) in [("docs", None), ("~/docs", project.to_str())] {
            let from_home = list_folders(query, cwd, home.path()).unwrap();
            assert_eq!(from_home.parent_path, home.path().to_str().unwrap());
            assert_eq!(from_home.entries.len(), 1);
            assert_eq!(from_home.entries[0].name, "Docs-home");
        }
        for query in ["docs", "./docs"] {
            let from_project = list_folders(query, project.to_str(), home.path()).unwrap();
            assert_eq!(from_project.parent_path, project.to_str().unwrap());
            assert_eq!(from_project.entries.len(), 1);
            assert_eq!(from_project.entries[0].name, "Docs-project");
        }
        assert!(list_folders("./docs", None, home.path()).is_err());
    }

    #[test]
    fn folder_browse_preserves_punctuation_and_spaces_in_selected_paths() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("Bob's Board");
        let child = project.join("My Notes");
        std::fs::create_dir_all(&child).unwrap();

        let matches = list_folders("~/Bob's B", None, home.path()).unwrap();
        assert_eq!(
            matches.entries,
            [FolderEntry {
                name: "Bob's Board".into(),
                full_path: project.to_str().unwrap().into(),
            }]
        );

        let nested = list_folders("~/Bob's Board/", None, home.path()).unwrap();
        assert_eq!(nested.parent_path, project.to_str().unwrap());
        assert_eq!(
            nested.entries,
            [FolderEntry {
                name: "My Notes".into(),
                full_path: child.to_str().unwrap().into(),
            }]
        );
    }

    #[test]
    fn folder_completion_distinguishes_dot_prefixes_from_explicit_directory_listings() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("checkout");
        for name in [".docs", "docs", "extra"] {
            std::fs::create_dir_all(project.join(name)).unwrap();
        }
        std::fs::write(project.join(".draft"), "regular file").unwrap();
        for (query, expected) in [
            ("./d", vec!["docs"]),
            ("./.d", vec![".docs"]),
            ("./", vec![".docs", "docs", "extra"]),
        ] {
            let listing = list_folders(query, project.to_str(), home.path()).unwrap();
            let names: Vec<_> = listing
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect();
            assert_eq!(names, expected, "{query}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn folder_completion_rechecks_entry_type_without_losing_sibling_matches() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("checkout");
        let selected = project.join("guide");
        let sibling = project.join("guide-notes");
        let archived = home.path().join("archived-guide");
        std::fs::create_dir_all(&selected).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(selected.join("draft.txt"), "preserve draft").unwrap();

        let completion = || list_folders("./gui", project.to_str(), home.path()).unwrap();
        let original = completion();
        assert_eq!(
            original
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["guide", "guide-notes"],
        );
        let sibling_only = &original.entries[1..];
        std::fs::rename(&selected, &archived).unwrap();

        std::os::unix::fs::symlink(&archived, &selected).unwrap();
        assert_eq!(completion(), original);
        std::fs::remove_file(&selected).unwrap();
        std::fs::write(&selected, "ordinary replacement").unwrap();
        assert_eq!(completion().entries, sibling_only);
        std::fs::remove_file(&selected).unwrap();

        std::fs::rename(&archived, &selected).unwrap();
        assert_eq!(completion(), original);
        assert_eq!(
            std::fs::read_to_string(selected.join("draft.txt")).unwrap(),
            "preserve draft",
        );
    }

    #[test]
    fn folder_browse_failures_name_the_requested_parent_without_os_details() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("notes.txt"), "file, not a folder").unwrap();
        for (query, parent) in [
            ("./missing/", "missing"),
            ("./missing/typed", "missing"),
            ("./notes.txt/", "notes.txt"),
        ] {
            let error = list_folders(query, home.path().to_str(), home.path()).unwrap_err();
            assert_eq!(
                error,
                format!(
                    "Unable to read folder '{}'.",
                    home.path().join(parent).display()
                ),
                "{query}"
            );
        }
    }
}
