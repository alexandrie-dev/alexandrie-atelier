use super::{
    GitOutput, MAX_CHANGED_FILES, Repository, open_absolute_directory,
    worktrees::{common_id, file_id},
};
use crate::git_workspace::{CheckoutIdentity, GitMutation, GitMutationError};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Component, Path},
    process::Command,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, GitMutationError>;

fn failure(reason: &'static str, message: &'static str) -> GitMutationError {
    GitMutationError {
        message: message.into(),
        reason: Some(reason),
    }
}

fn classify(output: &GitOutput, fallback: &'static str) -> GitMutationError {
    let text = format!("{}\n{}", output.stdout, output.stderr).to_ascii_lowercase();
    if text.contains("non-fast-forward") || text.contains("fetch first") {
        failure(
            "push_rejected_non_fast_forward",
            "The remote branch has changed. Pull its changes before pushing.",
        )
    } else if text.contains("authentication failed")
        || text.contains("permission denied (publickey)")
        || text.contains("could not read username")
    {
        failure(
            "authentication_failed",
            "Git could not authenticate to the remote. Check the credentials configured for Git.",
        )
    } else if text.contains("host key verification failed") {
        failure(
            "host_key_unverified",
            "Git could not verify the remote SSH host key.",
        )
    } else if text.contains("already checked out") || text.contains("already used by worktree") {
        failure(
            "branch_checked_out_in_worktree",
            "This branch is already checked out in another worktree.",
        )
    } else if text.contains("would be overwritten") || text.contains("would overwrite") {
        "Local changes would be overwritten. Commit or move those changes before trying again."
            .into()
    } else if text.contains("not possible to fast-forward") || text.contains("non fast-forward") {
        "Your branch and its upstream have diverged. Review and reconcile the histories before pulling.".into()
    } else if text.contains("unable to access")
        || text.contains("could not resolve host")
        || text.contains("could not read from remote repository")
    {
        failure(
            "remote_unreachable",
            "Git could not reach the configured remote.",
        )
    } else if text.contains("[remote rejected]") {
        failure("push_rejected_by_remote", "The remote refused the push.")
    } else {
        fallback.into()
    }
}

fn checked(repo: &Repository, command: Command, fallback: &'static str) -> Result<String> {
    let output = repo.execute(command, None, true)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(classify(&output, fallback))
    }
}

fn setting(repo: &Repository, key: &str) -> Result<Option<String>> {
    let (found, value) = repo.run(["config", "--get", key], None)?;
    Ok(found
        .then(|| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

fn global_values(repo: &Repository, home: &Path, key: &str) -> Result<Vec<String>> {
    let mut command = repo.command();
    command.env_remove("GIT_CONFIG_GLOBAL").env("HOME", home);
    if let Some(config_dir) = std::env::var_os("XDG_CONFIG_HOME") {
        command.env("XDG_CONFIG_HOME", config_dir);
    }
    command.args([
        "config",
        "--global",
        "--includes",
        "--null",
        "--get-all",
        key,
    ]);
    let output = repo.execute(command, None, false)?;
    if !output.status.success() && output.status.code() != Some(1) {
        return Err("Git could not read this account's configuration.".into());
    }
    Ok(output
        .stdout
        .split_terminator('\0')
        .map(str::to_owned)
        .collect())
}

fn author_value(repo: &Repository, home: &Path, key: &str) -> Result<String> {
    let value = match setting(repo, key)? {
        Some(value) => Some(value),
        None => global_values(repo, home, key)?.pop(),
    };
    value
        .filter(|value| {
            !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| "Set Git user.name and user.email before committing.".into())
}

fn verify_metadata(directory: &Path, paths: &[&str]) -> Result<()> {
    let handle = open_absolute_directory(directory)
        .map_err(|_| "The Git metadata directory cannot be opened safely.")?;
    for path in paths {
        match crate::project_files::open_project_entry(&handle, Path::new(path)) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("Git metadata for this action cannot be opened safely.".into()),
        }
    }
    Ok(())
}

fn checked_ref(repo: &Repository, name: &str) -> Result<()> {
    if name.len() > 512 || name.contains('\0') || !repo.run(["check-ref-format", name], None)?.0 {
        return Err("The Git reference is invalid.".into());
    }
    Ok(())
}

fn commit(
    repo: &Repository,
    home: &Path,
    message: &str,
    paths: Option<&[String]>,
) -> Result<Value> {
    let message = message.trim();
    if message.is_empty() || message.len() > 10_000 || message.contains('\0') {
        return Err("Enter a commit message before committing.".into());
    }
    let selected = paths.unwrap_or_default();
    if paths.is_some()
        && (selected.is_empty()
            || selected.len() > MAX_CHANGED_FILES * 2
            || selected.iter().any(|path| {
                path.is_empty()
                    || path.len() > 4096
                    || path.contains('\0')
                    || !Path::new(path)
                        .components()
                        .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
            }))
    {
        return Err("The commit includes an invalid file selection.".into());
    }
    if !repo.required(["ls-files", "-u", "-z"])?.is_empty() {
        return Err("Resolve the current conflicts before committing.".into());
    }
    let name = author_value(repo, home, "user.name")?;
    let email = author_value(repo, home, "user.email")?;
    let stageable = if paths.is_some() {
        // A staged deletion or the old side of a staged rename is already absent from
        // the index. Keep it in the partial commit without asking git add to find it.
        repo.required(
            [
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
            ]
            .into_iter()
            .chain(selected.iter().map(String::as_str)),
        )?
    } else {
        String::new()
    };
    if paths.is_none() || !stageable.is_empty() {
        let mut add = repo.command();
        add.args(["add", "-A", "--"])
            .args(stageable.split_terminator('\0'));
        checked(repo, add, "Git could not stage the selected files.")?;
    }
    let mut diff_args = vec![
        "diff",
        "--cached",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ];
    diff_args.extend(selected.iter().map(String::as_str));
    if repo.run(diff_args, None)?.0 {
        return Ok(json!({ "status": "skipped_no_changes" }));
    }
    let mut cmd = repo.command();
    cmd.args([
        "-c",
        &format!("user.name={name}"),
        "-c",
        &format!("user.email={email}"),
        "commit",
        "--quiet",
        "--no-gpg-sign",
        "-m",
        message,
    ]);
    if paths.is_some() {
        // Git's partial commit preserves staged changes outside the selected paths.
        cmd.args(["--only", "--"]).args(selected);
    }
    checked(
        repo,
        cmd,
        "Git could not make the commit. The staged changes are still available.",
    )?;
    let sha = repo
        .revision("HEAD")?
        .ok_or("Git did not return the new commit.")?;
    Ok(
        json!({ "status": "created", "commitSha": sha, "subject": message.lines().next().unwrap_or(message).trim() }),
    )
}

fn switch(repo: &Repository, name: &str) -> Result<Value> {
    if name.starts_with('-') {
        return Err("Choose a local Git branch.".into());
    }
    let local_ref = format!("refs/heads/{name}");
    checked_ref(repo, &local_ref)?;
    let mut command = repo.command();
    command.args([
        "switch",
        "--no-guess",
        "--no-overwrite-ignore",
        "--no-recurse-submodules",
    ]);
    let mut branch = name;
    if repo.revision(&local_ref)?.is_some() {
        command.args(["--", name]);
    } else {
        let remote_ref = format!("refs/remotes/{name}");
        let Some((_, local_name)) = name.split_once('/') else {
            return Err(failure(
                "ref_not_found",
                "This branch is not available locally.",
            ));
        };
        if repo.revision(&remote_ref)?.is_none() {
            return Err(failure(
                "ref_not_found",
                "This branch is not available locally.",
            ));
        }
        checked_ref(repo, &format!("refs/heads/{local_name}"))?;
        command.args(["--track", "-c", local_name, "--", &remote_ref]);
        branch = local_name;
    }
    checked(repo, command, "Git could not switch to this branch.")?;
    Ok(json!({ "refName": branch }))
}

struct Remote {
    url: String,
    protocol: &'static str,
    destination: String,
    tracking: String,
    label: String,
    has_upstream: bool,
}

fn transport(repo: &Repository, raw: &str) -> Result<(String, &'static str)> {
    let local_path = if raw.starts_with("file://") {
        url::Url::parse(raw)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .ok_or("The Git file remote is not local.")?
    } else if raw.contains("://") {
        let url = url::Url::parse(raw).map_err(|_| "The Git remote address is invalid.")?;
        let protocol = match url.scheme() {
            "https" => "https",
            "http" => "http",
            "ssh" => "ssh",
            _ => return Err("This Git remote uses an unsupported protocol.".into()),
        };
        if url.host_str().is_none()
            || url.password().is_some()
            || (protocol != "ssh" && !url.username().is_empty())
        {
            return Err("Use a configured Git credential helper instead of credentials in the remote address.".into());
        }
        return Ok((raw.into(), protocol));
    } else if let Some((host, path)) = raw.split_once(':')
        && !path.is_empty()
        && !host.starts_with('-')
        && !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.@".contains(&byte))
    {
        return Ok((raw.into(), "ssh"));
    } else {
        repo.root.join(raw)
    };
    let path = fs::canonicalize(local_path).map_err(|_| "The local Git remote is unavailable.")?;
    if path == repo.common_dir || path.starts_with(&repo.root) || repo.root.starts_with(&path) {
        return Err("Choose a separate bare Git repository as the remote.".into());
    }
    let mut test = repo.command();
    for key in ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE"] {
        test.env_remove(key);
    }
    test.arg("--git-dir")
        .arg(&path)
        .args(["rev-parse", "--is-bare-repository"]);
    let output = repo.execute(test, None, false)?;
    if !output.status.success() || output.stdout.trim() != "true" {
        return Err("A local Git remote must be a bare repository.".into());
    }
    let path = path
        .to_str()
        .ok_or("The Git remote path is not valid UTF-8.")?;
    Ok((path.into(), "file"))
}

fn remote_name(names: &str, configured: Option<String>, pushing: bool) -> Option<String> {
    if let Some(name) = configured {
        return (name != "." && !name.starts_with('-') && names.lines().any(|entry| entry == name))
            .then_some(name);
    }
    if pushing {
        if names.lines().any(|name| name == "origin") {
            return Some("origin".into());
        }
        let mut names = names.lines();
        let only = names.next()?;
        if names.next().is_none() && !only.starts_with('-') {
            return Some(only.into());
        }
    }
    None
}

pub(super) fn has_push_remote(repo: &Repository, branch: Option<&str>, names: &str) -> bool {
    branch.is_some_and(|branch| {
        setting(repo, &format!("branch.{branch}.remote"))
            .is_ok_and(|configured| remote_name(names, configured, true).is_some())
    })
}

fn remote(repo: &Repository, branch: &str, pushing: bool) -> Result<Remote> {
    let names = repo.required(["remote"])?;
    let configured = setting(repo, &format!("branch.{branch}.remote"))?;
    let upstream = setting(repo, &format!("branch.{branch}.merge"))?;
    let has_upstream = configured.is_some() && upstream.is_some();
    let name = remote_name(&names, configured, pushing)
        .ok_or("Configure an upstream branch on a Git remote first.")?;
    let destination = if let Some(upstream) = upstream {
        upstream
    } else if pushing {
        format!("refs/heads/{branch}")
    } else {
        return Err("Configure an upstream Git branch first.".into());
    };
    checked_ref(repo, &destination)?;
    let target = destination
        .strip_prefix("refs/heads/")
        .ok_or("Choose a branch as the Git upstream.")?;
    let tracking = format!("refs/remotes/{name}/{target}");
    checked_ref(repo, &tracking)?;
    verify_metadata(&repo.common_dir, &[&tracking])?;
    if repo.run(["symbolic-ref", "--quiet", &tracking], None)?.0 {
        return Err("The remote-tracking ref points to another reference. Choose an upstream branch directly.".into());
    }
    let mut args = vec!["remote", "get-url", "--all"];
    if pushing {
        args.push("--push");
    }
    args.extend(["--", &name]);
    let urls = repo.required(args)?;
    let mut lines = urls.lines();
    let raw = lines
        .next()
        .filter(|url| {
            !url.is_empty()
                && url.len() <= 4096
                && !url.starts_with('-')
                && !url.chars().any(char::is_control)
        })
        .ok_or("The Git remote address is unavailable.")?;
    if lines.next().is_some() {
        return Err("Choose a Git remote with a single destination.".into());
    }
    let (url, protocol) = transport(repo, raw)?;
    let label = format!("{name}/{target}");
    Ok(Remote {
        url,
        protocol,
        destination,
        tracking,
        label,
        has_upstream,
    })
}

fn network_command(
    repo: &Repository,
    home: &Path,
    remote: &Remote,
    pushing: bool,
) -> Result<Command> {
    let mut command = repo.command();
    command
        .env("GIT_ALLOW_PROTOCOL", remote.protocol)
        .env("HOME", home)
        .env("GIT_SSH_COMMAND", "/usr/bin/ssh -o BatchMode=yes")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "core.askPass=",
            "-c",
            "http.sslVerify=true",
        ])
        .args([
            "-c",
            &format!("url.{}.insteadOf={}", remote.url, remote.url),
        ]);
    if pushing {
        command.args([
            "-c",
            &format!("url.{}.pushInsteadOf={}", remote.url, remote.url),
        ]);
        // User-owned hooks still run on an explicit push. Repository-supplied hooks stay disabled.
        if let Some(hooks) = global_values(repo, home, "core.hookspath")?.pop() {
            let path = Path::new(&hooks);
            if path.is_absolute() && !path.starts_with(&repo.root) {
                command.args(["-c", &format!("core.hooksPath={hooks}")]);
            }
        }
    }
    if remote.protocol != "file" {
        if let Some(socket) = std::env::var_os("SSH_AUTH_SOCK") {
            command.env("SSH_AUTH_SOCK", socket);
        }
        if let Some(path) = std::env::var_os("PATH") {
            let paths = std::env::split_paths(&path)
                .filter(|path| path.is_absolute() && !path.starts_with(&repo.root));
            if let Ok(path) = std::env::join_paths(paths) {
                command.env("PATH", path);
            }
        }
        for helper in global_values(repo, home, "credential.helper")? {
            command.args(["-c", &format!("credential.helper={helper}")]);
        }
    }
    Ok(command)
}

fn pull(repo: &Repository, home: &Path, branch: &str, head: &str) -> Result<Value> {
    let remote = remote(repo, branch, false)?;
    let spec = format!("{}:{}", remote.destination, remote.tracking);
    let mut fetch = network_command(repo, home, &remote, false)?;
    fetch.args([
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        "--refmap=",
        "--upload-pack=git-upload-pack",
        "--",
        &remote.url,
        &spec,
    ]);
    checked(
        repo,
        fetch,
        "Git could not fetch this branch. Check that the upstream still exists.",
    )?;
    let upstream = repo
        .revision(&remote.tracking)?
        .ok_or("Git did not return the upstream commit.")?;
    if current_branch(repo)? != branch || repo.revision("HEAD")?.as_deref() != Some(head) {
        return Err("The checkout changed while fetching. Retry from the current branch.".into());
    }
    let mut merge = repo.command();
    merge.args([
        "merge",
        "--ff-only",
        "--no-edit",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--",
        &upstream,
    ]);
    checked(
        repo,
        merge,
        "Git could not apply the fetched branch. Check the working tree for unfinished changes.",
    )?;
    let status = if repo.revision("HEAD")?.as_deref() == Some(head) {
        "skipped_up_to_date"
    } else {
        "pulled"
    };
    Ok(json!({ "status": status, "refName": branch, "upstreamRef": remote.label }))
}

fn push(repo: &Repository, home: &Path, branch: &str, head: &str) -> Result<Value> {
    let remote = remote(repo, branch, true)?;
    let spec = format!("{head}:{}", remote.destination);
    let mut command = network_command(repo, home, &remote, true)?;
    command.args([
        "push",
        "--porcelain",
        "--no-follow-tags",
        "--no-mirror",
        "--signed=no",
        "--recurse-submodules=no",
        "--receive-pack=git-receive-pack",
        "--",
        &remote.url,
        &spec,
    ]);
    let output = checked(repo, command, "Git could not push this branch.")?;
    let status = if output.lines().any(|line| line.starts_with("=\t")) {
        "skipped_up_to_date"
    } else {
        "pushed"
    };
    let mut tracking_updated = repo
        .required(["update-ref", "--no-deref", &remote.tracking, head])
        .is_ok();
    if tracking_updated && !remote.has_upstream {
        tracking_updated = repo
            .required([
                "branch",
                "--set-upstream-to",
                &remote.tracking,
                "--",
                branch,
            ])
            .is_ok();
    }
    Ok(json!({
        "status": status, "branch": branch, "upstreamBranch": remote.label,
        "setUpstream": !remote.has_upstream && tracking_updated,
        "trackingWarning": !tracking_updated,
    }))
}

fn current_branch(repo: &Repository) -> Result<String> {
    let (_, reference) = repo.run(["symbolic-ref", "--quiet", "HEAD"], None)?;
    reference
        .trim()
        .strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Check out a branch before synchronizing with Git.".into())
}

pub(crate) fn mutate(
    directory: File,
    root: &Path,
    home: &Path,
    mutation: GitMutation,
    expected: Option<CheckoutIdentity>,
) -> Result<Value> {
    let mut repo =
        Repository::discover(directory, root)?.ok_or("This project is not a Git checkout.")?;
    if let Some(expected) = expected
        && (common_id(&repo)? != expected.repository_id
            || file_id(&repo.directory)? != expected.checkout_id)
    {
        return Err("The worktree folder or repository has changed.".into());
    }
    verify_metadata(
        &repo.common_dir,
        &[
            "config",
            "refs/heads",
            "refs/remotes",
            "reftable",
            "packed-refs",
        ],
    )?;
    verify_metadata(&repo.git_dir, &["HEAD", "index", "config.worktree"])?;
    repo.deadline = Instant::now() + Duration::from_secs(60);
    match mutation {
        GitMutation::Commit {
            message,
            file_paths,
        } => commit(&repo, home, &message, file_paths.as_deref()),
        GitMutation::SwitchRef { ref_name } => switch(&repo, &ref_name),
        GitMutation::Pull | GitMutation::Push => {
            let branch = current_branch(&repo)?;
            let head = repo
                .revision("HEAD")?
                .ok_or("Make the first commit before synchronizing this branch.")?;
            if matches!(mutation, GitMutation::Pull) {
                pull(&repo, home, &branch, &head)
            } else {
                push(&repo, home, &branch, &head)
            }
        }
    }
}
