//! Kimi Code CLI sessions over ACP v1. Kimi owns its configuration, credentials and history.

mod api;
mod journal;
mod quota;
mod session;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use hoh_error::BoxError;
use hoh_external_harness::{
    AccessMode, ApprovalMode, AuthState, Discovery, ExecutorLimitWindow, ExternalHarness,
    ExternalHarnesses, HarnessEffort, HarnessFailure, HarnessModel, HarnessPolicy, HarnessResult,
    InteractionMode, NetworkAccess, ProcessSpec, SandboxMode, StartParams, StartResult, Started,
    VersionStatus, code,
};
use hoh_kernel::{Cfg, Context, Inject, Plugin, Service};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tokio::time::{Instant, timeout, timeout_at};

use api::Api;
use session::Peer;

const INSTALL: &str =
    "Kimi Code CLI (kimi) was not found. Install Kimi Code CLI and recheck the provider.";
const LOGIN: &str = "Run kimi login in a terminal, then recheck Kimi Code.";
const FULL_ACCESS: &str = "Choose Full access in the composer to use Kimi Code.";
const AUTH_REQUIRED: &str = "kimi-auth-required";
const CATALOG_REFRESH_FAILED: &str = "Could not refresh Kimi Code's model catalog. The last known choices are shown as stale; retry the provider check or choose Kimi Code default before starting a session.";

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Config {
    /// An absolute path or a program name on PATH. The default also checks the Kimi installer path.
    pub executable: Option<String>,
}

#[derive(Inject)]
pub struct Deps {
    harnesses: Service<ExternalHarnesses>,
}

pub struct HarnessKimiPlugin;

impl Plugin for HarnessKimiPlugin {
    const NAME: &'static str = "HarnessKimi";
    type Config = Config;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, config: Cfg<Config>) -> Result<(), BoxError> {
        let harness = KimiHarness::new(config.get().executable.as_deref().unwrap_or("kimi").into());
        deps.harnesses.register(&ctx, "kimi", Arc::new(harness))?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct KimiHarness {
    executable: PathBuf,
    journal_home: Option<PathBuf>,
    catalog: Arc<RwLock<ModelCatalog>>,
    pending_sessions: Arc<RwLock<HashMap<(String, String), String>>>,
}

#[derive(Default)]
struct ModelCatalog {
    models: Vec<HarnessModel>,
    legacy_acp: bool,
}

fn cached_models(catalog: &ModelCatalog, supports_api: bool) -> Vec<HarnessModel> {
    if catalog.models.is_empty() {
        return Vec::new();
    }
    api::with_native_default(catalog.models.clone(), catalog.legacy_acp && !supports_api)
}

impl KimiHarness {
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            journal_home: None,
            catalog: Arc::default(),
            pending_sessions: Arc::default(),
        }
    }

    /// Use a specific Kimi journal root when the caller provides an isolated native profile.
    pub fn with_journal_home(mut self, home: PathBuf) -> Self {
        self.journal_home = Some(home);
        self
    }

    fn executable(&self) -> HarnessResult<PathBuf> {
        let mut denied = false;
        let mut executable_file = |path: &Path| {
            let metadata = match path.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    denied |= error.kind() == std::io::ErrorKind::PermissionDenied;
                    return false;
                }
            };
            if !metadata.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let can_execute = metadata.permissions().mode() & 0o111 != 0;
                denied |= !can_execute;
                can_execute
            }
            #[cfg(windows)]
            {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            }
        };

        let selected = if self.executable.is_absolute() {
            executable_file(&self.executable).then(|| self.executable.clone())
        } else if self.executable.parent() == Some(Path::new("")) {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let home = std::env::var_os("HOH_WINDOW_HOME")
                .map(PathBuf::from)
                .or_else(user_home);
            let standalone = home
                .filter(|_| self.executable == Path::new("kimi"))
                .map(|home| {
                    home.join(".kimi-code/bin")
                        .join(format!("kimi{}", std::env::consts::EXE_SUFFIX))
                });
            #[cfg(windows)]
            let executable = if self.executable.extension().is_none() {
                self.executable.with_extension("exe")
            } else {
                self.executable.clone()
            };
            #[cfg(unix)]
            let executable = &self.executable;
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(executable.as_path()))
                .chain(standalone.filter(|path| path.is_absolute()))
                .find(|path| executable_file(path))
        } else {
            None
        };
        selected.ok_or_else(|| {
            if denied {
                HarnessFailure::new(
                    code::PERMISSION_DENIED,
                    "Permission denied while starting Kimi Code CLI. Check the executable's permissions.",
                )
            } else {
                HarnessFailure::new(code::NOT_INSTALLED, INSTALL)
            }
        })
    }

    fn peer(executable: &Path, cwd: &Path, cwd_identity: Option<[u64; 2]>) -> HarnessResult<Peer> {
        Peer::spawn(&ProcessSpec {
            program: executable.to_owned(),
            args: vec!["acp".into()],
            cwd: Some(cwd.to_owned()),
            cwd_identity,
            ..Default::default()
        })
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
        let mut status = VersionStatus::Unknown;
        let result: HarnessResult<()> = async {
            let cwd = probe_dir()?;
            let executable = self.executable()?;
            let mut peer = Self::peer(&executable, cwd.path(), None)?;
            let result: HarnessResult<()> = async {
                let info = peer.initialize().await?;
                found.version = info
                    .pointer("/agentInfo/version")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                check_capabilities(&info)?;
                status = VersionStatus::Supported;
                // Kimi's terminal-auth method refreshes readiness on this connection. Opening a
                // session here would also run the user's SessionStart hooks before access was chosen.
                peer.call("authenticate", json!({"methodId":"login"}))
                    .await?;
                found.auth = AuthState::Authenticated;
                Ok(())
            }
            .await;
            peer.close().await;
            result?;
            let supports_api = Api::supported(found.version.as_deref());
            if supports_api && let Ok(api) = Api::open(&executable, cwd.path()).await {
                let models = api.models().await;
                api.close().await;
                if let Ok(models) = models {
                    *self.catalog.write().await = ModelCatalog {
                        models: models.clone(),
                        legacy_acp: false,
                    };
                    found.models = models;
                    return Ok(());
                }
            }
            let cached = self.catalog.read().await;
            found.models = cached_models(&cached, supports_api);
            // Older ACP releases report models when a session opens. No separate refresh was
            // attempted on those releases. A failed web catalog still allows a native default.
            if supports_api {
                found.warning = Some(if found.models.is_empty() {
                    "Could not refresh Kimi Code's model catalog. Choose Kimi Code default or retry the provider check.".into()
                } else {
                    CATALOG_REFRESH_FAILED.into()
                });
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            found.installed = error.code != code::NOT_INSTALLED;
            if error.code == AUTH_REQUIRED {
                found.auth = AuthState::Unauthenticated;
                // Keep the last confirmed catalog visible while signed out. A login check is
                // not a model-catalog refresh, and clearing this cache makes recovery look like
                // the provider has no models at all.
                let cached = self.catalog.read().await;
                found.models = cached_models(&cached, Api::supported(found.version.as_deref()));
            }
            if error.code == code::UNSUPPORTED_VERSION {
                status = VersionStatus::Unsupported;
            }
            found.detail = Some(error.message);
        }
        (found, status)
    }

    async fn start(&self, params: StartParams, access: AccessMode) -> HarnessResult<Started> {
        ensure_policy(&params, access)?;
        let cwd = Path::new(&params.cwd);
        if !cwd.is_absolute() {
            return Err(HarnessFailure::new(
                code::IO,
                "Kimi requires an absolute working directory.",
            ));
        }
        let executable = self.executable()?;
        let mut peer = Self::peer(&executable, cwd, params.cwd_identity)?;
        let mut info = peer.initialize().await?;
        check_capabilities(&info)?;
        let version = info
            .pointer("/agentInfo/version")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut peer =
            if let Some(model) = params.model.as_deref().filter(|model| *model != "default") {
                if Api::supported(version.as_deref()) {
                    // Refresh with no ACP process alive. Besides avoiding two simultaneous CLI
                    // instances, this guarantees the catalog check finishes before native session
                    // creation and before session-start hooks can run.
                    peer.close().await;
                    self.check_selected_model(&executable, cwd, version.as_deref(), model)
                        .await?;
                    let mut peer = Self::peer(&executable, cwd, params.cwd_identity)?;
                    info = peer.initialize().await?;
                    check_capabilities(&info)?;
                    peer
                } else {
                    self.check_selected_model(&executable, cwd, version.as_deref(), model)
                        .await?;
                    peer
                }
            } else {
                peer
            };
        let images =
            info.pointer("/agentCapabilities/promptCapabilities/image") == Some(&json!(true));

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
        let restored = if let Some(resume) = resume {
            match peer.resume(resume, cwd).await {
                Ok(config) => Some((resume.to_owned(), config, true)),
                // Some CLI versions forget unconfigured sessions. An explicit retry can
                // allocate again when Kimi confirms that the unfinished session is absent.
                Err(error) if params.resume.is_none() && error.code == code::SESSION_NOT_FOUND => {
                    let mut pending = self.pending_sessions.write().await;
                    if pending.get(&recovery_key).is_some_and(|id| id == resume) {
                        pending.remove(&recovery_key);
                    }
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let (native_id, mut config, resumed) = if let Some(restored) = restored {
            restored
        } else {
            let config = peer
                .call("session/new", json!({"cwd":cwd,"mcpServers":[]}))
                .await?;
            let id = session_id(&config)?.to_owned();
            self.pending_sessions
                .write()
                .await
                .insert(recovery_key.clone(), id.clone());
            // Retain ACP's model list when the session-free API was unavailable.
            {
                let mut catalog = self.catalog.write().await;
                let legacy_acp =
                    !Api::supported(info.pointer("/agentInfo/version").and_then(Value::as_str));
                if legacy_acp || catalog.models.is_empty() {
                    *catalog = ModelCatalog {
                        models: models(&config),
                        legacy_acp,
                    };
                }
            }
            (id, config, false)
        };
        let configured: HarnessResult<Value> = async {
            if let Some(model) = params.model.as_deref().filter(|model| *model != "default") {
                config = set_config(&mut peer, &native_id, &config, "model", model).await?;
            }
            if let Some(effort) = &params.effort {
                config = set_config(&mut peer, &native_id, &config, "thinking", effort).await?;
            }
            // Set this explicitly after both new and resume, since Kimi can restore its own mode.
            peer.call(
                "session/set_mode",
                json!({"sessionId":native_id,"modeId":"auto"}),
            )
            .await?;
            Ok(config)
        }
        .await;
        let config = match configured {
            Ok(config) => config,
            Err(error) => {
                // Keep the native conversation in Kimi history and reuse its id on a retry.
                // No user-owned session data is deleted when configuration fails.
                peer.close().await;
                return Err(error);
            }
        };
        self.pending_sessions.write().await.remove(&recovery_key);
        let managed_model = option(&config, "model")
            .and_then(|option| option["currentValue"].as_str())
            .is_some_and(|id| id.starts_with("kimi-code/"));
        let account_api = (managed_model
            && Api::supported(info.pointer("/agentInfo/version").and_then(Value::as_str)))
        .then_some(executable);
        let journal_home = self.journal_home.clone().or_else(|| kimi_home(cwd));
        let journal = match journal_home {
            Some(home) => journal::Journal::find(&home, &native_id).await,
            None => None,
        };
        let (session, events) = peer.into_session(
            native_id.clone(),
            images,
            journal,
            managed_model,
            account_api,
        );
        Ok(Started {
            result: StartResult {
                native_session_id: native_id.into(),
                resumed,
            },
            session: Arc::new(session),
            events,
        })
    }

    async fn check_selected_model(
        &self,
        executable: &Path,
        cwd: &Path,
        version: Option<&str>,
        model: &str,
    ) -> HarnessResult<()> {
        let unavailable = || {
            HarnessFailure::new(
                code::HARNESS,
                format!(
                    "Kimi Code no longer lists the selected model `{model}`. Return to the model picker, choose an available replacement, then retry your saved message."
                ),
            )
        };
        if Api::supported(version) {
            let api = Api::open(executable, cwd).await.map_err(|error| {
                HarnessFailure::new(
                    code::HARNESS,
                    format!("Kimi Code's model catalog could not be refreshed ({}). Retry the provider check or choose Kimi Code default; no native session was created.", error.message),
                )
            })?;
            let models = api.models().await;
            api.close().await;
            let models = models.map_err(|error| {
                HarnessFailure::new(
                    code::HARNESS,
                    format!("Kimi Code's model catalog could not be refreshed ({}). Retry the provider check or choose Kimi Code default; no native session was created.", error.message),
                )
            })?;
            *self.catalog.write().await = ModelCatalog {
                models: models.clone(),
                legacy_acp: false,
            };
            if models.iter().any(|entry| entry.id == model) {
                return Ok(());
            }
            return Err(unavailable());
        }

        let catalog = self.catalog.read().await;
        // Older Kimi ACP releases expose model options only in `session/new`. Their discovery
        // has no fresh, session-free catalog, so keep the ACP compatibility path; the current
        // 2.7+ API path above rejects unverifiable selections before creating a session.
        if catalog.models.is_empty() {
            return Ok(());
        }
        if catalog.models.iter().any(|entry| entry.id == model) {
            Ok(())
        } else {
            Err(HarnessFailure::new(
                code::HARNESS,
                format!(
                    "Kimi Code's model catalog is not available for verification. Retry the provider check or choose Kimi Code default before sending; no native session was created. Selected model: `{model}`."
                ),
            ))
        }
    }
}

impl ExternalHarness for KimiHarness {
    fn rate_limits(&self) -> BoxFuture<'static, HarnessResult<Option<Vec<ExecutorLimitWindow>>>> {
        let executable = self.executable();
        Box::pin(async move {
            let executable = match executable {
                Ok(executable) => executable,
                Err(error) if error.code == code::NOT_INSTALLED => return Ok(None),
                Err(error) => return Err(error),
            };
            let result = read_usage(&executable, Duration::from_secs(15)).await;
            if result
                .as_ref()
                .is_err_and(|error| error.code == code::CLOSED)
            {
                let cwd = probe_dir()?;
                let mut peer = Self::peer(&executable, cwd.path(), None)?;
                let info = timeout(Duration::from_secs(5), peer.initialize()).await;
                peer.close().await;
                if let Ok(Ok(info)) = info
                    && !Api::supported(info.pointer("/agentInfo/version").and_then(Value::as_str))
                {
                    return Ok(None);
                }
            }
            result
        })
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
        self.start_with_access(params, AccessMode::Confirm)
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
        if access == AccessMode::Full {
            vec!["acp".into(), "mode=auto".into()]
        } else {
            Vec::new()
        }
    }

    fn accepts_effort(&self, effort: &str) -> bool {
        !effort.is_empty()
    }
}

fn user_home() -> Option<PathBuf> {
    #[cfg(unix)]
    return std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(windows)]
    std::env::home_dir()
}

#[cfg(test)]
mod provider_setup_tests {
    use super::*;

    #[test]
    fn signed_out_discovery_can_reuse_the_last_model_catalog() {
        let catalog = ModelCatalog {
            models: vec![HarnessModel {
                id: "kimi-code/model-a".into(),
                display_name: Some("Model A".into()),
                is_default: true,
                effort_levels: Vec::new(),
                default_effort: None,
            }],
            legacy_acp: false,
        };
        let models = cached_models(&catalog, true);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "default");
        assert!(models[0].is_default);
        assert_eq!(models[1].id, "kimi-code/model-a");
        assert!(!models[1].is_default);
    }
}

fn kimi_home(cwd: &Path) -> Option<PathBuf> {
    std::env::var_os("KIMI_CODE_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| user_home().map(|home| home.join(".kimi-code")))
}

fn probe_dir() -> HarnessResult<tempfile::TempDir> {
    tempfile::tempdir().map_err(|_| {
        HarnessFailure::new(
            code::IO,
            "Could not create a temporary Kimi probe directory.",
        )
    })
}

async fn read_usage(
    executable: &Path,
    lookup_timeout: Duration,
) -> HarnessResult<Option<Vec<ExecutorLimitWindow>>> {
    let deadline = Instant::now() + lookup_timeout;
    let cwd = probe_dir()?;
    let timed_out = |_| HarnessFailure::new(code::TIMEOUT, "Kimi Code usage lookup timed out.");
    let api = timeout_at(deadline, Api::open(executable, cwd.path()))
        .await
        .map_err(timed_out)??;
    let result = timeout_at(deadline, api.usage()).await.map_err(timed_out);
    tokio::spawn(async move {
        api.close().await;
        drop(cwd);
    });
    result?
}

fn ensure_policy(params: &StartParams, access: AccessMode) -> HarnessResult<()> {
    let failure = |message| HarnessFailure::new(code::POLICY_UNAVAILABLE, message);
    if access != AccessMode::Full {
        return Err(failure(FULL_ACCESS));
    }
    if params.policy.sandbox != SandboxMode::FullAccess
        || params.policy.network != NetworkAccess::Allowed
        || params.policy.approval == ApprovalMode::Never
    {
        return Err(failure(
            "Kimi Code cannot enforce a filesystem or network sandbox.",
        ));
    }
    if params.interaction_mode != InteractionMode::Default {
        return Err(failure("Kimi Code does not support Plan mode in HoH."));
    }
    Ok(())
}

fn check_capabilities(info: &Value) -> HarnessResult<()> {
    let capabilities = &info["agentCapabilities"]["sessionCapabilities"];
    if info["protocolVersion"] != 1 || !capabilities["resume"].is_object() {
        return Err(HarnessFailure::new(
            code::UNSUPPORTED_VERSION,
            "Update Kimi Code CLI to a release with ACP v1 session resume support.",
        ));
    }
    Ok(())
}

fn session_id(result: &Value) -> HarnessResult<&str> {
    result["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            HarnessFailure::new(code::PROTOCOL, "Kimi Code did not return a session ID.")
        })
}

fn option<'a>(config: &'a Value, id: &str) -> Option<&'a Value> {
    config["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["id"] == id)
}

async fn set_config(
    peer: &mut Peer,
    native_id: &str,
    config: &Value,
    id: &str,
    value: &str,
) -> HarnessResult<Value> {
    let setting = option(config, id);
    if setting.is_some_and(|setting| setting["currentValue"] == value) {
        return Ok(config.clone());
    }
    if !setting
        .and_then(|setting| setting["options"].as_array())
        .is_some_and(|options| options.iter().any(|option| option["value"] == value))
    {
        return Err(HarnessFailure::new(
            code::HARNESS,
            format!("Kimi Code does not offer the selected {id} option."),
        ));
    }
    peer.call(
        "session/set_config_option",
        json!({"sessionId":native_id,"configId":id,"value":value}),
    )
    .await
}

fn models(config: &Value) -> Vec<HarnessModel> {
    let Some(model) = option(config, "model") else {
        return Vec::new();
    };
    let thinking = option(config, "thinking");
    model["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry["value"].as_str().filter(|id| !id.is_empty())?;
            let is_default = model["currentValue"] == id;
            // ACP's thinking options describe only the currently selected model.
            let thinking = thinking.filter(|_| is_default);
            let effort_levels = thinking
                .and_then(|setting| setting["options"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    Some(HarnessEffort {
                        id: entry["value"].as_str()?.to_owned(),
                        description: entry["description"].as_str().map(str::to_owned),
                    })
                })
                .collect();
            Some(HarnessModel {
                id: id.to_owned(),
                display_name: entry["name"].as_str().map(str::to_owned),
                is_default,
                effort_levels,
                default_effort: thinking
                    .and_then(|setting| setting["currentValue"].as_str())
                    .map(str::to_owned),
            })
        })
        .collect()
}
