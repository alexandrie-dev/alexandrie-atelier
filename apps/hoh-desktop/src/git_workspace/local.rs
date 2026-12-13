use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_OUTPUT: usize = 8 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_CHANGED_FILES: usize = 500;
const MAX_COMMITS: usize = 100;

pub(crate) fn ignored_content_paths(
    directory: File,
    root: &Path,
) -> Result<BTreeSet<String>, String> {
    let Some(repo) = Repository::discover(directory, root)? else {
        return Ok(BTreeSet::new());
    };
    let (_, paths) = repo.run(
        [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
        None,
    )?;
    Ok(paths
        .split('\0')
        .map(|path| path.trim_end_matches('/'))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

pub(crate) fn query(directory: File, root: &Path, query: GitQuery) -> Result<Value, String> {
    let cwd = root.to_str().ok_or("The project path is not UTF-8.")?;
    let Some(repo) = Repository::discover(directory, root)? else {
        return no_repository(query, cwd);
    };
    match query {
        GitQuery::Status => repo.status(),
        GitQuery::RepositoryRemotes { identity } => repo.repository_remotes(identity),
        GitQuery::ListRefs {
            query,
            cursor,
            limit,
            ref_kind,
        } => repo.refs(
            query.as_deref(),
            cursor.unwrap_or(0),
            limit.unwrap_or(100),
            ref_kind,
        ),
        GitQuery::BranchCommits { base_ref } => repo.commits(base_ref.as_deref()),
        GitQuery::DiffPreview {
            base_ref,
            commit_sha,
            ignore_whitespace,
            source_kind,
            tracked_only,
            metadata_only,
            file,
        } => repo.preview(Preview {
            base_ref: base_ref.as_deref(),
            commit_sha: commit_sha.as_deref(),
            ignore_whitespace: ignore_whitespace.unwrap_or(false),
            source_kind,
            tracked_only: tracked_only.unwrap_or(false),
            metadata_only: metadata_only.unwrap_or(false),
            file: file.as_ref(),
        }),
        GitQuery::DiffFileContents {
            source_kind,
            change_type,
            base_ref,
            head_ref,
            old_path,
            new_path,
        } => repo.file_contents(
            source_kind,
            change_type,
            base_ref.as_deref(),
            head_ref.as_deref(),
            &old_path,
            &new_path,
        ),
    }
}

fn public_remote_url(raw: &str) -> Option<String> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let mut url = if raw.contains("://") {
        url::Url::parse(raw).ok()?
    } else {
        let (authority, path) = raw.split_once(':')?;
        let host = authority.rsplit('@').next()?;
        if host.len() < 2
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        {
            return None;
        }
        url::Url::parse(&format!("ssh://{host}/{}", path.trim_start_matches('/'))).ok()?
    };
    if !matches!(url.scheme(), "https" | "http" | "ssh" | "git") || url.host_str().is_none() {
        return None;
    }
    url.set_password(None).ok()?;
    url.set_username("").ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

struct Repository {
    directory: File,
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    git: PathBuf,
    deadline: Instant,
    disabled_filters: Vec<String>,
}

struct CheckoutPath {
    path: String,
    branch: Option<String>,
    #[cfg(any(feature = "desktop", feature = "electron"))]
    head: Option<String>,
}

#[cfg(any(feature = "desktop", feature = "electron"))]
mod worktrees;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub(crate) use worktrees::checkout_worktree;
#[cfg(any(feature = "desktop", feature = "electron"))]
mod mutations;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub(crate) use mutations::mutate;

struct GitOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

#[derive(Default)]
struct Worktree {
    branch: Option<String>,
    upstream: bool,
    ahead: u64,
    behind: u64,
    dirty: bool,
    untracked: Vec<String>,
}

#[derive(Clone, Debug, Default, Hash)]
struct ChangedFile {
    path: String,
    previous_path: Option<String>,
    change_type: &'static str,
    additions: u64,
    deletions: u64,
}

impl ChangedFile {
    fn wire(&self) -> Value {
        json!({
            "path": self.path, "previousPath": self.previous_path, "changeType": self.change_type,
            "additions": self.additions, "deletions": self.deletions
        })
    }
}

struct Preview<'a> {
    base_ref: Option<&'a str>,
    commit_sha: Option<&'a str>,
    ignore_whitespace: bool,
    source_kind: Option<DiffKind>,
    tracked_only: bool,
    metadata_only: bool,
    file: Option<&'a DiffFile>,
}

#[cfg(any(feature = "desktop", feature = "electron"))]
pub(crate) fn require_checkout_identity(
    directory: &File,
    root: &Path,
    expected: &CheckoutIdentity,
) -> Result<(), String> {
    let descriptor = directory.try_clone().map_err(|error| error.to_string())?;
    Repository::discover(descriptor, root)?
        .ok_or("The saved worktree is no longer a Git checkout.")?
        .verify_identity(expected)
}

impl Repository {
    #[cfg(any(feature = "desktop", feature = "electron"))]
    fn verify_identity(&self, expected: &CheckoutIdentity) -> Result<(), String> {
        if worktrees::common_id(self)? != expected.repository_id
            || worktrees::file_id(&self.directory)? != expected.checkout_id
        {
            return Err("The saved worktree folder or repository has changed.".into());
        }
        Ok(())
    }

    fn discover(directory: File, root: &Path) -> Result<Option<Self>, String> {
        // A linked worktree uses a .git pointer file. Accept that shared metadata only when
        // its per-worktree record points back to this exact selected root.
        let entry = match crate::project_files::open_project_entry(&directory, Path::new(".git")) {
            Ok(file) => file,
            Err(error) if error.raw_os_error() == Some(libc::ENOENT) => {
                return Ok(None);
            }
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(
                    "Git metadata cannot use a symbolic link in the selected project.".into(),
                );
            }
            Err(_) => return Err("The Git metadata directory cannot be inspected.".into()),
        };
        let (git_dir, common_dir, metadata_root) =
            if entry.metadata().is_ok_and(|metadata| metadata.is_dir()) {
                (root.join(".git"), root.join(".git"), entry)
            } else if entry.metadata().is_ok_and(|metadata| metadata.is_file()) {
                let pointer = read_child_limited(
                    &directory,
                    ".git",
                    4096,
                    "The Git worktree pointer could not be read.",
                )?;
                let target = pointer
                    .strip_prefix("gitdir: ")
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && !value.contains(['\n', '\r', '\0']))
                    .map(PathBuf::from)
                    .ok_or("The Git worktree pointer is invalid.")?;
                if !target.is_absolute() {
                    return Ok(None);
                }
                if !target
                    .components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
                {
                    return Err("The Git worktree pointer is invalid.".into());
                }
                let worktrees_dir = target
                    .parent()
                    .ok_or("The Git worktree pointer is invalid.")?;
                if worktrees_dir.file_name() != Some(std::ffi::OsStr::new("worktrees")) {
                    return Err(
                        "This worktree uses Git metadata outside the selected repository boundary."
                            .into(),
                    );
                }
                let common_dir = worktrees_dir
                    .parent()
                    .ok_or("The Git worktree pointer is invalid.")?
                    .to_owned();
                if common_dir.file_name() != Some(std::ffi::OsStr::new(".git")) {
                    return Ok(None);
                }
                let git_dir_handle = open_absolute_directory(&target)
                    .map_err(|_| "The Git worktree metadata cannot be opened safely.")?;
                let common_handle = open_absolute_directory(&common_dir)
                    .map_err(|_| "The shared Git metadata cannot be opened safely.")?;
                let backlink = read_child_limited(
                    &git_dir_handle,
                    "gitdir",
                    4096,
                    "The Git worktree backlink is invalid.",
                )?;
                if backlink != format!("{}\n", root.join(".git").display()) {
                    return Err(
                        "The shared Git metadata is not registered to this project folder.".into(),
                    );
                }
                let common_link = read_child_limited(
                    &git_dir_handle,
                    "commondir",
                    128,
                    "The Git common-directory link is invalid.",
                )?;
                if common_link.trim() != "../.." {
                    return Err(
                        "This worktree uses Git metadata outside the selected repository boundary."
                            .into(),
                    );
                }
                (target, common_dir, common_handle)
            } else {
                return Ok(None);
            };
        for path in [
            "objects",
            "refs",
            "objects/info",
            "objects/pack",
            "commondir",
            "objects/info/alternates",
            "objects/info/http-alternates",
        ] {
            let metadata =
                crate::project_files::open_project_entry(&metadata_root, Path::new(path))
                    .and_then(|entry| entry.metadata());
            match metadata {
                Ok(metadata)
                    if metadata.is_dir()
                        && matches!(path, "objects" | "refs" | "objects/info" | "objects/pack") => {
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err("The checkout uses Git metadata outside the project.".into()),
            }
        }
        let git = find_git(root).ok_or("Git is not available on this computer.")?;
        let mut repo = Self {
            directory,
            root: root.to_owned(),
            git_dir,
            common_dir,
            git,
            deadline: Instant::now() + Duration::from_secs(8),
            disabled_filters: Vec::new(),
        };
        // A pinned GIT_WORK_TREE overrides Git's normal bare-repository discovery.
        let (has_bare_setting, bare) =
            repo.run(["config", "--type=bool", "--get", "core.bare"], None)?;
        if has_bare_setting && without_line_ending(&bare) == "true" {
            return Err("The selected repository has no working tree.".into());
        }
        let actual = repo.required(["rev-parse", "--show-toplevel"])?;
        if without_line_ending(&actual) != repo.root.to_str().unwrap_or_default() {
            return Err("The Git checkout does not match the project folder.".into());
        }

        // Diff and status can consult worktree conversion filters even with external diff
        // drivers disabled. Drop repository-provided filters before inspecting worktree files.
        let (found, keys) = repo.run(
            [
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(clean|smudge|process|required)$",
            ],
            None,
        )?;
        if found {
            let names: BTreeSet<_> = keys
                .split_terminator('\0')
                .filter_map(|key| {
                    key.strip_prefix("filter.")?
                        .rsplit_once('.')
                        .map(|(name, _)| name)
                })
                .collect();
            if names.len() > 64
                || names
                    .iter()
                    .any(|name| name.len() > 128 || name.contains('='))
            {
                return Err("The checkout has too many or unsupported Git filters.".into());
            }
            for name in names {
                repo.disabled_filters.extend([
                    format!("filter.{name}.clean="),
                    format!("filter.{name}.smudge="),
                    format!("filter.{name}.process="),
                    format!("filter.{name}.required=false"),
                ]);
            }
        }
        Ok(Some(repo))
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.git);
        let directory = self.directory.as_raw_fd();
        // SAFETY: The descriptor outlives spawn. fchdir is async-signal-safe and pins Git to
        // the directory checked by the caller even if a pathname is replaced before launch.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(directory) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command
            .args(["--no-pager", "--no-optional-locks", "--literal-pathspecs"])
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.quotePath=false",
                "-c",
                "diff.color=false",
                // Git diff can refresh the real index even with optional locks disabled.
                "-c",
                "diff.autoRefreshIndex=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ])
            .args(
                self.disabled_filters
                    .iter()
                    .flat_map(|config| ["-c", config]),
            )
            .env_clear()
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_PROTOCOL_FROM_USER", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.root.parent().unwrap_or(&self.root),
            )
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_COMMON_DIR", &self.common_dir)
            .env("GIT_WORK_TREE", &self.root);
        command.process_group(0);
        command
    }

    fn execute(
        &self,
        mut command: Command,
        stdin: Option<&[u8]>,
        capture_stderr: bool,
    ) -> Result<GitOutput, String> {
        if Instant::now() >= self.deadline {
            return Err("Git did not finish in time.".into());
        }
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(if capture_stderr {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = command
            .spawn()
            .map_err(|_| "Git could not be started.".to_owned())?;
        if let Some(input) = stdin
            && let Some(mut stream) = child.stdin.take()
            && stream.write_all(input).is_err()
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Git could not read its input.".into());
        }
        let mut stdout = child.stdout.take().expect("Git stdout is piped");
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .by_ref()
                .take((MAX_OUTPUT + 1) as u64)
                .read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        });
        let error_reader = child.stderr.take().map(|mut stderr| {
            thread::spawn(move || {
                // Only classify a bounded fragment. Drain the remainder so writing diagnostics
                // cannot interrupt an otherwise successful Git mutation.
                let mut first = Vec::new();
                let _ = stderr.by_ref().take(64 * 1024).read_to_end(&mut first);
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
                String::from_utf8_lossy(&first).into_owned()
            })
        });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if Instant::now() < self.deadline => {
                    thread::sleep(Duration::from_millis(5))
                }
                _ => {
                    // The worktree checkout can start Git child processes. Stop its own group.
                    if let Ok(pid) = i32::try_from(child.id()) {
                        // SAFETY: this PID is still reserved to our unreaped child.
                        unsafe { libc::kill(-pid, libc::SIGKILL) };
                    }
                    let _ = child.wait();
                    break Err("Git did not finish in time.".to_owned());
                }
            }
        };
        let bytes = reader
            .join()
            .map_err(|_| "Git output was interrupted.")?
            .map_err(|_| "Git output could not be read.")?;
        if bytes.len() > MAX_OUTPUT {
            return Err("This Git result exceeds the size limit.".into());
        }
        let status = status?;
        let stderr = error_reader
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        Ok(GitOutput {
            status,
            stdout: String::from_utf8_lossy(&bytes).into_owned(),
            stderr,
        })
    }

    fn run<I, S>(&self, args: I, stdin: Option<&[u8]>) -> Result<(bool, String), String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = self.command();
        command.args(args);
        let GitOutput {
            status,
            stdout,
            stderr: _,
        } = self.execute(command, stdin, false)?;
        // Git uses exit 1 for no-match queries and for --no-index when two files differ.
        if !status.success() && status.code() != Some(1) {
            return Err("Git could not inspect this checkout.".into());
        }
        Ok((status.success(), stdout))
    }

    fn required<I, S>(&self, args: I) -> Result<String, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let (ok, output) = self.run(args, None)?;
        ok.then_some(output)
            .ok_or_else(|| "Git could not inspect this checkout.".into())
    }

    fn revision(&self, name: &str) -> Result<Option<String>, String> {
        if name.is_empty() || name.len() > 512 || name.starts_with('-') || name.contains('\0') {
            return Err("Invalid Git reference.".into());
        }
        let (found, output) = self.run(
            [
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ],
            None,
        )?;
        Ok(found.then(|| output.trim().to_owned()))
    }

    fn default_ref(&self, status: &Worktree) -> Result<Option<String>, String> {
        let name = self.required([
            "for-each-ref",
            "--format=%(symref:short)",
            "refs/remotes/origin/HEAD",
        ])?;
        if !name.trim().is_empty() {
            return Ok(Some(name.trim().to_owned()));
        }
        for name in ["main", "master", "trunk"] {
            if status.branch.as_deref() == Some(name)
                || self.revision(&format!("refs/heads/{name}"))?.is_some()
            {
                return Ok(Some(name.into()));
            }
        }
        Ok(status.branch.clone())
    }

    fn merge_base(&self, head: &str, reference: &str) -> Result<Option<String>, String> {
        let Some(base) = self.revision(reference)? else {
            return Err("The comparison branch no longer exists.".into());
        };
        let (found, sha) = self.run(["merge-base", head, &base], None)?;
        if !found {
            return Err("The comparison branch has no common ancestor with this checkout.".into());
        }
        Ok(Some(sha.trim().to_owned()))
    }

    fn worktree(&self) -> Result<Worktree, String> {
        let output = self.required([
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ])?;
        let mut fields = output.split_terminator('\0');
        let mut status = Worktree::default();
        while let Some(field) = fields.next() {
            if let Some(branch) = field.strip_prefix("# branch.head ") {
                if branch != "(detached)" {
                    status.branch = Some(branch.to_owned());
                }
            } else if field.starts_with("# branch.upstream ") {
                status.upstream = true;
            } else if let Some(divergence) = field.strip_prefix("# branch.ab ") {
                if let Some((ahead, behind)) = divergence.split_once(' ') {
                    status.ahead = ahead.trim_start_matches('+').parse().unwrap_or(0);
                    status.behind = behind.trim_start_matches('-').parse().unwrap_or(0);
                }
            } else if let Some(path) = field.strip_prefix("? ") {
                status.dirty = true;
                if check_path(path).is_ok() {
                    status.untracked.push(path.to_owned());
                }
            } else if field.starts_with("2 ") {
                status.dirty = true;
                fields.next(); // original path of a rename, which can itself begin with "# " or "? "
            } else if field.starts_with("1 ") || field.starts_with("u ") {
                status.dirty = true;
            }
        }
        Ok(status)
    }

    fn has_origin(&self) -> Result<bool, String> {
        Ok(self
            .required(["remote"])?
            .lines()
            .any(|name| name == "origin"))
    }

    fn repository_remotes(&self, identity: Option<CheckoutIdentity>) -> Result<Value, String> {
        #[cfg(any(feature = "desktop", feature = "electron"))]
        if let Some(expected) = identity {
            self.verify_identity(&expected)?;
        }
        #[cfg(not(any(feature = "desktop", feature = "electron")))]
        if identity.is_some() {
            return Err("The worktree identity cannot be checked.".into());
        }
        let names = self.required(["remote"])?;
        let mut remotes = Vec::new();
        for name in names.lines().filter(|name| !name.starts_with('-')).take(32) {
            let urls = self.required(["remote", "get-url", "--all", "--", name])?;
            remotes.extend(
                urls.lines()
                    .take(8)
                    .filter_map(public_remote_url)
                    .map(|url| json!({ "name": name, "url": url })),
            );
        }
        Ok(json!({ "remotes": remotes }))
    }

    fn status(&self) -> Result<Value, String> {
        let status = self.worktree()?;
        let head = self.revision("HEAD")?;
        let untracked = self.untracked(&status, None);
        let (files, _) = self.changed_files(head.as_deref(), None, false, &[], untracked)?;
        let default = self.default_ref(&status)?;
        let is_default = default
            .as_deref()
            .zip(status.branch.as_deref())
            .is_some_and(|(default, current)| {
                default == current || default.strip_prefix("origin/") == Some(current)
            });
        let remotes = self.required(["remote"])?;
        #[cfg(any(feature = "desktop", feature = "electron"))]
        let has_push_remote = mutations::has_push_remote(self, status.branch.as_deref(), &remotes);
        #[cfg(not(any(feature = "desktop", feature = "electron")))]
        let has_push_remote = false;
        Ok(json!({
            "isRepo": true, "hasPrimaryRemote": remotes.lines().any(|name| name == "origin"),
            "hasPushRemote": has_push_remote, "isDefaultRef": is_default,
            "refName": status.branch, "hasWorkingTreeChanges": status.dirty,
            "workingTree": {
                "rootPath": self.root, "files": files.iter().map(|file| {
                    let mut entry = json!({ "path": file.path, "insertions": file.additions, "deletions": file.deletions });
                    if let Some(previous) = &file.previous_path {
                        entry["previousPath"] = json!(previous);
                    }
                    entry
                }).collect::<Vec<_>>(),
                "insertions": files.iter().map(|file| file.additions).sum::<u64>(),
                "deletions": files.iter().map(|file| file.deletions).sum::<u64>()
            },
            "hasUpstream": status.upstream, "aheadCount": status.ahead, "behindCount": status.behind, "pr": null
        }))
    }

    fn refs(
        &self,
        query: Option<&str>,
        cursor: usize,
        limit: usize,
        kind: Option<RefKind>,
    ) -> Result<Value, String> {
        let status = self.worktree()?;
        let default = self.default_ref(&status)?;
        let worktrees = self.checkout_paths()?;
        let refs = self.required([
            "for-each-ref",
            "--format=%(refname)%00%(upstream)%00%(symref)",
            "refs/heads",
            "refs/remotes",
        ])?;
        let pattern = query.unwrap_or_default().to_lowercase();
        let mut parsed = Vec::new();
        for line in refs.lines() {
            let fields: Vec<_> = line.split('\0').collect();
            let [name, upstream, symbolic] = fields.as_slice() else {
                continue;
            };
            if !symbolic.is_empty() {
                continue;
            }
            let (name, remote) = if let Some(local) = name.strip_prefix("refs/heads/") {
                (local, false)
            } else if let Some(remote) = name.strip_prefix("refs/remotes/") {
                (remote, true)
            } else {
                continue;
            };
            if name.trim().is_empty()
                || !name.to_lowercase().contains(&pattern)
                || (kind == Some(RefKind::Local) && remote)
                || (kind == Some(RefKind::Remote) && !remote)
            {
                continue;
            }
            let current = !remote && status.branch.as_deref() == Some(name);
            let mut item = json!({
                "name": name, "isRemote": remote, "current": current, "isDefault": default.as_deref() == Some(name),
                "worktreePath": if current { self.root.to_str() } else if remote { None } else {
                    worktrees.iter().find(|tree| tree.branch.as_deref() == Some(name)).map(|tree| tree.path.as_str())
                }
            });
            if remote && let Some((remote_name, _)) = name.split_once('/') {
                item["remoteName"] = json!(remote_name);
            }
            if !upstream.is_empty() {
                item["upstreamRef"] = json!(upstream);
            }
            parsed.push(item);
        }
        let limit = limit.clamp(1, 200);
        let next = cursor.saturating_add(limit);
        Ok(json!({
            "isRepo": true, "isAtRepositoryRoot": true, "hasPrimaryRemote": self.has_origin()?,
            "nextCursor": (next < parsed.len()).then_some(next), "totalCount": parsed.len(),
            "refs": parsed.iter().skip(cursor).take(limit).collect::<Vec<_>>()
        }))
    }

    fn checkout_paths(&self) -> Result<Vec<CheckoutPath>, String> {
        let output = self.required(["worktree", "list", "--porcelain", "-z"])?;
        Ok(output
            .split("\0\0")
            .filter_map(|record| {
                let mut fields = record.split_terminator('\0');
                let path = fields.next()?.strip_prefix("worktree ")?;
                if !Path::new(path).is_absolute() || path.contains(['\r', '\n']) {
                    return None;
                }
                let mut branch = None;
                #[cfg(any(feature = "desktop", feature = "electron"))]
                let mut head = None;
                for field in fields {
                    if field.starts_with("prunable")
                        || matches!(field, "bare" | "locked initializing")
                    {
                        return None;
                    }
                    if let Some(name) = field.strip_prefix("branch refs/heads/") {
                        branch = Some(name.to_owned());
                    }
                    #[cfg(any(feature = "desktop", feature = "electron"))]
                    if let Some(commit) = field.strip_prefix("HEAD ") {
                        head = Some(commit.to_owned());
                    }
                }
                Some(CheckoutPath {
                    path: path.to_owned(),
                    branch,
                    #[cfg(any(feature = "desktop", feature = "electron"))]
                    head,
                })
            })
            .collect())
    }

    fn commits(&self, base_ref: Option<&str>) -> Result<Value, String> {
        let status = self.worktree()?;
        let Some(head) = self.revision("HEAD")? else {
            return Ok(json!({ "commits": [], "truncated": false }));
        };
        let default = self.default_ref(&status)?;
        let comparison = base_ref.or(default.as_deref());
        let base = comparison
            .map(|name| self.merge_base(&head, name))
            .transpose()?
            .flatten();
        let range = match base {
            Some(base) => format!("{base}..{head}"),
            None => head,
        };
        let limit = format!("--max-count={}", MAX_COMMITS + 1);
        let output = self.required(["log", &limit, "--format=%H%x00%s%x00%cI", &range, "--"])?;
        let commits: Vec<_> = output.lines().filter_map(|line| {
            let mut fields = line.splitn(3, '\0');
            Some(json!({ "sha": fields.next()?, "subject": fields.next()?, "committedAt": fields.next()? }))
        }).collect();
        Ok(
            json!({ "commits": commits.iter().take(MAX_COMMITS).collect::<Vec<_>>(), "truncated": commits.len() > MAX_COMMITS }),
        )
    }

    fn untracked<'a>(&self, status: &'a Worktree, file: Option<&DiffFile>) -> Vec<&'a str> {
        status
            .untracked
            .iter()
            .map(String::as_str)
            .filter(|path| file.is_none_or(|file| file.path == *path))
            .take(MAX_CHANGED_FILES + 1)
            .collect()
    }

    fn empty_tree(&self) -> Result<String, String> {
        let (ok, sha) = self.run(["hash-object", "-t", "tree", "--stdin"], Some(b""))?;
        ok.then(|| sha.trim().to_owned())
            .ok_or_else(|| "Git could not read the empty tree.".into())
    }

    fn diff_args<'a>(
        &self,
        base: Option<&'a str>,
        head: Option<&'a str>,
        ignore_space: bool,
    ) -> Result<Vec<String>, String> {
        let mut args = vec!["diff".to_owned()];
        args.extend(
            [
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                "--find-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        if ignore_space {
            args.push("--ignore-all-space".into());
        }
        match (base, head) {
            (Some(base), Some(head)) => args.extend([base.to_owned(), head.to_owned()]),
            (Some(base), None) => args.push(base.to_owned()),
            (None, Some(head)) => args.extend([self.empty_tree()?, head.to_owned()]),
            (None, None) => args.push(self.empty_tree()?),
        }
        Ok(args)
    }

    fn changed_files(
        &self,
        base: Option<&str>,
        head: Option<&str>,
        ignore_space: bool,
        paths: &[&str],
        untracked: Vec<&str>,
    ) -> Result<(Vec<ChangedFile>, bool), String> {
        let args = self.diff_args(base, head, ignore_space)?;
        let read = |flags: &[&str]| {
            self.required(
                args.iter()
                    .map(String::as_str)
                    .chain(flags.iter().copied())
                    .chain(["--"])
                    .chain(paths.iter().copied()),
            )
        };
        let mut by_path = parse_numstat(&read(&["--numstat", "-z"])?);
        let kinds = read(&["--name-status", "-z"])?;
        let mut fields = kinds.split_terminator('\0');
        while let Some(kind) = fields.next() {
            let Some(path) = fields.next() else {
                break;
            };
            let path = if kind.starts_with('R') || kind.starts_with('C') {
                let Some(path) = fields.next() else {
                    break;
                };
                path
            } else {
                path
            };
            if let Some(file) = by_path.get_mut(path) {
                file.change_type = match kind.as_bytes().first() {
                    Some(b'A') => "new",
                    Some(b'D') => "deleted",
                    Some(b'R') if kind == "R100" => "rename-pure",
                    Some(b'R') => "rename-changed",
                    _ => "change",
                };
            }
        }
        let truncated = by_path.len() + untracked.len() > MAX_CHANGED_FILES;
        for path in untracked.into_iter().take(MAX_CHANGED_FILES) {
            if by_path.len() >= MAX_CHANGED_FILES {
                break;
            }
            let additions = self
                .text_file(path)
                .ok()
                .map_or(0, |text| text.lines().count() as u64);
            by_path.entry(path.into()).or_insert_with(|| ChangedFile {
                path: path.into(),
                change_type: "new",
                additions,
                ..Default::default()
            });
        }
        Ok((
            by_path.into_values().take(MAX_CHANGED_FILES).collect(),
            truncated,
        ))
    }

    fn patch(
        &self,
        base: Option<&str>,
        head: Option<&str>,
        ignore_space: bool,
        paths: &[&str],
        untracked: &[&str],
    ) -> Result<(String, bool), String> {
        let mut patch = self.required(
            self.diff_args(base, head, ignore_space)?
                .iter()
                .map(String::as_str)
                .chain(["--patch", "--"])
                .chain(paths.iter().copied()),
        )?;
        for path in untracked {
            if patch.len() > MAX_OUTPUT / 2 {
                return Ok((patch, true));
            }
            // --no-index shows an untracked text file with /dev/null as the left side.
            // Supply bytes only from a scoped regular file, generating the standard new-file hunk.
            if let Ok(text) = self.text_file(path) {
                patch.push_str(&new_file_patch(path, &text));
            }
        }
        Ok((patch, false))
    }

    fn preview(&self, options: Preview<'_>) -> Result<Value, String> {
        let status = self.worktree()?;
        let head = self.revision("HEAD")?;
        let default = self.default_ref(&status)?;
        let mut sources = Vec::new();
        let mut incomplete = false;
        let kinds = if let Some(file) = options.file {
            vec![file.source_kind]
        } else if options.commit_sha.is_some() {
            vec![DiffKind::Commit]
        } else if let Some(kind) = options.source_kind {
            vec![kind]
        } else {
            vec![DiffKind::WorkingTree, DiffKind::BranchRange]
        };
        for kind in kinds {
            let mut subject = None;
            let (base, commit, label_base, label_head, title, id) = match kind {
                DiffKind::WorkingTree => (
                    head.clone(),
                    None,
                    head.as_ref().map(|_| "HEAD".to_owned()),
                    None,
                    "Uncommitted".to_owned(),
                    "working-tree".to_owned(),
                ),
                DiffKind::BranchRange => {
                    let label_base = options
                        .base_ref
                        .map(str::to_owned)
                        .or_else(|| default.clone());
                    let base = label_base
                        .as_deref()
                        .zip(head.as_deref())
                        .map(|(reference, head)| self.merge_base(head, reference))
                        .transpose()?
                        .flatten();
                    let title = label_base
                        .as_ref()
                        .map_or_else(|| "Changes".into(), |base| format!("Changes vs {base}"));
                    (
                        base,
                        None,
                        label_base,
                        status.branch.clone().or_else(|| head.clone()),
                        title,
                        "branch-range".into(),
                    )
                }
                DiffKind::Commit => {
                    let commit = self
                        .revision(options.commit_sha.ok_or("A commit is required.")?)?
                        .ok_or("This commit no longer exists.")?;
                    let parent = self.revision(&format!("{commit}^"))?;
                    let summary =
                        self.required(["show", "--no-patch", "--format=%s", &commit, "--"])?;
                    subject = (!summary.trim().is_empty()).then(|| summary.trim().to_owned());
                    (
                        parent.clone(),
                        Some(commit.clone()),
                        parent,
                        Some(commit.clone()),
                        format!("Commit {}", &commit[..7]),
                        commit,
                    )
                }
            };
            let mut paths = Vec::new();
            if let Some(file) = options.file {
                check_path(&file.path)?;
                paths.push(file.path.as_str());
                if let Some(previous) = &file.previous_path {
                    check_path(previous)?;
                    paths.push(previous);
                }
            }
            let untracked = if kind != DiffKind::Commit && !options.tracked_only {
                self.untracked(&status, options.file)
            } else {
                Vec::new()
            };
            let deferred = options.metadata_only && options.file.is_none();
            let (files, truncated) = self.changed_files(
                base.as_deref(),
                commit.as_deref(),
                options.ignore_whitespace,
                &paths,
                untracked.clone(),
            )?;
            let (patch, patch_truncated) = if deferred {
                (String::new(), false)
            } else {
                self.patch(
                    base.as_deref(),
                    commit.as_deref(),
                    options.ignore_whitespace,
                    &paths,
                    &untracked,
                )?
            };
            let mut hasher = DefaultHasher::new();
            base.hash(&mut hasher);
            commit.hash(&mut hasher);
            options.ignore_whitespace.hash(&mut hasher);
            files.hash(&mut hasher);
            patch.hash(&mut hasher);
            for file in &files {
                if let Ok(metadata) = check_path(&file.path).and_then(|path| {
                    crate::project_files::open_project_entry(&self.directory, path)
                        .and_then(|entry| entry.metadata())
                        .map_err(|error| error.to_string())
                }) {
                    metadata.modified().ok().hash(&mut hasher);
                    metadata.len().hash(&mut hasher);
                }
            }
            incomplete |= truncated;
            let mut source = json!({
                "kind": match kind { DiffKind::WorkingTree => "working-tree", DiffKind::BranchRange => "branch-range", DiffKind::Commit => "commit" },
                "id": id, "title": title, "baseRef": label_base, "headRef": label_head,
                "diff": patch, "diffHash": format!("{:016x}", hasher.finish()), "truncated": truncated || patch_truncated,
                "patchesDeferred": deferred, "files": files.iter().map(ChangedFile::wire).collect::<Vec<_>>()
            });
            if let Some(subject) = subject {
                source["commitSubject"] = json!(subject);
            }
            sources.push(source);
        }
        Ok(json!({ "cwd": self.root, "sources": sources, "incomplete": incomplete }))
    }

    fn object_text(&self, commit: &str, path: &str) -> Result<String, String> {
        let selector = format!("{commit}:{path}");
        let size = self.required(["cat-file", "-s", &selector])?;
        if size.trim().parse::<usize>().unwrap_or(usize::MAX) > MAX_FILE_BYTES {
            return Err("This file is too large to expand.".into());
        }
        let text = self.required(["cat-file", "blob", &selector])?;
        if text.contains('\0') || text.contains(char::REPLACEMENT_CHARACTER) {
            return Err("This file cannot be expanded as text.".into());
        }
        Ok(text)
    }

    fn text_file(&self, path: &str) -> Result<String, String> {
        let relative = check_path(path)?;
        let mut file = crate::project_files::open_project_file(&self.directory, relative)
            .map_err(|_| "This file cannot be opened safely.")?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "This file could not be read.")?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err("This file is too large to expand.".into());
        }
        if bytes.contains(&0) {
            return Err("This file cannot be expanded as text.".into());
        }
        String::from_utf8(bytes).map_err(|_| "This file cannot be expanded as text.".into())
    }

    fn file_contents(
        &self,
        kind: DiffKind,
        change: ChangeType,
        base_ref: Option<&str>,
        head_ref: Option<&str>,
        old_path: &str,
        new_path: &str,
    ) -> Result<Value, String> {
        check_path(old_path)?;
        check_path(new_path)?;
        let head = self.revision(head_ref.unwrap_or("HEAD"))?;
        let base = match (kind, base_ref, head.as_deref()) {
            (DiffKind::BranchRange, Some(base), Some(head)) => self.merge_base(head, base)?,
            (_, Some(base), _) => self.revision(base)?,
            _ => None,
        };
        let old = match (change, base) {
            (ChangeType::New, _) | (_, None) => String::new(),
            (_, Some(base)) => self.object_text(&base, old_path)?,
        };
        let new = match (kind, change, head) {
            (_, ChangeType::Deleted, _) => String::new(),
            (DiffKind::Commit, _, Some(head)) => self.object_text(&head, new_path)?,
            (DiffKind::Commit, _, None) => return Err("This commit no longer exists.".into()),
            _ => self.text_file(new_path)?,
        };
        Ok(json!({ "oldContents": old, "newContents": new }))
    }
}

pub(crate) fn find_git(root: &Path) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::env::split_paths(&path);
    #[cfg(target_os = "macos")]
    let paths = paths.chain(
        ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
            .into_iter()
            .map(PathBuf::from),
    );
    paths
        .filter(|path| path.is_absolute())
        .filter_map(|path| path.join("git").canonicalize().ok())
        .find(|git| {
            if !git.is_file() || git.starts_with(root) {
                return false;
            }
            // macOS ships a launcher here that opens the Command Line Tools
            // installation prompt if no active developer directory is configured.
            !cfg!(target_os = "macos")
                || git != Path::new("/usr/bin/git")
                || Command::new("/usr/bin/xcode-select")
                    .arg("-p")
                    .current_dir("/")
                    .env_clear()
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
        })
}

fn read_limited(file: File, maximum: usize, failure: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    file.take((maximum + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| failure.to_owned())?;
    if bytes.len() > maximum {
        return Err(failure.to_owned());
    }
    String::from_utf8(bytes).map_err(|_| failure.to_owned())
}

fn read_child_limited(
    directory: &File,
    name: &str,
    maximum: usize,
    failure: &str,
) -> Result<String, String> {
    let name = std::ffi::CString::new(name).map_err(|_| failure.to_owned())?;
    // SAFETY: directory is a live directory descriptor and name is one validated component.
    let descriptor = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if descriptor < 0 {
        return Err(failure.to_owned());
    }
    // SAFETY: openat returned a new descriptor and no other owner exists.
    let file = unsafe { File::from_raw_fd(descriptor) };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(failure.to_owned());
    }
    read_limited(file, maximum, failure)
}

fn open_absolute_directory(path: &Path) -> Result<File, std::io::Error> {
    if !path.is_absolute() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    let mut directory = File::open("/")?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            if matches!(component, Component::RootDir) {
                continue;
            }
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        let name = std::ffi::CString::new(name.as_encoded_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        // SAFETY: directory is a live directory descriptor; each component is opened without
        // following symlinks, and the next step is relative to that pinned descriptor.
        let descriptor = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if descriptor < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: openat returned a new descriptor and no other owner exists.
        directory = unsafe { File::from_raw_fd(descriptor) };
    }
    Ok(directory)
}

fn without_line_ending(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

fn check_path(path: &str) -> Result<&Path, String> {
    let relative = Path::new(path);
    if path.is_empty()
        || path.len() > 4096
        || path.contains(['\\', '\0', '\u{fffd}'])
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(name) if name != ".git"))
    {
        return Err("The file path is outside the Git project.".into());
    }
    Ok(relative)
}

fn parse_numstat(output: &str) -> BTreeMap<String, ChangedFile> {
    let mut files = BTreeMap::new();
    let mut fields = output.split_terminator('\0');
    while let Some(field) = fields.next() {
        let mut columns = field.splitn(3, '\t');
        let (Some(additions), Some(deletions), Some(path)) =
            (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        let (path, previous_path) = if path.is_empty() {
            let (Some(old), Some(new)) = (fields.next(), fields.next()) else {
                break;
            };
            (new, Some(old.to_owned()))
        } else {
            (path, None)
        };
        if check_path(path).is_err()
            || previous_path
                .as_deref()
                .is_some_and(|path| check_path(path).is_err())
        {
            continue;
        }
        files.insert(
            path.to_owned(),
            ChangedFile {
                path: path.to_owned(),
                previous_path,
                change_type: "change",
                additions: additions.parse().unwrap_or(0),
                deletions: deletions.parse().unwrap_or(0),
            },
        );
    }
    files
}

fn new_file_patch(path: &str, text: &str) -> String {
    fn patch_path(prefix: char, path: &str) -> String {
        use std::fmt::Write as _;

        let full = format!("{prefix}/{path}");
        if !full
            .chars()
            .any(|character| character.is_ascii_control() || matches!(character, '"' | '\\'))
        {
            return full;
        }

        let mut quoted = String::with_capacity(full.len() + 2);
        quoted.push('"');
        for character in full.chars() {
            match character {
                '\x07' => quoted.push_str("\\a"),
                '\x08' => quoted.push_str("\\b"),
                '\t' => quoted.push_str("\\t"),
                '\n' => quoted.push_str("\\n"),
                '\x0b' => quoted.push_str("\\v"),
                '\x0c' => quoted.push_str("\\f"),
                '\r' => quoted.push_str("\\r"),
                '"' => quoted.push_str("\\\""),
                '\\' => quoted.push_str("\\\\"),
                character if character.is_ascii_control() => {
                    write!(quoted, "\\{:03o}", character as u32)
                        .expect("formatting into a String cannot fail");
                }
                character => quoted.push(character),
            }
        }
        quoted.push('"');
        quoted
    }
    let a = patch_path('a', path);
    let b = patch_path('b', path);
    let mut patch = format!("diff --git {a} {b}\nnew file mode 100644\n");
    if text.is_empty() {
        return patch;
    }
    let count = text.split_terminator('\n').count();
    patch.push_str(&format!("--- /dev/null\n+++ {b}\n@@ -0,0 +1,{count} @@\n"));
    for line in text.split_terminator('\n') {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    if !text.ends_with('\n') {
        patch.push_str("\\ No newline at end of file\n");
    }
    patch
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Checkout(PathBuf);

    impl Checkout {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "hoh-git-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }

        fn git(&self, args: &[&str]) -> String {
            let output = Command::new("/usr/bin/git")
                .current_dir(&self.0)
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", self.0.join(".fixture-gitconfig"))
                .args([
                    "-c",
                    "user.email=fixture@localhost",
                    "-c",
                    "user.name=HoH Fixture",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=.git/fixture-hooks",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        }

        fn init(&self) {
            self.git(&["init", "--template=", "-b", "main"]);
            fs::write(self.0.join("tracked.txt"), "first\n").unwrap();
            self.git(&["add", "tracked.txt"]);
            self.git(&["commit", "-m", "Initial"]);
        }

        fn read(&self, input: Value) -> Result<Value, String> {
            query(
                File::open(&self.0).unwrap(),
                &self.0,
                serde_json::from_value(input).unwrap(),
            )
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    #[test]
    fn repository_remotes_are_read_locally_and_scrubbed_for_pull_request_links() {
        let project = Checkout::new();
        project.init();
        project.git(&[
            "remote",
            "add",
            "origin",
            "https://fixture:synthetic-token@github.com/example/project.git?token=synthetic-query#fragment",
        ]);
        project.git(&[
            "remote",
            "add",
            "review",
            "git@gitlab.example.invalid:team/group/project.git",
        ]);
        project.git(&["remote", "add", "local", "/tmp/private/repository.git"]);
        let actual = project.read(json!({"action":"repositoryRemotes"})).unwrap();
        assert_eq!(
            actual["remotes"],
            json!([
                { "name": "origin", "url": "https://github.com/example/project.git" },
                { "name": "review", "url": "ssh://gitlab.example.invalid/team/group/project.git" },
            ])
        );
        let replaced = project.read(json!({
            "action":"repositoryRemotes", "identity": {"repositoryId":"1:2","checkoutId":"1:3"},
        }));
        assert!(
            replaced
                .unwrap_err()
                .contains("worktree folder or repository has changed")
        );
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    #[test]
    fn git_write_commits_selected_files_and_switches_only_the_verified_checkout() {
        let project = Checkout::new();
        let linked = Checkout::new();
        let home = Checkout::new();
        project.init();
        fs::write(
            home.0.join(".gitconfig"),
            "[user]\nname = Atelier Test\nemail = test@example.invalid\n",
        )
        .unwrap();
        project.git(&["worktree", "add", "-b", "topic", linked.0.to_str().unwrap()]);
        linked.git(&["branch", "comparison"]);
        fs::write(linked.0.join("chosen.txt"), "selected\n").unwrap();
        fs::write(linked.0.join("other.txt"), "already staged\n").unwrap();
        linked.git(&["add", "--", "other.txt"]);

        let expected = checkout_worktree(
            File::open(&project.0).unwrap(),
            &project.0,
            &home.0,
            WorktreeRequest::Reuse {
                worktree_path: linked.0.to_string_lossy().into(),
                branch: Some("topic".into()),
            },
            &crate::project_files::PrivateDirectory::default(),
        )
        .unwrap();
        let run = |mutation| {
            mutate(
                File::open(&linked.0).unwrap(),
                &linked.0,
                &home.0,
                mutation,
                Some(CheckoutIdentity {
                    repository_id: expected.repository_id.clone(),
                    checkout_id: expected.checkout_id.clone(),
                }),
            )
        };
        let committed = run(GitMutation::Commit {
            message: "Selected work".into(),
            file_paths: Some(vec!["chosen.txt".into()]),
        })
        .unwrap();
        assert_eq!(committed["status"], "created");
        assert_eq!(
            linked
                .git(&["show", "--format=", "--name-only", "HEAD"])
                .trim(),
            "chosen.txt"
        );
        assert_eq!(
            linked.git(&["diff", "--cached", "--name-only"]).trim(),
            "other.txt"
        );
        linked.git(&["mv", "tracked.txt", "renamed.txt"]);
        let status = linked.read(json!({"action":"status"})).unwrap();
        assert!(
            status["workingTree"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["path"] == "renamed.txt" && file["previousPath"] == "tracked.txt")
        );
        let rename = run(GitMutation::Commit {
            message: "Selected rename".into(),
            file_paths: Some(vec!["tracked.txt".into(), "renamed.txt".into()]),
        })
        .unwrap();
        assert_eq!(rename["status"], "created");
        assert!(
            linked
                .git(&["show", "--format=", "--name-status", "HEAD"])
                .contains("R100\ttracked.txt\trenamed.txt")
        );
        assert_eq!(
            linked.git(&["diff", "--cached", "--name-only"]).trim(),
            "other.txt"
        );
        assert_eq!(project.git(&["log", "-1", "--format=%s"]).trim(), "Initial");
        assert_eq!(
            run(GitMutation::SwitchRef {
                ref_name: "comparison".into()
            })
            .unwrap()["refName"],
            "comparison"
        );
        assert_eq!(project.git(&["branch", "--show-current"]).trim(), "main");
        let refused = run(GitMutation::SwitchRef {
            ref_name: "main".into(),
        })
        .unwrap_err();
        assert_eq!(refused.reason, Some("branch_checked_out_in_worktree"));
        let replaced = mutate(
            File::open(&linked.0).unwrap(),
            &linked.0,
            &home.0,
            GitMutation::SwitchRef {
                ref_name: "topic".into(),
            },
            Some(CheckoutIdentity {
                repository_id: expected.repository_id,
                checkout_id: "1:2".into(),
            }),
        );
        assert!(replaced.unwrap_err().message.contains("has changed"));
        assert_eq!(
            linked.git(&["branch", "--show-current"]).trim(),
            "comparison"
        );
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    #[test]
    fn git_write_syncs_a_bare_file_remote_and_preserves_a_diverged_checkout() {
        let project = Checkout::new();
        let remote = Checkout::new();
        let peer = Checkout::new();
        let home = Checkout::new();
        project.init();
        remote.git(&["init", "--template=", "--bare", "-b", "main"]);
        project.git(&["remote", "add", "upstream", remote.0.to_str().unwrap()]);
        let run = |mutation| {
            mutate(
                File::open(&project.0).unwrap(),
                &project.0,
                &home.0,
                mutation,
                None,
            )
        };

        let status = project.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasPrimaryRemote"], false);
        assert_eq!(status["hasPushRemote"], true);
        let initial = run(GitMutation::Push).unwrap();
        assert_eq!(initial["status"], "pushed");
        assert_eq!(initial["setUpstream"], true);
        assert_eq!(initial["upstreamBranch"], "upstream/main");
        assert_eq!(
            run(GitMutation::Push).unwrap()["status"],
            "skipped_up_to_date"
        );
        peer.git(&["clone", "--no-tags", remote.0.to_str().unwrap(), "."]);
        fs::write(peer.0.join("tracked.txt"), "from the remote\n").unwrap();
        peer.git(&["commit", "-am", "Remote update"]);
        peer.git(&["push", "origin", "HEAD"]);
        assert_eq!(run(GitMutation::Pull).unwrap()["status"], "pulled");
        assert_eq!(
            fs::read_to_string(project.0.join("tracked.txt")).unwrap(),
            "from the remote\n"
        );

        fs::write(project.0.join("tracked.txt"), "local branch changes\n").unwrap();
        project.git(&["commit", "-am", "Local update"]);
        fs::write(peer.0.join("tracked.txt"), "another remote version\n").unwrap();
        peer.git(&["commit", "-am", "Second remote update"]);
        peer.git(&["push", "origin", "HEAD"]);
        let push = run(GitMutation::Push).unwrap_err();
        assert_eq!(push.reason, Some("push_rejected_non_fast_forward"));
        let pull = run(GitMutation::Pull).unwrap_err();
        assert!(pull.message.contains("diverged"));
        assert_eq!(
            project.git(&["log", "-1", "--format=%s"]).trim(),
            "Local update"
        );
        assert_eq!(
            fs::read_to_string(project.0.join("tracked.txt")).unwrap(),
            "local branch changes\n"
        );
        assert!(!project.0.join(".git/MERGE_HEAD").exists());
        assert!(project.git(&["stash", "list"]).is_empty());
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    #[test]
    fn removes_only_the_clean_owned_worktree_and_keeps_its_branch() {
        use crate::git_workspace::WorktreeRequest;
        use crate::project_files::PrivateDirectory;

        let project = Checkout::new();
        let home = Checkout::new();
        project.init();
        fs::write(project.0.join(".gitignore"), "*.tmp\n").unwrap();
        project.git(&["add", ".gitignore"]);
        project.git(&["commit", "-m", "Ignore scratch files"]);
        let project_head = project.git(&["rev-parse", "HEAD"]);
        let run = |request| {
            checkout_worktree(
                File::open(&project.0).unwrap(),
                &project.0,
                &home.0,
                request,
                &PrivateDirectory::default(),
            )
        };
        let created = run(WorktreeRequest::Create {
            thread_id: "worktree-owner".into(),
            base_ref: "main".into(),
            branch: None,
        })
        .unwrap();
        let path = Path::new(&created.path);
        let remove = |id: &str, path: &str, checkout_id: &str| {
            run(WorktreeRequest::Remove {
                thread_id: id.into(),
                worktree_path: path.into(),
                identity: CheckoutIdentity {
                    repository_id: created.repository_id.clone(),
                    checkout_id: checkout_id.into(),
                },
            })
        };
        let selected = || remove("worktree-owner", &created.path, &created.checkout_id);
        assert!(remove("another-chat", &created.path, &created.checkout_id).is_err());
        assert!(
            remove(
                "worktree-owner",
                project.0.to_str().unwrap(),
                &created.checkout_id
            )
            .is_err()
        );
        assert!(remove("worktree-owner", &created.path, "1:9").is_err());

        for extra in ["untracked.txt", "ignored.tmp"] {
            fs::write(path.join(extra), "save me\n").unwrap();
            assert!(selected().err().unwrap().contains("extra files"));
            assert_eq!(fs::read_to_string(path.join(extra)).unwrap(), "save me\n");
            fs::remove_file(path.join(extra)).unwrap();
        }
        fs::write(path.join("tracked.txt"), "changed\n").unwrap();
        assert!(selected().err().unwrap().contains("has changes"));
        fs::write(path.join("tracked.txt"), "first\n").unwrap();

        let run_in_worktree = |args: &[&str]| {
            let mut command = vec!["-C", created.path.as_str()];
            command.extend(args);
            project.git(&command);
        };
        run_in_worktree(&["update-index", "--assume-unchanged", "tracked.txt"]);
        assert!(
            selected()
                .err()
                .unwrap()
                .contains("excluded from Git's change checks")
        );
        run_in_worktree(&["update-index", "--no-assume-unchanged", "tracked.txt"]);
        run_in_worktree(&["switch", "--detach"]);
        assert!(selected().err().unwrap().contains("Check out a branch"));
        run_in_worktree(&["switch", created.branch.as_deref().unwrap()]);
        project.git(&["worktree", "lock", "--", &created.path]);
        assert!(selected().err().unwrap().contains("locked"));
        project.git(&["worktree", "unlock", "--", &created.path]);

        let removed = selected().unwrap();
        assert!(!path.exists());
        assert_eq!(removed.checkout_id, created.checkout_id);
        assert_eq!(project.git(&["rev-parse", "HEAD"]), project_head);
        assert_eq!(
            project.git(&["rev-parse", removed.branch.as_deref().unwrap()]),
            project_head
        );
        assert!(
            !project
                .git(&["worktree", "list", "--porcelain"])
                .contains(&created.path)
        );
        assert_eq!(
            fs::read_to_string(project.0.join("tracked.txt")).unwrap(),
            "first\n"
        );
    }

    #[cfg(any(feature = "desktop", feature = "electron"))]
    #[test]
    fn launches_and_reuses_local_worktrees_with_the_selected_commit() {
        use crate::git_workspace::WorktreeRequest;
        use crate::project_files::PrivateDirectory;
        use std::os::unix::fs::PermissionsExt;

        let project = Checkout::new();
        let home = Checkout::new();
        project.init();
        project.git(&["switch", "-c", "topic"]);
        fs::write(project.0.join("tracked.txt"), "from topic\n").unwrap();
        fs::write(project.0.join(".gitattributes"), "*.txt filter=external\n").unwrap();
        project.git(&["add", ".gitattributes", "tracked.txt"]);
        project.git(&["commit", "-m", "Topic"]);
        project.git(&["switch", "main"]);
        let marker = home.0.join("ran-local-program");
        let hooks = project.0.join(".git/test-hooks");
        fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        fs::write(&hook, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        project.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
        project.git(&[
            "config",
            "filter.external.smudge",
            &format!("touch '{}'; cat", marker.display()),
        ]);

        let run = |request| {
            checkout_worktree(
                File::open(&project.0).unwrap(),
                &project.0,
                &home.0,
                request,
                &PrivateDirectory::default(),
            )
        };
        let create = || WorktreeRequest::Create {
            thread_id: "one-draft".into(),
            base_ref: "topic".into(),
            branch: None,
        };
        let attached = run(create()).unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&attached.path).join("tracked.txt")).unwrap(),
            "from topic\n"
        );
        assert!(
            attached
                .branch
                .as_deref()
                .unwrap()
                .starts_with("atelier-chat-")
        );
        assert_eq!(run(create()).unwrap().checkout_id, attached.checkout_id);
        assert!(
            run(WorktreeRequest::Create {
                thread_id: "one-draft".into(),
                base_ref: "main".into(),
                branch: None
            })
            .is_err()
        );
        assert!(!marker.exists());
        assert_eq!(project.git(&["branch", "--show-current"]).trim(), "main");
        assert_eq!(
            fs::read_to_string(project.0.join("tracked.txt")).unwrap(),
            "first\n"
        );

        let existing_branch = run(WorktreeRequest::Create {
            thread_id: "named-draft".into(),
            base_ref: "topic".into(),
            branch: Some("topic".into()),
        })
        .unwrap();
        assert_eq!(existing_branch.branch.as_deref(), Some("topic"));
        let refs = project
            .read(json!({"action":"listRefs","query":"topic"}))
            .unwrap();
        assert_eq!(refs["refs"][0]["worktreePath"], json!(existing_branch.path));
        let reuse = |path, branch| WorktreeRequest::Reuse {
            worktree_path: path,
            branch,
        };
        let reused = run(reuse(existing_branch.path, Some("topic".into()))).unwrap();
        assert_eq!(reused.repository_id, attached.repository_id);
        let parent_head = reused.head.as_deref().unwrap();
        assert_eq!(parent_head, project.git(&["rev-parse", "topic"]).trim());
        fs::write(
            Path::new(&reused.path).join("tracked.txt"),
            "parent draft\n",
        )
        .unwrap();
        let delegated = run(WorktreeRequest::Create {
            thread_id: "delegated-draft".into(),
            base_ref: parent_head.into(),
            branch: None,
        })
        .unwrap();
        assert_ne!(delegated.checkout_id, reused.checkout_id);
        assert_eq!(delegated.head.as_deref(), Some(parent_head));
        assert_eq!(
            fs::read_to_string(Path::new(&delegated.path).join("tracked.txt")).unwrap(),
            "from topic\n"
        );

        let other = Checkout::new();
        other.init();
        assert!(run(reuse(other.0.to_string_lossy().into(), None)).is_err());
        assert!(run(reuse(reused.path, Some("never-selected".into()))).is_err());
        assert!(!marker.exists());
    }

    #[test]
    fn reports_refs_patches_untracked_files_and_file_context() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "topic"]);
        fs::write(checkout.0.join("tracked.txt"), "first\ncommitted\n").unwrap();
        checkout.git(&["commit", "-am", "Topic work"]);
        fs::write(checkout.0.join("tracked.txt"), "first\ncommitted\nplus\n").unwrap();
        fs::write(checkout.0.join("new file.md"), "untracked").unwrap();

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["refName"], "topic");
        assert_eq!(status["hasWorkingTreeChanges"], true);
        assert_eq!(status["workingTree"]["insertions"], 2);
        let refs = checkout
            .read(json!({"action":"listRefs","query":"opi","limit":10}))
            .unwrap();
        assert_eq!(refs["refs"][0]["name"], "topic");
        assert_eq!(refs["totalCount"], 1);
        let commits = checkout.read(json!({"action":"branchCommits"})).unwrap();
        assert_eq!(commits["commits"][0]["subject"], "Topic work");
        let commit = commits["commits"][0]["sha"].as_str().unwrap();
        let committed = checkout
            .read(json!({"action":"diffPreview","commitSha":commit}))
            .unwrap();
        assert!(
            committed["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+committed")
        );

        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"branch-range","metadataOnly":true}))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(source["baseRef"], "main");
        assert_eq!(source["patchesDeferred"], true);
        assert_eq!(source["files"][0]["path"], "new file.md");
        let patch = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree",
                "file":{"path":"new file.md","previousPath":null,"sourceKind":"working-tree"}
            }))
            .unwrap();
        assert!(
            patch["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+untracked\n\\ No newline")
        );
        let file = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"branch-range","changeType":"change",
                "baseRef":"main","headRef":"topic","oldPath":"tracked.txt","newPath":"tracked.txt"
            }))
            .unwrap();
        assert_eq!(file["oldContents"], "first\n");
        assert_eq!(file["newContents"], "first\ncommitted\nplus\n");
    }

    #[test]
    fn a_project_never_uses_a_parent_or_external_git_directory() {
        let checkout = Checkout::new();
        checkout.init();
        let nested = checkout.0.join("nested");
        fs::create_dir(&nested).unwrap();
        let status = || query(File::open(&nested).unwrap(), &nested, GitQuery::Status);
        assert_eq!(status().unwrap()["isRepo"], false);
        fs::write(
            nested.join(".git"),
            format!("gitdir: {}\n", checkout.0.join(".git").display()),
        )
        .unwrap();
        assert!(
            status()
                .unwrap_err()
                .contains("outside the selected repository boundary")
        );

        fs::write(
            checkout.0.join(".git/objects/info/alternates"),
            "/other/repository/objects\n",
        )
        .unwrap();
        assert!(
            checkout
                .read(json!({"action":"status"}))
                .unwrap_err()
                .contains("outside")
        );
    }

    #[test]
    fn a_registered_worktree_reads_status_and_diff_from_its_own_root() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let checkout = Checkout::new();
        checkout.init();
        let root = std::env::temp_dir().join(format!(
            "hoh-git-worktree-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        checkout.git(&[
            "worktree",
            "add",
            "-b",
            "linked",
            root.to_str().unwrap(),
            "HEAD",
        ]);
        let root = root.canonicalize().unwrap();
        fs::write(root.join("tracked.txt"), "first\nworktree edit\n").unwrap();
        let status = query(File::open(&root).unwrap(), &root, GitQuery::Status).unwrap();
        assert_eq!(status["isRepo"], true);
        assert_eq!(status["refName"], "linked");
        assert_eq!(status["workingTree"]["files"][0]["path"], "tracked.txt");
        let preview = query(
            File::open(&root).unwrap(),
            &root,
            serde_json::from_value(json!({"action":"diffPreview","sourceKind":"working-tree"}))
                .unwrap(),
        )
        .unwrap();
        assert!(
            preview["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+worktree edit")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn status_and_diff_do_not_start_configured_git_helpers() {
        let checkout = Checkout::new();
        checkout.init();
        let marker = checkout.0.join("helper-ran");
        checkout.git(&[
            "config",
            "core.fsmonitor",
            &format!("touch {}", marker.display()),
        ]);
        checkout.git(&[
            "config",
            "filter.probe.clean",
            &format!("touch {}; cat", marker.display()),
        ]);
        checkout.git(&["config", "filter.probe.required", "true"]);
        checkout.git(&[
            "config",
            "diff.probe.command",
            &format!("touch {}", marker.display()),
        ]);
        fs::write(
            checkout.0.join(".gitattributes"),
            "tracked.txt filter=probe diff=probe\n",
        )
        .unwrap();
        fs::write(checkout.0.join("tracked.txt"), "edited\n").unwrap();

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasWorkingTreeChanges"], true);
        let diff = checkout
            .read(json!({"action":"diffPreview","sourceKind":"working-tree"}))
            .unwrap();
        assert!(
            diff["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+edited")
        );
        assert!(!marker.exists());
        let outside = Checkout::new();
        let secret = outside.0.join("secret.txt");
        fs::write(&secret, "outside").unwrap();
        std::os::unix::fs::symlink(&secret, checkout.0.join("link.txt")).unwrap();
        assert!(
            checkout
                .read(json!({
                    "action":"diffFileContents","sourceKind":"working-tree","changeType":"new",
                    "baseRef":null,"headRef":null,"oldPath":"link.txt","newPath":"link.txt"
                }))
                .is_err()
        );
    }

    #[test]
    fn an_unborn_checkout_can_show_staged_and_untracked_changes() {
        let checkout = Checkout::new();
        checkout.git(&["init", "-b", "main"]);
        fs::write(checkout.0.join("staged.txt"), "staged\n").unwrap();
        checkout.git(&["add", "staged.txt"]);
        fs::write(checkout.0.join("untracked.txt"), "untracked\n").unwrap();
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["workingTree"]["files"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn non_repository_has_explicit_empty_responses_for_read_only_queries() {
        let checkout = Checkout::new();
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["isRepo"], false);
        assert_eq!(status["refName"], Value::Null);
        assert_eq!(status["workingTree"]["files"], json!([]));
        assert_eq!(
            checkout.read(json!({"action":"listRefs"})).unwrap(),
            json!({"isRepo":false,"hasPrimaryRemote":false,"refs":[],"nextCursor":null,"totalCount":0})
        );
        assert_eq!(
            checkout.read(json!({"action":"branchCommits"})).unwrap(),
            json!({"commits":[],"truncated":false})
        );
        assert_eq!(
            checkout.read(json!({"action":"diffPreview"})).unwrap(),
            json!({"cwd":checkout.0,"sources":[]})
        );
    }

    #[test]
    fn a_parenthesized_branch_is_attached_but_a_detached_head_has_no_current_ref() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "(review)"]);
        let status = checkout.read(json!({"action":"status"})).unwrap();
        let refs = checkout
            .read(json!({"action":"listRefs","query":"(review)"}))
            .unwrap();
        assert_eq!(status["refName"], "(review)");
        assert_eq!(refs["refs"][0]["current"], true);
        assert_eq!(refs["refs"][0]["worktreePath"], json!(checkout.0));

        checkout.git(&["switch", "--detach"]);
        let detached = checkout.read(json!({"action":"status"})).unwrap();
        let refs = checkout
            .read(json!({"action":"listRefs","query":"(review)"}))
            .unwrap();
        assert_eq!(detached["refName"], Value::Null);
        assert_eq!(detached["isDefaultRef"], false);
        assert_eq!(refs["refs"][0]["current"], false);
        assert_eq!(refs["refs"][0]["worktreePath"], Value::Null);
    }

    #[test]
    fn remote_default_beats_local_main_and_stays_out_of_ref_results_as_an_alias() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "release"]);
        checkout.git(&["remote", "add", "origin", "./fixture-origin.git"]);
        checkout.git(&["update-ref", "refs/remotes/origin/release", "HEAD"]);
        checkout.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/release",
        ]);

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasPrimaryRemote"], true);
        assert_eq!(status["isDefaultRef"], true);
        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"branch-range","metadataOnly":true}))
            .unwrap();
        assert_eq!(preview["sources"][0]["baseRef"], "origin/release");
        let refs = checkout
            .read(json!({"action":"listRefs","refKind":"remote"}))
            .unwrap();
        assert_eq!(refs["totalCount"], 1);
        assert_eq!(refs["refs"][0]["name"], "origin/release");
        assert_eq!(refs["refs"][0]["isDefault"], true);
        assert_eq!(refs["refs"][0]["remoteName"], "origin");
        checkout.git(&["switch", "main"]);
        assert_eq!(
            checkout.read(json!({"action":"status"})).unwrap()["isDefaultRef"],
            false
        );
    }

    #[test]
    fn ref_pages_filter_case_insensitively_and_keep_remotes_with_same_branch_distinct() {
        let checkout = Checkout::new();
        checkout.init();
        for branch in ["feature/Review", "feature/review-later", "unrelated"] {
            checkout.git(&["branch", branch]);
        }
        for reference in ["refs/remotes/fork/Review", "refs/remotes/origin/Review"] {
            checkout.git(&["update-ref", reference, "HEAD"]);
        }
        let first = checkout
            .read(json!({
                "action":"listRefs","query":"REVIEW","limit":2
            }))
            .unwrap();
        assert_eq!(first["totalCount"], 4);
        assert_eq!(first["nextCursor"], 2);
        assert_eq!(first["refs"][0]["name"], "feature/Review");
        assert_eq!(first["refs"][1]["name"], "feature/review-later");
        assert_eq!(first["refs"][0]["isRemote"], false);
        let second = checkout
            .read(json!({
                "action":"listRefs","query":"review","limit":2,"cursor":2
            }))
            .unwrap();
        assert_eq!(second["totalCount"], 4);
        assert_eq!(second["nextCursor"], Value::Null);
        assert_eq!(second["refs"][0]["name"], "fork/Review");
        assert_eq!(second["refs"][0]["remoteName"], "fork");
        assert_eq!(second["refs"][1]["name"], "origin/Review");
        assert_eq!(second["refs"][1]["remoteName"], "origin");

        let remote_only = checkout
            .read(json!({
                "action":"listRefs","query":"review","refKind":"remote"
            }))
            .unwrap();
        assert_eq!(remote_only["refs"], second["refs"]);
        let local_only = checkout
            .read(json!({
                "action":"listRefs","query":"review","refKind":"local"
            }))
            .unwrap();
        assert_eq!(local_only["refs"], first["refs"]);
    }

    #[test]
    fn status_keeps_divergence_and_does_not_change_the_dirty_checkout_or_index() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "topic"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Local first"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Local second"]);
        checkout.git(&["switch", "main"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Remote-only commit"]);
        checkout.git(&["remote", "add", "origin", "./fixture-origin.git"]);
        checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        checkout.git(&["switch", "topic"]);
        checkout.git(&["branch", "--set-upstream-to=origin/main"]);
        let path = checkout.0.join("tracked.txt");
        fs::write(&path, "first\nstaged\n").unwrap();
        checkout.git(&["add", "tracked.txt"]);
        fs::write(&path, "first\nstaged\nunstaged\n").unwrap();
        let index = checkout.git(&["show", ":tracked.txt"]);
        let refs = checkout.git(&["show-ref"]);

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["refName"], "topic");
        assert_eq!(status["hasUpstream"], true);
        assert_eq!(status["aheadCount"], 2);
        assert_eq!(status["behindCount"], 1);
        assert_eq!(status["hasWorkingTreeChanges"], true);
        assert_eq!(status["workingTree"]["insertions"], 2);
        assert_eq!(checkout.git(&["show", ":tracked.txt"]), index);
        assert_eq!(checkout.git(&["show-ref"]), refs);
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "first\nstaged\nunstaged\n"
        );
    }

    #[test]
    fn local_upstream_is_reported_with_no_remote() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "topic"]);
        checkout.git(&["branch", "--set-upstream-to=main"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Local only"]);

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasPrimaryRemote"], false);
        assert_eq!(status["hasUpstream"], true);
        assert_eq!(status["aheadCount"], 1);
        assert_eq!(status["behindCount"], 0);
        let refs = checkout
            .read(json!({"action":"listRefs","query":"topic"}))
            .unwrap();
        assert_eq!(refs["refs"][0]["upstreamRef"], "refs/heads/main");
    }

    #[test]
    fn branch_commits_exclude_the_merge_base_and_the_other_branch() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "review"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Review one"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Review two"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);
        checkout.git(&["switch", "main"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Main only"]);
        checkout.git(&["switch", "review"]);
        let result = checkout
            .read(json!({"action":"branchCommits","baseRef":"main"}))
            .unwrap();
        let commits = result["commits"].as_array().unwrap();
        assert_eq!(result["truncated"], false);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0]["subject"], "Review two");
        assert_eq!(commits[0]["sha"], head.trim());
        assert_eq!(commits[1]["subject"], "Review one");
        assert!(
            commits
                .iter()
                .all(|commit| commit["committedAt"].is_string())
        );
    }

    #[test]
    fn branch_comparison_distinguishes_missing_ref_from_unrelated_history() {
        let checkout = Checkout::new();
        checkout.init();
        assert_eq!(
            checkout
                .read(json!({"action":"branchCommits","baseRef":"removed"}))
                .unwrap_err(),
            "The comparison branch no longer exists."
        );
        checkout.git(&["switch", "--orphan", "unrelated"]);
        checkout.git(&["commit", "--allow-empty", "-m", "Independent history"]);
        assert_eq!(
            checkout
                .read(json!({"action":"branchCommits","baseRef":"main"}))
                .unwrap_err(),
            "The comparison branch has no common ancestor with this checkout."
        );
        assert_eq!(
            checkout.read(json!({"action":"status"})).unwrap()["refName"],
            "unrelated"
        );
    }

    #[test]
    fn long_branch_returns_the_newest_hundred_commits_with_truncation() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "long-review"]);
        for index in 0..=MAX_COMMITS {
            checkout.git(&["commit", "--allow-empty", "-m", &format!("Review {index}")]);
        }
        let result = checkout.read(json!({"action":"branchCommits"})).unwrap();
        let commits = result["commits"].as_array().unwrap();
        assert_eq!(commits.len(), MAX_COMMITS);
        assert_eq!(result["truncated"], true);
        assert_eq!(commits[0]["subject"], format!("Review {MAX_COMMITS}"));
        assert_eq!(commits[MAX_COMMITS - 1]["subject"], "Review 1");
    }

    #[test]
    fn root_commit_diff_remains_tied_to_its_object_after_the_checkout_changes() {
        let checkout = Checkout::new();
        checkout.init();
        let root = checkout.git(&["rev-parse", "HEAD"]);
        fs::write(checkout.0.join("tracked.txt"), "working copy\n").unwrap();
        checkout.git(&["commit", "-am", "Second commit"]);
        fs::write(checkout.0.join("new.txt"), "not committed\n").unwrap();
        let preview = checkout
            .read(json!({
                "action":"diffPreview","commitSha":root.trim()
            }))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(source["kind"], "commit");
        assert_eq!(source["baseRef"], Value::Null);
        assert_eq!(source["headRef"], root.trim());
        assert_eq!(source["commitSubject"], "Initial");
        assert_eq!(
            source["files"],
            json!([{
                "path":"tracked.txt","previousPath":null,"changeType":"new","additions":1,"deletions":0
            }])
        );
        assert!(source["diff"].as_str().unwrap().contains("+first\n"));
        let full = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"commit","changeType":"new",
                "headRef":root.trim(),"oldPath":"tracked.txt","newPath":"tracked.txt"
            }))
            .unwrap();
        assert_eq!(full, json!({"oldContents":"","newContents":"first\n"}));
    }

    #[test]
    fn tracked_only_hides_untracked_files_and_selected_file_expands_a_literal_rename() {
        let checkout = Checkout::new();
        checkout.init();
        let old_path = "# branch.upstream old.txt";
        fs::write(checkout.0.join(old_path), "alpha\nbeta\n").unwrap();
        checkout.git(&["add", "--", old_path]);
        checkout.git(&["commit", "-m", "Add file"]);
        let new_path = "обзор notes.txt";
        checkout.git(&["mv", "--", old_path, new_path]);
        fs::write(checkout.0.join("untracked.txt"), "untracked contents\n").unwrap();

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasUpstream"], false);
        assert_eq!(status["hasWorkingTreeChanges"], true);
        let preview = checkout.read(json!({
            "action":"diffPreview","sourceKind":"working-tree","trackedOnly":true,"metadataOnly":true
        })).unwrap();
        assert_eq!(preview["sources"][0]["patchesDeferred"], true);
        assert_eq!(preview["sources"][0]["diff"], "");
        assert_eq!(
            preview["sources"][0]["files"],
            json!([{
                "path":new_path,"previousPath":old_path,"changeType":"rename-pure","additions":0,"deletions":0
            }])
        );
        let expanded = checkout
            .read(json!({
                "action":"diffPreview","metadataOnly":true,
                "file":{"path":new_path,"previousPath":old_path,"sourceKind":"working-tree"}
            }))
            .unwrap();
        let source = &expanded["sources"][0];
        assert_eq!(source["patchesDeferred"], false);
        assert_eq!(source["files"], preview["sources"][0]["files"]);
        assert!(
            source["diff"]
                .as_str()
                .unwrap()
                .contains("similarity index 100%")
        );
        let contents = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"working-tree","baseRef":"HEAD",
                "changeType":"rename-pure","oldPath":old_path,"newPath":new_path
            }))
            .unwrap();
        assert_eq!(
            contents,
            json!({"oldContents":"alpha\nbeta\n","newContents":"alpha\nbeta\n"})
        );
    }

    #[test]
    fn tracked_only_preview_keeps_staged_edits_and_leaves_every_checkout_file_unchanged() {
        let checkout = Checkout::new();
        checkout.init();
        let staged = checkout.0.join("staged.txt");
        let untracked = checkout.0.join("local-notes.txt");
        fs::write(&staged, "staged contents\n").unwrap();
        checkout.git(&["add", "--", "staged.txt"]);
        fs::write(&untracked, "local contents\n").unwrap();
        let index = fs::read(checkout.0.join(".git/index")).unwrap();
        let head = checkout.git(&["rev-parse", "HEAD"]);
        let preview = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree","trackedOnly":true
            }))
            .unwrap();
        let source = &preview["sources"][0];
        let files = source["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "staged.txt");
        assert_eq!(files[0]["changeType"], "new");
        let patch = source["diff"].as_str().unwrap();
        assert!(patch.contains("+staged contents\n"));
        assert!(!patch.contains("local-notes.txt"));

        assert_eq!(fs::read_to_string(staged).unwrap(), "staged contents\n");
        assert_eq!(fs::read_to_string(untracked).unwrap(), "local contents\n");
        assert_eq!(fs::read(checkout.0.join(".git/index")).unwrap(), index);
        assert_eq!(checkout.git(&["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn whitespace_toggle_keeps_a_real_edit_and_updates_the_diff_identity() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(
            checkout.0.join("tracked.txt"),
            "first\nsecond\nthird\nfourth\nfifth\n",
        )
        .unwrap();
        checkout.git(&["commit", "-am", "Baseline"]);
        fs::write(
            checkout.0.join("tracked.txt"),
            "  first\nsecond\nthird\nfourth\nchanged\n",
        )
        .unwrap();
        let normal = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree"
            }))
            .unwrap();
        let ignored = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree","ignoreWhitespace":true
            }))
            .unwrap();
        let normal = &normal["sources"][0];
        let ignored = &ignored["sources"][0];
        assert!(normal["diff"].as_str().unwrap().contains("+  first\n"));
        let patch = ignored["diff"].as_str().unwrap();
        assert!(!patch.contains("+  first\n"));
        assert!(patch.contains("+changed\n"));
        assert_eq!(normal["files"][0]["additions"], 2);
        assert_eq!(ignored["files"][0]["additions"], 1);
        assert_ne!(normal["diffHash"], ignored["diffHash"]);
    }

    #[test]
    fn metadata_preview_expands_each_selected_file_against_its_current_contents() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(checkout.0.join("other.txt"), "other base\n").unwrap();
        checkout.git(&["add", "other.txt"]);
        checkout.git(&["commit", "-m", "Add second file"]);
        fs::write(checkout.0.join("tracked.txt"), "tracked edit\n").unwrap();
        fs::write(checkout.0.join("other.txt"), "other edit\n").unwrap();

        let metadata = || {
            checkout
                .read(json!({
                    "action":"diffPreview","sourceKind":"working-tree","metadataOnly":true
                }))
                .unwrap()
        };
        let initial = metadata();
        let source = &initial["sources"][0];
        assert_eq!(source["patchesDeferred"], true);
        assert_eq!(source["diff"], "");
        assert_eq!(source["files"].as_array().unwrap().len(), 2);

        let expand = |path| {
            let result = checkout
                .read(json!({
                    "action":"diffPreview","metadataOnly":true,
                    "file":{"sourceKind":"working-tree","path":path}
                }))
                .unwrap();
            let source = &result["sources"][0];
            assert_eq!(source["patchesDeferred"], false);
            assert_eq!(source["files"].as_array().unwrap().len(), 1);
            assert_eq!(source["files"][0]["path"], path);
            source["diff"].as_str().unwrap().to_owned()
        };
        let tracked_before = expand("tracked.txt");
        let other_before = expand("other.txt");
        assert!(tracked_before.contains("+tracked edit\n"));
        assert!(!tracked_before.contains("other.txt"));
        assert!(other_before.contains("+other edit\n"));
        assert!(!other_before.contains("tracked.txt"));

        fs::write(
            checkout.0.join("tracked.txt"),
            "tracked edit\nsecond line\n",
        )
        .unwrap();
        let changed = metadata();
        let files = changed["sources"][0]["files"].as_array().unwrap();
        assert_eq!(
            files,
            &vec![
                json!({"path":"other.txt","previousPath":null,"changeType":"change","additions":1,"deletions":1}),
                json!({"path":"tracked.txt","previousPath":null,"changeType":"change","additions":2,"deletions":1}),
            ]
        );
        assert_eq!(expand("other.txt"), other_before);
        assert!(expand("tracked.txt").contains("+second line\n"));
    }

    #[test]
    fn metadata_preview_marks_a_truncated_list_but_can_expand_its_last_file() {
        let checkout = Checkout::new();
        checkout.init();
        for index in 0..=MAX_CHANGED_FILES {
            fs::write(checkout.0.join(format!("file-{index:04}.txt")), "review\n").unwrap();
        }
        let preview = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree","metadataOnly":true
            }))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(preview["incomplete"], true);
        assert_eq!(source["truncated"], true);
        assert_eq!(source["files"].as_array().unwrap().len(), MAX_CHANGED_FILES);
        assert_eq!(source["files"][0]["path"], "file-0000.txt");
        let selected = format!("file-{MAX_CHANGED_FILES:04}.txt");
        let expanded = checkout
            .read(json!({
                "action":"diffPreview","file":{"path":selected,"sourceKind":"working-tree"}
            }))
            .unwrap();
        let source = &expanded["sources"][0];
        assert_eq!(expanded["incomplete"], false);
        assert_eq!(source["truncated"], false);
        assert_eq!(source["files"].as_array().unwrap().len(), 1);
        assert_eq!(source["files"][0]["path"], selected);
        assert!(source["diff"].as_str().unwrap().contains("+review\n"));
    }

    #[test]
    fn selected_merge_uses_its_first_parent_and_excludes_dirty_checkout_edits() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "side"]);
        fs::write(checkout.0.join("tracked.txt"), "from side\n").unwrap();
        checkout.git(&["commit", "-am", "Side change"]);
        let side = checkout.git(&["rev-parse", "HEAD"]);
        checkout.git(&["switch", "main"]);
        checkout.git(&["commit", "--allow-empty", "-m", "First parent"]);
        let first = checkout.git(&["rev-parse", "HEAD"]);
        checkout.git(&["merge", "--no-ff", "--no-edit", "side"]);
        let merge = checkout.git(&["rev-parse", "HEAD"]);
        checkout.git(&["switch", "--detach", first.trim()]);
        fs::write(checkout.0.join("tracked.txt"), "dirty checkout\n").unwrap();

        for sha in [side.trim(), merge.trim()] {
            let preview = checkout
                .read(json!({"action":"diffPreview","commitSha":sha}))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(source["headRef"], sha);
            assert_eq!(source["files"].as_array().unwrap().len(), 1);
            let patch = source["diff"].as_str().unwrap();
            assert!(patch.contains("+from side"));
            assert!(!patch.contains("dirty checkout"));
            if sha == merge.trim() {
                assert_eq!(source["baseRef"], first.trim());
            }
        }
        let selected = checkout
            .read(json!({
                "action":"diffPreview","commitSha":merge.trim(),
                "file":{"path":"tracked.txt","previousPath":null,"sourceKind":"commit"}
            }))
            .unwrap();
        assert!(
            selected["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+from side")
        );
        let contents = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"commit","changeType":"change",
                "baseRef":first.trim(),"headRef":merge.trim(),
                "oldPath":"tracked.txt","newPath":"tracked.txt"
            }))
            .unwrap();
        assert_eq!(
            contents,
            json!({"oldContents":"first\n","newContents":"from side\n"})
        );
    }

    #[test]
    fn branch_preview_omits_base_only_commits_before_and_after_a_rebase() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "topic"]);
        fs::write(checkout.0.join("topic.txt"), "topic\n").unwrap();
        checkout.git(&["add", "topic.txt"]);
        checkout.git(&["commit", "-m", "Topic work"]);
        checkout.git(&["switch", "main"]);
        fs::write(checkout.0.join("base.txt"), "new base work\n").unwrap();
        checkout.git(&["add", "base.txt"]);
        checkout.git(&["commit", "-m", "Advance base"]);
        checkout.git(&["switch", "topic"]);

        for rebase in [false, true] {
            if rebase {
                checkout.git(&["rebase", "main"]);
            }
            let preview = checkout
                .read(json!({
                    "action":"diffPreview","sourceKind":"branch-range","baseRef":"main"
                }))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(
                source["files"],
                json!([{
                    "path":"topic.txt","previousPath":null,"changeType":"new","additions":1,"deletions":0
                }])
            );
            assert!(source["diff"].as_str().unwrap().contains("+topic"));
            assert!(!source["diff"].as_str().unwrap().contains("base.txt"));
        }
    }

    #[test]
    fn branch_and_worktree_previews_count_their_edits_against_different_bases() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "topic"]);
        let path = checkout.0.join("tracked.txt");
        fs::write(&path, "first\ncommitted\n").unwrap();
        checkout.git(&["commit", "-am", "Topic change"]);
        fs::write(&path, "first\ncommitted\nstaged\n").unwrap();
        checkout.git(&["add", "tracked.txt"]);
        fs::write(&path, "first\ncommitted\nstaged\ndirty\n").unwrap();
        fs::write(checkout.0.join("new.txt"), "untracked\n").unwrap();

        let preview = checkout
            .read(json!({"action":"diffPreview","baseRef":"main"}))
            .unwrap();
        for (kind, additions) in [("branch-range", 3), ("working-tree", 2)] {
            let source = preview["sources"]
                .as_array()
                .unwrap()
                .iter()
                .find(|source| source["kind"] == kind)
                .unwrap();
            assert_eq!(source["files"].as_array().unwrap().len(), 2);
            let files = source["files"].as_array().unwrap();
            let tracked = files
                .iter()
                .find(|file| file["path"] == "tracked.txt")
                .unwrap();
            let untracked = files.iter().find(|file| file["path"] == "new.txt").unwrap();
            assert_eq!(tracked["additions"], additions);
            assert_eq!(tracked["deletions"], 0);
            assert_eq!(untracked["additions"], 1);
            let patch = source["diff"].as_str().unwrap();
            assert_eq!(patch.matches("diff --git a/tracked.txt ").count(), 1);
            assert_eq!(patch.contains("+committed"), kind == "branch-range");
            assert!(patch.contains("+staged") && patch.contains("+dirty"));
        }
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["workingTree"]["insertions"], 3);
        assert!(
            status["workingTree"]["files"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"tracked.txt","insertions":2,"deletions":0}))
        );
    }

    #[test]
    fn working_tree_file_expansion_returns_empty_content_for_absent_sides() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(checkout.0.join("new.txt"), "new\n").unwrap();
        let added = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"working-tree","changeType":"new",
                "baseRef":"HEAD","oldPath":"new.txt","newPath":"new.txt"
            }))
            .unwrap();
        assert_eq!(added, json!({"oldContents":"","newContents":"new\n"}));

        fs::write(checkout.0.join("tracked.txt"), "edited\n").unwrap();
        let changed = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"working-tree","changeType":"change",
                "baseRef":"HEAD","oldPath":"tracked.txt","newPath":"tracked.txt"
            }))
            .unwrap();
        assert_eq!(
            changed,
            json!({"oldContents":"first\n","newContents":"edited\n"})
        );

        fs::remove_file(checkout.0.join("tracked.txt")).unwrap();
        let deleted = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"working-tree","changeType":"deleted",
                "baseRef":"HEAD","oldPath":"tracked.txt","newPath":"tracked.txt"
            }))
            .unwrap();
        assert_eq!(deleted, json!({"oldContents":"first\n","newContents":""}));
    }

    #[test]
    fn selected_patch_keeps_both_parts_of_a_tracked_type_change() {
        let checkout = Checkout::new();
        checkout.init();
        let file = checkout.0.join("tracked.txt");
        fs::remove_file(&file).unwrap();
        fs::write(checkout.0.join("destination.txt"), "TARGET CONTENTS").unwrap();
        std::os::unix::fs::symlink("destination.txt", &file).unwrap();
        let index = fs::read(checkout.0.join(".git/index")).unwrap();

        let preview = checkout
            .read(json!({
                "action":"diffPreview",
                "file":{"sourceKind":"working-tree","path":"tracked.txt"}
            }))
            .unwrap();
        let patch = preview["sources"][0]["diff"].as_str().unwrap();
        assert!(patch.contains("deleted file mode 100644"), "{patch}");
        assert!(patch.contains("new file mode 120000"), "{patch}");
        assert!(
            patch.contains("-first") && patch.contains("+destination.txt"),
            "{patch}"
        );
        assert!(!patch.contains("TARGET CONTENTS"), "{patch}");
        assert_eq!(fs::read(checkout.0.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read_link(file).unwrap(), Path::new("destination.txt"));
    }

    #[test]
    fn selected_patch_keeps_link_deletion_when_it_is_replaced_by_a_regular_file() {
        let checkout = Checkout::new();
        checkout.init();
        let file = checkout.0.join("tracked.txt");
        fs::remove_file(&file).unwrap();
        fs::write(checkout.0.join("destination.txt"), "TARGET CONTENTS").unwrap();
        std::os::unix::fs::symlink("destination.txt", &file).unwrap();
        checkout.git(&["add", "--", "tracked.txt"]);
        checkout.git(&["commit", "-m", "Store symlink"]);
        fs::remove_file(&file).unwrap();
        fs::write(&file, "replacement\n").unwrap();
        let index = fs::read(checkout.0.join(".git/index")).unwrap();
        let preview = checkout
            .read(json!({
                "action":"diffPreview",
                "file":{"sourceKind":"working-tree","path":"tracked.txt"}
            }))
            .unwrap();
        let source = &preview["sources"][0];
        let patch = source["diff"].as_str().unwrap();
        assert_eq!(source["files"].as_array().unwrap().len(), 1);
        assert_eq!(source["files"][0]["path"], "tracked.txt");
        assert!(patch.contains("deleted file mode 120000"), "{patch}");
        assert!(patch.contains("new file mode 100644"), "{patch}");
        assert!(
            patch.contains("-destination.txt") && patch.contains("+replacement"),
            "{patch}"
        );
        assert!(!patch.contains("TARGET CONTENTS"), "{patch}");
        assert_eq!(fs::read(checkout.0.join(".git/index")).unwrap(), index);
        assert_eq!(
            checkout.git(&["show", "HEAD:tracked.txt"]),
            "destination.txt"
        );
    }

    #[test]
    fn commit_file_contents_include_unchanged_lines_beyond_the_selected_patch() {
        let checkout = Checkout::new();
        checkout.init();
        let path = "tracked.txt";
        let file = checkout.0.join(path);
        let before: String = (0..40).map(|line| format!("line {line:02}\n")).collect();
        fs::write(&file, &before).unwrap();
        checkout.git(&["commit", "-am", "Full file"]);
        let base = checkout.git(&["rev-parse", "HEAD"]);
        let after = before.replace("line 20", "changed line 20");
        fs::write(&file, &after).unwrap();
        checkout.git(&["commit", "-am", "One middle line"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);
        let patch = checkout
            .read(json!({
                "action":"diffPreview","commitSha":head.trim(),
                "file":{"sourceKind":"commit","path":path}
            }))
            .unwrap();
        let diff = patch["sources"][0]["diff"].as_str().unwrap();
        assert!(diff.contains("+changed line 20"), "{diff}");
        assert!(
            !diff.contains("line 00") && !diff.contains("line 39"),
            "{diff}"
        );
        fs::write(&file, "later working tree\n").unwrap();
        checkout.git(&["commit", "-am", "Advance HEAD"]);
        let contents = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"commit","changeType":"change",
                "baseRef":base.trim(),"headRef":head.trim(),"oldPath":path,"newPath":path
            }))
            .unwrap();
        assert_eq!(contents, json!({"oldContents":before,"newContents":after}));
    }

    #[test]
    fn tracked_file_changes_update_status_without_changing_refs() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["branch", "review"]);
        let refs = || checkout.read(json!({"action":"listRefs"})).unwrap();
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        let first = refs();
        assert_eq!(first["totalCount"], 2);
        assert_eq!(status()["hasWorkingTreeChanges"], false);
        fs::write(checkout.0.join("tracked.txt"), "modified\n").unwrap();
        assert_eq!(status()["hasWorkingTreeChanges"], true);
        assert_eq!(refs(), first);
    }

    #[test]
    fn live_status_and_refs_follow_reattachment_to_a_renamed_branch() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "-c", "draft"]);
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status()["refName"], "draft");

        checkout.git(&["switch", "--detach"]);
        checkout.git(&["branch", "-m", "draft", "review"]);
        assert_eq!(status()["refName"], Value::Null);

        checkout.git(&["switch", "review"]);
        assert_eq!(status()["refName"], "review");
        let refs = checkout.read(json!({"action":"listRefs"})).unwrap();
        let refs = refs["refs"].as_array().unwrap();
        assert!(refs.iter().all(|entry| entry["name"] != "draft"));
        let current: Vec<_> = refs
            .iter()
            .filter(|entry| entry["current"] == true)
            .collect();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0]["name"], "review");
        assert_eq!(current[0]["worktreePath"], json!(checkout.0));
    }

    #[test]
    fn a_bare_repository_has_no_project_checkout() {
        let checkout = Checkout::new();
        checkout.git(&["init", "--bare", "--template="]);
        assert_eq!(
            checkout.read(json!({"action":"status"})).unwrap()["isRepo"],
            false
        );
        assert_eq!(
            checkout.read(json!({"action":"listRefs"})).unwrap()["isRepo"],
            false
        );
    }

    #[test]
    fn committed_pure_renames_keep_each_selected_path_and_blob_distinct() {
        let checkout = Checkout::new();
        checkout.init();
        let renames = [
            ("old-a.txt", "new\tname.txt", "first renamed file\n"),
            ("old-b.txt", "renamed-🦀.txt", "second renamed file\n"),
        ];
        for (old, _, contents) in renames {
            fs::write(checkout.0.join(old), contents).unwrap();
            checkout.git(&["add", "--", old]);
        }
        checkout.git(&["commit", "-m", "Two files before moving"]);
        let base = checkout.git(&["rev-parse", "HEAD"]);
        for (old, new, _) in renames {
            checkout.git(&["mv", "--", old, new]);
        }
        checkout.git(&["commit", "-m", "Move both files"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);

        for (old, new, contents) in renames {
            fs::write(checkout.0.join(new), "unstaged replacement\n").unwrap();
            let preview = checkout
                .read(json!({
                    "action":"diffPreview","commitSha":head.trim(),
                    "file":{"sourceKind":"commit","path":new,"previousPath":old}
                }))
                .unwrap();
            assert_eq!(
                preview["sources"][0]["files"],
                json!([{
                    "path":new,"previousPath":old,"changeType":"rename-pure","additions":0,"deletions":0
                }])
            );
            let patch = preview["sources"][0]["diff"].as_str().unwrap();
            assert!(patch.contains("similarity index 100%\n"), "{patch}");
            assert_eq!(patch.matches("diff --git ").count(), 1, "{patch}");
            let expanded = checkout
                .read(json!({
                    "action":"diffFileContents","sourceKind":"commit","changeType":"rename-pure",
                    "baseRef":base.trim(),"headRef":head.trim(),"oldPath":old,"newPath":new
                }))
                .unwrap();
            assert_eq!(
                expanded,
                json!({"oldContents":contents,"newContents":contents})
            );
        }
    }

    #[test]
    fn committed_text_patch_preserves_crlf_and_marks_the_missing_final_newline() {
        let checkout = Checkout::new();
        checkout.init();
        let path = "line-endings.txt";
        let before = "before\r\nlast\r\n";
        let after = "after\r\nlast";
        fs::write(checkout.0.join(path), before).unwrap();
        checkout.git(&["add", "--", path]);
        checkout.git(&["commit", "-m", "CRLF baseline"]);
        let base = checkout.git(&["rev-parse", "HEAD"]);
        fs::write(checkout.0.join(path), after).unwrap();
        checkout.git(&["commit", "-am", "Edit and omit trailing newline"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);
        let preview = checkout
            .read(json!({
                "action":"diffPreview","commitSha":head.trim(),
                "file":{"sourceKind":"commit","path":path}
            }))
            .unwrap();
        let patch = preview["sources"][0]["diff"].as_str().unwrap();
        assert!(
            patch.contains("-before\r\n-last\r\n+after\r\n+last\n\\ No newline at end of file\n"),
            "{patch:?}"
        );
        let expanded = checkout
            .read(json!({
                "action":"diffFileContents","sourceKind":"commit","changeType":"change",
                "baseRef":base.trim(),"headRef":head.trim(),"oldPath":path,"newPath":path
            }))
            .unwrap();
        assert_eq!(expanded, json!({"oldContents":before,"newContents":after}));
    }

    #[test]
    fn selected_commit_patch_keeps_header_like_source_in_its_own_file() {
        let checkout = Checkout::new();
        checkout.init();
        let fixtures = [
            ("guide.txt", "-- a/other.txt\n", "++ b/other.txt\n"),
            ("other.txt", "old sibling text\n", "new sibling text\n"),
        ];
        for (path, old, _) in fixtures {
            fs::write(checkout.0.join(path), old).unwrap();
            checkout.git(&["add", "--", path]);
        }
        checkout.git(&["commit", "-m", "Original source"]);
        let base = checkout.git(&["rev-parse", "HEAD"]);
        for (path, _, new) in fixtures {
            fs::write(checkout.0.join(path), new).unwrap();
        }
        checkout.git(&["commit", "-am", "Change both documents"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);

        for (path, old, new) in fixtures {
            let preview = checkout
                .read(json!({
                    "action":"diffPreview","commitSha":head.trim(),
                    "file":{"sourceKind":"commit","path":path}
                }))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(
                source["files"],
                json!([{
                    "path":path,"previousPath":null,"changeType":"change","additions":1,"deletions":1
                }])
            );
            let patch = source["diff"].as_str().unwrap();
            assert!(
                patch.contains(&format!("diff --git a/{path} b/{path}\n")),
                "{patch}"
            );
            assert!(
                patch.contains(&format!("@@ -1 +1 @@\n-{old}+{new}")),
                "{patch}"
            );
            let contents = checkout
                .read(json!({
                    "action":"diffFileContents","sourceKind":"commit","changeType":"change",
                    "baseRef":base.trim(),"headRef":head.trim(),"oldPath":path,"newPath":path
                }))
                .unwrap();
            assert_eq!(contents, json!({"oldContents":old,"newContents":new}));
        }
    }

    #[test]
    fn committed_empty_and_binary_additions_list_files_without_text_hunks() {
        let checkout = Checkout::new();
        checkout.init();
        let files = [
            ("empty.txt", b"".as_slice(), None),
            (
                "binary.dat",
                b"\0fixture\n".as_slice(),
                Some("Binary files /dev/null and b/binary.dat differ"),
            ),
        ];
        for (path, contents, _) in files {
            fs::write(checkout.0.join(path), contents).unwrap();
            checkout.git(&["add", "--", path]);
        }
        checkout.git(&["commit", "-m", "Add empty and binary files"]);
        let head = checkout.git(&["rev-parse", "HEAD"]);
        for (path, _, binary_marker) in files {
            let preview = checkout
                .read(json!({
                    "action":"diffPreview","commitSha":head.trim(),
                    "file":{"sourceKind":"commit","path":path}
                }))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(source["files"].as_array().unwrap().len(), 1);
            let file = &source["files"][0];
            assert_eq!(file["path"], path);
            assert_eq!(file["changeType"], "new");
            assert_eq!(file["additions"], 0);
            let patch = source["diff"].as_str().unwrap();
            assert!(patch.contains("new file mode"), "{patch}");
            assert!(!patch.lines().any(|line| line.starts_with("@@")), "{patch}");
            match binary_marker {
                Some(marker) => assert!(patch.contains(marker), "{patch}"),
                None => assert!(!patch.contains("Binary files"), "{patch}"),
            }
        }
    }

    #[test]
    fn selected_previews_treat_head_and_pathspec_magic_as_literal_filenames() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(checkout.0.join("HEAD"), "first head\n").unwrap();
        checkout.git(&["add", "--", "HEAD"]);
        checkout.git(&["commit", "-m", "Add HEAD file"]);
        let magic = ":(glob)*.txt";
        fs::write(checkout.0.join("HEAD"), "first head\nedited head\n").unwrap();
        fs::write(checkout.0.join(magic), "literal file\n").unwrap();

        let index_before = checkout.git(&["ls-files", "--stage"]);
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasWorkingTreeChanges"], true);
        assert!(
            status["workingTree"]["files"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"HEAD","insertions":1,"deletions":0}))
        );

        let all = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree","metadataOnly":false
            }))
            .unwrap();
        let full_patch = all["sources"][0]["diff"].as_str().unwrap();
        assert!(full_patch.contains("+edited head"));
        assert!(full_patch.contains("+literal file"));
        let files = all["sources"][0]["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|file| file["path"] == "HEAD"));
        assert!(files.iter().any(|file| file["path"] == magic));
        for (path, line) in [("HEAD", "+edited head"), (magic, "+literal file")] {
            let preview = checkout
                .read(json!({
                    "action":"diffPreview",
                    "file":{"path":path,"previousPath":null,"sourceKind":"working-tree"}
                }))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(source["files"].as_array().unwrap().len(), 1);
            assert_eq!(source["files"][0]["path"], path);
            let patch = source["diff"].as_str().unwrap();
            assert!(patch.contains(line));
            assert_eq!(patch.matches("diff --git ").count(), 1);
        }
        assert_eq!(checkout.git(&["ls-files", "--stage"]), index_before);
    }

    #[test]
    fn origin_default_drives_review_when_the_branch_tracks_another_remote() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["remote", "add", "origin", "./fixture-origin.git"]);
        checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        checkout.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        fs::write(
            checkout.0.join("tracked.txt"),
            "first\nunpublished to origin\n",
        )
        .unwrap();
        checkout.git(&["commit", "-am", "Advance local main"]);
        checkout.git(&["remote", "add", "team", "./fixture-team.git"]);
        checkout.git(&["update-ref", "refs/remotes/team/main", "HEAD"]);
        checkout.git(&["branch", "--set-upstream-to=team/main"]);

        checkout.git(&[
            "symbolic-ref",
            "refs/remotes/team/HEAD",
            "refs/remotes/team/main",
        ]);
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["isDefaultRef"], true);
        assert_eq!(status["aheadCount"], 0);
        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"branch-range"}))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(source["baseRef"], "origin/main");
        assert_eq!(source["files"][0]["additions"], 1);
        assert!(
            source["diff"]
                .as_str()
                .unwrap()
                .contains("+unpublished to origin")
        );
        checkout.git(&["switch", "-c", "release"]);
        checkout.git(&["update-ref", "refs/remotes/team/release", "HEAD"]);
        checkout.git(&["branch", "--set-upstream-to=team/release"]);
        checkout.git(&[
            "symbolic-ref",
            "refs/remotes/team/HEAD",
            "refs/remotes/team/release",
        ]);
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["refName"], "release");
        assert_eq!(status["hasUpstream"], true);
        assert_eq!(status["isDefaultRef"], false);
    }

    #[test]
    fn unborn_branch_preview_compares_staged_and_untracked_files_against_the_empty_tree() {
        let checkout = Checkout::new();
        checkout.git(&["init", "--template=", "-b", "main"]);
        fs::write(checkout.0.join("staged.txt"), "one\ntwo\n").unwrap();
        checkout.git(&["add", "staged.txt"]);
        fs::write(checkout.0.join("staged.txt"), "edited after staging\ntwo\n").unwrap();
        fs::write(checkout.0.join("untracked.txt"), "three\n").unwrap();
        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"branch-range"}))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(
            source["files"],
            json!([
                {"path":"staged.txt","previousPath":null,"changeType":"new","additions":2,"deletions":0},
                {"path":"untracked.txt","previousPath":null,"changeType":"new","additions":1,"deletions":0}
            ])
        );
        assert!(
            source["diff"]
                .as_str()
                .unwrap()
                .contains("+edited after staging")
        );
        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["workingTree"]["insertions"], 3);
        assert_eq!(status["workingTree"]["deletions"], 0);
        assert!(
            status["workingTree"]["files"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"staged.txt","insertions":2,"deletions":0}))
        );
    }

    #[test]
    fn refs_and_status_follow_external_init_and_checkouts() {
        let checkout = Checkout::new();
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        let refs = || checkout.read(json!({"action":"listRefs"})).unwrap();
        assert_eq!(refs()["isRepo"], false);
        assert_eq!(status()["isRepo"], false);

        checkout.init();
        assert_eq!(status()["refName"], "main");
        assert_eq!(refs()["refs"][0]["current"], true);
        checkout.git(&["branch", "existing"]);
        let previous = refs();
        for (switch, expected) in [
            (vec!["switch", "existing"], "existing"),
            (vec!["switch", "-c", "new"], "new"),
        ] {
            checkout.git(&switch);
            assert_eq!(status()["refName"], expected);
            let result = refs();
            let current: Vec<_> = result["refs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["current"] == true)
                .map(|item| &item["name"])
                .collect();
            assert_eq!(current, [&json!(expected)]);
        }
        assert!(
            previous["refs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["name"] != "new")
        );
    }

    #[test]
    fn malformed_repository_config_fails_read_queries() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(checkout.0.join(".git/config"), "[malformed\n").unwrap();
        for action in ["status", "listRefs"] {
            assert!(checkout.read(json!({"action":action})).is_err(), "{action}");
        }
    }

    #[test]
    fn repaired_config_restores_its_checkout_without_affecting_a_siblings_status_or_refs() {
        let first = Checkout::new();
        first.init();
        first.git(&["switch", "-c", "first-review"]);
        let sibling = Checkout::new();
        sibling.init();
        sibling.git(&["switch", "-c", "sibling-review"]);

        let query = |checkout: &Checkout, action| checkout.read(json!({"action":action}));
        let sibling_config = sibling.0.join(".git/config");
        let sibling_config_before = fs::read(&sibling_config).unwrap();
        let config = first.0.join(".git/config");
        let saved = fs::read(&config).unwrap();
        let commands = ["status", "listRefs"];
        let expected = commands.map(|action| {
            (
                query(&first, action).unwrap(),
                query(&sibling, action).unwrap(),
            )
        });
        assert_eq!(expected[0].0["refName"], "first-review");
        assert_eq!(expected[0].1["refName"], "sibling-review");

        fs::write(&config, "[malformed\n").unwrap();
        for (action, (_, sibling_before)) in commands.into_iter().zip(&expected) {
            assert!(query(&first, action).is_err(), "{action}");
            assert_eq!(query(&sibling, action).unwrap(), *sibling_before);
        }
        fs::write(&config, saved).unwrap();
        for (action, (first_before, sibling_before)) in commands.into_iter().zip(expected) {
            assert_eq!(query(&first, action).unwrap(), first_before);
            assert_eq!(query(&sibling, action).unwrap(), sibling_before);
        }
        assert_eq!(fs::read(sibling_config).unwrap(), sibling_config_before);
    }

    #[test]
    fn desktop_git_uses_project_metadata_despite_inherited_git_dir() {
        // The child isolates environment changes from parallel tests.
        const PROJECT: &str = "HOH_GIT_TEST_PROJECT";
        if let Some(path) = std::env::var_os(PROJECT) {
            let path = PathBuf::from(path);
            let result = query(
                File::open(&path).unwrap(),
                &path,
                serde_json::from_value(json!({"action":"status"})).unwrap(),
            )
            .unwrap();
            assert_eq!(result["refName"], "project");
            assert_eq!(result["hasWorkingTreeChanges"], false);
            assert_eq!(result["workingTree"]["files"], json!([]));
            return;
        }

        let project = Checkout::new();
        project.init();
        project.git(&["switch", "-c", "project"]);
        let decoy = Checkout::new();
        decoy.init();
        decoy.git(&["switch", "-c", "decoy"]);
        fs::write(decoy.0.join("decoy.txt"), "decoy").unwrap();
        decoy.git(&["add", "decoy.txt"]);
        let decoy_git = decoy.0.join(".git");
        for (selector, value) in [
            ("GIT_DIR", decoy_git.clone()),
            ("GIT_WORK_TREE", decoy.0.clone()),
            ("GIT_INDEX_FILE", decoy_git.join("index")),
            ("GIT_COMMON_DIR", decoy_git),
        ] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "git_workspace::local::tests::desktop_git_uses_project_metadata_despite_inherited_git_dir",
                ])
                .env(PROJECT, &project.0)
                .env(selector, value)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{selector}: {stdout}"
            );
        }
    }

    #[test]
    fn numeric_bare_config_keeps_a_working_checkout_distinct_from_a_bare_repository() {
        let checkout = Checkout::new();
        checkout.init();
        for value in ["0", "00"] {
            checkout.git(&["config", "core.bare", value]);
            let status = checkout.read(json!({"action":"status"})).unwrap();
            assert_eq!(status["isRepo"], true, "{value}");
            assert_eq!(status["refName"], "main", "{value}");
        }
        for value in ["1", "2"] {
            checkout.git(&["config", "core.bare", value]);
            assert!(
                checkout.read(json!({"action":"status"})).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn origin_detection_reads_quoted_local_urls_without_confusing_other_remotes() {
        let checkout = Checkout::new();
        checkout.init();
        let remote = checkout.0.join("checkout with spaces.git");
        let remote_path = remote.to_str().unwrap();
        checkout.git(&["init", "--bare", "--template=", remote_path]);
        checkout.git(&["remote", "add", "backup", remote_path]);
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status()["hasPrimaryRemote"], false);

        let config_path = checkout.0.join(".git/config");
        let mut config = fs::read_to_string(&config_path).unwrap();
        config.push_str(&format!("[remote \"origin\"]\n\turl = \"{remote_path}\"\n"));
        fs::write(config_path, config).unwrap();
        assert_eq!(status()["hasPrimaryRemote"], true);
        checkout.git(&["remote", "rename", "origin", "mirror"]);
        assert_eq!(status()["hasPrimaryRemote"], false);
    }

    #[test]
    fn growing_ref_queries_keep_local_and_origin_matches_distinct() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["branch", "maintenance"]);
        checkout.git(&["branch", "topic"]);
        checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        for (query, expected) in [
            ("m", vec!["main", "maintenance", "origin/main"]),
            ("mai", vec!["main", "maintenance", "origin/main"]),
            ("main", vec!["main", "maintenance", "origin/main"]),
            ("origin/main", vec!["origin/main"]),
        ] {
            let refs = checkout
                .read(json!({"action":"listRefs","query":query}))
                .unwrap();
            let names: Vec<_> = refs["refs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, expected, "{query}");
        }
        checkout.git(&["branch", "-D", "maintenance"]);
        let refs = checkout
            .read(json!({"action":"listRefs","query":"main"}))
            .unwrap();
        assert_eq!(refs["totalCount"], 2);
        assert_eq!(refs["refs"][0]["current"], true);
        assert_eq!(refs["refs"][1]["isRemote"], true);
    }

    #[test]
    fn preview_keeps_standard_patch_prefixes_for_tracked_and_untracked_files() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["config", "diff.noprefix", "true"]);
        checkout.git(&["config", "diff.mnemonicPrefix", "true"]);
        fs::write(checkout.0.join("tracked.txt"), "changed\n").unwrap();
        fs::write(checkout.0.join("untracked.txt"), "new\n").unwrap();

        let preview = checkout
            .read(json!({"action":"diffPreview","baseRef":"main"}))
            .unwrap();
        for source in preview["sources"].as_array().unwrap() {
            let patch = source["diff"].as_str().unwrap();
            assert!(patch.contains("diff --git a/tracked.txt b/tracked.txt"));
            assert!(patch.contains("+++ b/untracked.txt"));
        }
    }

    #[test]
    fn untracked_files_outside_the_sparse_checkout_cone_remain_visible() {
        let checkout = Checkout::new();
        checkout.init();
        for folder in ["inside", "outside"] {
            let path = checkout.0.join(folder);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("tracked.txt"), "tracked\n").unwrap();
        }
        checkout.git(&["add", "inside", "outside"]);
        checkout.git(&["commit", "-m", "Populate directories"]);
        checkout.git(&["sparse-checkout", "set", "inside"]);
        let outside = checkout.0.join("outside");
        assert!(!outside.join("tracked.txt").exists());
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("new.txt"), "outside the cone\n").unwrap();

        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"working-tree"}))
            .unwrap();
        let source = &preview["sources"][0];
        assert_eq!(
            source["files"],
            json!([{
                "path":"outside/new.txt","previousPath":null,"changeType":"new","additions":1,"deletions":0
            }])
        );
        assert!(
            source["diff"]
                .as_str()
                .unwrap()
                .contains("+outside the cone")
        );
    }

    #[test]
    fn diff_file_contents_preserve_byte_order_marks_in_blobs_and_worktree() {
        let checkout = Checkout::new();
        checkout.init();
        for (before, after) in [
            ("\u{feff}old\n", "\u{feff}new\n"),
            ("same\n", "\u{feff}same\n"),
            ("\u{feff}same\n", "same\n"),
        ] {
            let path = checkout.0.join("tracked.txt");
            fs::write(&path, before).unwrap();
            checkout.git(&["commit", "-am", "Set base contents"]);
            fs::write(path, after).unwrap();
            let result = checkout.read(json!({
                "action":"diffFileContents","sourceKind":"working-tree",
                "changeType":"change","baseRef":"HEAD","oldPath":"tracked.txt","newPath":"tracked.txt"
            })).unwrap();
            assert_eq!(result, json!({"oldContents":before,"newContents":after}));
        }
    }

    #[test]
    fn diff_queries_preserve_whitespace_edges_in_modified_and_renamed_paths() {
        let checkout = Checkout::new();
        checkout.init();
        let original = " leading.txt";
        let renamed = "renamed.txt ";
        let modified = "trailing.txt ";
        for path in [original, modified] {
            fs::write(checkout.0.join(path), "before\n").unwrap();
        }
        checkout.git(&["add", "--", original, modified]);
        checkout.git(&["commit", "-m", "Whitespace-edged paths"]);
        checkout.git(&["mv", "--", original, renamed]);
        fs::write(checkout.0.join(modified), "after\n").unwrap();
        for (old, new, kind, expected) in [
            (original, renamed, "rename-pure", "before\n"),
            (modified, modified, "change", "after\n"),
        ] {
            let contents = checkout
                .read(json!({
                    "action":"diffFileContents","sourceKind":"working-tree","baseRef":"HEAD",
                    "changeType":kind,"oldPath":old,"newPath":new
                }))
                .unwrap();
            assert_eq!(
                contents,
                json!({"oldContents":"before\n","newContents":expected})
            );
            let preview = checkout.read(json!({
                "action":"diffPreview",
                "file":{"path":new,"previousPath":(old != new).then_some(old),"sourceKind":"working-tree"}
            })).unwrap();
            let source = &preview["sources"][0];
            assert_eq!(source["files"].as_array().unwrap().len(), 1);
            assert_eq!(source["files"][0]["path"], new);
            assert_eq!(source["files"][0]["changeType"], kind);
            let diff = source["diff"].as_str().unwrap();
            if old != new {
                assert_eq!(source["files"][0]["previousPath"], old);
                assert!(diff.contains(&format!("rename from {old}\n")), "{diff}");
                assert!(diff.contains(&format!("rename to {new}\n")), "{diff}");
            } else {
                assert!(diff.contains("-before\n+after\n"), "{diff}");
            }
        }
    }

    #[test]
    fn default_ref_updates_after_external_remote_head_changes() {
        let checkout = Checkout::new();
        checkout.init();
        for name in ["main", "release"] {
            checkout.git(&["update-ref", &format!("refs/remotes/origin/{name}"), "HEAD"]);
        }
        let refs = || {
            checkout
                .read(json!({"action":"listRefs","refKind":"remote"}))
                .unwrap()
        };
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        for (default, current_is_default) in [("main", true), ("release", false), ("main", true)] {
            checkout.git(&[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{default}"),
            ]);
            let listed = refs();
            let entries = listed["refs"].as_array().unwrap();
            assert_eq!(entries.len(), 2);
            for name in ["main", "release"] {
                let expected_name = format!("origin/{name}");
                let entry = entries
                    .iter()
                    .find(|entry| entry["name"] == expected_name)
                    .expect("expected remote ref missing");
                assert_eq!(entry["isDefault"], name == default);
            }
            assert_eq!(status()["isDefaultRef"], current_is_default);
        }
    }

    #[test]
    fn repeated_status_observes_dirty_then_clean_without_rewriting_the_index() {
        let checkout = Checkout::new();
        checkout.init();
        let file = checkout.0.join("tracked.txt");
        let index = fs::read(checkout.0.join(".git/index")).unwrap();
        for (contents, dirty) in [("first\n", false), ("other\n", true), ("first\n", false)] {
            fs::write(&file, contents).unwrap();
            let status = checkout.read(json!({"action":"status"})).unwrap();
            assert_eq!(status["refName"], "main");
            assert_eq!(status["hasWorkingTreeChanges"], dirty);
            assert_eq!(
                status["workingTree"]["files"].as_array().unwrap().len(),
                usize::from(dirty)
            );
            assert_eq!(fs::read(checkout.0.join(".git/index")).unwrap(), index);
        }
    }

    #[test]
    fn detached_branch_preview_accepts_an_explicit_base_and_rejects_an_absent_one() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["switch", "--detach"]);
        fs::write(checkout.0.join("tracked.txt"), "detached\n").unwrap();
        checkout.git(&["commit", "-am", "Detached change"]);

        let preview = |base| {
            checkout.read(json!({
                "action":"diffPreview","sourceKind":"branch-range","baseRef":base
            }))
        };
        let valid = preview("main").unwrap();
        let source = &valid["sources"][0];
        assert_eq!(
            source["headRef"],
            checkout.git(&["rev-parse", "HEAD"]).trim()
        );
        assert_eq!(source["baseRef"], "main");
        assert!(source["diff"].as_str().unwrap().contains("+detached"));
        assert_eq!(
            preview("missing-base").unwrap_err(),
            "The comparison branch no longer exists."
        );
    }

    #[test]
    fn read_queries_leave_the_index_unchanged_after_stat_only_changes() {
        let checkout = Checkout::new();
        checkout.init();
        let clean = checkout.0.join("tracked.txt");
        let timestamp = fs::metadata(&clean).unwrap().modified().unwrap();
        File::options()
            .write(true)
            .open(&clean)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(timestamp - Duration::from_secs(60)))
            .unwrap();
        let index = checkout.0.join(".git/index");
        let before = fs::read(&index).unwrap();

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasWorkingTreeChanges"], false);
        assert_eq!(status["workingTree"]["insertions"], 0);
        let preview = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"branch-range","baseRef":"main"
            }))
            .unwrap();
        assert_eq!(preview["sources"][0]["files"], json!([]));
        assert_eq!(fs::read(index).unwrap(), before);
    }

    #[test]
    fn oversized_untracked_file_has_metadata_but_no_patch() {
        let checkout = Checkout::new();
        checkout.init();
        fs::write(checkout.0.join("tracked.txt"), "edited\n").unwrap();
        fs::write(checkout.0.join("ordinary.txt"), "ordinary\n").unwrap();
        File::create(checkout.0.join("oversized.txt"))
            .unwrap()
            .set_len(MAX_FILE_BYTES as u64 + 1)
            .unwrap();

        let preview = checkout
            .read(json!({"action":"diffPreview","sourceKind":"working-tree"}))
            .unwrap();
        let source = &preview["sources"][0];
        let patch = source["diff"].as_str().unwrap();
        assert!(patch.contains("+edited"));
        assert!(patch.contains("+ordinary"));
        assert!(!patch.contains("oversized.txt"));
        assert!(
            source["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["path"] == "oversized.txt")
        );
    }

    #[test]
    fn list_refs_marks_the_remote_default_without_a_matching_local_ref() {
        let checkout = Checkout::new();
        checkout.init();
        checkout.git(&["remote", "add", "origin", "./fixture-origin.git"]);
        checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        checkout.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        checkout.git(&["switch", "-c", "topic"]);
        checkout.git(&["branch", "-d", "main"]);
        let result = checkout.read(json!({"action":"listRefs"})).unwrap();
        let refs = result["refs"].as_array().unwrap();
        assert_eq!(refs.len(), 2);
        let default = refs.iter().find(|item| item["isDefault"] == true).unwrap();
        assert_eq!(default["name"], "origin/main");
        assert_eq!(default["isRemote"], true);
        assert_eq!(default["current"], false);
    }

    #[test]
    fn refs_show_the_first_committed_branch_after_empty_and_unborn_reads() {
        let checkout = Checkout::new();
        let refs = || checkout.read(json!({"action":"listRefs"})).unwrap();
        assert_eq!(refs()["isRepo"], false);
        assert_eq!(refs()["refs"], json!([]));
        checkout.git(&["init", "--template=", "-b", "staging"]);
        let unborn = refs();
        assert_eq!(unborn["isRepo"], true);
        assert_eq!(unborn["refs"], json!([]));
        checkout.git(&["commit", "--allow-empty", "-m", "First"]);
        let initialized = refs();
        assert_eq!(initialized["totalCount"], 1);
        assert_eq!(initialized["refs"][0]["name"], "staging");
        assert_eq!(initialized["refs"][0]["current"], true);
    }

    #[test]
    fn whitespace_toggle_keeps_wrapper_edits_without_reindentation_noise() {
        let checkout = Checkout::new();
        checkout.init();
        let path = checkout.0.join("tracked.txt");
        fs::write(&path, "section\n  title\n  body\nend\n").unwrap();
        checkout.git(&["commit", "-am", "Section"]);
        fs::write(
            &path,
            "section\n  wrapper\n    title\n    body\n  end wrapper\nend\n",
        )
        .unwrap();

        for (ignore, additions, deletions) in [(false, 4, 2), (true, 2, 0)] {
            let preview = checkout
                .read(json!({
                    "action":"diffPreview","sourceKind":"working-tree","ignoreWhitespace":ignore
                }))
                .unwrap();
            let source = &preview["sources"][0];
            assert_eq!(source["files"][0]["additions"], additions);
            assert_eq!(source["files"][0]["deletions"], deletions);
            let patch = source["diff"].as_str().unwrap();
            assert!(patch.contains("+  wrapper"));
            assert!(patch.contains("+  end wrapper"));
            assert_eq!(patch.contains("-  title"), !ignore);
            assert_eq!(patch.contains("+    title"), !ignore);
        }
    }

    #[test]
    fn status_and_preview_observe_edits_while_the_real_index_lock_is_held() {
        let checkout = Checkout::new();
        checkout.init();
        let tracked = checkout.0.join("tracked.txt");
        fs::write(&tracked, "staged\n").unwrap();
        checkout.git(&["add", "tracked.txt"]);
        let index = checkout.0.join(".git/index");
        let before = fs::read(&index).unwrap();
        let lock = checkout.0.join(".git/index.lock");
        fs::write(&lock, "another Git process owns this").unwrap();
        fs::write(tracked, "latest\n").unwrap();

        let status = checkout.read(json!({"action":"status"})).unwrap();
        assert_eq!(status["hasWorkingTreeChanges"], true);
        assert_eq!(
            status["workingTree"]["files"][0],
            json!({
                "path":"tracked.txt","insertions":1,"deletions":1
            })
        );
        let preview = checkout
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree"
            }))
            .unwrap();
        assert!(
            preview["sources"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+latest")
        );
        assert_eq!(fs::read(index).unwrap(), before);
        assert_eq!(
            fs::read_to_string(lock).unwrap(),
            "another Git process owns this"
        );
    }

    #[test]
    fn emitted_new_file_patches_apply_at_the_original_native_filenames() {
        let original = Checkout::new();
        original.init();
        let target = Checkout::new();
        target.init();
        let nested = "café";
        fs::create_dir(original.0.join(nested)).unwrap();
        let names = [
            "plain.txt",
            "with space.txt",
            "café/résumé.ts",
            "🚀.txt",
            "tab\tfile.txt",
            "line\nfile.txt",
            "carriage\rfile.txt",
            "quo\"te.txt",
            "\u{feff}tab\tfile.txt",
            "ring\x07.txt",
            "unit\x1f.txt",
            "del\x7f.txt",
        ];
        for name in names {
            fs::write(original.0.join(name), "fixture text\n").unwrap();
        }
        let unsupported = r"back\slash.txt";
        fs::write(original.0.join(unsupported), "fixture text\n").unwrap();
        assert!(
            original
                .read(json!({
                    "action":"diffPreview",
                    "file":{"path":unsupported,"previousPath":null,"sourceKind":"working-tree"}
                }))
                .is_err()
        );
        let preview = original
            .read(json!({
                "action":"diffPreview","sourceKind":"working-tree"
            }))
            .unwrap();
        let source = &preview["sources"][0];
        let files = source["files"].as_array().unwrap();
        assert_eq!(files.len(), names.len());
        let patch = source["diff"].as_str().unwrap();
        for header in ["ring\\a.txt", "unit\\037.txt", "del\\177.txt"] {
            assert!(patch.contains(header), "missing escaped path {header:?}");
        }
        let patch_file = target.0.join(".git/test-review.patch");
        fs::write(&patch_file, patch).unwrap();
        target.git(&["apply", "--check", ".git/test-review.patch"]);
        target.git(&["apply", ".git/test-review.patch"]);
        for name in names {
            assert!(files.iter().any(|file| file["path"] == name), "{name:?}");
            assert_eq!(
                fs::read_to_string(target.0.join(name)).unwrap(),
                "fixture text\n",
                "{name:?}"
            );
        }
    }

    #[test]
    fn status_and_refs_reflect_repository_metadata_removal_and_restoration() {
        let checkout = Checkout::new();
        checkout.init();
        let held = Checkout::new();
        let metadata = checkout.0.join(".git");
        let saved = held.0.join("saved-git");
        let status = || checkout.read(json!({"action":"status"})).unwrap();
        let refs = || checkout.read(json!({"action":"listRefs"})).unwrap();
        let before = status();
        assert_eq!(before["refName"], "main");
        let initial_refs = refs();

        fs::rename(&metadata, &saved).unwrap();
        assert_eq!(status()["isRepo"], false);
        assert_eq!(refs()["refs"], json!([]));
        assert_eq!(
            fs::read_to_string(checkout.0.join("tracked.txt")).unwrap(),
            "first\n"
        );

        fs::rename(&saved, &metadata).unwrap();
        assert_eq!(status(), before);
        assert_eq!(refs(), initial_refs);
    }

    #[test]
    fn a_nested_root_only_becomes_a_repo_when_its_own_metadata_appears() {
        let parent = Checkout::new();
        parent.init();
        parent.git(&["branch", "-m", "parent-branch"]);
        let project_path = parent.0.join("child");
        fs::create_dir(&project_path).unwrap();
        let nested = Checkout(project_path);
        assert_eq!(
            nested.read(json!({"action":"status"})).unwrap()["isRepo"],
            false
        );
        assert_eq!(
            nested.read(json!({"action":"listRefs"})).unwrap()["refs"],
            json!([])
        );

        nested.git(&["init", "--template=", "-b", "child-branch"]);
        nested.git(&["commit", "--allow-empty", "-m", "Child"]);
        let result = nested.read(json!({"action":"listRefs"})).unwrap();
        assert_eq!(result["totalCount"], 1);
        assert_eq!(result["refs"][0]["name"], "child-branch");
        assert_eq!(result["refs"][0]["current"], true);
        assert_eq!(
            parent.read(json!({"action":"status"})).unwrap()["refName"],
            "parent-branch"
        );
    }

    #[test]
    fn desktop_git_rejects_an_actual_worktree_container_in_bare_and_nonbare_modes() {
        let source = Checkout::new();
        source.init();
        let container = Checkout::new();
        container.git(&["clone", "--bare", "--", source.0.to_str().unwrap(), ".bare"]);
        fs::write(container.0.join(".git"), "gitdir: ./.bare\n").unwrap();
        container.git(&["worktree", "add", "linked", "main"]);
        let linked = Checkout(container.0.join("linked"));
        assert_eq!(
            fs::read_to_string(linked.0.join("tracked.txt")).unwrap(),
            "first\n"
        );
        let registration = fs::read(linked.0.join(".git")).unwrap();

        for bare in ["true", "false"] {
            container.git(&["config", "core.bare", bare]);
            assert_eq!(
                container.read(json!({"action":"status"})).unwrap()["isRepo"],
                false
            );
            assert_eq!(
                container.read(json!({"action":"listRefs"})).unwrap()["refs"],
                json!([])
            );
            assert_eq!(
                linked.read(json!({"action":"status"})).unwrap()["isRepo"],
                false
            );
            assert_eq!(fs::read(linked.0.join(".git")).unwrap(), registration);
        }
    }

    #[test]
    fn local_review_does_not_fetch_unseen_remote_commits_or_move_the_checkout() {
        let remote = Checkout::new();
        remote.init();
        let local = Checkout::new();
        local.git(&["clone", "--", remote.0.to_str().unwrap(), "."]);
        local.git(&["fetch", "origin"]);
        let original_remote_ref = local.git(&["rev-parse", "origin/main"]);
        let fetch_head = local.0.join(".git/FETCH_HEAD");
        let fetched = fs::read(&fetch_head).unwrap();
        fs::write(remote.0.join("tracked.txt"), "new upstream commit\n").unwrap();
        remote.git(&["commit", "-am", "Advance remote"]);
        assert_ne!(remote.git(&["rev-parse", "HEAD"]), original_remote_ref);

        for (branch, dirty) in [("main", false), ("topic", true)] {
            if dirty {
                local.git(&["switch", "-c", branch, "--track", "origin/main"]);
                fs::write(local.0.join("tracked.txt"), "local edit\n").unwrap();
            }
            let index = local.0.join(".git/index");
            let index_bytes = fs::read(&index).unwrap();
            let status = local.read(json!({"action":"status"})).unwrap();
            assert_eq!(status["refName"], branch);
            assert_eq!(status["isDefaultRef"], !dirty);
            assert_eq!(status["hasWorkingTreeChanges"], dirty);
            assert_eq!(status["behindCount"], 0);
            assert!(status["pr"].is_null());
            let preview = local
                .read(json!({
                    "action":"diffPreview","sourceKind":"branch-range"
                }))
                .unwrap();
            assert_eq!(preview["sources"][0]["baseRef"], "origin/main");
            assert_eq!(local.git(&["rev-parse", "HEAD"]), original_remote_ref);
            assert_eq!(
                local.git(&["rev-parse", "origin/main"]),
                original_remote_ref
            );
            assert_eq!(fs::read(&fetch_head).unwrap(), fetched);
            assert_eq!(fs::read(index).unwrap(), index_bytes);
        }
    }
}
