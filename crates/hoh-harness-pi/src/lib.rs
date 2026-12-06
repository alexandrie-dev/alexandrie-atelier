//! The locally installed Pi Agent over its native JSONL RPC protocol.

mod session;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use hoh_error::BoxError;
use hoh_external_harness::{
    AccessMode, ApprovalMode, AuthState, Discovery, ExternalHarness, ExternalHarnesses,
    HarnessCommand, HarnessCommands, HarnessEffort, HarnessFailure, HarnessModel, HarnessPolicy,
    HarnessResult, InteractionMode, NetworkAccess, ProcessSpec, SandboxMode, StartParams,
    StartResult, Started, VersionStatus, code,
};
use hoh_kernel::{Cfg, Context, Inject, Plugin, Service};
use hoh_loader::ProfileContextKey;
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;

use session::PiSession;

#[cfg(unix)]
mod unix;

const TIMEOUT: Duration = Duration::from_secs(20);
// Older Pi releases rescan partial JSONL frames and can stall on large image prompts.
const MIN_VERSION: Version = Version::new(1, 6, 1);
const INSTALL: &str = "Pi CLI (pi) was not found on PATH. Install @earendil-works/pi-coding-agent.";
const FULL_ACCESS: &str = "Pi Agent requires Full access. Choose Full access in the composer.";
const EFFORTS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Config {
    pub executable: Option<String>,
}

#[derive(Inject)]
pub struct Deps {
    harnesses: Service<ExternalHarnesses>,
}

pub struct HarnessPiPlugin;

impl Plugin for HarnessPiPlugin {
    const NAME: &'static str = "HarnessPi";
    type Config = Config;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, config: Cfg<Config>) -> Result<(), BoxError> {
        let config = config.get();
        let executable = config.executable.as_deref().unwrap_or("pi");
        let session_dir = ctx
            .get::<ProfileContextKey>()
            .ok_or("Pi requires an active HoH profile")?
            .dir
            .join("pi-sessions");
        deps.harnesses.register(
            &ctx,
            "pi",
            Arc::new(PiHarness::new(executable.into(), session_dir)),
        )?;
        Ok(())
    }
}

#[cfg(windows)]
fn windows_launcher(executable: &Path, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let candidate = |file: &Path| {
        file.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("cmd"))
            && file.is_file()
    };
    if executable.is_absolute() {
        return candidate(executable).then(|| executable.to_owned());
    }
    if executable.parent() != Some(Path::new("")) || executable.as_os_str().is_empty() {
        return None;
    }
    let names = match executable.extension() {
        Some(_) => vec![executable.to_owned()],
        None => ["exe", "cmd"]
            .map(|ext| executable.with_extension(ext))
            .to_vec(),
    };
    // npm installs a .cmd shim. Use Rust's Windows command handling with the full
    // path rather than looking for shims in the active project directory.
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|file| candidate(file))
}

#[cfg(all(test, windows))]
#[test]
fn windows_launcher_finds_npm_and_native_entrypoints_only_on_absolute_paths() {
    let dir = tempfile::tempdir().unwrap();
    let shim = dir.path().join("pi.cmd");
    let native = dir.path().join("pi.exe");
    std::fs::write(&shim, b"fixture").unwrap();
    let path = std::env::join_paths([Path::new("relative"), dir.path()]).unwrap();

    assert_eq!(windows_launcher(Path::new("pi"), &path), Some(shim));
    assert_eq!(windows_launcher(Path::new(r"relative\pi"), &path), None);

    std::fs::write(&native, b"fixture").unwrap();
    assert_eq!(windows_launcher(Path::new("pi"), &path), Some(native));
}

#[derive(Clone)]
pub struct PiHarness {
    executable: PathBuf,
    session_dir: PathBuf,
    pending_sessions: Arc<RwLock<HashMap<(String, String), String>>>,
}

impl PiHarness {
    pub fn new(executable: PathBuf, session_dir: PathBuf) -> Self {
        Self {
            executable,
            session_dir,
            pending_sessions: Arc::default(),
        }
    }

    async fn version(spec: &mut ProcessSpec) -> HarnessResult<Version> {
        tokio::time::timeout(TIMEOUT, async {
            let result = Self::read_version(spec).await;
            #[cfg(unix)]
            if result
                .as_ref()
                .is_err_and(|error| error.code == code::HARNESS)
                && unix::prepare_node_retry(spec)
            {
                return Self::read_version(spec).await;
            }
            result
        })
        .await
        .map_err(|_| HarnessFailure::new(code::TIMEOUT, "Pi CLI did not answer --version."))?
    }

    async fn read_version(spec: &ProcessSpec) -> HarnessResult<Version> {
        let mut command = tokio::process::Command::new(&spec.program);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
            .arg("--version")
            .envs(spec.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for (name, _) in std::env::vars_os() {
            if hoh_external_harness::supervisor::is_telegram_env(&name.to_string_lossy()) {
                command.env_remove(name);
            }
        }
        let output = command.output().await.map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => HarnessFailure::new(code::NOT_INSTALLED, INSTALL),
            std::io::ErrorKind::PermissionDenied => HarnessFailure::new(
                code::PERMISSION_DENIED,
                "Permission denied while starting Pi CLI. Check the executable's permissions.",
            ),
            _ => HarnessFailure::new(code::IO, format!("Could not start Pi CLI: {error}")),
        })?;
        if !output.status.success() {
            return Err(HarnessFailure::new(
                code::HARNESS,
                "Pi CLI failed to run. Check that Node.js 22.19 or newer is available on PATH.",
            ));
        }
        let output = String::from_utf8_lossy(&output.stdout);
        let version = output.trim();
        Version::parse(version.strip_prefix('v').unwrap_or(version)).map_err(|_| {
            HarnessFailure::new(code::PROTOCOL, "Pi CLI did not report a version number.")
        })
    }

    fn spec(&self, cwd: &Path) -> HarnessResult<ProcessSpec> {
        let (program, env) = self.launch()?;
        Ok(ProcessSpec {
            program,
            env,
            args: [
                "--mode",
                "rpc",
                "--no-approve",
                "--no-extensions",
                "--no-mcp",
                "--offline",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            cwd: Some(cwd.to_owned()),
            // Pi otherwise reads sessionDir from the project before checking folder trust.
            ..Default::default()
        })
    }

    fn launch(&self) -> HarnessResult<(PathBuf, Vec<(String, String)>)> {
        #[cfg(unix)]
        {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let agent_dir = unix::configured_dir("PI_CODING_AGENT_DIR", ".pi/agent");
            let nvm_dir = unix::configured_dir("NVM_DIR", ".nvm");
            let (program, path) = unix::launch(
                &self.executable,
                &path,
                agent_dir.as_deref(),
                nvm_dir.as_deref(),
            );
            Ok((program, vec![("PATH".into(), path)]))
        }
        #[cfg(windows)]
        {
            let path = std::env::var_os("PATH").unwrap_or_default();
            windows_launcher(&self.executable, &path)
                .map(|program| (program, Vec::new()))
                .ok_or_else(|| HarnessFailure::new(code::NOT_INSTALLED, INSTALL))
        }
        #[cfg(not(any(unix, windows)))]
        Ok((self.executable.clone(), Vec::new()))
    }

    async fn workspace_commands(&self, cwd: &Path) -> HarnessResult<HarnessCommands> {
        let mut spec = self.spec(cwd)?;
        check_version(&Self::version(&mut spec).await?)?;
        // Keep the probe in the requested checkout so Pi discovers workspace templates.
        // The base spec disables extensions and MCP. The probe uses no session or tools.
        spec.args
            .extend(["--no-session", "--no-tools"].map(str::to_owned));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = tokio::fs::symlink_metadata(cwd).await.map_err(|_| {
                HarnessFailure::new(code::IO, "The workspace folder is unavailable.")
            })?;
            spec.cwd_identity = Some([metadata.dev(), metadata.ino()]);
        }
        let (session, _events) = PiSession::spawn(&spec)?;
        let result = session.call(json!({ "type": "get_commands" })).await?;
        pi_commands_from(result)
    }

    async fn models(mut spec: ProcessSpec) -> HarnessResult<Vec<HarnessModel>> {
        spec.args.extend(
            [
                "--no-session",
                "--no-tools",
                "--no-skills",
                "--no-prompt-templates",
            ]
            .map(str::to_owned),
        );
        let (session, _events) = PiSession::spawn(&spec)?;
        let state = session.call(json!({"type":"get_state"})).await?;
        session_id(&state)?;
        let active_model = &state["model"];
        let selected = model_id(active_model);
        let catalog = match session.call(json!({"type":"get_available_models"})).await {
            Ok(mut data) => match data.get_mut("models").map(Value::take) {
                Some(Value::Array(models))
                    if models.is_empty()
                        || models.iter().any(|model| model_id(model).is_some()) =>
                {
                    Ok(models)
                }
                _ => Err(HarnessFailure::new(
                    code::PROTOCOL,
                    "Pi did not return a model catalog.",
                )),
            },
            Err(error) if error.code == code::HARNESS => Err(error),
            Err(error) => return Err(error),
        };
        let (models, use_native_default) = match catalog {
            Ok(models) => (models, false),
            Err(_) if selected.is_some() => (vec![active_model.clone()], true),
            Err(error) => return Err(error),
        };
        let active_efforts = if selected.is_none() {
            Vec::new()
        } else if let Some(levels) = model_efforts(active_model) {
            levels
        } else {
            // Some installations only report levels through the optional active-model command.
            let thinking = session
                .call(json!({"type":"get_available_thinking_levels"}))
                .await
                .ok();
            thinking
                .as_ref()
                .and_then(|data| data["levels"].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(|level| EFFORTS.iter().copied().find(|&effort| effort == level))
                .collect()
        };
        Ok(models
            .iter()
            .filter_map(|model| {
                let id = model_id(model)?;
                let is_default = selected.as_ref() == Some(&id);
                let levels = if is_default {
                    active_efforts.clone()
                } else {
                    model_efforts(model).unwrap_or_default()
                };
                Some(HarnessModel {
                    id: if use_native_default {
                        "default".into()
                    } else {
                        id
                    },
                    display_name: if use_native_default {
                        Some("Pi default".into())
                    } else {
                        model["name"].as_str().map(str::to_owned)
                    },
                    is_default,
                    default_effort: state["thinkingLevel"]
                        .as_str()
                        .filter(|level| is_default && levels.contains(level))
                        .map(str::to_owned),
                    effort_levels: levels
                        .into_iter()
                        .map(|level| HarnessEffort {
                            id: level.to_owned(),
                            description: None,
                        })
                        .collect(),
                })
            })
            .collect())
    }

    async fn discovery(&self) -> (Discovery, VersionStatus) {
        let mut found = Discovery {
            models_complete: None,
            warning: None,
            installed: true,
            version: None,
            auth: AuthState::Unknown,
            models: Vec::new(),
            detail: None,
            supported_access_modes: Some(vec![AccessMode::Full]),
            supports_plan_mode: None,
            failure: None,
        };
        let mut spec = match self.spec(&std::env::temp_dir()) {
            Ok(spec) => spec,
            Err(error) => {
                found.installed = false;
                found.detail = Some(error.message);
                return (found, VersionStatus::Unknown);
            }
        };
        let version = match Self::version(&mut spec).await {
            Ok(version) => version,
            Err(error) => {
                found.installed = error.code != code::NOT_INSTALLED;
                found.detail = Some(error.message);
                return (found, VersionStatus::Unknown);
            }
        };
        found.version = Some(version.to_string());
        if let Err(error) = check_version(&version) {
            found.detail = Some(error.message);
            return (found, VersionStatus::Unsupported);
        }
        match Self::models(spec).await {
            Ok(models) if models.is_empty() => {
                found.detail = Some(
                    "Pi has no available models. Open Settings → Providers → Pi Agent to configure a provider."
                        .into(),
                );
            }
            Ok(models) => found.models = models,
            Err(error) => found.detail = Some(error.message),
        }
        (found, VersionStatus::Supported)
    }

    async fn start(&self, params: StartParams, access: AccessMode) -> HarnessResult<Started> {
        ensure_policy(&params, access)?;
        let mut spec = self.spec(Path::new(&params.cwd))?;
        check_version(&Self::version(&mut spec).await?)?;
        let selected_model = params
            .model
            .as_deref()
            .filter(|model| *model != "default")
            .map(parse_model_selection)
            .transpose()?;
        if let Some(model) = params.model.as_deref().filter(|model| *model != "default") {
            let mut probe = spec.clone();
            probe.cwd = Some(std::env::temp_dir());
            let available = Self::models(probe).await.map_err(|_| {
                HarnessFailure::new(
                    code::HARNESS,
                    "Pi's model catalog could not be refreshed. Retry the provider check or return to the model picker; no Pi session was created.",
                )
            })?;
            if !available.iter().any(|entry| entry.id == model) {
                return Err(HarnessFailure::new(
                    code::HARNESS,
                    format!(
                        "Pi no longer lists the selected model `{model}`. Return to the model picker, choose an available replacement, then retry your saved message; no Pi session was created."
                    ),
                ));
            }
        }
        let mut directories = tokio::fs::DirBuilder::new();
        directories.recursive(true);
        #[cfg(unix)]
        directories.mode(0o700);
        directories
            .create(&self.session_dir)
            .await
            .map_err(|error| {
                HarnessFailure::new(
                    code::IO,
                    format!("Could not prepare the Pi session directory: {error}"),
                )
            })?;
        spec.cwd_identity = params.cwd_identity;
        let session_dir = self.session_dir.to_str().ok_or_else(|| {
            HarnessFailure::new(code::IO, "The Pi session directory is not a UTF-8 path.")
        })?;
        spec.args
            .extend(["--session-dir".to_owned(), session_dir.to_owned()]);
        let recovery_key = (params.session_id.clone(), params.cwd.clone());
        let pending = self
            .pending_sessions
            .read()
            .await
            .get(&recovery_key)
            .cloned();
        let resume = params
            .resume
            .as_ref()
            .map(|id| id.as_str())
            .or(pending.as_deref());
        if let Some(id) = resume {
            if !valid_session_id(id) {
                return Err(missing_session());
            }
            spec.args.extend(["--session-id".to_owned(), id.to_owned()]);
        }
        let (session, events) = PiSession::spawn(&spec)?;
        let state = session.call(json!({"type":"get_state"})).await?;
        let native_id = session_id(&state)?;
        if let Some(resume) = resume
            && native_id != resume
        {
            return Err(missing_session());
        }
        if params.resume.is_some() {
            let message_count = state["messageCount"].as_u64().ok_or_else(|| {
                HarnessFailure::new(code::PROTOCOL, "Pi did not return a valid message count.")
            })?;
            if message_count == 0 {
                return Err(missing_session());
            }
        } else {
            // A setup failure after get_state can leave a newly allocated native session behind.
            // Retain its identity so an explicit retry can finish setting it up.
            self.pending_sessions
                .write()
                .await
                .insert(recovery_key.clone(), native_id.to_owned());
        }
        if let Some((provider, model_id)) = selected_model {
            session
                .call(json!({"type":"set_model","provider":provider,"modelId":model_id}))
                .await?;
        }
        if let Some(effort) = params.effort {
            let levels = session
                .call(json!({"type":"get_available_thinking_levels"}))
                .await?;
            let supported = levels["levels"].as_array().is_some_and(|levels| {
                levels
                    .iter()
                    .any(|level| level.as_str() == Some(effort.as_str()))
            });
            if supported {
                session
                    .call(json!({"type":"set_thinking_level","level":effort}))
                    .await?;
            }
        }
        self.pending_sessions.write().await.remove(&recovery_key);
        Ok(Started {
            result: StartResult {
                native_session_id: native_id.to_owned().into(),
                resumed: resume.is_some(),
            },
            session: Arc::new(session),
            events,
        })
    }
}

fn pi_commands_from(result: Value) -> HarnessResult<HarnessCommands> {
    let items = result["commands"].as_array().ok_or_else(|| {
        HarnessFailure::new(code::PROTOCOL, "Pi did not return a command catalog.")
    })?;
    let mut found = HarnessCommands::default();
    let mut names = HashSet::new();
    for value in items {
        let Some(name) = value["name"].as_str().map(str::trim) else {
            continue;
        };
        let is_skill = match value["source"].as_str() {
            Some("skill") => true,
            Some("prompt") => false,
            // The chat process also disables extensions.
            _ => continue,
        };
        let name = if is_skill {
            name.strip_prefix("skill:").unwrap_or(name)
        } else {
            name
        };
        if name.is_empty()
            || name.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            || !names.insert((name, is_skill))
        {
            continue;
        }
        let source_file = if is_skill {
            value["sourceInfo"]["path"]
                .as_str()
                .or_else(|| value["path"].as_str())
                .map(PathBuf::from)
        } else {
            None
        };
        let command = HarnessCommand {
            name: name.to_owned(),
            description: value["description"]
                .as_str()
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_owned),
            argument_hint: None,
            source_file,
        };
        if is_skill {
            found.skills.push(command);
        } else {
            found.commands.push(command);
        }
    }
    Ok(found)
}

impl ExternalHarness for PiHarness {
    fn commands(&self, cwd: PathBuf) -> BoxFuture<'static, HarnessResult<HarnessCommands>> {
        let harness = self.clone();
        Box::pin(async move { harness.workspace_commands(&cwd).await })
    }

    fn discover(&self) -> BoxFuture<'static, HarnessResult<Discovery>> {
        let harness = self.clone();
        Box::pin(async move { Ok(harness.discovery().await.0) })
    }

    fn discover_with_status(
        &self,
    ) -> BoxFuture<'static, HarnessResult<(Discovery, VersionStatus)>> {
        let harness = self.clone();
        Box::pin(async move { Ok(harness.discovery().await) })
    }

    fn start_or_resume(&self, params: StartParams) -> BoxFuture<'static, HarnessResult<Started>> {
        self.start_with_access(params, hoh_external_harness::DEFAULT_ACCESS)
    }

    fn start_with_access(
        &self,
        params: StartParams,
        access: AccessMode,
    ) -> BoxFuture<'static, HarnessResult<Started>> {
        let harness = self.clone();
        Box::pin(async move { harness.start(params, access).await })
    }

    fn launch_flags(&self, _policy: &HarnessPolicy, access: AccessMode) -> Vec<String> {
        if access != AccessMode::Full {
            return Vec::new();
        }
        vec![
            "--no-approve".into(),
            "--no-extensions".into(),
            "--no-mcp".into(),
        ]
    }

    fn effort_levels(&self) -> &'static [&'static str] {
        EFFORTS
    }

    fn stop_ends_process(&self) -> bool {
        true
    }
}

fn ensure_policy(params: &StartParams, access: AccessMode) -> HarnessResult<()> {
    if params.interaction_mode == InteractionMode::Plan {
        return Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "Pi Agent does not support Plan mode in HoH.",
        ));
    }
    if access != AccessMode::Full {
        return Err(HarnessFailure::new(code::POLICY_UNAVAILABLE, FULL_ACCESS));
    }
    if params.policy.sandbox != SandboxMode::FullAccess
        || params.policy.network != NetworkAccess::Allowed
        || params.policy.approval == ApprovalMode::Never
    {
        return Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "Pi Agent cannot enforce a filesystem or network sandbox.",
        ));
    }
    Ok(())
}

fn model_id(model: &Value) -> Option<String> {
    let provider = model["provider"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('/'))?;
    let id = model["id"].as_str().filter(|s| !s.is_empty())?;
    Some(format!("{provider}/{id}"))
}

fn parse_model_selection(model: &str) -> HarnessResult<(&str, &str)> {
    let Some((provider, id)) = model.split_once('/') else {
        return Err(HarnessFailure::new(
            code::HARNESS,
            "This Pi model selection is invalid. Return to the model picker, choose an available model, and retry your saved message.",
        ));
    };
    if provider.is_empty() || provider.contains('/') || id.is_empty() {
        return Err(HarnessFailure::new(
            code::HARNESS,
            "This Pi model selection is invalid. Return to the model picker, choose an available model, and retry your saved message.",
        ));
    }
    Ok((provider, id))
}

fn model_efforts(model: &Value) -> Option<Vec<&'static str>> {
    if !model["reasoning"].as_bool()? {
        return Some(vec!["off"]);
    }
    let map = &model["thinkingLevelMap"];
    Some(
        EFFORTS
            .iter()
            .copied()
            .filter(|&level| match map.get(level) {
                Some(Value::Null) => false,
                Some(_) => true,
                None => !matches!(level, "xhigh" | "max"),
            })
            .collect(),
    )
}

fn check_version(version: &Version) -> HarnessResult<()> {
    if *version < MIN_VERSION {
        return Err(HarnessFailure::new(
            code::UNSUPPORTED_VERSION,
            format!("Atelier requires Pi CLI {MIN_VERSION} or newer."),
        ));
    }
    Ok(())
}

fn session_id(state: &Value) -> HarnessResult<&str> {
    state["sessionId"]
        .as_str()
        .filter(|id| valid_session_id(id))
        .ok_or_else(|| HarnessFailure::new(code::PROTOCOL, "Pi did not return a valid session ID."))
}

fn valid_session_id(id: &str) -> bool {
    // Pi generates UUIDs for new sessions; accept only that form before passing one back as argv.
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn missing_session() -> HarnessFailure {
    HarnessFailure::new(
        code::SESSION_NOT_FOUND,
        "Pi could not find the previous session in this folder.",
    )
}
