//! Optional titles from a single ephemeral Codex invocation.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hoh_external_harness::{
    Frame, HarnessFailure, HarnessResult, ProcessSpec, Supervisor, SupervisorLimits, TitleRequest,
    TitleRouteBinding, code, title_route_digest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::harness::{CodexConfig, app_server_spec, projects_config};
use crate::installation::is_native_executable;
use crate::session::CodexSession;

const TITLE_SCHEMA: &str = r#"{"type":"object","properties":{"title":{"type":"string"}},"required":["title"],"additionalProperties":false}"#;
const INPUT_LIMIT: usize = 64 * 1024;
const AUTH_FILE_LIMIT: u64 = 1024 * 1024;
const FRAME_LIMIT: usize = 128;
const TITLE_TIMEOUT: Duration = Duration::from_secs(35);
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const ACCOUNT_PROBE_TIMEOUT: Duration = Duration::from_secs(16);
const CHATGPT_BASE_URL: &str = "https://chatgpt.com/backend-api/";
const CHATGPT_ORIGIN: &str = "https://chatgpt.com";
const REFRESH_TOKEN_URL_OVERRIDE: &str = "CODEX_REFRESH_TOKEN_URL_OVERRIDE";
const CREDENTIAL_OVERRIDES: &[&str] = &["CODEX_API_KEY", "CODEX_ACCESS_TOKEN", "OPENAI_API_KEY"];
static TITLE_WORKERS: Semaphore = Semaphore::const_new(2);

const DISABLED_FEATURES: &[&str] = &[
    "apps",
    "code_mode",
    "code_mode_host",
    "hooks",
    "memories",
    "multi_agent",
    "multi_agent_v2",
    "plugins",
    "request_permissions_tool",
    "shell_snapshot",
    "shell_tool",
    "view_image",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitleResponse {
    title: String,
}

#[derive(PartialEq, Eq, Serialize)]
pub(crate) struct TitleLauncher {
    path: PathBuf,
    identity: (u64, u64, u64, i64, i64, i64, i64),
}

impl TitleLauncher {
    pub(crate) fn resolve(config: &CodexConfig) -> Option<Self> {
        if !config.executable.is_absolute() || !has_no_dotenv(&codex_home(config)?) {
            return None;
        }
        let path = config.executable.canonicalize().ok()?;
        let metadata = path.metadata().ok()?;
        is_native_executable(&path).then_some(Self {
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
        })
    }
}

struct OneShotProcess(Supervisor);

impl Drop for OneShotProcess {
    fn drop(&mut self) {
        self.0.abandon();
    }
}

pub(crate) fn unavailable() -> HarnessFailure {
    HarnessFailure::new(
        code::POLICY_UNAVAILABLE,
        "An isolated Codex title request is unavailable for this conversation's configuration.",
    )
}

pub(crate) fn verified_auth_store(
    config: &Value,
    requirements: &Value,
) -> HarnessResult<&'static str> {
    let config = config
        .get("config")
        .and_then(Value::as_object)
        .ok_or_else(unavailable)?;
    let is_default = |key| config.get(key).is_none_or(Value::is_null);
    let openai_is_overridden = match config.get("model_providers") {
        None | Some(Value::Null) => false,
        Some(Value::Object(providers)) => providers.contains_key("openai"),
        _ => true,
    };
    // The title launch skips user configuration but uses the same Codex authentication and
    // environment. Only the standard OpenAI route can be reproduced that way.
    if !requirements.get("requirements").is_some_and(Value::is_null)
        || config
            .get("model_provider")
            .filter(|value| !value.is_null())
            .is_some_and(|value| value.as_str() != Some("openai"))
        || openai_is_overridden
        || !is_default("openai_base_url")
        || !is_default("experimental_realtime_ws_base_url")
        || !is_default("forced_login_method")
        || !is_default("forced_chatgpt_workspace_id")
        || config
            .get("chatgpt_base_url")
            .is_some_and(|url| !url.is_null() && url.as_str() != Some(CHATGPT_BASE_URL))
    {
        return Err(unavailable());
    }
    match config
        .get("cli_auth_credentials_store")
        .and_then(Value::as_str)
    {
        None if is_default("cli_auth_credentials_store") => Ok("file"),
        Some("file") => Ok("file"),
        // The isolated command ignores user config, which can select a different keyring backend.
        _ => Err(unavailable()),
    }
}

pub(crate) fn verified_account(account: Value) -> HarnessResult<Value> {
    if account["requiresOpenaiAuth"].as_bool() != Some(true) {
        return Err(unavailable());
    }
    let routing = account.get("workspaceRouting").ok_or_else(unavailable)?;
    let standard = match account.pointer("/account/type").and_then(Value::as_str) {
        Some("chatgpt") if routing.is_null() => account
            .pointer("/account/email")
            .and_then(Value::as_str)
            .is_some_and(|email| !email.is_empty()),
        Some("chatgpt") => {
            routing["backendOrigin"].as_str() == Some(CHATGPT_ORIGIN)
                && routing["chatgptAccountId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
                && routing["accountRoutingOverride"].as_str() == Some("NO_CONSTRAINT")
        }
        _ => false,
    };
    if !standard {
        return Err(unavailable());
    }
    Ok(json!({"account": account["account"], "workspaceRouting": routing}))
}

fn route_settings(auth_store: &str) -> [(&'static str, &str); 3] {
    [
        ("openai_base_url", ""),
        ("chatgpt_base_url", CHATGPT_BASE_URL),
        ("cli_auth_credentials_store", auth_store),
    ]
}

fn isolated_route_args(auth_store: &str) -> impl Iterator<Item = String> {
    route_settings(auth_store)
        .into_iter()
        .flat_map(|(key, value)| ["-c".to_owned(), format!("{key}={value:?}")])
}

pub(crate) fn pin_route(config: &mut Value, auth_store: &str) {
    for (key, value) in route_settings(auth_store) {
        config[key] = json!(value);
    }
}

fn codex_home(config: &CodexConfig) -> Option<PathBuf> {
    config.env("CODEX_HOME").map(PathBuf::from).or_else(|| {
        config
            .env("HOME")
            .map(|path| PathBuf::from(path).join(".codex"))
    })
}

fn has_no_dotenv(home: &Path) -> bool {
    home.join(".env")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn matches_home(initialization: &Value, home: &Path) -> bool {
    initialization.get("codexHome").is_none_or(|reported| {
        reported
            .as_str()
            .and_then(|path| Path::new(path).canonicalize().ok())
            .is_some_and(|reported| home.canonicalize().is_ok_and(|home| reported == home))
    })
}

async fn snapshot_auth(config: &CodexConfig, home: &Path) -> HarnessResult<CodexConfig> {
    use rustix::fs::{Mode, OFlags, open};

    let shared_home = codex_home(config).ok_or_else(unavailable)?;
    let source = open(
        shared_home.join("auth.json"),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| unavailable())?;
    let source = tokio::fs::File::from_std(std::fs::File::from(source));
    let metadata = source.metadata().await.map_err(|_| unavailable())?;
    if !metadata.is_file() || metadata.len() > AUTH_FILE_LIMIT {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    source
        .take(AUTH_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| unavailable())?;
    if bytes.is_empty() || bytes.len() as u64 > AUTH_FILE_LIMIT {
        return Err(unavailable());
    }
    let mut auth: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    let auth_fields = auth.as_object_mut().ok_or_else(unavailable)?;
    if let Some(tokens) = auth_fields
        .get_mut("tokens")
        .filter(|tokens| !tokens.is_null())
    {
        let tokens = tokens.as_object_mut().ok_or_else(unavailable)?;
        tokens.insert("refresh_token".into(), json!(""));
    }
    let bytes = serde_json::to_vec(&auth).map_err(|_| unavailable())?;
    let mut target = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(home.join("auth.json"))
        .await
        .map_err(|_| unavailable())?;
    target.write_all(&bytes).await.map_err(|_| unavailable())?;
    target.flush().await.map_err(|_| unavailable())?;
    let mut isolated = config.clone();
    isolated.extra_env.retain(|(name, _)| name != "CODEX_HOME");
    isolated.extra_env.push((
        "CODEX_HOME".into(),
        home.to_str().ok_or_else(unavailable)?.to_owned(),
    ));
    Ok(isolated)
}

fn title_spec(
    config: &CodexConfig,
    cwd: &Path,
    schema: &Path,
    model: &str,
    auth_store: &str,
) -> ProcessSpec {
    let mut args = [
        "exec",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--json",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "--color",
        "never",
        "--output-schema",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(schema.to_string_lossy().into_owned());
    args.push(format!("--model={model}"));
    for feature in DISABLED_FEATURES {
        args.extend(["--disable".to_owned(), (*feature).to_owned()]);
    }
    for setting in [
        r#"web_search="disabled""#,
        r#"approval_policy="never""#,
        "mcp_servers={}",
        "skills.bundled.enabled=false",
        "skills.include_instructions=false",
        "project_doc_max_bytes=0",
        r#"model_reasoning_effort="low""#,
        r#"model_provider="openai""#,
    ] {
        args.extend(["-c".to_owned(), setting.to_owned()]);
    }
    args.extend(isolated_route_args(auth_store));
    args.extend(["-c".to_owned(), projects_config(cwd, false), "-".to_owned()]);
    ProcessSpec {
        program: config.executable.clone(),
        args,
        cwd: Some(cwd.to_owned()),
        env: config.extra_env.clone(),
        env_remove: CREDENTIAL_OVERRIDES
            .iter()
            .map(|name| (*name).into())
            .collect(),
        ..ProcessSpec::default()
    }
}

fn invalid_output() -> HarnessFailure {
    HarnessFailure::new(code::PROTOCOL, "Codex returned an invalid title response.")
}

async fn one_shot(spec: &ProcessSpec, prompt: &str) -> HarnessResult<String> {
    let limits = SupervisorLimits {
        max_frame_bytes: 64 * 1024,
        frame_queue: 8,
        stdin_queue: 1,
        stderr_lines: 4,
        stderr_line_bytes: 512,
    };
    let process = OneShotProcess(Supervisor::spawn(spec, limits, None)?);
    let mut frames = process.0.take_frames().ok_or_else(invalid_output)?;
    process
        .0
        .send_input_and_close(prompt.as_bytes(), INPUT_LIMIT)
        .await?;
    let mut response = None;
    let mut complete = false;
    let mut frame_count = 0;
    while let Some(frame) = frames.recv().await {
        let value = match frame {
            Frame::Message(value) => value,
            Frame::Closed { truncated: false } => break,
            _ => return Err(invalid_output()),
        };
        frame_count += 1;
        if frame_count > FRAME_LIMIT {
            return Err(invalid_output());
        }
        let item = value.pointer("/item/type").and_then(Value::as_str);
        match value.get("type").and_then(Value::as_str) {
            Some("item.started" | "item.completed")
                if matches!(
                    item,
                    Some(
                        "command_execution"
                            | "file_change"
                            | "mcp_tool_call"
                            | "web_search"
                            | "collab_tool_call"
                    )
                ) =>
            {
                return Err(HarnessFailure::new(
                    code::POLICY_UNAVAILABLE,
                    "The Codex title request attempted to use a tool.",
                ));
            }
            Some("item.completed") if item == Some("agent_message") => {
                response = value
                    .pointer("/item/text")
                    .and_then(Value::as_str)
                    .and_then(|text| serde_json::from_str::<TitleResponse>(text).ok())
                    .map(|response| response.title);
            }
            Some("turn.completed") => complete = true,
            Some("turn.failed") => {
                return Err(HarnessFailure::new(
                    code::HARNESS,
                    "The Codex title request failed.",
                ));
            }
            _ => {}
        }
    }
    if !process.0.wait().await.success() || !complete {
        return Err(HarnessFailure::new(
            code::HARNESS,
            "The Codex title request failed.",
        ));
    }
    let title = response.ok_or_else(invalid_output)?;
    if title.is_empty() {
        return Ok(title);
    }
    let title = title.trim();
    if title.is_empty() || title.len() > 256 || title.chars().any(char::is_control) {
        return Err(invalid_output());
    }
    Ok(title.to_owned())
}

pub(crate) fn supports_environment(config: &CodexConfig) -> bool {
    CREDENTIAL_OVERRIDES.iter().all(|name| {
        std::env::var_os(name).is_none() && config.extra_env.iter().all(|(key, _)| key != name)
    }) && ["CODEX_HOME", "HOME"].into_iter().all(|name| {
        config
            .env(name)
            .is_none_or(|path| Path::new(&path).is_absolute())
    })
}

fn route_digest(
    launcher: &TitleLauncher,
    auth_store: &str,
    account: &Value,
    trusted: bool,
    cwd: &str,
    model: &str,
) -> Option<[u8; 32]> {
    title_route_digest(&(
        "codex-title-v3",
        auth_store,
        account,
        trusted,
        cwd,
        model,
        launcher,
    ))
}

pub(crate) struct TitleRoute {
    config: CodexConfig,
    launcher: TitleLauncher,
    auth_store: &'static str,
}

impl TitleRoute {
    pub(crate) fn new(
        config: CodexConfig,
        launcher: TitleLauncher,
        initialization: &Value,
        auth_store: &'static str,
    ) -> Option<Self> {
        let home = codex_home(&config)?;
        if TitleLauncher::resolve(&config).as_ref() != Some(&launcher)
            || !matches_home(initialization, &home)
        {
            return None;
        }
        Some(Self {
            config,
            launcher,
            auth_store,
        })
    }

    pub(crate) async fn fingerprint(&self, live: &CodexSession, model: &str) -> Option<[u8; 32]> {
        if !live.is_running()
            || !supports_environment(&self.config)
            || TitleLauncher::resolve(&self.config).as_ref() != Some(&self.launcher)
        {
            return None;
        }
        let account = live.title_account().await.ok()?;
        let (cwd, trusted) = live.title_workspace();
        route_digest(
            &self.launcher,
            self.auth_store,
            &account,
            trusted,
            cwd,
            model,
        )
    }

    pub(crate) async fn generate(
        &self,
        request: TitleRequest,
        live: &CodexSession,
    ) -> HarnessResult<String> {
        generate(&self.config, request, Some((self, live))).await
    }
}

pub(crate) async fn generate_saved(
    config: &CodexConfig,
    request: TitleRequest,
) -> HarnessResult<String> {
    if !matches!(request.binding, TitleRouteBinding::Verify(_)) {
        return Err(unavailable());
    }
    generate(config, request, None).await
}

async fn generate(
    config: &CodexConfig,
    request: TitleRequest,
    live: Option<(&TitleRoute, &CodexSession)>,
) -> HarnessResult<String> {
    let model = request
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .ok_or_else(unavailable)?;
    let workspace = request
        .workspace
        .as_ref()
        .filter(|workspace| workspace.path().is_absolute())
        .ok_or_else(unavailable)?;
    let cwd = workspace.path().to_str().ok_or_else(unavailable)?;
    if live.is_some_and(|(_, session)| session.title_workspace().0 != cwd) {
        return Err(unavailable());
    }
    if request.prompt.is_empty() || request.prompt.len() > INPUT_LIMIT {
        return Err(HarnessFailure::new(
            code::PROTOCOL,
            "Invalid Codex title input length.",
        ));
    }
    tokio::time::timeout(TITLE_TIMEOUT, async {
        let _worker = TITLE_WORKERS.acquire().await.map_err(|_| unavailable())?;
        if live.is_some_and(|(_, session)| !session.is_running()) || !supports_environment(config) {
            return Err(unavailable());
        }
        let launcher = TitleLauncher::resolve(config).ok_or_else(unavailable)?;
        let shared_home = codex_home(config).ok_or_else(unavailable)?;
        if !has_no_dotenv(&shared_home) || live.is_some_and(|(route, _)| route.launcher != launcher)
        {
            return Err(unavailable());
        }
        let mut pinned = config.clone();
        pinned.executable.clone_from(&launcher.path);
        let (probe, trusted) = workspace
            .spawn_probe(config.limits, |cwd, trusted| {
                let mut spec = app_server_spec(&pinned, cwd, trusted);
                spec.env
                    .retain(|(key, _)| key != REFRESH_TOKEN_URL_OVERRIDE);
                spec.env
                    .push((REFRESH_TOKEN_URL_OVERRIDE.into(), "file:///dev/null".into()));
                spec
            })
            .await?;
        let probe_timeout = config.request_timeout.min(PROBE_TIMEOUT);
        let (auth_store, legacy_version) = CodexSession::probe_title_config(
            probe,
            probe_timeout,
            cwd.to_owned(),
            trusted,
            &shared_home,
        )
        .await
        .map_err(|_| unavailable())?;
        if let Some((route, session)) = live
            && (auth_store != route.auth_store || trusted != session.title_workspace().1)
        {
            return Err(unavailable());
        }
        let directory = tempfile::Builder::new()
            .prefix("hoh-codex-title-")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .map_err(|error| {
                HarnessFailure::new(
                    code::IO,
                    format!("Cannot create Codex title workspace: {error}"),
                )
            })?;
        let work = directory.path().join("work");
        tokio::fs::create_dir(&work)
            .await
            .map_err(|_| unavailable())?;
        let isolated = snapshot_auth(&pinned, directory.path()).await?;
        if TitleLauncher::resolve(config).as_ref() != Some(&launcher) {
            return Err(unavailable());
        }
        let mut probe = app_server_spec(&isolated, &work, false);
        probe.args.extend(isolated_route_args(auth_store));
        probe.env_remove = CREDENTIAL_OVERRIDES
            .iter()
            .map(|name| (*name).into())
            .collect();
        let probe = Supervisor::spawn(&probe, config.limits, None).map_err(|_| unavailable())?;
        let account = CodexSession::probe_title_account(
            probe,
            probe_timeout,
            work.to_str().ok_or_else(unavailable)?.to_owned(),
            directory.path(),
        )
        .await
        .map_err(|_| unavailable())?;
        if let Some((_, session)) = live
            && session.title_account().await.map_err(|_| unavailable())? != account
        {
            return Err(unavailable());
        }
        if let TitleRouteBinding::Verify(expected) = request.binding {
            let current = route_digest(&launcher, auth_store, &account, trusted, cwd, model);
            if current != Some(expected) {
                // Journals written by Preview 2 included the app-server version in this digest.
                let legacy = legacy_version.and_then(|version| {
                    title_route_digest(&(
                        "codex-title-v2",
                        version,
                        auth_store,
                        &account,
                        trusted,
                        cwd,
                        model,
                        &launcher,
                    ))
                });
                TitleRouteBinding::Verify(expected).check(legacy)?;
            }
        }
        let schema = work.join("title-schema.json");
        tokio::fs::write(&schema, TITLE_SCHEMA)
            .await
            .map_err(|error| {
                HarnessFailure::new(
                    code::IO,
                    format!("Cannot write the Codex title schema: {error}"),
                )
            })?;
        let spec = title_spec(&isolated, &work, &schema, model, auth_store);
        if live.is_some_and(|(_, session)| !session.is_running())
            || !supports_environment(config)
            || !has_no_dotenv(&shared_home)
            || TitleLauncher::resolve(config).as_ref() != Some(&launcher)
        {
            return Err(unavailable());
        }
        one_shot(&spec, &request.prompt).await
    })
    .await
    .map_err(|_| HarnessFailure::new(code::TIMEOUT, "The Codex title request timed out."))?
}
