//! A named project is prepared privately and published as one new local directory.

use serde::Serialize;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

const PROJECTS_DIRECTORY: &str = "Atelier Projects";
const MAX_VARIANTS: usize = 100;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_GIT_OUTPUT: u64 = 16 * 1024;
const IDENTITY_WARNING: &str =
    "Set Git user.name and user.email, then make the first commit in this project.";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedProject {
    workspace_root: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_error: Option<String>,
}

pub(crate) fn root(home: &Path) -> Result<PathBuf, String> {
    local_root(home, PROJECTS_DIRECTORY)
}

pub(crate) fn local_root(home: &Path, name: &str) -> Result<PathBuf, String> {
    if !home.is_absolute() {
        return Err("The home folder must be an absolute path.".into());
    }
    let home = fs::canonicalize(home)
        .ok()
        .filter(|home| home.is_dir())
        .ok_or("Could not resolve the home folder.")?;
    Ok(home.join(name))
}

fn invalid_slug(slug: &str) -> bool {
    slug.is_empty()
        || slug.len() > 64
        || slug.starts_with('-')
        || slug.ends_with('-')
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || matches!(slug, "con" | "prn" | "aux" | "nul")
        || matches!(
            slug.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
}

fn check_root(root: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(root)?;
    #[cfg(windows)]
    let unsafe_directory = crate::platform::windows::is_reparse_point(&metadata);
    #[cfg(unix)]
    let unsafe_directory = {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        let owner = unsafe { libc::geteuid() };
        metadata.uid() != owner || metadata.mode() & 0o022 != 0
    };
    if !metadata.is_dir() || unsafe_directory || fs::canonicalize(root)? != root {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This folder must be a local directory that only your account can modify.",
        ));
    }
    Ok(())
}

pub(crate) fn ensure_root(root: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    check_root(root)
}

#[cfg(windows)]
fn find_git(root: &Path) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            ["ProgramFiles", "ProgramFiles(x86)"]
                .into_iter()
                .filter_map(|key| {
                    std::env::var_os(key).map(|path| PathBuf::from(path).join("Git").join("cmd"))
                }),
        )
        .filter(|path| path.is_absolute())
        .filter_map(|path| dunce::canonicalize(path.join("git.exe")).ok())
        .find(|path| path.is_file() && !path.starts_with(dunce::simplified(root)))
}

#[cfg(not(windows))]
use crate::git_workspace::find_git;

struct Git<'a> {
    executable: &'a Path,
    stage: &'a Path,
    projects: &'a Path,
}

impl Git<'_> {
    fn command(&self) -> Command {
        let stage = self.stage;
        let projects = self.projects;
        #[cfg(windows)]
        let (stage, projects) = (dunce::simplified(stage), dunce::simplified(projects));
        let mut command = Command::new(self.executable);
        command
            .current_dir(stage)
            .env_clear()
            .env("LC_ALL", "C")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CEILING_DIRECTORIES", projects)
            .arg("--no-pager")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        command
    }

    fn settings(&self, home: &Path) -> Result<GitSettings, String> {
        let mut command = self.command();
        command.env("HOME", home);
        if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME") {
            command.env("XDG_CONFIG_HOME", config_home);
        }
        let mut config = tempfile::tempfile_in(self.stage).map_err(|error| error.to_string())?;
        command.stdout(config.try_clone().map_err(|error| error.to_string())?);
        // Only this read sees user configuration. Git's mutating commands get fixed settings.
        command.args([
            "config",
            "--null",
            "--includes",
            "--get-regexp",
            "^(init\\.defaultbranch|user\\.name|user\\.email)$",
        ]);
        let status = run_git(&mut command)?;
        if !status.success() && status.code() != Some(1) {
            return Err("Could not read the Git configuration.".into());
        }
        io::Seek::rewind(&mut config).map_err(|error| error.to_string())?;
        let mut entries = String::new();
        config
            .take(MAX_GIT_OUTPUT + 1)
            .read_to_string(&mut entries)
            .map_err(|_| "Could not read the Git configuration.".to_owned())?;
        if entries.len() as u64 > MAX_GIT_OUTPUT {
            return Err("The Git configuration is too large.".into());
        }
        let mut settings = GitSettings::default();
        for entry in entries.split('\0') {
            let Some((key, value)) = entry.split_once('\n') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() || value.chars().any(char::is_control) {
                continue;
            }
            match key {
                "init.defaultbranch" => settings.branch = value.into(),
                "user.name" => settings.name = value.into(),
                "user.email" => settings.email = value.into(),
                _ => {}
            }
        }
        Ok(settings)
    }

    fn write(&self, args: &[&str], step: &str) -> Result<(), String> {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let mut command = self.command();
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_DIR", ".git")
            .env("GIT_WORK_TREE", ".")
            .args([
                "-c",
                &format!("core.hooksPath={null}"),
                "-c",
                "core.fsmonitor=false",
            ])
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(args);
        if run_git(&mut command)?.success() {
            Ok(())
        } else {
            Err(format!("Git could not {step}."))
        }
    }
}

#[derive(Default)]
struct GitSettings {
    branch: String,
    name: String,
    email: String,
}

fn run_git(command: &mut Command) -> Result<ExitStatus, String> {
    let mut child = command.spawn().map_err(|_| "Git could not be started.")?;
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Git did not finish in time.".into());
            }
        }
    }
}

fn readme(name: &str) -> String {
    let mut heading = String::new();
    for character in name.chars() {
        if character.is_ascii_punctuation() {
            heading.push('\\');
        }
        heading.push(character);
    }
    format!(
        "<img src=\"assets/icon.svg\" width=\"64\" height=\"64\" alt=\"\">\n\n# {heading}\n\nCreated with Alexandrie Atelier.\n"
    )
}

fn icon(name: &str) -> String {
    const COLORS: &[&str] = &["#2563eb", "#7c3aed", "#047857", "#b45309", "#be185d"];
    let hash = name.chars().fold(0u32, |hash, ch| {
        hash.wrapping_mul(31).wrapping_add(ch as u32)
    });
    let fill = COLORS[hash as usize % COLORS.len()];
    let initials: String = name
        .split(|character: char| !character.is_alphanumeric())
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect();
    let initials = if initials.is_empty() { "?" } else { &initials };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">\n  <rect width=\"64\" height=\"64\" rx=\"14\" fill=\"{fill}\"/>\n  <text x=\"32\" y=\"32\" dy=\".35em\" text-anchor=\"middle\" font-family=\"system-ui, sans-serif\" font-size=\"26\" font-weight=\"600\" fill=\"#fff\">{initials}</text>\n</svg>\n"
    )
}

fn prepare(git: &Git<'_>, config_home: &Path, name: &str) -> Result<Option<String>, String> {
    let settings = git.settings(config_home)?;
    let branch = if settings.branch.is_empty() {
        "main"
    } else {
        &settings.branch
    };
    git.write(
        &["init", "--template=", &format!("--initial-branch={branch}")],
        "initialize the repository",
    )?;
    let create_files = || -> io::Result<()> {
        fs::create_dir(git.stage.join("assets"))?;
        fs::write(git.stage.join("README.md"), readme(name))?;
        fs::write(git.stage.join("assets/icon.svg"), icon(name))
    };
    create_files().map_err(|error| format!("Could not create the starter files. {error}"))?;
    git.write(
        &[
            "-c",
            "core.safecrlf=false",
            "add",
            "--force",
            "--",
            "README.md",
            "assets/icon.svg",
        ],
        "stage the starter files",
    )?;
    if settings.name.is_empty() || settings.email.is_empty() {
        return Ok(Some(IDENTITY_WARNING.into()));
    }
    Ok(git
        .write(
            &[
                "-c",
                &format!("user.name={}", settings.name),
                "-c",
                &format!("user.email={}", settings.email),
                "commit",
                "--no-gpg-sign",
                "-m",
                "Initial commit",
            ],
            "make the first commit",
        )
        .err())
}

pub(crate) fn create(home: &Path, name: &str, slug: &str) -> Result<CreatedProject, String> {
    let name = name.trim();
    if name.is_empty() || name.encode_utf16().count() > 200 || name.chars().any(char::is_control) {
        return Err("Enter a project name of 1 to 200 characters on one line.".into());
    }
    if invalid_slug(slug) {
        return Err("The project folder name is invalid.".into());
    }
    let projects = root(home)?;
    let executable = find_git(&projects).ok_or("Install Git to create a new project.")?;
    ensure_root(&projects)
        .map_err(|error| format!("Could not open {}. {error}", projects.display()))?;
    let stage = tempfile::Builder::new()
        .prefix(".atelier-project-")
        .tempdir_in(&projects)
        .map_err(|error| format!("Could not start the new project. {error}"))?;
    let git = Git {
        executable: &executable,
        stage: stage.path(),
        projects: &projects,
    };
    let commit_error = prepare(&git, home, name)?;
    check_root(&projects).map_err(|error| format!("The projects folder changed. {error}"))?;
    for index in 1..=MAX_VARIANTS {
        let folder = if index == 1 {
            slug.to_owned()
        } else {
            format!("{slug}-{index}")
        };
        let workspace_root = projects.join(folder);
        match crate::session_import::publish_directory(stage.path(), &workspace_root) {
            Ok(()) => {
                let _ = stage.keep();
                return Ok(CreatedProject {
                    workspace_root,
                    commit_error,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!(
                    "Could not move the project into {}. {error}",
                    projects.display()
                ));
            }
        }
    }
    Err(format!(
        "All 100 project folders for {slug} already exist. Choose another name."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(folder: &Path, args: &[&str]) -> std::process::Output {
        Command::new(find_git(folder).expect("Git is required for this test"))
            .current_dir(folder)
            .args(args)
            .env_clear()
            .output()
            .unwrap()
    }

    #[test]
    fn named_projects_publish_distinct_repositories_with_a_commit() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(".gitconfig"),
            "[user]\nname = Atelier Test\nemail = atelier@example.invalid\n\
             [init]\ndefaultBranch = trunk\n\
             [commit]\ngpgSign = true\n",
        )
        .unwrap();
        let base = root(home.path()).unwrap();
        assert!(!base.exists());

        let (one, two) = std::thread::scope(|scope| {
            let first = scope.spawn(|| create(home.path(), "Rapport Démo", "rapport-demo"));
            let second = create(home.path(), "Rapport Démo", "rapport-demo");
            (first.join().unwrap().unwrap(), second.unwrap())
        });
        for project in [&one, &two] {
            assert!(project.commit_error.is_none());
            assert!(project.workspace_root.join("README.md").is_file());
            assert!(project.workspace_root.join("assets/icon.svg").is_file());
            let log = git(&project.workspace_root, &["log", "-1", "--format=%an %s"]);
            assert!(log.status.success());
            assert_eq!(
                String::from_utf8_lossy(&log.stdout).trim(),
                "Atelier Test Initial commit"
            );
            let branch = git(
                &project.workspace_root,
                &["symbolic-ref", "--short", "HEAD"],
            );
            assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "trunk");
        }
        let mut paths = [one.workspace_root, two.workspace_root];
        paths.sort();
        assert_eq!(
            paths,
            [base.join("rapport-demo"), base.join("rapport-demo-2")]
        );
        assert_eq!(fs::read_dir(&base).unwrap().count(), 2);
    }

    #[test]
    fn missing_identity_leaves_staged_files_and_never_takes_an_existing_folder() {
        let home = tempfile::tempdir().unwrap();
        let base = root(home.path()).unwrap();
        ensure_root(&base).unwrap();
        let occupied = base.join("project");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("original.txt"), "keep").unwrap();

        let created = create(home.path(), "日本語", "project").unwrap();
        assert_eq!(created.workspace_root, base.join("project-2"));
        assert_eq!(created.commit_error.as_deref(), Some(IDENTITY_WARNING));
        assert!(
            fs::read_to_string(created.workspace_root.join("assets/icon.svg"))
                .unwrap()
                .contains('日')
        );
        let git_dir = git(&created.workspace_root, &["status", "--porcelain"]);
        assert!(git_dir.status.success());
        assert_eq!(
            String::from_utf8_lossy(&git_dir.stdout),
            "A  README.md\nA  assets/icon.svg\n"
        );
        assert_eq!(
            fs::read_to_string(occupied.join("original.txt")).unwrap(),
            "keep"
        );
    }

    #[cfg(unix)]
    #[test]
    fn invalid_names_and_symlinked_roots_leave_other_folders_untouched() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let base = root(home.path()).unwrap();
        for slug in ["../outside", "con", "com1", "two/parts", "-option"] {
            assert!(create(home.path(), "Project", slug).is_err());
        }
        assert!(!base.exists());
        std::os::unix::fs::symlink(outside.path(), &base).unwrap();
        assert!(create(home.path(), "Project", "project").is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
