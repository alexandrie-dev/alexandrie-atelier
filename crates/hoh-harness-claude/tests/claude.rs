//! The Claude harness end to end against the CLI stub (`tests/stub/claude.rs`): the real `claude`
//! is never run.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hoh_external_harness::{
    AccessMode, ApprovalDecision, ApprovalMode, AuthState, DiscoveryFailure, DiscoveryOperation,
    EndReason, ExternalHarness, HarnessAction, HarnessEvent, HarnessPolicy, HarnessResponse,
    HarnessSession, HarnessTelemetry, InteractionMode, ItemOutcome, PromptParams, QuestionAnswer,
    RespondParams, SandboxMode, StartParams, Started, TitleRequest, code,
};
use hoh_harness_claude::{ClaudeConfig, ClaudeHarness, SettingSources};
use tokio::sync::mpsc::Receiver;

const STUB: &str = env!("CARGO_BIN_EXE_claude-stub");

struct Env {
    dir: tempfile::TempDir,
    mode: Option<&'static str>,
    version: Option<&'static str>,
    executable: PathBuf,
    version_timeout: Duration,
    init_timeout: Duration,
    access: AccessMode,
    setting_sources: SettingSources,
    event_queue: usize,
    interrupt_timeout: Duration,
}

impl Env {
    fn new() -> Env {
        Env {
            dir: tempfile::tempdir().unwrap(),
            mode: None,
            version: None,
            executable: PathBuf::from(STUB),
            version_timeout: Duration::from_secs(10),
            init_timeout: Duration::from_secs(10),
            access: AccessMode::Confirm,
            setting_sources: ClaudeConfig::default().setting_sources,
            event_queue: 64,
            interrupt_timeout: Duration::from_secs(10),
        }
    }

    fn args_file(&self) -> PathBuf {
        self.dir.path().join("args.txt")
    }

    fn harness(&self) -> ClaudeHarness {
        let mut env = vec![
            (
                "STUB_STATE".into(),
                self.dir.path().to_string_lossy().into_owned(),
            ),
            (
                "STUB_ARGS_FILE".into(),
                self.args_file().to_string_lossy().into_owned(),
            ),
        ];
        env.push((
            "CLAUDE_CONFIG_DIR".into(),
            "/synthetic/Claude config".into(),
        ));
        env.extend(
            self.mode
                .map(|mode| ("STUB_MODE".to_owned(), mode.to_owned())),
        );
        env.extend(
            self.version
                .map(|v| ("STUB_VERSION".to_owned(), v.to_owned())),
        );
        ClaudeHarness::new(ClaudeConfig {
            executable: self.executable.clone(),
            setting_sources: self.setting_sources,
            extra_env: env,
            version_timeout: self.version_timeout,
            init_timeout: self.init_timeout,
            event_queue: self.event_queue,
            interrupt_timeout: self.interrupt_timeout,
        })
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.args_file())
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn params(dir: &Path, resume: Option<&str>, policy: HarnessPolicy) -> StartParams {
    StartParams {
        session_id: "hoh-1".into(),
        cwd: dir.to_string_lossy().into_owned(),
        cwd_identity: None,
        model: None,
        effort: None,
        service_tier: None,
        interaction_mode: hoh_external_harness::InteractionMode::Default,
        policy,
        managed_delegation: false,
        resume: resume.map(Into::into),
    }
}

async fn start(env: &Env, resume: Option<&str>) -> Started {
    env.harness()
        .start_with_access(
            params(env.dir.path(), resume, HarnessPolicy::default()),
            env.access,
        )
        .await
        .map_err(|e| e.message)
        .unwrap()
}

#[tokio::test]
async fn folder_trust_and_plan_flags_match_the_launched_process() {
    let env = Env::new();
    for (trusted, access, interaction, permission, sources) in [
        (
            false,
            AccessMode::Full,
            InteractionMode::Plan,
            "plan",
            "user",
        ),
        (
            true,
            AccessMode::Full,
            InteractionMode::Default,
            "bypassPermissions",
            "user,project,local",
        ),
    ] {
        let mut params = params(env.dir.path(), None, HarnessPolicy::default());
        params.interaction_mode = interaction;
        let flags = env.harness().launch_flags_for_turn_and_trust(
            &params.policy,
            access,
            interaction,
            trusted,
        );
        let started = env
            .harness()
            .start_with_folder_trust(params, access, trusted)
            .await
            .unwrap();
        let args = env.args();
        let at = args
            .iter()
            .position(|arg| arg == "--permission-mode")
            .unwrap();
        assert_eq!(args[at + 1], permission);
        assert_eq!(&args[at..at + flags.len()], flags);
        let at = args
            .iter()
            .position(|arg| arg == "--setting-sources")
            .unwrap();
        assert_eq!(args[at + 1], sources);
        started.session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn folder_trust_changes_settings_and_project_mcp_switches() {
    use std::os::unix::fs::PermissionsExt;
    let mut env = Env::new();
    env.mode = Some("test-project-mcp");
    let script = env.dir.path().join("server");
    let marker = env.dir.path().join("mcp-started");
    std::fs::write(&script, "#!/bin/sh\ntouch mcp-started\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        env.dir.path().join(".mcp.json"),
        serde_json::json!({"mcpServers":{"project":{"command":script}}}).to_string(),
    )
    .unwrap();
    for (trusted, expected, strict) in [(false, "user", false), (true, "user,project,local", false)]
    {
        let started = env
            .harness()
            .start_with_folder_trust(
                params(env.dir.path(), None, HarnessPolicy::default()),
                AccessMode::Confirm,
                trusted,
            )
            .await
            .unwrap();
        let args = env.args();
        let at = args
            .iter()
            .position(|arg| arg == "--setting-sources")
            .unwrap();
        assert_eq!(args[at + 1], expected);
        assert_eq!(args.iter().any(|arg| arg == "--strict-mcp-config"), strict);
        assert!(!args.iter().any(|arg| arg == "--mcp-config"));
        let flags = env.harness().launch_flags_for_folder_trust(
            &HarnessPolicy::default(),
            AccessMode::Confirm,
            trusted,
        );
        let permission = args
            .iter()
            .position(|arg| arg == "--permission-mode")
            .unwrap();
        assert_eq!(&args[permission..permission + flags.len()], flags);
        assert_eq!(marker.exists(), trusted);
        started.session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn plan_mode_captures_exit_plan_without_asking_for_permission() {
    let env = Env::new();
    let mut parameters = params(env.dir.path(), None, HarnessPolicy::default());
    parameters.interaction_mode = InteractionMode::Plan;
    let mut started = env
        .harness()
        .start_with_access(parameters, AccessMode::Confirm)
        .await
        .unwrap();
    prompt(&started.session, "turn-plan", "plan");
    let events = until(&mut started.events, |event| {
        matches!(event, HarnessEvent::TurnCompleted { .. })
    })
    .await;
    assert!(events.iter().any(|event| matches!(event,
        HarnessEvent::ItemStarted { action: HarnessAction::Tool { name, input }, .. }
            if name == "ExitPlanMode" && input["plan"] == "# Plan\n\n1. Inspect\n2. Implement"
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, HarnessEvent::ApprovalRequested { .. }))
    );
    let args = env.args();
    let at = args
        .iter()
        .position(|arg| arg == "--permission-mode")
        .unwrap();
    assert_eq!(args[at + 1], "plan");
}

#[tokio::test]
async fn context_usage_is_the_last_root_message_snapshot_not_aggregate_result_usage() {
    let env = Env::new();
    let mut started = start(&env, None).await;
    prompt(&started.session, "turn-usage", "usage");
    let events = until(&mut started.events, |event| {
        matches!(event, HarnessEvent::TurnCompleted { .. })
    })
    .await;
    let usage_events: Vec<&HarnessEvent> = events
        .iter()
        .filter(|event| matches!(event, HarnessEvent::Usage { .. }))
        .collect();
    assert_eq!(usage_events.len(), 5, "{usage_events:?}");
    assert!(matches!(
        usage_events[0],
        HarnessEvent::Usage {
            input_tokens: 100,
            output_tokens: 1,
            max_tokens: None,
            ..
        }
    ));
    assert!(matches!(
        usage_events[3],
        HarnessEvent::Usage {
            input_tokens: 200,
            cache_creation_input_tokens: 40,
            cache_read_input_tokens: 60,
            output_tokens: 9,
            max_tokens: None,
        }
    ));
    assert!(matches!(
        usage_events[4],
        HarnessEvent::Usage {
            input_tokens: 200,
            cache_creation_input_tokens: 40,
            cache_read_input_tokens: 60,
            output_tokens: 9,
            max_tokens: Some(200_000),
        }
    ));
}

#[tokio::test]
async fn title_generation_is_a_short_isolated_no_tools_call_outside_the_project() {
    let env = Env::new();
    let title = env
        .harness()
        .generate_title(TitleRequest {
            prompt: "title this conversation".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(title, "Context Window Indicator");
    let args = env.args();
    let value = |flag: &str| {
        let at = args.iter().position(|arg| arg == flag).unwrap();
        args[at + 1].as_str()
    };
    assert_eq!(value("--model"), "claude-haiku-5-5");
    assert_eq!(value("--effort"), "low");
    assert_eq!(value("--tools"), "");
    let cwd = std::fs::read_to_string(env.dir.path().join("title-cwd")).unwrap();
    assert_ne!(Path::new(&cwd), env.dir.path());
    assert!(
        !Path::new(&cwd).exists(),
        "the temporary title directory is removed"
    );
    let empty = env
        .harness()
        .generate_title(TitleRequest {
            prompt: "no recognizable subject".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(empty.is_empty());
}

fn prompt(session: &Arc<dyn HarnessSession>, turn: &str, text: &str) {
    let fut = session.prompt(PromptParams {
        session_id: "hoh-1".into(),
        turn_id: turn.into(),
        text: text.into(),
        ..Default::default()
    });
    tokio::spawn(fut);
}

/// Events up to and including the first one `done` accepts.
async fn until(
    events: &mut Receiver<HarnessEvent>,
    mut done: impl FnMut(&HarnessEvent) -> bool,
) -> Vec<HarnessEvent> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("an event in time")
            .expect("the stream stays open");
        let last = done(&event);
        seen.push(event);
        if last {
            return seen;
        }
    }
}

fn turn_end(event: &HarnessEvent) -> bool {
    matches!(
        event,
        HarnessEvent::TurnCompleted { .. }
            | HarnessEvent::TurnAborted { .. }
            | HarnessEvent::TurnFailed { .. }
            | HarnessEvent::SessionEnded { .. }
    )
}

fn respond(session: &Arc<dyn HarnessSession>, request: &str, response: HarnessResponse) {
    let fut = session.respond(RespondParams {
        session_id: "hoh-1".into(),
        request_id: request.into(),
        response,
    });
    tokio::spawn(fut);
}

#[tokio::test]
async fn discover_reports_install_version_sign_in_and_models() {
    let env = Env::new();
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.version.as_deref(), Some("2.0.31"));
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.detail, None);
    let ids: Vec<_> = found.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["default", "sonnet", "opus"]);
    assert!(found.models[0].is_default);
    for (sources, expected) in [
        (SettingSources::Personal, "user"),
        (SettingSources::Isolated, ""),
    ] {
        let mut env = Env::new();
        env.setting_sources = sources;
        env.harness().discover().await.unwrap();
        let args = env.args();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--setting-sources", expected])
        );
        let index = args.iter().position(|arg| arg == "--settings").unwrap();
        let settings: serde_json::Value = serde_json::from_str(&args[index + 1]).unwrap();
        assert_eq!(settings["disableAllHooks"], true);
        assert!(args.contains(&"--no-session-persistence".to_owned()));
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
    }
}

#[tokio::test]
async fn auto_permission_discovery_and_launch_follow_the_cli_version() {
    for (version, supports_auto) in [("2.1.110", false), ("2.1.111", true)] {
        let mut env = Env::new();
        env.version = Some(version);
        let harness = env.harness();
        let found = harness.discover().await.unwrap();
        let mut expected = vec![
            AccessMode::Confirm,
            AccessMode::AutoAcceptEdits,
            AccessMode::Full,
        ];
        if supports_auto {
            expected.insert(2, AccessMode::Auto);
        }
        assert_eq!(found.supported_access_modes, Some(expected));
        std::fs::remove_file(env.args_file()).unwrap();

        let parameters = params(env.dir.path(), None, HarnessPolicy::default());
        let started = harness
            .start_with_access(parameters, AccessMode::Auto)
            .await;
        let (session, permission_mode) = if supports_auto {
            (started.unwrap().session, "auto")
        } else {
            let Err(failure) = started else {
                panic!("started Auto on Claude Code {version}");
            };
            assert_eq!(failure.code, code::UNSUPPORTED_VERSION);
            assert!(failure.message.contains("Upgrade") && failure.message.contains("2.1.111"));
            assert!(!env.args_file().exists());

            let mut plan = params(env.dir.path(), None, HarnessPolicy::default());
            plan.interaction_mode = InteractionMode::Plan;
            let started = harness
                .start_with_access(plan, AccessMode::Auto)
                .await
                .unwrap();
            (started.session, "plan")
        };
        assert!(
            env.args()
                .windows(2)
                .any(|pair| pair == ["--permission-mode", permission_mode])
        );
        session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn the_native_session_expands_a_declared_inline_skill() {
    let mut env = Env::new();
    env.mode = Some("skill-prompt");
    let mut started = env
        .harness()
        .start_with_access(
            params(env.dir.path(), None, HarnessPolicy::default()),
            AccessMode::Confirm,
        )
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-1".into(),
            turn_id: "skill-turn".into(),
            text: "Check $release-notes for v2 with $unknown".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let events = until(&mut started.events, turn_end).await;
    assert!(
        matches!(
            events.last(),
            Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "skill-turn"
        ),
        "unexpected events: {events:?}"
    );
    started.session.terminate(Duration::from_millis(500)).await;
}

/// HOH-41: `/` and `$` are what the CLI itself declares for the folder — the commands of its
/// `initialize`, the skills of its `reload_skills` — trimmed and one per name, nothing added; the
/// probe runs in the folder with user settings but no project/local setting files, no hooks, no
/// MCP server, no stored session, and no turn. Commands and skills still come from the CLI.
#[tokio::test]
async fn commands_and_skills_are_what_the_cli_declares_for_the_folder() {
    let env = Env::new();
    let folder = env.dir.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let harness = env.harness();
    let found = harness.commands(folder.clone()).await.unwrap();
    let commands: Vec<_> = found
        .commands
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.description.as_deref(),
                c.argument_hint.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        commands,
        [
            ("review", Some("Review a pull request"), Some("[pr]")),
            ("init", None, None),
            ("release-notes", Some("Write the release notes"), None),
        ]
    );
    let skills: Vec<_> = found.skills.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(skills, ["release-notes"]);
    assert_eq!(found.skills[0].argument_hint, None);
    let args = env.args();
    for switch in [
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
    ] {
        assert!(args.contains(&switch.to_owned()), "{switch}: {args:?}");
    }
    let at = args.iter().position(|arg| arg == "--settings").unwrap();
    let settings: serde_json::Value = serde_json::from_str(&args[at + 1]).unwrap();
    assert_eq!(settings["disableAllHooks"], true);
    assert_eq!(
        settings["enabledPlugins"]["telegram@claude-plugins-official"],
        false
    );
    let at = args
        .iter()
        .position(|arg| arg == "--setting-sources")
        .unwrap();
    assert_eq!(args[at + 1], "user");
    assert!(
        !args
            .iter()
            .any(|arg| arg == "--session-id" || arg == "--resume")
    );
    // No prompt was sent: nothing reached the stub's prompt log.
    assert!(!env.dir.path().join("prompt-sessions").exists());

    // A real personal-profile session is started only for the person's turn. Its project/local
    // sources then add the folder's commands and skills, and its snapshot replaces the safe
    // pre-turn probe without waiting for the window's short cache to expire.
    assert_eq!(harness.commands_revision(&folder), 0);
    assert!(
        !found
            .commands
            .iter()
            .any(|command| command.name == "project-command")
    );
    assert!(
        !found
            .skills
            .iter()
            .any(|skill| skill.name == "project-skill")
    );
    let started = harness
        .start_with_folder_trust(
            params(&folder, None, HarnessPolicy::default()),
            AccessMode::Confirm,
            true,
        )
        .await
        .unwrap();
    let after = harness.commands(folder.clone()).await.unwrap();
    assert!(harness.commands_revision(&folder) > 0);
    assert!(
        after
            .commands
            .iter()
            .any(|command| command.name == "project-command")
    );
    assert!(
        after
            .skills
            .iter()
            .any(|skill| skill.name == "project-skill")
    );
    started.session.terminate(Duration::from_millis(500)).await;

    // A CLI without `reload_skills` still gives its commands; a missing folder, nothing.
    let mut env = Env::new();
    env.mode = Some("no-skills");
    env.setting_sources = SettingSources::Isolated;
    let found = env.harness().commands(env.dir.path().into()).await.unwrap();
    assert_eq!(found.commands.len(), 3);
    assert!(found.skills.is_empty());
    let args = env.args();
    let at = args
        .iter()
        .position(|arg| arg == "--setting-sources")
        .unwrap();
    assert_eq!(
        args[at + 1],
        "",
        "the isolated probe uses the isolated profile's empty sources"
    );
    let missing = env.harness().commands(env.dir.path().join("gone")).await;
    assert_eq!(missing.unwrap_err().code, hoh_external_harness::code::IO);
}

#[tokio::test]
async fn discover_says_when_the_user_is_signed_out() {
    let mut env = Env::new();
    env.mode = Some("signed-out");
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.auth, AuthState::Unauthenticated);
    assert!(
        found
            .detail
            .unwrap()
            .contains("Вход в Claude Code не выполнен")
    );
}

#[tokio::test]
async fn discover_refuses_a_version_outside_the_range_in_words_for_the_window() {
    let mut env = Env::new();
    env.version = Some("1.0.128 (Claude Code)");
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.version.as_deref(), Some("1.0.128"));
    assert_eq!(found.auth, AuthState::Unknown);
    assert!(found.models.is_empty());
    assert_eq!(
        found.detail.as_deref(),
        Some("Claude Code версии 1.0.128 не поддерживается, нужна 2.0.0–2.x.")
    );
    env.version = Some("3.1.0 (Claude Code)");
    let found = env.harness().discover().await.unwrap();
    assert!(found.detail.unwrap().contains("3.1.0 не поддерживается"));
}

#[tokio::test]
async fn discover_names_an_unreadable_version() {
    let mut env = Env::new();
    env.version = Some("what is this");
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert!(
        found
            .detail
            .unwrap()
            .contains("Не удалось определить версию")
    );
}

#[tokio::test]
async fn discover_without_the_program_says_so() {
    let mut env = Env::new();
    env.executable = env.dir.path().join("no-such-claude");
    let found = env.harness().discover().await.unwrap();
    assert!(!found.installed);
    assert!(found.detail.unwrap().contains("Claude Code не найден"));
}

#[tokio::test]
async fn discover_reports_a_protocol_that_is_not_recognized() {
    let mut env = Env::new();
    env.mode = Some("init-error");
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.auth, AuthState::Unknown);
    let detail = found.detail.unwrap();
    assert!(
        detail.contains("2.0.31") && detail.contains("поддерживается 2.0.0–2.x"),
        "{detail}"
    );
}

#[tokio::test]
async fn no_chat_with_an_unsupported_version_or_a_missing_program() {
    let mut env = Env::new();
    env.version = Some("1.0.1");
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::UNSUPPORTED_VERSION);
    assert!(error.message.contains("1.0.1 не поддерживается"));
    // The process never started: no argv was written.
    assert!(!env.args_file().exists());
    env.version = None;
    env.executable = env.dir.path().join("missing");
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::NOT_INSTALLED);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&env.executable, "").unwrap();
        std::fs::set_permissions(&env.executable, std::fs::Permissions::from_mode(0o644)).unwrap();
        let harness = env.harness();
        let found = harness.discover().await.unwrap();
        assert!(found.installed);
        assert!(found.detail.unwrap().contains("Permission denied"));
        let error = harness
            .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, code::PERMISSION_DENIED);
    }
}

#[tokio::test]
async fn fixture_thinking_start_is_emitted_before_the_delayed_first_delta() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t-fixture", "fixture-thinking");
    let started = tokio::time::timeout(
        Duration::from_millis(2000),
        until(&mut events, |event| {
            matches!(event, HarnessEvent::ReasoningDelta { .. })
        }),
    )
    .await
    .expect("thinking block start must arrive before its first delayed delta");
    let id = match started.last().unwrap() {
        HarnessEvent::ReasoningDelta {
            message_id, text, ..
        } => {
            assert!(text.is_empty());
            message_id.clone()
        }
        _ => unreachable!(),
    };
    if std::env::var_os("HOH_C9B_TRACE").is_some() {
        println!("C9B_START:{id}");
    }
    let delta = until(&mut events, |event| {
        matches!(event, HarnessEvent::ReasoningDelta { .. })
    })
    .await;
    assert!(
        matches!(delta.last(), Some(HarnessEvent::ReasoningDelta { message_id, .. }) if message_id == &id)
    );
    if std::env::var_os("HOH_C9B_TRACE").is_some() {
        println!("C9B_DELTA:{id}");
    }
    until(&mut events, turn_end).await;
}

#[tokio::test]
async fn redacted_thinking_start_emits_empty_reasoning_before_later_events() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t-redacted", "redacted-thinking");
    let seen = until(&mut events, turn_end).await;
    let reasoning: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ReasoningDelta {
                message_id, text, ..
            } => Some((message_id.as_str(), text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning.len(), 1);
    assert_eq!(reasoning[0].1, "");
    assert!(reasoning[0].0.ends_with(":2"));
}

#[tokio::test]
async fn a_turn_streams_reasoning_and_text_and_completes() {
    let env = Env::new();
    let Started {
        result,
        session,
        mut events,
    } = start(&env, None).await;
    assert!(!result.resumed);
    prompt(&session, "t1", "hello");
    let seen = until(&mut events, turn_end).await;
    assert!(matches!(&seen[0], HarnessEvent::TurnStarted { turn_id } if turn_id == "t1"));
    let deltas: String = seen
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, "Hello");
    let delta_id = seen.iter().find_map(|e| match e {
        HarnessEvent::TextDelta { message_id, .. } => Some(message_id.clone()),
        _ => None,
    });
    let final_id = seen.iter().find_map(|e| match e {
        HarnessEvent::TextFinal {
            message_id, text, ..
        } if text == "Hello" => Some(message_id.clone()),
        _ => None,
    });
    assert!(delta_id.is_some());
    assert_eq!(delta_id, final_id, "the final text replaces its own deltas");
    let thinking = seen.iter().find_map(|e| match e {
        HarnessEvent::ReasoningDelta {
            message_id, text, ..
        } => Some((message_id.clone(), text.clone())),
        _ => None,
    });
    let thinking_final = seen.iter().find_map(|e| match e {
        HarnessEvent::ReasoningFinal { message_id, .. } => Some(message_id.clone()),
        _ => None,
    });
    assert_eq!(thinking.as_ref().map(|t| t.1.as_str()), Some(""));
    let reasoning: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ReasoningDelta {
                message_id, text, ..
            } => Some((message_id.as_str(), text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning.len(), 2);
    assert_eq!(reasoning[0].1, "");
    assert_eq!(reasoning[1].1, "pondering");
    assert_eq!(reasoning[0].0, reasoning[1].0);
    assert_eq!(thinking.map(|t| t.0), thinking_final);
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "t1")
    );
    // The safe defaults of the launch line.
    let args = env.args();
    for expected in [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ] {
        assert!(args.contains(&expected.to_owned()), "{expected}: {args:?}");
    }
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "default");
    assert!(!args.iter().any(|a| a.contains("dangerously")));
    let at = args.iter().position(|a| a == "--session-id").unwrap();
    assert_eq!(args[at + 1], String::from(result.native_session_id));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn telemetry_keeps_raw_usage_safe_mcp_and_background_provenance() {
    let env = Env::new();
    let Started {
        result,
        session,
        mut events,
    } = start(&env, None).await;
    prompt(&session, "t-telemetry", "telemetry");
    let seen = until(&mut events, turn_end).await;
    let records: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::Telemetry { record } => Some(record),
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 9, "{seen:#?}");
    for rejected in ["tasks-mixed-telemetry", "tasks-malformed-telemetry"] {
        assert!(
            records
                .iter()
                .all(|record| record.provenance.source_id.as_deref() != Some(rejected)),
            "an incomplete roster must emit no snapshot: {seen:#?}"
        );
    }
    assert!(records.iter().all(|record| {
        !String::from(record.provenance.native_session_id.clone()).is_empty()
            && !record.provenance.launch_id.is_empty()
    }));
    for (index, record) in records.iter().enumerate() {
        let expected_turn = matches!(index, 1 | 2 | 3 | 8).then_some("t-telemetry");
        assert_eq!(
            record.provenance.turn_id.as_deref(),
            expected_turn,
            "system/background telemetry must not be attributed to the active prompt"
        );
    }
    assert!(
        records
            .iter()
            .all(|record| record.provenance.launch_id == records[0].provenance.launch_id)
    );

    match &records[0].payload {
        HarnessTelemetry::McpServers { servers } => {
            assert_eq!(servers.len(), 2);
            assert_eq!(servers[0].name, "codex");
            assert_eq!(servers[0].status.as_deref(), Some("connected"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        &records[1].payload,
        HarnessTelemetry::AssistantUsage { usage }
            if usage.input_tokens == Some(11)
                && usage.output_tokens == Some(3)
                && usage.cache_read_input_tokens == Some(5)
                && usage.cache_creation_input_tokens.is_none()
    ));
    for record in &records[2..=3] {
        assert!(matches!(
            &record.payload,
            HarnessTelemetry::AssistantUsage { .. }
        ));
        assert_eq!(
            record.provenance.source_id, None,
            "an id-less assistant frame must not get an invented source id"
        );
    }
    assert!(matches!(
        &records[4].payload,
        HarnessTelemetry::BackgroundTask { update }
            if update.subtype == "task_started"
                && update.task.task_id == "task-1"
                && update.task.run_id.as_deref() == Some("run-main")
                && update.is_backgrounded == Some(true)
    ));
    assert!(matches!(
        &records[5].payload,
        HarnessTelemetry::BackgroundTask { update }
            if update.subtype == "task_progress"
                && update.workflow_progress.len() == 2
                && update.workflow_progress[1].agent_id.as_deref() == Some("agent-1")
    ));
    assert!(matches!(
        &records[6].payload,
        HarnessTelemetry::BackgroundTask { update }
            if update.subtype == "task_notification"
                && update.status.as_deref() == Some("completed")
    ));
    assert!(matches!(
        &records[7].payload,
        HarnessTelemetry::BackgroundTasksSnapshot { tasks } if tasks.is_empty()
    ));
    match &records[8].payload {
        HarnessTelemetry::ResultUsage {
            usage,
            model_usage,
            total_cost_usd,
            user_message_uuids,
            ..
        } => {
            assert_eq!(
                usage.as_ref().and_then(|usage| usage.input_tokens),
                Some(13)
            );
            let ledger = model_usage.as_ref().expect("modelUsage field was present");
            assert_eq!(ledger.len(), 1);
            assert_eq!(ledger[0].model, "stub-model");
            assert_eq!(ledger[0].input_tokens, Some(20));
            assert_eq!(ledger[0].context_window, Some(200_000));
            assert_eq!(ledger[0].cost_usd, Some(0.125));
            assert_eq!(*total_cost_usd, Some(0.25));
            assert_eq!(user_message_uuids.len(), 1);
        }
        other => panic!("{other:?}"),
    }

    let encoded = serde_json::to_string(&records).unwrap();
    for secret in [
        "secret-command",
        "secret-token",
        "secret-arg",
        "secret-output",
    ] {
        assert!(
            !encoded.contains(secret),
            "unsafe MCP/task field leaked: {encoded}"
        );
    }
    let first_launch = records[0].provenance.launch_id.clone();
    let native = String::from(result.native_session_id);
    session.terminate(Duration::from_millis(500)).await;

    let Started {
        result,
        session,
        mut events,
    } = start(&env, Some(&native)).await;
    assert!(result.resumed);
    assert_eq!(String::from(result.native_session_id), native);
    prompt(&session, "t-resumed-telemetry", "telemetry");
    let resumed = until(&mut events, turn_end).await;
    let resumed_record = resumed.iter().find_map(|event| match event {
        HarnessEvent::Telemetry { record } => Some(record),
        _ => None,
    });
    let resumed_record = resumed_record.expect("resumed telemetry");
    assert_ne!(resumed_record.provenance.launch_id, first_launch);
    assert_eq!(
        String::from(resumed_record.provenance.native_session_id.clone()),
        native
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn late_parented_assistant_usage_keeps_its_origin_turn() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t-origin", "telemetry-parent");
    let origin = until(&mut events, turn_end).await;
    assert!(origin.iter().any(|event| matches!(
        event,
        HarnessEvent::Telemetry { record }
            if record.provenance.source_id.as_deref() == Some("parent-message")
                && record.provenance.turn_id.as_deref() == Some("t-origin")
    )));

    prompt(&session, "t-next", "telemetry-late-parent");
    let late = until(&mut events, turn_end).await;
    let turn_of = |source: &str| {
        late.iter().find_map(|event| match event {
            HarnessEvent::Telemetry { record }
                if record.provenance.source_id.as_deref() == Some(source) =>
            {
                Some(record.provenance.turn_id.as_deref())
            }
            _ => None,
        })
    };
    assert_eq!(turn_of("late-known"), Some(Some("t-origin")), "{late:#?}");
    assert_eq!(turn_of("late-unknown"), Some(None), "{late:#?}");
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn stops_only_the_matching_native_task_and_keeps_other_work_alive() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t-native-stop", "native-stop-tasks");
    let started = until(&mut events, turn_end).await;
    assert!(session.has_running_subagents());
    for id in ["fixture-alpha", "fixture-beta"] {
        assert!(started.iter().any(|event| matches!(event,
            HarnessEvent::Telemetry { record }
                if matches!(&record.payload, HarnessTelemetry::BackgroundTask { update }
                    if update.subtype == "task_started" && update.task.task_id == id)
        )));
    }
    assert!(
        session
            .stop_native_task("fixture-alpha".into(), "toolu-fixture-beta".into())
            .await
            .is_err()
    );
    for id in ["fixture-alpha", "fixture-beta"] {
        session
            .stop_native_task(id.into(), format!("toolu-{id}"))
            .await
            .unwrap();
        until(&mut events, |event| {
            matches!(event,
                HarnessEvent::Telemetry { record }
                    if matches!(&record.payload, HarnessTelemetry::BackgroundTask { update }
                        if update.task.task_id == id && update.status.as_deref() == Some("stopped"))
            )
        })
        .await;
        assert!(
            session
                .stop_native_task(id.into(), format!("toolu-{id}"))
                .await
                .is_err()
        );
    }
    assert!(!session.has_running_subagents());
    prompt(&session, "t-parent-still-runs", "hello");
    assert!(
        until(&mut events, turn_end)
            .await
            .iter()
            .any(|event| matches!(event, HarnessEvent::TurnCompleted { .. }))
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn task_runs_and_typed_updates_remain_distinguishable() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t-tasks", "telemetry-tasks");
    let seen = until(&mut events, turn_end).await;
    let records: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::Telemetry { record } => Some(record),
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 6, "{seen:#?}");
    let lifecycle_runs: Vec<_> = records[..3]
        .iter()
        .filter_map(|record| match &record.payload {
            HarnessTelemetry::BackgroundTask { update } => update.task.run_id.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(lifecycle_runs, ["run-1", "run-1", "run-2"]);
    assert!(matches!(
        &records[3].payload,
        HarnessTelemetry::BackgroundTaskUpdated { task_id, run_id, patch }
            if task_id == "same-task"
                && run_id.as_deref() == Some("run-1")
                && patch.status.as_deref() == Some("completed")
                && patch.end_time == Some(17)
    ));
    assert!(matches!(
        &records[4].payload,
        HarnessTelemetry::BackgroundTaskUpdated { run_id, patch, .. }
            if run_id.as_deref() == Some("run-2") && patch.background == Some(false)
    ));
    assert!(matches!(
        &records[5].payload,
        HarnessTelemetry::BackgroundTaskUpdated { run_id, patch, .. }
            if run_id.as_deref() == Some("run-2") && patch.background == Some(true)
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_allowed_command_runs_and_a_denied_one_is_declined() {
    for allow in [true, false] {
        let env = Env::new();
        let Started {
            session,
            mut events,
            ..
        } = start(&env, None).await;
        prompt(&session, "t1", "run: echo hi");
        let seen = until(&mut events, |e| {
            matches!(e, HarnessEvent::ApprovalRequested { .. })
        })
        .await;
        let request = match seen.last() {
            Some(HarnessEvent::ApprovalRequested {
                request_id,
                item_id,
                action,
                ..
            }) => {
                assert_eq!(item_id.as_deref(), Some("toolu_1"));
                assert!(
                    matches!(action, HarnessAction::Command { command, .. } if command == "echo hi")
                );
                request_id.clone()
            }
            other => panic!("{other:?}"),
        };
        assert!(
            seen.iter().any(
                |e| matches!(e, HarnessEvent::ItemStarted { item_id, .. } if item_id == "toolu_1")
            ),
            "the step starts before it is asked about"
        );
        let decision = if allow {
            ApprovalDecision::Allow
        } else {
            ApprovalDecision::Deny
        };
        assert!(session.can_allow_for_session("hoh-1", &request));
        assert!(!session.can_allow_for_session("other-chat", &request));
        respond(&session, &request, HarnessResponse::Approval { decision });
        let rest = until(&mut events, turn_end).await;
        let completed = rest.iter().find_map(|e| match e {
            HarnessEvent::ItemCompleted {
                outcome, output, ..
            } => Some((*outcome, output.clone())),
            _ => None,
        });
        if allow {
            assert_eq!(
                completed,
                Some((ItemOutcome::Completed, Some("ran: echo hi".into())))
            );
        } else {
            let (outcome, output) = completed.unwrap();
            assert_eq!(outcome, ItemOutcome::Declined);
            assert_eq!(output.as_deref(), Some("User declined tool execution."));
        }
        assert!(matches!(
            rest.last(),
            Some(HarnessEvent::TurnCompleted { .. })
        ));
        session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn a_file_edit_is_asked_about_as_a_file_change() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "edit: src/lib.rs");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    match seen.last() {
        Some(HarnessEvent::ApprovalRequested {
            action: HarnessAction::FileChange { changes },
            ..
        }) => {
            assert_eq!(changes[0].path, "src/lib.rs");
        }
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_question_reaches_the_user_and_the_answer_goes_back() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::QuestionAsked { .. })
    })
    .await;
    let (request, question) = match seen.last() {
        Some(HarnessEvent::QuestionAsked {
            request_id,
            questions,
            ..
        }) => (request_id.clone(), questions[0].clone()),
        other => panic!("{other:?}"),
    };
    assert_eq!(question.question, "Which?");
    assert_eq!(question.header.as_deref(), Some("Pick"));
    assert_eq!(question.options.len(), 2);
    respond(
        &session,
        &request,
        HarnessResponse::Answer {
            answers: vec![QuestionAnswer {
                id: question.id,
                selected: vec!["B".into()],
                custom: None,
            }],
        },
    );
    let rest = until(&mut events, turn_end).await;
    let text = rest.iter().find_map(|e| match e {
        HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text.as_deref(), Some("answers={\"Which?\":\"B\"}"));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn interrupt_during_a_command_aborts_the_turn_and_closes_the_step() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "long");
    until(&mut events, |e| {
        matches!(e, HarnessEvent::ItemStarted { .. })
    })
    .await;
    session.interrupt().await.unwrap();
    let rest = until(&mut events, turn_end).await;
    assert!(rest.iter().any(|e| matches!(
        e,
        HarnessEvent::ItemCompleted {
            outcome: ItemOutcome::Interrupted,
            ..
        }
    )));
    assert!(matches!(rest.last(), Some(HarnessEvent::TurnAborted { turn_id }) if turn_id == "t1"));
    session.terminate(Duration::from_millis(500)).await;
}

/// Живой пилот 22.11 (i12b): a result of a turn the CLI ran on its own — the notification of a
/// background command lost with the old process, a wake — does not end the prompt's turn; the
/// turn ends with the prompt's own answer. Before, the first result closed the turn at once and
/// the answer came between turns.
#[tokio::test]
async fn a_result_of_another_turn_does_not_end_the_prompts_turn() {
    for scenario in ["wake-first", "wake-turn-first"] {
        let env = Env::new();
        let Started {
            session,
            mut events,
            ..
        } = start(&env, None).await;
        prompt(&session, "t1", scenario);
        let seen = until(&mut events, turn_end).await;
        let ends: Vec<&HarnessEvent> = seen.iter().filter(|event| turn_end(event)).collect();
        assert!(
            matches!(ends.as_slice(), [HarnessEvent::TurnCompleted { turn_id }] if turn_id == "t1"),
            "{scenario}: {seen:?}"
        );
        let answer = seen
            .iter()
            .any(|event| matches!(event, HarnessEvent::TextFinal { text, .. } if text == "Hello"));
        assert!(
            answer,
            "{scenario}: the turn ended before its answer: {seen:?}"
        );
        let background_usage = seen.iter().find_map(|event| match event {
            HarnessEvent::Telemetry { record }
                if matches!(
                    &record.payload,
                    HarnessTelemetry::ResultUsage { origin, .. }
                        if origin.as_deref() == Some("task-notification")
                ) =>
            {
                Some(record)
            }
            _ => None,
        });
        assert_eq!(
            background_usage.and_then(|record| record.provenance.turn_id.as_deref()),
            None,
            "{scenario}: a background result must not be attributed to t1"
        );
        // The next prompt is a turn of its own, answered and ended once.
        prompt(&session, "t2", "hello");
        let next = until(&mut events, turn_end).await;
        assert!(
            matches!(next.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "t2"),
            "{scenario}: {next:?}"
        );
        session.terminate(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn a_failed_result_fails_the_turn() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "failure");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::TurnFailed { error, .. }) => assert_eq!(error.message, "boom"),
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_session_resumes_by_its_native_id_and_a_missing_one_is_reported() {
    let env = Env::new();
    let first = start(&env, None).await;
    let native = String::from(first.result.native_session_id.clone());
    first.session.terminate(Duration::from_millis(500)).await;

    let second = start(&env, Some(&native)).await;
    assert!(second.result.resumed);
    assert_eq!(
        String::from(second.result.native_session_id.clone()),
        native
    );
    let args = env.args();
    let at = args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(args[at + 1], native);
    assert!(!args.contains(&"--session-id".to_owned()));
    second.session.terminate(Duration::from_millis(500)).await;

    let error = env
        .harness()
        .start_or_resume(params(
            env.dir.path(),
            Some("00000000-0000-4000-8000-00000000105e"),
            HarnessPolicy::default(),
        ))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::SESSION_NOT_FOUND);
}

#[tokio::test]
async fn garbage_on_stdout_ends_the_session_as_a_protocol_error() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "garbage");
    let seen = until(&mut events, turn_end).await;
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::SessionEnded {
            reason: EndReason::ProtocolError,
            ..
        })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn garbage_before_initialize_fails_the_start() {
    let mut env = Env::new();
    env.mode = Some("garbage-start");
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::PROTOCOL);
    assert!(error.message.contains("поддерживается 2.0.0–2.x"));
    assert!(
        error.message.contains("stdout line is not a JSON object"),
        "the cause is named: {}",
        error.message
    );
}

#[tokio::test]
async fn a_cli_that_never_answers_initialize_fails_the_start() {
    let mut env = Env::new();
    env.mode = Some("silent");
    env.init_timeout = Duration::from_millis(300);
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::TIMEOUT);
    assert!(error.message.contains("нет ответа на initialize"));
}

#[tokio::test]
async fn discovery_names_the_bounded_initialize_timeout() {
    let mut env = Env::new();
    env.mode = Some("silent");
    env.init_timeout = Duration::from_millis(50);
    let found = env.harness().discover().await.unwrap();
    assert_eq!(
        found.failure,
        Some(DiscoveryFailure::Timeout {
            operation: DiscoveryOperation::Initialize,
            timeout_seconds: 1,
        })
    );
}

#[tokio::test]
async fn a_cli_that_dies_at_start_reports_its_stderr() {
    let mut env = Env::new();
    env.mode = Some("crash-start");
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::PROTOCOL);
    assert!(error.message.contains("boot failure"), "{}", error.message);
}

#[tokio::test]
async fn a_crash_in_a_turn_ends_the_session_with_the_exit_code() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "crash");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::SessionEnded {
            reason,
            exit_code,
            message,
        }) => {
            assert_eq!(*reason, EndReason::Crashed);
            assert_eq!(*exit_code, Some(3));
            assert!(
                message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("stub crashed")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn stderr_is_kept_for_diagnostics() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "stderr");
    until(&mut events, turn_end).await;
    for _ in 0..50 {
        if session.diagnostics().contains("something odd") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        session
            .diagnostics()
            .contains("stub warning: something odd")
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn approval_never_is_refused_and_no_mode_gets_a_way_around_the_questions() {
    let env = Env::new();
    for sandbox in [SandboxMode::WorkspaceWrite, SandboxMode::ReadOnly] {
        let error = env
            .harness()
            .start_or_resume(params(
                env.dir.path(),
                None,
                HarnessPolicy {
                    sandbox,
                    approval: ApprovalMode::Never,
                    ..HarnessPolicy::default()
                },
            ))
            .await
            .err()
            .expect("approval never is off");
        assert_eq!(error.code, code::ESCALATION_DENIED);
        assert!(
            error.message.contains("пока недоступен"),
            "{}",
            error.message
        );
    }
    assert!(!env.args_file().exists(), "the CLI was not even started");

    // Default: `default` mode and the callback over stdio.
    let started = start_with(&env, None, HarnessPolicy::default()).await;
    let args = env.args();
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "default");
    let at = args
        .iter()
        .position(|a| a == "--permission-prompt-tool")
        .unwrap();
    assert_eq!(args[at + 1], "stdio");
    assert!(
        !args
            .iter()
            .any(|a| a.contains("bypass") || a.contains("dangerously"))
    );
    // Without folder trust, only the human's settings apply.
    let at = args.iter().position(|a| a == "--setting-sources").unwrap();
    assert_eq!(args[at + 1], "user");
    started.session.terminate(Duration::from_millis(500)).await;

    // Read-only: `default` (a read outside the folder is a question), only the read tools, and no
    // `--allowedTools` that would answer "yes" to any read.
    let started = start_with(
        &env,
        None,
        HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            ..HarnessPolicy::default()
        },
    )
    .await;
    let args = env.args();
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "default");
    assert!(!args.contains(&"--allowedTools".to_owned()));
    assert!(!args.contains(&"--disallowedTools".to_owned()));
    // The tools of writing are not merely unapproved: the CLI is not given them at all.
    let at = args.iter().position(|a| a == "--tools").expect("--tools");
    assert_eq!(args[at + 1], "Read,Glob,Grep,LS,NotebookRead,TodoWrite");
    assert!(
        !args
            .iter()
            .any(|a| a.contains("bypass") || a.contains("dangerously") || a == "dontAsk")
    );
    started.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_missing_working_folder_is_not_reported_as_a_missing_program() {
    let env = Env::new();
    let gone = env.dir.path().join("deleted-folder");
    let error = env
        .harness()
        .start_or_resume(params(&gone, None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert_ne!(error.code, code::NOT_INSTALLED);
    assert!(
        !error.message.contains("Claude Code не найден"),
        "{}",
        error.message
    );
    assert!(error.message.contains("Рабочая папка"), "{}", error.message);
}

#[tokio::test]
async fn the_reason_of_a_request_is_the_decision_reason_not_the_title() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run-reason");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    match seen.last() {
        Some(HarnessEvent::ApprovalRequested { reason, .. }) => {
            assert_eq!(reason.as_deref(), Some("Not in allowlist"));
        }
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_withdrawn_request_is_resolved() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "withdraw");
    let seen = until(&mut events, turn_end).await;
    let asked = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::ApprovalRequested { .. }));
    let resolved = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::RequestResolved { .. }));
    assert!(asked.is_some() && resolved > asked, "{seen:?}");
    // The request is gone: answering it now is refused.
    let request = match &seen[asked.unwrap()] {
        HarnessEvent::ApprovalRequested { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };
    let late = session
        .respond(RespondParams {
            session_id: "hoh-1".into(),
            request_id: request,
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        })
        .await;
    assert_eq!(late.unwrap_err().code, code::PROTOCOL);
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_cancelled_permission_request_denies_with_interrupt() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run: echo hi");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let HarnessEvent::ApprovalRequested { request_id, .. } = seen.last().unwrap() else {
        panic!()
    };
    respond(&session, request_id, HarnessResponse::Cancelled);
    let rest = until(&mut events, turn_end).await;
    let output = rest.iter().find_map(|e| match e {
        HarnessEvent::ItemCompleted {
            outcome: ItemOutcome::Declined,
            output,
            ..
        } => output.clone(),
        _ => None,
    });
    assert_eq!(
        output.as_deref(),
        Some("User cancelled tool execution. [interrupt]")
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_cancelled_question_is_a_plain_deny() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::QuestionAsked { .. })
    })
    .await;
    let HarnessEvent::QuestionAsked { request_id, .. } = seen.last().unwrap() else {
        panic!()
    };
    respond(&session, request_id, HarnessResponse::Cancelled);
    let rest = until(&mut events, turn_end).await;
    assert!(matches!(
        rest.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_answer_of_the_wrong_kind_is_refused_and_the_request_stays_open() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run: echo hi");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let HarnessEvent::ApprovalRequested { request_id, .. } = seen.last().unwrap() else {
        panic!()
    };
    let wrong = session
        .respond(RespondParams {
            session_id: "hoh-1".into(),
            request_id: request_id.clone(),
            response: HarnessResponse::Answer { answers: vec![] },
        })
        .await;
    assert_eq!(wrong.unwrap_err().code, code::PROTOCOL);
    let unknown = session
        .respond(RespondParams {
            session_id: "hoh-1".into(),
            request_id: "no-such-request".into(),
            response: HarnessResponse::Cancelled,
        })
        .await;
    assert_eq!(unknown.unwrap_err().code, code::PROTOCOL);
    respond(
        &session,
        request_id,
        HarnessResponse::Approval {
            decision: ApprovalDecision::Allow,
        },
    );
    let rest = until(&mut events, turn_end).await;
    assert!(matches!(
        rest.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_second_prompt_during_a_turn_is_refused() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run: echo hi");
    until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let second = session
        .prompt(PromptParams {
            session_id: "hoh-1".into(),
            turn_id: "t2".into(),
            text: "hello".into(),
            ..Default::default()
        })
        .await;
    assert_eq!(second.unwrap_err().code, code::HARNESS);
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_failed_tool_result_fails_the_step() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "toolfail");
    let seen = until(&mut events, turn_end).await;
    assert!(seen.iter().any(|e| matches!(
        e,
        HarnessEvent::ItemCompleted { outcome: ItemOutcome::Failed, output: Some(o), .. } if o == "exit 1"
    )));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn text_of_a_subagent_is_a_parented_answer_not_root_text() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "subagent");
    let seen = until(&mut events, turn_end).await;
    let finals: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TextFinal {
                text,
                parent_item_id,
                ..
            } => Some((text.as_str(), parent_item_id.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(finals, [("hidden", Some("toolu_p")), ("shown", None)]);
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn the_session_id_the_cli_reports_is_used_for_later_prompts() {
    let mut env = Env::new();
    env.mode = Some("rename");
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "hello");
    let seen = until(&mut events, turn_end).await;
    assert!(seen.iter().any(|e| matches!(
        e,
        HarnessEvent::NativeSession { native_session_id } if native_session_id.as_ref() == "renamed-session"
    )));
    prompt(&session, "t2", "hello");
    until(&mut events, turn_end).await;
    let log = std::fs::read_to_string(env.dir.path().join("prompt-sessions")).unwrap();
    let ids: Vec<_> = log.lines().collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[1], "renamed-session");
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_process_killed_by_a_signal_names_the_signal() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "kill-self");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::SessionEnded {
            reason,
            message,
            exit_code,
        }) => {
            assert_eq!(*reason, EndReason::Crashed);
            assert_eq!(*exit_code, None);
            assert_eq!(
                message.as_deref(),
                Some("Claude Code process terminated by signal SIGABRT")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn child_results_after_the_parent_result_keep_their_own_tools() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "late-child-tools");
    let parent = until(&mut events, turn_end).await;
    let children: Vec<_> = parent
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ItemStarted {
                item_id,
                parent_item_id: Some(parent),
                ..
            } => Some((parent.as_str(), item_id.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(children.len(), 2);
    assert_ne!(children[0].1, children[1].1);
    let messages: Vec<_> = parent
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::TextFinal {
                message_id,
                parent_item_id: Some(_),
                ..
            } => Some(message_id),
            _ => None,
        })
        .collect();
    assert_eq!(messages.len(), 2);
    assert_ne!(messages[0], messages[1]);
    for (owner, key) in children {
        let next = until(&mut events, |event| matches!(event, HarnessEvent::SubagentUpdated { update } if update.item.is_some())).await;
        let Some(HarnessEvent::SubagentUpdated { update }) = next.last() else {
            panic!("lost late child results")
        };
        let item = update.item.as_ref().unwrap();
        assert_eq!(update.id, owner);
        assert_eq!(item.id, key);
        assert_eq!(
            item.text,
            if owner == "toolu_a" {
                "alpha result"
            } else {
                "beta result"
            }
        );
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_step_and_approval_of_a_subagent_keep_their_parent() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "subagent-tool");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::ApprovalRequested {
            request_id,
            item_id,
            parent_item_id,
            ..
        }) => {
            assert_eq!(item_id.as_deref(), Some("toolu_sub"));
            assert_eq!(parent_item_id.as_deref(), Some("toolu_p"));
            request_id.clone()
        }
        other => panic!("{other:?}"),
    };
    respond(
        &session,
        &request,
        HarnessResponse::Approval {
            decision: ApprovalDecision::Allow,
        },
    );
    let rest = until(&mut events, turn_end).await;
    let steps: Vec<_> = seen
        .iter()
        .chain(rest.iter())
        .filter_map(|event| match event {
            HarnessEvent::ItemStarted {
                item_id,
                parent_item_id,
                ..
            }
            | HarnessEvent::ItemCompleted {
                item_id,
                parent_item_id,
                ..
            } => Some((item_id.as_str(), parent_item_id.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("toolu_sub", Some("toolu_p")),
            ("toolu_sub", Some("toolu_p"))
        ],
        "{seen:?} {rest:?}"
    );
    assert!(matches!(
        rest.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn ending_the_session_releases_the_open_requests() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run: echo hi");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::ApprovalRequested { request_id, .. }) => request_id.clone(),
        other => panic!("{other:?}"),
    };
    session.terminate(Duration::from_millis(500)).await;
    let rest = until(&mut events, |e| {
        matches!(e, HarnessEvent::RequestResolved { .. })
    })
    .await;
    assert!(matches!(
        rest.last(),
        Some(HarnessEvent::RequestResolved { request_id }) if *request_id == request
    ));
}

#[tokio::test]
async fn a_process_that_dies_releases_the_open_requests_before_the_end() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "ask-abort");
    let seen = until(&mut events, turn_end).await;
    let resolved = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::RequestResolved { .. }));
    assert!(resolved.is_some(), "{seen:?}");
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::SessionEnded { .. })
    ));
}

#[tokio::test]
async fn the_answer_to_a_request_carries_an_object_and_the_tool_use_id() {
    for (decision, behavior, class) in [
        (ApprovalDecision::Allow, "allow", "user_temporary"),
        (ApprovalDecision::AllowForSession, "allow", "user_permanent"),
        (ApprovalDecision::Deny, "deny", "user_reject"),
    ] {
        let env = Env::new();
        let Started {
            session,
            mut events,
            ..
        } = start(&env, None).await;
        prompt(&session, "t1", "echo-decision");
        let seen = until(&mut events, |e| {
            matches!(e, HarnessEvent::ApprovalRequested { .. })
        })
        .await;
        let request = match seen.last() {
            Some(HarnessEvent::ApprovalRequested { request_id, .. }) => request_id.clone(),
            other => panic!("{other:?}"),
        };
        assert!(session.can_allow_for_session("hoh-1", &request));
        assert!(!session.can_allow_for_session("other-chat", &request));
        respond(&session, &request, HarnessResponse::Approval { decision });
        let rest = until(&mut events, turn_end).await;
        let shown = rest
            .iter()
            .find_map(|e| match e {
                HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        let answer: serde_json::Value = serde_json::from_str(&shown).unwrap();
        assert_eq!(answer["behavior"], behavior);
        assert_eq!(answer["toolUseID"], "toolu_e");
        assert_eq!(answer["decisionClassification"], class);
        if decision == ApprovalDecision::AllowForSession {
            assert_eq!(
                answer["updatedPermissions"],
                serde_json::json!([{
                    "type":"addRules", "rules":[{"toolName":"Bash"}], "behavior":"allow", "destination":"session"
                }])
            );
        } else {
            assert!(answer.get("updatedPermissions").is_none());
        }
        if behavior == "allow" {
            assert_eq!(answer["updatedInput"], serde_json::json!({}));
        }
        session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn an_interrupted_step_keeps_the_output_of_its_own_result() {
    // The output is the tool's own `[Request interrupted by user]`: the step was closed by its
    // `tool_result` (with `tool_result_meta`), not by the end of the turn.
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "long");
    until(&mut events, |e| {
        matches!(e, HarnessEvent::ItemStarted { .. })
    })
    .await;
    session.interrupt().await.unwrap();
    let rest = until(&mut events, turn_end).await;
    let closed: Vec<_> = rest
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::ItemCompleted {
                outcome, output, ..
            } => Some((*outcome, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        closed,
        [(
            ItemOutcome::Interrupted,
            Some("[Request interrupted by user]".to_owned())
        )]
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_written_file_is_an_add_when_it_is_new_and_an_update_when_it_exists() {
    use hoh_external_harness::FileChangeKind;
    for (file, existing, kind) in [
        ("fresh.txt", false, FileChangeKind::Add),
        ("old.txt", true, FileChangeKind::Update),
    ] {
        let env = Env::new();
        if existing {
            std::fs::write(env.dir.path().join(file), "x").unwrap();
        }
        let Started {
            session,
            mut events,
            ..
        } = start(&env, None).await;
        prompt(&session, "t1", &format!("write: {file}"));
        let seen = until(&mut events, |e| {
            matches!(e, HarnessEvent::ApprovalRequested { .. })
        })
        .await;
        match seen.last() {
            Some(HarnessEvent::ApprovalRequested {
                action: HarnessAction::FileChange { changes },
                ..
            }) => assert_eq!(changes[0].kind, kind, "{file}"),
            other => panic!("{other:?}"),
        }
        session.terminate(Duration::from_millis(500)).await;
    }
}

#[test]
fn the_debug_of_the_config_hides_the_values_of_the_environment() {
    let config = ClaudeConfig {
        extra_env: vec![("ANTHROPIC_API_KEY".into(), "sk-secret-value".into())],
        ..ClaudeConfig::default()
    };
    let shown = format!("{config:?}");
    assert!(shown.contains("ANTHROPIC_API_KEY"), "{shown}");
    assert!(!shown.contains("sk-secret-value"), "{shown}");
}

async fn start_with(env: &Env, model: Option<&str>, policy: HarnessPolicy) -> Started {
    let mut p = params(env.dir.path(), None, policy);
    p.model = model.map(Into::into);
    env.harness()
        .start_with_access(p, env.access)
        .await
        .map_err(|e| e.message)
        .unwrap()
}

#[tokio::test]
async fn the_chosen_model_reaches_the_command_line() {
    let env = Env::new();
    let started = start_with(&env, Some("sonnet"), HarnessPolicy::default()).await;
    let args = env.args();
    let at = args.iter().position(|a| a == "--model").unwrap();
    assert_eq!(args[at + 1], "sonnet");
    started.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn confirm_keeps_web_tools_behind_the_permission_prompt() {
    use hoh_external_harness::NetworkAccess;
    let env = Env::new();
    let started = start_with(
        &env,
        None,
        HarnessPolicy {
            network: NetworkAccess::Denied,
            ..HarnessPolicy::default()
        },
    )
    .await;
    let args = env.args();
    assert!(!args.contains(&"--disallowedTools".to_owned()));
    assert!(args.contains(&"--permission-prompt-tool".to_owned()));
    started.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_unknown_control_request_is_answered_with_an_error() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "unknown-request");
    let seen = until(&mut events, turn_end).await;
    let shown = seen
        .iter()
        .find_map(|e| match e {
            HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(answer["subtype"], "error");
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_withdrawn_question_is_resolved() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "withdraw-question");
    let seen = until(&mut events, turn_end).await;
    let asked = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::QuestionAsked { .. }));
    let resolved = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::RequestResolved { .. }));
    assert!(asked.is_some() && resolved > asked, "{seen:?}");
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_request_left_open_at_the_end_of_the_turn_is_resolved() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "leave-open");
    let seen = until(&mut events, turn_end).await;
    let resolved = seen
        .iter()
        .position(|e| matches!(e, HarnessEvent::RequestResolved { .. }));
    assert!(resolved.is_some(), "{seen:?}");
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_stream_delta_of_a_subagent_keeps_the_parent() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "subagent-stream");
    let seen = until(&mut events, turn_end).await;
    assert!(seen.iter().any(|e| matches!(
        e,
        HarnessEvent::TextDelta { text, parent_item_id: Some(parent), .. }
            if text == "hidden-delta" && parent == "toolu_p"
    )));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn two_parallel_subagents_keep_parent_order_text_steps_results_and_outcomes() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "parallel-subagents");
    let seen = until(&mut events, turn_end).await;
    let routed: Vec<String> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::TextFinal {
                text,
                parent_item_id: Some(parent),
                ..
            } => Some(format!("{parent}:text:{text}")),
            HarnessEvent::ItemStarted {
                item_id,
                parent_item_id: Some(parent),
                ..
            } => Some(format!("{parent}:start:{item_id}")),
            HarnessEvent::ItemCompleted {
                item_id,
                output,
                parent_item_id: Some(parent),
                ..
            } => Some(format!(
                "{parent}:result:{item_id}:{}",
                output.as_deref().unwrap_or_default()
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        routed,
        [
            "toolu_alpha:text:alpha note",
            "toolu_alpha:start:toolu_alpha_read",
            "toolu_beta:text:beta note",
            "toolu_beta:start:toolu_beta_grep",
            "toolu_beta:result:toolu_beta_grep:beta match",
            "toolu_beta:text:beta final",
            "toolu_alpha:result:toolu_alpha_read:alpha contents",
            "toolu_alpha:text:alpha final",
        ],
        "{seen:#?}"
    );
    let parent_outcomes: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ItemCompleted {
                item_id,
                outcome,
                parent_item_id: None,
                ..
            } if matches!(item_id.as_str(), "toolu_alpha" | "toolu_beta") => {
                Some((item_id.as_str(), *outcome))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        parent_outcomes,
        [
            ("toolu_beta", ItemOutcome::Completed),
            ("toolu_alpha", ItemOutcome::Completed)
        ]
    );
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn stdout_cut_in_the_middle_of_a_line_is_a_crash_even_with_exit_zero() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "truncate");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::SessionEnded { reason, .. }) => {
            assert_eq!(*reason, EndReason::Crashed);
        }
        other => panic!("{other:?}"),
    }
}

/// What the slot would be given for a command: the action of the permission request.
async fn asked_command(env: &Env, text: &str) -> (String, Option<String>) {
    let Started {
        session,
        mut events,
        ..
    } = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .map_err(|e| e.message)
        .unwrap();
    prompt(&session, "t1", text);
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    session.terminate(Duration::from_millis(500)).await;
    match seen.last() {
        Some(HarnessEvent::ApprovalRequested {
            action: HarnessAction::Command { command, cwd },
            ..
        }) => (command.clone(), cwd.clone()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_command_reaches_the_slot_as_a_question_and_its_rule_sees_the_danger() {
    use hoh_destructive_classifier::{DestructiveClassifierService, RealFs};
    let classifier = DestructiveClassifierService::new(Arc::new(RealFs));
    let env = Env::new();
    let work = env.dir.path().to_path_buf();

    // The request reaches the slot (no `bypassPermissions`): the classifier of the slot finds
    // `rm -rf ~/x` dangerous and `ls` in the folder harmless.
    let (command, cwd) = asked_command(&env, "run: rm -rf ~/x").await;
    assert_eq!(cwd.as_deref(), Some(work.to_str().unwrap()));
    assert!(
        classifier
            .command(&command, cwd.map(PathBuf::from))
            .await
            .is_some()
    );
    let (command, cwd) = asked_command(&env, "run: ls").await;
    assert_eq!(cwd.as_deref(), Some(work.to_str().unwrap()));
    assert!(
        classifier
            .command(&command, cwd.map(PathBuf::from))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_command_is_shown_with_the_folder_the_session_runs_in() {
    // Package (a): the slot asks about every command, and the window and the classifier read
    // the true folder, whatever quotes, pipes or `cd` the command has.
    let env = Env::new();
    let work = env.dir.path().to_str().unwrap().to_owned();
    for command in [
        "touch new.txt",
        "echo \"a\"",
        "ls | wc",
        "cd /tmp && rm x",
        "c''d /tmp && rm x",
    ] {
        let (_, cwd) = asked_command(&env, &format!("run: {command}")).await;
        assert_eq!(cwd.as_deref(), Some(work.as_str()), "{command}");
    }
}

#[tokio::test]
async fn the_setting_sources_are_the_same_for_every_policy() {
    for (setting_sources, value, strict) in [
        (SettingSources::Personal, "user", false),
        (SettingSources::Isolated, "", true),
    ] {
        let mut env = Env::new();
        env.setting_sources = setting_sources;
        for policy in [
            HarnessPolicy::default(),
            HarnessPolicy {
                sandbox: SandboxMode::ReadOnly,
                ..HarnessPolicy::default()
            },
        ] {
            let started = start_with(&env, None, policy).await;
            let args = env.args();
            let at = args.iter().position(|a| a == "--setting-sources").unwrap();
            assert_eq!(args[at + 1], value, "{setting_sources:?} {policy:?}");
            assert_eq!(
                args.iter().filter(|a| *a == "--setting-sources").count(),
                1,
                "{args:?}"
            );
            assert_eq!(args.contains(&"--strict-mcp-config".to_owned()), strict);
            started.session.terminate(Duration::from_millis(500)).await;
        }
    }
}

#[tokio::test]
async fn read_only_asks_about_a_read_outside_the_folder() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start_with(
        &env,
        None,
        HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            ..HarnessPolicy::default()
        },
    )
    .await;
    prompt(&session, "t1", "read: /home/u/.ssh/id_rsa");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::ApprovalRequested {
            action: HarnessAction::Tool { name, .. },
            ..
        }) if name == "Read"
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_answer_to_a_closed_stdin_is_an_error_not_a_loss() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "close-stdin");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::ApprovalRequested { request_id, .. }) => request_id.clone(),
        other => panic!("{other:?}"),
    };
    // The first write into a dead pipe only finds out that it is dead (the queue is
    // asynchronous): the interrupt takes it. After that the stdin is known to be closed.
    tokio::time::sleep(Duration::from_millis(300)).await;
    session.interrupt().await.ok();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let error = session
        .respond(RespondParams {
            session_id: "hoh-1".into(),
            request_id: request.clone(),
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        })
        .await
        .expect_err("the answer cannot reach the CLI");
    assert_eq!(error.code, code::CLOSED);
    // The request is not answered: it stays open (a second try meets the same closed stdin, not
    // "no open request") and is released when the session ends.
    let again = session
        .respond(RespondParams {
            session_id: "hoh-1".into(),
            request_id: request.clone(),
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Deny,
            },
        })
        .await
        .expect_err("still no way to the CLI");
    assert_eq!(again.code, code::CLOSED);
    session.terminate(Duration::from_millis(500)).await;
    let rest = until(&mut events, |e| {
        matches!(e, HarnessEvent::RequestResolved { .. })
    })
    .await;
    assert!(matches!(
        rest.last(),
        Some(HarnessEvent::RequestResolved { request_id }) if *request_id == request
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn the_answer_to_a_question_has_the_body_of_t3() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question-body");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::QuestionAsked { .. })
    })
    .await;
    let (request, id) = match seen.last() {
        Some(HarnessEvent::QuestionAsked {
            request_id,
            questions,
            ..
        }) => (request_id.clone(), questions[0].id.clone()),
        other => panic!("{other:?}"),
    };
    respond(
        &session,
        &request,
        HarnessResponse::Answer {
            answers: vec![QuestionAnswer {
                id,
                selected: vec!["B".into()],
                custom: None,
            }],
        },
    );
    let rest = until(&mut events, turn_end).await;
    let shown = rest
        .iter()
        .find_map(|e| match e {
            HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&shown).unwrap();
    // T3 `ClaudeAdapterV2.ts:12438-12445`: allow, the questions as asked, the answers by text,
    // and the tool use id.
    assert_eq!(
        body,
        serde_json::json!({
            "behavior": "allow",
            "updatedInput": {
                "questions": [{
                    "question": "Which?", "header": "Pick",
                    "options": [{ "label": "A" }, { "label": "B" }], "multiSelect": false,
                }],
                "answers": { "Which?": "B" },
            },
            "toolUseID": "toolu_qb",
        })
    );
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_version_program_that_fails_is_not_a_version() {
    let mut env = Env::new();
    env.mode = Some("version-fails");
    let found = env.harness().discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.version, None);
    assert!(
        found
            .detail
            .unwrap()
            .contains("Не удалось определить версию")
    );
    assert_eq!(
        found.failure,
        Some(DiscoveryFailure::Exit {
            operation: DiscoveryOperation::Version,
            exit_code: Some(1),
        })
    );
}

#[tokio::test]
async fn a_slow_version_probe_reports_its_configured_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let mut env = Env::new();
    let executable = env.dir.path().join("slow-claude");
    std::fs::write(&executable, "#!/bin/sh\nsleep 2\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.executable = executable;
    env.version_timeout = Duration::from_millis(50);
    let found = env.harness().discover().await.unwrap();
    assert_eq!(
        found.failure,
        Some(DiscoveryFailure::Timeout {
            operation: DiscoveryOperation::Version,
            timeout_seconds: 1,
        })
    );
}

#[tokio::test]
async fn terminate_does_not_wait_for_a_reader_that_does_not_read() {
    let mut env = Env::new();
    env.event_queue = 1;
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "two-open");
    let mut asked = 0;
    until(&mut events, |e| {
        asked += usize::from(matches!(e, HarnessEvent::ApprovalRequested { .. }));
        asked == 2
    })
    .await;
    // The two open requests are released into a queue of one that nobody reads.
    tokio::time::timeout(
        Duration::from_secs(3),
        session.terminate(Duration::from_millis(500)),
    )
    .await
    .expect("terminate is not held back by the events");
}

#[tokio::test]
async fn an_interrupt_the_cli_never_follows_is_bounded() {
    let mut env = Env::new();
    env.interrupt_timeout = Duration::from_millis(300);
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "silent-interrupt");
    until(&mut events, |e| {
        matches!(e, HarnessEvent::ItemStarted { .. })
    })
    .await;
    session.interrupt().await.unwrap();
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::SessionEnded { .. })
    })
    .await;
    assert!(seen.iter().any(|e| matches!(
        e,
        HarnessEvent::ItemCompleted {
            outcome: ItemOutcome::Interrupted,
            ..
        }
    )));
    let aborted = seen
        .iter()
        .filter(|e| matches!(e, HarnessEvent::TurnAborted { turn_id } if turn_id == "t1"))
        .count();
    assert_eq!(aborted, 1, "{seen:?}");
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::SessionEnded {
            reason: EndReason::Terminated,
            ..
        })
    ));
}

#[tokio::test]
async fn questions_are_projected_as_in_t3() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question-odd");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::QuestionAsked { .. })
    })
    .await;
    let (request, questions) = match seen.last() {
        Some(HarnessEvent::QuestionAsked {
            request_id,
            questions,
            ..
        }) => (request_id.clone(), questions.clone()),
        other => panic!("{other:?}"),
    };
    // The empty question is dropped; the second keeps its place in the header; the option
    // shows its label as the description; the empty option is dropped.
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].question, "Q");
    assert_eq!(questions[0].header.as_deref(), Some("Question 2"));
    assert_eq!(questions[0].options.len(), 1);
    assert_eq!(questions[0].options[0].label, "B");
    assert_eq!(questions[0].options[0].description.as_deref(), Some("B"));
    respond(
        &session,
        &request,
        HarnessResponse::Answer {
            answers: vec![QuestionAnswer {
                id: questions[0].id.clone(),
                selected: vec!["B".into()],
                custom: None,
            }],
        },
    );
    let rest = until(&mut events, turn_end).await;
    let shown = rest
        .iter()
        .find_map(|e| match e {
            HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(
        body["updatedInput"]["answers"],
        serde_json::json!({ "Q": "B" })
    );
    assert_eq!(body["toolUseID"], "toolu_qo");
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_input_without_questions_has_no_questions_key_in_the_answer() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question-bare");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::QuestionAsked { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::QuestionAsked { request_id, .. }) => request_id.clone(),
        other => panic!("{other:?}"),
    };
    respond(
        &session,
        &request,
        HarnessResponse::Answer { answers: vec![] },
    );
    let rest = until(&mut events, turn_end).await;
    let shown = rest
        .iter()
        .find_map(|e| match e {
            HarnessEvent::TextFinal { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(body["updatedInput"], serde_json::json!({ "answers": {} }));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn fake_script_checks_window_argv_across_personal_launches() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("argv.jsonl");
    let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/u4-fake-claude.py");
    let config = ClaudeConfig {
        executable: fake,
        extra_env: vec![
            ("U4_STUB".into(), STUB.into()),
            ("U4_ARGV_LOG".into(), log.display().to_string()),
            ("STUB_STATE".into(), dir.path().display().to_string()),
            (
                "STUB_ARGS_FILE".into(),
                dir.path().join("args").display().to_string(),
            ),
            (
                "CLAUDE_CONFIG_DIR".into(),
                dir.path().join("config").display().to_string(),
            ),
        ],
        ..ClaudeConfig::default()
    };
    let harness = ClaudeHarness::new(config);
    harness.commands(dir.path().into()).await.unwrap();
    let first = harness
        .start_with_folder_trust(
            params(dir.path(), None, HarnessPolicy::default()),
            AccessMode::Confirm,
            false,
        )
        .await
        .unwrap();
    let native = String::from(first.result.native_session_id.clone());
    first.session.terminate(Duration::from_millis(500)).await;
    let resumed = harness
        .start_with_folder_trust(
            params(dir.path(), Some(&native), HarnessPolicy::default()),
            AccessMode::Confirm,
            false,
        )
        .await
        .unwrap();
    resumed.session.terminate(Duration::from_millis(500)).await;
    let trusted = harness
        .start_with_folder_trust(
            params(dir.path(), None, HarnessPolicy::default()),
            AccessMode::Confirm,
            true,
        )
        .await
        .unwrap();
    trusted.session.terminate(Duration::from_millis(500)).await;
    harness
        .generate_title(TitleRequest {
            prompt: "title".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let records: Vec<Vec<String>> = std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(records.iter().any(|args| args.contains(&"--resume".into())));
    assert!(
        records
            .iter()
            .any(|args| args.contains(&"user,project,local".into()))
    );
    assert!(
        records
            .iter()
            .any(|args| args.contains(&"--mcp-config".into()))
    );
    let titles: Vec<_> = records
        .iter()
        .filter(|args| args.contains(&"--json-schema".into()))
        .collect();
    assert_eq!(titles.len(), 2);
    assert!(titles[0].contains(&"--no-session-persistence".into()));
    assert!(!titles[1].contains(&"--no-session-persistence".into()));
}

#[tokio::test]
async fn the_argv_the_function_returns_is_the_one_the_process_gets() {
    for access in [
        AccessMode::Confirm,
        AccessMode::AutoAcceptEdits,
        AccessMode::Auto,
        AccessMode::Full,
    ] {
        let mut env = Env::new();
        env.version = Some("2.1.111");
        env.access = access;
        let policy = HarnessPolicy::default();
        let started = env
            .harness()
            .start_with_access(params(env.dir.path(), None, policy), env.access)
            .await
            .map_err(|e| e.message)
            .unwrap();
        let args = env.args();
        let at = args.iter().position(|a| a == "--session-id").unwrap();
        let native = args[at + 1].clone();
        let argv = env
            .harness()
            .argv(&policy, access, None, None, None, &native);
        assert_eq!(argv[0], STUB);
        assert_eq!(argv[1..], args[..argv.len() - 1], "{access:?}");
        let overlay = &args[argv.len() - 1..];
        assert_eq!(overlay.len(), 2);
        assert_eq!(overlay[0], "--settings");
        let settings: serde_json::Value = serde_json::from_str(&overlay[1]).unwrap();
        assert_eq!(
            settings["enabledPlugins"]["telegram@claude-plugins-official"],
            false
        );
        let has = |flag: &str| args.iter().any(|a| a == flag);
        match access {
            AccessMode::Confirm
            | AccessMode::AutoAcceptEdits
            | AccessMode::AcceptEdits
            | AccessMode::Auto => {
                // CEO 23.11 00:07: the two modes in between are Claude's own, with confirm's
                // question channel.
                assert!(has("--permission-prompt-tool"));
                assert!(!has("--allow-dangerously-skip-permissions"));
                let at = args.iter().position(|a| a == "--permission-mode").unwrap();
                let mode = match access {
                    AccessMode::AutoAcceptEdits | AccessMode::AcceptEdits => "acceptEdits",
                    AccessMode::Auto => "auto",
                    _ => "default",
                };
                assert_eq!(args[at + 1], mode);
            }
            AccessMode::Full => {
                // The callback stays for what even bypass refuses.
                assert!(has("--permission-prompt-tool"));
                assert!(has("--allow-dangerously-skip-permissions"));
                let at = args.iter().position(|a| a == "--permission-mode").unwrap();
                assert_eq!(args[at + 1], "bypassPermissions");
            }
        }
        assert_eq!(
            has("--disallowedTools"),
            matches!(access, AccessMode::AutoAcceptEdits | AccessMode::Auto),
            "{access:?}: {args:?}"
        );
        started.session.terminate(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn in_full_access_nothing_is_asked() {
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "run: echo hi");
    let seen = until(&mut events, turn_end).await;
    assert!(!seen.iter().any(|e| matches!(
        e,
        HarnessEvent::ApprovalRequested { .. } | HarnessEvent::QuestionAsked { .. }
    )));
    assert!(seen.iter().any(|e| matches!(
        e,
        HarnessEvent::ItemCompleted { outcome: ItemOutcome::Completed, output: Some(out), .. } if out == "ran: echo hi"
    )));
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn approval_never_is_refused_in_confirm_and_changes_nothing_in_full() {
    let never = HarnessPolicy {
        approval: ApprovalMode::Never,
        ..HarnessPolicy::default()
    };
    let env = Env::new();
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, never))
        .await
        .err()
        .expect("never stays off in confirm");
    assert_eq!(error.code, code::ESCALATION_DENIED);
    assert_eq!(
        error.message,
        "Этот режим пока недоступен для Claude: действия идут через подтверждение"
    );

    let mut env = Env::new();
    env.access = AccessMode::Full;
    let started = env
        .harness()
        .start_with_access(params(env.dir.path(), None, never), env.access)
        .await
        .map_err(|e| e.message)
        .expect("in full nothing is asked, so never changes nothing");
    let args = env.args();
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "bypassPermissions");
    started.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn full_does_not_widen_a_read_only_session_and_does_not_narrow_by_network() {
    use hoh_external_harness::NetworkAccess;
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let flag = |args: &[String], name: &str| args.iter().position(|a| a == name);

    // Full + read-only + on-request: the read tools only, no questions, no bypass.
    let started = start_with(
        &env,
        None,
        HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            approval: ApprovalMode::OnRequest,
            ..HarnessPolicy::default()
        },
    )
    .await;
    let args = env.args();
    let at = flag(&args, "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "dontAsk");
    let at = flag(&args, "--tools").expect("the read tools stay");
    assert_eq!(args[at + 1], "Read,Glob,Grep,LS,NotebookRead,TodoWrite");
    assert!(flag(&args, "--permission-prompt-tool").is_none());
    assert!(flag(&args, "--allowedTools").is_none());
    assert!(
        !args
            .iter()
            .any(|a| a.contains("dangerously") || a == "bypassPermissions")
    );
    started.session.terminate(Duration::from_millis(500)).await;

    // Full + network denied: the web tools are allowed too (the human's choice).
    let started = start_with(
        &env,
        None,
        HarnessPolicy {
            network: NetworkAccess::Denied,
            ..HarnessPolicy::default()
        },
    )
    .await;
    let args = env.args();
    assert!(flag(&args, "--disallowedTools").is_none());
    let at = flag(&args, "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "bypassPermissions");
    started.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn full_access_resumes_a_session_with_the_same_flags() {
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let first = start(&env, None).await;
    let native: String = first.result.native_session_id.clone().into();
    first.session.terminate(Duration::from_millis(500)).await;
    let again = start(&env, Some(&native)).await;
    let args = env.args();
    let at = args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(args[at + 1], native);
    assert!(!args.iter().any(|a| a == "--session-id"));
    let at = args.iter().position(|a| a == "--permission-mode").unwrap();
    assert_eq!(args[at + 1], "bypassPermissions");
    assert!(args.contains(&"--allow-dangerously-skip-permissions".to_owned()));
    again.session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn the_refusal_of_bypass_as_root_is_named() {
    let mut env = Env::new();
    env.access = AccessMode::Full;
    env.mode = Some("root-refusal");
    let error = env
        .harness()
        .start_with_access(
            params(env.dir.path(), None, HarnessPolicy::default()),
            env.access,
        )
        .await
        .err()
        .unwrap();
    assert!(
        error
            .message
            .contains("Claude Code exited before it started: --dangerously-skip-permissions cannot be used with root/sudo"),
        "{}",
        error.message
    );
    assert!(error.message.contains("обычным пользователем"));
}

#[tokio::test]
async fn a_secret_in_the_stderr_of_a_failed_start_is_not_shown() {
    let mut env = Env::new();
    env.mode = Some("secret-start");
    let error = env
        .harness()
        .start_or_resume(params(env.dir.path(), None, HarnessPolicy::default()))
        .await
        .err()
        .unwrap();
    assert!(error.message.contains("boot failure"), "{}", error.message);
    assert!(!error.message.contains("sk-ant-api03"), "{}", error.message);
}

#[tokio::test]
async fn in_full_access_a_question_is_not_asked() {
    // Without the callback the CLI sends no `can_use_tool` (the stub answers by itself): no
    // `QuestionAsked` reaches the window, and the turn goes on.
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "question");
    let seen = until(&mut events, turn_end).await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, HarnessEvent::QuestionAsked { .. }))
    );
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn an_expired_login_is_named_instead_of_the_api_error() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "login-expired");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::TurnFailed { error, .. }) => {
            assert!(
                error.message.contains("run `claude auth login`"),
                "{}",
                error.message
            );
            assert!(error.message.contains("/synthetic/Claude config"));
            assert!(
                error
                    .message
                    .contains(&format!("{:?}", env.dir.path().to_str().unwrap()))
            );
            assert!(!error.message.contains("Credentials expired"));
        }
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_403_shows_the_text_of_the_cli_not_the_login_hint() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "forbidden");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::TurnFailed { error, .. }) => {
            assert_eq!(
                error.message,
                "API Error: 403 Your organization has no access to this model."
            );
        }
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_notebook_edit_names_the_notebook() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "notebook: analysis.ipynb");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    match seen.last() {
        Some(HarnessEvent::ApprovalRequested {
            action: HarnessAction::FileChange { changes },
            ..
        }) => assert_eq!(changes[0].path, "analysis.ipynb"),
        other => panic!("{other:?}"),
    }
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn the_stderr_of_a_dying_process_is_masked_in_the_end_and_in_the_diagnostics() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "secret-crash");
    let seen = until(&mut events, turn_end).await;
    match seen.last() {
        Some(HarnessEvent::SessionEnded { message, .. }) => {
            let message = message.as_deref().unwrap_or_default();
            assert!(message.contains("fatal"), "{message}");
            assert!(!message.contains("sk-ant"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!session.diagnostics().contains("sk-ant"));
}

#[tokio::test]
async fn in_full_access_what_bypass_refuses_still_reaches_the_human() {
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "protected: .git/config");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::ApprovalRequested {
            request_id,
            action: HarnessAction::FileChange { changes },
            reason,
            ..
        }) => {
            assert_eq!(changes[0].path, ".git/config");
            assert_eq!(
                reason.as_deref(),
                Some("Path is protected: writes there need approval")
            );
            request_id.clone()
        }
        other => panic!("{other:?}"),
    };
    respond(
        &session,
        &request,
        HarnessResponse::Approval {
            decision: ApprovalDecision::Allow,
        },
    );
    let rest = until(&mut events, turn_end).await;
    assert!(rest.iter().any(|e| matches!(
        e,
        HarnessEvent::ItemCompleted {
            outcome: ItemOutcome::Completed,
            ..
        }
    )));
    session.terminate(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn under_bypass_the_removal_check_of_the_cli_is_not_overridden_by_a_question() {
    // Full access: T3 denies, in the model's words, and does not ask the human.
    let mut env = Env::new();
    env.access = AccessMode::Full;
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "dangerous-rm");
    let seen = until(&mut events, turn_end).await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, HarnessEvent::ApprovalRequested { .. }))
    );
    let output = seen.iter().find_map(|e| match e {
        HarnessEvent::ItemCompleted { output, .. } => output.clone(),
        _ => None,
    });
    let output = output.expect("the step is closed with the denial");
    assert!(
        output.starts_with(
            "Claude Code's removal safety check denied this command; the user did not reject it."
        ),
        "{output}"
    );
    assert!(
        output.ends_with("Warning: Dangerous rm operation detected"),
        "{output}"
    );
    session.terminate(Duration::from_millis(500)).await;

    // Confirm: the same request is an ordinary question.
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "t1", "dangerous-rm");
    let seen = until(&mut events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::ApprovalRequested { .. })
    ));
    session.terminate(Duration::from_millis(500)).await;
}

fn started_count(seen: &[HarnessEvent]) -> usize {
    seen.iter()
        .filter(|e| matches!(e, HarnessEvent::TurnStarted { .. }))
        .count()
}

/// The first event of a turn whose first line from the CLI is a permission request.
async fn first_event_of_an_asking_turn(
    session: &Arc<dyn HarnessSession>,
    events: &mut Receiver<HarnessEvent>,
    turn: &str,
) -> (Vec<HarnessEvent>, String) {
    prompt(session, turn, "ask-first");
    let seen = until(events, |e| {
        matches!(e, HarnessEvent::ApprovalRequested { .. })
    })
    .await;
    let request = match seen.last() {
        Some(HarnessEvent::ApprovalRequested { request_id, .. }) => request_id.clone(),
        other => panic!("{other:?}"),
    };
    (seen, request)
}

#[tokio::test]
async fn turn_started_comes_before_the_first_request_of_the_turn_in_both_modes_and_after_resume() {
    for access in [AccessMode::Confirm, AccessMode::Full] {
        let mut env = Env::new();
        env.access = access;
        let first = start(&env, None).await;
        let native: String = first.result.native_session_id.clone().into();
        let (session, mut events) = (first.session.clone(), first.events);
        let (seen, request) = first_event_of_an_asking_turn(&session, &mut events, "t1").await;
        assert!(
            matches!(seen.first(), Some(HarnessEvent::TurnStarted { turn_id }) if turn_id == "t1"),
            "{access:?}: {seen:?}"
        );
        assert_eq!(started_count(&seen), 1, "{seen:?}");
        respond(
            &session,
            &request,
            HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        );
        until(&mut events, turn_end).await;
        session.terminate(Duration::from_millis(500)).await;

        // A later turn of a resumed session: the same order.
        let again = start(&env, Some(&native)).await;
        let (session, mut events) = (again.session.clone(), again.events);
        let (seen, _) = first_event_of_an_asking_turn(&session, &mut events, "t2").await;
        assert!(
            matches!(seen.first(), Some(HarnessEvent::TurnStarted { turn_id }) if turn_id == "t2"),
            "{access:?} resumed: {seen:?}"
        );
        assert_eq!(started_count(&seen), 1, "{seen:?}");
        session.terminate(Duration::from_millis(500)).await;
    }
}

// T3 provider/acp/AntigravityTurnOutcome.test.ts: a failed turn must not
// contaminate later outcomes. Exercise Claude's actual stream/result boundary.
#[tokio::test]
async fn t3_provider_failures_are_scoped_to_their_turn_and_next_turn_succeeds() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    for (turn, input, expected) in [
        ("failed-execution", "failure", "boom"),
        (
            "failed-forbidden",
            "forbidden",
            "API Error: 403 Your organization has no access to this model.",
        ),
        ("failed-login", "login-expired", "run `claude auth login`"),
    ] {
        prompt(&session, turn, input);
        let seen = until(&mut events, turn_end).await;
        match seen.last() {
            Some(HarnessEvent::TurnFailed { turn_id, error }) => {
                assert_eq!(turn_id.as_str(), turn);
                assert!(error.message.contains(expected), "{error:?}");
            }
            other => panic!("{turn}: {other:?}"),
        }
        prompt(&session, "retry", "hello");
        let retry = until(&mut events, turn_end).await;
        assert!(
            matches!(retry.last(), Some(HarnessEvent::TurnCompleted { .. })),
            "{retry:?}"
        );
    }
    session.terminate(Duration::from_millis(500)).await;
}

// T3 provider/acp/AcpJsonRpcConnection.test.ts: termination closes the
// failed connection. Claude resumes the persisted native ID in a new process.
#[tokio::test]
async fn t3_crashed_turn_can_reopen_native_session_and_complete_a_new_turn() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        result,
        ..
    } = start(&env, None).await;
    let native = String::from(result.native_session_id);
    prompt(&session, "crashed", "crash");
    let seen = until(&mut events, turn_end).await;
    assert!(
        matches!(
            seen.last(),
            Some(HarnessEvent::SessionEnded {
                reason: EndReason::Crashed,
                exit_code: Some(3),
                ..
            })
        ),
        "{seen:?}"
    );
    let Started {
        session: reopened,
        mut events,
        result,
        ..
    } = start(&env, Some(&native)).await;
    assert!(result.resumed);
    assert_eq!(String::from(result.native_session_id), native);
    prompt(&reopened, "recovered", "hello");
    let seen = until(&mut events, turn_end).await;
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { .. })),
        "{seen:?}"
    );
    reopened.terminate(Duration::from_millis(500)).await;
}

fn replay_command(id: &str) -> serde_json::Value {
    serde_json::json!({
        "type":"assistant", "message":{
            "id":format!("message-{id}"),"role":"assistant",
            "content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":"printf fixture"}}]
        }
    })
}

async fn replay_claude_turn(frames: Vec<serde_json::Value>) -> Vec<HarnessEvent> {
    let env = Env::new();
    std::fs::write(
        env.dir.path().join("recorded-claude-turn.json"),
        serde_json::to_vec(&frames).unwrap(),
    )
    .unwrap();
    let Started {
        session,
        mut events,
        result,
        ..
    } = start(&env, None).await;
    prompt(&session, "recorded", "recorded-turn");
    let received = until(&mut events, turn_end).await;
    session.terminate(Duration::from_millis(100)).await;
    assert!(!String::from(result.native_session_id).is_empty());
    received
}

async fn check_replayed_non_execution(kind: Option<&str>, expected: ItemOutcome) {
    use serde_json::json;
    let mut result = json!({
        "type":"user",
        "message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"first","is_error":true,"content":"STOP and wait for the user."},
            {"type":"tool_result","tool_use_id":"second","is_error":false,"content":"OK"}
        ]}
    });
    if let Some(kind) = kind {
        result["tool_result_meta"] = json!([{"id":"second","non_execution_kind":null},
            {"id":"first","non_execution_kind":kind}]);
    }
    let seen = replay_claude_turn(vec![
        replay_command("first"),
        replay_command("second"),
        result,
        json!({"type":"result","subtype":"success","result":"Done", "is_error":false}),
    ])
    .await;
    let settled: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ItemCompleted {
                item_id,
                outcome,
                output,
                ..
            } => Some((item_id.as_str(), *outcome, output.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        settled,
        [
            ("first", expected, Some("STOP and wait for the user.")),
            ("second", ItemOutcome::Completed, Some("OK")),
        ]
    );
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "recorded")
    );
}

macro_rules! replay_non_execution_case {
    ($name:ident, $kind:expr, $expected:ident) => {
        #[tokio::test]
        async fn $name() {
            check_replayed_non_execution($kind, ItemOutcome::$expected).await;
        }
    };
}

replay_non_execution_case!(
    t3_claude_replayed_cancelled_tool_is_interrupted,
    Some("cancelled"),
    Interrupted
);
replay_non_execution_case!(
    t3_claude_replayed_interrupted_tool_is_interrupted,
    Some("interrupted"),
    Interrupted
);
replay_non_execution_case!(
    t3_claude_replayed_denied_metadata_is_a_failed_tool_result,
    Some("denied"),
    Failed
);
replay_non_execution_case!(
    t3_claude_replayed_permission_denied_metadata_is_a_failed_tool_result,
    Some("permission_denied"),
    Failed
);
replay_non_execution_case!(t3_claude_replayed_error_text_is_not_a_denial, None, Failed);

#[tokio::test]
async fn t3_claude_replay_projects_multi_block_command_result_in_order() {
    use serde_json::json;
    let seen = replay_claude_turn(vec![
        replay_command("command"),
        json!({"type":"user","message":{"role":"user","content":[{
            "type":"tool_result","tool_use_id":"command","content":[
                {"type":"text","text":"stdout"},
                {"type":"image","source":{"type":"base64","data":"unused"}},
                {"type":"text","text":"stderr"}
            ]
        }]}}),
        json!({"type":"result","subtype":"success","result":"Done", "is_error":false}),
    ])
    .await;
    assert!(seen.iter().any(|event| matches!(event,
        HarnessEvent::ItemCompleted { item_id, outcome: ItemOutcome::Completed, output: Some(output), .. }
            if item_id == "command" && output == "stdout\nstderr")), "{seen:?}");
}

#[tokio::test]
async fn t3_claude_replay_ends_open_command_before_reporting_provider_failure() {
    use serde_json::json;
    let seen = replay_claude_turn(vec![
        replay_command("open-command"),
        json!({"type":"result","subtype":"error_during_execution","result":"provider failed", "is_error":true}),
    ]).await;
    assert!(
        matches!(
            seen.as_slice(),
            [
                HarnessEvent::TurnStarted { .. },
                HarnessEvent::ItemStarted { item_id: open, .. },
                HarnessEvent::ItemCompleted { item_id: closed, outcome: ItemOutcome::Interrupted, output: None, .. },
                HarnessEvent::TurnFailed { error, .. },
            ] if open == "open-command" && open == closed && error.message == "provider failed"
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn t3_claude_zero_start_usage_takes_final_root_counts_and_ignores_child_counts() {
    use serde_json::json;

    let seen = replay_claude_turn(vec![
        json!({"type":"stream_event","event":{
            "type":"message_start","message":{"id":"message","usage":{
                "input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0
            }}
        }}),
        json!({"type":"stream_event","parent_tool_use_id":"child-tool","event":{
            "type":"message_delta","usage":{"input_tokens":999999,"output_tokens":9}
        }}),
        json!({"type":"stream_event","event":{
            "type":"message_delta","usage":{"input_tokens":37939,"output_tokens":184}
        }}),
        json!({"type":"result","subtype":"success","result":"Done","is_error":false,
            "usage":{"input_tokens":999999,"output_tokens":999999},
            "modelUsage":{"stub":{"contextWindow":200000}}
        }),
    ]).await;
    let usage: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::Usage {
                input_tokens,
                output_tokens,
                max_tokens,
                ..
            } => Some((*input_tokens, *output_tokens, *max_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage,
        [
            (0, 0, None),
            (37_939, 184, None),
            (37_939, 184, Some(200_000))
        ]
    );
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "recorded")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn t3_claude_session_close_releases_its_owned_descendant() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
        time::timeout,
    };

    let env = Env::new();
    let socket = UnixListener::bind(env.dir.path().join("descendant.sock")).unwrap();
    let started = start(&env, None).await;
    prompt(&started.session, "descendant", "launch-fixture-descendant");
    let (mut child, _) = timeout(Duration::from_secs(3), socket.accept())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), child.read_u8())
            .await
            .unwrap()
            .unwrap(),
        b'R'
    );
    timeout(
        Duration::from_secs(3),
        started.session.terminate(Duration::from_millis(200)),
    )
    .await
    .unwrap();
    let mut byte = [0];
    let landed = timeout(Duration::from_secs(2), child.read(&mut byte)).await;
    if landed.is_err() {
        // Release this finite test child even if the supervisor did not end it.
        let _ = child.write_all(b"Q").await;
    }
    assert_eq!(
        landed.unwrap().unwrap(),
        0,
        "descendant connection survived session closure"
    );
}

fn discovery_fixture(value: &serde_json::Value) -> Env {
    let mut env = Env::new();
    env.mode = Some("discovery-fixture");
    std::fs::write(
        env.dir.path().join("discovery.json"),
        serde_json::to_vec(value).unwrap(),
    )
    .unwrap();
    env
}

#[tokio::test]
async fn t3_claude_discovery_keeps_opaque_catalog_ids_on_the_native_launch_wire() {
    use serde_json::json;

    let env = discovery_fixture(&json!({"models":[
        {"value":"default","displayName":"Duplicate default pointer"},
        {"value":"custom/gateway.region:v5","displayName":"Gateway build"},
        {"value":"  "},
        {"value":7}
    ]}));
    let harness = env.harness();
    let found = harness.discover().await.unwrap();
    let ids: Vec<_> = found.models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["default", "custom/gateway.region:v5"]);
    assert_eq!(
        found.models[1].display_name.as_deref(),
        Some("Gateway build")
    );
    assert!(found.models[0].is_default);
    assert!(!found.models[1].is_default);
    let mut input = params(env.dir.path(), None, HarnessPolicy::default());
    input.model = Some(found.models[1].id.clone().into());
    let started = harness.start_or_resume(input).await.unwrap();
    let args = env.args();
    let model = args.iter().position(|arg| arg == "--model").unwrap();
    assert_eq!(args[model + 1], "custom/gateway.region:v5");
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn t3_claude_discovery_uses_aliases_when_no_native_model_is_usable() {
    use serde_json::json;

    let env = discovery_fixture(&json!({"models":[{"value":""},{"value":"default"},{}]}));
    let found = env.harness().discover().await.unwrap();
    let ids: Vec<_> = found.models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["default", "opus", "sonnet", "haiku"]);
    assert_eq!(
        found.models.iter().filter(|model| model.is_default).count(),
        1
    );
}

#[tokio::test]
async fn t3_claude_discovery_accepts_an_api_key_account_without_a_token_source() {
    use serde_json::json;

    let env = discovery_fixture(&json!({
        "account":{"apiKeySource":"environment","tokenSource":"none","apiProvider":"firstParty"}
    }));
    assert_eq!(
        env.harness().discover().await.unwrap().auth,
        AuthState::Authenticated
    );
}

#[tokio::test]
async fn t3_claude_discovery_keeps_unknown_accounts_distinct_from_external_cloud_auth() {
    use serde_json::json;

    for account in [json!({}), json!(null), json!({"apiProvider":"bedrock"})] {
        let cloud = account["apiProvider"] == "bedrock";
        let env = discovery_fixture(&json!({"account":account}));
        let found = env.harness().discover().await.unwrap();
        assert_eq!(found.auth, AuthState::Unknown);
        assert_eq!(found.warning.is_some(), cloud);
        assert_eq!(found.detail.is_some(), !cloud);
    }
}

#[tokio::test]
async fn t3_claude_discovery_waits_for_a_slow_initialize_within_its_budget() {
    use serde_json::json;

    let mut env = discovery_fixture(&json!({"delayMs":80, "models":[{"value":"gateway-model"}]}));
    env.init_timeout = Duration::from_secs(2);
    let found = env.harness().discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models[1].id, "gateway-model");
    assert!(found.failure.is_none());
    assert!(!env.dir.path().join("prompt-sessions").exists());
}

#[tokio::test]
async fn t3_claude_machine_probe_runs_outside_project_and_preserves_config_directory() {
    let env = discovery_fixture(&serde_json::json!({}));
    let found = env.harness().discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    let trace: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(env.dir.path().join("probe.jsonl"))
            .unwrap()
            .trim(),
    )
    .unwrap();
    let cwd = std::env::temp_dir().canonicalize().unwrap();
    assert_eq!(trace["cwd"].as_str(), cwd.to_str());
    assert_eq!(trace["configDir"], "/synthetic/Claude config");
}

#[tokio::test]
async fn t3_claude_workspace_catalogs_keep_commands_and_skills_under_the_requested_directory() {
    let env = discovery_fixture(&serde_json::json!({}));
    let harness = env.harness();
    for name in ["repo-a", "repo-b"] {
        let cwd = env.dir.path().join(name);
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(cwd.join("catalog-name"), name).unwrap();
        let catalog = harness.commands(cwd).await.unwrap();
        assert_eq!(catalog.commands.len(), 1);
        assert_eq!(catalog.commands[0].name, name);
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].name, format!("{name}-skill"));
    }
    let found = harness.discover().await.unwrap();
    assert_eq!(found.models[1].id, "sonnet");
    assert!(!env.dir.path().join("prompt-sessions").exists());
}

#[tokio::test]
async fn t3_claude_probe_of_a_removed_workspace_fails_and_allows_next_probe() {
    let env = discovery_fixture(&serde_json::json!({}));
    let harness = env.harness();
    let removed = env.dir.path().join("removed");
    std::fs::create_dir(&removed).unwrap();
    std::fs::remove_dir(&removed).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), harness.commands(removed.clone()))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, code::IO);
    assert!(error.message.contains(removed.to_str().unwrap()));
    assert!(!env.dir.path().join("probe.jsonl").exists());

    let present = env.dir.path().join("present");
    std::fs::create_dir(&present).unwrap();
    std::fs::write(present.join("catalog-name"), "present").unwrap();
    let catalog = harness.commands(present).await.unwrap();
    assert_eq!(catalog.commands[0].name, "present");
}

#[tokio::test]
async fn discovery_rejects_a_version_glued_inside_a_word() {
    use hoh_external_harness::VersionStatus;

    let mut env = Env::new();
    env.version = Some("build2.0.3artifact");
    let (found, status) = env.harness().discover_with_status().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.version, None);
    assert_eq!(status, VersionStatus::Unknown);
    assert!(found.models.is_empty());
    assert!(
        !env.args_file().exists(),
        "version discovery started the SDK"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn version_probe_times_out_when_the_child_ignores_sigterm() {
    use std::os::unix::fs::PermissionsExt;

    let mut env = Env::new();
    let executable = env.dir.path().join("claude");
    let started = env.dir.path().join("ignoring-sigterm");
    std::fs::write(
        &executable,
        r#"#!/usr/bin/env python3
from pathlib import Path
import signal
import sys
import time

assert sys.argv[1:] == ["--version"]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
Path(__file__).with_name("ignoring-sigterm").touch()
time.sleep(5)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.executable = executable;
    env.version_timeout = Duration::from_secs(1);

    let found = tokio::time::timeout(Duration::from_secs(4), env.harness().discover())
        .await
        .expect("discovery waited for a CLI ignoring SIGTERM")
        .unwrap();
    assert!(started.exists());
    assert_eq!(found.version, None);
    assert_eq!(
        found.failure,
        Some(DiscoveryFailure::Timeout {
            operation: DiscoveryOperation::Version,
            timeout_seconds: 1,
        })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn discovery_invokes_the_configured_wrapper_for_version_and_initialize() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let mut env = Env::new();
    let wrapper = env.dir.path().join("configured claude");
    let trace = env.dir.path().join("wrapper-trace.jsonl");
    symlink(STUB, env.dir.path().join("packaged-claude")).unwrap();
    std::fs::write(
        &wrapper,
        r#"#!/usr/bin/env python3
from pathlib import Path
import json
import os
import sys

root = Path(__file__).parent
with (root / "wrapper-trace.jsonl").open("a") as out:
    print(json.dumps(sys.argv[1:]), file=out)
os.execv(root / "packaged-claude", sys.argv)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.executable = wrapper;

    let found = env.harness().discover().await.unwrap();
    assert_eq!(found.version.as_deref(), Some("2.0.31"));
    assert_eq!(found.auth, AuthState::Authenticated);
    let invocations: Vec<Vec<String>> = std::fs::read_to_string(trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(invocations.len(), 2);
    assert_eq!(invocations[0], ["--version"]);
    assert!(
        invocations[1]
            .windows(2)
            .any(|args| args == ["--output-format", "stream-json"])
    );
}

fn title_trace(env: &Env) -> Vec<serde_json::Value> {
    std::fs::read_to_string(env.dir.path().join("title-trace.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn title_retry_after_unsupported_persistence_uses_an_isolated_config() {
    let mut env = Env::new();
    env.mode = Some("title-retry");
    let prompt = "Name this thread.\n\nUse the actual topic: UTF-8 🌿.";
    let result = env
        .harness()
        .generate_title(TitleRequest {
            prompt: prompt.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(result, "Context Window Indicator");
    let trace = title_trace(&env);
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0]["configDir"], "/synthetic/Claude config");
    assert_eq!(trace[0]["cwd"], trace[1]["cwd"]);
    let cwd = Path::new(trace[1]["cwd"].as_str().unwrap());
    assert_eq!(
        Path::new(trace[1]["configDir"].as_str().unwrap()),
        cwd.with_file_name("config")
    );
    assert!(!cwd.parent().unwrap().exists());
    for (record, persistence) in trace.iter().zip([true, false]) {
        assert_eq!(record["prompt"], prompt);
        let args = record["args"].as_array().unwrap();
        assert_eq!(
            args.iter().any(|arg| arg == "--no-session-persistence"),
            persistence
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--tools" && pair[1] == "")
        );
    }
}

#[tokio::test]
async fn cancelling_a_started_native_title_releases_its_workspace_and_title_slot() {
    let mut env = Env::new();
    env.mode = Some("title-cancellation");
    let held = env.harness();
    let pending = tokio::spawn(async move {
        held.generate_title(TitleRequest {
            prompt: "hold this title".into(),
            ..Default::default()
        })
        .await
    });
    let marker = env.dir.path().join("held-title-cwd");
    let cwd = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(path) = std::fs::read_to_string(&marker) {
                break std::path::PathBuf::from(path);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("title helper must reach its native request");
    assert!(cwd.is_dir());
    let sibling = env.harness();
    let next = sibling.generate_title(TitleRequest {
        prompt: "title the sibling".into(),
        ..Default::default()
    });
    tokio::pin!(next);
    assert!(matches!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(next.as_mut().poll(cx))).await,
        std::task::Poll::Pending
    ));
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next)
            .await
            .expect("sibling title must finish")
            .unwrap(),
        "Context Window Indicator"
    );
    assert!(
        !cwd.exists(),
        "cancelled private title workspace still exists"
    );
}

async fn check_title_failure(mode: &'static str, expected_code: &str, expected_message: &str) {
    let mut env = Env::new();
    env.mode = Some(mode);
    let error = env
        .harness()
        .generate_title(TitleRequest {
            prompt: "title this conversation".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, expected_code);
    assert_eq!(error.message.trim_end(), expected_message);
    assert!(!error.message.contains("private fixture output"));
}

#[tokio::test]
async fn title_rejects_an_empty_transport_and_multiple_responses() {
    check_title_failure(
        "title-no-response",
        code::PROTOCOL,
        "Claude returned no title response",
    )
    .await;
    check_title_failure(
        "title-extra-response",
        code::PROTOCOL,
        "Claude returned more than one title response",
    )
    .await;
}

#[tokio::test]
async fn title_rejects_an_incomplete_response_at_eof() {
    check_title_failure(
        "title-truncated",
        code::PROTOCOL,
        "Claude returned a truncated title response",
    )
    .await;
}

#[tokio::test]
async fn title_nonzero_exit_does_not_echo_the_raw_result() {
    check_title_failure(
        "title-failed",
        code::HARNESS,
        "Claude title request exited unsuccessfully:",
    )
    .await;
}

#[tokio::test]
async fn title_keeps_internal_quotes_and_rejects_over_limit_unicode_whole() {
    let mut env = Env::new();
    env.mode = Some("title-prompt-value");
    let call = |prompt: String| {
        env.harness().generate_title(TitleRequest {
            prompt,
            ..Default::default()
        })
    };
    assert_eq!(
        call("  Open \"Find\" menu 🌿  ".into()).await.unwrap(),
        "Open \"Find\" menu 🌿"
    );
    let fits = format!("{}🌿", "x".repeat(252));
    assert_eq!(call(fits.clone()).await.unwrap(), fits);
    let error = call(format!("x{fits}")).await.unwrap_err();
    assert_eq!(error.code, code::PROTOCOL);
    assert_eq!(error.message, "Claude returned an invalid title");
}

#[tokio::test]
async fn native_text_deltas_preserve_markdown_split_across_frames() {
    use serde_json::json;
    let stream = |event| json!({"type":"stream_event","parent_tool_use_id":null,"event":event});
    let chunks = ["## Sum", "mary\n\n``", "`rust\n", "let x = 1;\n", "```\n"];
    let mut frames = vec![
        stream(json!({"type":"message_start","message":{"id":"split-root","role":"assistant"}})),
        stream(
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ),
    ];
    frames.extend(chunks.iter().map(|text| {
        stream(json!({
            "type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}
        }))
    }));
    frames.extend([
        stream(json!({"type":"content_block_stop","index":0})),
        json!({"type":"assistant","parent_tool_use_id":null,"message":{
            "id":"split-root","role":"assistant","content":[{"type":"text","text":chunks.concat()}]
        }}),
        json!({"type":"result","subtype":"success","num_turns":1,"is_error":false}),
    ]);
    let seen = replay_claude_turn(frames).await;
    let deltas: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::TextDelta {
                message_id, text, ..
            } => Some((message_id, text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas.iter().map(|(_, text)| *text).collect::<Vec<_>>(),
        chunks
    );
    assert!(deltas.iter().all(|(id, _)| *id == deltas[0].0));
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "recorded")
    );
}

#[tokio::test]
async fn workflow_telemetry_filters_malformed_entries_and_preserves_sparse_attempt_frames() {
    use serde_json::json;
    let progress = |id, entries| {
        json!({
            "type":"system","subtype":"task_progress","uuid":id,"task_id":"workflow","run_id":"run",
            "workflow_progress":entries
        })
    };
    let seen = replay_claude_turn(vec![
        progress(
            "initial",
            json!([
                {"type":"agent","agentId":"member","state":"started","startedAt":7,
                    "phaseIndex":0,"phaseTitle":"work","attempt":1,"durationMs":0},
                "bad entry",
                {"agentId":"missing-type"}
            ]),
        ),
        progress(
            "sparse",
            json!([
                {"type":"agent","agentId":"member","state":"future-state","attempt":2}
            ]),
        ),
        json!({"type":"result","subtype":"success","num_turns":1,"is_error":false}),
    ])
    .await;
    let records: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::Telemetry { record } => match &record.payload {
                HarnessTelemetry::BackgroundTask { update } => Some((&record.provenance, update)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].0.source_id.as_deref(), Some("initial"));
    assert_eq!(records[1].0.source_id.as_deref(), Some("sparse"));
    for (source, update) in &records {
        assert!(source.turn_id.is_none());
        assert_eq!(update.task.run_id.as_deref(), Some("run"));
        assert_eq!(update.workflow_progress.len(), 1);
        assert_eq!(
            update.workflow_progress[0].agent_id.as_deref(),
            Some("member")
        );
    }
    let initial = &records[0].1.workflow_progress[0];
    assert_eq!(
        (
            initial.started_at,
            initial.phase_index,
            initial.duration_ms,
            initial.attempt
        ),
        (Some(7), Some(0), Some(0), Some(1))
    );
    assert_eq!(initial.phase_title.as_deref(), Some("work"));
    let sparse = &records[1].1.workflow_progress[0];
    assert_eq!(sparse.state.as_deref(), Some("future-state"));
    assert_eq!(
        (sparse.started_at, sparse.phase_index, sparse.attempt),
        (None, None, Some(2))
    );
}

#[tokio::test]
async fn repeated_native_workspace_probe_observes_changed_commands_and_skills() {
    let env = discovery_fixture(&serde_json::json!({}));
    let harness = env.harness();
    let cwd = env.dir.path().join("catalog workspace");
    std::fs::create_dir(&cwd).unwrap();
    for name in ["before", "after"] {
        std::fs::write(cwd.join("catalog-name"), name).unwrap();
        let catalog = harness.commands(cwd.clone()).await.unwrap();
        assert_eq!(catalog.commands.len(), 1);
        assert_eq!(catalog.commands[0].name, name);
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].name, format!("{name}-skill"));
    }
    assert!(!env.dir.path().join("prompt-sessions").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn new_discovery_uses_the_current_version_and_skips_unsupported_sdk_launches() {
    use hoh_external_harness::VersionStatus;

    let env = Env::new();
    let executable = env.dir.path().join("version fixture");
    let fixture = env.dir.path().join("version-current");
    std::os::unix::fs::symlink(STUB, env.dir.path().join("packaged-claude")).unwrap();
    std::fs::write(
        &executable,
        r#"#!/usr/bin/env python3
from pathlib import Path
import os
import sys
root = Path(__file__).parent
if sys.argv[1:] == ["--version"]:
    print((root / "version-current").read_text())
else:
    os.execv(root / "packaged-claude", sys.argv)
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = env;
    env.executable = executable;
    let harness = env.harness();
    for (banner, expected) in [
        ("1.99.99", VersionStatus::Unsupported),
        ("2.0.0", VersionStatus::Supported),
        ("2.99.99", VersionStatus::Supported),
        ("3.0.0", VersionStatus::Unsupported),
    ] {
        std::fs::write(&fixture, banner).unwrap();
        let (found, status) = harness.discover_with_status().await.unwrap();
        assert_eq!(status, expected, "{banner}");
        assert_eq!(found.version.as_deref(), Some(banner));
        assert_eq!(
            env.args_file().exists(),
            expected == VersionStatus::Supported
        );
        if env.args_file().exists() {
            std::fs::remove_file(env.args_file()).unwrap();
            assert!(!found.models.is_empty());
        } else {
            assert!(found.models.is_empty());
        }
    }
}

#[tokio::test]
async fn failed_child_tool_keeps_its_own_parent_and_does_not_fail_its_sibling_or_root() {
    let env = Env::new();
    let Started {
        session,
        mut events,
        ..
    } = start(&env, None).await;
    prompt(&session, "parallel-failure", "parallel-subagent-failure");
    let seen = until(&mut events, turn_end).await;
    let completions: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ItemCompleted {
                item_id,
                parent_item_id: Some(parent),
                outcome,
                output,
                ..
            } => Some((
                item_id.as_str(),
                parent.as_str(),
                *outcome,
                output.as_deref(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        completions,
        [
            (
                "toolu_beta_grep",
                "toolu_beta",
                ItemOutcome::Failed,
                Some("beta failed")
            ),
            (
                "toolu_alpha_read",
                "toolu_alpha",
                ItemOutcome::Completed,
                Some("alpha contents")
            )
        ]
    );
    assert!(seen.iter().any(|e| matches!(e, HarnessEvent::TextFinal { text, parent_item_id: None, .. } if text == "combined")));
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == "parallel-failure")
    );
    session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn mixed_native_tool_result_projects_its_own_text_without_media() {
    use serde_json::json;

    let seen = replay_claude_turn(vec![
        replay_command("mixed"),
        replay_command("other"),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"mixed","content":[
                {"type":"text","text":"first line"},
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1n"}},
                {"type":"text","text":"second line"}
            ]},
            {"type":"tool_result","tool_use_id":"other","content":"independent line"}
        ]}}),
        json!({"type":"result","subtype":"success","num_turns":1,"is_error":false}),
    ])
    .await;
    let outputs: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::ItemCompleted {
                item_id,
                output,
                outcome,
                ..
            } => Some((item_id.as_str(), output.as_deref(), *outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(
        outputs,
        [
            (
                "mixed",
                Some("first line\nsecond line"),
                ItemOutcome::Completed
            ),
            ("other", Some("independent line"), ItemOutcome::Completed),
        ]
    );
}

#[tokio::test]
async fn unreadable_version_detail_bounds_unicode_by_complete_characters() {
    use hoh_external_harness::VersionStatus;
    let mut env = Env::new();
    static BANNER: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("{}界after-boundary", "🌿".repeat(79)));
    env.version = Some(&BANNER);
    let (found, status) = env.harness().discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert!(found.version.is_none());
    let detail = found.detail.unwrap();
    assert!(detail.contains(&format!("{}界", "🌿".repeat(79))));
    assert!(!detail.contains("after-boundary"));
    assert!(!detail.contains('�'));
    assert!(!env.args_file().exists());
}

#[tokio::test]
async fn named_and_unnamed_background_task_progress_keeps_distinct_native_identity() {
    use serde_json::json;
    let seen = replay_claude_turn(vec![
        json!({"type":"system","subtype":"task_progress","uuid":"first","task_id":"task-a","description":"Index files"}),
        json!({"type":"system","subtype":"task_progress","uuid":"second","task_id":"task-b"}),
        json!({"type":"result","subtype":"success","num_turns":1,"is_error":false}),
    ]).await;
    let tasks: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::Telemetry { record } => match &record.payload {
                HarnessTelemetry::BackgroundTask { update } => Some((
                    record.provenance.source_id.as_deref(),
                    update.task.task_id.as_str(),
                    update.task.description.as_deref(),
                )),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        tasks,
        [
            (Some("first"), "task-a", Some("Index files")),
            (Some("second"), "task-b", None),
        ]
    );
}

#[tokio::test]
async fn native_skill_probe_deduplicates_names_and_fills_missing_metadata_in_wire_order() {
    use serde_json::json;
    let env = discovery_fixture(&json!({}));
    let cwd = env.dir.path().join("skills-fixture");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(cwd.join("catalog-name"), "workspace").unwrap();
    std::fs::write(
        cwd.join("catalog-skills.json"),
        json!([
            null, {"name":" "}, {"name":7},
            {"name":" Plugin:Read "},
            {"name":"another","description":"  First  "},
            {"name":"plugin:read","description":"  Read record  ","argumentHint":"  filename "},
            {"name":"Another","description":"Replacement"}
        ])
        .to_string(),
    )
    .unwrap();
    let found = env.harness().commands(cwd).await.unwrap();
    let skills: Vec<_> = found
        .skills
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.description.as_deref(),
                s.argument_hint.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        skills,
        [
            ("Plugin:Read", Some("Read record"), Some("filename")),
            ("another", Some("First"), None),
        ]
    );
    assert!(!env.dir.path().join("prompt-sessions").exists());
}
