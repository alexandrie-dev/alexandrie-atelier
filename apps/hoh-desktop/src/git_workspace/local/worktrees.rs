use super::{Repository, open_absolute_directory};
use crate::{
    git_workspace::{WorktreeCheckout, WorktreeRequest},
    managed_projects::{ensure_root, local_root},
    project_files::PrivateDirectory,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const WORKTREES_DIRECTORY: &str = "Atelier Worktrees";

pub(super) fn file_id(directory: &File) -> Result<String, String> {
    let metadata = directory
        .metadata()
        .map_err(|_| "The Git directory identity is unavailable.")?;
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

pub(super) fn common_id(repo: &Repository) -> Result<String, String> {
    let directory = open_absolute_directory(&repo.common_dir)
        .map_err(|_| "The shared Git directory cannot be opened safely.")?;
    file_id(&directory)
}

fn open_checkout(
    repo: &Repository,
    path: &str,
    branch: Option<&str>,
    expected_commit: Option<&str>,
    private: &PrivateDirectory,
) -> Result<(WorktreeCheckout, Repository), String> {
    let cwd = Path::new(path);
    if path.len() > 4096 || cwd == repo.root || private.overlaps(cwd) {
        return Err("Choose a linked worktree of this repository.".into());
    }
    let entry = repo
        .checkout_paths()?
        .into_iter()
        .find(|worktree| worktree.path == path)
        .ok_or("This folder is no longer a worktree of the selected project.")?;
    if branch.is_some_and(|expected| entry.branch.as_deref() != Some(expected)) {
        return Err("The branch in this worktree changed. Select it again.".into());
    }
    if expected_commit.is_some_and(|commit| entry.head.as_deref() != Some(commit)) {
        return Err("The worktree is no longer at the selected starting commit.".into());
    }
    let directory = open_absolute_directory(cwd)
        .map_err(|_| "The linked worktree folder cannot be opened safely.")?;
    let checkout_id = file_id(&directory)?;
    let checkout = Repository::discover(directory, cwd)?
        .ok_or("The linked worktree folder no longer has Git metadata.")?;
    let repository_id = common_id(repo)?;
    if checkout.git_dir == checkout.common_dir || common_id(&checkout)? != repository_id {
        return Err("The worktree does not share the selected project's Git repository.".into());
    }
    let confirmed = WorktreeCheckout {
        path: path.into(),
        branch: entry.branch,
        head: entry.head,
        repository_id,
        checkout_id,
    };
    Ok((confirmed, checkout))
}

fn managed_location(
    home: &Path,
    root: &Path,
    thread_id: &str,
) -> Result<(PathBuf, String), String> {
    if thread_id.is_empty() || thread_id.len() > 512 {
        return Err("The chat identifier for the worktree is invalid.".into());
    }
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(thread_id);
    let digest = hash.finalize();
    let slug: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((
        local_root(home, WORKTREES_DIRECTORY)?.join(format!("chat-{slug}")),
        slug,
    ))
}

fn create_checkout(
    repo: &Repository,
    home: &Path,
    thread_id: &str,
    base: &str,
    branch: Option<&str>,
    private: &PrivateDirectory,
) -> Result<WorktreeCheckout, String> {
    if repo.git_dir != repo.common_dir {
        return Err("Open the main checkout as a project before creating another worktree.".into());
    }
    let (destination, slug) = managed_location(home, &repo.root, thread_id)?;
    let start = repo
        .revision(base)?
        .ok_or("The selected base branch has no commit available locally.")?;
    let parent = destination
        .parent()
        .ok_or("The worktrees folder is unavailable.")?;
    if private.overlaps(parent) || parent.starts_with(&repo.root) || repo.root.starts_with(parent) {
        return Err("The worktrees folder overlaps the selected project or Atelier data.".into());
    }
    let git_directory = open_absolute_directory(&repo.git_dir)
        .map_err(|_| "The project's Git directory cannot be opened safely.")?;

    let explicit_branch = branch.is_some();
    let branch = branch
        .map(str::to_owned)
        .unwrap_or_else(|| format!("atelier-chat-{slug}"));
    let branch_ref = format!("refs/heads/{branch}");
    if branch.len() > 240
        || branch.starts_with('-')
        || !repo.run(["check-ref-format", &branch_ref], None)?.0
    {
        return Err("The worktree branch name is invalid.".into());
    }
    // Worktree creation writes below these paths. Reject pre-existing links before invoking Git.
    for path in [
        "worktrees",
        "config",
        "config.worktree",
        "refs/heads",
        &branch_ref,
    ] {
        match crate::project_files::open_project_entry(&git_directory, Path::new(path)) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => {
                return Err("The Git metadata for this worktree cannot be opened safely.".into());
            }
        }
    }
    ensure_root(parent).map_err(|error| format!("Could not open {}. {error}", parent.display()))?;
    let path = destination
        .to_str()
        .ok_or("The worktree folder path is not valid UTF-8.")?;
    let existing_branch = repo.revision(&branch_ref)?;
    let expected_commit = if explicit_branch {
        existing_branch.as_deref().unwrap_or(&start)
    } else {
        &start
    };
    if !explicit_branch
        && existing_branch
            .as_deref()
            .is_some_and(|commit| commit != expected_commit)
    {
        return Err("This draft already has a branch from another starting point. Open that worktree or start a new chat.".into());
    }
    let present = || {
        open_checkout(repo, path, Some(&branch), Some(expected_commit), private).map(|(confirmed, _)| confirmed)
            .map_err(|_| format!("The worktree location is already occupied. Open that worktree or start a new chat. {path}"))
    };
    match fs::symlink_metadata(&destination) {
        Ok(_) => return present(),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not open the worktree location. {error}")),
    }
    let mut arguments = vec![
        "-c",
        "worktree.useRelativePaths=false",
        "worktree",
        "add",
        "--quiet",
        "--no-guess-remote",
    ];
    if existing_branch.is_some() {
        arguments.extend(["--", path, branch.as_str()]);
    } else {
        arguments.extend(["-b", branch.as_str(), "--", path, start.as_str()]);
    }
    match repo.required(arguments) {
        Ok(_) => open_checkout(repo, path, Some(&branch), Some(expected_commit), private)
            .map(|(confirmed, _)| confirmed),
        Err(_) => present().map_err(|_| {
            format!("Git could not create the worktree at {path}. Check whether the branch is already checked out in another folder.")
        }),
    }
}

fn remove_checkout(
    repo: &Repository,
    home: &Path,
    thread_id: &str,
    path: &str,
    identity: &crate::git_workspace::CheckoutIdentity,
    private: &PrivateDirectory,
) -> Result<WorktreeCheckout, String> {
    let (managed, _) = managed_location(home, &repo.root, thread_id)?;
    if repo.git_dir != repo.common_dir || managed.to_str() != Some(path) {
        return Err("Choose the worktree Atelier created for this chat.".into());
    }
    let (selected, checkout) = open_checkout(repo, path, None, None, private)?;
    if selected.repository_id != identity.repository_id
        || selected.checkout_id != identity.checkout_id
    {
        return Err("The saved worktree folder or repository has changed.".into());
    }
    if selected.branch.is_none() {
        return Err(
            "Check out a branch to keep this worktree's commits before removing it.".into(),
        );
    }
    let indexed = checkout.required(["ls-files", "-v", "-z"])?;
    if indexed.split_terminator('\0').any(|entry| {
        entry.starts_with("S ") || entry.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
    }) {
        return Err("Some files are excluded from Git's change checks in this worktree. Check them before removing it.".into());
    }
    if !checkout
        .required([
            "status",
            "--short",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--ignore-submodules=none",
        ])?
        .is_empty()
    {
        return Err("This worktree has changes or extra files, including ignored files. Keep them before removing it.".into());
    }
    for name in [
        "MERGE_HEAD",
        "BISECT_START",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
    ] {
        match fs::symlink_metadata(checkout.git_dir.join(name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Ok(_) => {
                return Err("Finish the Git operation in this worktree before removing it.".into());
            }
            Err(_) => {
                return Err(
                    "Could not check for unfinished Git operations in this worktree.".into(),
                );
            }
        }
    }
    // Let Git remove this one verified checkout and registration. It protects locked
    // worktrees, submodules and files changed since the status check without force.
    let mut command = repo.command();
    command.args(["worktree", "remove", "--", path]);
    let result = repo.execute(command, None, true)?;
    if !result.status.success() {
        if result.stderr.contains("locked") {
            return Err("Git has locked this worktree. Unlock it before removing it.".into());
        }
        return Err(
            "Git refused to remove the worktree. Check for local changes or submodules.".into(),
        );
    }
    Ok(selected)
}

pub(crate) fn checkout_worktree(
    directory: File,
    root: &Path,
    home: &Path,
    request: WorktreeRequest,
    private: &PrivateDirectory,
) -> Result<WorktreeCheckout, String> {
    let mut repo =
        Repository::discover(directory, root)?.ok_or("This project is not a Git checkout.")?;
    match request {
        WorktreeRequest::Create {
            thread_id,
            base_ref,
            branch,
        } => {
            repo.deadline = Instant::now() + Duration::from_secs(30);
            create_checkout(
                &repo,
                home,
                &thread_id,
                &base_ref,
                branch.as_deref(),
                private,
            )
        }
        WorktreeRequest::Reuse {
            worktree_path,
            branch,
        } => open_checkout(&repo, &worktree_path, branch.as_deref(), None, private)
            .map(|(confirmed, _)| confirmed),
        WorktreeRequest::Remove {
            thread_id,
            worktree_path,
            identity,
        } => {
            repo.deadline = Instant::now() + Duration::from_secs(30);
            remove_checkout(&repo, home, &thread_id, &worktree_path, &identity, private)
        }
    }
}
