//! One supervised `codex app-server` process and its newline-delimited JSON-RPC lifecycle.

use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
#[cfg(unix)]
use hoh_external_harness::TitleRequest;
use hoh_external_harness::{
    AccessMode, ApprovalDecision, EndReason, FileChange, FileChangeKind, Frame, HarnessAction,
    HarnessEvent, HarnessFailure, HarnessGoal, HarnessQuestion, HarnessResponse, HarnessSession,
    InteractionMode, ItemOutcome, PromptParams, QuestionOption, RespondParams, Supervisor, code,
    visuals,
};
use serde_json::{Map, Value, json};
use tokio::sync::{OnceCell, mpsc, oneshot};

#[cfg(unix)]
use crate::harness::CodexConfig;
use crate::permissions::{ModeSettings, Requirements, permission_override_failure};
#[cfg(unix)]
use crate::title::{self, TitleLauncher, TitleRoute};

mod goal;
mod history;
mod subagents;
use goal::{GoalState, PendingGoalObservation};

const METHOD_NOT_FOUND: &str = "method-not-found";
const PIPE_CLOSE_GRACE: Duration = Duration::from_millis(500);
const PROMPT_SUGGESTION: &str = "Predict the next message the user will send in this conversation. Reply with only that message, written as the user would type it, in under 20 words. Do not use tools. If there is no clear next step, reply with nothing.";

/// Explicit per-process trust masks previously trusted parent entries for an untrusted folder.
pub(crate) fn project_trust(cwd: &std::path::Path, trusted: bool) -> Map<String, Value> {
    let mut projects = Map::new();
    for ancestor in cwd.ancestors() {
        let git_root = ancestor.join(".git").exists();
        if !trusted || ancestor == cwd || git_root {
            projects.insert(
                ancestor.to_string_lossy().into_owned(),
                json!({"trust_level": if trusted { "trusted" } else { "untrusted" }}),
            );
        }
        if trusted && git_root {
            break;
        }
    }
    projects
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn parent_item_id(value: &Value) -> Option<String> {
    string(value, "parentItemId").or_else(|| string(value, "parent_item_id"))
}

fn event_parent_item_id(params: &Value) -> Option<String> {
    parent_item_id(params).or_else(|| params.get("item").and_then(parent_item_id))
}

fn rpc_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| "null".to_owned())
}

fn is_typed_request_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(number) => number.as_i64().is_some(),
        _ => false,
    }
}

fn native_turn_of(params: &Value) -> Option<String> {
    string(params, "turnId").or_else(|| {
        params
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

fn current_thread_context(state: &State, params: &Value) -> Result<RequestContext, String> {
    let thread_id = string(params, "threadId")
        .ok_or_else(|| "Codex turn-scoped message has no threadId".to_owned())?;
    if thread_id != state.thread_id {
        return Err("Codex turn-scoped message belongs to another thread".to_owned());
    }
    owned_native_context(state)
}

fn owned_native_context(state: &State) -> Result<RequestContext, String> {
    if state.closed {
        return Err("Codex sent a turn-scoped message after the session closed".to_owned());
    }
    let hoh_turn = state
        .hoh_turn
        .clone()
        .filter(|_| state.turn_opened)
        .ok_or_else(|| "Codex sent a turn-scoped message without an active HoH turn".to_owned())?;
    let native_turn = state.native_turn.clone().ok_or_else(|| {
        "Codex sent a turn-scoped message before the native turn opened".to_owned()
    })?;
    Ok(RequestContext {
        thread_id: state.thread_id.clone(),
        native_turn,
        hoh_turn,
    })
}

fn active_context(state: &State, params: &Value) -> Result<RequestContext, String> {
    let context = current_thread_context(state, params)?;
    let message_turn = native_turn_of(params)
        .ok_or_else(|| "Codex turn-scoped message has no turnId".to_owned())?;
    if message_turn != context.native_turn {
        return Err("Codex turn-scoped message belongs to another turn".to_owned());
    }
    Ok(context)
}

fn elicitation_context(state: &State, params: &Value) -> Result<Option<RequestContext>, String> {
    if state.closed {
        return Err("Codex sent an MCP elicitation after the session closed".to_owned());
    }
    let thread_id = string(params, "threadId")
        .ok_or_else(|| "Codex MCP elicitation has no threadId".to_owned())?;
    if thread_id != state.thread_id {
        return Err("Codex MCP elicitation belongs to another thread".to_owned());
    }
    let Some(turn_id) = params.get("turnId") else {
        return if state.turn_opened && state.hoh_turn.is_some() && state.native_turn.is_some() {
            current_thread_context(state, params).map(Some)
        } else {
            Ok(None)
        };
    };
    if turn_id.is_null() {
        return if state.turn_opened && state.hoh_turn.is_some() && state.native_turn.is_some() {
            current_thread_context(state, params).map(Some)
        } else {
            Ok(None)
        };
    }
    let Some(message_turn) = turn_id.as_str() else {
        return Err("Codex MCP elicitation has an invalid turnId".to_owned());
    };
    let context = current_thread_context(state, params)?;
    if message_turn != context.native_turn {
        return Err("Codex MCP elicitation belongs to another turn".to_owned());
    }
    Ok(Some(context))
}

fn context_is_current(state: &State, context: &RequestContext) -> bool {
    !state.closed
        && state.turn_opened
        && state.thread_id == context.thread_id
        && state.native_turn.as_deref() == Some(context.native_turn.as_str())
        && state.hoh_turn.as_deref() == Some(context.hoh_turn.as_str())
}

// Only server requests can use a verified child's turn. Parent notifications, steering and
// interrupts must always pass the stricter root-only checks above.
fn server_request_context(
    state: &State,
    method: &str,
    params: &Value,
) -> Result<Option<RequestContext>, String> {
    let mcp = method == "mcpServer/elicitation/request";
    let Some(thread) = params["threadId"]
        .as_str()
        .filter(|id| state.subagents.knows(id))
    else {
        return if mcp {
            elicitation_context(state, params)
        } else {
            active_context(state, params).map(Some)
        };
    };
    let Some(turn) = state
        .subagents
        .active_turn(thread, state.native_turn.as_deref())
    else {
        return Ok(None);
    };
    if !(mcp && params["turnId"].is_null()) && native_turn_of(params).as_deref() != Some(turn) {
        return Err("Codex subagent request belongs to another turn".to_owned());
    }
    let Ok(parent) = owned_native_context(state) else {
        return Ok(None);
    };
    Ok(Some(RequestContext {
        thread_id: thread.to_owned(),
        native_turn: turn.to_owned(),
        hoh_turn: parent.hoh_turn,
    }))
}

fn request_is_current(state: &State, context: &RequestContext) -> bool {
    if context.thread_id == state.thread_id {
        return context_is_current(state, context);
    }
    !state.closed
        && state.turn_opened
        && state.hoh_turn.as_ref() == Some(&context.hoh_turn)
        && state
            .subagents
            .active_turn(&context.thread_id, state.native_turn.as_deref())
            == Some(context.native_turn.as_str())
}

struct HostReply {
    sender: oneshot::Sender<Result<Value, HarnessFailure>>,
    goal: Option<PendingGoalObservation>,
    steer: bool,
}

#[derive(Clone)]
enum ServerRequestKind {
    CommandOrFile { session_reply: Option<&'static str> },
    Permissions { requested: Value },
    Question { ids: Vec<String> },
    SecretFile,
    Delegation,
    McpElicitation,
}

impl ServerRequestKind {
    fn offers_session_approval(&self) -> bool {
        matches!(
            self,
            Self::CommandOrFile {
                session_reply: Some(_)
            } | Self::Permissions { .. }
        )
    }
}

#[derive(Clone)]
struct ServerRequest {
    id: Value,
    method: &'static str,
    kind: ServerRequestKind,
    context: RequestContext,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RequestContext {
    thread_id: String,
    native_turn: String,
    hoh_turn: String,
}

struct PromptSample {
    context: RequestContext,
    answer: OnceCell<Option<String>>,
}

impl PromptSample {
    fn is_current(&self, state: &State) -> bool {
        !state.closed
            && state.hoh_turn.is_none()
            && state.thread_id == self.context.thread_id
            && state
                .prompt_sample
                .as_deref()
                .is_some_and(|current| std::ptr::eq(current, self))
    }
}

#[derive(Clone)]
struct BackgroundCommand {
    hoh_turn: String,
    parent_item_id: Option<String>,
}

#[derive(Default)]
struct State {
    host: HashMap<u64, HostReply>,
    server: HashMap<String, ServerRequest>,
    // Codex remembers individual commands and paths. Like T3, also remember
    // the action kind per native thread, including separate subagent threads.
    // Changing access mode or restarting creates a fresh session.
    session_approvals: HashSet<(String, &'static str)>,
    /// Native ids accepted during this app-server process, including requests the human already
    /// answered. `serverRequest/resolved` has no turn id, so reuse across turns is ambiguous and
    /// must fail closed rather than letting a late notification resolve a newer request.
    server_seen: HashMap<String, RequestContext>,
    /// Requests cancelled outside a turn also reserve their id and originating thread.
    server_standalone_seen: HashMap<String, String>,
    goal_interrupted_turns: HashSet<RequestContext>,
    items: HashMap<String, HarnessAction>,
    /// Only commands still running at turn end, keyed by (native turn, item).
    background_commands: HashMap<(String, String), BackgroundCommand>,
    /// Parent tool call carried by a nested item. Later output, approvals and completion often
    /// name only the item id, so retain the relationship for the whole item lifecycle.
    item_parents: HashMap<String, String>,
    items_seen: HashSet<String>,
    subagents: subagents::Subagents,
    hoh_session_id: String,
    thread_id: String,
    managed_delegation: bool,
    visual_tools: bool,
    hoh_turn: Option<String>,
    native_turn: Option<String>,
    turn_opened: bool,
    last_opened_hoh_turn: Option<String>,
    prompt_sample: Option<Arc<PromptSample>>,
    prompt_sample_unsupported: bool,
    /// Stop may arrive while `turn/start` is still in flight. Remember it until the canonical
    /// `turn/started` notification opens the native turn; its result alone is too early to stop.
    interrupt_requested: bool,
    interrupt_sent: bool,
    goal: GoalState,
    closed: bool,
}

impl State {
    fn finish_turn_items(&mut self) {
        let turn = self.native_turn.take();
        for (id, action) in self.items.drain() {
            if let (Some(native), Some(hoh), HarnessAction::Command { .. }) =
                (&turn, &self.hoh_turn, action)
            {
                let owner = BackgroundCommand {
                    hoh_turn: hoh.clone(),
                    parent_item_id: self.item_parents.remove(&id),
                };
                self.background_commands.insert((native.clone(), id), owner);
            }
        }
        self.item_parents.clear();
        self.items_seen.clear();
    }
}

fn own_turn(state: &mut State, turn_id: &str) -> Result<(), HarnessFailure> {
    if state.closed {
        return Err(HarnessFailure::new(
            code::CLOSED,
            "Codex app-server is closed",
        ));
    }
    if state.goal.suspending {
        return Err(HarnessFailure::new(
            code::CLOSED,
            "Codex app-server is suspending the current run",
        ));
    }
    if state.hoh_turn.is_some() {
        return Err(HarnessFailure::new(
            code::PROTOCOL,
            "Codex already has a running turn",
        ));
    }
    state.hoh_turn = Some(turn_id.to_owned());
    state.native_turn = None;
    state.turn_opened = false;
    state.last_opened_hoh_turn = None;
    state.prompt_sample = None;
    state.interrupt_requested = false;
    state.interrupt_sent = false;
    state.goal.activation_error = None;
    state.items.clear();
    state.item_parents.clear();
    state.items_seen.clear();
    Ok(())
}

fn take_pending_interrupt(state: &mut State) -> Option<RequestContext> {
    if state.closed
        || !state.turn_opened
        || !state.interrupt_requested
        || state.interrupt_sent
        || state.goal.suspending
    {
        return None;
    }
    let native_turn = state.native_turn.clone()?;
    let hoh_turn = state.hoh_turn.clone()?;
    state.interrupt_sent = true;
    Some(RequestContext {
        thread_id: state.thread_id.clone(),
        native_turn,
        hoh_turn,
    })
}

struct Inner {
    supervisor: Arc<Supervisor>,
    events: Mutex<Option<mpsc::Sender<HarnessEvent>>>,
    state: Mutex<State>,
    next_request: AtomicU64,
    request_timeout: Duration,
    terminated: AtomicBool,
    mode: OnceLock<ModeSettings>,
    collaboration: OnceLock<Value>,
    cwd: String,
    trusted: bool,
    model: Option<String>,
    effort: Option<String>,
    service_tier: Option<String>,
    #[cfg(unix)]
    title_route: OnceLock<TitleRoute>,
    goal_operations: tokio::sync::Mutex<()>,
    goal_activity: tokio::sync::Notify,
}

#[derive(Clone)]
pub(crate) struct CodexSession {
    inner: Arc<Inner>,
    owner: Arc<Owner>,
}

struct Owner(Arc<Supervisor>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.abandon();
    }
}

pub(crate) struct StartSettings {
    pub hoh_session_id: String,
    pub event_queue: usize,
    pub request_timeout: Duration,
    pub access: AccessMode,
    pub cwd: String,
    pub trusted: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub interaction_mode: InteractionMode,
    pub service_tier: Option<String>,
    pub managed_delegation: bool,
    pub resume: Option<String>,
}

#[derive(Default)]
pub(crate) struct Probe {
    pub failure: Option<(&'static str, HarnessFailure)>,
    pub version: Option<String>,
    pub models: Vec<Value>,
    pub models_complete: bool,
    pub account: Value,
    pub supported_access_modes: Option<Vec<AccessMode>>,
    pub supports_plan_mode: Option<bool>,
}

impl CodexSession {
    async fn open(
        supervisor: Supervisor,
        event_queue: usize,
        request_timeout: Duration,
        cwd: String,
        trusted: bool,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<(Arc<Self>, mpsc::Receiver<HarnessEvent>, Value), HarnessFailure> {
        let frames = supervisor
            .take_frames()
            .ok_or_else(|| HarnessFailure::new(code::CLOSED, "process frames are taken"))?;
        let (events_tx, events_rx) = mpsc::channel(event_queue.max(1));
        let supervisor = Arc::new(supervisor);
        let owner = Arc::new(Owner(supervisor.clone()));
        let inner = Arc::new(Inner {
            supervisor,
            events: Mutex::new(Some(events_tx)),
            state: Mutex::new(State::default()),
            next_request: AtomicU64::new(1),
            request_timeout,
            terminated: AtomicBool::new(false),
            mode: OnceLock::new(),
            collaboration: OnceLock::new(),
            cwd,
            trusted,
            model,
            effort,
            service_tier,
            #[cfg(unix)]
            title_route: OnceLock::new(),
            goal_operations: tokio::sync::Mutex::new(()),
            goal_activity: tokio::sync::Notify::new(),
        });
        tokio::spawn(read_loop(inner.clone(), frames));
        let session = Arc::new(Self { inner, owner });
        let initialization = session
            .request(
                "initialize",
                json!({
                    "clientInfo": {"name":"hoh","title":"HarnessOverHarness","version":env!("CARGO_PKG_VERSION")},
                    "capabilities": {"experimentalApi": true}
                }),
            )
            .await?;
        if !initialization.is_object() {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Codex app-server initialize returned an invalid response.",
            ));
        }
        session.notify("initialized", json!({})).await?;
        Ok((session, events_rx, initialization))
    }

    pub(crate) async fn start(
        supervisor: Supervisor,
        settings: StartSettings,
        #[cfg(unix)] config: CodexConfig,
        #[cfg(unix)] title_launcher: Option<TitleLauncher>,
    ) -> Result<(Arc<Self>, mpsc::Receiver<HarnessEvent>, String, bool), HarnessFailure> {
        let StartSettings {
            hoh_session_id,
            event_queue,
            request_timeout,
            access,
            cwd,
            trusted,
            model,
            effort,
            interaction_mode,
            service_tier,
            managed_delegation,
            resume,
        } = settings;
        let (session, events, initialization) = Self::open(
            supervisor,
            event_queue,
            request_timeout,
            cwd,
            trusted,
            model,
            effort,
            service_tier,
        )
        .await?;
        #[cfg(not(unix))]
        let _ = initialization;
        #[cfg(unix)]
        let title_config = if title_launcher.is_some() && title::supports_environment(&config) {
            tokio::time::timeout(title::PROBE_TIMEOUT, session.read_config())
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        let requirements = session.read_requirements().await?;
        let mode = Requirements::from_response(requirements.as_ref())?.resolve(access)?;
        let supports_plan = session.supports_plan_mode().await;
        if interaction_mode == InteractionMode::Plan && supports_plan != Some(true) {
            return Err(HarnessFailure::new(
                code::POLICY_UNAVAILABLE,
                "This Codex App Server did not offer Plan mode. Check the provider and try again.",
            ));
        }
        session.inner.mode.set(mode).expect("new Codex session");
        let mut params = session.thread_policy();
        let visual_server =
            visuals::server(&hoh_session_id, session.mode().access == AccessMode::Full);
        let visual_tools = visual_server.is_some();
        if let Some(server) = visual_server {
            // Thread-scoped MCP configuration also works on thread/resume, unlike dynamicTools.
            params["config"]["mcp_servers"][visuals::SERVER] = server;
        }
        #[cfg(unix)]
        let title_route = if let (Some(launcher), Some(title_config), Some(requirements)) =
            (title_launcher, title_config, &requirements)
        {
            let auth_store = title::verified_auth_store(&title_config, requirements).ok();
            auth_store.and_then(|auth_store| {
                let route = TitleRoute::new(config, launcher, &initialization, auth_store)?;
                title::pin_route(&mut params["config"], auth_store);
                Some(route)
            })
        } else {
            None
        };
        let requested_resume = resume.clone();
        let resumed = requested_resume.is_some();
        let method = if let Some(thread_id) = resume {
            session.prepare_resumed_goal(&thread_id).await?;
            params["threadId"] = json!(thread_id);
            // Codex restores its context from disk. HoH only needs the thread ID;
            // the full history can exceed the stdio frame limit.
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            let mut tools = Vec::new();
            #[cfg(unix)]
            tools.push(json!({
                    "type": "function",
                    "name": "request_secret",
                    "description": "Ask the user to provide a credential in a masked private form. The result gives a temporary owner-only file path for shell use. Quote the path and read it only inside the command that needs it. Keep the value out of tool arguments and output, shell traces, and logs. If declined, do not ask for the value in chat.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "label": {"type": "string", "description": "Short name of the credential"},
                            "reason": {"type": "string", "description": "Why the credential is needed"}
                        },
                        "required": ["label", "reason"],
                        "additionalProperties": false
                    }
                }));
            if managed_delegation {
                tools.push(json!({
                    "type":"function",
                    "name":"delegate_task",
                    "description":"With user approval, start a separate Atelier child chat in the same folder and with supervised permissions. The child receives the task. Use mode wait to receive its answer in this tool call. Use async to return the child chat ID immediately.",
                    "inputSchema":{
                        "type":"object",
                        "properties":{
                            "task":{"type":"string"}, "title":{"type":"string"},
                            "mode":{"type":"string","enum":["async","wait"],"default":"async"},
                            "timeoutMs":{"type":"integer","minimum":1,"maximum":45000,"description":"Wait duration in milliseconds. Use with mode wait."}
                        },
                        "required":["task"],
                        "additionalProperties":false
                    }
                }));
            }
            if !tools.is_empty() {
                params["dynamicTools"] = json!(tools);
            }
            "thread/start"
        };
        let result = session.request(method, params).await.map_err(|failure| {
            let failure = permission_override_failure(failure);
            if resumed && failure.message.contains("already has an active writer") {
                HarnessFailure::new(
                    code::THREAD_IN_USE,
                    "This Codex chat is open in another app. Close the chat there or exit that app, then retry here.",
                )
            } else if resumed
                && failure.code == code::HARNESS
                && (failure.message.contains("not found")
                    || failure.message.contains("No rollout found")
                    || failure.message.contains("archived"))
            {
                HarnessFailure::new(code::SESSION_NOT_FOUND, failure.message)
            } else {
                failure
            }
        })?;
        let thread_id = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                HarnessFailure::new(code::PROTOCOL, "thread start did not return thread.id")
            })?
            .to_owned();
        if let Some(requested) = requested_resume
            && thread_id != requested
        {
            session.terminate_now(Duration::ZERO).await;
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                format!(
                    "thread/resume returned a different thread.id: requested {requested:?}, got {thread_id:?}"
                ),
            ));
        }
        {
            let mut state = lock(&session.inner.state);
            state.hoh_session_id = hoh_session_id;
            state.visual_tools = visual_tools;
            state.thread_id.clone_from(&thread_id);
            state.managed_delegation = managed_delegation;
            state.goal.read_on_first_prompt = resumed;
        }
        if supports_plan == Some(true) || result["collaborationMode"]["mode"] == "plan" {
            let model = result["model"].as_str().filter(|model| !model.trim().is_empty())
                .or(session.inner.model.as_deref());
            if let Some(model) = model {
                let mode = match interaction_mode {
                    InteractionMode::Plan => "plan",
                    InteractionMode::Default => "default",
                };
                let effort = session.inner.effort.as_deref().or_else(|| {
                    result["reasoningEffort"].as_str()
                });
                // The native mode takes precedence over the top-level model and effort.
                // Keep the bound chat's choices and ask Codex for its built-in mode instructions.
                session.inner.collaboration.set(json!({
                    "mode": mode,
                    "settings": {
                        "model": model,
                        "reasoning_effort": effort,
                        "developer_instructions": null
                    }
                })).expect("new Codex session");
            } else if interaction_mode == InteractionMode::Plan || result["collaborationMode"]["mode"] == "plan" {
                return Err(HarnessFailure::new(
                    code::PROTOCOL,
                    "Codex did not report this chat's model for the requested interaction mode.",
                ));
            }
        }
        #[cfg(unix)]
        if result["modelProvider"].as_str() == Some("openai")
            && let Some(title_route) = title_route
        {
            let _ = session.inner.title_route.set(title_route);
        }
        Ok((session, events, thread_id, resumed))
    }

    pub(crate) async fn read_skills(
        supervisor: Supervisor,
        request_timeout: Duration,
        cwd: String,
    ) -> Result<Value, HarnessFailure> {
        let (session, _events, _) = Self::open(
            supervisor,
            1,
            request_timeout,
            cwd.clone(),
            false,
            None,
            None,
            None,
        )
        .await?;
        let result = session
            .request("skills/list", json!({ "cwds": [cwd] }))
            .await;
        session.terminate_now(Duration::from_millis(300)).await;
        result
    }

    #[cfg(unix)]
    async fn read_config(&self) -> Result<Value, HarnessFailure> {
        self.request(
            "config/read",
            json!({"cwd": self.inner.cwd, "includeLayers": false}),
        )
        .await
    }

    #[cfg(unix)]
    async fn read_title_auth_store(&self) -> Result<&'static str, HarnessFailure> {
        let config = self.read_config().await?;
        let requirements = self.request("configRequirements/read", json!({})).await?;
        title::verified_auth_store(&config, &requirements)
    }

    #[cfg(unix)]
    pub(crate) fn title_workspace(&self) -> (&str, bool) {
        (&self.inner.cwd, self.inner.trusted)
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.inner.terminated.load(Ordering::SeqCst) && !lock(&self.inner.state).closed
    }

    #[cfg(unix)]
    pub(crate) async fn title_account(&self) -> Result<Value, HarnessFailure> {
        self.read_title_account(self.inner.request_timeout).await
    }

    #[cfg(unix)]
    async fn read_title_account(&self, timeout: Duration) -> Result<Value, HarnessFailure> {
        let account = request_with_timeout(
            &self.inner,
            "account/read",
            json!({"refreshToken": false}),
            timeout,
        )
        .await?;
        title::verified_account(account)
    }

    #[cfg(unix)]
    async fn open_title_probe(
        supervisor: Supervisor,
        request_timeout: Duration,
        cwd: String,
        trusted: bool,
        expected_home: &std::path::Path,
    ) -> Result<(Arc<Self>, mpsc::Receiver<HarnessEvent>, Value), HarnessFailure> {
        let (session, events, initialization) = Self::open(
            supervisor,
            1,
            request_timeout,
            cwd,
            trusted,
            None,
            None,
            None,
        )
        .await?;
        if !title::matches_home(&initialization, expected_home) {
            return Err(title::unavailable());
        }
        Ok((session, events, initialization))
    }

    #[cfg(unix)]
    pub(crate) async fn probe_title_config(
        supervisor: Supervisor,
        request_timeout: Duration,
        cwd: String,
        trusted: bool,
        expected_home: &std::path::Path,
    ) -> Result<(&'static str, Option<String>), HarnessFailure> {
        let (session, _events, initialization) =
            Self::open_title_probe(supervisor, request_timeout, cwd, trusted, expected_home)
                .await?;
        let result = session.read_title_auth_store().await;
        session.terminate_now(Duration::from_millis(200)).await;
        Ok((result?, crate::version::from_initialize(&initialization)))
    }

    #[cfg(unix)]
    pub(crate) async fn probe_title_account(
        supervisor: Supervisor,
        request_timeout: Duration,
        cwd: String,
        expected_home: &std::path::Path,
    ) -> Result<Value, HarnessFailure> {
        let (session, _events, _) =
            Self::open_title_probe(supervisor, request_timeout, cwd, false, expected_home).await?;
        let result = session
            .read_title_account(title::ACCOUNT_PROBE_TIMEOUT)
            .await;
        session.terminate_now(Duration::from_millis(200)).await;
        result
    }

    pub(crate) async fn account_request(
        supervisor: Supervisor,
        request_timeout: Duration,
        cwd: String,
        method: &str,
        params: Value,
    ) -> Result<Value, HarnessFailure> {
        let (session, _events, _) =
            Self::open(supervisor, 1, request_timeout, cwd, false, None, None, None).await?;
        let result = session.request(method, params).await;
        session.terminate_now(Duration::from_millis(300)).await;
        result
    }

    pub(crate) async fn probe(
        supervisor: Supervisor,
        request_timeout: Duration,
    ) -> Result<Probe, HarnessFailure> {
        let (session, _events, initialization) = Self::open(
            supervisor,
            1,
            request_timeout,
            std::env::temp_dir().to_string_lossy().into_owned(),
            false,
            None,
            None,
            None,
        )
        .await?;
        let mut probe = Probe {
            version: crate::version::from_initialize(&initialization),
            ..Probe::default()
        };
        let result = async {
            probe.models_complete = session
                .read_model_pages(&mut probe.models)
                .await
                .map_err(|error| ("model/list", error))?;
            probe.account = session
                .request("account/read", json!({"refreshToken":false}))
                .await
                .map_err(|error| ("account/read", error))?;
            let requirements = session
                .read_requirements()
                .await
                .map_err(|error| ("configRequirements/read", error))?;
            if let Some(response) = requirements {
                let policy = Requirements::from_response(Some(&response))
                    .map_err(|error| ("configRequirements/read", error))?;
                probe.supported_access_modes = Some(policy.supported_modes());
            }
            probe.supports_plan_mode = session.supports_plan_mode().await;
            Ok(())
        }
        .await;
        probe.failure = result.err();
        session.terminate_now(Duration::from_millis(300)).await;
        Ok(probe)
    }

    async fn read_model_pages(&self, models: &mut Vec<Value>) -> Result<bool, HarnessFailure> {
        let mut cursor: Option<String> = None;
        for _ in 0..32 {
            let answer = self
                .request("model/list", json!({"cursor":cursor,"limit":100}))
                .await?;
            let page = answer
                .get("data")
                .or_else(|| answer.get("models"))
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    HarnessFailure::new(
                        code::PROTOCOL,
                        "Codex app-server model/list did not return a model list.",
                    )
                })?;
            models.extend(page.iter().cloned());
            cursor = answer
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(cursor.is_none())
    }

    async fn read_requirements(&self) -> Result<Option<Value>, HarnessFailure> {
        match self.request("configRequirements/read", json!({})).await {
            Ok(response) => Ok(Some(response)),
            Err(failure) if failure.code == METHOD_NOT_FOUND => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    async fn supports_plan_mode(&self) -> Option<bool> {
        let response = request_with_timeout(
            &self.inner,
            "collaborationMode/list",
            json!({}),
            self.inner.request_timeout.min(Duration::from_secs(2)),
        )
        .await
        .ok()?;
        let modes = response["data"].as_array()?;
        Some(modes.iter().any(|mode| mode["mode"].as_str() == Some("plan")))
    }

    fn mode(&self) -> &ModeSettings {
        self.inner.mode.get().expect("Codex thread permissions")
    }

    fn thread_policy(&self) -> Value {
        let mode = self.mode();
        let mut params = json!({
            "cwd": self.inner.cwd,
            "approvalPolicy": mode.approval_policy,
            "approvalsReviewer": mode.reviewer,
            "sandbox": mode.sandbox,
            "config": {"projects": project_trust(std::path::Path::new(&self.inner.cwd), self.inner.trusted)}
        });
        if let Some(model) = &self.inner.model {
            params["model"] = json!(model);
        }
        params
    }

    fn turn_settings(&self) -> Value {
        let mode = self.mode();
        let mut params = json!({
            "threadId": lock(&self.inner.state).thread_id,
            "cwd": self.inner.cwd,
            "approvalPolicy": mode.approval_policy,
            "approvalsReviewer": mode.reviewer,
            "sandboxPolicy": mode.sandbox_policy,
            "summary": "auto"
        });
        // Supervised commands still require approval, but an approved command needs the
        // project's writable sandbox rather than a read-only sandbox and a second escalation.
        if mode.access == AccessMode::Confirm && mode.sandbox == "workspace-write" {
            params["sandboxPolicy"]["writableRoots"] = json!([self.inner.cwd]);
        }
        if let Some(model) = &self.inner.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.inner.effort {
            params["effort"] = json!(effort);
        }
        if let Some(tier @ ("fast" | "ultrafast")) = self.inner.service_tier.as_deref() {
            params["serviceTier"] = json!(tier);
        }
        params
    }

    fn turn_params(&self, prompt: &PromptParams) -> Value {
        let mut params = self.turn_settings();
        params["input"] = prompt_input(prompt);
        if let Some(collaboration) = self.inner.collaboration.get() {
            params["collaborationMode"] = collaboration.clone();
        }
        let visual_tools = lock(&self.inner.state).visual_tools;
        if visual_tools {
            params["additionalContext"]["atelier-visuals"] = json!({
                "kind": "application",
                "value": format!("{} In code mode, inspect the PNG via image(result.content.find(part => part.type === 'image')).", visuals::INSTRUCTIONS)
            });
        }
        if std::env::var("HOH_CHAT_HTML_PREVIEW").as_deref() == Ok("1") {
            let when = if visual_tools {
                "for a standalone HTML file or downloadable report"
            } else {
                "to show an HTML page or report"
            };
            params["additionalContext"]["hoh-html-preview"] = json!({
                "kind": "application",
                "value": format!(concat!(
                    "HoH can show interactive HTML in the conversation. When the user asks you ",
                    "{}, save a self-contained UTF-8 .html file in the conversation's working ",
                    "directory, with any CSS and JavaScript inline. Then put a Markdown link on ",
                    "its own line in your answer, using the absolute file path and this exact ",
                    "title: [report.html](/path/to/report.html \"hoh-preview\"). HoH will render ",
                    "the file in that message. Only launch an external browser to present the ",
                    "result if the user explicitly asks for that."
                ), when)
            });
        }
        params
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, HarnessFailure> {
        request(&self.inner, method, params).await
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), HarnessFailure> {
        self.inner
            .supervisor
            .send(&json!({"method":method,"params":params}))
            .await
    }

    async fn send_server_result(&self, id: Value, result: Value) -> Result<(), HarnessFailure> {
        self.inner
            .supervisor
            .send(&json!({"id":id,"result":result}))
            .await
    }

    pub(crate) async fn terminate_now(&self, grace: Duration) {
        if !self.inner.terminated.swap(true, Ordering::SeqCst) {
            self.inner.supervisor.terminate(grace).await;
        } else {
            self.inner.supervisor.wait().await;
        }
    }
}

fn prompt_input(prompt: &PromptParams) -> Value {
    let mut input = Vec::with_capacity(prompt.images.len() + 1);
    if !prompt.text.is_empty() || prompt.images.is_empty() {
        input.push(json!({"type": "text", "text": prompt.text}));
    }
    input.extend(prompt.images.iter().map(|image| {
        json!({"type": "image", "url": format!("data:{};base64,{}", image.media_type, image.data)})
    }));
    Value::Array(input)
}

fn steer_context(state: &State, turn_id: &str) -> Option<RequestContext> {
    if state.closed
        || !state.turn_opened
        || state.interrupt_requested
        || state.hoh_turn.as_deref() != Some(turn_id)
    {
        return None;
    }
    Some(RequestContext {
        thread_id: state.thread_id.clone(),
        native_turn: state.native_turn.clone()?,
        hoh_turn: turn_id.to_owned(),
    })
}

struct PendingHostRequest<'a> {
    inner: &'a Inner,
    id: u64,
}

impl Drop for PendingHostRequest<'_> {
    fn drop(&mut self) {
        lock(&self.inner.state).host.remove(&self.id);
    }
}

async fn request(inner: &Arc<Inner>, method: &str, params: Value) -> Result<Value, HarnessFailure> {
    request_with_timeout(inner, method, params, inner.request_timeout).await
}

async fn request_with_timeout(
    inner: &Arc<Inner>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, HarnessFailure> {
    let id = inner.next_request.fetch_add(1, Ordering::Relaxed);
    let (reply, answer) = oneshot::channel();
    {
        let mut state = lock(&inner.state);
        if state.closed {
            return Err(HarnessFailure::new(
                code::CLOSED,
                "Codex app-server is closed",
            ));
        }
        let goal = PendingGoalObservation::for_request(method, &state);
        state.host.insert(
            id,
            HostReply {
                sender: reply,
                goal,
                steer: method == "turn/steer",
            },
        );
    }
    let _pending = PendingHostRequest { inner, id };
    inner
        .supervisor
        .send(&json!({"id":id,"method":method,"params":params}))
        .await?;
    match tokio::time::timeout(timeout, answer).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => Err(HarnessFailure::new(
            code::CLOSED,
            format!("Codex app-server closed while waiting for {method}"),
        )),
        Err(_) => Err(HarnessFailure::new(
            code::TIMEOUT,
            format!("Codex app-server did not answer {method}"),
        )),
    }
}

async fn send_interrupt(
    inner: &Arc<Inner>,
    context: &RequestContext,
) -> Result<(), HarnessFailure> {
    request(
        inner,
        "turn/interrupt",
        json!({"threadId":context.thread_id.clone(),"turnId":context.native_turn.clone()}),
    )
    .await?;
    Ok(())
}

async fn send_interrupt_if_current(
    inner: &Arc<Inner>,
    context: &RequestContext,
) -> Result<(), HarnessFailure> {
    if !context_is_current(&lock(&inner.state), context) {
        return Ok(());
    }
    match send_interrupt(inner, context).await {
        Err(failure) if context_is_current(&lock(&inner.state), context) => Err(failure),
        _ => Ok(()),
    }
}

impl CodexSession {
    fn owned(&self) -> Arc<Self> {
        Arc::new(Self {
            inner: self.inner.clone(),
            owner: self.owner.clone(),
        })
    }

    async fn start_turn(
        &self,
        params: PromptParams,
        follow_up: Option<oneshot::Sender<bool>>,
    ) -> Result<(), HarnessFailure> {
        let session = self;
        let previous_hold = {
            let mut state = lock(&session.inner.state);
            own_turn(&mut state, &params.turn_id)?;
            state.goal.activating = follow_up.is_some();
            state.goal.follow_up = follow_up;
            state.goal.next_hold
        };
        let input = self.turn_params(&params);
        let native = session
            .request("turn/start", input)
            .await
            .and_then(|result| {
                result
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        HarnessFailure::new(code::PROTOCOL, "turn/start returned no turn.id")
                    })
            });
        let native = match native {
            Ok(native) => native,
            Err(error) => {
                {
                    let mut state = lock(&session.inner.state);
                    if state.hoh_turn.as_deref() == Some(params.turn_id.as_str()) {
                        state.hoh_turn = None;
                        state.native_turn = None;
                        state.turn_opened = false;
                        state.interrupt_requested = false;
                        state.interrupt_sent = false;
                        state.goal.activating = false;
                        state.goal.follow_up = None;
                        state.goal.hold = None;
                    }
                }
                session.inner.goal_activity.notify_waiters();
                return Err(permission_override_failure(error));
            }
        };
        let mismatch = {
            let mut state = lock(&session.inner.state);
            if state.hoh_turn.as_deref() != Some(params.turn_id.as_str())
                || state.goal.next_hold != previous_hold
            {
                // The latched interrupt may have completed before the turn/start response, or
                // a replacement turn may already exist. Never reopen or corrupt either state.
                false
            } else if state
                .native_turn
                .as_ref()
                .is_some_and(|turn| turn != &native)
            {
                true
            } else {
                // `turn/start` returning an id does not mean app-server accepts
                // `turn/interrupt` yet. Only `turn/started` opens and announces the turn.
                state.native_turn = Some(native);
                false
            }
        };
        if mismatch {
            protocol_violation(
                &session.inner,
                "turn/start returned a turn.id different from turn/started",
            )
            .await;
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Codex app-server changed the active turn id",
            ));
        }
        tokio::spawn(watch_turn_start(
            session.inner.clone(),
            params.turn_id,
            session.inner.request_timeout,
        ));
        Ok(())
    }

    async fn interrupt_turn(&self) -> Result<(), HarnessFailure> {
        let session = self;
        let (interrupt, pause_held_goal) = {
            let mut state = lock(&session.inner.state);
            if state.hoh_turn.is_none() {
                return Ok(());
            }
            state.interrupt_requested = true;
            state.goal.resume_for_prompt = false;
            (
                take_pending_interrupt(&mut state),
                state.goal.hold.is_some(),
            )
        };
        if pause_held_goal {
            session.pause_held_goal(None).await?;
        }
        let Some(context) = interrupt else {
            return Ok(());
        };
        send_interrupt_if_current(&session.inner, &context).await
    }
}

async fn watch_turn_start(inner: Arc<Inner>, turn_id: String, timeout: Duration) {
    let opened = tokio::time::timeout(timeout, async {
        loop {
            let notified = inner.goal_activity.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = lock(&inner.state);
                if state.hoh_turn.as_deref() != Some(turn_id.as_str()) {
                    return state.last_opened_hoh_turn.as_deref() == Some(turn_id.as_str());
                }
                if state.turn_opened {
                    return true;
                }
            }
            notified.await;
        }
    })
    .await;
    if opened.is_ok_and(|opened| opened) {
        return;
    }
    let failure = HarnessFailure::new(
        code::PROTOCOL,
        "Codex app-server accepted turn/start but did not report turn/started",
    );
    let cleared = {
        let mut state = lock(&inner.state);
        if state.hoh_turn.as_deref() != Some(turn_id.as_str()) || state.turn_opened {
            false
        } else {
            state.hoh_turn = None;
            state.native_turn = None;
            state.turn_opened = false;
            state.interrupt_requested = false;
            state.interrupt_sent = false;
            state.goal.activating = false;
            state.goal.follow_up = None;
            state.goal.hold = None;
            true
        }
    };
    if !cleared {
        return;
    }
    inner.goal_activity.notify_waiters();
    emit_event(
        &inner,
        HarnessEvent::TurnFailed {
            turn_id,
            error: failure,
        },
    )
    .await;
}

impl HarnessSession for CodexSession {
    fn prompt_suggestion(&self, turn_id: String) -> BoxFuture<'static, Option<String>> {
        let inner = self.inner.clone();
        let sample = lock(&inner.state).prompt_sample.clone();
        Box::pin(async move {
            let sample = sample.filter(|sample| sample.context.hoh_turn == turn_id)?;
            // A closed caller can stop waiting without discarding the one in-flight native sample.
            tokio::spawn(async move {
                let answer = sample
                    .answer
                    .get_or_init(|| async {
                        {
                            let state = lock(&inner.state);
                            if state.prompt_sample_unsupported || !sample.is_current(&state) {
                                return None;
                            }
                        }
                        let result = request(
                            &inner,
                            "thread/sample",
                            json!({
                                "threadId": sample.context.thread_id,
                                "expectedTurnId": sample.context.native_turn,
                                "prompt": PROMPT_SUGGESTION,
                                "effort": "low",
                            }),
                        )
                        .await;
                        match result {
                            Ok(response) => {
                                if response
                                    .get("sourceTurnId")
                                    .is_some_and(|id| id != &sample.context.native_turn)
                                {
                                    return None;
                                }
                                let text = response["text"].as_str()?.trim();
                                (!text.is_empty() && !text.starts_with("Delegated task"))
                                    .then(|| text.to_owned())
                            }
                            Err(error) => {
                                if error.code == METHOD_NOT_FOUND {
                                    lock(&inner.state).prompt_sample_unsupported = true;
                                }
                                None
                            }
                        }
                    })
                    .await;
                sample
                    .is_current(&lock(&inner.state))
                    .then(|| answer.clone())
                    .flatten()
            })
            .await
            .ok()
            .flatten()
        })
    }

    #[cfg(unix)]
    fn title_route_fingerprint(&self, model: String) -> BoxFuture<'static, Option<[u8; 32]>> {
        let session = self.clone();
        Box::pin(async move {
            session
                .inner
                .title_route
                .get()?
                .fingerprint(&session, &model)
                .await
        })
    }

    #[cfg(unix)]
    fn generate_title(
        &self,
        request: TitleRequest,
    ) -> BoxFuture<'static, Result<String, HarnessFailure>> {
        let session = self.clone();
        Box::pin(async move {
            let route = session
                .inner
                .title_route
                .get()
                .ok_or_else(title::unavailable)?;
            route.generate(request, &session).await
        })
    }

    fn prompt(&self, params: PromptParams) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let session = self.owned();
        Box::pin(async move {
            session.read_resumed_goal().await?;
            if let Some(text) = session.take_goal_diagnostic() {
                emit_event(&session.inner, HarnessEvent::Status { text }).await;
            }
            if goal::should_resume_for_prompt(&session.inner) {
                let _operations = session.inner.goal_operations.lock().await;
                session.prompt_then_resume_goal(params).await
            } else {
                session.start_turn(params, None).await
            }
        })
    }

    fn can_steer(&self, turn_id: &str) -> bool {
        steer_context(&lock(&self.inner.state), turn_id).is_some()
    }

    fn steer(&self, params: PromptParams) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let session = self.owned();
        Box::pin(async move {
            let context =
                steer_context(&lock(&session.inner.state), &params.turn_id).ok_or_else(|| {
                    HarnessFailure::new(
                        code::POLICY_UNAVAILABLE,
                        "The selected Codex turn is no longer available for steering.",
                    )
                })?;
            let receipt = session.request("turn/steer", json!({
                "threadId": context.thread_id, "expectedTurnId": context.native_turn, "input": prompt_input(&params),
            })).await.map_err(|mut failure| {
                if failure.code == METHOD_NOT_FOUND {
                    failure.code = code::STEER_REJECTED.into();
                }
                failure
            })?;
            if receipt["turnId"] != context.native_turn {
                return Err(HarnessFailure::new(
                    code::PROTOCOL,
                    "Codex app-server acknowledged steering for a different turn.",
                ));
            }
            Ok(())
        })
    }

    fn supports_goals(&self) -> bool {
        true
    }

    fn is_running(&self) -> bool {
        CodexSession::is_running(self)
    }

    fn upload_feedback(
        &self,
        native_session_id: String,
        reason: Option<String>,
    ) -> BoxFuture<'static, Result<String, HarnessFailure>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if native_session_id.is_empty() || lock(&inner.state).thread_id != native_session_id {
                return Err(HarnessFailure::new(
                    code::SESSION_NOT_FOUND,
                    "The running Codex conversation no longer matches this chat.",
                ));
            }
            if inner.terminated.load(Ordering::SeqCst) {
                return Err(HarnessFailure::new(
                    code::CLOSED,
                    "The Codex session has closed.",
                ));
            }
            let mut params = json!({
                "threadId": native_session_id,
                "classification": "bug",
                "includeLogs": true,
            });
            if let Some(reason) = reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
            {
                params["reason"] = json!(reason);
            }
            let response = request(&inner, "feedback/upload", params).await.map_err(|error| {
                if error.code == METHOD_NOT_FOUND {
                    HarnessFailure::new(
                        code::POLICY_UNAVAILABLE,
                        "This Codex CLI does not support feedback uploads. Update Codex to use /feedback.",
                    )
                } else {
                    error
                }
            })?;
            response["threadId"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    HarnessFailure::new(code::PROTOCOL, "Codex returned no feedback ID.")
                })
        })
    }

    fn goal_prompt(
        &self,
        params: &PromptParams,
        history_prefix: &str,
    ) -> Option<BoxFuture<'static, Result<bool, HarnessFailure>>> {
        self.goal_prompt_impl(params, history_prefix)
    }

    fn yield_goal(
        &self,
        next_prompt: Option<&str>,
    ) -> Option<BoxFuture<'static, Result<(), HarnessFailure>>> {
        self.yield_goal_impl(next_prompt)
    }

    fn pause_goal_on_stop(
        &self,
    ) -> Option<BoxFuture<'static, Result<Option<HarnessGoal>, HarnessFailure>>> {
        self.pause_goal_on_stop_impl()
    }

    fn goal_resume_pending(&self) -> bool {
        lock(&self.inner.state).goal.resume_for_prompt
    }

    fn set_goal_resume_pending(&self, pending: bool) {
        lock(&self.inner.state).goal.resume_for_prompt = pending;
    }

    fn interrupt(&self) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let session = self.owned();
        Box::pin(async move {
            lock(&session.inner.state).prompt_sample = None;
            session.interrupt_turn().await
        })
    }

    fn can_allow_for_session(&self, session_id: &str, request_id: &str) -> bool {
        let state = lock(&self.inner.state);
        state.hoh_session_id == session_id
            && state.server.get(request_id).is_some_and(|pending| {
                pending.kind.offers_session_approval()
                    && request_is_current(&state, &pending.context)
            })
    }

    fn has_session_approval(&self, session_id: &str, request_id: &str) -> bool {
        let state = lock(&self.inner.state);
        state.hoh_session_id == session_id
            && state.server.get(request_id).is_some_and(|pending| {
                pending.kind.offers_session_approval()
                    && request_is_current(&state, &pending.context)
                    && state
                        .session_approvals
                        .contains(&(pending.context.thread_id.clone(), pending.method))
            })
    }

    fn respond(&self, params: RespondParams) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let session = Arc::new(Self {
            inner: self.inner.clone(),
            owner: self.owner.clone(),
        });
        Box::pin(async move {
            let pending = {
                let mut state = lock(&session.inner.state);
                let pending = state
                    .server
                    .get(&params.request_id)
                    .cloned()
                    .ok_or_else(|| {
                        HarnessFailure::new(code::PROTOCOL, "Codex request is no longer pending")
                    })?;
                if matches!(
                    &params.response,
                    HarnessResponse::Approval {
                        decision: ApprovalDecision::AllowForSession
                    }
                ) && (state.hoh_session_id != params.session_id
                    || !pending.kind.offers_session_approval())
                {
                    return Err(HarnessFailure::new(
                        code::PROTOCOL,
                        "Codex did not offer this session approval",
                    ));
                }
                if !request_is_current(&state, &pending.context) {
                    None
                } else {
                    Some(
                        state
                            .server
                            .remove(&params.request_id)
                            .expect("pending request"),
                    )
                }
            };
            let Some(pending) = pending else {
                protocol_violation(
                    &session.inner,
                    "an answer targeted a Codex request from another turn",
                )
                .await;
                return Err(HarnessFailure::new(
                    code::PROTOCOL,
                    "Codex request does not belong to the active turn",
                ));
            };
            let result = match (pending.kind, params.response) {
                (
                    ServerRequestKind::CommandOrFile { session_reply },
                    HarnessResponse::Approval { decision },
                ) => {
                    let decision = match decision {
                        ApprovalDecision::Allow => "accept",
                        ApprovalDecision::AllowForSession => {
                            lock(&session.inner.state)
                                .session_approvals
                                .insert((pending.context.thread_id, pending.method));
                            session_reply.expect("checked session approval")
                        }
                        ApprovalDecision::Deny => "decline",
                    };
                    json!({"decision":decision})
                }
                (
                    ServerRequestKind::Permissions { requested },
                    HarnessResponse::Approval { decision },
                ) => {
                    // A permission grant covers just the requested permissions.
                    let scope = if decision == ApprovalDecision::AllowForSession {
                        "session"
                    } else {
                        "turn"
                    };
                    json!({"permissions": if decision == ApprovalDecision::Deny {json!({})} else {requested}, "scope":scope})
                }
                (ServerRequestKind::Question { ids }, HarnessResponse::Answer { answers }) => {
                    let mut output = Map::new();
                    for answer in answers {
                        if !ids.contains(&answer.id) {
                            continue;
                        }
                        let mut values = answer.selected;
                        if let Some(custom) = answer.custom.filter(|value| !value.is_empty()) {
                            values.push(custom);
                        }
                        output.insert(answer.id, json!({"answers":values}));
                    }
                    json!({"answers":output})
                }
                (ServerRequestKind::SecretFile, response) => {
                    let path = match response {
                        HarnessResponse::Answer { answers } => answers
                            .into_iter()
                            .find(|answer| answer.id == "credential")
                            .and_then(|answer| answer.custom)
                            .filter(|path| is_credential_file(path)),
                        _ => None,
                    };
                    let result = match path {
                        Some(path) => {
                            json!({"status":"saved","file":path,"note":"Read the file inside the command that needs it. Keep the value out of command arguments sent to tools and all output."})
                        }
                        None => {
                            json!({"status":"declined","note":"Do not ask for the value in chat."})
                        }
                    };
                    json!({"success":true,"contentItems":[{"type":"inputText","text":result.to_string()}]})
                }
                (
                    ServerRequestKind::Delegation,
                    HarnessResponse::Delegation { success, content },
                ) => dynamic_tool_result(success, content),
                (ServerRequestKind::Delegation, HarnessResponse::Cancelled) => {
                    dynamic_tool_result(false, "Delegation was cancelled.")
                }
                (ServerRequestKind::McpElicitation, HarnessResponse::Approval { decision }) => {
                    json!({"action": if decision == ApprovalDecision::Allow {"accept"} else {"decline"}})
                }
                (_, HarnessResponse::Cancelled) => cancelled_result(pending.method),
                _ => {
                    return Err(HarnessFailure::new(
                        code::PROTOCOL,
                        "answer kind does not match the Codex request",
                    ));
                }
            };
            session.send_server_result(pending.id, result).await
        })
    }

    fn terminate(&self, grace: Duration) -> BoxFuture<'static, ()> {
        let session = Arc::new(Self {
            inner: self.inner.clone(),
            owner: self.owner.clone(),
        });
        Box::pin(async move { session.terminate_now(grace).await })
    }

    fn effective_launch(&self) -> Option<(AccessMode, Vec<String>)> {
        let mode = self.mode();
        Some((mode.access, mode.launch_flags(self.inner.trusted)))
    }

    fn diagnostics(&self) -> String {
        hoh_external_harness::redact::redact(&self.inner.supervisor.stderr_tail())
    }
}

async fn emit_event(inner: &Inner, event: HarnessEvent) {
    let sender = lock(&inner.events).clone();
    if let Some(sender) = sender {
        let _ = sender.send(event).await;
    }
}

async fn read_loop(inner: Arc<Inner>, mut frames: mpsc::Receiver<Frame>) {
    while let Some(frame) = frames.recv().await {
        match frame {
            Frame::Message(message) => handle_message(&inner, message).await,
            Frame::Violation(violation) => {
                close(&inner, EndReason::ProtocolError, Some(violation)).await;
                inner.supervisor.abandon();
                return;
            }
            Frame::Closed { truncated } => {
                let exit = inner.supervisor.wait_timeout(PIPE_CLOSE_GRACE).await;
                if exit.is_none() {
                    inner.supervisor.abandon();
                }
                let (reason, stream_error) = match (truncated, exit) {
                    (true, _) => (EndReason::StreamClosed, "stdout ended mid-frame"),
                    (false, None) => (
                        EndReason::StreamClosed,
                        "stdout closed while the process was still running",
                    ),
                    (false, Some(exit)) if exit.success() => (EndReason::Exited, ""),
                    (false, Some(_)) => (EndReason::Crashed, ""),
                };
                inner.supervisor.stderr_drained(PIPE_CLOSE_GRACE).await;
                let stderr = inner.supervisor.stderr_tail();
                let message = [stream_error, stderr.as_str()]
                    .into_iter()
                    .filter(|part| !part.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                close(&inner, reason, Some(message)).await;
                return;
            }
        }
    }
}

async fn close(inner: &Inner, reason: EndReason, message: Option<String>) {
    let (host, requests, terminal) = {
        let mut state = lock(&inner.state);
        if state.closed {
            return;
        }
        state.closed = true;
        let terminal = if state.goal.retiring && !matches!(reason, EndReason::ProtocolError) {
            goal::finish_owned_run(&mut state)
        } else {
            None
        };
        (
            std::mem::take(&mut state.host),
            std::mem::take(&mut state.server),
            terminal,
        )
    };
    let (reason, message) = if terminal.is_some() {
        (EndReason::Terminated, None)
    } else {
        (reason, message)
    };
    finish_close(inner, host, requests, reason, message, terminal).await;
}

async fn finish_close(
    inner: &Inner,
    host: HashMap<u64, HostReply>,
    requests: HashMap<String, ServerRequest>,
    reason: EndReason,
    message: Option<String>,
    terminal: Option<HarnessEvent>,
) {
    inner.goal_activity.notify_waiters();
    let exit = inner.supervisor.exit_status();
    let exit_code = exit.and_then(|status| status.code.map(i64::from));
    let message = message
        .filter(|value| !value.trim().is_empty())
        .map(|value| hoh_external_harness::redact::redact(&value));
    let message = match (exit.and_then(|status| status.signal), message) {
        (Some(signal), Some(detail)) => {
            Some(format!("Process stopped by signal {signal}\n{detail}"))
        }
        (Some(signal), None) => Some(format!("Process stopped by signal {signal}")),
        (None, message) => message,
    };
    let description = match reason {
        EndReason::Exited => "exited",
        EndReason::Crashed => "crashed",
        EndReason::StreamClosed => "output stream closed",
        EndReason::ProtocolError => "protocol error",
        EndReason::Terminated => "was stopped",
    };
    let mut error = format!("Codex app-server {description}");
    if let Some(exit_code) = exit_code {
        error.push_str(&format!(" (exit code {exit_code})"));
    }
    if let Some(detail) = &message {
        error.push('\n');
        error.push_str(detail);
    }
    let failure = HarnessFailure::new(code::CLOSED, error);
    for (_, reply) in host {
        let _ = reply.sender.send(Err(failure.clone()));
    }
    for request_id in requests.into_keys() {
        emit_event(inner, HarnessEvent::RequestResolved { request_id }).await;
    }
    let subagent_updates = lock(&inner.state).subagents.interrupt_active();
    let sender = lock(&inner.events).take();
    if let Some(sender) = sender {
        for update in subagent_updates {
            let _ = sender.send(HarnessEvent::SubagentUpdated { update }).await;
        }
        if let Some(terminal) = terminal {
            let _ = sender.send(terminal).await;
        }
        let _ = sender
            .send(HarnessEvent::SessionEnded {
                reason,
                message,
                exit_code,
            })
            .await;
    }
}

async fn protocol_violation(inner: &Arc<Inner>, message: impl Into<String>) {
    close(inner, EndReason::ProtocolError, Some(message.into())).await;
    if !inner.terminated.swap(true, Ordering::SeqCst) {
        inner.supervisor.terminate(Duration::ZERO).await;
    }
}

async fn interrupt_protocol_violation_if_current(
    inner: &Arc<Inner>,
    context: &RequestContext,
    message: String,
) {
    let (host, requests) = {
        let mut state = lock(&inner.state);
        if state.closed || !context_is_current(&state, context) {
            return;
        }
        state.closed = true;
        (
            std::mem::take(&mut state.host),
            std::mem::take(&mut state.server),
        )
    };
    finish_close(
        inner,
        host,
        requests,
        EndReason::ProtocolError,
        Some(message),
        None,
    )
    .await;
    if !inner.terminated.swap(true, Ordering::SeqCst) {
        inner.supervisor.terminate(Duration::ZERO).await;
    }
}

async fn handle_message(inner: &Arc<Inner>, message: Value) {
    if message.get("id").is_some()
        && (message.get("result").is_some() || message.get("error").is_some())
        && message.get("method").is_none()
    {
        let Some(id) = message.get("id").and_then(Value::as_u64) else {
            return;
        };
        let reply = lock(&inner.state).host.remove(&id);
        if let Some(reply) = reply {
            let result = if let Some(error) = message.get("error") {
                let detail = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Codex app-server request failed");
                if reply
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.unsupported(error["code"].as_i64(), detail))
                {
                    Err(HarnessFailure::new(
                        code::POLICY_UNAVAILABLE,
                        "This Codex CLI does not support goals. Update Codex to use /goal.",
                    ))
                } else {
                    // Internal errors do not establish whether the steer reached the turn.
                    let code = match (reply.steer, error["code"].as_i64()) {
                        (_, Some(-32601)) => METHOD_NOT_FOUND,
                        (true, Some(-32600 | -32602)) => code::STEER_REJECTED,
                        _ => code::HARNESS,
                    };
                    Err(HarnessFailure::new(
                        code,
                        hoh_external_harness::redact::redact(detail),
                    ))
                }
            } else {
                Ok(message.get("result").cloned().unwrap_or(Value::Null))
            };
            if let (Some(observation), Ok(result)) = (reply.goal, &result) {
                observation.apply(inner, result).await;
            }
            let _ = reply.sender.send(result);
        }
        return;
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    if let Some(id) = message.get("id").cloned() {
        handle_server_request(inner, method, id, params).await;
    } else {
        handle_notification(inner, method, params).await;
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DelegateTaskArguments {
    task: String,
    title: Option<String>,
    mode: Option<DelegateTaskMode>,
    timeout_ms: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum DelegateTaskMode {
    Async,
    Wait,
}

fn dynamic_tool_result(success: bool, content: impl Into<String>) -> Value {
    json!({"success":success,"contentItems":[{"type":"inputText","text":content.into()}]})
}

fn cancelled_result(method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"decision":"cancel"})
        }
        "item/permissions/requestApproval" => json!({"permissions":{},"scope":"turn"}),
        "item/tool/requestUserInput" => json!({"answers":{}}),
        "item/tool/call" => dynamic_tool_result(false, "The request was cancelled."),
        "mcpServer/elicitation/request" => json!({"action":"cancel"}),
        _ => unreachable!("only supported server requests are registered"),
    }
}

async fn handle_server_request(inner: &Arc<Inner>, method: &str, id: Value, params: Value) {
    enum Registration {
        Event(HarnessEvent),
        AcceptElicitation,
        CancelStandalone,
        InvalidToolInput(&'static str),
    }

    const METHODS: [&str; 6] = [
        "item/commandExecution/requestApproval",
        "item/fileChange/requestApproval",
        "item/permissions/requestApproval",
        "item/tool/requestUserInput",
        "item/tool/call",
        "mcpServer/elicitation/request",
    ];
    let Some(method) = METHODS.into_iter().find(|supported| *supported == method) else {
        let _ = inner
            .supervisor
            .send(&json!({"id":id,"error":{"code":-32601,"message":"unsupported client request"}}))
            .await;
        return;
    };
    if !is_typed_request_id(&id) {
        protocol_violation(inner, "Codex server request has a non-string/non-int64 id").await;
        return;
    }
    let request_id = format!("codex:{}", rpc_key(&id));
    let item_id = string(&params, "itemId");
    let reason = string(&params, "reason");
    let registered = {
        let mut state = lock(&inner.state);
        let context = server_request_context(&state, method, &params);
        context.and_then(|context| {
            let Some(context) = context else {
                if state.server_seen.contains_key(&request_id)
                    || state.server_standalone_seen.contains_key(&request_id)
                    || state.server.contains_key(&request_id)
                {
                    return Err(format!(
                        "Codex app-server reused standalone JSON-RPC request id: {}",
                        rpc_key(&id)
                    ));
                }
                let thread = string(&params, "threadId").ok_or("Codex request has no threadId")?;
                state.server_standalone_seen.insert(request_id.clone(), thread);
                return Ok(Registration::CancelStandalone);
            };
            if state.server_seen.contains_key(&request_id)
                || state.server_standalone_seen.contains_key(&request_id)
            {
                return Err(format!(
                    "Codex app-server reused JSON-RPC request id in one process: {}",
                    rpc_key(&id)
                ));
            }
            // The external harness indexes allowed actions by parent item id. Never register
            // a child's decision under a possibly identical parent id.
            let child = context.thread_id != state.thread_id;
            let (items, approval_item, request_parent) = if child {
                let items = state.subagents.actions(&context.thread_id)
                    .ok_or_else(|| "Codex subagent has no active turn".to_owned())?;
                (items, None, None)
            } else {
                let parent = item_id.as_deref()
                    .and_then(|item| state.item_parents.get(item).cloned())
                    .or_else(|| parent_item_id(&params));
                (&state.items, item_id.clone(), parent)
            };
            let (kind, event) = match method {
                "item/commandExecution/requestApproval" => {
                    let item = item_id
                        .as_deref()
                        .ok_or_else(|| "Codex command approval has no itemId".to_owned())?;
                    let action = items.get(item).cloned().ok_or_else(|| {
                        "Codex command approval names an item outside the active turn".to_owned()
                    })?;
                    match &action {
                        HarnessAction::Command { command, cwd }
                            if string(&params, "command")
                                .is_none_or(|requested| requested == command.as_str())
                                && (!params.get("cwd").is_some()
                                    || string(&params, "cwd") == cwd.clone()) => {}
                        _ => {
                            return Err(
                                "Codex command approval reused or changed another action's itemId"
                                    .to_owned(),
                            );
                        }
                    }
                    // Even when the server only accepts a one-shot reply, Atelier can
                    // apply the user's command decision to later ordinary commands.
                    let decisions = &params["availableDecisions"];
                    let offers = |name: &str| decisions.as_array().is_some_and(|values| values.iter().any(|value| value == name));
                    let native_session = decisions.is_null() || offers("acceptForSession");
                    let can_allow_for_session = (params["kind"].is_null() || params["kind"] == "command")
                        && params["networkApprovalContext"].is_null()
                        && params["additionalPermissions"].is_null()
                        && (native_session || offers("accept"));
                    let reply = if native_session { "acceptForSession" } else { "accept" };
                    (
                        ServerRequestKind::CommandOrFile { session_reply: can_allow_for_session.then_some(reply) },
                        HarnessEvent::ApprovalRequested {
                            request_id: request_id.clone(),
                            item_id: approval_item,
                            action,
                            reason: reason.clone(),
                            parent_item_id: request_parent.clone(),
                        },
                    )
                }
                "item/fileChange/requestApproval" => {
                    let item = item_id
                        .as_deref()
                        .ok_or_else(|| "Codex file approval has no itemId".to_owned())?;
                    let action = items.get(item).cloned().ok_or_else(|| {
                        "Codex file approval names an item outside the active turn".to_owned()
                    })?;
                    match &action {
                        HarnessAction::FileChange { changes }
                            if params.get("changes").is_none()
                                || file_changes(&params) == Ok(changes.clone()) => {}
                        _ => {
                            return Err(
                                "Codex file approval reused or changed another action's itemId"
                                    .to_owned(),
                            );
                        }
                    }
                    // File approvals declare their standing decision in the response schema.
                    // Codex only caches the normal, reason-free patch review by concrete path.
                    let can_allow_for_session = params["reason"].is_null()
                        && params["grantRoot"].is_null()
                        && params.get("availableDecisions").is_none_or(|offered| {
                            offered.as_array().is_some_and(|decisions| {
                                decisions.iter().any(|decision| decision == "acceptForSession")
                            })
                        });
                    (
                        ServerRequestKind::CommandOrFile { session_reply: can_allow_for_session.then_some("acceptForSession") },
                        HarnessEvent::ApprovalRequested {
                            request_id: request_id.clone(),
                            item_id: approval_item,
                            action,
                            reason: reason.clone(),
                            parent_item_id: request_parent.clone(),
                        },
                    )
                }
                "item/permissions/requestApproval" => {
                    let requested = params
                        .get("permissions")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    (
                        ServerRequestKind::Permissions {
                            requested: requested.clone(),
                        },
                        HarnessEvent::ApprovalRequested {
                            request_id: request_id.clone(),
                            item_id: approval_item,
                            action: HarnessAction::Permission {
                                description: requested.to_string(),
                            },
                            reason: reason.clone(),
                            parent_item_id: request_parent.clone(),
                        },
                    )
                }
                #[cfg(unix)]
                "item/tool/call"
                    if params["tool"] == "request_secret" && params["namespace"].is_null() =>
                {
                    let arguments = &params["arguments"];
                    let label = string(arguments, "label")
                        .filter(|value| !value.trim().is_empty() && value.chars().count() <= 100);
                    let reason = string(arguments, "reason")
                        .filter(|value| !value.trim().is_empty() && value.chars().count() <= 800);
                    let (Some(label), Some(reason)) = (label, reason) else {
                        state.server_seen.insert(request_id.clone(), context);
                        return Ok(Registration::InvalidToolInput(
                            "Provide a short label and reason for request_secret.",
                        ));
                    };
                    if !arguments.as_object().is_some_and(|args| args.len() == 2) {
                        state.server_seen.insert(request_id.clone(), context);
                        return Ok(Registration::InvalidToolInput(
                            "request_secret accepts only label and reason.",
                        ));
                    }
                    (
                        ServerRequestKind::SecretFile,
                        HarnessEvent::QuestionAsked {
                            request_id: request_id.clone(),
                            questions: vec![HarnessQuestion {
                                id: "credential".into(),
                                question: reason,
                                header: Some(label),
                                options: Vec::new(),
                                multi_select: false,
                                secret_file: true,
                            }],
                            parent_item_id: request_parent,
                        },
                    )
                }
                "item/tool/call" if state.managed_delegation && params["tool"] == "delegate_task" && params["namespace"].is_null() => {
                    let call_id = string(&params, "callId").filter(|id| {
                        !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
                    });
                    let input = serde_json::from_value::<DelegateTaskArguments>(params["arguments"].clone());
                    let (Some(call_id), Ok(input)) = (call_id, input) else {
                        state.server_seen.insert(request_id.clone(), context);
                        return Ok(Registration::InvalidToolInput("Provide a task and an optional title or wait mode for delegate_task."));
                    };
                    let task = input.task.trim();
                    if task.is_empty() || task.len() > 32_000 || input.title.as_ref().is_some_and(|title| title.chars().count() > 80) {
                        state.server_seen.insert(request_id.clone(), context);
                        return Ok(Registration::InvalidToolInput("The delegated task or title is too long or empty."));
                    }
                    let wait_timeout_ms = if matches!(input.mode, Some(DelegateTaskMode::Wait)) {
                        Some(input.timeout_ms.unwrap_or(30_000).clamp(1, 45_000))
                    } else if input.timeout_ms.is_some() {
                        state.server_seen.insert(request_id.clone(), context);
                        return Ok(Registration::InvalidToolInput("Use timeoutMs with mode wait."));
                    } else {
                        None
                    };
                    (ServerRequestKind::Delegation, HarnessEvent::DelegationRequested {
                        request_id: request_id.clone(), call_id, task: task.to_owned(), title: input.title, wait_timeout_ms,
                    })
                }
                "item/tool/call" => {
                    state.server_seen.insert(request_id.clone(), context);
                    return Ok(Registration::InvalidToolInput("Unknown dynamic tool."));
                }
                "item/tool/requestUserInput"
                    if params["questions"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|item| item["isSecret"] == true)) =>
                {
                    state.server_seen.insert(request_id.clone(), context);
                    return Ok(Registration::InvalidToolInput(
                        if cfg!(unix) {
                            "Use request_secret for secrets. Keep them out of chat."
                        } else {
                            "Secret-file requests are unavailable on this platform. Keep secrets out of chat."
                        },
                    ));
                }
                "item/tool/requestUserInput" => {
                    let questions = questions(&params);
                    let ids = questions
                        .iter()
                        .map(|question| question.id.clone())
                        .collect();
                    (
                        ServerRequestKind::Question { ids },
                        HarnessEvent::QuestionAsked {
                            request_id: request_id.clone(),
                            questions,
                            parent_item_id: request_parent.clone(),
                        },
                    )
                }
                // Use the effective mode after managed policy resolution. The request
                // still has to pass the thread, turn and duplicate ID checks above.
                "mcpServer/elicitation/request"
                    if inner.mode.get().is_some_and(|mode| mode.access == AccessMode::Full) =>
                {
                    state.server_seen.insert(request_id.clone(), context);
                    return Ok(Registration::AcceptElicitation);
                }
                "mcpServer/elicitation/request" => (
                    ServerRequestKind::McpElicitation,
                    HarnessEvent::ApprovalRequested {
                        request_id: request_id.clone(),
                        item_id: None,
                        action: HarnessAction::Tool {
                            name: "mcp-elicitation".to_owned(),
                            input: params.clone(),
                        },
                        reason: reason.clone(),
                        parent_item_id: request_parent,
                    },
                ),
                _ => unreachable!("supported method checked above"),
            };
            state
                .server_seen
                .insert(request_id.clone(), context.clone());
            match state.server.entry(request_id.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(ServerRequest {
                        id: id.clone(),
                        method,
                        kind,
                        context,
                    });
                    Ok(Registration::Event(event))
                }
                Entry::Occupied(_) => Err(format!(
                    "Codex app-server reused pending JSON-RPC request id: {}",
                    rpc_key(&id)
                )),
            }
        })
    };
    match registered {
        Ok(Registration::Event(event)) => emit_event(inner, event).await,
        Ok(Registration::AcceptElicitation) => {
            if let Err(error) = inner
                .supervisor
                .send(&json!({"id":id,"result":{"action":"accept"}}))
                .await
            {
                protocol_violation(inner, error.message).await;
            }
        }
        Ok(Registration::CancelStandalone) => {
            let _ = inner
                .supervisor
                .send(&json!({"id":id,"result":cancelled_result(method)}))
                .await;
        }
        Ok(Registration::InvalidToolInput(message)) => {
            let _ = inner
                .supervisor
                .send(&json!({"id":id,"error":{"code":-32602,"message":message}}))
                .await;
        }
        Err(message) => protocol_violation(inner, message).await,
    }
}

// A process can outlive its Codex turn. Forward its result only while the same
// Atelier turn is open (e.g. a goal continuation). Never reopen a closed item
// or look up approvals through this path.
async fn handle_background_command(inner: &Arc<Inner>, method: &str, params: &Value) -> bool {
    let item_id = match method {
        "item/commandExecution/outputDelta" => string(params, "itemId"),
        "item/completed" if params["item"]["type"] == "commandExecution" => {
            string(&params["item"], "id")
        }
        _ => return false,
    };
    let (Some(turn), Some(item_id)) = (string(params, "turnId"), item_id) else {
        return false;
    };
    let parent_item_id = {
        let mut state = lock(&inner.state);
        if state.closed || params["threadId"] != state.thread_id {
            return false;
        }
        let key = (turn, item_id.clone());
        let owner = if method == "item/completed" {
            state.background_commands.remove(&key)
        } else {
            state.background_commands.get(&key).cloned()
        };
        let Some(owner) = owner else { return false };
        if state.hoh_turn.as_ref() != Some(&owner.hoh_turn) || state.items_seen.contains(&item_id) {
            return true;
        }
        owner.parent_item_id
    };
    let event = if method == "item/completed" {
        step_completed(&params["item"], item_id, parent_item_id)
    } else if let Some(text) = string(params, "delta") {
        HarnessEvent::ItemOutput {
            item_id,
            text,
            parent_item_id,
        }
    } else {
        return true;
    };
    emit_event(inner, event).await;
    true
}

async fn handle_notification(inner: &Arc<Inner>, method: &str, params: Value) {
    if matches!(method, "item/started" | "item/completed")
        && subagents::item_notification(inner, &params, method == "item/completed").await
    {
        return;
    }
    if matches!(
        method,
        "thread/started"
            | "thread/name/updated"
            | "thread/status/changed"
            | "thread/closed"
            | "turn/started"
            | "turn/completed"
    ) {
        subagents::thread_notification(inner, method, &params).await;
    }
    let turn_scoped = matches!(
        method,
        "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta"
            | "item/mcpToolCall/outputDelta"
            | "item/dynamicToolCall/outputDelta"
            | "item/started"
            | "item/completed"
            | "turn/completed"
    );
    if turn_scoped || method == "turn/started" {
        // Child work gets its own journal records. It must not reach the root turn or its approvals.
        let other_thread = {
            let state = lock(&inner.state);
            !state.thread_id.is_empty()
                && params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty() && id != state.thread_id)
        };
        if other_thread {
            if method.starts_with("item/") {
                subagents::transcript_notification(inner, method, &params).await;
            }
            return;
        }
    }
    if turn_scoped {
        let checked = active_context(&lock(&inner.state), &params);
        if let Err(message) = checked {
            if handle_background_command(inner, method, &params).await {
                return;
            }
            protocol_violation(inner, message).await;
            return;
        }
    }
    match method {
        "thread/goal/updated" | "thread/goal/cleared" => {
            goal::notification(inner, method, &params).await;
        }
        "turn/started" => {
            let opened = {
                let mut state = lock(&inner.state);
                if state.closed {
                    return;
                }
                let thread_id = string(&params, "threadId")
                    .ok_or_else(|| "Codex turn/started has no threadId".to_owned());
                let native_turn = native_turn_of(&params)
                    .ok_or_else(|| "Codex turn/started has no turn.id".to_owned());
                match (thread_id, native_turn, state.hoh_turn.clone()) {
                    (Ok(thread_id), Ok(native_turn), Some(hoh_turn))
                        if thread_id == state.thread_id
                            && state
                                .native_turn
                                .as_ref()
                                .is_none_or(|current| current == &native_turn) =>
                    {
                        state.native_turn = Some(native_turn);
                        state.goal.hold = None;
                        state.goal.awaiting_start = false;
                        let emit = if state.turn_opened {
                            None
                        } else {
                            Some(hoh_turn)
                        };
                        state.turn_opened = true;
                        let opened_turn = state.hoh_turn.clone();
                        state.last_opened_hoh_turn = opened_turn;
                        let interrupt = take_pending_interrupt(&mut state);
                        Ok((emit, interrupt))
                    }
                    (Ok(thread_id), _, _) if thread_id != state.thread_id => {
                        Err("Codex turn/started belongs to another thread".to_owned())
                    }
                    (Ok(_), Ok(_), None) => {
                        Err("Codex turn/started has no active HoH turn".to_owned())
                    }
                    (Ok(_), Ok(_), Some(_)) => {
                        Err("Codex turn/started changed the active native turn".to_owned())
                    }
                    (Err(message), _, _) | (_, Err(message), _) => Err(message),
                }
            };
            match opened {
                Ok((emit, interrupt)) => {
                    inner.goal_activity.notify_waiters();
                    if let Some(turn_id) = emit {
                        emit_event(inner, HarnessEvent::TurnStarted { turn_id }).await;
                    }
                    if let Some(context) = interrupt {
                        let inner = inner.clone();
                        tokio::spawn(async move {
                            if let Err(failure) = send_interrupt(&inner, &context).await {
                                interrupt_protocol_violation_if_current(
                                    &inner,
                                    &context,
                                    format!(
                                        "Codex failed the latched turn interrupt: {}",
                                        failure.message
                                    ),
                                )
                                .await;
                            }
                        });
                    }
                }
                Err(message) => protocol_violation(inner, message).await,
            }
        }
        "item/agentMessage/delta" => {
            let (Some(message_id), Some(text)) =
                (string(&params, "itemId"), string(&params, "delta"))
            else {
                protocol_violation(
                    inner,
                    "Codex sent an incomplete answer update. Retry the turn.",
                )
                .await;
                return;
            };
            let parent_item_id = event_parent_item_id(&params)
                .or_else(|| lock(&inner.state).item_parents.get(&message_id).cloned());
            emit_event(
                inner,
                HarnessEvent::TextDelta {
                    message_id,
                    text,
                    parent_item_id,
                },
            )
            .await;
        }
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
            let (Some(message_id), Some(text)) =
                (string(&params, "itemId"), string(&params, "delta"))
            else {
                protocol_violation(
                    inner,
                    "Codex sent an incomplete reasoning update. Retry the turn.",
                )
                .await;
                return;
            };
            let parent_item_id = event_parent_item_id(&params)
                .or_else(|| lock(&inner.state).item_parents.get(&message_id).cloned());
            emit_event(
                inner,
                HarnessEvent::ReasoningDelta {
                    message_id,
                    text,
                    parent_item_id,
                },
            )
            .await;
        }
        "item/commandExecution/outputDelta"
        | "item/fileChange/outputDelta"
        | "item/mcpToolCall/outputDelta"
        | "item/dynamicToolCall/outputDelta" => {
            if let (Some(item_id), Some(text)) =
                (string(&params, "itemId"), string(&params, "delta"))
            {
                let parent_item_id = event_parent_item_id(&params)
                    .or_else(|| lock(&inner.state).item_parents.get(&item_id).cloned());
                emit_event(
                    inner,
                    HarnessEvent::ItemOutput {
                        item_id,
                        text,
                        parent_item_id,
                    },
                )
                .await;
            }
        }
        "item/started" => {
            if let Some(item) = params.get("item") {
                let parent_item_id = event_parent_item_id(&params);
                if let (Some(item_id), Some(parent_item_id)) =
                    (string(item, "id"), parent_item_id.as_ref())
                {
                    lock(&inner.state)
                        .item_parents
                        .insert(item_id, parent_item_id.clone());
                }
                let (item_id, action) = match action_of(item) {
                    Ok(Some(action)) => action,
                    Ok(None) => return,
                    Err(message) => {
                        protocol_violation(inner, message).await;
                        return;
                    }
                };
                let inserted = {
                    let mut state = lock(&inner.state);
                    if !state.items_seen.insert(item_id.clone()) {
                        false
                    } else {
                        state.items.insert(item_id.clone(), action.clone());
                        true
                    }
                };
                if !inserted {
                    protocol_violation(
                        inner,
                        format!("Codex reused itemId {item_id:?} in one turn"),
                    )
                    .await;
                    return;
                }
                emit_event(
                    inner,
                    HarnessEvent::ItemStarted {
                        item_id,
                        action,
                        parent_item_id,
                    },
                )
                .await;
            }
        }
        "item/completed" => {
            if let Some(item) = params.get("item") {
                complete_item(inner, item, event_parent_item_id(&params)).await;
            }
        }
        "thread/tokenUsage/updated" => {
            // App-server sends both cumulative totals and the latest model request.
            // Context uses the latter, and Codex includes cache reads in inputTokens.
            if active_context(&lock(&inner.state), &params).is_err() {
                return;
            }
            let Some(usage) = params.get("tokenUsage") else {
                return;
            };
            let count = |field| usage.get("last")?.get(field)?.as_u64();
            if let (Some(input), Some(cached), Some(output_tokens)) = (
                count("inputTokens"),
                count("cachedInputTokens"),
                count("outputTokens"),
            ) && let Some(input_tokens) = input.checked_sub(cached)
            {
                emit_event(
                    inner,
                    HarnessEvent::Usage {
                        input_tokens,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: cached,
                        output_tokens,
                        max_tokens: usage.get("modelContextWindow").and_then(Value::as_u64),
                    },
                )
                .await;
            }
        }
        "turn/completed" => complete_turn(inner, &params).await,
        "serverRequest/resolved" => {
            let raw = params.get("requestId").cloned();
            let Some(raw) = raw else {
                protocol_violation(inner, "Codex serverRequest/resolved has no request id").await;
                return;
            };
            if !is_typed_request_id(&raw) {
                protocol_violation(
                    inner,
                    "Codex serverRequest/resolved has a non-string/non-int64 request id",
                )
                .await;
                return;
            }
            let request_id = format!("codex:{}", rpc_key(&raw));
            let resolved = {
                let mut state = lock(&inner.state);
                if state.closed {
                    return;
                }
                let thread_id = string(&params, "threadId")
                    .ok_or_else(|| "Codex serverRequest/resolved has no threadId".to_owned());
                match thread_id {
                    Err(message) => Err(message),
                    Ok(thread_id)
                        if state.server_standalone_seen.get(&request_id) == Some(&thread_id) =>
                    {
                        Ok(false)
                    }
                    Ok(thread_id)
                        if state
                            .server_seen
                            .get(&request_id)
                            .is_some_and(|seen| seen.thread_id != thread_id) =>
                    {
                        Err("Codex serverRequest/resolved belongs to another thread".to_owned())
                    }
                    Ok(thread_id) if thread_id != state.thread_id => {
                        // A child may settle after the parent turn, including after a local
                        // cancellation. Only its exact typed request id can withdraw a card.
                        if state.server_seen.get(&request_id).is_some_and(|seen| {
                            native_turn_of(&params).is_none_or(|turn| turn == seen.native_turn)
                        }) {
                            Ok(state.server.remove(&request_id).is_some())
                        } else {
                            Err("Codex serverRequest/resolved belongs to another thread".to_owned())
                        }
                    }
                    Ok(_)
                        if state.server_seen.get(&request_id).is_some_and(|context| {
                            state.goal_interrupted_turns.contains(context)
                        }) =>
                    {
                        let seen = &state.server_seen[&request_id];
                        if native_turn_of(&params).is_none_or(|turn| turn == seen.native_turn) {
                            Ok(false)
                        } else {
                            Err("Codex resolved a retired request belonging to another turn"
                                .to_owned())
                        }
                    }
                    Ok(_) => {
                        current_thread_context(&state, &params).and_then(|context| {
                            match state.server.get(&request_id) {
                                Some(pending)
                                    if pending.context == context
                                        && context_is_current(&state, &pending.context) =>
                                {
                                    state.server.remove(&request_id);
                                    Ok(true)
                                }
                                Some(_) => {
                                    Err("Codex resolved a request belonging to another turn"
                                        .to_owned())
                                }
                                None => match state.server_seen.get(&request_id) {
                                    Some(seen)
                                        if seen == &context && context_is_current(&state, seen) =>
                                    {
                                        Ok(false)
                                    }
                                    Some(_) => {
                                        Err("Codex resolved a request belonging to a prior turn"
                                            .to_owned())
                                    }
                                    None => Err("Codex resolved an unknown request id".to_owned()),
                                },
                            }
                        })
                    }
                }
            };
            match resolved {
                Ok(true) => {
                    emit_event(inner, HarnessEvent::RequestResolved { request_id }).await;
                }
                Ok(false) => {}
                Err(message) => protocol_violation(inner, message).await,
            }
        }
        _ => {}
    }
}

async fn complete_turn(inner: &Arc<Inner>, params: &Value) {
    let status = params
        .pointer("/turn/status")
        .or_else(|| params.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let unsupported = !matches!(status, "completed" | "failed" | "interrupted" | "cancelled");
    let message = params
        .pointer("/turn/error/message")
        .or_else(|| params.pointer("/error/message"))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty());
    let failure = || HarnessFailure::new(code::HARNESS, message.unwrap_or("Codex turn failed"));
    let terminal_failure = || {
        if unsupported {
            HarnessFailure::new(
                code::PROTOCOL,
                format!("Codex app-server returned unsupported terminal turn status: {status}"),
            )
        } else {
            failure()
        }
    };
    let completed = {
        let mut state = lock(&inner.state);
        let Ok(context) = active_context(&state, params) else {
            return;
        };
        let settling = state.goal.interrupting.as_ref() == Some(&context);
        if state.server.values().any(|request| {
            request.context.thread_id == state.thread_id
                && (!settling || request.context != context)
        }) {
            Err("Codex completed a turn while a human request was still pending".to_owned())
        } else {
            let retired: Vec<_> = state
                .server
                .drain()
                .map(|(id, request)| {
                    let cancel =
                        (request.context.thread_id != context.thread_id).then_some(request);
                    (id, cancel)
                })
                .collect();
            state.prompt_sample =
                (status == "completed" && !settling && !state.interrupt_requested).then(|| {
                    Arc::new(PromptSample {
                        context: context.clone(),
                        answer: OnceCell::new(),
                    })
                });
            if settling {
                state.goal_interrupted_turns.insert(context);
            }
            state.goal.interrupting = None;
            let stopped = matches!(status, "interrupted" | "cancelled");
            // Preserve a reason supplied by Codex on an unsolicited interruption.
            // User Stop and an intentional goal handoff keep their normal semantics.
            let reported_failure = stopped
                && !state.goal.suspending
                && !state.interrupt_requested
                && message.is_some();
            let interrupted = stopped && !state.goal.suspending && !reported_failure;
            state.finish_turn_items();
            state.turn_opened = false;
            state.interrupt_sent = false;
            if unsupported {
                if let Some(follow_up) = state.goal.follow_up.take() {
                    let _ = follow_up.send(false);
                }
                state.goal.activating = false;
                state.goal.suspending = false;
                state.goal.hold = None;
                state.goal.activation_error = None;
                state.interrupt_requested = false;
                Ok((
                    state.hoh_turn.take(),
                    false,
                    None,
                    Some(terminal_failure()),
                    retired,
                ))
            } else {
                let follow_up = state.goal.follow_up.take();
                if follow_up.is_some() && status != "completed" {
                    state.goal.activating = false;
                }
                let held = state.goal.activating || state.goal.suspending || state.goal.active();
                if held {
                    state.goal.next_hold += 1;
                    let hold = state.goal.next_hold;
                    state.goal.hold = Some(hold);
                    if status == "failed" || reported_failure {
                        state.goal.activation_error = Some(terminal_failure());
                    }
                    if interrupted {
                        state.interrupt_requested = true;
                    }
                    if let Some(follow_up) = follow_up {
                        let _ = follow_up.send(true);
                    }
                    Ok((None, interrupted, Some(hold), None, retired))
                } else {
                    if let Some(follow_up) = follow_up {
                        let _ = follow_up.send(false);
                    }
                    state.interrupt_requested = false;
                    let activation_error = state.goal.activation_error.take();
                    Ok((
                        state.hoh_turn.take(),
                        interrupted,
                        None,
                        if reported_failure {
                            Some(failure())
                        } else {
                            activation_error
                        },
                        retired,
                    ))
                }
            }
        }
    };
    let (turn_id, interrupted, hold, activation_error, retired) = match completed {
        Ok(completed) => completed,
        Err(message) => {
            protocol_violation(inner, message).await;
            return;
        }
    };
    for (request_id, cancel) in retired {
        // A child can outlive its parent turn. No approval card survives that turn boundary.
        if let Some(request) = cancel {
            let _ = inner
                .supervisor
                .send(&json!({
                    "id": request.id, "result": cancelled_result(request.method)
                }))
                .await;
        }
        emit_event(inner, HarnessEvent::RequestResolved { request_id }).await;
    }
    inner.goal_activity.notify_waiters();
    if let Some(hold) = hold {
        goal::schedule_hold_timeout(inner, hold);
    }
    let Some(turn_id) = turn_id else { return };
    let event = if interrupted {
        HarnessEvent::TurnAborted { turn_id }
    } else if let Some(error) = activation_error {
        HarnessEvent::TurnFailed { turn_id, error }
    } else if status == "failed" {
        HarnessEvent::TurnFailed {
            turn_id,
            error: failure(),
        }
    } else if !matches!(status, "completed" | "interrupted" | "cancelled") {
        HarnessEvent::TurnFailed {
            turn_id,
            error: terminal_failure(),
        }
    } else {
        HarnessEvent::TurnCompleted { turn_id }
    };
    emit_event(inner, event).await;
}

async fn complete_item(inner: &Arc<Inner>, item: &Value, carried_parent: Option<String>) {
    let Some(item_id) = string(item, "id") else {
        return;
    };
    let parent_item_id = carried_parent
        .or_else(|| parent_item_id(item))
        .or_else(|| lock(&inner.state).item_parents.get(&item_id).cloned());
    match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "plan" if parent_item_id.is_none() => {
            if let Some(markdown) = string(item, "text").filter(|text| !text.trim().is_empty()) {
                emit_event(inner, HarnessEvent::ProposedPlan { item_id, markdown }).await;
            }
        }
        "agentMessage" => {
            let event = if parent_item_id.is_none()
                && let Some(questions) = message_questions(item)
            {
                HarnessEvent::MessageQuestions {
                    message_id: item_id.clone(),
                    questions,
                }
            } else {
                HarnessEvent::TextFinal {
                    message_id: item_id.clone(),
                    text: string(item, "text").unwrap_or_default(),
                    parent_item_id,
                }
            };
            emit_event(inner, event).await;
            lock(&inner.state).item_parents.remove(&item_id);
        }
        "reasoning" => {
            let text = text_parts(item.get("summary"))
                .into_iter()
                .chain(text_parts(item.get("content")))
                .collect::<Vec<_>>()
                .join("\n");
            emit_event(
                inner,
                HarnessEvent::ReasoningFinal {
                    message_id: item_id.clone(),
                    text,
                    parent_item_id: parent_item_id.clone(),
                },
            )
            .await;
            lock(&inner.state).item_parents.remove(&item_id);
        }
        kind if is_step(kind) => {
            let action = match action_of(item) {
                Ok(action) => action.map(|(_, action)| action),
                Err(message) => {
                    protocol_violation(inner, message).await;
                    return;
                }
            };
            let started = {
                let mut state = lock(&inner.state);
                if state.items.contains_key(&item_id) {
                    Ok(None)
                } else if !state.items_seen.insert(item_id.clone()) {
                    Err(format!(
                        "Codex reused completed itemId {item_id:?} in one turn"
                    ))
                } else if let Some(action) = action {
                    if let Some(parent_item_id) = parent_item_id.as_ref() {
                        state
                            .item_parents
                            .insert(item_id.clone(), parent_item_id.clone());
                    }
                    state.items.insert(item_id.clone(), action.clone());
                    Ok(Some(action))
                } else {
                    Ok(None)
                }
            };
            let started = match started {
                Ok(started) => started,
                Err(message) => {
                    protocol_violation(inner, message).await;
                    return;
                }
            };
            if let Some(action) = started {
                emit_event(
                    inner,
                    HarnessEvent::ItemStarted {
                        item_id: item_id.clone(),
                        action,
                        parent_item_id: parent_item_id.clone(),
                    },
                )
                .await;
            }
            emit_event(inner, step_completed(item, item_id.clone(), parent_item_id)).await;
            let mut state = lock(&inner.state);
            state.items.remove(&item_id);
            state.item_parents.remove(&item_id);
        }
        _ => {}
    }
}

fn step_completed(item: &Value, item_id: String, parent_item_id: Option<String>) -> HarnessEvent {
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let outcome = match status {
        "failed" => ItemOutcome::Failed,
        "declined" => ItemOutcome::Declined,
        "interrupted" | "cancelled" => ItemOutcome::Interrupted,
        _ => ItemOutcome::Completed,
    };
    HarnessEvent::ItemCompleted {
        item_id,
        outcome,
        output: if is_visual(item) {
            visual_output(item)
        } else {
            string(item, "aggregatedOutput").or_else(|| string(item, "output"))
        },
        exit_code: item.get("exitCode").and_then(Value::as_i64),
        parent_item_id,
    }
}

fn is_step(kind: &str) -> bool {
    matches!(
        kind,
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "webSearch"
            | "imageView"
            | "plan"
    )
}

fn is_visual(item: &Value) -> bool {
    item["type"] == "mcpToolCall"
        && item["server"] == visuals::SERVER
        && matches!(item["tool"].as_str(), Some("html_preview" | "html_render"))
}

fn visual_output(item: &Value) -> Option<String> {
    let result = &item["result"];
    if let Some(data) = result
        .get("structuredContent")
        .filter(|data| data.is_object())
    {
        return Some(data.to_string());
    }
    string(&item["error"], "message").or_else(|| {
        result["content"]
            .as_array()?
            .iter()
            .find(|part| part["type"] == "text")
            .and_then(|part| string(part, "text"))
    })
}

fn action_of(item: &Value) -> Result<Option<(String, HarnessAction)>, String> {
    let Some(id) = string(item, "id") else {
        return Ok(None);
    };
    let Some(kind) = item.get("type").and_then(Value::as_str) else {
        return Ok(None);
    };
    if is_visual(item) {
        return Ok(visuals::action(
            item["tool"].as_str().unwrap_or_default(),
            &item["arguments"],
        )
        .map(|action| (id, action)));
    }
    let action = match kind {
        "commandExecution" => HarnessAction::Command {
            command: string(item, "command").unwrap_or_else(|| "command".to_owned()),
            cwd: string(item, "cwd"),
        },
        "fileChange" => HarnessAction::FileChange {
            changes: file_changes(item)?,
        },
        kind if is_step(kind) => HarnessAction::Tool {
            name: kind.to_owned(),
            input: item.clone(),
        },
        _ => return Ok(None),
    };
    Ok(Some((id, action)))
}

fn file_changes(value: &Value) -> Result<Vec<FileChange>, String> {
    let Some(changes) = value.get("changes").and_then(Value::as_array) else {
        return Err("Codex sent an incomplete file-change list. No partial approval was shown; retry the turn.".to_owned());
    };
    if changes.is_empty() {
        return Err("Codex sent an incomplete file-change list. No partial approval was shown; retry the turn.".to_owned());
    }
    changes
        .iter()
        .map(|change| {
            let Some(path) = string(change, "path").filter(|path| !path.trim().is_empty()) else {
                return Err("Codex sent an incomplete file-change list. No partial approval was shown; retry the turn.".to_owned());
            };
            let raw_kind = change.get("kind");
            let (kind, move_path) =
                if let Some(legacy_move) = raw_kind.and_then(|kind| kind.get("move")) {
                    let target = legacy_move
                        .get("path")
                        .unwrap_or(legacy_move)
                        .as_str()
                        .map(str::to_owned);
                    (FileChangeKind::Update, target)
                } else {
                    let name = raw_kind
                        .and_then(|kind| kind.as_str().or_else(|| kind.get("type")?.as_str()));
                    match name {
                        Some("add" | "create") => (FileChangeKind::Add, None),
                        Some("delete") => (FileChangeKind::Delete, None),
                        Some("update") => (
                            FileChangeKind::Update,
                            raw_kind
                                .and_then(|kind| kind.get("move_path")?.as_str())
                                .map(str::to_owned),
                        ),
                        _ => (FileChangeKind::Update, None),
                    }
                };
            Ok(FileChange {
                path,
                kind,
                move_path,
            })
        })
        .collect()
}

fn is_credential_file(path: &str) -> bool {
    let path = std::path::Path::new(path);
    path.is_absolute()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("turn-"))
            .is_some_and(|nonce| nonce.len() == 64 && nonce.bytes().all(|c| c.is_ascii_hexdigit()))
}

// Codex also sends a Markdown fallback in text. Only replace it when the whole
// structured batch is usable. Ordinary async progress messages still use text.
fn message_questions(item: &Value) -> Option<Vec<HarnessQuestion>> {
    if item["delivery"] != "async" {
        return None;
    }
    let entries = item["questions"]
        .as_array()
        .filter(|items| !items.is_empty())?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let options = match &entry["options"] {
                Value::Null => Vec::new(),
                Value::Array(labels) => labels
                    .iter()
                    .map(|value| {
                        let label = value.as_str().filter(|label| !label.trim().is_empty())?;
                        Some(QuestionOption {
                            label: label.to_owned(),
                            description: None,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
                _ => return None,
            };
            Some(HarnessQuestion {
                id: index.to_string(),
                question: string(entry, "title").filter(|title| !title.trim().is_empty())?,
                header: None,
                options,
                multi_select: false,
                secret_file: false,
            })
        })
        .collect()
}

fn questions(params: &Value) -> Vec<HarnessQuestion> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let id = string(question, "id")?;
            Some(HarnessQuestion {
                id,
                question: string(question, "question").unwrap_or_default(),
                header: string(question, "header"),
                options: question
                    .get("options")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|option| {
                        Some(QuestionOption {
                            label: string(option, "label")?,
                            description: string(option, "description"),
                        })
                    })
                    .collect(),
                secret_file: false,
                multi_select: question
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn text_parts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| match part {
            Value::String(text) => Some(text.clone()),
            Value::Object(object) => object
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod visual_tests {
    use super::*;

    #[test]
    fn native_chart_keeps_its_reference_through_redaction_and_omits_page_bytes() {
        let data = json!({"htmlRender": {
            "attachmentId": "html-5cd44a6208f735438b3f3ac09bb33572",
            "title": "Visits", "height": 388,
        }});
        let mut item = json!({
            "type":"mcpToolCall", "id":"call", "server":"atelier_visuals", "tool":"html_render",
            "arguments": {"title":"Visits", "height":388, "html":"<svg>source</svg>"},
            "result": {"structuredContent": data}
        });
        let (id, action) = action_of(&item).unwrap().unwrap();
        assert_eq!(id, "call");
        assert_eq!(
            action,
            HarnessAction::Tool {
                name: "mcp__atelier_visuals__html_render".to_owned(),
                input: json!({"title":"Visits", "height":388}),
            }
        );
        let output = visual_output(&item).unwrap();
        assert_eq!(
            hoh_external_harness::redact::redact(&output),
            data.to_string()
        );
        item["tool"] = json!("html_preview");
        item["result"] = json!({"content":[
            {"type":"image","data":"png bytes"},{"type":"text","text":"details"}
        ]});
        assert_eq!(visual_output(&item).as_deref(), Some("details"));
        item["server"] = json!("other");
        assert!(!is_visual(&item));
    }
}
