#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::Duration;

use hoh_external_harness::{AuthState, ExternalHarness, StartParams, VersionStatus, code};
use hoh_harness_codex::{CodexConfig, CodexHarness};
use tempfile::TempDir;

const STUB: &str = env!("CARGO_BIN_EXE_codex-stub");
const HOST: &str = "codex-code-mode-host";
// Process supervision forks. Keep it from inheriting another test's writable stub file.
static INSTALLATION_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn harness(path: &Path, codex_home: &Path) -> CodexHarness {
    harness_with_scenario(path, codex_home, "discover")
}

fn harness_with_scenario(path: &Path, codex_home: &Path, scenario: &str) -> CodexHarness {
    CodexHarness::new(CodexConfig {
        extra_env: vec![
            ("PATH".into(), path.to_str().unwrap().into()),
            ("CODEX_HOME".into(), codex_home.to_str().unwrap().into()),
            ("CODEX_STUB_VERSION".into(), "codex-cli 0.166.0".into()),
            ("CODEX_STUB_SCENARIO".into(), scenario.into()),
            (
                "CODEX_STUB_LOG".into(),
                codex_home.with_extension("log").to_str().unwrap().into(),
            ),
        ],
        request_timeout: Duration::from_secs(3),
        ..CodexConfig::default()
    })
}

#[tokio::test]
async fn discovery_distinguishes_launch_probe_version_and_incomplete_catalog_states() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("path");
    fs::create_dir(&path).unwrap();
    fs::copy(STUB, path.join("codex")).unwrap();
    symlink("codex", path.join(HOST)).unwrap();

    let no_version = harness_with_scenario(
        &path,
        &temp.path().join("no-version-home"),
        "discovery-no-version",
    )
    .discover_with_status()
    .await
    .unwrap();
    assert!(no_version.0.installed);
    assert_eq!(no_version.0.version, None);
    assert_eq!(no_version.0.detail, None);
    assert_eq!(no_version.1, VersionStatus::Unknown);

    let probe_failed = harness_with_scenario(
        &path,
        &temp.path().join("probe-failed-home"),
        "probe-method-missing",
    )
    .discover_with_status()
    .await
    .unwrap();
    assert!(probe_failed.0.installed);
    assert_eq!(probe_failed.0.models.len(), 0);
    assert!(
        probe_failed
            .0
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("required discovery method"))
    );
    assert_eq!(probe_failed.1, VersionStatus::Unsupported);

    let incomplete = harness_with_scenario(
        &path,
        &temp.path().join("incomplete-home"),
        "models-incomplete",
    )
    .discover_with_status()
    .await
    .unwrap();
    assert!(incomplete.0.installed);
    assert_eq!(
        incomplete.0.models.len(),
        1,
        "duplicate ids across pages are collapsed"
    );
    assert_eq!(
        incomplete.0.warning.as_deref(),
        Some("Codex model list is incomplete. Retry discovery.")
    );

    let missing_path = temp.path().join("empty-path");
    fs::create_dir(&missing_path).unwrap();
    let cannot_launch = harness(&missing_path, &temp.path().join("missing-home"))
        .discover()
        .await
        .unwrap();
    assert!(!cannot_launch.installed);
}

fn start_params(temp: &TempDir) -> StartParams {
    StartParams {
        session_id: "hoh-installation-test".into(),
        cwd: temp.path().to_str().unwrap().into(),
        cwd_identity: None,
        model: None,
        effort: None,
        service_tier: None,
        interaction_mode: Default::default(),
        policy: Default::default(),
        managed_delegation: false,
        resume: None,
    }
}

#[tokio::test]
async fn discovery_skips_an_unpaired_native_cli_and_uses_the_standalone_package() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("path");
    fs::create_dir(&path).unwrap();
    let incomplete_cli = path.join("codex");
    fs::copy(STUB, &incomplete_cli).unwrap();

    let codex_home = temp.path().join("codex-home");
    let package = codex_home.join("packages/standalone/current");
    let bin = package.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        package.join("codex-package.json"),
        r#"{"version":"0.166.0"}"#,
    )
    .unwrap();
    fs::copy(STUB, bin.join("codex")).unwrap();
    fs::hard_link(bin.join("codex"), bin.join(HOST)).unwrap();

    let (found, status) = harness(&path, &codex_home)
        .discover_with_status()
        .await
        .unwrap();

    assert!(found.installed);
    assert_eq!(status, VersionStatus::Unknown, "{:?}", found.detail);
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models[0].id, "gpt-stub");
    let log = fs::read_to_string(codex_home.with_extension("log")).unwrap();
    let launch: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(
        launch["program"],
        bin.join("codex").canonicalize().unwrap().to_str().unwrap()
    );
}

#[tokio::test]
async fn discovery_accepts_a_symlink_to_a_macos_bundle_with_a_packaged_helper() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("path");
    fs::create_dir(&path).unwrap();

    let package = temp.path().join("codex-package");
    let bundle_bin = package.join("CodexCLI.app/Contents/MacOS");
    let resources = package.join("codex-resources");
    fs::create_dir_all(&bundle_bin).unwrap();
    fs::create_dir(&resources).unwrap();
    fs::create_dir(package.join("bin")).unwrap();
    fs::write(package.join("codex-package.json"), "{}").unwrap();
    fs::copy(STUB, bundle_bin.join("codex")).unwrap();
    fs::hard_link(bundle_bin.join("codex"), resources.join(HOST)).unwrap();
    symlink(bundle_bin.join("codex"), path.join("codex")).unwrap();

    let (found, status) = harness(&path, &temp.path().join("codex-home"))
        .discover_with_status()
        .await
        .unwrap();
    assert_eq!(status, VersionStatus::Unknown, "{:?}", found.detail);
    assert_eq!(found.models[0].id, "gpt-stub");
}

#[tokio::test]
async fn an_unpaired_native_cli_reports_the_missing_helper_in_discovery_and_startup() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    fs::copy(STUB, temp.path().join("codex")).unwrap();
    let harness = harness(temp.path(), &temp.path().join("codex-home"));

    let found = harness.discover().await.unwrap();
    assert!(found.installed);
    let detail = found.detail.unwrap();
    assert!(detail.contains(HOST), "{detail}");
    assert!(
        detail.contains("Codex installation is incomplete"),
        "{detail}"
    );
    assert!(detail.contains("restart Atelier"), "{detail}");
    assert!(found.models.is_empty());

    let result = harness.start_or_resume(start_params(&temp)).await;
    let error = match result {
        Ok(_) => panic!("started Codex without its Code Mode host"),
        Err(error) => error,
    };
    assert_eq!(error.code, code::PROTOCOL);
    assert_eq!(error.message, detail);

    let explicit = temp.path().join("codex-aarch64-apple-darwin");
    fs::rename(temp.path().join("codex"), &explicit).unwrap();
    let harness = CodexHarness::new(CodexConfig {
        executable: explicit,
        ..CodexConfig::default()
    });
    assert_eq!(harness.discover().await.unwrap().detail, Some(detail));
}

#[tokio::test]
async fn an_older_cli_without_the_code_mode_host_feature_can_start() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let executable = temp.path().join("codex");
    fs::copy(STUB, &executable).unwrap();
    let harness = CodexHarness::new(CodexConfig {
        executable,
        extra_env: vec![("CODEX_STUB_LEGACY".into(), "1".into())],
        ..CodexConfig::default()
    });

    let (discovery, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown, "{:?}", discovery.detail);
    assert_eq!(discovery.models[0].id, "gpt-stub");
    let started = harness.start_or_resume(start_params(&temp)).await.unwrap();
    started.session.terminate(Duration::ZERO).await;
}

#[tokio::test]
async fn local_installation_probe_recovers_after_a_missing_runtime_companion_is_restored() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let executable = temp.path().join("codex");
    let companion = temp.path().join(HOST);
    fs::copy(STUB, &executable).unwrap();
    fs::hard_link(&executable, &companion).unwrap();
    let home = temp.path().join("codex-home");
    let harness = harness(temp.path(), &home);

    let (initial, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(initial.models[0].id, "gpt-stub");

    let log_file = home.with_extension("log");
    let initial_log = fs::read(&log_file).unwrap();
    fs::remove_file(&companion).unwrap();
    let incomplete = harness.discover().await.unwrap();
    assert!(incomplete.models.is_empty());
    assert!(incomplete.detail.unwrap().contains(HOST));
    assert_eq!(fs::read(&log_file).unwrap(), initial_log);

    fs::hard_link(executable, companion).unwrap();
    let (restored, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert_eq!(restored.auth, AuthState::Authenticated);
    assert_eq!(restored.models[0].id, "gpt-stub");
    assert!(fs::read(&log_file).unwrap().len() > initial_log.len());
}

#[tokio::test]
async fn a_code_mode_feature_probe_timeout_is_retryable_and_does_not_start_app_server() {
    let _serial = INSTALLATION_TESTS.lock().await;
    let temp = TempDir::new().unwrap();
    let executable = temp.path().join("codex");
    fs::copy(STUB, &executable).unwrap();
    let log = temp.path().join("codex.log");
    let harness = CodexHarness::new(CodexConfig {
        executable,
        extra_env: vec![
            ("CODEX_STUB_FEATURES_DELAY_MS".into(), "200".into()),
            ("CODEX_STUB_LOG".into(), log.to_string_lossy().into_owned()),
        ],
        version_timeout: Duration::from_millis(20),
        ..CodexConfig::default()
    });
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Unknown);
    assert!(
        found
            .detail
            .as_deref()
            .is_some_and(|text| text.contains("timed out"))
    );
    assert!(
        !log.exists(),
        "a timed out compatibility probe must not launch app-server"
    );
}
