//! The session's working folder. The engine's sandbox is rooted there, so it must be the folder
//! the person chose on the "Правила" step (or the app's own default), never the home folder.
use std::path::{Path, PathBuf};

/// Name the first-run screen shows for the default folder.
pub const DEFAULT_LABEL: &str = "Документы/HoH";
const FILE: &str = "workspace.json";

/// `<Documents>/HoH`: its own folder, so a command in it cannot reach the person's other files.
pub fn default_folder(documents: &Path) -> PathBuf {
    documents.join("HoH")
}

/// The app's default folder. `<Documents>/HoH` when it can exist; when Documents is missing or broken (a dangling
/// link, a read-only parent), `<fallback_base>/HoH` instead, so the app still starts and says which folder it uses.
pub fn usable_default(documents: &Path, fallback_base: &Path) -> std::io::Result<PathBuf> {
    let preferred = default_folder(documents);
    if std::fs::create_dir_all(&preferred).is_ok() && preferred.is_dir() {
        return Ok(preferred);
    }
    let fallback = default_folder(fallback_base);
    std::fs::create_dir_all(&fallback)?;
    Ok(fallback)
}

/// Check the physical location before creating a default or restoring an older saved one.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_workspace_allowed(path: &Path, home: &Path) -> bool {
    let Ok(home) = home.canonicalize() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let temp = hoh_util_workspace_path::darwin::user_temp();
    #[cfg(not(target_os = "macos"))]
    let temp = None;
    path.ancestors()
        .find_map(|ancestor| {
            let resolved = ancestor
                .canonicalize()
                .ok()?
                .join(path.strip_prefix(ancestor).ok()?);
            Some(!hoh_util_workspace_path::darwin::protected_folder(
                &resolved,
                Some(&home),
                temp,
            ))
        })
        .unwrap_or(false)
}

/// macOS may deny Documents access. Keep the fallback in the user's home, outside Library.
#[cfg(any(target_os = "macos", all(test, unix)))]
pub fn usable_default_on_macos(documents: &Path, home: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;

    let preferred = default_folder(documents);
    if macos_workspace_allowed(&preferred, home)
        && std::fs::create_dir_all(&preferred).is_ok()
        && std::fs::symlink_metadata(&preferred).is_ok_and(|metadata| metadata.is_dir())
    {
        return Ok(preferred);
    }

    let create = |fallback: PathBuf| match std::fs::DirBuilder::new().mode(0o700).create(&fallback)
    {
        Ok(()) => Ok(fallback),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(&fallback)?.is_dir() {
                Ok(fallback)
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    };
    create(default_folder(home)).or_else(|_| create(home.join("Atelier Projects")))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
pub fn startup_folders_on_macos(
    config_dir: &Path,
    documents: &Path,
    home: &Path,
) -> std::io::Result<(PathBuf, PathBuf)> {
    let chosen = load(config_dir).filter(|path| macos_workspace_allowed(path, home));
    let default =
        usable_default_on_macos(documents, home).or_else(|error| chosen.clone().ok_or(error))?;
    let session = chosen.unwrap_or_else(|| default.clone());
    Ok((default, session))
}

/// The folder the person chose, as an absolute path. The first-run default label stands for the
/// default folder; any other relative text is refused because it would depend on the process folder.
pub fn resolve_choice(choice: &str, default: &Path) -> Result<PathBuf, String> {
    let choice = choice.trim();
    if choice == DEFAULT_LABEL {
        return Ok(default.to_owned());
    }
    let path = Path::new(choice);
    if !path.is_absolute() || choice.contains('\0') || path.parent().is_none() {
        return Err("Выберите папку для работы".into());
    }
    Ok(path.components().collect())
}

/// Folder remembered from the last first run, if it still is an absolute existing folder.
pub fn load(config_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read(config_dir.join(FILE)).ok()?;
    let folder = PathBuf::from(
        serde_json::from_slice::<serde_json::Value>(&text)
            .ok()?
            .get("folder")?
            .as_str()?,
    );
    (folder.is_absolute() && folder.parent().is_some() && folder.is_dir()).then_some(folder)
}

pub fn save(config_dir: &Path, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    let temporary = config_dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temporary, serde_json::json!({"folder":folder}).to_string())?;
    std::fs::rename(temporary, config_dir.join(FILE))
}

/// The folder a new engine opens its session in; the default one is created when missing.
pub fn startup_folder(config_dir: &Path, default: &Path) -> std::io::Result<PathBuf> {
    if let Some(chosen) = load(config_dir) {
        return Ok(chosen);
    }
    std::fs::create_dir_all(default)?;
    Ok(default.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("hoh-workspace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn default_label_and_absolute_choices_resolve_everything_else_is_refused() {
        let default = Path::new("/home/u/Documents/HoH");
        assert_eq!(resolve_choice(DEFAULT_LABEL, default).unwrap(), default);
        assert_eq!(
            resolve_choice("/work/project/", default).unwrap(),
            Path::new("/work/project")
        );
        for refused in ["", "Документы/Другая", "work", "../x", "/", "/a\0b"] {
            assert!(resolve_choice(refused, default).is_err(), "{refused:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_documents_link_falls_back_to_the_app_folder_instead_of_failing() {
        let base = scratch("broken");
        let documents = base.join("Documents");
        std::os::unix::fs::symlink(base.join("nowhere"), &documents).unwrap();
        let config = base.join("config");
        let folder = usable_default(&documents, &config).unwrap();
        assert_eq!(folder, config.join("HoH"));
        assert!(folder.is_dir());
        assert_eq!(startup_folder(&config, &folder).unwrap(), folder);
        // a healthy Documents keeps the usual place
        let healthy = base.join("Healthy");
        assert_eq!(
            usable_default(&healthy, &config).unwrap(),
            healthy.join("HoH")
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn macos_default_uses_home_without_following_an_existing_fallback_symlink() {
        let home = scratch("macos-fallback");
        let documents = home.join("Documents");
        std::fs::File::create(&documents).unwrap();
        let fallback = home.join("HoH");
        let protected = home.join("Library");
        std::fs::create_dir(&protected).unwrap();
        std::os::unix::fs::symlink(&protected, &fallback).unwrap();
        assert_eq!(
            usable_default_on_macos(&documents, &home).unwrap(),
            home.join("Atelier Projects")
        );
        assert_eq!(std::fs::read_link(&fallback).unwrap(), protected);

        std::fs::remove_file(&fallback).unwrap();
        assert_eq!(
            usable_default_on_macos(&documents, &home).unwrap(),
            fallback
        );
        assert_eq!(
            usable_default_on_macos(&documents, &home).unwrap(),
            fallback
        );
        assert!(std::fs::symlink_metadata(&fallback).unwrap().is_dir());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn macos_icloud_documents_uses_a_workable_default_after_restart() {
        let home = scratch("macos-cloud-documents");
        let cloud = home.join("Library/Mobile Documents/com~apple~CloudDocs/Documents");
        std::fs::create_dir_all(&cloud).unwrap();
        let documents = home.join("Documents");
        std::os::unix::fs::symlink(&cloud, &documents).unwrap();
        let config = home.join("config");
        let fallback = home.join("HoH");
        assert_eq!(
            startup_folders_on_macos(&config, &documents, &home).unwrap(),
            (fallback.clone(), fallback.clone())
        );
        assert!(!cloud.join("HoH").exists());

        // Older versions could create and remember this unusable default.
        let old = documents.join("HoH");
        std::fs::create_dir(&old).unwrap();
        save(&config, &old).unwrap();
        assert_eq!(
            startup_folders_on_macos(&config, &documents, &home).unwrap(),
            (fallback.clone(), fallback)
        );
        assert!(old.is_dir());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn macos_starts_in_the_saved_folder_if_its_defaults_are_unavailable() {
        let home = scratch("macos-saved");
        let documents = home.join("Documents");
        for path in [
            &documents,
            &home.join("HoH"),
            &home.join("Atelier Projects"),
        ] {
            std::fs::File::create(path).unwrap();
        }
        let config = home.join("config");
        let chosen = home.join("project");
        std::fs::create_dir(&chosen).unwrap();
        save(&config, &chosen).unwrap();

        assert_eq!(
            startup_folders_on_macos(&config, &documents, &home).unwrap(),
            (chosen.clone(), chosen)
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn first_start_uses_a_created_default_never_the_home_folder() {
        let base = scratch("first");
        let default = default_folder(&base.join("Documents"));
        let folder = startup_folder(&base.join("config"), &default).unwrap();
        assert_eq!(folder, default);
        assert!(default.is_dir());
        assert_ne!(Some(folder.as_path()), std::env::home_dir().as_deref());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_chosen_folder_is_remembered_and_a_vanished_one_falls_back() {
        let base = scratch("chosen");
        let (config, chosen) = (base.join("config"), base.join("project"));
        let default = default_folder(&base.join("Documents"));
        std::fs::create_dir_all(&chosen).unwrap();
        save(&config, &chosen).unwrap();
        assert_eq!(startup_folder(&config, &default).unwrap(), chosen);
        std::fs::remove_dir_all(&chosen).unwrap();
        assert_eq!(startup_folder(&config, &default).unwrap(), default);
        std::fs::write(config.join(FILE), r#"{"folder":"relative"}"#).unwrap();
        assert_eq!(startup_folder(&config, &default).unwrap(), default);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn concurrent_first_starts_share_one_default_and_leave_neighboring_projects_untouched() {
        let base = scratch("concurrent");
        let default = default_folder(&base.join("Documents"));
        let config = base.join("config");
        let sibling = base.join("Documents/Other project");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(sibling.join("notes.txt"), "original").unwrap();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let callers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        startup_folder(&config, &default).unwrap()
                    })
                })
                .collect();
            for caller in callers {
                assert_eq!(caller.join().unwrap(), default);
            }
        });
        assert!(default.is_dir());
        assert_eq!(
            std::fs::read_dir(default.parent().unwrap())
                .unwrap()
                .count(),
            2
        );
        assert_eq!(
            std::fs::read_to_string(sibling.join("notes.txt")).unwrap(),
            "original"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn unavailable_default_paths_never_replace_regular_files() {
        let base = scratch("default-collisions");
        let documents = base.join("Documents");
        let config = base.join("config");
        std::fs::create_dir_all(&documents).unwrap();
        let preferred = default_folder(&documents);
        std::fs::write(&preferred, "same file").unwrap();
        let fallback = default_folder(&config);
        assert_eq!(usable_default(&documents, &config).unwrap(), fallback);
        assert!(fallback.is_dir());
        assert_eq!(std::fs::read_to_string(&preferred).unwrap(), "same file");

        std::fs::remove_dir(&fallback).unwrap();
        std::fs::write(&fallback, "fallback file").unwrap();
        assert!(usable_default(&documents, &config).is_err());
        assert_eq!(std::fs::read_to_string(&preferred).unwrap(), "same file");
        assert_eq!(std::fs::read_to_string(&fallback).unwrap(), "fallback file");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn startup_falls_back_from_invalid_workspace_records_without_rewriting_them() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path();
        let config = base.join("config");
        std::fs::create_dir(&config).unwrap();
        let record = config.join(FILE);
        let default = base.join("default");
        let project = base.join("selected");
        std::fs::create_dir(&project).unwrap();
        let regular_file = base.join("notes.txt");
        std::fs::write(&regular_file, "keep notes").unwrap();

        for contents in [
            "{".to_owned(),
            "{}".to_owned(),
            r#"{"folder":7}"#.to_owned(),
            r#"{"folder":"relative"}"#.to_owned(),
            serde_json::json!({"folder":base.join("absent")}).to_string(),
            serde_json::json!({"folder":regular_file}).to_string(),
        ] {
            std::fs::write(&record, &contents).unwrap();
            assert_eq!(load(&config), None, "{contents}");
            assert_eq!(startup_folder(&config, &default).unwrap(), default);
            assert_eq!(std::fs::read_to_string(&record).unwrap(), contents);
        }

        let sparse = serde_json::json!({"folder":project}).to_string();
        std::fs::write(&record, &sparse).unwrap();
        assert_eq!(startup_folder(&config, &default).unwrap(), project);
        assert_eq!(std::fs::read_to_string(record).unwrap(), sparse);
        assert_eq!(std::fs::read_to_string(regular_file).unwrap(), "keep notes");
    }

    #[test]
    fn failed_workspace_save_does_not_replace_the_destination_or_sibling_record() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path();
        let config = base.join("config");
        let destination = config.join(FILE);
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("keep.txt"), "keep destination").unwrap();
        let sibling = base.join("sibling-config");
        let project = base.join("project");
        std::fs::create_dir(&project).unwrap();
        save(&sibling, &project).unwrap();
        let sibling_before = std::fs::read(sibling.join(FILE)).unwrap();

        assert!(save(&config, &project).is_err());
        assert_eq!(
            std::fs::read_to_string(destination.join("keep.txt")).unwrap(),
            "keep destination"
        );
        assert_eq!(std::fs::read(sibling.join(FILE)).unwrap(), sibling_before);
        assert_eq!(load(&sibling), Some(project));
    }

    #[test]
    fn workspace_save_retries_after_a_destination_collision_without_replacing_other_data() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path();
        let config = base.join("config");
        let project = base.join("project");
        let destination = config.join(FILE);
        let preserved = config.join("preserved");
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::write(destination.join("marker"), "original data").unwrap();
        std::fs::write(config.join("other.txt"), "sibling data").unwrap();

        assert!(save(&config, &project).is_err());
        assert_eq!(load(&config), None);
        std::fs::rename(&destination, &preserved).unwrap();
        save(&config, &project).unwrap();

        assert_eq!(load(&config), Some(project));
        assert_eq!(
            std::fs::read_to_string(preserved.join("marker")).unwrap(),
            "original data"
        );
        assert_eq!(
            std::fs::read_to_string(config.join("other.txt")).unwrap(),
            "sibling data"
        );
        assert!(!config.join(format!("{FILE}.tmp")).exists());
    }

    #[test]
    fn reading_or_resolving_a_workspace_choice_does_not_create_settings() {
        let fixture = tempfile::tempdir().unwrap();
        let config = fixture.path().join("config");
        let fallback = fixture.path().join("workspace");
        assert_eq!(load(&config), None);
        assert_eq!(resolve_choice(DEFAULT_LABEL, &fallback).unwrap(), fallback);
        assert!(!config.exists());
        assert!(!fallback.exists());

        assert_eq!(startup_folder(&config, &fallback).unwrap(), fallback);
        assert!(fallback.is_dir());
        assert!(!config.exists());
        save(&config, &fallback).unwrap();
        assert_eq!(load(&config), Some(fallback));
    }

    #[test]
    fn losing_and_reselecting_one_workspace_does_not_change_a_siblings_saved_choice() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path();
        let first = base.join("first-project");
        let replacement = base.join("replacement");
        let sibling = base.join("sibling-project");
        for project in [&first, &replacement, &sibling] {
            std::fs::create_dir(project).unwrap();
        }
        let first_config = base.join("first-config");
        let sibling_config = base.join("sibling-config");
        let default = base.join("fallback");
        save(&first_config, &first).unwrap();
        save(&sibling_config, &sibling).unwrap();
        let sibling_before = std::fs::read(sibling_config.join(FILE)).unwrap();

        std::fs::remove_dir(&first).unwrap();
        assert_eq!(startup_folder(&first_config, &default).unwrap(), default);
        assert_eq!(startup_folder(&sibling_config, &default).unwrap(), sibling);
        save(&first_config, &replacement).unwrap();

        assert_eq!(load(&first_config), Some(replacement));
        assert_eq!(load(&sibling_config), Some(sibling));
        assert_eq!(
            std::fs::read(sibling_config.join(FILE)).unwrap(),
            sibling_before
        );
    }

    #[test]
    fn startup_restores_exact_saved_paths_after_temporary_unavailability() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path();
        for (index, (name, similar_name)) in [
            ("docs#draft?view", "docs"),
            ("read%20me", "read me"),
            ("notes_é", "notes_e"),
        ]
        .into_iter()
        .enumerate()
        {
            let profile = base.join(format!("profile-{index}"));
            std::fs::create_dir(&profile).unwrap();
            let config = profile.join("config");
            let fallback = profile.join("fallback");
            let selected = profile.join(name);
            let similar = profile.join(similar_name);
            let unavailable = profile.join("temporarily-away");
            std::fs::create_dir(&selected).unwrap();
            std::fs::create_dir(&similar).unwrap();
            std::fs::write(selected.join("identity"), "selected").unwrap();
            std::fs::write(similar.join("identity"), "other project").unwrap();
            save(&config, &selected).unwrap();
            let saved = std::fs::read(config.join(FILE)).unwrap();
            assert_eq!(startup_folder(&config, &fallback).unwrap(), selected);
            assert!(!fallback.exists());

            std::fs::rename(&selected, &unavailable).unwrap();
            assert_eq!(load(&config), None);
            assert_eq!(startup_folder(&config, &fallback).unwrap(), fallback);
            assert_eq!(std::fs::read(config.join(FILE)).unwrap(), saved);

            std::fs::rename(&unavailable, &selected).unwrap();
            let restored = startup_folder(&config, &fallback).unwrap();
            assert_eq!(restored, selected);
            assert_eq!(
                std::fs::read_to_string(restored.join("identity")).unwrap(),
                "selected"
            );
            assert_eq!(
                std::fs::read_to_string(similar.join("identity")).unwrap(),
                "other project"
            );
            assert_eq!(std::fs::read(config.join(FILE)).unwrap(), saved);
        }
    }

    #[test]
    fn startup_reads_the_most_recent_saved_workspace_without_changing_the_previous_one() {
        let base = scratch("reselected");
        let config = base.join("config");
        let default = default_folder(&base.join("Documents"));
        for (index, name) in ["First project", "Second project", "First project"]
            .into_iter()
            .enumerate()
        {
            let project = base.join(name);
            std::fs::create_dir_all(&project).unwrap();
            if index < 2 {
                std::fs::write(project.join("notes.txt"), name).unwrap();
            }
            save(&config, &project).unwrap();
            assert_eq!(startup_folder(&config, &default).unwrap(), project);
        }
        for name in ["First project", "Second project"] {
            assert_eq!(
                std::fs::read_to_string(base.join(name).join("notes.txt")).unwrap(),
                name
            );
        }
        assert!(!default.exists());
        assert!(!config.join(format!("{FILE}.tmp")).exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
