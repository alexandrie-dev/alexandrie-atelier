use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hoh_external_harness::{
    AccessMode, ApprovalDecision, AuthState, ExecutorLimitsResetParams, ExternalHarness,
    HarnessEvent, HarnessGoalStatus, HarnessPolicy, HarnessResponse, HarnessSession,
    HarnessSubagentStatus, InteractionMode, PromptImage, PromptParams, QuestionAnswer,
    RespondParams, StartParams, Started, TitleRequest, TitleRouteBinding, TitleWorkspace,
    VersionStatus, code,
};
use hoh_harness_codex::{CodexConfig, CodexHarness};
use serde_json::{Value, json};
use tempfile::TempDir;

fn stub() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_codex-stub"))
}

fn harness(temp: &TempDir, scenario: &str) -> (CodexHarness, PathBuf) {
    harness_with_executable(temp, scenario, stub())
}

fn harness_with_executable(
    temp: &TempDir,
    scenario: &str,
    executable: PathBuf,
) -> (CodexHarness, PathBuf) {
    let (config, log) = stub_config(temp, scenario, executable);
    (CodexHarness::new(config), log)
}

fn stub_config(temp: &TempDir, scenario: &str, executable: PathBuf) -> (CodexConfig, PathBuf) {
    let log = temp.path().join(format!("{scenario}.jsonl"));
    let release = log.with_extension("release");
    let home = temp.path().join(format!("{scenario}-home"));
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join("auth.json"),
        r#"{"account":"original@example.test","tokens":{"access_token":"fixture-access","id_token":"fixture-id","refresh_token":"fixture-refresh","account_id":"fixture-account"},"last_refresh":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    if scenario.starts_with("title-auth-switch") {
        fs::write(
            home.join("replacement-auth.json"),
            r#"{"account":"replacement@example.test"}"#,
        )
        .unwrap();
    }
    let home = home.to_str().unwrap();
    let mut config = CodexConfig {
        executable,
        request_timeout: Duration::from_secs(3),
        extra_env: vec![
            ("CODEX_HOME".into(), home.into()),
            ("CODEX_STUB_SHARED_HOME".into(), home.into()),
            ("CODEX_STUB_SCENARIO".into(), scenario.into()),
            ("CODEX_STUB_LOG".into(), log.to_string_lossy().into_owned()),
            (
                "CODEX_STUB_RELEASE".into(),
                release.to_string_lossy().into_owned(),
            ),
        ],
        ..CodexConfig::default()
    };
    if scenario == "title-credential-override" {
        config
            .extra_env
            .push(("CODEX_API_KEY".into(), "stub-override".into()));
    }
    (config, log)
}

#[tokio::test]
async fn codex_title_uses_the_native_binary_of_an_npm_installation() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (platform, target) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux-x64", "x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => ("linux-arm64", "aarch64-unknown-linux-musl"),
        ("macos", "x86_64") => ("darwin-x64", "x86_64-apple-darwin"),
        ("macos", "aarch64") => ("darwin-arm64", "aarch64-apple-darwin"),
        _ => return,
    };
    let temp = TempDir::new().unwrap();
    let scope = temp.path().join("lib/node_modules/@openai");
    let package = scope.join("codex");
    let platform_package = scope.join(format!("codex-{platform}"));
    let vendor = platform_package.join("vendor").join(target);
    fs::create_dir_all(package.join("bin")).unwrap();
    fs::create_dir_all(vendor.join("bin")).unwrap();
    let platform_version = format!("0.172.0-{platform}");
    fs::write(
        package.join("package.json"),
        serde_json::json!({
            "name": "@openai/codex",
            "version": "0.172.0",
            "bin": {"codex": "bin/codex.js"},
            "optionalDependencies": {
                (format!("@openai/codex-{platform}")): format!("npm:@openai/codex@{platform_version}")
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        platform_package.join("package.json"),
        serde_json::json!({"name": "@openai/codex", "version": platform_version}).to_string(),
    )
    .unwrap();
    fs::write(
        vendor.join("codex-package.json"),
        serde_json::json!({
            "layoutVersion": 1, "version": "0.172.0", "target": target,
            "variant": "codex", "entrypoint": "bin/codex"
        })
        .to_string(),
    )
    .unwrap();
    fs::copy(stub(), vendor.join("bin/codex")).unwrap();
    symlink("codex", vendor.join("bin/codex-code-mode-host")).unwrap();
    let wrapper = package.join("bin/codex.js");
    // Stand in for npm's script, which can start a normal chat but is not a native title launcher.
    fs::write(
        &wrapper,
        "#!/bin/sh\nexec \"${0%/*}/codex-native\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let launcher = temp.path().join("bin/codex");
    fs::create_dir(launcher.parent().unwrap()).unwrap();
    symlink(
        vendor.join("bin/codex"),
        launcher.with_file_name("codex-native"),
    )
    .unwrap();
    symlink(wrapper, &launcher).unwrap();
    let (harness, _) = harness_with_executable(&temp, "title-npm", launcher);
    let mut params = start_params(&temp, None);
    params.cwd = temp
        .path()
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let started = harness.start_or_resume(params).await.unwrap();
    let fingerprint = started
        .session
        .title_route_fingerprint("gpt-stub".into())
        .await
        .expect("the npm package can name a chat");
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap(),
        "Доступ к кабинету CEO"
    );
    started.session.terminate(Duration::ZERO).await;
    let mut request = title_request(&temp);
    request.binding = TitleRouteBinding::Verify(fingerprint);
    assert_eq!(
        harness.generate_title(request).await.unwrap(),
        "Доступ к кабинету CEO"
    );
}

#[tokio::test]
async fn codex_title_rejects_a_launcher_that_can_replace_codex_home() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().unwrap();
    let (native, _) = harness(&temp, "title-native");
    let started = native
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let fingerprint = started
        .session
        .title_route_fingerprint("gpt-stub".into())
        .await
        .unwrap();
    started.session.terminate(Duration::ZERO).await;

    let wrapper = temp.path().join("profile-codex");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
export CODEX_HOME="$CODEX_STUB_SHARED_HOME/profile"
exec "${0%/*}/codex-native" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(stub(), temp.path().join("codex-native")).unwrap();
    let (harness, log) = harness_with_executable(&temp, "title-wrapper", wrapper);
    fs::create_dir(temp.path().join("title-wrapper-home/profile")).unwrap();
    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    assert_eq!(
        started
            .session
            .title_route_fingerprint("gpt-stub".into())
            .await,
        None
    );
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err()
            .code,
        code::POLICY_UNAVAILABLE
    );
    started.session.terminate(Duration::ZERO).await;
    let recorded = lines(&log);
    let mut request = title_request(&temp);
    request.binding = TitleRouteBinding::Verify(fingerprint);
    assert_eq!(
        harness.generate_title(request).await.unwrap_err().code,
        code::POLICY_UNAVAILABLE
    );
    assert_eq!(lines(&log), recorded);
}

#[tokio::test]
async fn codex_title_checks_the_home_reported_by_the_private_probe() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-wrong-private-home");
    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err()
            .code,
        code::POLICY_UNAVAILABLE
    );
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["method"] == "account/read" || entry["stubEvent"] == "title-exec")
    );
}

#[tokio::test]
async fn codex_title_refuses_exec_only_credential_overrides() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-credential-override");
    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err()
            .code,
        hoh_external_harness::code::POLICY_UNAVAILABLE,
    );
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["stubEvent"] == "title-exec")
    );
}

#[tokio::test]
async fn codex_title_declines_a_home_with_dotenv_proxy_settings() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-dotenv");
    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let fingerprint = started
        .session
        .title_route_fingerprint("gpt-stub".into())
        .await
        .unwrap();
    fs::write(
        temp.path().join("title-dotenv-home/.env"),
        "HTTPS_PROXY=http://proxy.example.test:8000\n",
    )
    .unwrap();
    let recorded = lines(&log);
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err()
            .code,
        code::POLICY_UNAVAILABLE
    );
    let mut cold_request = title_request(&temp);
    cold_request.binding = TitleRouteBinding::Verify(fingerprint);
    assert_eq!(
        harness.generate_title(cold_request).await.unwrap_err().code,
        code::POLICY_UNAVAILABLE
    );
    assert_eq!(lines(&log), recorded);
    started.session.terminate(Duration::ZERO).await;

    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    assert_eq!(
        started
            .session
            .title_route_fingerprint("gpt-stub".into())
            .await,
        None
    );
}

#[tokio::test]
async fn account_limits_read_real_windows_without_starting_a_thread() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "account-limits");

    let limits = harness.account_limits().await.unwrap().unwrap();
    let windows = limits.windows;
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0].remaining_percent, 84);
    assert_eq!(windows[0].window_minutes, Some(300));
    assert_eq!(windows[0].resets_at, Some(1795672800));
    assert_eq!(windows[1].remaining_percent, 43);
    assert_eq!(windows[1].window_minutes, Some(10080));
    assert_eq!(windows[2].name.as_deref(), Some("Code review"));
    assert_eq!(windows[2].remaining_percent, 0);
    assert_eq!(windows[2].resets_at, None);
    let credits = limits.reset_credits.unwrap();
    assert_eq!(credits.available_count, 3);
    assert_eq!(credits.next_credit_id.as_deref(), Some("next-credit"));
    assert_eq!(credits.next_expires_at, Some(1797000000));

    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "account/rateLimits/read"]
    );
}

#[tokio::test]
async fn account_limits_accept_a_reset_count_without_credit_details() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "account-limits");
    write_account_limits_response(
        &temp,
        &serde_json::json!({"result":{
            "rateLimitResetCredits":{"availableCount":2,"credits":null}
        }}),
    );
    let limits = harness.account_limits().await.unwrap().unwrap();
    let credits = limits.reset_credits.unwrap();
    assert_eq!(credits.available_count, 2);
    assert_eq!(credits.next_credit_id, None);
    assert_eq!(credits.next_expires_at, None);
}

#[tokio::test]
async fn earned_reset_forwards_the_attempt_key_and_optional_credit_id() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "account-limits");
    let pinned_key = "a41b9e8e-c4d2-48c4-b591-f494b9ff40c4";
    let automatic_key = "bf941653-61a9-4bab-9e9d-16a64652a4f5";
    for (idempotency_key, credit_id, outcome) in [
        (pinned_key, Some("next-credit"), "alreadyRedeemed"),
        (automatic_key, None, "reset"),
    ] {
        let result = harness
            .consume_reset_credit(ExecutorLimitsResetParams {
                executor: "codex".into(),
                idempotency_key: idempotency_key.into(),
                credit_id: credit_id.map(str::to_owned),
            })
            .await
            .unwrap();
        assert_eq!(serde_json::to_value(result).unwrap()["outcome"], outcome);
    }

    let requests = lines(&log);
    let consumes: Vec<_> = requests
        .iter()
        .filter(|entry| entry["method"] == "account/rateLimitResetCredit/consume")
        .map(|entry| entry["params"].clone())
        .collect();
    assert_eq!(
        consumes,
        [
            serde_json::json!({"idempotencyKey": pinned_key, "creditId": "next-credit"}),
            serde_json::json!({"idempotencyKey": automatic_key}),
        ]
    );
    assert!(
        requests
            .iter()
            .all(|entry| entry["method"] != "thread/start")
    );
}

fn write_account_limits_response(temp: &TempDir, response: &Value) {
    fs::write(
        temp.path().join("account-limits-home/limits-response.json"),
        serde_json::to_vec(response).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn account_limits_accept_legacy_map_variants() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "account-limits");
    let main = serde_json::json!({"limitId":"codex","primary":{"usedPercent":35}});
    for map in [None, Some(Value::Null), Some(serde_json::json!({}))] {
        let mut response = serde_json::json!({"result":{"rateLimits": main}});
        if let Some(map) = map {
            response["result"]["rateLimitsByLimitId"] = map;
        }
        write_account_limits_response(&temp, &response);
        let windows = harness.rate_limits().await.unwrap().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].remaining_percent, 65);
        assert_eq!(windows[0].name, None);
    }
}

#[tokio::test]
async fn account_limits_keyed_main_takes_precedence_and_keeps_model_windows() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "account-limits");
    write_account_limits_response(
        &temp,
        &serde_json::json!({"result":{
            "rateLimits":{"limitId":"codex","primary":{"usedPercent":99}},
            "rateLimitsByLimitId":{
                "codex":{"limitId":"codex","primary":{"usedPercent":20}},
                "spark":{"limitId":"spark","primary":{"usedPercent":70}}
            }
        }}),
    );
    let windows = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].remaining_percent, 80);
    assert_eq!(windows[0].name, None);
    assert_eq!(windows[1].remaining_percent, 30);
    assert_eq!(windows[1].name.as_deref(), Some("spark"));
}

#[tokio::test]
async fn account_limits_keep_sparse_windows_and_discard_invalid_timing() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "account-limits");
    write_account_limits_response(
        &temp,
        &serde_json::json!({"result":{
            "rateLimits":{
                "limitId":"codex",
                "primary":{"usedPercent":0,"windowDurationMins":0,"resetsAt":0},
                "secondary":{"usedPercent":250,"windowDurationMins":4294967296_u64,"resetsAt":8640000000001_u64}
            },
            "rateLimitsByLimitId":{"review":{
                "limitId":"review",
                "primary":{"usedPercent":"80"},
                "secondary":{"usedPercent":100,"windowDurationMins":10080}
            }}
        }}),
    );
    let windows = harness.rate_limits().await.unwrap().unwrap();
    let values: Vec<_> = windows
        .iter()
        .map(|w| {
            (
                w.name.as_deref(),
                w.remaining_percent,
                w.window_minutes,
                w.resets_at,
            )
        })
        .collect();
    assert_eq!(
        values,
        [
            (None, 100, None, None),
            (None, 0, None, None),
            (Some("review"), 0, Some(10080), None)
        ]
    );
}

#[tokio::test]
async fn account_limits_recovers_after_rpc_failure_without_changing_auth() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "account-limits");
    let auth = temp.path().join("account-limits-home/auth.json");
    let before = fs::read(&auth).unwrap();
    write_account_limits_response(
        &temp,
        &serde_json::json!({"error":{"code":-32000,"message":"temporary failure"}}),
    );
    assert!(harness.rate_limits().await.is_err());
    assert_eq!(fs::read(&auth).unwrap(), before);
    fs::remove_file(temp.path().join("account-limits-home/limits-response.json")).unwrap();
    let windows = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(windows[0].remaining_percent, 84);
    assert_eq!(fs::read(&auth).unwrap(), before);
    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|record| record["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "account/rateLimits/read"].repeat(2)
    );
}

#[tokio::test]
async fn workspace_skills_are_listed_without_starting_a_thread() {
    let temp = TempDir::new().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let (harness, log) = harness(&temp, "workspace-skills");

    let catalog = harness.commands(cwd.clone()).await.unwrap();
    assert_eq!(
        catalog
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        ["goal", "feedback"]
    );
    assert_eq!(catalog.skills.len(), 1);
    assert_eq!(catalog.skills[0].name, "review");
    assert_eq!(
        catalog.skills[0].description.as_deref(),
        Some("Review changes")
    );
    assert_eq!(
        catalog.skills[0].source_file,
        Some(cwd.join(".agents/skills/review/SKILL.md"))
    );
    assert!(catalog.commands.iter().all(|command| command.source_file.is_none()));
    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert_eq!(methods, ["initialize", "initialized", "skills/list"]);
    assert_eq!(
        requests.last().unwrap()["params"]["cwds"][0],
        cwd.to_str().unwrap()
    );
    assert!(requests[0]["args"].as_array().unwrap().iter().any(|arg| {
        arg.as_str().is_some_and(|arg| {
            arg.starts_with("projects={")
                && arg.contains(cwd.to_str().unwrap())
                && arg.contains("trust_level=\"untrusted\"")
        })
    }));
}

fn start_params(temp: &TempDir, resume: Option<String>) -> StartParams {
    StartParams {
        session_id: "hoh-session".into(),
        cwd: temp.path().to_string_lossy().into_owned(),
        cwd_identity: None,
        model: Some("gpt-stub".into()),
        effort: Some("high".into()),
        service_tier: None,
        interaction_mode: InteractionMode::Default,
        policy: HarnessPolicy::default(),
        managed_delegation: false,
        resume: resume.map(Into::into),
    }
}

fn title_request(temp: &TempDir) -> TitleRequest {
    use std::os::unix::fs::MetadataExt;

    let cwd = temp.path().canonicalize().unwrap();
    let metadata = cwd.metadata().unwrap();
    TitleRequest {
        prompt: "Generate a short title for: У CEO не открывается кабинет\n".into(),
        model: Some("gpt-stub".into()),
        workspace: Some(TitleWorkspace::new(
            cwd,
            [metadata.dev(), metadata.ino()],
            temp.path().to_owned(),
        )),
        ..TitleRequest::default()
    }
}

#[tokio::test]
async fn codex_title_uses_the_verified_thread_route_and_isolated_json_output() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-default");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let request = title_request(&temp);
    let prompt = request.prompt.clone();
    assert_eq!(
        started.session.generate_title(request).await.unwrap(),
        "Доступ к кабинету CEO"
    );
    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "initialized",
            "config/read",
            "configRequirements/read",
            "collaborationMode/list",
            "thread/start",
            "initialize",
            "initialized",
            "config/read",
            "configRequirements/read",
            "initialize",
            "initialized",
            "account/read",
            "account/read",
        ]
    );
    let start = requests
        .iter()
        .find(|entry| entry["method"] == "thread/start")
        .unwrap();
    assert_eq!(start["params"]["config"]["openai_base_url"], "");
    assert_eq!(
        start["params"]["config"]["cli_auth_credentials_store"],
        "file"
    );
    let exec = requests
        .iter()
        .find(|entry| entry["stubEvent"] == "title-exec")
        .unwrap();
    assert_eq!(exec["prompt"], prompt);
    let cwd = Path::new(exec["cwd"].as_str().unwrap());
    assert_ne!(cwd, temp.path());
    assert!(!cwd.exists());
    let args: Vec<_> = exec["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    for required in [
        "--ephemeral",
        "--ignore-user-config",
        "--output-schema",
        "--model=gpt-stub",
        "cli_auth_credentials_store=\"file\"",
        "openai_base_url=\"\"",
        "chatgpt_base_url=\"https://chatgpt.com/backend-api/\"",
        "shell_tool",
        "hooks",
        "read-only",
    ] {
        assert!(args.contains(&required), "missing {required}: {args:?}");
    }
    assert!(!args.iter().any(|arg| arg.contains(prompt.as_str())));
}

#[tokio::test]
async fn codex_title_pins_verified_credentials_through_exec() {
    for live in [true, false] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, "title-auth-switch");
        let started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let mut request = title_request(&temp);
        let title = if live {
            started.session.generate_title(request).await
        } else {
            let fingerprint = started
                .session
                .title_route_fingerprint("gpt-stub".into())
                .await
                .unwrap();
            drop(started);
            request.binding = TitleRouteBinding::Verify(fingerprint);
            harness.generate_title(request).await
        };
        let title = title.unwrap_or_else(|error| {
            let entries = lines(&log);
            let methods: Vec<_> = entries
                .iter()
                .filter_map(|entry| entry["method"].as_str())
                .collect();
            panic!("Codex title failed with live={live}: {error:?}; methods: {methods:?}");
        });
        assert_eq!(title, "Доступ к кабинету CEO");
        assert!(
            !temp
                .path()
                .join("title-auth-switch-home/replacement-auth.json")
                .exists()
        );
        assert_eq!(
            lines(&log)
                .iter()
                .filter(|entry| entry["stubEvent"] == "title-exec")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn codex_title_allows_private_account_discovery_past_the_config_probe_timeout() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "title-slow-account");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let fingerprint = started
        .session
        .title_route_fingerprint("gpt-stub".into())
        .await
        .unwrap();
    drop(started);
    let mut request = title_request(&temp);
    request.binding = TitleRouteBinding::Verify(fingerprint);
    assert_eq!(
        harness.generate_title(request).await.unwrap(),
        "Доступ к кабинету CEO"
    );
}

#[tokio::test]
async fn managed_sandbox_downgrades_saved_full_access_before_start_or_resume() {
    for (scenario, resume, sandbox, turn_sandbox) in [
        (
            "managed-permissions",
            None,
            "workspace-write",
            "workspaceWrite",
        ),
        (
            "managed-approval",
            None,
            "workspace-write",
            "workspaceWrite",
        ),
        (
            "managed-permissions",
            Some("thread-stub"),
            "workspace-write",
            "workspaceWrite",
        ),
        (
            "managed-read-only",
            Some("thread-stub"),
            "read-only",
            "readOnly",
        ),
    ] {
        let temp = TempDir::new().unwrap();
        let (harness, path) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(
                start_params(&temp, resume.map(str::to_owned)),
                AccessMode::Full,
            )
            .await
            .unwrap();
        assert_eq!(started.result.resumed, resume.is_some());
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "managed-turn".into(),
                text: "original prompt".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        while !matches!(
            event(&mut started.events).await,
            HarnessEvent::TurnCompleted { .. }
        ) {}
        started.session.terminate(Duration::from_millis(100)).await;

        let messages = lines(&path);
        let thread_method = if resume.is_some() {
            "thread/resume"
        } else {
            "thread/start"
        };
        let thread = messages
            .iter()
            .find(|message| message["method"] == thread_method)
            .unwrap();
        assert_eq!(thread["params"]["sandbox"], sandbox);
        let mut prompts = messages
            .iter()
            .filter(|message| message["method"] == "turn/start");
        let prompt = prompts.next().unwrap();
        assert!(prompts.next().is_none());
        assert_eq!(prompt["params"]["input"][0]["text"], "original prompt");
        assert_eq!(prompt["params"]["sandboxPolicy"]["type"], turn_sandbox);
        assert_eq!(
            prompt["params"]["sandboxPolicy"]["writableRoots"].is_array(),
            sandbox == "workspace-write"
        );
    }
}

#[tokio::test]
async fn managed_policy_with_no_compatible_preset_refuses_before_opening_a_thread() {
    let temp = TempDir::new().unwrap();
    let (harness, path) = harness(&temp, "managed-incompatible");
    let failure = match harness
        .start_with_access(start_params(&temp, None), AccessMode::Full)
        .await
    {
        Ok(_) => panic!("managed policy forbids every Atelier preset"),
        Err(failure) => failure,
    };
    assert_eq!(failure.code, hoh_external_harness::code::POLICY_UNAVAILABLE);
    assert!(failure.message.contains("managed"));
    assert!(
        lines(&path)
            .iter()
            .all(|message| message["method"] != "thread/start")
    );
}

#[tokio::test]
async fn native_policy_rejection_without_advertised_requirements_is_actionable() {
    let temp = TempDir::new().unwrap();
    let (harness, path) = harness(&temp, "unreported-policy");
    let started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Full)
        .await
        .unwrap();
    let failure = started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "managed-rejected".into(),
            text: "one prompt".into(),
            images: Vec::new(),
        })
        .await
        .unwrap_err();
    started.session.terminate(Duration::from_millis(100)).await;
    assert_eq!(failure.code, hoh_external_harness::code::POLICY_UNAVAILABLE);
    assert!(
        failure
            .message
            .starts_with("Codex's managed policy rejected")
    );
    assert!(failure.message.contains("set by MDM"));
    assert_eq!(
        lines(&path)
            .iter()
            .filter(|message| message["method"] == "turn/start")
            .count(),
        1
    );
}

#[tokio::test]
async fn codex_title_cannot_spend_a_shared_refresh_token_on_unauthorized() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-unauthorized");
    let auth = temp.path().join("title-unauthorized-home/auth.json");
    let original = fs::read(&auth).unwrap();
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    assert!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .is_err()
    );
    assert_eq!(fs::read(auth).unwrap(), original);
    assert!(
        lines(&log)
            .iter()
            .any(|entry| entry["stubEvent"] == "title-exec")
    );
}

#[tokio::test]
async fn codex_title_workspace_verification_cannot_refresh_the_shared_login() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-probe-unauthorized");
    let auth = temp.path().join("title-probe-unauthorized-home/auth.json");
    let original = fs::read(&auth).unwrap();
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let mut request = title_request(&temp);
    request.binding = TitleRouteBinding::Verify(
        started
            .session
            .title_route_fingerprint("gpt-stub".into())
            .await
            .unwrap(),
    );
    started.session.terminate(Duration::ZERO).await;
    fs::write(temp.path().join("require-refresh-guard"), "").unwrap();
    assert_eq!(
        harness.generate_title(request).await.unwrap_err().code,
        code::POLICY_UNAVAILABLE
    );
    assert_eq!(fs::read(auth).unwrap(), original);
    let requests = lines(&log);
    assert!(
        requests
            .iter()
            .any(|entry| entry["stubEvent"] == "private-probe-unauthorized")
    );
    assert!(
        !requests
            .iter()
            .any(|entry| entry["stubEvent"] == "title-exec")
    );
}

#[tokio::test]
async fn codex_title_rejects_a_snapshot_for_a_different_account() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-auth-switch-before-snapshot");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    fs::write(temp.path().join("switch-account"), "").unwrap();
    assert_eq!(
        started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err()
            .code,
        code::POLICY_UNAVAILABLE,
    );
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["stubEvent"] == "title-exec")
    );
    assert!(
        !temp
            .path()
            .join("title-auth-switch-before-snapshot-home/replacement-auth.json")
            .exists()
    );
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["method"] == "account/read")
            .count(),
        2
    );
}

#[tokio::test]
async fn codex_title_matches_the_saved_route_after_the_native_session_closes() {
    use std::os::unix::fs::MetadataExt;

    #[derive(serde::Serialize)]
    struct LegacyLauncher {
        path: PathBuf,
        identity: (u64, u64, u64, i64, i64, i64, i64),
    }

    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-default");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let fingerprint = started
        .session
        .title_route_fingerprint("gpt-stub".into())
        .await
        .unwrap();
    started
        .session
        .generate_title(title_request(&temp))
        .await
        .unwrap();
    drop(started);

    let path = stub().canonicalize().unwrap();
    let metadata = path.metadata().unwrap();
    let legacy_fingerprint = hoh_external_harness::title_route_digest(&(
        "codex-title-v2",
        "0.166.0",
        "file",
        serde_json::json!({
            "account": {"type": "chatgpt", "email": "original@example.test", "planType": "pro"},
            "workspaceRouting": null
        }),
        false,
        temp.path().canonicalize().unwrap(),
        "gpt-stub",
        LegacyLauncher {
            path,
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        },
    ))
    .unwrap();
    for saved in [fingerprint, legacy_fingerprint] {
        let mut cold_request = title_request(&temp);
        cold_request.binding = TitleRouteBinding::Verify(saved);
        assert_eq!(
            harness.generate_title(cold_request).await.unwrap(),
            "Доступ к кабинету CEO"
        );
    }
    let mut mismatched = title_request(&temp);
    mismatched.binding = TitleRouteBinding::Verify([0; 32]);
    assert_eq!(
        harness.generate_title(mismatched).await.unwrap_err().code,
        code::POLICY_UNAVAILABLE
    );
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["stubEvent"] == "title-exec")
            .count(),
        3
    );
}

#[tokio::test]
async fn codex_title_requires_a_matching_workspace_identity() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-default");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let mut request = title_request(&temp);
    request.workspace = Some(TitleWorkspace::new(
        temp.path().canonicalize().unwrap(),
        [0, 0],
        temp.path().to_owned(),
    ));

    let before = lines(&log);
    let error = started.session.generate_title(request).await.unwrap_err();
    assert!(error.message.contains("conversation folder has changed"));
    assert_eq!(lines(&log), before);
}

#[tokio::test]
async fn codex_title_rejects_custom_routes_and_accepts_only_schema_responses() {
    let temp = TempDir::new().unwrap();
    for scenario in [
        "title-custom-config",
        "title-custom-thread",
        "title-managed",
        "title-keyring",
        "title-auto-store",
    ] {
        let (harness, log) = harness(&temp, scenario);
        let started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let error = started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err();
        assert_eq!(error.code, hoh_external_harness::code::POLICY_UNAVAILABLE);
        assert!(
            !lines(&log)
                .iter()
                .any(|entry| entry["stubEvent"] == "title-exec")
        );
    }
    for (scenario, expected) in [
        (
            "title-invalid-output",
            Err(hoh_external_harness::code::PROTOCOL),
        ),
        ("title-no-subject", Ok("")),
    ] {
        let (harness, _) = harness(&temp, scenario);
        let started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let result = started.session.generate_title(title_request(&temp)).await;
        assert_eq!(
            result.as_deref().map_err(|error| error.code.as_str()),
            expected
        );
    }
}

#[tokio::test]
async fn codex_title_refuses_route_changes_after_start_or_resume() {
    for resume in [None, Some("thread-stub".to_owned())] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, "title-changing-route");
        let marker = temp.path().join("custom-route");
        let initially_custom = resume.is_some();
        if initially_custom {
            fs::write(&marker, "").unwrap();
        }
        let started = harness
            .start_or_resume(start_params(&temp, resume))
            .await
            .unwrap();
        if initially_custom {
            fs::remove_file(&marker).unwrap();
        } else {
            fs::write(&marker, "").unwrap();
        }
        let error = started
            .session
            .generate_title(title_request(&temp))
            .await
            .unwrap_err();
        assert_eq!(error.code, hoh_external_harness::code::POLICY_UNAVAILABLE);
        assert!(
            !lines(&log)
                .iter()
                .any(|entry| entry["stubEvent"] == "title-exec")
        );
    }
}

#[tokio::test]
async fn codex_title_requires_the_current_account_to_match_the_live_thread() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "title-changing-account");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    fs::write(temp.path().join("changed-account"), "").unwrap();

    let error = started
        .session
        .generate_title(title_request(&temp))
        .await
        .unwrap_err();
    assert_eq!(error.code, hoh_external_harness::code::POLICY_UNAVAILABLE);
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["stubEvent"] == "title-exec")
    );
}

#[tokio::test]
async fn codex_title_uses_the_verified_route_with_changed_or_missing_version_metadata() {
    for scenario in ["title-changing-version", "title-no-version"] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let fingerprint = started
            .session
            .title_route_fingerprint("gpt-stub".into())
            .await
            .unwrap();
        fs::write(temp.path().join("changed-version"), "").unwrap();

        assert_eq!(
            started
                .session
                .generate_title(title_request(&temp))
                .await
                .unwrap(),
            "Доступ к кабинету CEO"
        );
        drop(started);
        let mut cold_request = title_request(&temp);
        cold_request.binding = TitleRouteBinding::Verify(fingerprint);
        assert_eq!(
            harness.generate_title(cold_request).await.unwrap(),
            "Доступ к кабинету CEO"
        );
        assert_eq!(
            lines(&log)
                .iter()
                .filter(|entry| entry["stubEvent"] == "title-exec")
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn codex_prompt_suggestion_samples_once_and_rejects_a_late_result() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "prompt-suggestion");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let control = started.session.clone();
    assert_eq!(control.prompt_suggestion("first".into()).await, None);
    suggestion_test_turn(&mut started, "first").await;
    assert_eq!(control.prompt_suggestion("wrong".into()).await, None);
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["method"] == "thread/sample")
    );
    let (left, right) = tokio::join!(
        control.prompt_suggestion("first".into()),
        control.prompt_suggestion("first".into())
    );
    assert_eq!(left.as_deref(), Some("Add a regression test"));
    assert_eq!(right, left);
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["method"] == "thread/sample")
            .count(),
        1
    );

    suggestion_test_turn(&mut started, "second").await;
    let late = tokio::spawn(control.prompt_suggestion("second".into()));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !lines(&log).iter().any(|entry| {
            entry["method"] == "thread/sample"
                && entry["params"]["expectedTurnId"] == "sample-turn-2"
        }) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    suggestion_test_turn(&mut started, "third").await;
    assert_eq!(late.await.unwrap(), None);
    assert_eq!(control.prompt_suggestion("first".into()).await, None);
    assert_eq!(
        control.prompt_suggestion("third".into()).await,
        None,
        "no impersonated delegated wake"
    );
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["method"] == "thread/sample")
            .count(),
        3
    );

    suggestion_test_turn(&mut started, "fourth").await;
    control.interrupt().await.unwrap();
    assert_eq!(control.prompt_suggestion("fourth".into()).await, None);
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["method"] == "thread/sample")
            .count(),
        3
    );
    control.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn codex_prompt_suggestion_silences_an_older_app_server_without_fallback() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "prompt-suggestion-unsupported");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    for turn in ["first", "second"] {
        suggestion_test_turn(&mut started, turn).await;
        assert_eq!(started.session.prompt_suggestion(turn.into()).await, None);
    }
    let requests = lines(&log);
    assert_eq!(
        requests
            .iter()
            .filter(|entry| entry["method"] == "thread/sample")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|entry| entry["method"] == "turn/start")
            .count(),
        2
    );
    assert_eq!(
        requests
            .iter()
            .filter(|entry| entry["method"] == "thread/start")
            .count(),
        1
    );
    started.session.terminate(Duration::ZERO).await;
}

async fn suggestion_test_turn(started: &mut Started, id: &str) {
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: id.into(),
            text: "Complete this turn".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, id);
                return;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("the stub turn failed: {error}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn codex_feedback_checks_native_thread_and_omits_empty_reason() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "feedback");
    let started = harness
        .start_or_resume(start_params(&temp, Some("feedback-thread".into())))
        .await
        .unwrap();
    assert_eq!(
        started
            .session
            .upload_feedback("other-thread".into(), None)
            .await
            .unwrap_err()
            .code,
        code::SESSION_NOT_FOUND,
    );
    assert_eq!(
        started
            .session
            .upload_feedback("feedback-thread".into(), None)
            .await
            .unwrap(),
        "fixture-feedback-id",
    );
    let requests = lines(&log);
    let feedback: Vec<_> = requests
        .iter()
        .filter(|request| request["method"] == "feedback/upload")
        .collect();
    assert_eq!(feedback.len(), 1);
    assert_eq!(
        feedback[0]["params"],
        serde_json::json!({
            "threadId": "feedback-thread", "classification": "bug", "includeLogs": true,
        })
    );
    assert!(
        !requests
            .iter()
            .any(|request| request["method"] == "turn/start")
    );
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn codex_feedback_with_older_cli_reports_the_missing_method() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "feedback-unsupported");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let failure = started
        .session
        .upload_feedback(started.result.native_session_id.to_string(), None)
        .await
        .unwrap_err();
    assert_eq!(failure.code, code::POLICY_UNAVAILABLE);
    assert!(failure.message.contains("Update Codex"));
    started.session.terminate(Duration::ZERO).await;
}

fn lines(path: &Path) -> Vec<Value> {
    let contents = fs::read_to_string(path).unwrap_or_default();
    let complete = contents
        .strip_suffix('\n')
        .unwrap_or_else(|| contents.rsplit_once('\n').map_or("", |(prefix, _)| prefix));
    complete
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn child_is_running(pid: u32) -> bool {
    assert_ne!(pid, 0, "the fixture did not start a child");
    let probe = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "state="])
        .env_clear()
        .output()
        .expect("read process state");
    assert!(probe.stderr.is_empty(), "ps failed for {pid}: {probe:?}");
    let state = probe
        .stdout
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace());
    match (probe.status.code(), state) {
        (Some(1), None) => false,
        (Some(0), Some(state)) => !matches!(state, b'Z' | b'X'),
        _ => panic!("ps failed for {pid}: {probe:?}"),
    }
}

async fn running_child(log: &Path) -> u32 {
    let pid = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(pid) = lines(log).iter().find_map(|line| line["childPid"].as_u64()) {
                return u32::try_from(pid).expect("fixture child PID fits in u32");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fixture reported a child PID");
    assert!(child_is_running(pid), "fixture child {pid} never ran");
    pid
}

async fn assert_child_stopped(pid: u32, message: &str) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while child_is_running(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{message}: child {pid} survived"));
}

async fn event(events: &mut tokio::sync::mpsc::Receiver<HarnessEvent>) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn malformed_text_and_file_change_notifications_end_with_local_diagnostics() {
    for (scenario, diagnostic) in [
        ("malformed-agent-delta", "incomplete answer update"),
        ("malformed-file-change", "incomplete file-change list"),
    ] {
        let temp = TempDir::new().unwrap();
        let (harness, _) = harness(&temp, scenario);
        let mut started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                turn_id: "protocol-diagnostic".into(),
                text: "Continue with the fixture.".into(),
                ..PromptParams::default()
            })
            .await
            .unwrap();
        loop {
            match event(&mut started.events).await {
                HarnessEvent::SessionEnded {
                    message: Some(message),
                    ..
                } => {
                    assert!(message.contains(diagnostic), "{message}");
                    assert!(message.to_ascii_lowercase().contains("retry"), "{message}");
                    break;
                }
                HarnessEvent::SessionEnded { message: None, .. } => {
                    panic!("missing local diagnostic")
                }
                _ => {}
            }
        }
    }
}

async fn turn_aborted(events: &mut tokio::sync::mpsc::Receiver<HarnessEvent>, expected: &str) {
    loop {
        match event(events).await {
            HarnessEvent::TurnAborted { turn_id } => {
                assert_eq!(turn_id, expected);
                return;
            }
            HarnessEvent::SessionEnded {
                reason, message, ..
            } => panic!("session ended before {expected} was aborted: {reason:?}: {message:?}"),
            _ => {}
        }
    }
}

async fn protocol_end_without_a_request_card(
    events: &mut tokio::sync::mpsc::Receiver<HarnessEvent>,
    scenario: &str,
) {
    loop {
        match event(events).await {
            HarnessEvent::ApprovalRequested { .. } | HarnessEvent::QuestionAsked { .. } => {
                panic!("{scenario}: a stale or foreign request was shown to the user")
            }
            HarnessEvent::SessionEnded {
                reason, message, ..
            } => {
                assert_eq!(reason, hoh_external_harness::EndReason::ProtocolError);
                assert!(message.as_deref().is_some_and(|text| !text.is_empty()));
                return;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn plan_is_refused_before_starting_a_thread_when_codex_does_not_offer_it() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "plan-refused");
    let mut params = start_params(&temp, None);
    params.interaction_mode = InteractionMode::Plan;
    let failure = match harness.start_with_access(params, AccessMode::Full).await {
        Ok(_) => panic!("a native plan was not available"),
        Err(failure) => failure,
    };
    assert_eq!(failure.code, code::POLICY_UNAVAILABLE);
    assert!(failure.message.contains("did not offer Plan mode"));
    let requests = lines(&log);
    assert!(requests.iter().any(|entry| entry["method"] == "collaborationMode/list"));
    assert!(!requests.iter().any(|entry| matches!(entry["method"].as_str(), Some("thread/start" | "turn/start"))));
}

#[tokio::test]
async fn codex_plan_uses_native_mode_and_surfaces_the_completed_root_plan() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "plan-supported");
    assert_eq!(harness.discover().await.unwrap().supports_plan_mode, Some(true));

    let mut plan = start_params(&temp, None);
    plan.interaction_mode = InteractionMode::Plan;
    let mut started = harness.start_with_access(plan, AccessMode::Confirm).await.unwrap();
    let native_id = started.result.native_session_id.to_string();
    started.session.prompt(PromptParams {
        turn_id: "outline".into(),
        text: "Outline the fixture change.".into(),
        ..Default::default()
    }).await.unwrap();
    let mut plans = Vec::new();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ProposedPlan { item_id, markdown } => plans.push((item_id, markdown)),
            HarnessEvent::TurnCompleted { .. } => break,
            HarnessEvent::TurnFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert_eq!(plans, vec![("plan-native".into(), "# Proposed plan\n\n1. Inspect the workspace.\n2. Add the verification.".into())]);
    started.session.terminate(Duration::from_millis(300)).await;

    let mut resumed = harness.start_with_access(start_params(&temp, Some(native_id.clone())), AccessMode::Confirm).await.unwrap();
    assert_eq!(resumed.result.native_session_id.to_string(), native_id);
    resumed.session.prompt(PromptParams {
        turn_id: "next".into(),
        text: "Continue the fixture chat.".into(),
        ..Default::default()
    }).await.unwrap();
    while !matches!(event(&mut resumed.events).await, HarnessEvent::TurnCompleted { .. }) {}
    let requests = lines(&log);
    let params = requests.iter().filter(|entry| entry["method"] == "turn/start").map(|entry| &entry["params"]).collect::<Vec<_>>();
    assert_eq!(params.len(), 2);
    for (turn, mode) in params.into_iter().zip(["plan", "default"]) {
        assert_eq!(turn["threadId"], native_id);
        assert_eq!(turn["approvalPolicy"], "untrusted");
        assert_eq!(turn["sandboxPolicy"]["type"], "workspaceWrite");
        assert_eq!(
            turn["collaborationMode"],
            serde_json::json!({"mode":mode,"settings":{"model":"gpt-stub","reasoning_effort":"high","developer_instructions":null}}),
        );
    }
}

#[tokio::test]
async fn discovery_uses_app_server_models_and_account() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "discover");
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models.len(), 1);
    assert_eq!(found.models[0].id, "gpt-stub");
    assert_eq!(found.models[0].default_effort.as_deref(), Some("medium"));
    assert_eq!(found.models[0].effort_levels.len(), 3);
}

#[tokio::test]
async fn initialize_drains_large_stderr_before_discovery_can_continue() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "initialize-stderr-pressure");
    let (found, status) = harness.discover_with_status().await.unwrap();

    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models[0].id, "gpt-stub");
    let wire = lines(&log);
    let methods: Vec<_> = wire
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert!(methods.starts_with(&["initialize", "initialized"]));
    assert!(methods.contains(&"model/list"));
    assert!(methods.contains(&"account/read"));
}

#[tokio::test]
async fn initialize_reports_stderr_and_exit_status_before_thread_start() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "initialize-exit");
    let error = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .err()
        .expect("an exited server cannot start a thread");

    assert_eq!(error.code, code::CLOSED);
    assert!(error.message.contains("exit code 17"), "{error}");
    assert!(
        error
            .message
            .contains("synthetic startup dependency unavailable"),
        "{error}"
    );
    let wire = lines(&log);
    let methods: Vec<_> = wire
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert_eq!(methods, ["initialize"]);
}

#[tokio::test]
async fn discovery_marks_a_missing_required_app_server_method_incompatible() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "probe-method-missing");
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unsupported);
    assert!(
        found
            .detail
            .as_deref()
            .is_some_and(|text| text.contains("required discovery method"))
    );
}

#[tokio::test]
async fn folder_trust_is_explicit_in_thread_start_and_retained_for_turn() {
    for trusted in [false, true] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, "trust");
        let mut started = harness
            .start_with_folder_trust(start_params(&temp, None), AccessMode::Confirm, trusted)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-trust".into(),
                text: "hello".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        loop {
            if matches!(
                event(&mut started.events).await,
                HarnessEvent::ApprovalRequested { .. }
            ) {
                break;
            }
        }
        started.session.terminate(Duration::from_millis(100)).await;
        let wire = lines(&log);
        let thread = wire
            .iter()
            .find(|line| line["method"] == "thread/start")
            .unwrap();
        let turn = wire
            .iter()
            .find(|line| line["method"] == "turn/start")
            .unwrap();
        let cwd = temp.path().to_str().unwrap();
        assert_eq!(
            thread["params"]["config"]["projects"][cwd]["trust_level"],
            if trusted { "trusted" } else { "untrusted" }
        );
        assert_eq!(turn["params"]["cwd"], cwd);
        // Codex 0.166's generated TurnStartParams has no config field; the thread config applies.
        assert!(turn["params"].get("config").is_none());
    }
}

#[tokio::test]
async fn codex_turns_deliver_attached_images_with_or_without_text() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==";
    for text in ["Describe these screenshots", ""] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, "trust");
        let started = harness
            .start_with_folder_trust(start_params(&temp, None), AccessMode::Confirm, true)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-images".into(),
                text: text.into(),
                images: ["first.png", "second.png"]
                    .into_iter()
                    .map(|name| PromptImage {
                        media_type: "image/png".into(),
                        data: PNG.into(),
                        name: Some(name.into()),
                    })
                    .collect(),
            })
            .await
            .unwrap();
        started.session.terminate(Duration::from_millis(100)).await;
        let wire = lines(&log);
        let turn = wire
            .iter()
            .find(|line| line["method"] == "turn/start")
            .unwrap();
        let image =
            serde_json::json!({"type":"image","url":format!("data:image/png;base64,{PNG}")});
        let mut expected = vec![];
        if !text.is_empty() {
            expected.push(serde_json::json!({"type":"text","text":text}));
        }
        expected.extend([image.clone(), image]);
        assert_eq!(turn["params"]["input"], serde_json::json!(expected));
    }
}

#[tokio::test]
async fn credential_tool_routes_into_a_dedicated_request_and_refuses_native_secret_questions() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "credential-card");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-secret".into(),
            text: "Request test credential".into(),
            images: vec![],
        })
        .await
        .unwrap();
    let request = loop {
        if let HarnessEvent::QuestionAsked {
            request_id,
            questions,
            ..
        } = event(&mut started.events).await
        {
            assert_eq!(questions.len(), 1);
            assert!(questions[0].secret_file);
            assert_eq!(questions[0].header.as_deref(), Some("Test key"));
            break request_id;
        }
    };
    let path = temp.path().join(format!("turn-{}", "0".repeat(64)));
    let path = path.to_str().unwrap().to_owned();
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id: request,
            response: HarnessResponse::Answer {
                answers: vec![QuestionAnswer {
                    id: "credential".into(),
                    selected: vec![],
                    custom: Some(path.clone()),
                }],
            },
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if lines(&log).iter().any(|line| line["id"] == "file-secret") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    assert!(wire.iter().any(|line| line["method"] == "thread/start"
        && line["params"]["dynamicTools"][0]["name"] == "request_secret"));
    assert!(
        wire.iter()
            .any(|line| line["id"] == "native-secret" && line["error"]["code"] == -32602)
    );
    let result = wire
        .iter()
        .find(|line| line["id"] == "file-secret")
        .unwrap();
    assert_eq!(result["result"]["success"], true);
    let content: Value = serde_json::from_str(
        result["result"]["contentItems"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(content["status"], "saved");
    assert_eq!(content["file"], path);
}
#[tokio::test]
async fn codex_dynamic_delegate_tool_emits_the_scoped_call_and_receives_a_structured_result() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "delegation-tool");
    let mut params = start_params(&temp, None);
    params.managed_delegation = true;
    let mut started = harness
        .start_with_access(params, AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-with-delegate".into(),
            text: "Run the stub".into(),
            images: vec![],
        })
        .await
        .unwrap();
    let request_id = loop {
        match event(&mut started.events).await {
            HarnessEvent::DelegationRequested {
                request_id,
                call_id,
                task,
                title,
                wait_timeout_ms,
            } => {
                assert_eq!(call_id, "task-call-1");
                assert_eq!(task, "Independent native task");
                assert_eq!(title.as_deref(), Some("Review"));
                assert_eq!(wait_timeout_ms, Some(4_000));
                break request_id;
            }
            HarnessEvent::SessionEnded { .. } => panic!("The stub tool call was not delivered"),
            _ => {}
        }
    };
    let result = json!({"status":"started","childThreadId":"hoh-task-proof"}).to_string();
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id,
            response: HarnessResponse::Delegation {
                success: true,
                content: result.clone(),
            },
        })
        .await
        .unwrap();
    loop {
        if matches!(
            event(&mut started.events).await,
            HarnessEvent::TurnCompleted { .. }
        ) {
            break;
        }
    }
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    let registration = wire
        .iter()
        .find(|line| line["method"] == "thread/start")
        .unwrap();
    assert!(
        registration["params"]["dynamicTools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "delegate_task")
    );
    assert!(
        wire.iter()
            .any(|line| line["id"] == "delegate-invalid" && line["error"]["code"] == -32602)
    );
    let response = wire
        .iter()
        .find(|line| line["id"] == "delegate-native")
        .unwrap();
    assert_eq!(
        response["result"],
        json!({"success":true,"contentItems":[{"type":"inputText","text":result}]})
    );
}

#[tokio::test]
async fn every_mode_is_present_on_thread_and_first_turn() {
    let expected = [
        (
            AccessMode::Confirm,
            "untrusted",
            "user",
            "workspace-write",
            "workspaceWrite",
        ),
        (
            AccessMode::AutoAcceptEdits,
            "on-request",
            "user",
            "workspace-write",
            "workspaceWrite",
        ),
        (
            AccessMode::Auto,
            "on-request",
            "auto_review",
            "workspace-write",
            "workspaceWrite",
        ),
        (
            AccessMode::Full,
            "granular",
            "user",
            "danger-full-access",
            "dangerFullAccess",
        ),
    ];
    for (index, (mode, approval, reviewer, sandbox, turn_sandbox)) in
        expected.into_iter().enumerate()
    {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, &format!("mode-{index}"));
        let mut started = harness
            .start_with_access(start_params(&temp, None), mode)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-hoh".into(),
                text: "hello".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        loop {
            if matches!(
                event(&mut started.events).await,
                HarnessEvent::ApprovalRequested { .. }
            ) {
                break;
            }
        }
        started.session.terminate(Duration::from_millis(100)).await;
        let wire = lines(&log);
        let thread = wire
            .iter()
            .find(|line| line.get("method") == Some(&Value::String("thread/start".into())))
            .unwrap();
        let turn = wire
            .iter()
            .find(|line| line.get("method") == Some(&Value::String("turn/start".into())))
            .unwrap();
        assert_eq!(
            thread
                .pointer("/params/approvalsReviewer")
                .and_then(Value::as_str),
            Some(reviewer)
        );
        assert_eq!(
            thread.pointer("/params/sandbox").and_then(Value::as_str),
            Some(sandbox)
        );
        assert_eq!(
            turn.pointer("/params/approvalsReviewer")
                .and_then(Value::as_str),
            Some(reviewer)
        );
        assert_eq!(
            turn.pointer("/params/sandboxPolicy/type")
                .and_then(Value::as_str),
            Some(turn_sandbox)
        );
        if mode == AccessMode::Confirm {
            assert_eq!(thread["params"]["approvalPolicy"], "untrusted");
            assert_eq!(
                turn["params"]["sandboxPolicy"]["writableRoots"],
                serde_json::json!([temp.path().to_str().unwrap()])
            );
        } else {
            assert!(
                turn["params"]["sandboxPolicy"]
                    .get("writableRoots")
                    .is_none()
            );
        }
        if approval == "granular" {
            assert_eq!(
                turn.pointer("/params/approvalPolicy/granular/sandbox_approval")
                    .and_then(Value::as_bool),
                Some(false)
            );
        } else {
            assert_eq!(
                turn.pointer("/params/approvalPolicy")
                    .and_then(Value::as_str),
                Some(approval)
            );
        }
    }
}

#[tokio::test]
async fn a_future_model_effort_is_forwarded_without_a_hard_coded_allowlist() {
    check_turn_settings("super-high", "fast", Some("fast")).await;
}

#[tokio::test]
async fn codex_forwards_ultrafast_and_omits_unknown_speed() {
    check_turn_settings("low", "ultrafast", Some("ultrafast")).await;
    check_turn_settings("low", "unknown", None).await;
}

async fn check_turn_settings(effort: &str, tier: &str, expected: Option<&str>) {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "future-effort");
    let mut params = start_params(&temp, None);
    params.effort = Some(effort.into());
    params.service_tier = Some(tier.into());
    let mut started = harness
        .start_with_access(params, AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "hello".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    loop {
        if matches!(
            event(&mut started.events).await,
            HarnessEvent::ApprovalRequested { .. }
        ) {
            break;
        }
    }
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    let turn = wire
        .iter()
        .find(|line| line.get("method") == Some(&Value::String("turn/start".into())))
        .unwrap();
    assert_eq!(
        turn.pointer("/params/effort").and_then(Value::as_str),
        Some(effort)
    );
    assert_eq!(
        turn.pointer("/params/serviceTier").and_then(Value::as_str),
        expected
    );
}

#[tokio::test]
async fn supervised_single_approval_uses_writable_project_and_single_use_accept() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "supervised-write");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "create a file".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let request_id = loop {
        if let HarnessEvent::ApprovalRequested { request_id, .. } = event(&mut started.events).await
        {
            break request_id;
        }
    };
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id,
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ApprovalRequested { .. } => panic!("unexpected second approval"),
            HarnessEvent::TurnCompleted { .. } => break,
            HarnessEvent::SessionEnded {
                reason, message, ..
            } => panic!("stub failed: {reason:?}: {message:?}"),
            _ => {}
        }
    }
    assert_eq!(
        fs::read_to_string(temp.path().join("approved.txt")).unwrap(),
        "approved"
    );
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    let argv = wire.iter().find(|v| v["stubEvent"] == "argv").unwrap();
    assert_eq!(argv["args"][0], "app-server");
    let answer = wire.iter().find(|v| v["id"] == "approval-command").unwrap();
    assert_eq!(answer["result"]["decision"], "accept");
}

#[tokio::test]
async fn session_permission_reply_is_bound_to_the_request_and_its_chat() {
    let temp = TempDir::new().unwrap();
    let permissions = json!({"fileSystem":{"read":["/work/docs"]}});
    let (mut started, log) = start_recorded_codex_turn(
        &temp,
        vec![json!({
            "method":"item/permissions/requestApproval","id":100,
            "params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"permission-item",
                "reason":"Read documentation", "permissions":permissions}
        })],
    )
    .await;
    let request_id = loop {
        if let HarnessEvent::ApprovalRequested { request_id, .. } = event(&mut started.events).await
        {
            break request_id;
        }
    };
    let grant = |chat: &str| {
        started.session.respond(RespondParams {
            session_id: chat.into(),
            request_id: request_id.clone(),
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::AllowForSession,
            },
        })
    };
    assert!(grant("another-chat").await.is_err());
    assert!(
        started
            .session
            .can_allow_for_session("hoh-session", &request_id)
    );
    grant("hoh-session").await.unwrap();
    assert!(grant("hoh-session").await.is_err());
    while !matches!(
        event(&mut started.events).await,
        HarnessEvent::TurnCompleted { .. }
    ) {}
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    let response = wire
        .iter()
        .find(|line| line["id"] == 100 && line["result"]["scope"].is_string())
        .unwrap();
    assert_eq!(
        response["result"],
        json!({"permissions":permissions,"scope":"session"})
    );
}

#[tokio::test]
async fn approving_file_change_is_single_use_accept() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "approvals");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "edit a file".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    for _ in 0..2 {
        let request_id = loop {
            if let HarnessEvent::ApprovalRequested { request_id, .. } =
                event(&mut started.events).await
            {
                break request_id;
            }
        };
        started
            .session
            .respond(RespondParams {
                session_id: "hoh-session".into(),
                request_id,
                response: HarnessResponse::Approval {
                    decision: ApprovalDecision::Allow,
                },
            })
            .await
            .unwrap();
    }
    while !matches!(
        event(&mut started.events).await,
        HarnessEvent::TurnCompleted { .. }
    ) {}
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    let answer = wire.iter().find(|v| v["id"] == 71).unwrap();
    assert_eq!(answer["result"]["decision"], "accept");
}

#[tokio::test]
async fn stream_steps_and_exact_approval_ids_round_trip() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "approvals");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "hello".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let mut saw_step = false;
    let first = loop {
        match event(&mut started.events).await {
            HarnessEvent::ItemStarted { .. } => saw_step = true,
            HarnessEvent::ApprovalRequested { request_id, .. } => break request_id,
            _ => {}
        }
    };
    assert!(saw_step);
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id: first,
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        })
        .await
        .unwrap();
    let second = loop {
        if let HarnessEvent::ApprovalRequested { request_id, .. } = event(&mut started.events).await
        {
            break request_id;
        }
    };
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id: second,
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Deny,
            },
        })
        .await
        .unwrap();
    let mut deltas = String::new();
    let mut reasoning = String::new();
    let mut reasoning_final = None;
    let mut tool_started = false;
    let mut tool_output = None;
    let mut tool_completed = false;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TextDelta { text, .. } => deltas.push_str(&text),
            HarnessEvent::ReasoningDelta { text, .. } => reasoning.push_str(&text),
            HarnessEvent::ReasoningFinal { text, .. } => reasoning_final = Some(text),
            HarnessEvent::ItemStarted {
                item_id, action, ..
            } if item_id == "tool-1"
                && matches!(action, hoh_external_harness::HarnessAction::Tool { .. }) =>
            {
                tool_started = true;
            }
            HarnessEvent::ItemOutput { item_id, text, .. } if item_id == "tool-1" => {
                tool_output = Some(text);
            }
            HarnessEvent::ItemCompleted { item_id, .. } if item_id == "tool-1" => {
                tool_completed = true;
            }
            HarnessEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    assert_eq!(deltas, "part done");
    assert_eq!(reasoning, "checking the result");
    assert_eq!(reasoning_final.as_deref(), Some("checking the result"));
    assert!(tool_started);
    assert_eq!(tool_output.as_deref(), Some("inspected src/lib.rs"));
    assert!(tool_completed);
    started.session.terminate(Duration::from_millis(100)).await;
    let wire = lines(&log);
    assert!(wire.iter().any(|line| line.get("id")
        == Some(&Value::String("approval-command".into()))
        && line.pointer("/result/decision").and_then(Value::as_str) == Some("accept")));
    assert!(
        wire.iter()
            .any(|line| line.get("id").and_then(Value::as_u64) == Some(71)
                && line.pointer("/result/decision").and_then(Value::as_str) == Some("decline"))
    );
}

#[tokio::test]
async fn nested_codex_events_keep_their_parent_through_the_item_lifecycle() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "nested-parent");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "nested".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();

    let mut command_started = false;
    let mut command_approval = false;
    let mut command_output = false;
    let mut command_completed = false;
    let mut text_delta = false;
    let mut text_final = false;
    let mut reasoning_delta = false;
    let mut reasoning_final = false;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ItemStarted {
                item_id,
                parent_item_id,
                ..
            } if item_id == "cmd-1" => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                command_started = true;
            }
            HarnessEvent::ApprovalRequested {
                request_id,
                item_id,
                parent_item_id,
                ..
            } if item_id.as_deref() == Some("cmd-1") => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                command_approval = true;
                started
                    .session
                    .respond(RespondParams {
                        session_id: "hoh-session".into(),
                        request_id,
                        response: HarnessResponse::Approval {
                            decision: ApprovalDecision::Allow,
                        },
                    })
                    .await
                    .unwrap();
            }
            HarnessEvent::ItemOutput {
                item_id,
                parent_item_id,
                ..
            } if item_id == "cmd-1" => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                command_output = true;
            }
            HarnessEvent::ItemCompleted {
                item_id,
                parent_item_id,
                ..
            } if item_id == "cmd-1" => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                command_completed = true;
            }
            HarnessEvent::TextDelta { parent_item_id, .. } => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                text_delta = true;
            }
            HarnessEvent::TextFinal { parent_item_id, .. } => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                text_final = true;
            }
            HarnessEvent::ReasoningDelta { parent_item_id, .. } => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                reasoning_delta = true;
            }
            HarnessEvent::ReasoningFinal { parent_item_id, .. } => {
                assert_eq!(parent_item_id.as_deref(), Some("collab-parent"));
                reasoning_final = true;
            }
            HarnessEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    assert!(command_started && command_approval && command_output && command_completed);
    assert!(text_delta && text_final && reasoning_delta && reasoning_final);
}

#[tokio::test]
async fn resume_uses_the_same_native_thread_with_large_history() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "resume-large-history");
    let first = harness
        .start_with_access(start_params(&temp, None), AccessMode::AutoAcceptEdits)
        .await
        .unwrap();
    let native = String::from(first.result.native_session_id.clone());
    first.session.terminate(Duration::from_millis(100)).await;
    let mut second = harness
        .start_with_access(
            start_params(&temp, Some(native.clone())),
            AccessMode::AutoAcceptEdits,
        )
        .await
        .unwrap();
    assert!(second.result.resumed);
    assert_eq!(
        String::from(second.result.native_session_id.clone()),
        native
    );
    second
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-after-restart".into(),
            text: "continue".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let request_id = loop {
        if let HarnessEvent::ApprovalRequested { request_id, .. } = event(&mut second.events).await
        {
            break request_id;
        }
    };
    second
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id,
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        })
        .await
        .unwrap();
    loop {
        if matches!(
            event(&mut second.events).await,
            HarnessEvent::TurnCompleted { .. }
        ) {
            break;
        }
    }
    second.session.terminate(Duration::from_millis(100)).await;
    assert!(lines(&log).iter().any(|line| line.get("method")
        == Some(&Value::String("thread/resume".into()))
        && line.pointer("/params/threadId").and_then(Value::as_str) == Some("thread-stub")));
    let wire = lines(&log);
    let turns: Vec<_> = wire
        .iter()
        .filter(|line| line["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 1, "resume must not replay historical prompts");
    let resumed_turn = turns[0];
    assert_eq!(resumed_turn["params"]["threadId"], "thread-stub");
    assert_eq!(
        resumed_turn["params"]["input"],
        serde_json::json!([{"type":"text","text":"continue"}])
    );
    assert_eq!(
        resumed_turn
            .pointer("/params/approvalPolicy")
            .and_then(Value::as_str),
        Some("on-request")
    );
    assert_eq!(
        resumed_turn
            .pointer("/params/sandboxPolicy/type")
            .and_then(Value::as_str),
        Some("workspaceWrite")
    );
}

#[tokio::test]
async fn resume_reports_a_framing_failure() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-invalid-frame");
    let error = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Confirm,
        )
        .await
        .err()
        .expect("an oversized response must fail");
    assert_eq!(error.code, hoh_external_harness::code::CLOSED);
    assert!(error.message.contains("stdout line exceeds"), "{error}");
}

#[tokio::test]
async fn resume_process_exit_reports_status_and_redacted_stderr() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-crash");
    let error = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Confirm,
        )
        .await
        .err()
        .expect("a process exit before the response must fail");
    assert_eq!(error.code, hoh_external_harness::code::CLOSED);
    assert!(error.message.contains("exit code 17"), "{error}");
    assert!(error.message.contains("dependency not found"), "{error}");
    assert!(!error.message.contains("abcdefghijklmnopqrstuv"), "{error}");
}

#[tokio::test]
async fn resume_reports_closed_stdout_while_the_process_is_alive() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-closed-stdout");
    let error = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Confirm,
        )
        .await
        .err()
        .expect("a process with closed stdout cannot respond");
    assert_eq!(error.code, hoh_external_harness::code::CLOSED);
    assert!(
        error
            .message
            .contains("stdout closed while the process was still running"),
        "{error}"
    );
}

#[tokio::test]
async fn resume_maps_an_explicit_missing_thread_error() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-missing");
    let error = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Confirm,
        )
        .await
        .err()
        .expect("the provider no longer has the thread");
    assert_eq!(error.code, hoh_external_harness::code::SESSION_NOT_FOUND);
}

#[tokio::test]
async fn shared_history_pages_or_falls_back_without_acquiring_the_writer() {
    use hoh_external_harness::SharedHistoryMessage;

    for scenario in ["shared-history-active-writer", "shared-history-legacy"] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let read = harness
            .read_shared_history("thread-stub".into(), 1_049_500)
            .await
            .unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(
            read[0].messages,
            [
                SharedHistoryMessage::User("external question one".into()),
                SharedHistoryMessage::Assistant("external answer one".into())
            ]
        );
        assert_eq!(
            read[1].messages,
            [
                SharedHistoryMessage::User("external question two".into()),
                SharedHistoryMessage::Assistant("external answer two".into())
            ]
        );
        let ops = lines(&log);
        assert!(ops.iter().all(|op| !matches!(
            op["method"].as_str(),
            Some("thread/start" | "thread/resume" | "turn/start")
        )));
        assert_eq!(
            ops.iter()
                .filter(|op| op["method"] == "thread/turns/list")
                .count(),
            if scenario.ends_with("legacy") { 1 } else { 2 }
        );
    }
}

#[tokio::test]
async fn an_active_writer_refuses_resume_without_rebinding_the_thread() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "shared-history-active-writer");
    let resume = || start_params(&temp, Some("thread-stub".into()));
    let first = harness
        .start_or_resume(resume())
        .await
        .err()
        .expect("writer conflict");
    assert_eq!(first.code, code::THREAD_IN_USE);
    assert!(first.message.contains("another app"));
    fs::write(log.with_extension("release"), "").unwrap();
    let second = harness.start_or_resume(resume()).await.unwrap();
    assert!(second.result.resumed);
    assert_eq!(second.result.native_session_id.as_ref(), "thread-stub");
    second.session.terminate(Duration::from_millis(100)).await;
    assert!(lines(&log).iter().all(|op| op["method"] != "thread/start"));
}

#[tokio::test]
async fn resume_rejects_a_different_returned_thread_without_rebinding() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-mismatch");
    let error = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Confirm,
        )
        .await
        .err()
        .expect("a mismatched resume id must fail");
    assert_eq!(error.code, hoh_external_harness::code::PROTOCOL);
    assert!(error.message.contains("different thread.id"), "{error:?}");
}

#[tokio::test]
async fn duplicate_native_request_ids_close_fail_closed_without_answering_another_action() {
    for scenario in ["duplicate-string", "duplicate-number"] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(start_params(&temp, None), AccessMode::Confirm)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-hoh".into(),
                text: "duplicate".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        let first = loop {
            match event(&mut started.events).await {
                HarnessEvent::ApprovalRequested {
                    request_id, action, ..
                } => {
                    assert!(matches!(
                        action,
                        hoh_external_harness::HarnessAction::Command { .. }
                    ));
                    break request_id;
                }
                HarnessEvent::SessionEnded {
                    reason, message, ..
                } => {
                    panic!(
                        "duplicate closed before first request was observable: {reason:?} {message:?}"
                    )
                }
                _ => {}
            }
        };
        let response = started
            .session
            .respond(RespondParams {
                session_id: "hoh-session".into(),
                request_id: first,
                response: HarnessResponse::Approval {
                    decision: ApprovalDecision::Allow,
                },
            })
            .await;
        assert!(
            response.is_ok(),
            "{scenario}: the first action's answer should win its race"
        );
        let ended = loop {
            if let HarnessEvent::SessionEnded {
                reason, message, ..
            } = event(&mut started.events).await
            {
                break (reason, message);
            }
        };
        assert_eq!(ended.0, hoh_external_harness::EndReason::ProtocolError);
        assert!(
            ended
                .1
                .as_deref()
                .is_some_and(|text| text.contains("reused JSON-RPC"))
        );
        let duplicate = if scenario == "duplicate-string" {
            Value::String("duplicate-approval".into())
        } else {
            Value::from(404)
        };
        let wire = lines(&log);
        assert_eq!(
            wire.iter()
                .filter(|line| line.get("id") == Some(&duplicate) && line.get("result").is_some())
                .count(),
            1,
            "{scenario}: a second action received the first action's approval"
        );
        assert!(
            wire.iter()
                .any(|line| line["stubEvent"] == "second-duplicate-action")
        );
    }
}

#[tokio::test]
async fn subagent_notifications_leave_the_parent_turn_and_its_output_intact() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "subagent-notifications");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "parent-turn".into(),
            text: "fixture".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();

    let mut turns_started = 0;
    let mut text = String::new();
    let mut usage = Vec::new();
    let mut subagents = Vec::new();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnStarted { turn_id } => {
                assert_eq!(turn_id, "parent-turn");
                turns_started += 1;
            }
            HarnessEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
            HarnessEvent::SubagentUpdated { update } => subagents.push(update),
            HarnessEvent::Usage {
                input_tokens,
                cache_creation_input_tokens,
                cache_read_input_tokens,
                output_tokens,
                max_tokens,
            } => usage.push((
                input_tokens,
                cache_creation_input_tokens,
                cache_read_input_tokens,
                output_tokens,
                max_tokens,
            )),
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "parent-turn");
                break;
            }
            HarnessEvent::SessionEnded {
                reason, message, ..
            } => {
                panic!("child notification stopped the parent: {reason:?}: {message:?}");
            }
            _ => {}
        }
    }
    assert_eq!(turns_started, 1);
    assert_eq!(text, "part done");
    assert_eq!(usage, [(120, 0, 200, 30, Some(200_000))]);
    use HarnessSubagentStatus::{Completed, Running};
    let transcript: Vec<_> = subagents
        .extract_if(.., |update| update.item.is_some())
        .collect();
    assert_eq!(transcript.len(), 1);
    assert_eq!(transcript[0].id, "child-thread");
    assert_eq!(transcript[0].item.as_ref().unwrap().text, "child output");
    assert_eq!(
        subagents
            .iter()
            .map(|update| (update.id.as_str(), update.status))
            .collect::<Vec<_>>(),
        [
            ("child-thread", Some(Running)),
            ("child-thread", None),
            ("modern-child", Some(Running)),
            ("child-thread", Some(Completed)),
            ("child-thread", None),
        ],
    );
    assert_eq!(subagents[0].prompt.as_deref(), Some("Check the protocol"));
    assert_eq!(subagents[1].title.as_deref(), Some("Backend Protocol"));
    assert_eq!(subagents[2].title.as_deref(), Some("/root/frontend_chat"));
    assert_eq!(subagents[4].result.as_deref(), Some("Protocol checked"));
    let HarnessEvent::SubagentUpdated { update } = event(&mut started.events).await else {
        panic!("the late sibling transcript was lost");
    };
    assert_eq!(update.id, "modern-child");
    assert_eq!(update.item.unwrap().text, "late sibling output");
    let HarnessEvent::SubagentUpdated { update } = event(&mut started.events).await else {
        panic!("child completion after the parent turn was lost");
    };
    assert_eq!(update.id, "modern-child");
    assert_eq!(update.status, Some(Completed));
}

#[tokio::test]
async fn subagent_approval_is_isolated_from_a_parent_command_with_the_same_id() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "subagent-approval");
    let mut started = harness
        .start_with_access(
            start_params(&temp, Some("thread-stub".into())),
            AccessMode::Full,
        )
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "parent-turn".into(),
            text: "fixture".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let mut commands = Vec::new();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ApprovalRequested {
                request_id,
                item_id,
                action,
                ..
            } => {
                let hoh_external_harness::HarnessAction::Command { command, .. } = action else {
                    panic!("expected a command approval")
                };
                let decision = if command == "printf child" {
                    assert_ne!(item_id.as_deref(), Some("cmd-1"));
                    ApprovalDecision::Deny
                } else {
                    assert_eq!(item_id.as_deref(), Some("cmd-1"));
                    ApprovalDecision::Allow
                };
                commands.push(command);
                started
                    .session
                    .respond(RespondParams {
                        session_id: "hoh-session".into(),
                        request_id,
                        response: HarnessResponse::Approval { decision },
                    })
                    .await
                    .unwrap();
            }
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "parent-turn");
                break;
            }
            HarnessEvent::SessionEnded { message, .. } => panic!("parent stopped: {message:?}"),
            _ => {}
        }
    }
    assert_eq!(commands, ["printf child", "printf hello"]);
}

#[tokio::test]
async fn subagent_requests_are_withdrawn_when_either_turn_ends() {
    for child_ends_first in [true, false] {
        let temp = TempDir::new().unwrap();
        let mut frames = vec![
            replay_notification(
                "item/started",
                json!({"item":{
                    "type":"subAgentActivity","kind":"started","agentThreadId":"child"
                }}),
            ),
            json!({"method":"turn/started","params":{"threadId":"child","turn":{"id":"child-turn"}}}),
            json!({"method":"item/started","params":{
                "threadId":"child","turnId":"child-turn","item":{"type":"fileChange",
                    "id":"edit","changes":[{"path":"child.rs","kind":"update"}]}
            }}),
            json!({"id":88,"method":"item/fileChange/requestApproval","params":{
                "threadId":"child","turnId":"child-turn","itemId":"edit"
            }}),
        ];
        if child_ends_first {
            frames.push(
                json!({"method":"turn/completed","params":{"threadId":"child",
                "turn":{"id":"child-turn","status":"interrupted"}}}),
            );
        }
        frames.push(replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ));
        let (mut started, _) = start_recorded_codex_turn(&temp, frames).await;
        let mut pending = None;
        let mut withdrawn = false;
        loop {
            match event(&mut started.events).await {
                HarnessEvent::ApprovalRequested { request_id, .. } => pending = Some(request_id),
                HarnessEvent::RequestResolved { request_id } => {
                    assert_eq!(pending.take(), Some(request_id.clone()));
                    assert!(
                        started
                            .session
                            .respond(RespondParams {
                                session_id: "hoh-session".into(),
                                request_id,
                                response: HarnessResponse::Approval {
                                    decision: ApprovalDecision::Allow
                                }
                            })
                            .await
                            .is_err()
                    );
                    withdrawn = true;
                }
                HarnessEvent::TurnCompleted { .. } => break,
                HarnessEvent::SessionEnded { message, .. } => panic!("parent stopped: {message:?}"),
                _ => {}
            }
        }
        assert!(withdrawn);
    }
}

#[tokio::test]
async fn subagent_from_an_earlier_parent_turn_cannot_prompt_the_current_user() {
    let temp = TempDir::new().unwrap();
    let (mut started, log) = start_recorded_codex_turn(&temp, vec![
        json!({"method":"thread/started","params":{"thread":{"id":"child","parentThreadId":"thread-stub"}}}),
        json!({"method":"turn/started","params":{"threadId":"child","turn":{"id":"late","rootTurnId":"old"}}}),
        json!({"id":100,"method":"item/commandExecution/requestApproval","params":{
            "threadId":"child","turnId":"late","itemId":"cmd","command":"old"
        }}),
    ]).await;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ApprovalRequested { .. } => panic!("a prior turn requested approval"),
            HarnessEvent::SessionEnded { message, .. } => panic!("parent stopped: {message:?}"),
            HarnessEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    assert!(
        lines(&log)
            .iter()
            .any(|entry| entry["id"] == 100 && entry["result"]["decision"] == "cancel")
    );
}

#[tokio::test]
async fn subagent_approval_cannot_borrow_a_parent_action_or_a_different_turn() {
    for turn in ["child-turn", "old-turn"] {
        let temp = TempDir::new().unwrap();
        let (mut started, _) = start_recorded_codex_turn(&temp, vec![
            json!({"method":"thread/started","params":{"thread":{"id":"child","parentThreadId":"thread-stub"}}}),
            json!({"method":"turn/started","params":{"threadId":"child","turn":{"id":"child-turn"}}}),
            replay_notification("item/started", json!({"item":{"type":"commandExecution","id":"cmd","command":"parent"}})),
            json!({"id":"foreign","method":"item/commandExecution/requestApproval","params":{
                "threadId":"child","turnId":turn,"itemId":"cmd","command":"parent"
            }}),
        ]).await;
        protocol_end_without_a_request_card(&mut started.events, turn).await;
    }
}

#[tokio::test]
async fn foreign_thread_requests_and_resolutions_fail_before_showing_a_card() {
    for (scenario, forbidden_id) in [
        ("foreign-thread-request", Some("foreign-approval")),
        ("foreign-resolved", Some("ghost")),
        ("unknown-resolved", Some("ghost")),
        ("untyped-resolved", None),
    ] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(start_params(&temp, None), AccessMode::Confirm)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-hoh".into(),
                text: scenario.into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        let child = if scenario == "foreign-thread-request" {
            let child = running_child(&log).await;
            fs::write(log.with_extension("release"), b"send the foreign request").unwrap();
            Some(child)
        } else {
            None
        };
        protocol_end_without_a_request_card(&mut started.events, scenario).await;
        if let Some(forbidden_id) = forbidden_id {
            assert!(
                !lines(&log).iter().any(|line| {
                    line.get("id") == Some(&Value::String(forbidden_id.into()))
                        && line.get("result").is_some()
                }),
                "{scenario}: a result escaped for an invalid request"
            );
        }
        if let Some(child) = child {
            assert_child_stopped(child, "foreign request protocol failure").await;
        }
    }
}

#[tokio::test]
async fn canonical_resolved_without_a_turn_id_removes_the_exact_pending_request() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "canonical-resolved");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "resolve canonically".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let request_id = loop {
        if let HarnessEvent::ApprovalRequested { request_id, .. } = event(&mut started.events).await
        {
            break request_id;
        }
    };
    assert_eq!(request_id, "codex:\"canonical-resolved\"");
    loop {
        match event(&mut started.events).await {
            HarnessEvent::RequestResolved {
                request_id: resolved,
            } => {
                assert_eq!(resolved, request_id);
                break;
            }
            HarnessEvent::SessionEnded {
                reason, message, ..
            } => {
                panic!("canonical resolved failed: {reason:?} {message:?}")
            }
            _ => {}
        }
    }
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn resolved_ids_are_unambiguous_for_the_lifetime_of_the_app_server_process() {
    for scenario in ["stale-resolved", "cross-turn-request-id"] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(start_params(&temp, None), AccessMode::Confirm)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "hoh-first".into(),
                text: "first".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        loop {
            if matches!(
                event(&mut started.events).await,
                HarnessEvent::TurnCompleted { .. }
            ) {
                break;
            }
        }
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "hoh-second".into(),
                text: "second".into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        protocol_end_without_a_request_card(&mut started.events, scenario).await;
        assert!(!lines(&log).iter().any(|line| {
            line.get("id") == Some(&Value::String("resolved-old".into()))
                && line.get("result").is_some()
        }));
    }
}

#[tokio::test]
async fn mcp_elicitation_only_auto_accepts_in_effective_full_access() {
    for (scenario, native_id, access, expect_prompt) in [
        (
            "mcp-omitted",
            json!("mcp-omitted"),
            AccessMode::Confirm,
            true,
        ),
        ("mcp-null", json!(909), AccessMode::Confirm, true),
        ("mcp-managed", json!(909), AccessMode::Full, true),
        ("mcp-omitted", json!("mcp-omitted"), AccessMode::Full, false),
        ("mcp-null", json!(909), AccessMode::Full, false),
    ] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(start_params(&temp, None), access)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-hoh".into(),
                text: scenario.into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        let mut prompted = false;
        loop {
            match event(&mut started.events).await {
                HarnessEvent::ApprovalRequested {
                    request_id,
                    action: hoh_external_harness::HarnessAction::Tool { name, .. },
                    ..
                } => {
                    assert!(expect_prompt, "{scenario} prompted in Full access");
                    assert!(!prompted);
                    prompted = true;
                    assert_eq!(name, "mcp-elicitation");
                    started
                        .session
                        .respond(RespondParams {
                            session_id: "hoh-session".into(),
                            request_id,
                            response: HarnessResponse::Approval {
                                decision: ApprovalDecision::Allow,
                            },
                        })
                        .await
                        .unwrap();
                }
                HarnessEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(prompted, expect_prompt, "{scenario}");
        assert!(lines(&log).iter().any(|line| {
            line.get("id") == Some(&native_id)
                && line.pointer("/result/action").and_then(Value::as_str) == Some("accept")
        }));
    }
}

#[tokio::test]
async fn standalone_mcp_elicitation_without_an_active_turn_is_cancelled_on_its_exact_id() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "mcp-no-active");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "finish before standalone elicitation".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::ApprovalRequested { request_id, .. }
                if request_id == "codex:\"mcp-no-active\"" =>
            {
                panic!("standalone elicitation without a turn was shown as a turn approval")
            }
            HarnessEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    let start = Instant::now();
    while !lines(&log).iter().any(|line| {
        line.get("id") == Some(&Value::String("mcp-no-active".into()))
            && line.pointer("/result/action").and_then(Value::as_str) == Some("cancel")
    }) && start.elapsed() < Duration::from_secs(3)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(lines(&log).iter().any(|line| {
        line.get("id") == Some(&Value::String("mcp-no-active".into()))
            && line.pointer("/result/action").and_then(Value::as_str) == Some("cancel")
    }));
}

#[tokio::test]
async fn standalone_mcp_elicitation_rejects_foreign_thread_and_stale_supplied_turn() {
    for scenario in ["mcp-foreign", "mcp-stale-turn"] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_with_access(start_params(&temp, None), AccessMode::Full)
            .await
            .unwrap();
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-hoh".into(),
                text: scenario.into(),
                images: Vec::new(),
            })
            .await
            .unwrap();
        protocol_end_without_a_request_card(&mut started.events, scenario).await;
        assert!(!lines(&log).iter().any(|line| line.get("result").is_some()));
    }
}

#[tokio::test]
async fn a_command_outliving_its_turn_cannot_interrupt_or_write_to_a_reused_item() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "late-command");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    for turn in ["first", "second"] {
        started
            .session
            .prompt(PromptParams {
                turn_id: turn.into(),
                text: turn.into(),
                ..PromptParams::default()
            })
            .await
            .unwrap();
        let mut steps = Vec::new();
        loop {
            match event(&mut started.events).await {
                HarnessEvent::GoalChanged { .. } => continue,
                HarnessEvent::TurnStarted { turn_id } if turn_id == turn => steps.push("turn"),
                HarnessEvent::ItemStarted { item_id, .. } if item_id == "cmd-reused" => {
                    steps.push("start");
                }
                HarnessEvent::ItemOutput { text, .. } if text == "current" => steps.push("output"),
                HarnessEvent::ItemCompleted {
                    output: Some(text), ..
                } if text == "current" => {
                    steps.push("end");
                }
                HarnessEvent::TurnCompleted { turn_id } if turn_id == turn => break,
                other => panic!("unexpected event on {turn}: {other:?}"),
            }
        }
        if turn == "first" {
            assert_eq!(steps, ["turn", "start"]);
        } else {
            assert_eq!(steps, ["turn", "start", "output", "end"]);
        }
    }
}

#[tokio::test]
async fn an_unknown_turn_cannot_complete_a_command_with_the_current_item_id() {
    let seen = replay_codex_turn(vec![
        replay_notification(
            "item/started",
            json!({"item":{"type":"commandExecution","id":"cmd","command":"printf current"}}),
        ),
        json!({"method":"item/completed","params":{
            "threadId":"thread-stub","turnId":"unknown-turn",
            "item":{"type":"commandExecution","id":"cmd","status":"completed","exitCode":0}
        }}),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(
            seen.as_slice(),
            [
                HarnessEvent::TurnStarted { .. },
                HarnessEvent::ItemStarted { .. },
                HarnessEvent::SessionEnded {
                    reason: hoh_external_harness::EndReason::ProtocolError,
                    ..
                }
            ]
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_request_from_the_prior_turn_cannot_rebind_a_reused_item_id() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "stale-prior-turn");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "hoh-first".into(),
            text: "first".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    loop {
        if matches!(
            event(&mut started.events).await,
            HarnessEvent::TurnCompleted { .. }
        ) {
            break;
        }
    }
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "hoh-second".into(),
            text: "second".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    protocol_end_without_a_request_card(&mut started.events, "stale-prior-turn").await;
    assert!(!lines(&log).iter().any(|line| {
        line.get("id") == Some(&Value::String("stale-approval".into()))
            && line.get("result").is_some()
    }));
}

#[tokio::test]
async fn reusing_an_item_id_for_a_different_action_fails_before_approval() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "reused-item");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "reuse item".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    protocol_end_without_a_request_card(&mut started.events, "reused-item").await;
    assert!(!lines(&log).iter().any(|line| line.get("result").is_some()));
}

#[tokio::test]
async fn parallel_sessions_keep_their_first_turn_access_isolated() {
    let temp = TempDir::new().unwrap();
    let (harness_a, log_a) = harness(&temp, "parallel-auto-accept");
    let (harness_b, log_b) = harness(&temp, "parallel-auto");
    let mut a = harness_a
        .start_with_access(start_params(&temp, None), AccessMode::AutoAcceptEdits)
        .await
        .unwrap();
    let mut b = harness_b
        .start_with_access(start_params(&temp, None), AccessMode::Auto)
        .await
        .unwrap();

    let prompt_a = a.session.prompt(PromptParams {
        session_id: "chat-a".into(),
        turn_id: "turn-a".into(),
        text: "a".into(),
        images: Vec::new(),
    });
    let prompt_b = b.session.prompt(PromptParams {
        session_id: "chat-b".into(),
        turn_id: "turn-b".into(),
        text: "b".into(),
        images: Vec::new(),
    });
    let (result_a, result_b) = tokio::join!(prompt_a, prompt_b);
    result_a.unwrap();
    result_b.unwrap();

    for (started, session_id) in [(&mut a, "chat-a"), (&mut b, "chat-b")] {
        let request_id = loop {
            if let HarnessEvent::ApprovalRequested { request_id, .. } =
                event(&mut started.events).await
            {
                break request_id;
            }
        };
        started
            .session
            .respond(RespondParams {
                session_id: session_id.into(),
                request_id,
                response: HarnessResponse::Approval {
                    decision: ApprovalDecision::Allow,
                },
            })
            .await
            .unwrap();
        loop {
            if matches!(
                event(&mut started.events).await,
                HarnessEvent::TurnCompleted { .. }
            ) {
                break;
            }
        }
        started.session.terminate(Duration::from_millis(100)).await;
    }

    let a_turn = lines(&log_a)
        .into_iter()
        .find(|line| line.get("method") == Some(&Value::String("turn/start".into())))
        .unwrap();
    let b_turn = lines(&log_b)
        .into_iter()
        .find(|line| line.get("method") == Some(&Value::String("turn/start".into())))
        .unwrap();
    assert_eq!(
        a_turn
            .pointer("/params/approvalsReviewer")
            .and_then(Value::as_str),
        Some("user")
    );
    assert_eq!(
        b_turn
            .pointer("/params/approvalsReviewer")
            .and_then(Value::as_str),
        Some("auto_review")
    );
    assert_eq!(
        a_turn
            .pointer("/params/sandboxPolicy/type")
            .and_then(Value::as_str),
        Some("workspaceWrite")
    );
    assert_eq!(
        b_turn
            .pointer("/params/sandboxPolicy/type")
            .and_then(Value::as_str),
        Some("workspaceWrite")
    );
}

#[tokio::test]
async fn terminate_removes_the_process_tree_without_a_native_interrupt() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "interrupt");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-hoh".into(),
            text: "sleep".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    let child = running_child(&log).await;
    let start = Instant::now();
    started.session.terminate(Duration::from_millis(200)).await;
    assert_child_stopped(child, "Codex termination").await;
    assert!(start.elapsed() < Duration::from_secs(3));
    let _ = event(&mut started.events).await;
}

#[tokio::test]
async fn steering_targets_the_open_codex_turn_and_does_not_start_another_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "steering");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let prompt = |turn: &str, text: &str| PromptParams {
        session_id: "hoh-session".into(),
        turn_id: turn.into(),
        text: text.into(),
        images: Vec::new(),
    };
    assert!(!started.session.can_steer("active"));
    started
        .session
        .prompt(prompt("active", "Start the turn"))
        .await
        .unwrap();
    loop {
        if let HarnessEvent::TurnStarted { turn_id } = event(&mut started.events).await {
            assert_eq!(turn_id, "active");
            break;
        }
    }
    assert!(started.session.can_steer("active"));
    assert!(!started.session.can_steer("different"));
    assert!(
        started
            .session
            .steer(prompt("different", "Wrong turn"))
            .await
            .is_err()
    );
    started
        .session
        .steer(prompt("active", "Use the live turn"))
        .await
        .unwrap();
    loop {
        if let HarnessEvent::TurnCompleted { turn_id } = event(&mut started.events).await {
            assert_eq!(turn_id, "active");
            break;
        }
    }
    assert!(
        started
            .session
            .steer(prompt("active", "Too late"))
            .await
            .is_err()
    );
    for method in ["turn/start", "turn/steer"] {
        assert_eq!(
            lines(&log)
                .iter()
                .filter(|frame| frame["method"] == method)
                .count(),
            1
        );
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn early_interrupt_waits_for_turn_started_after_result_and_reaps_process_tree() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "result-before-turn-started");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let session = started.session.clone();
    let prompt = tokio::spawn(async move {
        session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-early-stop".into(),
                text: "sleep".into(),
                images: Vec::new(),
            })
            .await
    });
    let child = running_child(&log).await;

    started.session.interrupt().await.unwrap();
    prompt.await.unwrap().unwrap();
    assert!(
        !lines(&log)
            .iter()
            .any(|line| line.get("method") == Some(&Value::String("turn/interrupt".into()))),
        "turn/start result alone must not make the native turn interruptible"
    );
    assert!(
        !lines(&log).iter().any(|line| line.get("stubEvent")
            == Some(&Value::String("interrupt-before-turn-started".into()))),
        "HoH sent Stop before the canonical turn/started notification"
    );
    fs::write(log.with_extension("release"), b"start native turn").unwrap();

    let mut started_seen = false;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnStarted { turn_id } => {
                assert_eq!(turn_id, "turn-early-stop");
                started_seen = true;
            }
            HarnessEvent::TurnAborted { turn_id } => {
                assert_eq!(turn_id, "turn-early-stop");
                break;
            }
            _ => {}
        }
    }
    assert!(started_seen);
    let interrupts: Vec<_> = lines(&log)
        .into_iter()
        .filter(|line| line.get("method") == Some(&Value::String("turn/interrupt".into())))
        .collect();
    assert_eq!(
        interrupts.len(),
        1,
        "early Stop must send one native interrupt"
    );
    assert_eq!(
        interrupts[0].get("params"),
        Some(&serde_json::json!({"threadId":"thread-stub","turnId":"turn-stub"}))
    );

    started.session.terminate(Duration::from_millis(200)).await;
    assert_child_stopped(child, "early Stop").await;
}

#[tokio::test]
async fn late_turn_start_error_does_not_clear_replacement_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "late-start-error");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let first_session = started.session.clone();
    let first = tokio::spawn(async move {
        first_session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-old-start".into(),
                text: "old".into(),
                images: Vec::new(),
            })
            .await
    });
    while !lines(&log)
        .iter()
        .any(|line| line.get("method") == Some(&Value::String("turn/start".into())))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    started.session.interrupt().await.unwrap();
    turn_aborted(&mut started.events, "turn-old-start").await;
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|line| line.get("method") == Some(&Value::String("turn/interrupt".into())))
            .count(),
        1
    );

    let second_session = started.session.clone();
    let second = tokio::spawn(async move {
        second_session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-after-late-start".into(),
                text: "replacement".into(),
                images: Vec::new(),
            })
            .await
    });
    second.await.unwrap().unwrap();
    assert!(first.await.unwrap().is_err());
    started.session.interrupt().await.unwrap();
    turn_aborted(&mut started.events, "turn-after-late-start").await;
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|line| line.get("method") == Some(&Value::String("turn/interrupt".into())))
            .count(),
        2,
        "each generation must receive exactly one native interrupt"
    );
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn late_interrupt_error_does_not_close_replacement_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "late-interrupt-error");
    let mut started = harness
        .start_with_access(start_params(&temp, None), AccessMode::Confirm)
        .await
        .unwrap();
    let first_session = started.session.clone();
    let first = tokio::spawn(async move {
        first_session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-old-interrupt".into(),
                text: "old".into(),
                images: Vec::new(),
            })
            .await
    });
    while !lines(&log)
        .iter()
        .any(|line| line.get("method") == Some(&Value::String("turn/start".into())))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    started.session.interrupt().await.unwrap();
    turn_aborted(&mut started.events, "turn-old-interrupt").await;
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|line| line.get("method") == Some(&Value::String("turn/interrupt".into())))
            .count(),
        1
    );

    let second_session = started.session.clone();
    let second = tokio::spawn(async move {
        second_session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "turn-after-late-interrupt".into(),
                text: "replacement".into(),
                images: Vec::new(),
            })
            .await
    });
    second.await.unwrap().unwrap();
    assert!(first.await.unwrap().is_err());
    started.session.interrupt().await.unwrap();
    turn_aborted(&mut started.events, "turn-after-late-interrupt").await;
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|line| line.get("method") == Some(&Value::String("turn/interrupt".into())))
            .count(),
        2,
        "a stale interrupt failure must not duplicate or erase the replacement Stop"
    );
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn app_server_version_metadata_is_not_mistaken_for_a_checked_compatibility_range() {
    for (banner, expected) in [
        ("codex-cli 0.110.0", Some("0.110.0")),
        ("codex-cli 0.172.0", Some("0.172.0")),
        ("codex-cli 1.100.0-alpha.7", Some("1.100.0-alpha.7")),
        ("not a version", None),
    ] {
        let temp = TempDir::new().unwrap();
        let harness = CodexHarness::new(CodexConfig {
            executable: stub(),
            extra_env: vec![("CODEX_STUB_VERSION".into(), banner.into())],
            ..CodexConfig::default()
        });
        let (discovery, status) = harness.discover_with_status().await.unwrap();
        assert_eq!(status, VersionStatus::Unknown);
        assert_eq!(discovery.version.as_deref(), expected);
        let started = harness
            .start_with_access(start_params(&temp, None), AccessMode::Confirm)
            .await
            .unwrap();
        started.session.terminate(Duration::ZERO).await;
    }
}

#[tokio::test]
async fn an_invalid_initialize_response_fails_discovery_and_startup() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "bad-initialize");
    let (discovery, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert!(discovery.detail.unwrap().contains("initialize"));
    let Err(error) = harness.start_or_resume(start_params(&temp, None)).await else {
        panic!("invalid handshake accepted");
    };
    assert_eq!(error.code, hoh_external_harness::code::PROTOCOL);
}

#[tokio::test]
async fn goal_uses_native_continuation_and_preserves_a_newer_update_than_the_activation_reply() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-continuation");
    let catalog = harness.commands(temp.path().to_owned()).await.unwrap();
    assert!(
        catalog
            .commands
            .iter()
            .any(|command| command.name == "goal")
    );
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let run = "requested-goal";
    started
        .session
        .goal_prompt(
            &PromptParams {
                turn_id: run.into(),
                text: "/goal verify the fixture".into(),
                ..PromptParams::default()
            },
            "Earlier conversation: validate tests before release.\n\nCurrent user message:\n",
        )
        .unwrap()
        .await
        .unwrap();

    let mut starts = 0;
    let mut states = Vec::new();
    let mut command_events = Vec::new();
    let mut answer = String::new();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnStarted { turn_id } => {
                assert_eq!(turn_id, run);
                starts += 1;
            }
            HarnessEvent::GoalChanged { goal: Some(goal) } => {
                if goal.status == HarnessGoalStatus::Complete {
                    assert_eq!(goal.tokens_used, 1800);
                    assert_eq!(goal.time_used_seconds, 62);
                }
                states.push(goal.status);
            }
            HarnessEvent::ItemStarted { item_id, .. } if item_id == "goal-cmd" => {
                command_events.push("start");
            }
            HarnessEvent::ItemOutput {
                item_id,
                text,
                parent_item_id,
            } => {
                assert_eq!(item_id, "goal-cmd");
                assert_eq!(parent_item_id.as_deref(), Some("parent"));
                assert_eq!(text, "done");
                command_events.push("output");
            }
            HarnessEvent::ItemCompleted {
                item_id,
                output,
                exit_code,
                parent_item_id,
                ..
            } => {
                assert_eq!(item_id, "goal-cmd");
                assert_eq!(parent_item_id.as_deref(), Some("parent"));
                assert_eq!(output.as_deref(), Some("done"));
                assert_eq!(exit_code, Some(0));
                command_events.push("end");
            }
            HarnessEvent::TextFinal { text, .. } => answer = text,
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, run);
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("goal failed: {error}"),
            other => assert!(
                !matches!(other, HarnessEvent::SessionEnded { .. }),
                "{other:?}"
            ),
        }
    }
    assert_eq!(command_events, ["start", "output", "end"]);
    assert_eq!(starts, 2);
    assert_eq!(answer, "goal verified");
    assert_eq!(
        states,
        [HarnessGoalStatus::Active, HarnessGoalStatus::Complete]
    );
    assert!(
        started.events.try_recv().is_err(),
        "a stale response reactivated a completed goal"
    );
    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|request| request["method"].as_str())
        .collect();
    assert_eq!(
        &methods[methods.len() - 4..],
        [
            "thread/goal/get",
            "thread/settings/update",
            "thread/inject_items",
            "thread/goal/set",
        ]
    );
    assert!(!methods.contains(&"turn/start"));
    let settings = &requests
        .iter()
        .find(|request| request["method"] == "thread/settings/update")
        .unwrap()["params"];
    assert_eq!(settings["approvalPolicy"], "untrusted");
    assert_eq!(settings["approvalsReviewer"], "user");
    assert_eq!(settings["cwd"], temp.path().to_str().unwrap());
    assert_eq!(settings["model"], "gpt-stub");
    assert_eq!(settings["effort"], "high");
    assert_eq!(settings["sandboxPolicy"]["type"], "workspaceWrite");
    assert_eq!(
        settings["sandboxPolicy"]["writableRoots"][0],
        settings["cwd"]
    );
    let history = &requests
        .iter()
        .find(|request| request["method"] == "thread/inject_items")
        .unwrap()["params"]["items"][0];
    assert_eq!(history["type"], "message");
    assert_eq!(history["role"], "user");
    assert_eq!(history["content"][0]["type"], "input_text");
    assert_eq!(
        history["content"][0]["text"],
        "Earlier conversation: validate tests before release.",
    );
    started
        .session
        .goal_prompt(
            &PromptParams {
                turn_id: "replacement".into(),
                text: "/goal refused objective".into(),
                ..PromptParams::default()
            },
            "",
        )
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(
        event(&mut started.events).await,
        HarnessEvent::TurnFailed { .. }
    ));
    assert!(
        !lines(&log)
            .iter()
            .any(|request| request["method"] == "thread/goal/clear")
    );
    let pause = goal_test_prompt("late-pause", "/goal pause");
    assert!(
        !started
            .session
            .goal_prompt(&pause, "")
            .unwrap()
            .await
            .unwrap()
    );
    loop {
        if let HarnessEvent::TextFinal { text, .. } = event(&mut started.events).await {
            assert_eq!(text, "The goal is already complete.");
            break;
        }
    }
    assert!(!lines(&log).iter().any(|request| {
        request["method"] == "thread/goal/set"
            && request["params"]["status"] == "paused"
            && request["params"].get("objective").is_none()
    }));
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn goal_pause_can_yield_a_running_iteration_and_show_and_clear_do_not_prompt_the_model() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-controls");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let command = |session: &dyn HarnessSession, turn_id: &str, command: &str| {
        session
            .goal_prompt(
                &PromptParams {
                    turn_id: turn_id.into(),
                    text: command.into(),
                    ..PromptParams::default()
                },
                "",
            )
            .unwrap()
    };
    command(started.session.as_ref(), "set", "/goal finish the fixture")
        .await
        .unwrap();
    started
        .session
        .yield_goal(Some("/goal pause"))
        .unwrap()
        .await
        .unwrap();
    assert_goal_handoff_completed(&mut started, "set").await;
    let mut started = resume_goal_session(&harness, &temp).await;
    command(started.session.as_ref(), "status", "/goal")
        .await
        .unwrap();
    loop {
        if let HarnessEvent::TextFinal { text, .. } = event(&mut started.events).await {
            assert_eq!(text, "Goal paused: finish the fixture");
            break;
        }
    }
    assert!(
        command(started.session.as_ref(), "resume", "/goal resume")
            .await
            .unwrap()
    );
    started
        .session
        .yield_goal(Some("/goal clear"))
        .unwrap()
        .await
        .unwrap();
    assert_goal_handoff_completed(&mut started, "resume").await;
    let mut started = resume_goal_session(&harness, &temp).await;
    command(started.session.as_ref(), "clear", "/goal clear")
        .await
        .unwrap();
    let mut observed_clear = false;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TextFinal { text, .. } if text == "Goal cleared." => {
                observed_clear = true
            }
            HarnessEvent::TurnCompleted { turn_id } if turn_id == "clear" => break,
            HarnessEvent::TurnFailed { error, .. } => panic!("goal command failed: {error}"),
            other => assert!(
                !matches!(other, HarnessEvent::SessionEnded { .. }),
                "{other:?}"
            ),
        }
    }
    assert!(observed_clear);
    let requests = lines(&log);
    let mutations: Vec<_> = requests
        .iter()
        .filter_map(|request| match request["method"].as_str() {
            Some("thread/goal/set") => Some((
                request["params"]["status"].as_str().unwrap(),
                request["params"]["origin"].as_str().unwrap(),
            )),
            Some("thread/goal/clear") => {
                Some(("clear", request["params"]["origin"].as_str().unwrap()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        mutations,
        [
            ("active", "user"),
            ("paused", "user"),
            ("active", "user"),
            ("paused", "automatic"),
            ("clear", "user"),
        ]
    );
    assert!(
        !requests
            .iter()
            .any(|request| request["method"] == "turn/start")
    );
    for method in ["thread/settings/update", "turn/interrupt"] {
        assert_eq!(
            requests
                .iter()
                .filter(|request| request["method"] == method)
                .count(),
            2,
        );
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn failed_goal_activation_does_not_hold_the_next_ordinary_turn_open() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-first-turn-fails");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let goal = goal_test_prompt("failed-goal", "/goal verify the fixture");
    assert!(
        started
            .session
            .goal_prompt(&goal, "")
            .unwrap()
            .await
            .unwrap()
    );
    loop {
        if let HarnessEvent::TurnFailed { turn_id, error } = event(&mut started.events).await {
            assert_eq!(turn_id, "failed-goal");
            assert_eq!(error.message, "first goal turn failed");
            break;
        }
    }
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["method"] == "turn/start")
    );
    started
        .session
        .prompt(PromptParams {
            turn_id: "ordinary".into(),
            text: "Hello".into(),
            ..PromptParams::default()
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "ordinary");
                break;
            }
            HarnessEvent::SessionEnded { .. } | HarnessEvent::TurnFailed { .. } => {
                panic!("{:?}", lines(&log))
            }
            _ => {}
        }
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn unsupported_coding_goals_report_an_actionable_error() {
    let temp = TempDir::new().unwrap();
    for scenario in ["goal-unsupported", "goal-unsupported-legacy"] {
        let (harness, _) = harness(&temp, scenario);
        let mut started = harness
            .start_or_resume(start_params(&temp, Some("thread-stub".into())))
            .await
            .unwrap();
        started
            .session
            .goal_prompt(
                &PromptParams {
                    turn_id: "unsupported".into(),
                    text: "/goal".into(),
                    ..PromptParams::default()
                },
                "",
            )
            .unwrap()
            .await
            .unwrap();
        let mut diagnostic = false;
        loop {
            match event(&mut started.events).await {
                HarnessEvent::TextFinal { text, .. } => {
                    diagnostic = true;
                    assert!(text.contains("goal controls are unavailable"));
                    assert!(text.contains("update Codex"));
                }
                HarnessEvent::TurnCompleted { turn_id } => {
                    assert_eq!(turn_id, "unsupported");
                    break;
                }
                HarnessEvent::TurnFailed { error, .. } => panic!("goal API lost the turn: {error}"),
                other => assert!(
                    !matches!(other, HarnessEvent::SessionEnded { .. }),
                    "{other:?}"
                ),
            }
        }
        assert!(diagnostic);
        started.session.terminate(Duration::ZERO).await;
    }
}

#[tokio::test]
async fn unsupported_goal_api_does_not_block_chat_resume_or_the_next_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "resume-goal-api-unsupported");
    let mut started = harness
        .start_or_resume(start_params(&temp, Some("thread-stub".into())))
        .await
        .expect("the conversation should resume when goal metadata is unsupported");
    started
        .session
        .prompt(goal_test_prompt(
            "after-resume",
            "Continue the conversation.",
        ))
        .await
        .unwrap();
    let mut diagnostic = false;
    loop {
        match event(&mut started.events).await {
            HarnessEvent::Status { text } => {
                diagnostic = true;
                assert!(text.contains("goal controls are unavailable"));
                assert!(text.contains("turn will continue"));
            }
            HarnessEvent::TurnCompleted { turn_id } if turn_id == "after-resume" => {
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("resumed prompt failed: {error}"),
            other => assert!(
                !matches!(other, HarnessEvent::SessionEnded { .. }),
                "{other:?}"
            ),
        }
    }
    assert!(diagnostic);
}

#[tokio::test]
async fn stop_pauses_the_persisted_goal_before_retiring_the_codex_process() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-stop");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = PromptParams {
        turn_id: "active-goal".into(),
        text: "/goal verify the fixture".into(),
        ..PromptParams::default()
    };
    assert!(
        started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    let goal = started
        .session
        .pause_goal_on_stop()
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, HarnessGoalStatus::Paused);
    assert_eq!(goal.tokens_used, 234);
    started.session.terminate(Duration::ZERO).await;
    let requests = lines(&log);
    assert_eq!(
        requests
            .iter()
            .rev()
            .find(|request| request["method"] == "thread/goal/set")
            .unwrap()["params"]["status"],
        "paused"
    );
}

fn goal_test_prompt(turn_id: &str, text: &str) -> PromptParams {
    PromptParams {
        turn_id: turn_id.into(),
        text: text.into(),
        ..PromptParams::default()
    }
}

async fn resume_goal_session(harness: &CodexHarness, temp: &TempDir) -> Started {
    harness
        .start_or_resume(start_params(temp, Some("thread-stub".into())))
        .await
        .unwrap()
}

async fn assert_goal_handoff_completed(started: &mut Started, expected_turn: &str) {
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnCompleted { turn_id } if turn_id == expected_turn => break,
            HarnessEvent::SessionEnded { .. } | HarnessEvent::TurnFailed { .. } => {
                panic!("goal handoff failed")
            }
            _ => {}
        }
    }
    assert!(!started.session.is_running());
}

#[tokio::test]
async fn cold_resume_requires_explicit_reactivation_after_a_failed_launch() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-resume-active");
    let params = || start_params(&temp, Some("thread-stub".into()));
    let failure = harness
        .start_or_resume(params())
        .await
        .err()
        .expect("first resume failed");
    assert_eq!(failure.message, "test resume rejection");
    let requests = lines(&log);
    let methods: Vec<_> = requests
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    assert_eq!(
        &methods[methods.len() - 3..],
        ["thread/goal/get", "thread/goal/set", "thread/resume"]
    );
    assert_eq!(requests.last().unwrap()["params"]["excludeTurns"], true);
    fs::write(log.with_extension("release"), "").unwrap();
    let mut started = harness.start_or_resume(params()).await.unwrap();
    match event(&mut started.events).await {
        HarnessEvent::GoalChanged { goal: Some(goal) } => {
            assert_eq!(goal.status, HarnessGoalStatus::Paused);
            assert_eq!(
                goal.pause_reason.as_deref(),
                Some(
                    "This goal is paused. Atelier cannot verify why the previous session stopped; review the current Codex state before continuing. Prior access settings remain in force."
                )
            );
        }
        other => panic!("expected a reasoned paused-goal snapshot, got {other:?}"),
    }
    started
        .session
        .prompt(goal_test_prompt("follow-up", "Ordinary follow-up"))
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "follow-up");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error}"),
            HarnessEvent::SessionEnded { .. } => panic!("cold resume lost the owned turn"),
            _ => {}
        }
    }
    assert!(!started.session.goal_resume_pending());
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["params"]["status"] == "active")
    );

    started.session.set_goal_resume_pending(true);
    let failure = started
        .session
        .prompt(goal_test_prompt("rejected", "Reject this turn"))
        .await
        .unwrap_err();
    assert_eq!(failure.message, "test turn rejection");
    assert!(started.session.goal_resume_pending());
    started
        .session
        .prompt(goal_test_prompt("retry", "Retry"))
        .await
        .unwrap();
    assert!(!started.session.goal_resume_pending());
    loop {
        if let HarnessEvent::GoalChanged { goal: Some(goal) } = event(&mut started.events).await
            && goal.status == HarnessGoalStatus::Active
        {
            assert_eq!(goal.objective, "persisted goal");
            assert_eq!(goal.tokens_used, 1800);
            break;
        }
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn goal_replacement_clears_the_old_budget_and_retains_accounting() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-replace-budget-limited");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = goal_test_prompt("replacement", "/goal new objective");
    assert!(
        started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    loop {
        match event(&mut started.events).await {
            HarnessEvent::GoalChanged { goal: Some(goal) }
                if goal.status == HarnessGoalStatus::Active =>
            {
                assert_eq!(goal.objective, "new objective");
                assert_eq!(goal.token_budget, None);
                assert_eq!(goal.tokens_used, 1800);
                assert_eq!(goal.time_used_seconds, 62);
                break;
            }
            HarnessEvent::SessionEnded { .. } => panic!("replacement ended the session"),
            _ => {}
        }
    }
    let requests = lines(&log);
    let replacement = requests
        .iter()
        .find(|request| request["params"]["objective"] == "new objective")
        .unwrap();
    assert_eq!(replacement["params"].get("tokenBudget"), Some(&Value::Null));
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn queued_goal_rejection_preserves_the_previous_goal_resume() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-rejected-handoff");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = goal_test_prompt("original", "/goal original outcome");
    assert!(
        started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    let invalid = format!("/goal {}", "x".repeat(4_001));
    assert!(started.session.yield_goal(Some(&invalid)).is_none());
    assert!(!started.session.goal_resume_pending());
    started
        .session
        .yield_goal(Some("/goal refused objective"))
        .unwrap()
        .await
        .unwrap();
    assert_goal_handoff_completed(&mut started, "original").await;
    assert!(started.session.goal_resume_pending());
    let mut started = resume_goal_session(&harness, &temp).await;
    started.session.set_goal_resume_pending(true);
    let params = goal_test_prompt("refused", "/goal refused objective");
    assert!(
        !started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    assert!(started.session.goal_resume_pending());
    loop {
        if let HarnessEvent::TurnFailed { turn_id, error } = event(&mut started.events).await {
            assert_eq!(turn_id, "refused");
            assert_eq!(error.message, "test refusal");
            break;
        }
    }
    started
        .session
        .prompt(goal_test_prompt("retry", "Follow up"))
        .await
        .unwrap();
    assert!(!started.session.goal_resume_pending());
    let requests = lines(&log);
    let statuses: Vec<_> = requests
        .iter()
        .filter(|request| request["method"] == "thread/goal/set")
        .filter_map(|request| request["params"]["status"].as_str())
        .collect();
    assert_eq!(statuses, ["active", "paused", "active", "active"]);
    assert_eq!(
        requests
            .iter()
            .rev()
            .find(|request| request["method"] == "thread/goal/set")
            .unwrap()["params"]["origin"],
        "automatic"
    );
    loop {
        if let HarnessEvent::GoalChanged { goal: Some(goal) } = event(&mut started.events).await
            && goal.status == HarnessGoalStatus::Active
        {
            assert_eq!(goal.objective, "original outcome");
            break;
        }
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn activation_timeout_retires_codex_before_releasing_the_run() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-activation-timeout");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = goal_test_prompt("timeout", "/goal verify the fixture");
    let error = started
        .session
        .goal_prompt(&params, "")
        .unwrap()
        .await
        .unwrap_err();
    assert!(error.message.contains("did not answer thread/goal/set"));
    fs::write(log.with_extension("release"), "").unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::SessionEnded { .. } => break,
            HarnessEvent::TurnCompleted { .. } | HarnessEvent::TurnFailed { .. } => {
                panic!("the run ended before the process stopped")
            }
            _ => {}
        }
    }
    let requests = lines(&log);
    assert!(
        requests
            .iter()
            .any(|entry| entry["params"]["status"] == "active")
    );
    assert!(
        !requests
            .iter()
            .any(|entry| entry["stubEvent"] == "activation-applied")
    );
}

#[tokio::test]
async fn goal_replacement_reports_a_retained_configured_budget_cap() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "goal-replace-budget-cap");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = goal_test_prompt("capped", "/goal new objective");
    assert!(
        !started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnFailed { turn_id, error } => {
                assert_eq!(turn_id, "capped");
                assert_eq!(error.message, "The goal has reached its token budget.");
                break;
            }
            HarnessEvent::TurnCompleted { .. } | HarnessEvent::SessionEnded { .. } => {
                panic!("Codex did not report the goal's budget limit")
            }
            _ => {}
        }
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn goal_handoff_accepts_completion_before_interrupt_rejection() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-stale-interrupt");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let params = goal_test_prompt("original", "/goal finish the fixture");
    assert!(
        started
            .session
            .goal_prompt(&params, "")
            .unwrap()
            .await
            .unwrap()
    );
    started
        .session
        .yield_goal(Some("/goal pause"))
        .unwrap()
        .await
        .unwrap();
    assert_goal_handoff_completed(&mut started, "original").await;
    let mut started = resume_goal_session(&harness, &temp).await;
    let pause = goal_test_prompt("pause", "/goal pause");
    assert!(
        !started
            .session
            .goal_prompt(&pause, "")
            .unwrap()
            .await
            .unwrap()
    );
    loop {
        if let HarnessEvent::TextFinal { text, .. } = event(&mut started.events).await {
            assert_eq!(text, "The goal is already complete.");
            break;
        }
    }
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|entry| entry["params"]["status"] == "paused")
            .count(),
        0
    );
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn goal_handoff_retires_before_a_late_admitted_start() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-late-admitted");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let goal = goal_test_prompt("original", "/goal verify the fixture");
    assert!(
        started
            .session
            .goal_prompt(&goal, "")
            .unwrap()
            .await
            .unwrap()
    );
    started
        .session
        .yield_goal(Some("Follow up"))
        .unwrap()
        .await
        .unwrap();
    assert_goal_handoff_completed(&mut started, "original").await;
    assert!(started.session.goal_resume_pending());
    fs::write(log.with_extension("release"), "").unwrap();
    assert!(matches!(
        event(&mut started.events).await,
        HarnessEvent::SessionEnded {
            reason: hoh_external_harness::EndReason::Terminated,
            ..
        }
    ));

    let mut resumed = resume_goal_session(&harness, &temp).await;
    resumed.session.set_goal_resume_pending(true);
    resumed
        .session
        .prompt(goal_test_prompt("follow-up", "Follow up"))
        .await
        .unwrap();
    loop {
        match event(&mut resumed.events).await {
            HarnessEvent::GoalChanged { goal: Some(goal) }
                if goal.status == HarnessGoalStatus::Active =>
            {
                assert_eq!(goal.objective, "verify the fixture");
                break;
            }
            HarnessEvent::SessionEnded { .. } | HarnessEvent::TurnFailed { .. } => {
                panic!("follow-up failed after handoff")
            }
            _ => {}
        }
    }
    assert!(
        !lines(&log)
            .iter()
            .any(|request| request["stubEvent"] == "late-goal-start")
    );
    resumed.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn goal_handoff_reconciles_normal_completion_and_preserves_model_pause() {
    let temp = TempDir::new().unwrap();
    for (scenario, paused_by_hoh) in [("goal-finishing", true), ("goal-model-pauses", false)] {
        let (harness, log) = harness(&temp, scenario);
        let mut started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let goal = goal_test_prompt("goal", "/goal finish the fixture");
        assert!(
            started
                .session
                .goal_prompt(&goal, "")
                .unwrap()
                .await
                .unwrap()
        );

        started
            .session
            .yield_goal(Some("Follow up"))
            .unwrap()
            .await
            .unwrap();
        loop {
            match event(&mut started.events).await {
                HarnessEvent::TurnCompleted { turn_id } => {
                    assert_eq!(turn_id, "goal");
                    break;
                }
                HarnessEvent::TurnFailed { error, .. } => panic!("{error}"),
                HarnessEvent::SessionEnded { .. } => panic!("handoff ended session"),
                _ => {}
            }
        }
        assert_eq!(started.session.goal_resume_pending(), paused_by_hoh);
        let requests = lines(&log);
        let interrupt = requests
            .iter()
            .position(|entry| entry["method"] == "turn/interrupt")
            .unwrap();
        assert_eq!(requests[interrupt + 1]["method"], "thread/goal/get");
        assert_eq!(
            requests[interrupt + 2..]
                .iter()
                .any(|entry| entry["params"]["status"] == "paused"),
            paused_by_hoh,
        );
        started.session.terminate(Duration::ZERO).await;
    }
}

#[tokio::test]
async fn goal_handoff_retires_its_pending_approval_and_checks_late_resolution() {
    let temp = TempDir::new().unwrap();
    for scenario in ["goal-approval", "goal-foreign-resolution"] {
        let (harness, _) = harness(&temp, scenario);
        let mut started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        let goal = goal_test_prompt("goal", "/goal finish the fixture");
        assert!(
            started
                .session
                .goal_prompt(&goal, "")
                .unwrap()
                .await
                .unwrap()
        );
        let request_id = loop {
            match event(&mut started.events).await {
                HarnessEvent::ApprovalRequested { request_id, .. } => break request_id,
                HarnessEvent::SessionEnded { message, .. } => panic!("{message:?}"),
                _ => {}
            }
        };
        let handoff = started
            .session
            .yield_goal(Some("/goal pause"))
            .unwrap()
            .await;
        let mut resolved = false;
        loop {
            match event(&mut started.events).await {
                HarnessEvent::RequestResolved { request_id: id } => {
                    assert_eq!(id, request_id);
                    assert!(!resolved);
                    resolved = true;
                }
                HarnessEvent::TurnCompleted { turn_id } => {
                    assert_eq!(scenario, "goal-approval");
                    assert_eq!(turn_id, "goal");
                    assert!(resolved);
                    handoff.unwrap();
                    break;
                }
                HarnessEvent::SessionEnded { message, .. } => {
                    assert_eq!(scenario, "goal-foreign-resolution");
                    assert!(message.unwrap().contains("belongs to another thread"));
                    break;
                }
                _ => {}
            }
        }
        started.session.terminate(Duration::ZERO).await;
    }
}

#[tokio::test]
async fn stop_reconciles_a_native_goal_even_without_a_cached_update() {
    let temp = TempDir::new().unwrap();
    for scenario in [
        "goal-stop-unobserved",
        "goal-unsupported",
        "goal-unsupported-legacy",
    ] {
        let (harness, log) = harness(&temp, scenario);
        let started = harness
            .start_or_resume(start_params(&temp, None))
            .await
            .unwrap();
        started
            .session
            .prompt(goal_test_prompt("ordinary", "Start a native goal"))
            .await
            .unwrap();
        let goal = started.session.pause_goal_on_stop().unwrap().await.unwrap();
        if scenario == "goal-stop-unobserved" {
            let goal = goal.unwrap();
            assert_eq!(goal.status, HarnessGoalStatus::Paused);
            assert_eq!(goal.tokens_used, 12);
        } else {
            assert!(goal.is_none());
        }
        let requests = lines(&log);
        let interrupt = requests
            .iter()
            .position(|entry| entry["method"] == "turn/interrupt")
            .unwrap();
        assert_eq!(requests[interrupt]["params"]["turnId"], "turn-stub");
        assert_eq!(requests[interrupt + 1]["method"], "thread/goal/get");
        started.session.terminate(Duration::ZERO).await;
    }
}

#[tokio::test]
async fn stop_reconciles_after_codex_rejects_a_pending_turn_start() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "goal-stop-start-rejected");
    let started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    let prompt = tokio::spawn(
        started
            .session
            .prompt(goal_test_prompt("ordinary", "Start")),
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while !lines(&log)
            .iter()
            .any(|request| request["method"] == "turn/start")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut stop = started.session.pause_goal_on_stop().unwrap();
    let check = std::future::poll_fn(|cx| std::task::Poll::Ready(stop.as_mut().poll(cx)));
    assert!(check.await.is_pending());
    fs::write(log.with_extension("release"), "").unwrap();
    assert_eq!(
        prompt.await.unwrap().unwrap_err().message,
        "test turn rejection"
    );
    assert!(stop.await.unwrap().is_none());
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["method"] == "turn/interrupt")
    );
    started.session.terminate(Duration::ZERO).await;
}

// T3 orchestration-v2/RestartContinuation.test.ts covers retry after failed
// continuation starts. Atelier requires an explicit caller-initiated retry.
#[tokio::test]
async fn t3_transient_thread_bind_error_allows_retry_of_the_same_native_id() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "resume-transient-bind");
    let params = || start_params(&temp, Some("thread-stub".into()));
    let error = match harness.start_or_resume(params()).await {
        Ok(_) => panic!("the first bind should fail"),
        Err(error) => error,
    };
    assert!(
        error.message.contains("temporary thread bind failure"),
        "{error}"
    );
    assert!(
        !lines(&log)
            .iter()
            .any(|entry| entry["method"] == "turn/start")
    );
    fs::write(log.with_extension("release"), "retry").unwrap();
    let mut resumed = harness.start_or_resume(params()).await.unwrap();
    assert!(resumed.result.resumed);
    assert_eq!(
        String::from(resumed.result.native_session_id.clone()),
        "thread-stub"
    );
    resumed
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "after-retry".into(),
            text: "continue".into(),
            images: vec![],
        })
        .await
        .unwrap();
    loop {
        match event(&mut resumed.events).await {
            HarnessEvent::ApprovalRequested { request_id, .. } => {
                resumed
                    .session
                    .respond(RespondParams {
                        session_id: "hoh-session".into(),
                        request_id,
                        response: HarnessResponse::Approval {
                            decision: ApprovalDecision::Allow,
                        },
                    })
                    .await
                    .unwrap();
            }
            HarnessEvent::TurnCompleted { .. } => break,
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("resumed process ended"),
            _ => {}
        }
    }
    resumed.session.terminate(Duration::from_millis(100)).await;
    let requests = lines(&log);
    let resumes: Vec<_> = requests
        .iter()
        .filter(|line| line["method"] == "thread/resume")
        .collect();
    assert_eq!(resumes.len(), 2);
    assert!(
        resumes
            .iter()
            .all(|line| line["params"]["threadId"] == "thread-stub")
    );
    let turn = requests
        .iter()
        .find(|line| line["method"] == "turn/start")
        .unwrap();
    assert_eq!(turn["params"]["threadId"], "thread-stub");
}

// T3 textGeneration/CodexTextGeneration.test.ts covers Codex image inputs;
// this additionally verifies Atelier sends those inputs on a resumed thread.
#[tokio::test]
async fn t3_resumed_codex_turn_keeps_text_and_images_in_order() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4z8AARAwQCgAf7gP9i18U1AAAAABJRU5ErkJggg==";
    for text in ["describe", ""] {
        let temp = TempDir::new().unwrap();
        let (harness, log) = harness(&temp, "trust");
        let started = harness
            .start_or_resume(start_params(&temp, Some("thread-stub".into())))
            .await
            .unwrap();
        assert!(started.result.resumed);
        started
            .session
            .prompt(PromptParams {
                session_id: "hoh-session".into(),
                turn_id: "after-resume".into(),
                text: text.into(),
                images: vec![PromptImage {
                    media_type: "image/png".into(),
                    data: PNG.into(),
                    name: Some("screen.png".into()),
                }],
            })
            .await
            .unwrap();
        started.session.terminate(Duration::from_millis(100)).await;
        let requests = lines(&log);
        let turn = requests
            .iter()
            .find(|line| line["method"] == "turn/start")
            .unwrap();
        assert_eq!(turn["params"]["threadId"], "thread-stub");
        let mut expected = Vec::new();
        if !text.is_empty() {
            expected.push(serde_json::json!({"type":"text", "text":text}));
        }
        expected.push(
            serde_json::json!({"type":"image", "url":format!("data:image/png;base64,{PNG}")}),
        );
        assert_eq!(turn["params"]["input"], serde_json::json!(expected));
    }
}

fn replay_notification(method: &str, params: Value) -> Value {
    let mut params = params;
    params["threadId"] = serde_json::json!("thread-stub");
    params["turnId"] = serde_json::json!("turn-stub");
    serde_json::json!({"method":method,"params":params})
}

async fn start_recorded_codex_turn(temp: &TempDir, frames: Vec<Value>) -> (Started, PathBuf) {
    fs::write(
        temp.path().join("recorded-codex-turn.json"),
        serde_json::to_vec(&frames).unwrap(),
    )
    .unwrap();
    let (harness, log) = harness(temp, "recorded-turn");
    let started = harness
        .start_or_resume(start_params(temp, Some("thread-stub".into())))
        .await
        .unwrap();
    assert!(started.result.resumed);
    started
        .session
        .prompt(goal_test_prompt("replay", "recorded-turn"))
        .await
        .unwrap();
    (started, log)
}

async fn replay_codex_turn(frames: Vec<Value>) -> Vec<HarnessEvent> {
    let temp = TempDir::new().unwrap();
    let (mut started, _) = start_recorded_codex_turn(&temp, frames).await;
    let mut received = Vec::new();
    for _ in 0..32 {
        let next = event(&mut started.events).await;
        // A resumed thread reports its current goal before admitting a prompt.
        if received.is_empty() && matches!(next, HarnessEvent::GoalChanged { .. }) {
            continue;
        }
        let terminal = matches!(
            next,
            HarnessEvent::TurnCompleted { .. }
                | HarnessEvent::TurnAborted { .. }
                | HarnessEvent::TurnFailed { .. }
                | HarnessEvent::SessionEnded { .. }
        );
        received.push(next);
        if terminal {
            started.session.terminate(Duration::from_millis(100)).await;
            return received;
        }
    }
    panic!("turn did not settle: {received:?}");
}

#[tokio::test]
async fn t3_codex_replay_accepts_unknown_error_info_and_preserves_provider_failure() {
    use serde_json::json;
    for status in ["failed", "interrupted", "cancelled"] {
        let seen = replay_codex_turn(vec![replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":status,"error":{
                "message":"fixture provider failed", "codexErrorInfo":{"futureVariant":"opaque"}
            }}}),
        )])
        .await;
        assert!(
            matches!(seen.last(), Some(HarnessEvent::TurnFailed { turn_id, error })
            if turn_id == "replay" && error.message == "fixture provider failed"),
            "{status}: {seen:?}"
        );
    }
}

#[tokio::test]
async fn t3_codex_replay_uses_a_generic_reason_when_failure_has_no_message() {
    use serde_json::json;
    let seen = replay_codex_turn(vec![replay_notification(
        "turn/completed",
        json!({"turn":{"id":"turn-stub","status":"failed","error":{"detail":"not a message"}}}),
    )])
    .await;
    assert!(
        matches!(seen.last(), Some(HarnessEvent::TurnFailed { turn_id, error })
        if turn_id == "replay" && error.message == "Codex turn failed")
    );
}

#[tokio::test]
async fn t3_codex_replay_delivers_text_delta_and_snapshot_before_turn_completion() {
    use serde_json::json;
    let seen = replay_codex_turn(vec![
        replay_notification(
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":"Hi "}),
        ),
        replay_notification(
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":"🦊"}),
        ),
        replay_notification(
            "item/completed",
            json!({"item":{"type":"agentMessage","id":"answer","text":"Hi 🦊"}}),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(
            seen.as_slice(),
            [
                HarnessEvent::TurnStarted { .. },
                HarnessEvent::TextDelta { message_id: first, text: a, .. },
                HarnessEvent::TextDelta { message_id: second, text: b, .. },
                HarnessEvent::TextFinal { message_id: summary, text: final_text, .. },
                HarnessEvent::TurnCompleted { turn_id },
            ] if first == "answer" && first == second && second == summary && a == "Hi " && b == "🦊"
                && final_text == "Hi 🦊" && turn_id == "replay"
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn t3_codex_replayed_completed_patch_preserves_all_paths_in_one_item() {
    use hoh_external_harness::{FileChangeKind, HarnessAction, ItemOutcome};
    use serde_json::json;
    let seen = replay_codex_turn(vec![
        replay_notification(
            "item/completed",
            json!({"item":{"type":"fileChange","id":"patch","status":"completed","changes":[
                {"path":"two words.txt","kind":{"type":"add"}},
                {"path":"existing.txt","kind":{"type":"update","move_path":"renamed.txt"}},
                {"path":"gone.txt","kind":{"type":"delete"}},
                {"path":"legacy-create.txt","kind":"create"},
                {"path":"legacy-move.txt","kind":{"move":{"path":"legacy-target.txt"}}},
                {"path":"existing-edit.txt","kind":{"type":"update","move_path":null},"diff":"fixture"}
            ]}}),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    let Some(HarnessEvent::ItemStarted {
        item_id,
        action: HarnessAction::FileChange { changes },
        ..
    }) = seen.get(1)
    else {
        panic!("missing projected patch: {seen:?}");
    };
    assert_eq!(item_id, "patch");
    let got: Vec<_> = changes
        .iter()
        .map(|change| {
            (
                change.path.as_str(),
                change.kind,
                change.move_path.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("two words.txt", FileChangeKind::Add, None),
            ("existing.txt", FileChangeKind::Update, Some("renamed.txt")),
            ("gone.txt", FileChangeKind::Delete, None),
            ("legacy-create.txt", FileChangeKind::Add, None),
            (
                "legacy-move.txt",
                FileChangeKind::Update,
                Some("legacy-target.txt")
            ),
            ("existing-edit.txt", FileChangeKind::Update, None),
        ]
    );
    assert!(
        matches!(seen.get(2), Some(HarnessEvent::ItemCompleted { item_id, outcome: ItemOutcome::Completed, .. }) if item_id == "patch")
    );
    assert!(matches!(
        seen.last(),
        Some(HarnessEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn t3_codex_replay_uses_latest_request_usage_and_ignores_other_threads() {
    use serde_json::json;
    let mut foreign = replay_notification(
        "thread/tokenUsage/updated",
        json!({
            "tokenUsage":{"last":{"inputTokens":99,"cachedInputTokens":0,"outputTokens":0}}
        }),
    );
    foreign["params"]["threadId"] = json!("other-thread");
    let seen = replay_codex_turn(vec![
        foreign,
        replay_notification(
            "thread/tokenUsage/updated",
            json!({
                "tokenUsage":{
                    "total":{"inputTokens":1000,"cachedInputTokens":600,"outputTokens":200},
                    "last":{"inputTokens":100,"cachedInputTokens":60,"outputTokens":20},
                    "modelContextWindow":200000
                }
            }),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(
            seen.as_slice(),
            [
                HarnessEvent::TurnStarted { .. },
                HarnessEvent::Usage {
                    input_tokens: 40,
                    cache_creation_input_tokens: 0,
                    cache_read_input_tokens: 60,
                    output_tokens: 20,
                    max_tokens: Some(200000)
                },
                HarnessEvent::TurnCompleted { .. },
            ]
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn t3_codex_async_questions_replace_the_fallback_message_only() {
    use serde_json::json;
    let seen = replay_codex_turn(vec![
        replay_notification("item/completed", json!({"item":{
            "type":"agentMessage","id":"ask","phase":"final_answer","delivery":"async",
            "text":"Next YAML?\n- Project and permissions\n- Project only",
            "questions":[{"title":"Next YAML?","options":["Project and permissions","Project only"]},
                         {"title":"Why?","options":null}]
        }})),
        replay_notification("item/completed", json!({"item":{
            "type":"agentMessage","id":"update","delivery":"async","text":"Still working","questions":[]
        }})),
        replay_notification("turn/completed", json!({"turn":{"id":"turn-stub","status":"completed"}})),
    ]).await;
    let [
        HarnessEvent::TurnStarted { .. },
        HarnessEvent::MessageQuestions {
            message_id,
            questions,
        },
        HarnessEvent::TextFinal { text, .. },
        HarnessEvent::TurnCompleted { .. },
    ] = seen.as_slice()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(message_id, "ask");
    assert_eq!(text, "Still working");
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0].id, "0");
    assert_eq!(questions[0].question, "Next YAML?");
    assert_eq!(questions[0].options[1].label, "Project only");
    assert_eq!(questions[1].id, "1");
    assert!(questions[1].options.is_empty());
}

#[tokio::test]
async fn t3_codex_question_answer_preserves_the_native_question_id_verbatim() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let mut question = replay_notification(
        "item/tool/requestUserInput",
        json!({"itemId":"question-item","isBlocking":true,"questions":[
            {"id":" choice ","header":"Choice","question":"Which option?",
                "options":[{"label":"A","description":"Option A"}]}
        ]}),
    );
    question["id"] = json!(100);
    let (mut started, log) = start_recorded_codex_turn(&temp, vec![question]).await;
    let request_id = loop {
        match event(&mut started.events).await {
            HarnessEvent::GoalChanged { .. } | HarnessEvent::TurnStarted { .. } => {}
            HarnessEvent::QuestionAsked {
                request_id,
                questions,
                ..
            } => {
                assert_eq!(questions.len(), 1);
                assert_eq!(questions[0].id, " choice ");
                assert_eq!(questions[0].options[0].label, "A");
                break request_id;
            }
            other => panic!("unexpected event before question: {other:?}"),
        }
    };
    started
        .session
        .respond(RespondParams {
            session_id: "hoh-session".into(),
            request_id,
            response: HarnessResponse::Answer {
                answers: vec![
                    QuestionAnswer {
                        id: " choice ".into(),
                        selected: vec!["A".into()],
                        custom: None,
                    },
                    QuestionAnswer {
                        id: "choice".into(),
                        selected: vec!["ignore".into()],
                        custom: None,
                    },
                ],
            },
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::RequestResolved { .. } => {}
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "replay");
                break;
            }
            other => panic!("unexpected event after answer: {other:?}"),
        }
    }
    started.session.terminate(Duration::from_millis(100)).await;
    let answers: Vec<_> = lines(&log)
        .into_iter()
        .filter(|line| line["id"] == 100)
        .collect();
    assert_eq!(
        answers,
        [json!({"id":100,"result":{"answers":{" choice ":{"answers":["A"]}}}})]
    );
}

fn discovery_fixture(temp: &TempDir, value: &Value, deadline: Duration) -> (CodexHarness, PathBuf) {
    let (mut config, log) = stub_config(temp, "discovery-fixture", stub());
    config.request_timeout = deadline;
    write_discovery_fixture(&log, value);
    (CodexHarness::new(config), log)
}

fn write_discovery_fixture(log: &Path, value: &Value) {
    fs::write(
        log.with_extension("catalog"),
        serde_json::to_vec(value).unwrap(),
    )
    .unwrap();
}

async fn check_discovery_account(requires: bool, expected: AuthState) {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, log) = discovery_fixture(
        &temp,
        &json!({
            "account":{"account":null,"requiresOpenaiAuth":requires},
            "pages":{"":{"data":[]}}
        }),
        Duration::from_secs(3),
    );
    let found = harness.discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.auth, expected);
    let detail = found.detail.as_deref().unwrap();
    if requires {
        assert!(detail.contains("codex login"));
    } else {
        assert_eq!(
            detail,
            "Codex reported no available models. Retry discovery."
        );
    }
    let account = lines(&log)
        .into_iter()
        .find(|line| line["method"] == "account/read")
        .unwrap();
    assert_eq!(account["params"]["refreshToken"], false);
}

#[tokio::test]
async fn t3_codex_discovery_reports_missing_required_sign_in() {
    check_discovery_account(true, AuthState::Unauthenticated).await;
}

#[tokio::test]
async fn t3_codex_discovery_keeps_optional_auth_unknown_without_login_hint() {
    check_discovery_account(false, AuthState::Unknown).await;
}

#[tokio::test]
async fn t3_codex_discovery_follows_model_pages_without_rewriting_reported_ids() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, log) = discovery_fixture(
        &temp,
        &json!({
            "account":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true},
            "pages":{
                "":{"data":[
                    {"id":"legacy-id","model":"provider/gpt-a","displayName":"Catalog A","isDefault":true,
                        "defaultReasoningEffort":"high","supportedReasoningEfforts":[{"reasoningEffort":"high","description":"High"}]},
                    {"model":"hidden","hidden":true},
                    {"model":" "}
                ],"nextCursor":"page-2"},
                "page-2":{"models":[{"id":"fallback-id"}, {"model":7}, {}],"nextCursor":null}
            }
        }),
        Duration::from_secs(3),
    );
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(found.auth, AuthState::Authenticated);
    let ids: Vec<_> = found.models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["provider/gpt-a", "fallback-id"]);
    assert_eq!(found.models[0].display_name.as_deref(), Some("Catalog A"));
    assert!(found.models[0].is_default);
    assert!(!found.models[1].is_default);
    assert_eq!(found.models[0].default_effort.as_deref(), Some("high"));
    assert_eq!(
        found.models[0].effort_levels[0].description.as_deref(),
        Some("High")
    );
    let wire = lines(&log);
    let cursors: Vec<_> = wire
        .iter()
        .filter(|line| line["method"] == "model/list")
        .map(|line| line["params"]["cursor"].clone())
        .collect();
    assert_eq!(cursors, [Value::Null, json!("page-2")]);
    assert!(
        !wire
            .iter()
            .any(|line| matches!(line["method"].as_str(), Some("thread/start" | "turn/start")))
    );
}

#[tokio::test]
async fn t3_codex_discovery_uses_the_configured_budget_for_slow_model_results() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, _) = discovery_fixture(
        &temp,
        &json!({
            "firstPageDelayMs":80,
            "account":{"account":{"type":"apiKey"}},
            "pages":{"":{"data":[{"model":"slow but valid"}]}}
        }),
        Duration::from_secs(2),
    );
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models[0].id, "slow but valid");
}

#[tokio::test]
async fn t3_codex_discovery_times_out_then_retries_on_a_fresh_process() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, log) = discovery_fixture(
        &temp,
        &json!({
            "firstPageDelayMs":5000,
            "pages":{"":{"data":[]}}
        }),
        Duration::from_millis(400),
    );
    let failed = tokio::time::timeout(Duration::from_secs(3), harness.discover())
        .await
        .unwrap()
        .unwrap();
    assert!(failed.installed);
    assert!(failed.models.is_empty());
    assert!(
        failed
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("model/list"))
    );
    let first = lines(&log);
    assert!(first.iter().any(|line| line["method"] == "model/list"));
    assert!(!first.iter().any(|line| line["method"] == "account/read"));
    write_discovery_fixture(
        &log,
        &json!({
            "account":{"account":{"type":"apiKey"}},
            "pages":{"":{"data":[{"model":"recovered"}]}}
        }),
    );
    let recovered = harness.discover().await.unwrap();
    assert_eq!(recovered.models[0].id, "recovered");
    assert_eq!(recovered.auth, AuthState::Authenticated);
}

#[tokio::test]
async fn t3_codex_discovery_does_not_launch_a_version_fallback_when_executable_is_absent() {
    let temp = TempDir::new().unwrap();
    let (harness, log) =
        harness_with_executable(&temp, "missing-binary", temp.path().join("missing"));
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert!(!found.installed);
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(found.auth, AuthState::Unknown);
    assert!(found.version.is_none());
    assert!(found.models.is_empty());
    assert!(!log.exists());
}

#[tokio::test]
async fn t3_codex_workspace_skill_catalogs_are_scoped_without_creating_threads() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "workspace-catalogs");
    for name in ["repo-a", "repo-b"] {
        let cwd = temp.path().join(name);
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("catalog-name"), name).unwrap();
        let catalog = harness.commands(cwd).await.unwrap();
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].name, name);
    }
    let wire = lines(&log);
    let calls: Vec<_> = wire
        .iter()
        .filter(|line| line["method"] == "skills/list")
        .collect();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0]["params"]["cwds"], calls[1]["params"]["cwds"]);
    assert!(
        !wire
            .iter()
            .any(|line| matches!(line["method"].as_str(), Some("thread/start" | "turn/start")))
    );
    assert_eq!(harness.discover().await.unwrap().models[0].id, "gpt-stub");
}

#[tokio::test]
async fn empty_codex_workspace_skills_replace_previous_results_for_only_that_workspace() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "workspace-catalogs");
    let left = temp.path().join("left");
    let right = temp.path().join("right");
    for (cwd, skill) in [(&left, "before"), (&right, "neighbor")] {
        fs::create_dir(cwd).unwrap();
        fs::write(cwd.join("catalog-name"), skill).unwrap();
        let catalog = harness.commands(cwd.clone()).await.unwrap();
        assert_eq!(catalog.skills[0].name, skill);
    }

    fs::write(left.join("catalog-name"), "").unwrap();
    let empty = harness.commands(left.clone()).await.unwrap();
    assert!(empty.skills.is_empty());
    assert_eq!(empty.commands[0].name, "goal");
    let neighbor = harness.commands(right).await.unwrap();
    assert_eq!(neighbor.skills[0].name, "neighbor");

    fs::write(left.join("catalog-name"), "after").unwrap();
    let refreshed = harness.commands(left).await.unwrap();
    assert_eq!(refreshed.skills.len(), 1);
    assert_eq!(refreshed.skills[0].name, "after");
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|request| request["method"] == "skills/list")
            .count(),
        5
    );
}

#[tokio::test]
async fn replay_ignores_stale_turn_and_invalid_usage_then_accepts_valid_usage() {
    use serde_json::json;

    let usage =
        |data: Value| replay_notification("thread/tokenUsage/updated", json!({"tokenUsage": data}));
    let valid = json!({"last":{"inputTokens":20,"cachedInputTokens":6,"outputTokens":5}});
    let mut stale = usage(valid.clone());
    stale["params"]["turnId"] = json!("stale-turn");
    let seen = replay_codex_turn(vec![
        stale,
        usage(json!({"total":{"inputTokens":100,"cachedInputTokens":20,"outputTokens":25}})),
        usage(json!({"last":{"inputTokens":2,"cachedInputTokens":3,"outputTokens":1}})),
        usage(json!({"last":{"inputTokens":2,"cachedInputTokens":null,"outputTokens":1}})),
        usage(valid),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(
            seen.as_slice(),
            [
                HarnessEvent::TurnStarted { .. },
                HarnessEvent::Usage {
                    input_tokens: 14,
                    cache_creation_input_tokens: 0,
                    cache_read_input_tokens: 6,
                    output_tokens: 5,
                    max_tokens: None
                },
                HarnessEvent::TurnCompleted { .. },
            ]
        ),
        "{seen:?}"
    );
}

#[tokio::test]
async fn ordinary_failure_looking_assistant_text_does_not_fail_a_native_turn() {
    use serde_json::json;
    let text = "Error: connection interrupted is the diagnostic on the help screen.";
    let seen = replay_codex_turn(vec![
        replay_notification(
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":text}),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(seen.as_slice(), [
        HarnessEvent::TurnStarted { .. },
        HarnessEvent::TextDelta { text: output, .. },
        HarnessEvent::TurnCompleted { .. },
    ] if output == text),
        "{seen:?}"
    );
}

#[tokio::test]
async fn structured_native_failure_remains_a_terminal_after_assistant_text() {
    use serde_json::json;
    let text = "Error: temporarily unavailable";
    let seen = replay_codex_turn(vec![
        replay_notification(
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":text}),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"failed",
            "error":{"message":text}}}),
        ),
    ])
    .await;
    assert!(
        matches!(seen.as_slice(), [
        HarnessEvent::TurnStarted { .. },
        HarnessEvent::TextDelta { text: output, .. },
        HarnessEvent::TurnFailed { error, .. },
    ] if output == text && error.message == text),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_failed_codex_catalog_probe_cannot_replace_an_independent_healthy_catalog() {
    use serde_json::json;

    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let (a, a_log) = discovery_fixture(
        &first,
        &json!({
            "firstPageDelayMs":3000, "pages":{"":{"data":[]}}
        }),
        Duration::from_millis(750),
    );
    let (b, b_log) = discovery_fixture(
        &second,
        &json!({
            "account":{"account":{"type":"apiKey"}},
            "pages":{"":{"data":[{"model":"owned-b"}]}}
        }),
        Duration::from_secs(3),
    );
    let (failed, healthy) = tokio::join!(a.discover(), b.discover());
    let failed = failed.unwrap();
    let healthy = healthy.unwrap();
    assert!(failed.models.is_empty());
    assert!(
        failed
            .detail
            .as_deref()
            .is_some_and(|s| s.contains("model/list"))
    );
    assert_eq!(healthy.auth, AuthState::Authenticated);
    assert_eq!(healthy.models[0].id, "owned-b");
    assert!(!lines(&a_log).iter().any(|e| e["method"] == "account/read"));
    assert!(lines(&b_log).iter().any(|e| e["method"] == "account/read"));
    write_discovery_fixture(
        &a_log,
        &json!({
            "account":{"account":{"type":"apiKey"}},
            "pages":{"":{"data":[{"model":"recovered-a"}]}}
        }),
    );
    assert_eq!(a.discover().await.unwrap().models[0].id, "recovered-a");
    assert_eq!(b.discover().await.unwrap().models[0].id, "owned-b");
}

#[tokio::test]
async fn a_failed_account_refresh_preserves_only_the_current_catalog_and_names_the_failed_method() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, log) = discovery_fixture(
        &temp,
        &json!({
            "account":{"account":{"type":"apiKey"}},
            "pages":{"":{"data":[{"model":"previous"}]}}
        }),
        Duration::from_secs(3),
    );
    let found = harness.discover().await.unwrap();
    assert_eq!(found.models[0].id, "previous");
    assert_eq!(found.auth, AuthState::Authenticated);

    write_discovery_fixture(
        &log,
        &json!({
            "failAccount":true,
            "pages":{"":{"data":[{"model":"unverified"}]}}
        }),
    );
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(found.auth, AuthState::Unknown);
    assert_eq!(found.models.len(), 1);
    assert_eq!(found.models[0].id, "unverified");
    assert!(found.version.is_some());
    assert!(found.detail.as_deref().unwrap().contains("account/read"));

    write_discovery_fixture(
        &log,
        &json!({
            "account":{"account":null,"requiresOpenaiAuth":true},
            "pages":{"":{"data":[{"model":"recovered"}]}}
        }),
    );
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Unauthenticated);
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["recovered"]
    );
    let calls = lines(&log);
    let account: Vec<_> = calls
        .iter()
        .filter(|e| e["method"] == "account/read")
        .collect();
    assert_eq!(account.len(), 3);
    assert!(account.iter().all(|e| e["params"]["refreshToken"] == false));
}

#[tokio::test]
async fn unknown_native_frame_does_not_suppress_known_output_or_terminal() {
    use serde_json::json;

    let seen = replay_codex_turn(vec![
        replay_notification("future/item", json!({"state":"future"})),
        replay_notification(
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":"visible"}),
        ),
        replay_notification(
            "future/turn",
            json!({"turn":{"id":"turn-stub","status":"unknown"}}),
        ),
        replay_notification(
            "turn/completed",
            json!({"turn":{"id":"turn-stub","status":"completed"}}),
        ),
    ])
    .await;
    assert!(
        matches!(seen.as_slice(), [
        HarnessEvent::TurnStarted { .. },
        HarnessEvent::TextDelta { text, .. },
        HarnessEvent::TurnCompleted { .. },
    ] if text == "visible"),
        "{seen:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_non_executable_configured_codex_path_does_not_probe_a_healthy_sibling() {
    let absent = TempDir::new().unwrap();
    let healthy = TempDir::new().unwrap();
    let denied = absent.path().join("codex");
    fs::write(&denied, "#!/bin/sh\nexit 0\n").unwrap();
    let (bad, bad_log) = harness_with_executable(&absent, "path-without-execute", denied);
    let (good, good_log) = harness(&healthy, "discovery");
    let (left, right) = tokio::join!(bad.discover(), good.discover());
    let denied = left.unwrap();
    assert!(denied.installed);
    assert!(denied.detail.unwrap().contains("Permission denied"));
    assert!(right.unwrap().installed);
    assert!(!bad_log.exists());
    assert!(
        lines(&good_log)
            .iter()
            .any(|e| e["method"] == "account/read")
    );
}

#[tokio::test]
async fn accepted_turn_start_without_started_notification_fails_once_and_clears_the_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, log) = harness(&temp, "turn-start-no-start");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-no-start".into(),
            text: "synthetic prompt".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(event) = started.events.recv().await else {
                panic!("Codex app-server ended before reporting the failed start");
            };
            if let HarnessEvent::TurnFailed { turn_id, error } = event {
                assert_eq!(turn_id, "turn-no-start");
                assert_eq!(error.code, hoh_external_harness::code::PROTOCOL);
                assert!(error.message.contains("did not report turn/started"));
                break;
            }
        }
    })
    .await
    .expect("the accepted start must settle after the bounded turn/started wait");
    assert_eq!(
        lines(&log)
            .iter()
            .filter(|request| request["method"] == "turn/start")
            .count(),
        1,
        "the accepted prompt must not be replayed automatically"
    );
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn unknown_terminal_status_fails_instead_of_completing_the_turn() {
    let temp = TempDir::new().unwrap();
    let (harness, _) = harness(&temp, "unknown-terminal-status");
    let mut started = harness
        .start_or_resume(start_params(&temp, None))
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            session_id: "hoh-session".into(),
            turn_id: "turn-unknown-status".into(),
            text: "synthetic prompt".into(),
            images: Vec::new(),
        })
        .await
        .unwrap();
    loop {
        match event(&mut started.events).await {
            HarnessEvent::TurnFailed { turn_id, error } => {
                assert_eq!(turn_id, "turn-unknown-status");
                assert!(error.message.contains("budgetExceededV2"));
                break;
            }
            HarnessEvent::TurnCompleted { .. } => {
                panic!("unknown terminal status was reported as success")
            }
            _ => {}
        }
    }
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn discovery_explains_a_filtered_empty_catalog_and_refuses_malformed_accounts() {
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let (harness, log) = discovery_fixture(
        &temp,
        &json!({
            "account":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true},
            "pages":{"":{"data":[{"model":"hidden","hidden":true}]}}
        }),
        Duration::from_secs(3),
    );
    let found = harness.discover().await.unwrap();
    assert!(found.models.is_empty());
    assert!(found.detail.unwrap().contains("no available models"));

    for malformed in [
        json!(false),
        json!({}),
        json!({"type":""}),
        json!({"type":"chatgpt"}),
        json!({"type":"unexpected"}),
    ] {
        write_discovery_fixture(
            &log,
            &json!({
                "account":{"account":malformed,"requiresOpenaiAuth":true},
                "pages":{"":{"data":[{"model":"available"}]}}
            }),
        );
        let found = harness.discover().await.unwrap();
        assert_eq!(found.auth, AuthState::Unknown);
        assert!(found.detail.unwrap().contains("invalid account/read"));
    }
}

#[tokio::test]
async fn discovery_distinguishes_unrestricted_policy_from_an_unavailable_policy_method() {
    let directory = TempDir::new().unwrap();
    let (legacy, _) = harness(&directory, "unreported-policy");
    let found = legacy.discover().await.unwrap();
    assert!(found.supported_access_modes.is_none());
    assert!(found.warning.unwrap().contains("permission policy"));
    let (current, _) = harness(&directory, "discovery");
    let found = current.discover().await.unwrap();
    assert_eq!(found.supported_access_modes.unwrap().len(), 4);
}
