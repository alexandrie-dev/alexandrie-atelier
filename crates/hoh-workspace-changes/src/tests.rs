use super::*;
use crate::{
    capture::{Capture, capture_file, same_capture},
    git::{
        GitLimits, GitRunOptions, GitRunner, GitWorkspace, blob_text, diff_trees, ignored_paths,
        locate_git_workspace, snapshot_tree, tree_blob,
    },
    recorder::{GitResolver, RecorderEnvironment, create_recorder},
};
use futures_util::future::BoxFuture;
use hoh_agent::{
    Agent, AgentOptions, AgentStatus, CancelOptions, Inbox, InboxTarget, MaintenanceFuture,
    MaintenanceTask, Model,
};
use hoh_error::BoxError;
use hoh_fs::{FsActor, FsTarget, FsWriteIntent, FsWriteIntentEvent};
use hoh_kernel::{Context, Kernel};
use hoh_llm::UserMessage;
use hoh_scope::ScopeKey;
use hoh_session::{
    AgentCancelCause, CreateSessionOptions, Session, SessionEvent, SessionPlugin, Sessions,
    SurfaceIntent,
};
use hoh_subprocess::Subprocess;
use hoh_subprocess_local::LocalSubprocessRuntime;
use hoh_timeout::AbortController;
use hoh_tools::{
    DefineToolOptions, DefineToolOutput, ScheduledToolDispatch, ScheduledToolPreparation,
    ToolExecutionInput, ToolExecutionPipeline, define_tool,
};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

struct TestAgent {
    key: ScopeKey,
    session: Session,
    ctx: Context,
    options: AgentOptions,
}

impl Agent for TestAgent {
    fn id(&self) -> &hoh_session::SessionId {
        self.session.id()
    }

    fn scope_key(&self) -> ScopeKey {
        self.key.clone()
    }

    fn options(&self) -> &AgentOptions {
        &self.options
    }

    fn session(&self) -> &Session {
        &self.session
    }

    fn model(&self) -> &dyn Model {
        panic!("workspace-changes fixture has no model")
    }

    fn inbox(&self) -> &dyn Inbox {
        panic!("workspace-changes fixture has no inbox")
    }

    fn status(&self) -> AgentStatus {
        AgentStatus::Idle
    }

    fn ctx(&self) -> &Context {
        &self.ctx
    }

    fn cancel(&self, _: AgentCancelCause, _: CancelOptions) -> Result<(), BoxError> {
        panic!("workspace-changes fixture does not cancel")
    }

    fn when_idle(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn run_maintenance_erased(&self, _: MaintenanceTask) -> Result<MaintenanceFuture, BoxError> {
        panic!("workspace-changes fixture has no maintenance")
    }

    fn send(&self, _: UserMessage, _: InboxTarget, _: bool) -> Result<(), BoxError> {
        panic!("workspace-changes fixture has no inbox")
    }

    fn followup(&self, _: UserMessage) -> Result<(), BoxError> {
        panic!("workspace-changes fixture has no inbox")
    }

    fn steer(&self, _: UserMessage) -> Result<(), BoxError> {
        panic!("workspace-changes fixture has no inbox")
    }

    fn inject(&self, _: UserMessage) -> Result<(), BoxError> {
        panic!("workspace-changes fixture has no inbox")
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run git fixture");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git UTF-8 output")
}

fn repository() -> TempDir {
    repository_with_object_format("sha1")
}

fn repository_with_object_format(format: &str) -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    git(
        directory.path(),
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    );
    std::fs::write(directory.path().join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(directory.path().join("same.txt"), "same\n").unwrap();
    std::fs::write(
        directory.path().join(".gitignore"),
        ".env*\n*.log\n!keep.log\n",
    )
    .unwrap();
    git(directory.path(), &["add", "-A"]);
    git(directory.path(), &["commit", "-q", "-m", "init"]);
    directory
}

async fn context_with_runtime() -> (Kernel, Context) {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    ctx.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<LocalSubprocessRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    (kernel, ctx)
}

fn session(ctx: &Context, cwd: &Path, id: &str) -> Session {
    ctx.get::<Sessions>()
        .unwrap()
        .create(
            ctx,
            Some(id.into()),
            CreateSessionOptions {
                meta: Some(json!({ "cwd": cwd })),
                ..Default::default()
            },
        )
        .unwrap()
}

fn tool_result(turn: u64, seq: u64) -> SessionEvent {
    SessionEvent::from_value(json!({
        "type": "tool/result",
        "seq": seq,
        "time": seq,
        "data": { "turn": turn }
    }))
}

fn announced(session: &Session) -> u64 {
    session
        .snapshot_events(None, None)
        .iter()
        .rev()
        .find(|event| event.event_type() == "workspace/changes")
        .expect("workspace/changes event")
        .seq()
        .get()
}

fn append_tool_result(session: &Session, turn: u64) {
    session
        .append(
            "tool/result",
            json!({
                "turn": turn,
                "step": 1,
                "message": {
                    "id": format!("result-{turn}"),
                    "role": "tool",
                    "content": [],
                    "source": { "kind": "tool", "callId": format!("call-{turn}") },
                    "isError": false
                }
            }),
            Some(SurfaceIntent::append()),
        )
        .unwrap();
}

#[test]
fn parses_plain_binary_rename_and_unusual_numstat_names() {
    let output = [
        "3\t1\tsrc/a.ts",
        "-\t-\timg.png",
        "2\t0\t",
        "old\tx",
        "new\ty",
        "",
    ]
    .join("\0");
    assert_eq!(
        parse_numstat(&output).unwrap(),
        vec![
            NumstatEntry {
                path: "src/a.ts".into(),
                old_path: None,
                added: 3,
                deleted: 1,
                binary: false,
            },
            NumstatEntry {
                path: "img.png".into(),
                old_path: None,
                added: 0,
                deleted: 0,
                binary: true,
            },
            NumstatEntry {
                path: "new\ty".into(),
                old_path: Some("old\tx".into()),
                added: 2,
                deleted: 0,
                binary: false,
            },
        ]
    );
    assert!(
        parse_numstat("1\t1\ta.txt")
            .unwrap_err()
            .to_string()
            .contains("NUL")
    );
    assert!(
        parse_numstat("garbage\0")
            .unwrap_err()
            .to_string()
            .contains("malformed")
    );
    assert!(
        parse_numstat("1\t0\t\0old\0")
            .unwrap_err()
            .to_string()
            .contains("rename")
    );
    assert!(parse_numstat("").unwrap().is_empty());
}

#[test]
fn compares_text_with_context_counts_and_missing_final_newline_semantics() {
    let before = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].join("\n");
    let after = ["a", "b", "c", "D", "e", "f", "g", "h", "i", "j", "k"].join("\n");
    let result = compare_text(Some(&before), Some(&after), 100);
    assert!(!result.coarse);
    assert_eq!((result.added, result.deleted), (2, 1));
    assert_eq!(result.hunks.len(), 1);
    assert_eq!(
        result.hunks[0],
        WorkspaceDiffHunk {
            old_start: 1,
            old_lines: 10,
            new_start: 1,
            new_lines: 11,
            lines: [
                " a", " b", " c", "-d", "+D", " e", " f", " g", " h", " i", " j", "+k",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }
    );
    assert_eq!(
        compare_text(Some("same"), Some("same\n"), 100),
        Comparison {
            hunks: vec![],
            coarse: false,
            added: 0,
            deleted: 0,
        }
    );
    let created = compare_text(None, Some("x\ny\n"), 100);
    assert_eq!((created.added, created.deleted), (2, 0));
    assert_eq!(
        (created.hunks[0].old_lines, created.hunks[0].new_lines),
        (0, 2)
    );
    assert_eq!(
        (
            compare_text(Some("x\n"), None, 100).added,
            compare_text(Some("x\n"), None, 100).deleted
        ),
        (0, 1)
    );
    assert_eq!(
        compare_text(None, None, 100),
        Comparison {
            hunks: vec![],
            coarse: false,
            added: 0,
            deleted: 0
        }
    );
}

#[test]
fn comparison_keeps_trailing_whitespace_and_blank_context_with_each_eof_combination() {
    for old_end in ["", "\n"] {
        for new_end in ["", "\n"] {
            let before = format!("context\n\nold \t{old_end}");
            let after = format!("context\n\nnew\t {new_end}");
            let result = compare_text(Some(&before), Some(&after), 100);
            assert!(!result.coarse);
            assert_eq!((result.added, result.deleted), (1, 1));
            assert_eq!(
                result.hunks,
                [WorkspaceDiffHunk {
                    old_start: 1,
                    old_lines: 3,
                    new_start: 1,
                    new_lines: 3,
                    lines: [" context", " ", "-old \t", "+new\t "]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                }],
                "old ending {old_end:?}, new ending {new_end:?}"
            );
        }
    }

    let result = compare_text(
        Some("context\nold \t\n\n"),
        Some("context\nnew\t \n\n"),
        100,
    );
    assert_eq!(result.hunks.len(), 1);
    assert_eq!(
        result.hunks[0].lines,
        [" context", "-old \t", "+new\t ", " "],
    );
}

#[test]
fn splits_far_changes_and_degrades_expensive_comparison_to_whole_file() {
    let stable = (0..20).map(|i| format!("line {i}")).collect::<Vec<_>>();
    let mut changed = stable.clone();
    changed[2] = "changed first".into();
    changed[18] = "changed last".into();
    let exact = compare_text(Some(&stable.join("\n")), Some(&changed.join("\n")), 100);
    assert_eq!(exact.hunks.len(), 2);

    let before = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].join("\n");
    let after = ["a", "b", "c", "D", "e", "f", "g", "h", "i", "j", "k"].join("\n");
    let far_before = format!("{before}\n{}end", "z\n".repeat(10));
    let far_after = format!("{after}\n{}END", "z\n".repeat(10));
    assert_eq!(
        compare_text(Some(&far_before), Some(&far_after), 100)
            .hunks
            .iter()
            .map(|hunk| (
                hunk.old_start,
                hunk.old_lines,
                hunk.new_start,
                hunk.new_lines
            ))
            .collect::<Vec<_>>(),
        [(1, 13, 1, 14), (18, 4, 19, 4)]
    );

    let before = (0..4_000)
        .map(|i| format!("old {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let after = (0..4_000)
        .map(|i| format!("new {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let coarse = compare_text(Some(&before), Some(&after), 1);
    assert!(coarse.coarse);
    assert_eq!((coarse.added, coarse.deleted), (4_000, 4_000));
    assert_eq!(coarse.hunks.len(), 1);
    assert_eq!(coarse.hunks[0].lines.first().unwrap(), "-old 0");
    assert_eq!(coarse.hunks[0].lines.last().unwrap(), "+new 3999");
    let created = compare_text(None, Some(&format!("{after}\n{before}")), 1);
    assert!(created.coarse);
    assert_eq!((created.added, created.deleted), (8_000, 0));
}

#[test]
fn comparison_degrades_before_a_large_edit_distance_can_exhaust_memory() {
    let before = (0..50_000)
        .map(|index| format!("old-{index}\n"))
        .collect::<String>();
    let after = (0..50_000)
        .map(|index| format!("new-{index}\n"))
        .collect::<String>();
    let comparison = compare_text(Some(&before), Some(&after), 60_000);
    assert!(comparison.coarse);
    assert_eq!((comparison.added, comparison.deleted), (50_000, 50_000));
}

#[test]
fn comparison_keeps_exact_hunks_for_a_moderate_edit_in_a_large_file() {
    let before = (0..10_000)
        .map(|index| format!("line-{index}"))
        .collect::<Vec<_>>();
    let mut after = before.clone();
    for (offset, line) in after[4_500..4_560].iter_mut().enumerate() {
        *line = format!("replacement-{offset}");
    }
    let comparison = compare_text(Some(&before.join("\n")), Some(&after.join("\n")), 60_000);
    assert!(!comparison.coarse);
    assert_eq!((comparison.added, comparison.deleted), (60, 60));
    assert_eq!(comparison.hunks.len(), 1);
}

#[test]
fn computes_durable_and_display_paths_in_source_order() {
    let cwd = Path::new("/home/u/proj/pkg");
    let root = Path::new("/home/u/proj");
    let home = Path::new("/home/u");
    assert_eq!(
        display_path_of(
            Path::new("/home/u/proj/pkg/src/a.ts"),
            cwd,
            root,
            Some(home)
        ),
        "src/a.ts"
    );
    assert_eq!(
        display_path_of(Path::new("/home/u/proj/other/b.ts"), cwd, root, Some(home)),
        "../other/b.ts"
    );
    assert_eq!(
        display_path_of(Path::new("/home/u/.zshrc"), cwd, root, Some(home)),
        "~/.zshrc"
    );
    assert_eq!(
        display_path_of(Path::new("/etc/hosts"), cwd, root, Some(home)),
        "/etc/hosts"
    );
    assert_eq!(
        durable_path_of(Path::new("/home/u/proj/pkg/a.ts"), cwd),
        "a.ts"
    );
    assert_eq!(
        durable_path_of(Path::new("/home/u/proj/a.ts"), cwd),
        "/home/u/proj/a.ts"
    );

    let mut displays = ["~/x", "src/b", "/etc/h", "../a", "src/a"];
    displays.sort_by(|left, right| compare_display(left, right));
    assert_eq!(displays, ["../a", "/etc/h", "src/a", "src/b", "~/x"]);
    assert_eq!(compare_display("same", "same"), std::cmp::Ordering::Equal);
    assert_eq!(
        compare_display("\u{10000}", "\u{e000}"),
        std::cmp::Ordering::Less
    );
}

#[tokio::test]
async fn canonicalizes_missing_paths_through_a_directory_symlink_and_classifies_temp() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    tokio::fs::create_dir_all(real.join("nested"))
        .await
        .unwrap();
    #[cfg(unix)]
    tokio::fs::symlink(&real, root.path().join("link"))
        .await
        .unwrap();
    #[cfg(unix)]
    assert_eq!(
        canonical_path(&root.path().join("link/nested/new.txt")).await,
        tokio::fs::canonicalize(&real)
            .await
            .unwrap()
            .join("nested/new.txt")
    );
    assert_eq!(
        canonical_path(Path::new("/definitely/missing/root/file")).await,
        PathBuf::from("/definitely/missing/root/file")
    );
    let roots = temporary_roots(&[PathBuf::from("/tmp"), std::env::temp_dir()]).await;
    assert!(is_temporary_path(&std::env::temp_dir().join("x"), &roots));
    assert!(!is_temporary_path(Path::new("/tmpfoo/x"), &roots));
}

#[tokio::test]
async fn captures_content_once_and_classifies_absent_oversized_binary_and_directory() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("captures");
    tokio::fs::write(root.path().join("a"), b"one\ntwo\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("same"), b"one\ntwo\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("big"), vec![b'x'; 17])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("bin"), [65, 0, 66])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("short-a"), "a\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("short-b"), "b\n")
        .await
        .unwrap();
    tokio::fs::create_dir(root.path().join("dir"))
        .await
        .unwrap();
    let a = capture_file(&root.path().join("a"), &store, 16)
        .await
        .unwrap()
        .unwrap();
    let same = capture_file(&root.path().join("same"), &store, 16)
        .await
        .unwrap()
        .unwrap();
    assert!(same_capture(&a, &same));
    let mut entries = tokio::fs::read_dir(&store).await.unwrap();
    let mut count = 0;
    while entries.next_entry().await.unwrap().is_some() {
        count += 1;
    }
    assert_eq!(count, 1);
    assert_eq!(
        capture_file(&root.path().join("big"), &store, 16)
            .await
            .unwrap(),
        Some(Capture::Oversized)
    );
    assert_eq!(
        capture_file(&root.path().join("missing"), &store, 16)
            .await
            .unwrap(),
        Some(Capture::Absent)
    );
    assert!(matches!(
        capture_file(&root.path().join("bin"), &store, 16)
            .await
            .unwrap(),
        Some(Capture::File { binary: true, .. })
    ));
    let short_a = capture_file(&root.path().join("short-a"), &store, 16)
        .await
        .unwrap()
        .unwrap();
    let short_b = capture_file(&root.path().join("short-b"), &store, 16)
        .await
        .unwrap()
        .unwrap();
    assert!(!same_capture(&short_a, &short_b));
    assert_eq!(
        capture_file(&root.path().join("dir"), &store, 16)
            .await
            .unwrap(),
        None
    );
    assert!(!same_capture(&Capture::Oversized, &Capture::Oversized));
}

#[tokio::test]
async fn private_git_snapshots_diff_blobs_ignores_and_renames_without_touching_status() {
    let repo = repository();
    let (kernel, ctx) = context_with_runtime().await;
    let runner = GitRunner::new(
        ctx.get::<Subprocess>().unwrap(),
        "git".into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 1024 * 1024,
        },
    );
    let private = tempfile::tempdir().unwrap();
    let scratch = private.path().join("store");
    tokio::fs::create_dir(&scratch).await.unwrap();
    let signal = AbortController::new().signal();
    let workspace = locate_git_workspace(
        &runner,
        repo.path(),
        || async { Ok(scratch.clone()) },
        signal.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    let before = snapshot_tree(&runner, &workspace, signal.clone())
        .await
        .unwrap();
    tokio::fs::write(repo.path().join("a.txt"), "one\nTWO\nthree\n")
        .await
        .unwrap();
    tokio::fs::rename(repo.path().join("same.txt"), repo.path().join("moved.txt"))
        .await
        .unwrap();
    tokio::fs::write(repo.path().join(".env"), "secret\n")
        .await
        .unwrap();
    let after = snapshot_tree(&runner, &workspace, signal.clone())
        .await
        .unwrap();
    let changed = diff_trees(&runner, &workspace, &before, &after, signal.clone())
        .await
        .unwrap();
    assert_eq!(changed.len(), 2);
    assert!(
        changed
            .iter()
            .any(|entry| entry.path == "a.txt" && entry.added == 2 && entry.deleted == 1)
    );
    assert!(changed.iter().any(|entry| entry.path == "moved.txt" && entry.old_path.as_deref() == Some("same.txt")));
    assert_eq!(
        ignored_paths(
            &runner,
            &workspace,
            &[".env".into(), "a.txt".into()],
            signal.clone()
        )
        .await
        .unwrap(),
        [".env".to_owned()].into_iter().collect()
    );
    assert_eq!(
        ignored_paths(
            &runner,
            &workspace,
            &["keep.log".into(), "x.log".into()],
            signal.clone()
        )
        .await
        .unwrap(),
        ["x.log".to_owned()].into_iter().collect()
    );
    let mut candidates: Vec<String> = (0..300).map(|index| format!("visible-{index}")).collect();
    candidates.extend([".env-0".into(), ".env-128".into(), ".env-299".into()]);
    let ignored = ignored_paths(&runner, &workspace, &candidates, signal.clone())
        .await
        .unwrap();
    assert_eq!(
        ignored,
        [".env-0".into(), ".env-128".into(), ".env-299".into()]
            .into_iter()
            .collect()
    );
    let blob = tree_blob(&runner, &workspace, &after, "a.txt", signal.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        blob_text(&runner, &workspace, &blob.oid, 1024, signal)
            .await
            .unwrap(),
        "one\nTWO\nthree\n"
    );
    assert!(git(repo.path(), &["status", "--porcelain"]).contains(" M a.txt"));
    kernel.shutdown().await;
}

fn no_git_environment(temp_root: &Path, warnings: Arc<Mutex<Vec<String>>>) -> RecorderEnvironment {
    let git: GitResolver = Arc::new(|| Box::pin(async { Ok(None) }));
    RecorderEnvironment {
        git,
        temp_root: temp_root.to_path_buf(),
        max_files: 10,
        max_file_bytes: 16,
        diff_timeout_ms: 100,
        warn: Arc::new(move |warning| warnings.lock().unwrap().push(warning)),
    }
}

fn git_environment(
    ctx: &Context,
    temp_root: &Path,
    warnings: Arc<Mutex<Vec<String>>>,
) -> RecorderEnvironment {
    let runner = GitRunner::new(
        ctx.get::<Subprocess>().unwrap(),
        "git".into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 1024 * 1024,
        },
    );
    let git: GitResolver = Arc::new(move || {
        let runner = runner.clone();
        Box::pin(async move { Ok(Some(runner)) })
    });
    RecorderEnvironment {
        git,
        temp_root: temp_root.to_path_buf(),
        max_files: 10,
        max_file_bytes: 1024,
        diff_timeout_ms: 1_000,
        warn: Arc::new(move |warning| warnings.lock().unwrap().push(warning)),
    }
}

#[tokio::test]
async fn negated_ignore_pattern_does_not_resurface_a_snapshot_covered_capture() {
    let repo = repository();
    tokio::fs::write(repo.path().join("keep.log"), "original\n")
        .await
        .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let subject = session(&ctx, repo.path(), "negated-ignore");
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let recorder = create_recorder(
        subject.clone(),
        repo.path().to_string_lossy().into_owned(),
        git_environment(&ctx, scratch.path(), warnings.clone()),
    );
    recorder.start(1);
    recorder.settled().await;
    tokio::fs::write(repo.path().join("keep.log"), "bash change\n")
        .await
        .unwrap();
    recorder.capture(repo.path().join("keep.log"));
    recorder.settled().await;
    tokio::fs::write(repo.path().join("keep.log"), "original\n")
        .await
        .unwrap();
    recorder.observe(&tool_result(1, 10));
    recorder.stopping(1).await;
    assert!(
        subject
            .snapshot_events(None, None)
            .iter()
            .all(|event| event.event_type() != "workspace/changes")
    );
    assert!(warnings.lock().unwrap().is_empty());
    recorder.dispose().await;
    kernel.shutdown().await;
}

#[tokio::test]
async fn diff_returns_none_when_lifetime_aborts_after_both_reads() {
    let root = tempfile::tempdir().unwrap();
    tokio::fs::write(root.path().join("text"), "before\n")
        .await
        .unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let subject = session(&ctx, root.path(), "diff-dispose-race");
    let recorder = create_recorder(
        subject.clone(),
        root.path().to_string_lossy().into_owned(),
        no_git_environment(root.path(), Arc::new(Mutex::new(Vec::new()))),
    );
    recorder.start(1);
    recorder.settled().await;
    recorder.capture(root.path().join("text"));
    recorder.settled().await;
    tokio::fs::write(root.path().join("text"), "after\n")
        .await
        .unwrap();
    recorder.observe(&tool_result(1, 10));
    recorder.stopping(1).await;
    let seq = announced(&subject);
    assert!(
        recorder
            .diff_aborting_after_read_for_test(seq, 0, AbortController::new().signal())
            .await
            .unwrap()
            .is_none()
    );
    recorder.dispose().await;
    kernel.shutdown().await;
}

#[tokio::test]
async fn recorder_without_git_tracks_first_baseline_net_change_binary_and_oversized() {
    let root = tempfile::tempdir().unwrap();
    tokio::fs::write(root.path().join("text"), "before\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("binary"), [65, 0, 66])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("large"), vec![b'a'; 20])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("invalid"), [0xff, b'a', b'\n'])
        .await
        .unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let session = session(&ctx, root.path(), "plain");
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let recorder = create_recorder(
        session.clone(),
        root.path().to_string_lossy().into_owned(),
        no_git_environment(root.path(), warnings.clone()),
    );
    recorder.start(1);
    recorder.settled().await;
    for name in ["text", "binary", "invalid", "large", "new"] {
        recorder.capture(root.path().join(name));
        recorder.settled().await;
    }
    tokio::fs::write(root.path().join("text"), "after\nmore\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("binary"), [66, 0, 67])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("large"), vec![b'b'; 20])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("invalid"), [0xfe, b'b', b'\n'])
        .await
        .unwrap();
    tokio::fs::write(root.path().join("new"), "created\n")
        .await
        .unwrap();
    recorder.observe(&tool_result(1, 10));
    recorder.stopping(1).await;
    let seq = announced(&session);
    let summary = recorder.summary(seq).unwrap();
    assert_eq!(summary.total, 5);
    assert_eq!(
        summary
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["binary", "invalid", "large", "new", "text"]
    );
    assert!(summary.files[0].binary);
    assert_eq!((summary.files[1].added, summary.files[1].deleted), (1, 1));
    assert!(summary.files[2].oversized);
    assert_eq!((summary.files[3].added, summary.files[3].deleted), (1, 0));
    assert_eq!((summary.files[4].added, summary.files[4].deleted), (2, 1));
    assert!(matches!(
        recorder
            .diff(seq, 0, AbortController::new().signal())
            .await
            .unwrap(),
        Some(WorkspaceFileDiff::Binary { .. })
    ));
    assert!(matches!(
        recorder
            .diff(seq, 2, AbortController::new().signal())
            .await
            .unwrap(),
        Some(WorkspaceFileDiff::Oversized { .. })
    ));
    assert!(matches!(
        recorder
            .diff(seq, 1, AbortController::new().signal())
            .await
            .unwrap(),
        Some(WorkspaceFileDiff::Text { .. })
    ));
    assert!(matches!(
        recorder
            .diff(seq, 4, AbortController::new().signal())
            .await
            .unwrap(),
        Some(WorkspaceFileDiff::Text {
            before: true,
            after: true,
            ..
        })
    ));
    assert!(warnings.lock().unwrap().is_empty());
    recorder.dispose().await;
    kernel.shutdown().await;
}

#[tokio::test]
async fn recorder_omits_restored_and_created_then_deleted_files_and_caps_only_the_file_list() {
    let root = tempfile::tempdir().unwrap();
    tokio::fs::write(root.path().join("restored"), "same\n")
        .await
        .unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let session = session(&ctx, root.path(), "net");
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let mut environment = no_git_environment(root.path(), warnings);
    environment.max_files = 1;
    let recorder = create_recorder(
        session.clone(),
        root.path().to_string_lossy().into_owned(),
        environment,
    );
    recorder.start(1);
    recorder.settled().await;
    for name in ["restored", "temporary", "a", "b"] {
        recorder.capture(root.path().join(name));
        recorder.settled().await;
    }
    tokio::fs::write(root.path().join("restored"), "same\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("a"), "a\n")
        .await
        .unwrap();
    tokio::fs::write(root.path().join("b"), "b\n")
        .await
        .unwrap();
    recorder.observe(&tool_result(1, 1));
    recorder.stopping(1).await;
    let summary = recorder.summary(announced(&session)).unwrap();
    assert_eq!(summary.total, 2);
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.files[0].path, "a");
    assert_eq!((summary.added, summary.deleted), (2, 0));

    recorder.start(2);
    recorder.settled().await;
    recorder.capture(root.path().join("a"));
    recorder.settled().await;
    tokio::fs::write(root.path().join("a"), "changed after disposal\n")
        .await
        .unwrap();
    recorder.observe(&tool_result(2, 2));
    recorder.end(2);
    recorder.dispose().await;
    assert!(recorder.summary(announced(&session)).is_none());
    kernel.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn recorder_scratch_directory_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let scratch_root = tempfile::tempdir().unwrap();
    tokio::fs::write(root.path().join("secret"), "value\n")
        .await
        .unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let subject = session(&ctx, root.path(), "permissions");
    let recorder = create_recorder(
        subject,
        root.path().to_string_lossy().into_owned(),
        no_git_environment(scratch_root.path(), Arc::new(Mutex::new(Vec::new()))),
    );
    recorder.start(1);
    recorder.settled().await;
    recorder.capture(root.path().join("secret"));
    recorder.settled().await;
    let mut entries = tokio::fs::read_dir(scratch_root.path()).await.unwrap();
    let directory = entries.next_entry().await.unwrap().unwrap().path();
    assert!(entries.next_entry().await.unwrap().is_none());
    assert_eq!(
        tokio::fs::metadata(directory)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    recorder.dispose().await;
    kernel.shutdown().await;
}

#[tokio::test]
async fn plugin_registers_service_ignores_ineligible_sessions_and_rejects_zero_bounds() {
    let root = tempfile::tempdir().unwrap();
    let kernel = Kernel::start();
    let ctx = kernel.root();
    ctx.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<LocalSubprocessRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_fs_local::FsLocalPlugin>(json!({ "cwd": root.path() }))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<WorkspaceChangesPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    assert!(ctx.get::<WorkspaceChanges>().is_some());
    let child = ctx
        .get::<Sessions>()
        .unwrap()
        .create(
            &ctx,
            Some("child".into()),
            CreateSessionOptions {
                meta: Some(
                    json!({ "cwd": root.path(), "origin": "subagent", "delegationDepth": 1 }),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    child.append("turn/start", json!({"turn":1}), None).unwrap();
    assert!(
        child
            .snapshot_events(None, None)
            .iter()
            .all(|event| event.event_type() != "workspace/changes")
    );
    kernel.shutdown().await;

    let kernel = Kernel::start();
    let ctx = kernel.root();
    ctx.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<LocalSubprocessRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_fs_local::FsLocalPlugin>(json!({ "cwd": root.path() }))
        .unwrap()
        .settled()
        .await
        .unwrap();
    let error = ctx
        .plugin::<WorkspaceChangesPlugin>(json!({ "maxFiles": 0 }))
        .unwrap()
        .settled()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("positive integer maxFiles"));
    let error = ctx
        .plugin::<WorkspaceChangesPlugin>(json!({
            "outputMaxBytes": 9_007_199_254_740_992_u64
        }))
        .unwrap()
        .settled()
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("positive integer outputMaxBytes")
    );
    assert!(serde_json::from_value::<Config>(json!({ "diffTimeoutMs": 1.5 })).is_err());
    kernel.shutdown().await;
}

#[tokio::test]
async fn tool_actor_write_intent_captures_before_the_mutation() {
    let root = tempfile::tempdir().unwrap();
    let kernel = Kernel::start();
    let ctx = kernel.root();
    ctx.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<LocalSubprocessRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_system_prompt::SystemPrompt>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_tools::ToolRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_fs_local::FsLocalPlugin>(json!({ "cwd": root.path() }))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<WorkspaceChangesPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();

    let subject = session(&ctx, root.path(), "actor-write");
    subject
        .append("turn/start", json!({ "turn": 1 }), None)
        .unwrap();
    let agent: Arc<dyn Agent> = Arc::new(TestAgent {
        key: ScopeKey::new(),
        session: subject.clone(),
        ctx: ctx.clone(),
        options: AgentOptions::default(),
    });
    let action_ctx = ctx.clone();
    let action_path = root.path().join("actor.txt");
    let definition = Arc::new(
        define_tool(DefineToolOptions::new(
            "workspace-changes-test",
            "write through a real tool body",
            json!({}),
            DefineToolOutput {
                schema: json!({ "type": "null" }),
                render: Arc::new(|_, _| Vec::new()),
                presentation_meta: None,
            },
            move |_, exec| {
                let action_ctx = action_ctx.clone();
                let action_path = action_path.clone();
                Box::pin(async move {
                    let actor: FsActor = exec;
                    let _: Option<FsWriteIntent> = action_ctx
                        .waterfall(
                            FsWriteIntentEvent {
                                target: FsTarget {
                                    target_key: action_path.to_string_lossy().into_owned().into(),
                                    display_path: "actor.txt".into(),
                                },
                                actor: Some(actor),
                            },
                            |_| async { Ok(None) },
                        )
                        .await?;
                    tokio::fs::write(action_path, "created by tool\n").await?;
                    Ok(serde_json::Value::Null)
                })
            },
        ))
        .unwrap(),
    );
    let source = hoh_tools::ToolExecutionSource {
        get: Some(Arc::new(move |name, _, _| {
            (name == "workspace-changes-test").then(|| definition.clone())
        })),
        reject: None,
    };
    let pipeline = ToolExecutionPipeline::with_source(ctx.clone(), source).unwrap();
    let mut input = ToolExecutionInput::new(
        "actor-write-call".into(),
        "workspace-changes-test",
        json!({}),
        AbortController::new().signal(),
    );
    input.agent = Some(agent);
    let prepared = pipeline.prepare(input).await.unwrap();
    let exec = prepared.exec().clone();
    let outcome = match prepared {
        ScheduledToolPreparation::Dispatch(exec) => pipeline.dispatch(exec).await,
        ScheduledToolPreparation::PostResult { result, .. } => {
            ScheduledToolDispatch::PostResult(result)
        }
        ScheduledToolPreparation::FinalResult { result, .. } => {
            ScheduledToolDispatch::FinalResult(result)
        }
    };
    let result = pipeline.complete(&exec, outcome).await;
    assert!(!result.is_error(), "{result:?}");

    append_tool_result(&subject, 1);
    subject
        .append(
            "turn/end",
            json!({ "turn": 1, "reason": { "kind": "completed" } }),
            None,
        )
        .unwrap();
    let seq = {
        let mut found = None;
        for _ in 0..200 {
            found = subject
                .snapshot_events(None, None)
                .iter()
                .rev()
                .find(|event| event.event_type() == "workspace/changes")
                .map(|event| event.seq().get());
            if found.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        found.expect("workspace/changes announcement")
    };
    let service = ctx.get::<WorkspaceChanges>().unwrap();
    let summary = service.summary(subject.id(), seq).unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].path, "actor.txt");
    assert_eq!((summary.files[0].added, summary.files[0].deleted), (1, 0));
    assert!(matches!(
        service
            .diff(subject.id(), seq, 0, AbortController::new().signal())
            .await
            .unwrap(),
        Some(WorkspaceFileDiff::Text {
            before: false,
            after: true,
            ..
        })
    ));
    kernel.shutdown().await;
}

#[tokio::test]
async fn plugin_records_real_git_turn_and_serves_its_snapshot_comparison() {
    let repo = repository();
    let kernel = Kernel::start();
    let ctx = kernel.root();
    ctx.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<LocalSubprocessRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_system_prompt::SystemPrompt>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_tools::ToolRuntime>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<hoh_fs_local::FsLocalPlugin>(json!({ "cwd": repo.path() }))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.plugin::<WorkspaceChangesPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    let subject = session(&ctx, repo.path(), "plugin-real");
    subject
        .append("turn/start", json!({ "turn": 1 }), None)
        .unwrap();
    // Wait for the Git baseline through the same pre-execute gate a shell tool uses.
    // The direct write below has no filesystem actor, so only Git can report the change.
    let agent = Arc::new(TestAgent {
        key: ScopeKey::new(),
        session: subject.clone(),
        ctx: ctx.clone(),
        options: AgentOptions::default(),
    });
    let definition = Arc::new(
        define_tool(DefineToolOptions::new(
            "workspace-changes-shell",
            "simulate a command that changes the worktree",
            json!({}),
            DefineToolOutput {
                schema: json!({ "type": "null" }),
                render: Arc::new(|_, _| Vec::new()),
                presentation_meta: None,
            },
            |_, _| Box::pin(async { Ok(serde_json::Value::Null) }),
        ))
        .unwrap(),
    );
    let source = hoh_tools::ToolExecutionSource {
        get: Some(Arc::new(move |name, _, _| {
            (name == "workspace-changes-shell").then(|| definition.clone())
        })),
        reject: None,
    };
    let pipeline = ToolExecutionPipeline::with_source(ctx.clone(), source).unwrap();
    let mut input = ToolExecutionInput::new(
        "shell-edit".into(),
        "workspace-changes-shell",
        json!({}),
        AbortController::new().signal(),
    );
    input.agent = Some(agent);
    assert!(matches!(
        pipeline.prepare(input).await.unwrap(),
        ScheduledToolPreparation::Dispatch(_)
    ));
    tokio::fs::write(repo.path().join("a.txt"), "one\nTWO\nthree\n")
        .await
        .unwrap();
    append_tool_result(&subject, 1);
    subject
        .append(
            "turn/end",
            json!({ "turn": 1, "reason": { "kind": "completed" } }),
            None,
        )
        .unwrap();
    let seq = {
        let mut found = None;
        for _ in 0..200 {
            found = subject
                .snapshot_events(None, None)
                .iter()
                .rev()
                .find(|event| event.event_type() == "workspace/changes")
                .map(|event| event.seq().get());
            if found.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        found.expect("workspace/changes announcement")
    };
    let service = ctx.get::<WorkspaceChanges>().unwrap();
    let summary = service.summary(subject.id(), seq).unwrap();
    assert_eq!(summary.turn, 1);
    assert_eq!(summary.total, 1);
    assert_eq!(summary.files[0].path, "a.txt");
    assert_eq!((summary.files[0].added, summary.files[0].deleted), (2, 1));
    assert!(summary.snapshot.is_some());
    let comparison = service
        .diff(subject.id(), seq, 0, AbortController::new().signal())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        comparison,
        WorkspaceFileDiff::Text {
            before: true,
            after: true,
            ..
        }
    ));
    kernel.shutdown().await;
}

// T3 GitManager.test.ts keeps dirty worktrees separate when another checkout is
// refreshed. Atelier snapshots use private Git indexes: exercise two linked
// worktrees and verify their real indexes and working-tree status are untouched.
#[tokio::test]
async fn linked_worktree_snapshots_are_isolated_and_preserve_both_dirty_indexes() {
    let repo = repository();
    let linked_parent = tempfile::tempdir().unwrap();
    let linked = linked_parent.path().join("linked");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            linked.to_str().unwrap(),
        ],
    );
    std::fs::write(repo.path().join("a.txt"), "main staged\n").unwrap();
    git(repo.path(), &["add", "a.txt"]);
    std::fs::write(repo.path().join("a.txt"), "main unstaged\n").unwrap();
    std::fs::write(linked.join("a.txt"), "feature staged\n").unwrap();
    git(&linked, &["add", "a.txt"]);
    std::fs::write(linked.join("a.txt"), "feature unstaged\n").unwrap();
    std::fs::write(linked.join("feature-only.txt"), "only feature\n").unwrap();
    let main_status = git(repo.path(), &["status", "--porcelain=v1"]);
    let linked_status = git(&linked, &["status", "--porcelain=v1"]);
    let main_index = git(repo.path(), &["show", ":a.txt"]);
    let linked_index = git(&linked, &["show", ":a.txt"]);
    let (kernel, ctx) = context_with_runtime().await;
    let runner = GitRunner::new(
        ctx.get::<Subprocess>().unwrap(),
        "git".into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 1024 * 1024,
        },
    );
    let scratch = tempfile::tempdir().unwrap();
    let signal = AbortController::new().signal();
    let main_scratch = scratch.path().join("main");
    let linked_scratch = scratch.path().join("linked");
    let main_workspace = locate_git_workspace(
        &runner,
        repo.path(),
        || async { Ok(main_scratch) },
        signal.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    let linked_workspace = locate_git_workspace(
        &runner,
        &linked,
        || async { Ok(linked_scratch) },
        signal.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    let main_tree = snapshot_tree(&runner, &main_workspace, signal.clone())
        .await
        .unwrap();
    let linked_tree = snapshot_tree(&runner, &linked_workspace, signal.clone())
        .await
        .unwrap();
    for (workspace, tree, expected) in [
        (&main_workspace, &main_tree, "main unstaged\n"),
        (&linked_workspace, &linked_tree, "feature unstaged\n"),
    ] {
        let blob = tree_blob(&runner, workspace, tree, "a.txt", signal.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            blob_text(&runner, workspace, &blob.oid, 1024, signal.clone())
                .await
                .unwrap(),
            expected
        );
    }
    assert!(
        tree_blob(
            &runner,
            &main_workspace,
            &main_tree,
            "feature-only.txt",
            signal.clone()
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        tree_blob(
            &runner,
            &linked_workspace,
            &linked_tree,
            "feature-only.txt",
            signal.clone()
        )
        .await
        .unwrap()
        .is_some()
    );
    assert_eq!(git(repo.path(), &["status", "--porcelain=v1"]), main_status);
    assert_eq!(git(&linked, &["status", "--porcelain=v1"]), linked_status);
    assert_eq!(git(repo.path(), &["show", ":a.txt"]), main_index);
    assert_eq!(git(&linked, &["show", ":a.txt"]), linked_index);
    kernel.shutdown().await;
}

// T3 WorkspaceEntries.test.ts treats glob metacharacters in a path as literal.
// A snapshot lookup must not resolve a different matching file from the tree.
#[tokio::test]
async fn snapshot_blob_lookup_treats_git_pathspec_metacharacters_as_literal_names() {
    let repo = repository();
    let literal = "[ab]*.txt";
    std::fs::write(repo.path().join(literal), "literal\n").unwrap();
    std::fs::write(repo.path().join("alpha.txt"), "not the literal file\n").unwrap();
    let (kernel, ctx) = context_with_runtime().await;
    let runner = GitRunner::new(
        ctx.get::<Subprocess>().unwrap(),
        "git".into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 1024 * 1024,
        },
    );
    let scratch = tempfile::tempdir().unwrap();
    let signal = AbortController::new().signal();
    let workspace = locate_git_workspace(
        &runner,
        repo.path(),
        || async { Ok(scratch.path().join("store")) },
        signal.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    let tree = snapshot_tree(&runner, &workspace, signal.clone())
        .await
        .unwrap();
    let blob = tree_blob(&runner, &workspace, &tree, literal, signal.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        blob_text(&runner, &workspace, &blob.oid, 1024, signal.clone())
            .await
            .unwrap(),
        "literal\n"
    );
    assert!(
        tree_blob(&runner, &workspace, &tree, "[abc]*.txt", signal)
            .await
            .unwrap()
            .is_none()
    );
    kernel.shutdown().await;
}

struct SnapshotFixture {
    kernel: Kernel,
    scratch: TempDir,
    runner: GitRunner,
    controller: AbortController,
}

impl SnapshotFixture {
    async fn new() -> Self {
        let (kernel, ctx) = context_with_runtime().await;
        Self {
            kernel,
            scratch: tempfile::tempdir().unwrap(),
            runner: GitRunner::new(
                ctx.get::<Subprocess>().unwrap(),
                "git".into(),
                GitLimits {
                    timeout_ms: 30_000,
                    output_max_bytes: 1024 * 1024,
                },
            ),
            controller: AbortController::new(),
        }
    }

    async fn workspace(&self, cwd: &Path) -> GitWorkspace {
        locate_git_workspace(
            &self.runner,
            cwd,
            || async { Ok(tempfile::tempdir_in(self.scratch.path())?.keep()) },
            self.controller.signal(),
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn capture(&self, workspace: &GitWorkspace) -> String {
        snapshot_tree(&self.runner, workspace, self.controller.signal())
            .await
            .unwrap()
    }

    async fn assert_files(
        &self,
        workspace: &GitWorkspace,
        tree: &str,
        expected: &[(&str, Option<&str>)],
    ) {
        for &(path, expected) in expected {
            assert_eq!(
                self.text(workspace, tree, path).await.as_deref(),
                expected,
                "{path}"
            );
        }
    }

    async fn text(&self, workspace: &GitWorkspace, tree: &str, path: &str) -> Option<String> {
        let blob = tree_blob(
            &self.runner,
            workspace,
            tree,
            path,
            self.controller.signal(),
        )
        .await
        .unwrap()?;
        Some(
            blob_text(
                &self.runner,
                workspace,
                &blob.oid,
                1024,
                self.controller.signal(),
            )
            .await
            .unwrap(),
        )
    }
}

fn assert_no_private_indexes(workspace: &GitWorkspace) {
    let entries: Vec<_> = std::fs::read_dir(&workspace.scratch)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["objects"]);
}

#[tokio::test]
async fn t3_empty_ignore_query_does_not_require_a_git_process() {
    let repo = repository();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(repo.path()).await;
    let missing_git = GitRunner::new(
        fixture.kernel.root().get::<Subprocess>().unwrap(),
        repo.path().join("nonexistent-git").to_string_lossy().into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 1024,
        },
    );
    assert!(
        ignored_paths(&missing_git, &workspace, &[], fixture.controller.signal())
            .await
            .unwrap()
            .is_empty()
    );
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn snapshots_keep_two_worktrees_of_one_bare_repository_independent() {
    let source = repository();
    let fixture_dir = tempfile::tempdir().unwrap();
    let root = fixture_dir.path().canonicalize().unwrap();
    let common = root.join("common.git");
    git(
        &root,
        &[
            "clone",
            "--bare",
            "--local",
            "--",
            source.path().to_str().unwrap(),
            common.to_str().unwrap(),
        ],
    );
    let fixture = SnapshotFixture::new().await;
    let mut cases = Vec::new();

    for branch in ["alpha", "beta"] {
        let path = root.join(branch);
        git(
            &common,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                path.to_str().unwrap(),
                "main",
            ],
        );
        let workspace = fixture.workspace(&path).await;
        assert_eq!(workspace.root, path);
        assert!(workspace.git_dir.starts_with(common.join("worktrees")));
        let baseline = fixture.capture(&workspace).await;
        let file = path.join("a.txt");
        std::fs::write(&file, format!("{branch} staged\n")).unwrap();
        git(&path, &["add", "--", "a.txt"]);
        let index = workspace.git_dir.join("index");
        let index_bytes = std::fs::read(&index).unwrap();
        let working = format!("{branch} working\n");
        std::fs::write(&file, &working).unwrap();
        let after = fixture.capture(&workspace).await;
        cases.push((
            workspace,
            baseline,
            after,
            index,
            index_bytes,
            branch,
            working,
        ));
    }

    for (workspace, before, after, index, bytes, branch, working) in cases {
        fixture
            .assert_files(&workspace, &before, &[("a.txt", Some("one\ntwo\n"))])
            .await;
        fixture
            .assert_files(&workspace, &after, &[("a.txt", Some(&working))])
            .await;
        assert_eq!(std::fs::read(index).unwrap(), bytes);
        assert_eq!(
            git(&workspace.root, &["branch", "--show-current"]).trim(),
            branch
        );
        assert_eq!(
            git(&workspace.root, &["show", ":a.txt"]),
            format!("{branch} staged\n")
        );
        assert_no_private_indexes(&workspace);
    }

    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn completed_snapshot_range_remains_readable_after_new_capture_and_checkout() {
    let repo = repository();
    let root = repo.path();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let start = fixture.capture(&workspace).await;
    std::fs::write(root.join("a.txt"), "one\ntwo\nturn edit\n").unwrap();
    let end = fixture.capture(&workspace).await;
    git(root, &["restore", "--", "a.txt"]);
    git(root, &["switch", "-c", "later"]);
    std::fs::write(root.join("same.txt"), "separate change\n").unwrap();
    let later = fixture.capture(&workspace).await;

    fixture
        .assert_files(
            &workspace,
            &later,
            &[
                ("a.txt", Some("one\ntwo\n")),
                ("same.txt", Some("separate change\n")),
            ],
        )
        .await;
    let entries = diff_trees(
        &fixture.runner,
        &workspace,
        &start,
        &end,
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "a.txt");
    assert_eq!((entries[0].added, entries[0].deleted), (1, 0));
    fixture
        .assert_files(
            &workspace,
            &end,
            &[
                ("a.txt", Some("one\ntwo\nturn edit\n")),
                ("same.txt", Some("same\n")),
            ],
        )
        .await;
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_sha256_linked_worktree_snapshot_preserves_both_indexes() {
    let repo = repository_with_object_format("sha256");
    let alternate = tempfile::tempdir().unwrap();
    let linked = alternate.path().join("linked");
    let root = repo.path();
    git(
        root,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    std::fs::write(root.join("a.txt"), "main staged\n").unwrap();
    git(root, &["add", "a.txt"]);
    std::fs::write(linked.join("a.txt"), "linked staged\n").unwrap();
    git(&linked, &["add", "a.txt"]);
    std::fs::write(linked.join("a.txt"), "linked working\n").unwrap();
    std::fs::write(linked.join("linked-only.txt"), "new linked file\n").unwrap();

    let fixture = SnapshotFixture::new().await;
    let main = fixture.workspace(root).await;
    let worktree = fixture.workspace(&linked).await;
    let indexes = [&main, &worktree].map(|ws| {
        let path = ws.git_dir.join("index");
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    });
    let tree = fixture.capture(&worktree).await;
    assert_eq!(tree.len(), 64);
    fixture
        .assert_files(
            &worktree,
            &tree,
            &[
                ("a.txt", Some("linked working\n")),
                ("linked-only.txt", Some("new linked file\n")),
            ],
        )
        .await;
    for (path, original) in indexes {
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
    assert_eq!(git(root, &["show", ":a.txt"]), "main staged\n");
    assert_eq!(git(&linked, &["show", ":a.txt"]), "linked staged\n");
    assert_no_private_indexes(&worktree);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_of_split_index_keeps_the_shared_index_used_by_real_git() {
    let repo = repository();
    let root = repo.path();
    std::fs::write(root.join("a.txt"), "staged\n").unwrap();
    std::fs::write(root.join("staged.txt"), "shared base\n").unwrap();
    git(root, &["add", "a.txt", "staged.txt"]);
    git(root, &["config", "core.splitIndex", "true"]);
    git(root, &["config", "splitIndex.sharedIndexExpire", "now"]);
    git(root, &["update-index", "--split-index"]);
    let shared = git(
        root,
        &["rev-parse", "--path-format=absolute", "--shared-index-path"],
    );
    let shared = Path::new(shared.trim());
    assert!(shared.is_file(), "{shared:?}");
    let real_index = root.join(".git/index");
    let original_shared = std::fs::read(shared).unwrap();
    let original_index = std::fs::read(&real_index).unwrap();
    std::fs::write(root.join("a.txt"), "working\n").unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    std::fs::write(root.join(".gitignore"), "staged.txt\n").unwrap();
    std::fs::write(root.join("staged.txt"), "updated shared entry\n").unwrap();

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let tree = fixture.capture(&workspace).await;
    fixture
        .assert_files(
            &workspace,
            &tree,
            &[
                ("a.txt", Some("working\n")),
                ("new.txt", Some("new\n")),
                ("staged.txt", Some("updated shared entry\n")),
            ],
        )
        .await;
    assert_eq!(std::fs::read(shared).unwrap(), original_shared);
    assert_eq!(std::fs::read(real_index).unwrap(), original_index);
    assert_eq!(git(root, &["show", ":a.txt"]), "staged\n");
    assert_eq!(git(root, &["show", ":staged.txt"]), "shared base\n");
    assert_eq!(
        git(root, &["diff", "--cached", "--name-only"]),
        "a.txt\nstaged.txt\n"
    );
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_keeps_allowed_sibling_and_honors_nested_ignores() {
    let repo = repository();
    let root = repo.path();
    std::fs::write(
        root.join(".gitignore"),
        "*\n!.gitignore\n!keep/\n!keep/**\n",
    )
    .unwrap();
    std::fs::create_dir(root.join("ignored")).unwrap();
    std::fs::create_dir(root.join("keep")).unwrap();
    std::fs::write(root.join("ignored/secret.txt"), "private\n").unwrap();
    std::fs::write(root.join("keep/.gitignore"), "*.txt\n!new.txt\n").unwrap();
    std::fs::write(root.join("keep/new.txt"), "new\n").unwrap();
    std::fs::write(root.join("keep/secret.txt"), "nested private\n").unwrap();
    let index = root.join(".git/index");
    let original = std::fs::read(&index).unwrap();

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(&root.join("keep")).await;
    let tree = fixture.capture(&workspace).await;
    fixture
        .assert_files(&workspace, &tree, &[("keep/new.txt", Some("new\n"))])
        .await;
    fixture
        .assert_files(
            &workspace,
            &tree,
            &[
                ("keep/.gitignore", Some("*.txt\n!new.txt\n")),
                ("ignored/secret.txt", None),
                ("keep/secret.txt", None),
            ],
        )
        .await;
    let candidates = ["ignored/secret.txt", "keep/secret.txt", "keep/new.txt"].map(str::to_owned);
    assert_eq!(
        ignored_paths(
            &fixture.runner,
            &workspace,
            &candidates,
            fixture.controller.signal()
        )
        .await
        .unwrap(),
        ["ignored/secret.txt", "keep/secret.txt"]
            .map(str::to_owned)
            .into_iter()
            .collect()
    );
    assert_eq!(std::fs::read(index).unwrap(), original);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_accepts_new_files_with_blank_crlf_gitignore_lines() {
    let fixture = SnapshotFixture::new().await;
    for relative in ["", "sub"] {
        let repo = repository();
        let root = repo.path();
        let cwd = root.join(relative);
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(root.join(".gitignore"), "hide.txt\r\n\r\nother.txt\r\n").unwrap();
        std::fs::write(cwd.join("notes.md"), "notes\n").unwrap();
        std::fs::write(cwd.join("hide.txt"), "ignored\n").unwrap();
        let workspace = fixture.workspace(&cwd).await;
        let tree = fixture.capture(&workspace).await;
        let notes = Path::new(relative).join("notes.md");
        let ignored = Path::new(relative).join("hide.txt");
        fixture
            .assert_files(
                &workspace,
                &tree,
                &[
                    (notes.to_str().unwrap(), Some("notes\n")),
                    (ignored.to_str().unwrap(), None),
                ],
            )
            .await;
    }
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_keeps_committed_and_staged_files_under_a_new_ignore_rule() {
    let fixture = SnapshotFixture::new().await;
    for (committed, staged) in [(true, false), (false, true), (true, true)] {
        let repo = repository();
        let root = repo.path();
        let sub = root.join("sub");
        let index = root.join(".git/index");
        std::fs::create_dir(&sub).unwrap();
        if committed {
            std::fs::write(sub.join("committed.txt"), "committed\n").unwrap();
            git(root, &["add", "sub/committed.txt"]);
            git(root, &["commit", "-qm", "track committed file"]);
        }
        if staged {
            std::fs::write(sub.join("staged.txt"), "staged\n").unwrap();
            git(root, &["add", "sub/staged.txt"]);
        }
        std::fs::write(root.join(".gitignore"), "sub/\n").unwrap();
        for (tracked, name) in [(committed, "committed.txt"), (staged, "staged.txt")] {
            if tracked {
                std::fs::write(sub.join(name), name).unwrap();
            }
        }
        std::fs::write(sub.join("new.txt"), "excluded\n").unwrap();
        let original_index = std::fs::read(&index).unwrap();
        let workspace = fixture.workspace(&sub).await;
        let tree = fixture.capture(&workspace).await;
        for (tracked, name) in [(committed, "committed.txt"), (staged, "staged.txt")] {
            let path = format!("sub/{name}");
            assert_eq!(
                fixture.text(&workspace, &tree, &path).await.as_deref(),
                tracked.then_some(name)
            );
        }
        fixture
            .assert_files(&workspace, &tree, &[("sub/new.txt", None)])
            .await;
        assert_eq!(std::fs::read(&index).unwrap(), original_index);
    }
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_accepts_absent_index_in_committed_and_unborn_repositories() {
    let fixture = SnapshotFixture::new().await;
    for committed in [false, true] {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let index = root.join(".git/index");
        git(root, &["init", "-q", "-b", "main"]);
        let original_head = if committed {
            std::fs::write(root.join("file.txt"), "committed\n").unwrap();
            git(root, &["add", "file.txt"]);
            git(root, &["commit", "-qm", "committed"]);
            std::fs::remove_file(&index).unwrap();
            Some(git(root, &["rev-parse", "HEAD"]))
        } else {
            None
        };
        std::fs::write(root.join("file.txt"), "working\n").unwrap();
        let workspace = fixture.workspace(root).await;
        let tree = fixture.capture(&workspace).await;
        fixture
            .assert_files(&workspace, &tree, &[("file.txt", Some("working\n"))])
            .await;
        assert!(!index.exists());
        if let Some(original_head) = original_head {
            assert_eq!(git(root, &["rev-parse", "HEAD"]), original_head);
        } else {
            assert_eq!(git(root, &["for-each-ref"]), "");
        }
        assert_no_private_indexes(&workspace);
    }
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_rejects_malformed_index_without_modifying_it() {
    let repo = repository();
    let index = repo.path().join(".git/index");
    std::fs::write(&index, b"invalid index").unwrap();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(repo.path()).await;
    let error = snapshot_tree(&fixture.runner, &workspace, fixture.controller.signal())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("git add"), "{error}");
    assert_eq!(std::fs::read(&index).unwrap(), b"invalid index");
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn t3_snapshot_keeps_indexed_bytes_when_a_file_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;

    let repo = repository();
    let root = repo.path();
    let locked = root.join("locked.txt");
    let secret = root.join("secret.txt");
    std::fs::write(&locked, "staged\n").unwrap();
    git(root, &["add", "locked.txt"]);
    std::fs::write(&locked, "inaccessible working content\n").unwrap();
    std::fs::write(&secret, "inaccessible untracked content\n").unwrap();
    std::fs::write(root.join("new.txt"), "readable\n").unwrap();
    for path in [&locked, &secret] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0)).unwrap();
    }
    if std::fs::read(&locked).is_ok() {
        return; // A privileged test user can read mode-000 files.
    }

    let original = std::fs::read(root.join(".git/index")).unwrap();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let tree = fixture.capture(&workspace).await;
    fixture
        .assert_files(
            &workspace,
            &tree,
            &[
                ("locked.txt", Some("staged\n")),
                ("new.txt", Some("readable\n")),
            ],
        )
        .await;
    fixture
        .assert_files(&workspace, &tree, &[("secret.txt", None)])
        .await;
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), original);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_reads_same_size_edits_with_racy_index_timestamps() {
    use std::{
        fs::{File, FileTimes},
        time::{Duration, UNIX_EPOCH},
    };

    let fixture = SnapshotFixture::new().await;
    for nanos in [0, 999_900_000] {
        let repo = repository();
        let root = repo.path();
        let index = root.join(".git/index");
        let file = root.join("a.txt");
        let mtime = UNIX_EPOCH + Duration::new(1_700_000_000, nanos);
        let times = FileTimes::new().set_modified(mtime);
        git(root, &["config", "core.trustctime", "false"]);
        std::fs::write(&file, "before\n").unwrap();
        File::open(&file).unwrap().set_times(times).unwrap();
        git(root, &["add", "a.txt"]);
        git(root, &["commit", "-qm", "record racy file"]);
        File::open(&index).unwrap().set_times(times).unwrap();
        let before = std::fs::read(&index).unwrap();
        let original_mtime = std::fs::metadata(&index).unwrap().modified().unwrap();
        std::fs::write(&file, "after!\n").unwrap();
        File::open(&file).unwrap().set_times(times).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            original_mtime
        );

        let workspace = fixture.workspace(root).await;
        let tree = fixture.capture(&workspace).await;
        assert_eq!(
            fixture.text(&workspace, &tree, "a.txt").await.as_deref(),
            Some("after!\n"),
            "nanos={nanos}"
        );
        assert_eq!(std::fs::read(&index).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&index).unwrap().modified().unwrap(),
            original_mtime
        );
    }
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn t3_snapshot_omits_unborn_nested_repositories_but_keeps_other_files() {
    let repo = repository();
    let root = repo.path();
    let unborn = "scratch/empty [repo]";
    git(root, &["init", "-q", unborn]);
    git(root, &["init", "-q", "another empty"]);
    git(root, &["init", "-q", "committed"]);
    let nested = root.join("committed");
    git(&nested, &["commit", "--allow-empty", "-qm", "nested"]);
    let nested_head = git(&nested, &["rev-parse", "HEAD"]);
    let private = root.join(unborn).join("private.txt");
    std::fs::write(&private, "private\n").unwrap();
    std::fs::write(root.join("a.txt"), "working\n").unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    let index = root.join(".git/index");
    let original = std::fs::read(&index).unwrap();

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let tree = fixture.capture(&workspace).await;
    let mut env = workspace.env.clone();
    env.insert("GIT_LITERAL_PATHSPECS".into(), Some("1".into()));
    let nested_entries = fixture
        .runner
        .run(
            &[
                "ls-tree",
                "-r",
                &tree,
                "--",
                unborn,
                "another empty",
                "committed",
            ],
            GitRunOptions {
                cwd: workspace.root.clone(),
                env,
                stdin: None,
                max_bytes: None,
                signal: fixture.controller.signal(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        nested_entries.exit_code,
        Some(0),
        "{}",
        nested_entries.stderr
    );
    assert_eq!(
        nested_entries.stdout,
        format!("160000 commit {}\tcommitted\n", nested_head.trim())
    );
    fixture
        .assert_files(
            &workspace,
            &tree,
            &[("a.txt", Some("working\n")), ("new.txt", Some("new\n"))],
        )
        .await;
    assert_eq!(std::fs::read(index).unwrap(), original);
    assert_eq!(std::fs::read_to_string(private).unwrap(), "private\n");
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn nested_snapshot_caller_keeps_git_root_and_repository_relative_diff_paths() {
    let repo = repository();
    let root = repo.path().canonicalize().unwrap();
    let nested = root.join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    git(&root, &["config", "diff.relative", "true"]);

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(&nested).await;
    assert_eq!(workspace.root, root);
    assert_eq!(workspace.git_dir, root.join(".git"));
    let before = fixture.capture(&workspace).await;
    std::fs::write(nested.join("kept.txt"), "nested edit\n").unwrap();
    std::fs::write(root.join("root.txt"), "root edit\n").unwrap();
    let after = fixture.capture(&workspace).await;
    let entries = diff_trees(
        &fixture.runner,
        &workspace,
        &before,
        &after,
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(paths, ["packages/app/kept.txt", "root.txt"]);
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn snapshot_discovery_reports_malformed_git_config_before_creating_scratch() {
    let repo = repository();
    std::fs::write(repo.path().join(".git/config"), "[malformed\n").unwrap();
    let fixture = SnapshotFixture::new().await;
    let plain = tempfile::tempdir().unwrap();
    let no_workspace = locate_git_workspace(
        &fixture.runner,
        plain.path(),
        || async { panic!("no scratch should be allocated outside Git") },
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    assert!(no_workspace.is_none());

    let outcome = locate_git_workspace(
        &fixture.runner,
        repo.path(),
        || async { panic!("no scratch should be allocated after a malformed repository probe") },
        fixture.controller.signal(),
    )
    .await;
    let Err(error) = outcome else {
        panic!("malformed Git config was accepted as an ordinary repository probe");
    };
    assert!(error.to_string().contains("git rev-parse"), "{error}");
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn snapshot_ranges_keep_binary_rename_and_unusual_paths_without_mutating_the_real_index() {
    let repo = repository();
    let root = repo.path();
    std::fs::write(root.join("removed.txt"), "one\ntwo\n").unwrap();
    std::fs::write(root.join("moved.txt"), "unchanged while moving\n").unwrap();
    std::fs::write(root.join("image.bin"), b"\0before").unwrap();
    git(
        root,
        &["add", "--", "removed.txt", "moved.txt", "image.bin"],
    );
    let index = root.join(".git/index");
    let original = std::fs::read(&index).unwrap();
    let staged = git(root, &["ls-files", "--stage"]);

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let baseline = fixture.capture(&workspace).await;
    let renamed = "renamed\tcafé\nname.txt";
    let added = "new\t名.txt";
    std::fs::rename(root.join("moved.txt"), root.join(renamed)).unwrap();
    std::fs::remove_file(root.join("removed.txt")).unwrap();
    std::fs::write(root.join("image.bin"), b"\0after").unwrap();
    std::fs::write(root.join(added), "first\nsecond\n").unwrap();
    std::fs::write(root.join("empty.txt"), "").unwrap();
    let first = fixture.capture(&workspace).await;
    std::fs::write(root.join(added), "first\nsecond\nthird\n").unwrap();
    let second = fixture.capture(&workspace).await;

    let first_changes = diff_trees(
        &fixture.runner,
        &workspace,
        &baseline,
        &first,
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    assert_eq!(first_changes.len(), 5);
    for (path, old, counts, binary) in [
        (renamed, Some("moved.txt"), (0, 0), false),
        (added, None, (2, 0), false),
        ("empty.txt", None, (0, 0), false),
        ("image.bin", None, (0, 0), true),
        ("removed.txt", None, (0, 2), false),
    ] {
        let entry = first_changes
            .iter()
            .find(|entry| entry.path == path)
            .expect(path);
        assert_eq!(entry.old_path.as_deref(), old);
        assert_eq!((entry.added, entry.deleted), counts);
        assert_eq!(entry.binary, binary);
    }
    let second_changes = diff_trees(
        &fixture.runner,
        &workspace,
        &first,
        &second,
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    assert_eq!(second_changes.len(), 1);
    assert_eq!(second_changes[0].path, added);
    assert_eq!((second_changes[0].added, second_changes[0].deleted), (1, 0));
    assert_eq!(std::fs::read(index).unwrap(), original);
    assert_eq!(git(root, &["ls-files", "--stage"]), staged);
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn snapshot_reads_keep_empty_blobs_distinct_from_absent_literal_paths() {
    let repo = repository();
    let root = repo.path();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let trimmed = "report #?.txt";
    let literal = "report #?.txt ";
    std::fs::write(root.join(trimmed), "sibling bytes\n").unwrap();
    let before = fixture.capture(&workspace).await;

    std::fs::write(root.join(literal), "").unwrap();
    let added = fixture.capture(&workspace).await;
    std::fs::remove_file(root.join(literal)).unwrap();
    let removed = fixture.capture(&workspace).await;

    fixture
        .assert_files(&workspace, &before, &[(literal, None)])
        .await;
    fixture
        .assert_files(
            &workspace,
            &added,
            &[(literal, Some("")), (trimmed, Some("sibling bytes\n"))],
        )
        .await;
    fixture
        .assert_files(
            &workspace,
            &removed,
            &[(literal, None), (trimmed, Some("sibling bytes\n"))],
        )
        .await;
    for (old, new) in [(&before, &added), (&added, &removed)] {
        let changes = diff_trees(
            &fixture.runner,
            &workspace,
            old,
            new,
            fixture.controller.signal(),
        )
        .await
        .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, literal);
        assert_eq!((changes[0].added, changes[0].deleted), (0, 0));
        assert!(!changes[0].binary);
    }
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn snapshot_diff_rejects_truncated_numstat_and_can_retry_the_same_range() {
    let repo = repository();
    let root = repo.path();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let before = fixture.capture(&workspace).await;
    let files = [
        ("alpha.txt", "one line\n", 1),
        ("report with a long literal filename.txt", "one\ntwo\n", 2),
    ];
    for (path, text, _) in files {
        std::fs::write(root.join(path), text).unwrap();
    }
    let after = fixture.capture(&workspace).await;
    let index = workspace.git_dir.join("index");
    let original_index = std::fs::read(&index).unwrap();
    let limited = GitRunner::new(
        fixture.kernel.root().get::<Subprocess>().unwrap(),
        "git".into(),
        GitLimits {
            timeout_ms: 30_000,
            output_max_bytes: 32,
        },
    );
    let error = diff_trees(
        &limited,
        &workspace,
        &before,
        &after,
        fixture.controller.signal(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "git diff-tree output exceeded the configured cap"
    );

    let changes = diff_trees(
        &fixture.runner,
        &workspace,
        &before,
        &after,
        fixture.controller.signal(),
    )
    .await
    .unwrap();
    assert_eq!(changes.len(), files.len());
    for (change, (path, text, additions)) in changes.iter().zip(files) {
        assert_eq!(change.path, path);
        assert_eq!((change.added, change.deleted), (additions, 0));
        assert_eq!(
            fixture.text(&workspace, &after, path).await.as_deref(),
            Some(text)
        );
    }
    assert_eq!(std::fs::read(index).unwrap(), original_index);
    assert_no_private_indexes(&workspace);
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn blob_read_returns_an_exact_utf8_fit_but_rejects_split_scalar_at_byte_cap() {
    let repo = repository();
    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(repo.path()).await;
    for scalar in ["€", "😀"] {
        let content = format!("fixture{scalar}");
        std::fs::write(repo.path().join("unicode.txt"), &content).unwrap();
        let tree = fixture.capture(&workspace).await;
        let signal = fixture.controller.signal();
        let blob = tree_blob(
            &fixture.runner,
            &workspace,
            &tree,
            "unicode.txt",
            signal.clone(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(blob.size, content.len() as u64);
        assert_eq!(
            blob_text(
                &fixture.runner,
                &workspace,
                &blob.oid,
                blob.size,
                signal.clone()
            )
            .await
            .unwrap(),
            content
        );
        let limit = blob.size - 1;
        let error = blob_text(&fixture.runner, &workspace, &blob.oid, limit, signal)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("exceeds {limit} bytes")),
            "{error}"
        );
    }
    fixture.kernel.shutdown().await;
}

#[tokio::test]
async fn private_snapshot_preserves_a_locked_version_four_user_index() {
    let repo = repository();
    let root = repo.path();
    std::fs::write(root.join("a.txt"), "staged edit\n").unwrap();
    git(root, &["add", "a.txt"]);
    git(root, &["update-index", "--index-version=4"]);
    let index = root.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    assert_eq!(&before[4..8], &4_u32.to_be_bytes());
    let lock = root.join(".git/index.lock");
    std::fs::write(&lock, "another Git process owns this").unwrap();
    std::fs::write(root.join("a.txt"), "latest edit\n").unwrap();

    let fixture = SnapshotFixture::new().await;
    let workspace = fixture.workspace(root).await;
    let snapshot = fixture.capture(&workspace).await;
    fixture
        .assert_files(&workspace, &snapshot, &[("a.txt", Some("latest edit\n"))])
        .await;
    assert_no_private_indexes(&workspace);
    assert_eq!(std::fs::read(index).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(lock).unwrap(),
        "another Git process owns this"
    );
    fixture.kernel.shutdown().await;
}
