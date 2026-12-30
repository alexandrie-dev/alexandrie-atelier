//! The session driven by an external harness: an [`Agent`] whose turns run in the harness. Its
//! events are written to the session log in the agent loop's shapes, its permission requests go
//! through the destructive classifier and the approval service, its questions through the
//! user-questions service.

use std::collections::{HashMap, HashSet};
#[cfg(not(windows))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use hoh_agent::conversation_memory::recall_context;
use hoh_agent::{
    Agent, AgentAssistantStream, AgentError, AgentOptions, AgentStatus, AgentStatusChanged,
    AssistantStreamFrame, AssistantStreamOutcome, CancelCauseError, CancelOptions,
    DELEGATED_COMPLETION_STEER, DelegatedCompletionSteer, Inbox, InboxState, InboxTarget,
    MaintenanceFuture, MaintenanceTask, Model, ModelSelection, emit_agent_event,
};
use hoh_destructive_classifier::Question;
#[cfg(not(windows))]
use hoh_destructive_classifier::command_reach;
use hoh_error::{BoxError, SharedError};
use hoh_kernel::{Context, Disposer};
use hoh_llm::{
    AssistantProviderMetadata, ContentBlock, LlmAttemptId, MessageId, NewAssistantMessage,
    StreamChunk, ToolCallBlock, ToolCallId, ToolResultMessageInput, UserMessage,
    create_assistant_message, create_tool_result_message,
};
use hoh_scope::ScopeKey;
use hoh_session::{
    AgentCancelCause, Session, SessionEvent, SessionId, SessionSeq, Sessions, SurfaceIntent,
    SurfaceOp, append_plugin_record,
};
use hoh_timeout::{AbortController, AbortSignal};
use hoh_user_approval::{ApprovalOutcome, ApprovalRequest, DisplayReason};
use hoh_user_questions::{AskUserQuestionItem, AskUserQuestionOption, AskUserQuestionRequest};
use hoh_util_values::js_json_stringify;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::contract::{
    AccessMode, ApprovalDecision, ApprovalMode, EndReason, FileChange, FileChangeKind,
    HarnessAction, HarnessBackgroundTask, HarnessEvent, HarnessFailure, HarnessGoal,
    HarnessGoalStatus, HarnessPolicy, HarnessQuestion, HarnessResponse, HarnessSubagentItem,
    HarnessSubagentStatus, HarnessSubagentUpdate, HarnessTelemetry, HarnessTelemetryRecord,
    HarnessWorkflowProgress, InteractionMode, ItemOutcome, NativeSessionId, NetworkAccess,
    PromptImage, PromptParams, QuestionAnswer, RespondParams, SUBAGENT_RECORD, SandboxMode,
    StartParams, TELEMETRY_RECORD, code,
};
use crate::executor::{BINDING_RECORD, Launched, Shared, supports_fresh_context};
use crate::harness::HarnessSession;
use crate::redact::{ready_to_show, redact, redact_value};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

const MAX_OUTPUT_CHARS: usize = 64 * 1024;
const MAX_HEADLINE_CHARS: usize = 600;
const MAX_DETAILS_CHARS: usize = 3600;
/// Telemetry is durable and provider-controlled: bound every display string, every repeated
/// collection, and the final encoded record before it reaches the session log.
const MAX_TELEMETRY_TEXT_BYTES: usize = 4 * 1024;
const MAX_TELEMETRY_ITEMS: usize = 256;
const MAX_TELEMETRY_RECORD_BYTES: usize = 64 * 1024;

fn telemetry_text(text: &str) -> String {
    let mut text = redact(text);
    if text.len() > MAX_TELEMETRY_TEXT_BYTES {
        let mut end = MAX_TELEMETRY_TEXT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn scrub_subagent_item(item: &mut HarnessSubagentItem) -> bool {
    if item.id.is_empty() || item.id.len() > 1024 {
        return false;
    }
    item.title = item.title.as_deref().map(telemetry_text);
    item.input = item.input.as_deref().map(telemetry_text);
    let mut text = redact(&item.text);
    if text.len() > MAX_OUTPUT_CHARS {
        text.truncate(text.floor_char_boundary(MAX_OUTPUT_CHARS));
    }
    item.text = text;
    true
}

fn scrub_background_task(task: &mut HarnessBackgroundTask) {
    task.task_type = task.task_type.as_deref().map(telemetry_text);
    task.description = task.description.as_deref().map(telemetry_text);
}

fn scrub_workflow_progress(progress: &mut HarnessWorkflowProgress) {
    progress.kind = telemetry_text(&progress.kind);
    progress.title = progress.title.as_deref().map(telemetry_text);
    progress.label = progress.label.as_deref().map(telemetry_text);
    progress.state = progress.state.as_deref().map(telemetry_text);
    progress.phase_title = progress.phase_title.as_deref().map(telemetry_text);
    progress.model = progress.model.as_deref().map(telemetry_text);
    progress.prompt_preview = progress.prompt_preview.as_deref().map(telemetry_text);
    progress.result_preview = progress.result_preview.as_deref().map(telemetry_text);
}

/// Redact only payload display/free-text: provenance and task/message/run ids are identities and
/// must remain byte-for-byte provider values. A repeated collection over the limit is rejected
/// whole, so a complete roster can never become a believable partial snapshot.
fn prepare_telemetry(record: &mut HarnessTelemetryRecord) -> Result<(), &'static str> {
    match &mut record.payload {
        HarnessTelemetry::AssistantUsage { .. } => {}
        HarnessTelemetry::ResultUsage {
            model_usage,
            user_message_uuids,
            origin,
            ..
        } => {
            if model_usage
                .as_ref()
                .is_some_and(|models| models.len() > MAX_TELEMETRY_ITEMS)
            {
                return Err("too many model usage entries");
            }
            if user_message_uuids.len() > MAX_TELEMETRY_ITEMS {
                return Err("too many echoed user message ids");
            }
            if let Some(models) = model_usage {
                for model in models {
                    model.model = telemetry_text(&model.model);
                }
            }
            *origin = origin.as_deref().map(telemetry_text);
        }
        HarnessTelemetry::McpServers { servers } => {
            if servers.len() > MAX_TELEMETRY_ITEMS {
                return Err("too many MCP servers");
            }
            for server in servers {
                server.name = telemetry_text(&server.name);
                server.status = server.status.as_deref().map(telemetry_text);
            }
        }
        HarnessTelemetry::BackgroundTask { update } => {
            if update.workflow_progress.len() > MAX_TELEMETRY_ITEMS {
                return Err("too many workflow progress entries");
            }
            update.subtype = telemetry_text(&update.subtype);
            update.status = update.status.as_deref().map(telemetry_text);
            update.summary = update.summary.as_deref().map(telemetry_text);
            scrub_background_task(&mut update.task);
            for progress in &mut update.workflow_progress {
                scrub_workflow_progress(progress);
            }
        }
        HarnessTelemetry::BackgroundTaskUpdated { patch, .. } => {
            patch.status = patch.status.as_deref().map(telemetry_text);
        }
        HarnessTelemetry::BackgroundTasksSnapshot { tasks } => {
            if tasks.len() > MAX_TELEMETRY_ITEMS {
                return Err("too many background tasks");
            }
            for task in tasks {
                scrub_background_task(task);
            }
        }
    }
    let encoded = serde_json::to_vec(record).map_err(|_| "cannot encode telemetry")?;
    if encoded.len() > MAX_TELEMETRY_RECORD_BYTES {
        return Err("telemetry record is too large");
    }
    Ok(())
}

/// `approval: never` is built in (feature `never-mode`). Off by default until it passes its own
/// review: the slot then refuses to start a native session under `never`, and nothing in the slot
/// answers a permission request by itself. Full access is a different thing: the user's choice in
/// the window ([`AccessMode::Full`]), under which the CLI itself asks nothing.
const NEVER_MODE: bool = cfg!(feature = "never-mode");

/// What the window shows when `approval: never` is refused in this build (CEO, 20.11).
pub(crate) fn never_off(executor: &str) -> String {
    format!(
        "Этот режим пока недоступен для {}: действия идут через подтверждение",
        display_name(executor)
    )
}

/// How each access mode is put to the user, word for word (CEO, 20.11).
pub(crate) fn access_text(executor: &str, access: AccessMode) -> String {
    let name = display_name(executor);
    match access {
        AccessMode::Confirm => format!(
            "Supervised: {name} asks before running commands, editing files, or using the network"
        ),
        AccessMode::AutoAcceptEdits => format!(
            "Auto-accept edits: {name} edits files without asking; commands and expanded access require your approval"
        ),
        AccessMode::AcceptEdits => format!(
            "Accept edits: {name} edits files in the conversation folder without asking; commands and network access require your approval"
        ),
        AccessMode::Auto => format!(
            "Auto: {name} decides what is safe and does it without asking; other actions require your approval"
        ),
        AccessMode::Full => format!("Full access: {name} runs commands without asking"),
    }
}

/// The policy a native session is started with under `access`. [`AccessMode::Confirm`] caps the
/// configured sandbox and automatic network access to the safe default. Claude is the narrow
/// exception: WebFetch/WebSearch stay present but each use is decided through its user permission
/// callback; Codex and every other executor keep this denied network policy. The configuration
/// does not widen what the user chose. [`AccessMode::Full`] runs without the
/// CLI's sandbox and with the network, except a session configured read-only: it stays read-only
/// with its own network (review 232500, item 4; as `hoh-harness-claude` launches it).
pub(crate) fn launch_policy(configured: &HarnessPolicy, access: AccessMode) -> HarnessPolicy {
    match access {
        AccessMode::Full if configured.sandbox == SandboxMode::ReadOnly => HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            approval: ApprovalMode::OnRequest,
            network: configured.network,
        },
        AccessMode::Full => HarnessPolicy {
            sandbox: SandboxMode::FullAccess,
            approval: ApprovalMode::OnRequest,
            network: NetworkAccess::Allowed,
        },
        AccessMode::Confirm
        | AccessMode::AutoAcceptEdits
        | AccessMode::AcceptEdits
        | AccessMode::Auto => HarnessPolicy {
            sandbox: match configured.sandbox {
                SandboxMode::FullAccess => SandboxMode::WorkspaceWrite,
                other => other,
            },
            approval: configured.approval,
            network: NetworkAccess::Denied,
        },
    }
}

/// The executor's name as a word in a sentence: `claude` → `Claude`.
pub(crate) fn display_name(executor: &str) -> String {
    let mut chars = executor.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// What `approval: never` lets pass without a question, word for word as the consent question
/// says it (see [`ExternalAgent::within_workspace`] and the classifier).
const NEVER_RULE: &str = "This applies only to commands whose working folder, argument paths, flag values and redirects stay inside the session folder. It excludes network programs, variables, substitutions, patterns, cd, wrappers and code passed as arguments. The classifier must also find no risk of deletion or overwrite. Creating or editing files inside the session folder can proceed unless it deletes a file or moves a file over an existing one. Other tools, paths outside the folder and requests for more permissions still require approval";
/// How long the end of a turn waits for its approval and question tasks to settle.
const TASK_SETTLE: Duration = Duration::from_secs(10);
/// The `turn/end` error code of a turn whose opening events could not be written.
const TURN_OPEN_FAILED: &str = "turn-open-failed";
const FRESH_BINDING_REQUIRED: &str = "The executor did not create an isolated native conversation.";
/// The model an answer is attributed to when none was selected: the harness's own default.
const DEFAULT_MODEL: &str = "default";
const QUEUE_HOLD_RECORD: &str = "plugin:external-harness/queue-hold";

pub(crate) struct ExternalAgent {
    me: Weak<ExternalAgent>,
    pub(crate) shared: Arc<Shared>,
    id: SessionId,
    session: Session,
    ctx: Context,
    scope_key: ScopeKey,
    options: AgentOptions,
    model: ExternalModel,
    inbox: ExternalInbox,
    recovery_queue_hold: Option<QueueHold>,
    uncertain_steers: Vec<Value>,
    deletion_gate: hoh_agent::DeletionGate,
    status: watch::Sender<AgentStatus>,
    wake: Notify,
    state: Mutex<State>,
    revision: AtomicU64,
}

#[derive(Default)]
struct State {
    last_turn: u64,
    command_outputs: HashMap<String, CommandOutputBuffer>,
    native: Option<NativeSessionId>,
    /// Binding reset in this chat. Seeded history before it is no longer model context.
    fresh_context_boundary: Option<SessionSeq>,
    goal_resume_pending: bool,
    /// The model the last binding record names.
    recorded_model: Option<String>,
    /// The running native session, for teardown.
    control: Option<Arc<dyn HarnessSession>>,
    /// Subagents whose latest journal update is still active in the live process.
    active_subagents: HashSet<String>,
    /// The open turn.
    abort: Option<Arc<AbortController>>,
    claimed_prompt: Option<MessageId>,
    last_started_prompt: Option<MessageId>,
    provider_stop: ProviderStop,
    discard_claimed_input: bool,
    cause: Option<AgentCancelCause>,
    /// A wake asked for work that sits only in the next-step list.
    wake_pending: bool,
    editing_queue: bool,
    recovered_queue: bool,
    /// The input of a turn that could not be opened went back to the inbox: it waits for the
    /// next wake instead of being retried at once.
    held: bool,
    queue_hold: QueueHold,
    /// The session is being unloaded: no turn starts any more.
    closed: bool,
    /// The effort level of the turns (HOH-40): the one the last prompt named, when the harness
    /// has it; a turn without a prompt of its own keeps it.
    effort: Option<String>,
    /// Codex's supported Fast service tier for the next native turn.
    service_tier: Option<String>,
    /// Access snapshotted for the last accepted prompt. A later choice affects only a later
    /// prompt, even when this turn waited in the inbox.
    access: AccessMode,
    /// T3's interaction mode for the current turn. A wake without a prompt keeps it.
    interaction_mode: InteractionMode,
}

#[derive(Clone, Copy, Default)]
struct QueueHold {
    revision: u64,
    held: bool,
}

impl QueueHold {
    fn restore(session: &Session) -> Self {
        session
            .own_events()
            .iter()
            .filter(|event| event.event_type() == QUEUE_HOLD_RECORD)
            .filter_map(|event| {
                let data = event.data();
                if data["sessionId"] != session.id().as_ref() {
                    return None;
                }
                Some(Self {
                    revision: data["revision"].as_u64()?,
                    held: data["held"].as_bool()?,
                })
            })
            .max_by_key(|hold| hold.revision)
            .unwrap_or_default()
    }

    fn set(&mut self, held: bool) -> Option<Self> {
        if self.held == held {
            return None;
        }
        self.held = held;
        self.revision += 1;
        Some(*self)
    }
}

#[derive(Clone, Default)]
struct ProviderStop {
    requested: CancellationToken,
    finished: CancellationToken,
}

struct QueueEdit<'a>(&'a ExternalAgent);

struct ActiveSteeringTurn {
    control: Arc<dyn HarnessSession>,
    signal: AbortSignal,
    turn: u64,
    turn_id: String,
}

impl ActiveSteeringTurn {
    fn ready(&self) -> bool {
        !self.signal.aborted() && self.control.can_steer(&self.turn_id)
    }

    async fn send(
        self,
        session_id: String,
        text: String,
        images: Vec<PromptImage>,
    ) -> Result<(), HarnessFailure> {
        if self.signal.aborted() {
            return Err(HarnessFailure::new(
                code::STEER_REJECTED,
                "The selected turn stopped before steering.",
            ));
        }
        self.control
            .steer(PromptParams {
                session_id,
                turn_id: self.turn_id,
                text,
                images,
            })
            .await
    }
}

fn definite_steer_rejection(error: &HarnessFailure) -> bool {
    matches!(
        error.code.as_str(),
        code::STEER_REJECTED | code::POLICY_UNAVAILABLE
    )
}

impl Drop for QueueEdit<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).editing_queue = false;
        self.0.wake.notify_one();
    }
}

pub(crate) struct NewAgent {
    pub shared: Arc<Shared>,
    pub session: Session,
    pub ctx: Context,
    pub scope_key: ScopeKey,
    pub options: AgentOptions,
    /// The conversation's own model (`None`: the harness's default), never another provider's.
    pub model: Option<String>,
    pub last_turn: u64,
    pub native: Option<NativeSessionId>,
}

fn track_subagent_status(active: &mut HashSet<String>, update: HarnessSubagentUpdate) {
    match update.status {
        Some(
            HarnessSubagentStatus::Pending
            | HarnessSubagentStatus::Running
            | HarnessSubagentStatus::Waiting,
        ) => {
            active.insert(update.id);
        }
        Some(_) => {
            active.remove(&update.id);
        }
        None => {}
    }
}

fn recorded_active_subagents(session: &Session, harness: &str) -> HashSet<String> {
    let mut active = HashSet::new();
    for event in session.snapshot_events(None, None).iter() {
        let data = event.data();
        if event.event_type() == "session/end-seed" && data["inherited"] == true {
            active.clear();
        }
        if event.event_type() == SUBAGENT_RECORD
            && data["harness"].as_str() == Some(harness)
            && let Ok(update) = serde_json::from_value(data["update"].clone())
        {
            track_subagent_status(&mut active, update);
        }
    }
    active
}

fn fresh_context_message_id(event: &SessionEvent) -> Option<&str> {
    (event.event_type() == BINDING_RECORD && event.data()["nativeSessionId"].is_null())
        .then(|| event.data()["freshContextMessageId"].as_str())
        .flatten()
}

// The voice assistant owns an engine thread. Do not select by title, working
// directory or the globally selected executor. No inference or grant on warmup.
fn voice_codex(executor: &str, id: &str) -> bool {
    executor == "codex"
        && id.strip_prefix("voice-assistant-").is_some_and(|suffix| {
            suffix.len() == 36
                && suffix.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
        })
}

const VOICE_MODEL: &str = "gpt-6.2-sol";
const VOICE_EFFORT: &str = "low";
const VOICE_TIER: &str = "ultrafast";

impl ExternalAgent {
    pub(crate) fn new(init: NewAgent) -> Arc<ExternalAgent> {
        init.shared
            .choices
            .serve_prompts(init.session.id().as_ref(), &init.shared.name);
        let access = init.shared.access_for(init.session.id().as_ref());
        let queue = crate::queued_prompts::recover(&init.session, &init.shared.name);
        let mut queue_hold = QueueHold::restore(&init.session);
        let recovered_queue = !queue.pending.is_empty();
        let recovery_queue_hold = if recovered_queue {
            queue_hold.set(true)
        } else {
            None
        };
        let model = ExternalModel {
            provider: init.shared.name.clone(),
            model: Mutex::new(init.model.clone()),
            restart: AtomicBool::new(false),
            log: init.ctx.logger(),
        };
        let active_subagents = if init.native.is_some() {
            recorded_active_subagents(&init.session, &init.shared.name)
        } else {
            HashSet::new()
        };
        let fresh_context_boundary = init
            .session
            .own_events()
            .iter()
            .rev()
            .find(|event| fresh_context_message_id(event).is_some())
            .map(|event| event.seq());
        Arc::new_cyclic(|me| ExternalAgent {
            me: me.clone(),
            id: init.session.id().clone(),
            shared: init.shared,
            session: init.session,
            ctx: init.ctx,
            scope_key: init.scope_key,
            options: init.options,
            model,
            inbox: ExternalInbox {
                state: Mutex::new(InboxState {
                    next_turn: queue.pending,
                    ..InboxState::default()
                }),
            },
            recovery_queue_hold,
            uncertain_steers: queue.uncertain_steers,
            deletion_gate: hoh_agent::DeletionGate::default(),
            status: watch::channel(AgentStatus::Idle).0,
            wake: Notify::new(),
            state: Mutex::new(State {
                last_turn: init.last_turn,
                native: init.native,
                fresh_context_boundary,
                recorded_model: init.model,
                access,
                active_subagents,
                queue_hold,
                recovered_queue,
                ..State::default()
            }),
            revision: AtomicU64::new(0),
        })
    }

    fn as_dyn(&self) -> Option<Arc<dyn Agent>> {
        self.me.upgrade().map(|me| me as Arc<dyn Agent>)
    }

    fn emit_status(&self, status: AgentStatus) {
        let changed = self.status.send_if_modified(|current| {
            if *current == status {
                false
            } else {
                *current = status;
                true
            }
        });
        if changed && let Some(agent) = self.as_dyn() {
            emit_agent_event(&self.shared.ctx, &agent, |agent| AgentStatusChanged {
                agent,
                status,
            });
        }
    }

    fn emit_frame(&self, frame: AssistantStreamFrame) {
        if let Some(agent) = self.as_dyn() {
            emit_agent_event(&self.shared.ctx, &agent, |agent| AgentAssistantStream {
                agent,
                frame,
            });
        }
    }

    /// The next chunk of visible live content. Claude can report a thinking block before it is
    /// allowed to reveal its text; the first empty reasoning chunk still opens T3's live
    /// `Thinking` item, matching ClaudeAdapterV2's `content_block_start` handling.
    fn emit_frame_of(&self, live: &mut LiveText, piece: &str) {
        if piece.is_empty() && (live.kind == LiveKind::Text || live.chunks > 0) {
            return;
        }
        let Some(chunk) = visible_delta(live.kind, piece) else {
            return;
        };
        self.emit_frame(AssistantStreamFrame::Chunk {
            attempt_id: live.attempt_id.clone(),
            revision: live.revision,
            index: live.chunks,
            time: now_ms(),
            chunk,
        });
        live.chunks += 1;
    }

    fn emit_error(&self, turn: u64, step: u64, error: BoxError) {
        if let Some(agent) = self.as_dyn() {
            let error = SharedError::new(error);
            emit_agent_event(&self.shared.ctx, &agent, |agent| AgentError {
                agent,
                turn,
                step,
                error,
            });
        }
    }

    fn interrupt_grace(&self) -> Duration {
        Duration::from_millis(self.shared.config.interrupt_grace_ms)
    }

    fn terminate_grace(&self) -> Duration {
        Duration::from_millis(self.shared.config.terminate_grace_ms)
    }

    /// The conversation's folder, read where it is used: a new chat may still change it; once the
    /// conversation has worked there, a change is refused (`Shared::started_in_folder`).
    fn cwd(&self) -> String {
        crate::executor::session_cwd(&self.shared, &self.session)
    }

    /// The running native session, if any (teardown terminates it).
    pub(crate) fn control(&self) -> Option<Arc<dyn HarnessSession>> {
        lock(&self.state).control.clone()
    }

    /// Record the native id durably with the model it runs, when either is new (`replaces`: a
    /// lost id it replaces).
    fn record_native(&self, id: &NativeSessionId, replaces: Option<&NativeSessionId>) -> bool {
        let model = lock(&self.model.model).clone();
        {
            let state = lock(&self.state);
            if state.native.as_ref() == Some(id)
                && state.recorded_model == model
                && replaces.is_none()
            {
                return true;
            }
        }
        if self.is_retired_native(id) {
            self.ctx.logger().warn(format_args!(
                "{} tried to reinstate a retired native conversation",
                self.shared.name
            ));
            return false;
        }
        let mut data = json!({"harness": self.shared.name, "nativeSessionId": id});
        if let Some(model) = &model {
            data["model"] = json!(model);
        }
        if let Some(lost) = replaces {
            data["replaces"] = json!(lost);
        }
        // Not under the state lock: listeners of the append may call back into the agent.
        match append_plugin_record(&self.session, BINDING_RECORD, data) {
            Ok(_) => {
                let mut state = lock(&self.state);
                if state.native.as_ref() != Some(id) {
                    state.goal_resume_pending = false;
                }
                state.native = Some(id.clone());
                state.recorded_model = model;
            }
            Err(error) => self
                .ctx
                .logger()
                .warn(format_args!("cannot record native session id: {error}")),
        }
        true
    }

    fn is_retired_native(&self, id: &NativeSessionId) -> bool {
        let boundary = lock(&self.state).fresh_context_boundary;
        boundary.is_some_and(|boundary| {
            self.session
                .snapshot_events(None, None)
                .iter()
                .any(|event| {
                    event.seq() < boundary
                        && event.event_type() == BINDING_RECORD
                        && event.data()["nativeSessionId"].as_str() == Some(id.as_ref())
                })
        })
    }

    async fn reset_native_context(
        &self,
        live: &mut Option<LiveSession>,
        message_id: &MessageId,
    ) -> Result<(), BoxError> {
        let events = self.session.own_events();
        let latest = events
            .iter()
            .rev()
            .find(|event| event.event_type() == BINDING_RECORD);
        // If a write failed before the user message, a retry of the same claim keeps its reset.
        let boundary = match latest {
            Some(event) if fresh_context_message_id(event) == Some(message_id.as_ref()) => {
                event.seq()
            }
            _ => append_plugin_record(
                &self.session,
                BINDING_RECORD,
                json!({"harness": self.shared.name, "nativeSessionId": null, "freshContextMessageId": message_id}),
            )?,
        };
        {
            let mut state = lock(&self.state);
            state.fresh_context_boundary = Some(boundary);
            state.native = None;
            state.goal_resume_pending = false;
            state.control = None;
        }
        if let Some(mut old) = live.take() {
            self.shared.forget_launch(self.id.as_ref(), &old.control);
            self.terminate_harness(&mut old).await;
        }
        // Persist the reset before journaling the accepted prompt or starting its provider.
        self.shared.sessions.flush(&self.session).await?;
        Ok(())
    }

    /// Preserve bounded, redacted provider telemetry as an ignorable session record. The
    /// concrete adapter selects typed-safe fields; this common boundary enforces durable-log
    /// safety for every adapter without rewriting provider identities.
    fn record_telemetry(&self, mut record: HarnessTelemetryRecord) {
        if let Err(reason) = prepare_telemetry(&mut record) {
            self.ctx
                .logger()
                .warn(format_args!("dropping harness telemetry: {reason}"));
            return;
        }
        let data = json!({"harness": self.shared.name, "record": record});
        if let Err(error) = append_plugin_record(&self.session, TELEMETRY_RECORD, data) {
            self.ctx
                .logger()
                .warn(format_args!("cannot record harness telemetry: {error}"));
        }
    }

    fn record_subagent(&self, mut update: HarnessSubagentUpdate) {
        if update.id.is_empty() || update.id.len() > 256 {
            return;
        }
        for field in [
            &mut update.title,
            &mut update.model,
            &mut update.prompt,
            &mut update.result,
        ] {
            *field = field.as_deref().map(telemetry_text);
        }
        if update
            .item
            .as_mut()
            .is_some_and(|item| !scrub_subagent_item(item))
        {
            return;
        }
        let data = json!({"harness": self.shared.name, "update": update});
        if let Err(error) = append_plugin_record(&self.session, SUBAGENT_RECORD, data) {
            self.ctx
                .logger()
                .warn(format_args!("cannot record subagent update: {error}"));
            return;
        }
        track_subagent_status(&mut lock(&self.state).active_subagents, update);
    }

    fn interrupt_subagents(&self) {
        let active = std::mem::take(&mut lock(&self.state).active_subagents);
        for id in active {
            self.record_subagent(HarnessSubagentUpdate {
                id,
                status: Some(HarnessSubagentStatus::Interrupted),
                ..Default::default()
            });
        }
    }

    async fn terminate_harness(&self, session: &mut LiveSession) {
        session.control.terminate(self.terminate_grace()).await;
        // The adapter can finish producing child items after its process has already exited.
        // Wait for that terminal frame only for providers that produce this separate history.
        if !session.dead && matches!(self.shared.name.as_str(), "claude" | "codex") {
            let _ = tokio::time::timeout(self.terminate_grace(), async {
                while let Some(event) = session.events.recv().await {
                    match event {
                        HarnessEvent::SubagentUpdated { update } => self.record_subagent(update),
                        HarnessEvent::SessionEnded { .. } => break,
                        _ => {}
                    }
                }
            })
            .await;
        }
        while let Ok(event) = session.events.try_recv() {
            if let HarnessEvent::SubagentUpdated { update } = event {
                self.record_subagent(update);
            }
        }
        self.interrupt_subagents();
    }

    fn forget_harness(&self, session: &mut LiveSession) {
        session.dead = true;
        self.shared
            .forget_launch(self.id.as_ref(), &session.control);
        self.interrupt_subagents();
    }

    fn record_goal(&self, mut goal: Option<HarnessGoal>) {
        let Some(native) = lock(&self.state).native.clone() else {
            return;
        };
        if let Some(goal) = &mut goal {
            goal.objective = redact(&goal.objective).chars().take(4000).collect();
            const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
            goal.tokens_used = goal.tokens_used.min(MAX_SAFE_INTEGER);
            goal.token_budget = goal.token_budget.map(|budget| budget.min(MAX_SAFE_INTEGER));
            goal.time_used_seconds = goal.time_used_seconds.min(MAX_SAFE_INTEGER);
        }
        let data = json!({"nativeSessionId": native, "goal": goal});
        if let Err(error) =
            append_plugin_record(&self.session, "plugin:external-harness/goal", data)
        {
            self.ctx
                .logger()
                .warn(format_args!("cannot record harness goal: {error}"));
        }
    }

    // ---- driver --------------------------------------------------------------------------

    /// Take the next turn's input and open its abort under one lock.
    fn begin_turn(&self) -> Option<(TurnInput, Arc<AbortController>)> {
        let mut state = lock(&self.state);
        if state.closed
            || state.provider_stop.requested.is_cancelled()
            || state.queue_hold.held
            || state.editing_queue
            || (state.held && !state.wake_pending)
        {
            return None;
        }
        let input = self.inbox.take_turn(state.wake_pending);
        state.wake_pending = false;
        if input.messages.is_empty() {
            return None;
        }
        state.held = false;
        let abort = Arc::new(AbortController::new());
        state.abort = Some(abort.clone());
        state.claimed_prompt = input.primary_prompt().map(|message| message.id.clone());
        state.last_started_prompt = state.claimed_prompt.clone();
        state.discard_claimed_input = false;
        state.cause = None;
        Some((input, abort))
    }

    /// Stop starting turns and stop the running one (the session is being unloaded); queued
    /// input stays in the inbox.
    pub(crate) fn close(&self) {
        lock(&self.state).closed = true;
        let _ = self.cancel(
            AgentCancelCause::Disposed,
            CancelOptions { keep_inbox: true },
        );
    }

    fn end_turn(&self) {
        let mut state = lock(&self.state);
        state.command_outputs.clear();
        state.abort = None;
        state.claimed_prompt = None;
        state.cause = None;
    }

    fn cause(&self) -> AgentCancelCause {
        lock(&self.state)
            .cause
            .clone()
            .unwrap_or(AgentCancelCause::User)
    }

    pub(crate) async fn drive(self: Arc<Self>, token: CancellationToken) {
        self.record_queue_hold(self.recovery_queue_hold);
        for receipt in &self.uncertain_steers {
            if let Err(failure) = append_plugin_record(
                &self.session,
                hoh_agent::WINDOW_QUEUE_STEER,
                receipt.clone(),
            ) {
                self.ctx.logger().warn(format_args!(
                    "cannot record an unconfirmed steer: {failure}"
                ));
            }
        }
        // The session store is attached by now. A restored agent has no live
        // process, so settle any active subagents left in the journal by a crash.
        self.interrupt_subagents();
        let mut live: Option<LiveSession> = None;
        if voice_codex(&self.shared.name, self.id.as_ref()) {
            let (access, resume, ready) = {
                let mut state = lock(&self.state);
                state.effort = Some(VOICE_EFFORT.into());
                state.service_tier = Some(VOICE_TIER.into());
                (
                    state.access,
                    state.native.clone(),
                    !state.closed && !state.queue_hold.held,
                )
            };
            // Use the ordinary supervised launch and the existing per-agent live
            // slot. Do not escalate, send a dummy prompt or replace a missing
            // conversation while preparing a session in the background.
            if ready
                && self
                    .policy_for(access)
                    .is_ok_and(|policy| !access.asks() || policy.approval != ApprovalMode::Never)
            {
                self.model.choose(VOICE_MODEL.into());
                let controller = AbortController::new();
                let signal = controller.signal();
                let id = resume.as_ref().map(|id| String::from(id.clone()));
                tokio::select! {
                    () = token.cancelled() => return,
                    result = self.ensure_live(&mut live, &signal, id.as_deref()) => {
                        if result.is_err() {
                            self.ctx.logger().debug(format_args!("Voice preparation deferred to first request"));
                        }
                    }
                }
            }
        }
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if token.is_cancelled() {
                break;
            }
            let stop = lock(&self.state).provider_stop.clone();
            if stop.requested.is_cancelled() {
                self.release_provider(&mut live).await;
                lock(&self.state).provider_stop = ProviderStop::default();
                stop.finished.cancel();
                continue;
            }
            let Some((input, abort)) = self.begin_turn() else {
                self.emit_status(AgentStatus::Idle);
                tokio::select! {
                    () = stop.requested.cancelled() => continue,
                    () = &mut notified => continue,
                    () = token.cancelled() => break,
                    event = async {
                        match live.as_mut() {
                            Some(session) if !session.dead => session.events.recv().await,
                            _ => std::future::pending().await,
                        }
                    } => {
                        if let Some(session) = live.as_mut() {
                            match event {
                                None | Some(HarnessEvent::SessionEnded { .. }) => {
                                    self.forget_harness(session);
                                }
                                Some(HarnessEvent::NativeSession { native_session_id }) => {
                                    if !self.record_native(&native_session_id, None) {
                                        self.terminate_harness(session).await;
                                        self.forget_harness(session);
                                    }
                                }
                                Some(HarnessEvent::GoalChanged { goal }) => self.record_goal(goal),
                                Some(HarnessEvent::SubagentUpdated { update }) => self.record_subagent(update),
                                Some(HarnessEvent::ApprovalRequested { request_id, .. })
                                | Some(HarnessEvent::QuestionAsked { request_id, .. })
                                | Some(HarnessEvent::DelegationRequested { request_id, .. }) => {
                                    let withdrawn = respond(&self, &session.control, request_id, HarnessResponse::Cancelled);
                                    let _ = tokio::time::timeout(self.interrupt_grace(), withdrawn).await;
                                }
                                Some(other) => self.ctx.logger().debug(format_args!(
                                    "dropped a harness event between turns: {}",
                                    js_json_stringify(&redact_value(&json!(other)))
                                )),
                            }
                        }
                    }
                }
                continue;
            };
            self.emit_status(AgentStatus::Running);
            self.run_turn(&mut live, input, &abort, &stop.requested)
                .await;
            self.end_turn();
        }
        self.release_provider(&mut live).await;
        lock(&self.state).provider_stop.finished.cancel();
        self.emit_status(AgentStatus::Idle);
    }

    async fn release_provider(&self, live: &mut Option<LiveSession>) {
        if let Some(mut live) = live.take() {
            self.terminate_harness(&mut live).await;
            self.forget_harness(&mut live);
        } else if let Some(control) = self.control() {
            // A cancellation can arrive while a different launch is replacing the old one.
            control.terminate(self.terminate_grace()).await;
            self.shared.forget_launch(self.id.as_ref(), &control);
            self.interrupt_subagents();
        }
        lock(&self.state).control = None;
    }

    /// Write the opening events of a turn and report how many were accepted on failure.
    fn open_turn(
        &self,
        turn: u64,
        step: u64,
        messages: &[UserMessage],
    ) -> Result<(), (BoxError, usize)> {
        self.session
            .append("turn/start", json!({"turn": turn}), None)
            .map_err(|error| (BoxError::from(error), 0))?;
        self.session
            .append("step/start", json!({"turn": turn, "step": step}), None)
            .map_err(|error| (BoxError::from(error), 1))?;
        for (index, message) in messages.iter().enumerate() {
            let written = 2 + index;
            let data = serde_json::to_value(message).map_err(|error| (error.into(), written))?;
            self.session
                .append("user/message", data, Some(SurfaceIntent::append()))
                .map_err(|error| (BoxError::from(error), written))?;
        }
        Ok(())
    }

    async fn run_turn(
        self: &Arc<Self>,
        live: &mut Option<LiveSession>,
        mut input: TurnInput,
        abort: &Arc<AbortController>,
        force: &CancellationToken,
    ) {
        if let Some(message) = input.primary_prompt().filter(|message| {
            message.source.kind == hoh_agent::DELEGATED_COMPLETION_SOURCE
                && !self.delegated_completion_matches_context(message)
        }) {
            if let Err(error) = self.record_cancelled_prompts(std::slice::from_ref(&message.id)) {
                self.ctx.logger().warn(format_args!(
                    "cannot discard expired delegated result: {error}"
                ));
            }
            return;
        }
        let signal = abort.signal();
        let turn = {
            let mut state = lock(&self.state);
            state.last_turn += 1;
            state.last_turn
        };
        let step = 1;
        let fresh = input.primary_prompt().filter(|message| {
            self.supports_fresh_context()
                && message.source.kind == "user"
                && message.source.data.get("freshContext") == Some(&Value::Bool(true))
        });
        // Pending next-step injections belong to the previous context. Later next-turn prompts
        // stay in the inbox and continue from the new context in their original order.
        let messages = fresh.map_or(input.messages.as_slice(), std::slice::from_ref);
        let reset = match fresh {
            Some(message) => self.reset_native_context(live, &message.id).await,
            None => Ok(()),
        };
        let mut opened = reset
            .map_err(|error| (error, 0))
            .and_then(|_| self.open_turn(turn, step, messages));
        if opened.is_ok()
            && messages
                .iter()
                .any(crate::queued_prompts::is_durable_prompt)
            && let Some(sessions) = self.ctx.get::<Sessions>()
        {
            opened = sessions
                .flush(&self.session)
                .await
                .map(|_| ())
                .map_err(|error| (error.into(), 2 + messages.len()));
        }
        if let Err((error, written)) = opened {
            let message = format!("cannot open turn {turn}: {error}");
            self.ctx.logger().error(format_args!("{message}"));
            let mut state = lock(&self.state);
            state.claimed_prompt = None;
            // Only input without a user/message claim may return to the queue.
            let claimed = written.saturating_sub(2);
            if !state.discard_claimed_input && claimed < messages.len() {
                if claimed > 0 {
                    let retry_from = input.messages.len() - messages.len() + claimed;
                    input.messages.drain(..retry_from);
                }
                self.inbox.give_back(input);
                state.held = true;
            }
            if written == 0 {
                state.last_turn -= 1;
            }
            drop(state);
            let closed = (|| -> Result<(), BoxError> {
                if written >= 2 {
                    self.session
                        .append("step/end", json!({"turn": turn, "step": step}), None)?;
                }
                if written >= 1 {
                    let reason = json!({"kind": "error",
                        "error": {"message": message, "code": TURN_OPEN_FAILED}});
                    self.session.append(
                        "turn/end",
                        json!({"turn": turn, "reason": reason}),
                        None,
                    )?;
                }
                Ok(())
            })();
            if let Err(close_error) = closed {
                self.ctx
                    .logger()
                    .error(format_args!("cannot close turn {turn}: {close_error}"));
            }
            self.emit_error(turn, step, error);
            return;
        }
        self.take_prompt_choices(&input);
        if self.shared.name == "kimi"
            && let Some(selection) = self.model.current()
            && let Err(error) = append_plugin_record(
                &self.session,
                "plugin:external-harness/kimi-turn-model",
                json!({"turn": turn, "model": selection.model}),
            )
        {
            self.ctx.logger().warn(format_args!(
                "cannot record the model for turn {turn}: {error}"
            ));
        }
        let mut log = TurnLog::new(self.clone(), turn, step, signal.clone());
        let outcome = tokio::select! {
            biased;
            () = force.cancelled() => {
                abort.abort_with(CancelCauseError(AgentCancelCause::User));
                log.withdraw_requests();
                TurnOutcome::Aborted
            }
            outcome = self.native_turn(live, &mut log, messages, &signal) => outcome,
        };
        log.finish(matches!(outcome, TurnOutcome::Completed)).await;
        // The harness's own words may carry a secret (a key in an upstream error): masked
        // before they reach the log, the window and the kernel log.
        let outcome = match outcome {
            TurnOutcome::Failed(failure) => TurnOutcome::Failed(HarnessFailure {
                message: redact(&failure.message),
                ..failure
            }),
            other => other,
        };
        let reason = match &outcome {
            TurnOutcome::Completed => json!({"kind": "completed"}),
            TurnOutcome::Aborted => json!({"kind": "aborted", "reason": self.cause()}),
            TurnOutcome::Failed(failure) => {
                json!({"kind": "error", "error": failure})
            }
        };
        let mut end = json!({"turn": turn, "reason": reason});
        if let Some(usage) = log.usage {
            end["usage"] = json!(usage);
        }
        // A Stop arriving with the published terminal event must leave the following queue alone.
        lock(&self.state).claimed_prompt = None;
        let closed = self
            .session
            .append("step/end", json!({"turn": turn, "step": step}), None)
            .and_then(|_| self.session.append("turn/end", end, None));
        if let Err(error) = closed {
            self.ctx
                .logger()
                .error(format_args!("cannot close turn {turn}: {error}"));
        }
        if let TurnOutcome::Failed(failure) = outcome {
            self.emit_error(turn, step, Box::new(failure));
        }
    }

    async fn native_turn(
        self: &Arc<Self>,
        live: &mut Option<LiveSession>,
        log: &mut TurnLog,
        messages: &[UserMessage],
        signal: &AbortSignal,
    ) -> TurnOutcome {
        if signal.aborted() {
            return TurnOutcome::Aborted;
        }
        let required_native_id = messages.iter().find_map(|message| {
            if message.source.kind != hoh_agent::DELEGATED_COMPLETION_SOURCE {
                return None;
            }
            message.source.data.get("parentNativeSessionId")?.as_str()
        });
        let started = tokio::select! {
            biased;
            _ = signal.cancelled() => return TurnOutcome::Aborted,
            started = self.ensure_live(live, signal, required_native_id) => started,
        };
        let lost = match started {
            Ok(lost) => lost,
            Err(failure) => return TurnOutcome::Failed(failure),
        };
        if lost.is_some() {
            log.write_assistant(
                format!(
                    "The previous {} conversation could not be restored. This message will start a new conversation without its earlier context.",
                    self.shared.name
                ),
                false,
                Vec::new(),
                None,
            );
        }
        let Some(session) = live.as_mut() else {
            return TurnOutcome::Failed(HarnessFailure::new(code::CLOSED, "no harness session"));
        };
        let turn_id = format!("{}#{}", self.id, log.turn);
        let images = match prompt_images(&self.ctx, messages, signal).await {
            Ok(images) => images,
            Err(failure) => return TurnOutcome::Failed(failure),
        };
        // The answer to the prompt is awaited together with the events: a harness may stream
        // the turn before it answers, and a stop before the answer must not be lost.
        let text = prompt_text(&self.ctx, messages);
        let current_text_len = text.len();
        let merge_context = messages.iter().find_map(|message| {
            message
                .source
                .data
                .get("mergeBack")?
                .get("context")?
                .as_str()
        });
        let text = if let Some(context) = merge_context {
            format!("{context}\n{text}")
        } else {
            text
        };
        let mut text = if let Some(context) = session.branch_context {
            branch_prompt(
                &self.session.snapshot_events(None, None),
                log.turn,
                text,
                context,
            )
        } else {
            text
        };
        let mut history_prefix_len = text.len() - current_text_len;
        let mut params = PromptParams {
            session_id: self.id.to_string(),
            turn_id: turn_id.clone(),
            text: String::new(),
            images,
        };
        let supports_goals = session.control.supports_goals();
        let stop_ends_process = self.shared.harness.stop_ends_process();
        let goal_prompt = if supports_goals
            && let [message] = messages
            && let Some(command) = standalone_user_text(message)
        {
            params.text = command.to_owned();
            session
                .control
                .goal_prompt(&params, &text[..history_prefix_len])
        } else {
            None
        };
        let is_goal_command = goal_prompt.is_some();
        if !is_goal_command
            && let Some((_, context)) =
                recall_context(&self.ctx, &self.session, messages, signal).await
        {
            // The common adapter path also serves text-only harnesses. Keep the synthetic
            // context out of our stored user message and out of slash-command dispatch.
            text.insert_str(history_prefix_len, &context);
            history_prefix_len += context.len();
        }
        if signal.aborted() {
            // Adapters that end their process on Stop still need the cancellation branch below.
            if !stop_ends_process {
                return TurnOutcome::Aborted;
            }
        } else {
            let checked = match self
                .shared
                .ctx
                .get::<hoh_working_directory::WorkingDirectoryKey>()
            {
                Some(service) => service.verify_for_spawn(&self.session),
                None => hoh_working_directory::verify_session_directory(&self.session, &self.cwd()),
            };
            match checked {
                Ok((cwd, identity)) if cwd == session.cwd && identity == session.cwd_identity => {}
                Ok(_) => {
                    return TurnOutcome::Failed(HarnessFailure::new(
                        code::IO,
                        "Рабочая папка разговора изменилась до отправки сообщения",
                    ));
                }
                Err(error) => {
                    return TurnOutcome::Failed(HarnessFailure::new(
                        code::IO,
                        format!("Рабочая папка разговора недоступна: {error}"),
                    ));
                }
            }
        }
        let mut prompt = goal_prompt.unwrap_or_else(|| {
            params.text = text;
            let prompt = session
                .control
                .prompt_with_history_prefix(params, history_prefix_len);
            Box::pin(async move { prompt.await.map(|()| true) })
        });
        let mut prompted = false;
        let mut prompt_polled = false;
        let mut goal_yield = None;
        let mut goal_active = false;
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            let stopping = deadline.is_some();
            let expiry = tokio::time::sleep_until(deadline.unwrap_or_else(|| {
                tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 3600)
            }));
            tokio::select! {
                biased;
                _ = signal.cancelled(), if stop_ends_process => {
                    log.withdraw_requests();
                    // Nothing of the stopped turn runs on or reaches the next one: that turn
                    // starts the process again and continues the native session. Until then
                    // the window shows no running process.
                    drop(goal_yield);
                    let pending_prompt = (prompt_polled && !prompted && !is_goal_command)
                        .then_some(&mut prompt);
                    let pause = self.pause_goal_on_stop(session, pending_prompt).await;
                    drop(prompt);
                    self.terminate_harness(session).await;
                    *live = None;
                    lock(&self.state).control = None;
                    return match pause {
                        Ok(()) => TurnOutcome::Aborted,
                        Err(error) => TurnOutcome::Failed(HarnessFailure::new(
                            error.code,
                            format!("Stopped the harness, but could not confirm the goal was paused: {}", error.message),
                        )),
                    };
                }
                result = std::future::poll_fn(|cx| {
                    prompt_polled = true;
                    prompt.as_mut().poll(cx)
                }), if !prompted => {
                    prompted = true;
                    match result {
                        Ok(true) => self.accept_branch_context(session),
                        Ok(false) => {} // A goal command did not use the inherited context.
                        Err(failure) => {
                            if supports_goals {
                                self.drain_status_updates(session);
                            }
                            self.forget_harness(session);
                            return if signal.aborted() {
                                TurnOutcome::Aborted
                            } else {
                                TurnOutcome::Failed(failure)
                            };
                        }
                    }
                    if stopping {
                        // Stopped while the harness took the prompt: its turn exists now.
                        self.interrupt(&session.control);
                    }
                    if supports_goals && !stopping {
                        goal_yield = self.yield_goal_to_queued_prompt(&session.control);
                    }
                }
                _ = self.wake.notified(), if supports_goals && prompted && goal_yield.is_none() && !stopping => {
                    goal_yield = self.yield_goal_to_queued_prompt(&session.control);
                }
                result = async { goal_yield.as_mut().expect("queued goal action").await }, if goal_yield.is_some() => {
                    goal_yield = None;
                    if let Err(error) = result {
                        // Restart with the queued command intact if the active process cannot
                        // yield. The error belongs to the turn that could not hand off.
                        session.control.terminate(self.terminate_grace()).await;
                        self.drain_status_updates(session);
                        self.forget_harness(session);
                        return TurnOutcome::Failed(error);
                    }
                }
                event = session.events.recv() => {
                    let Some(event) = event else {
                        self.forget_harness(session);
                        return TurnOutcome::Failed(HarnessFailure::new(
                            code::CLOSED,
                            "the harness event stream ended",
                        ));
                    };
                    if let HarnessEvent::SessionEnded { .. } = &event {
                        self.forget_harness(session);
                    }
                    if stopping && !prompted && is_goal_command
                        && matches!(&event, HarnessEvent::TurnStarted { .. })
                    {
                        self.interrupt(&session.control);
                    }
                    if let HarnessEvent::GoalChanged { goal } = &event {
                        let active = goal.as_ref().is_some_and(|goal| goal.status == HarnessGoalStatus::Active);
                        if active && !goal_active {
                            self.wake.notify_one();
                        }
                        goal_active = active;
                    }
                    if let Some(outcome) = log.apply(event, session, &turn_id) {
                        if log.broken {
                            // It broke the contract: it does not run on (the next turn starts
                            // a new process, asking for a wider policy again).
                            self.terminate_harness(session).await;
                        }
                        if log.broken || !session.control.is_running() {
                            self.forget_harness(session);
                        }
                        return outcome;
                    }
                }
                _ = signal.cancelled(), if !stopping && !stop_ends_process => {
                    log.withdraw_requests();
                    deadline = Some(tokio::time::Instant::now() + self.interrupt_grace());
                    // Before the harness accepts the prompt it has no turn to interrupt: the
                    // interrupt goes out with its answer.
                    if prompted || (is_goal_command && log.opened) {
                        self.interrupt(&session.control);
                    }
                }
                () = expiry, if stopping => {
                    // The native interrupt did not end the turn in time: stop the process.
                    self.terminate_harness(session).await;
                    self.forget_harness(session);
                    return TurnOutcome::Aborted;
                }
            }
        }
    }

    fn accept_branch_context(&self, session: &mut LiveSession) {
        if session.branch_context.take() == Some(BranchContext::Import)
            && let Err(error) = append_plugin_record(&self.session, IMPORT_ACCEPTED, json!({}))
        {
            self.ctx.logger().warn(format_args!(
                "cannot record acceptance of imported context: {error}"
            ));
        }
    }

    fn yield_goal_to_queued_prompt(
        &self,
        control: &Arc<dyn HarnessSession>,
    ) -> Option<BoxFuture<'static, Result<(), HarnessFailure>>> {
        let state = lock(&self.state);
        if state.queue_hold.held {
            return None;
        }
        let inbox = lock(&self.inbox.state);
        let mut batch = inbox.next_step.iter().chain(inbox.next_turn.first());
        let first = batch.next()?;
        let prompt = if batch.next().is_none() {
            standalone_user_text(first)
        } else {
            None
        };
        control.yield_goal(prompt).or_else(|| {
            inbox
                .next_turn
                .iter()
                .skip(1)
                .find_map(|message| control.yield_goal(standalone_user_text(message)))
        })
    }

    fn drain_status_updates(&self, session: &mut LiveSession) {
        for _ in 0..session.events.len() {
            match session.events.try_recv() {
                Ok(HarnessEvent::GoalChanged { goal }) => self.record_goal(goal),
                Ok(HarnessEvent::SubagentUpdated { update }) => self.record_subagent(update),
                _ => {}
            }
        }
    }

    async fn pause_goal_on_stop(
        &self,
        session: &mut LiveSession,
        mut pending_prompt: Option<&mut BoxFuture<'static, Result<bool, HarnessFailure>>>,
    ) -> Result<(), HarnessFailure> {
        let Some(mut pause) = session.control.pause_goal_on_stop() else {
            return Ok(());
        };
        let deadline = tokio::time::sleep(self.interrupt_grace());
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                result = &mut pause => {
                    self.drain_status_updates(session);
                    self.record_goal(result?);
                    return Ok(());
                }
                result = async { pending_prompt.as_mut().expect("pending prompt").await }, if pending_prompt.is_some() => {
                    if matches!(result, Ok(true)) {
                        self.accept_branch_context(session);
                    }
                    pending_prompt = None;
                }
                () = &mut deadline => return Err(HarnessFailure::new(
                    code::PROTOCOL, "The goal pause timed out",
                )),
                event = session.events.recv(), if !session.events.is_closed() || !session.events.is_empty() => {
                    match event {
                        Some(HarnessEvent::GoalChanged { goal }) => self.record_goal(goal),
                        Some(HarnessEvent::SubagentUpdated { update }) => self.record_subagent(update),
                        _ => {}
                    }
                }
            }
        }
    }

    /// Ask the harness to stop its turn (bounded; the caller's deadline decides what follows).
    fn interrupt(&self, control: &Arc<dyn HarnessSession>) {
        let control = control.clone();
        let grace = self.interrupt_grace();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(grace, control.interrupt()).await;
        });
    }

    /// A live native session for the next prompt: the running one, or a new one that continues
    /// the recorded native id (a fresh one when the harness lost it).
    async fn ensure_live(
        self: &Arc<Self>,
        live: &mut Option<LiveSession>,
        signal: &AbortSignal,
        required_native_id: Option<&str>,
    ) -> Result<Option<NativeSessionId>, HarnessFailure> {
        if let Some(session) = live.as_ref() {
            lock(&self.state).goal_resume_pending = session.control.goal_resume_pending();
        }
        if let Some(directories) = self.ctx.get::<hoh_working_directory::WorkingDirectoryKey>() {
            let owner = self
                .as_dyn()
                .ok_or_else(|| HarnessFailure::new(code::CLOSED, "agent is gone"))?;
            directories
                .ensure(&owner, Some(signal))
                .await
                .map_err(|error| {
                    HarnessFailure::new(
                        code::IO,
                        format!("Рабочая папка разговора недоступна: {error}"),
                    )
                })?;
        }
        let (effort, service_tier, interaction_mode) = {
            let state = lock(&self.state);
            (
                state.effort.clone(),
                state.service_tier.clone(),
                state.interaction_mode,
            )
        };
        let current_trust =
            if live.is_some() && matches!(self.shared.name.as_str(), "claude" | "codex") {
                let cwd = self.cwd();
                let (trusted, changed) =
                    if let Some(profile) = self.shared.ctx.get::<hoh_loader::ProfileContextKey>() {
                        crate::trust::status(&profile.dir, std::path::Path::new(&cwd))
                            .await
                            .unwrap_or((false, false))
                    } else {
                        (false, false)
                    };
                if changed {
                    let _ = append_plugin_record(
                        &self.session,
                        "plugin:external-harness/folder-trust-changed",
                        json!({"cwd": cwd, "executor": self.shared.name}),
                    );
                }
                Some(trusted)
            } else {
                None
            };
        if let Some(session) = live.as_mut() {
            while let Ok(event) = session.events.try_recv() {
                match event {
                    HarnessEvent::SessionEnded { .. } => session.dead = true,
                    HarnessEvent::NativeSession { native_session_id } => {
                        if !self.record_native(&native_session_id, None) {
                            session.dead = true;
                            break;
                        }
                    }
                    HarnessEvent::Telemetry { record } => self.record_telemetry(record),
                    HarnessEvent::SubagentUpdated { update } if !session.dead => {
                        self.record_subagent(update)
                    }
                    HarnessEvent::GoalChanged { goal } => self.record_goal(goal),
                    // Outside a turn nobody can be asked: the request is withdrawn, not left
                    // waiting.
                    HarnessEvent::ApprovalRequested { request_id, .. }
                    | HarnessEvent::QuestionAsked { request_id, .. }
                    | HarnessEvent::DelegationRequested { request_id, .. } => {
                        let control = session.control.clone();
                        let withdrawn =
                            respond(self, &control, request_id, HarnessResponse::Cancelled);
                        let _ = tokio::time::timeout(self.interrupt_grace(), withdrawn).await;
                    }
                    // Masked like everything else from the harness: it may quote keys.
                    other => self.ctx.logger().debug(format_args!(
                        "dropped a harness event between turns: {}",
                        js_json_stringify(&redact_value(&json!(other)))
                    )),
                }
            }
            let chosen = session.access != lock(&self.state).access;
            // The window's mode choice ends an idle process outside this driver and forgets its
            // launch (`Shared::retire_idle`); a terminate may say nothing on the events, so the
            // mode being back to this session's does not make the process alive again.
            let retired = self.shared.running_launch_of(self.id.as_ref()).is_none();
            // Another effort level is another process on the same native session, as in T3.
            let other_effort = session.effort != effort;
            let other_service_tier = session.service_tier != service_tier;
            let other_trust =
                current_trust.is_some_and(|trusted| trusted != session.folder_trusted);
            let other_interaction = session.interaction_mode != interaction_mode;
            if session.dead
                || chosen
                || retired
                || other_effort
                || other_service_tier
                || other_trust
                || other_interaction
                || self.model.restart.swap(false, Ordering::SeqCst)
            {
                if let Some(mut old) = live.take() {
                    self.terminate_harness(&mut old).await;
                }
                lock(&self.state).control = None;
            }
        }
        // Revalidate the selected directory before reusing an existing process, too.
        if live.is_some() {
            let (cwd, identity) = match self
                .shared
                .ctx
                .get::<hoh_working_directory::WorkingDirectoryKey>()
            {
                Some(service) => service.verify_for_spawn(&self.session),
                None => hoh_working_directory::verify_session_directory(&self.session, &self.cwd()),
            }
            .map_err(|error| HarnessFailure::new(code::IO, error.to_string()))?;
            if live
                .as_ref()
                .is_some_and(|session| session.cwd == cwd && session.cwd_identity == identity)
            {
                self.require_native_context(required_native_id)?;
                return Ok(None);
            }
            if let Some(mut old) = live.take() {
                self.terminate_harness(&mut old).await;
            }
            lock(&self.state).control = None;
        }
        self.model.restart.store(false, Ordering::SeqCst);
        self.require_native_context(required_native_id)?;
        // Read at every start, from the user's choice in the window only.
        let access = lock(&self.state).access;
        let policy = self.policy_for(access)?;
        // `never` (built only with `never-mode`) is put to the user once per process; full
        // access was already the user's own action in the window, so it is not asked again.
        let escalated = if access.asks() && policy.approval == ApprovalMode::Never {
            self.ask_escalation(&policy, signal).await?;
            true
        } else {
            false
        };
        let resume = lock(&self.state).native.clone();
        let has_fresh_context = lock(&self.state).fresh_context_boundary.is_some();
        let expects_fresh_context = has_fresh_context && resume.is_none();
        let checked_cwd = || -> Result<(String, [u64; 2]), HarnessFailure> {
            match self
                .shared
                .ctx
                .get::<hoh_working_directory::WorkingDirectoryKey>()
            {
                Some(service) => service.verify_for_spawn(&self.session),
                None => hoh_working_directory::verify_session_directory(&self.session, &self.cwd()),
            }
            .map_err(|error| HarnessFailure::new(code::IO, error.to_string()))
        };
        let (cwd, identity) = checked_cwd()?;
        let mut launch_cwd = cwd.clone();
        let mut launch_identity = identity;
        let mut params = StartParams {
            session_id: self.id.to_string(),
            cwd,
            cwd_identity: Some(identity),
            model: lock(&self.model.model).clone(),
            effort: effort.clone(),
            service_tier: service_tier.clone(),
            interaction_mode,
            policy,
            managed_delegation: self.shared.name == "codex"
                && self
                    .shared
                    .ctx
                    .get::<hoh_sdk_jsonrpc_server::HohRpcMethods>()
                    .is_some_and(|registry| registry.supports_model_delegation()),
            resume: resume.clone(),
        };
        let harness = &self.shared.harness;
        let (trusted, changed) = if matches!(self.shared.name.as_str(), "claude" | "codex")
            && let Some(profile) = self.shared.ctx.get::<hoh_loader::ProfileContextKey>()
        {
            crate::trust::status(&profile.dir, std::path::Path::new(&params.cwd))
                .await
                .unwrap_or((false, false))
        } else {
            (false, false)
        };
        if changed {
            let _ = append_plugin_record(
                &self.session,
                "plugin:external-harness/folder-trust-changed",
                json!({"cwd": params.cwd, "executor": self.shared.name}),
            );
        }
        let mut flags = harness.launch_flags_for_turn_and_trust(
            &params.policy,
            access,
            interaction_mode,
            trusted,
        );
        let mut launched_trusted = trusted;
        let (started, lost) = match harness
            .start_with_folder_trust(params.clone(), access, trusted)
            .await
        {
            Err(failure)
                if failure.code == code::SESSION_NOT_FOUND
                    && params.resume.is_some()
                    && required_native_id.is_none() =>
            {
                self.ctx.logger().warn(format_args!(
                    "harness \"{}\" lost native session {:?}: starting a new one",
                    self.shared.name, params.resume
                ));
                params.resume = None;
                let (cwd, identity) = checked_cwd()?;
                launch_cwd = cwd.clone();
                launch_identity = identity;
                params.cwd = cwd;
                params.cwd_identity = Some(identity);
                let trusted = if matches!(self.shared.name.as_str(), "claude" | "codex")
                    && let Some(profile) = self.shared.ctx.get::<hoh_loader::ProfileContextKey>()
                {
                    crate::trust::status(&profile.dir, std::path::Path::new(&params.cwd))
                        .await
                        .map(|v| v.0)
                        .unwrap_or(false)
                } else {
                    false
                };
                flags = harness.launch_flags_for_turn_and_trust(
                    &params.policy,
                    access,
                    interaction_mode,
                    trusted,
                );
                launched_trusted = trusted;
                (
                    harness
                        .start_with_folder_trust(params, access, trusted)
                        .await?,
                    resume,
                )
            }
            started => {
                let started = started?;
                // A resume the harness did not confirm: it started a new native session itself.
                let lost = resume.filter(|_| !started.result.resumed);
                if let Some(lost) = &lost {
                    self.ctx.logger().warn(format_args!(
                        "harness \"{}\" did not continue native session {lost:?}: it started {:?}",
                        self.shared.name, started.result.native_session_id
                    ));
                }
                (started, lost)
            }
        };
        if required_native_id.is_some_and(|expected| {
            !started.result.resumed || expected != started.result.native_session_id.as_ref()
        }) {
            started.session.terminate(self.terminate_grace()).await;
            return Err(HarnessFailure::new(
                code::SESSION_NOT_FOUND,
                "The delegated result belongs to a different Codex conversation.",
            ));
        }
        if (expects_fresh_context && started.result.resumed)
            || self.is_retired_native(&started.result.native_session_id)
        {
            started.session.terminate(self.terminate_grace()).await;
            return Err(HarnessFailure::new(code::PROTOCOL, FRESH_BINDING_REQUIRED));
        }
        if started.result.resumed && lost.is_none() {
            let state = lock(&self.state);
            if state.goal_resume_pending
                && state.native.as_ref() == Some(&started.result.native_session_id)
            {
                started.session.set_goal_resume_pending(true);
            }
        }
        self.record_native(&started.result.native_session_id, lost.as_ref());
        let (effective_access, flags) = started
            .session
            .effective_launch()
            .unwrap_or((access, flags));
        self.shared.record_launch(
            self.id.as_ref(),
            Launched {
                access: effective_access,
                interaction_mode,
                flags,
                session: Arc::downgrade(&started.session),
            },
        );
        match append_plugin_record(
            &self.session,
            "plugin:external-harness/launch",
            json!({
                "runtimeMode": if self.shared.name == "claude" && interaction_mode == InteractionMode::Plan {
                    json!("plan")
                } else {
                    json!(effective_access)
                },
                "interactionMode": interaction_mode,
            }),
        ) {
            Ok(seq) => self.remember_title_route(seq, &started.session),
            Err(error) => self.ctx.logger().warn(format_args!(
                "could not publish the running access mode: {error}"
            )),
        }
        lock(&self.state).control = Some(started.session.clone());
        *live = Some(LiveSession {
            control: started.session,
            events: started.events,
            escalated,
            dead: false,
            branch_context: branch_context(
                &self.session,
                started.result.resumed,
                has_fresh_context,
            ),
            access,
            effort,
            service_tier,
            folder_trusted: launched_trusted,
            interaction_mode,
            cwd: launch_cwd,
            cwd_identity: launch_identity,
        });
        Ok(lost)
    }

    fn require_native_context(&self, expected: Option<&str>) -> Result<(), HarnessFailure> {
        if expected.is_some_and(|id| {
            lock(&self.state)
                .native
                .as_ref()
                .is_none_or(|current| current.as_ref() != id)
        }) {
            return Err(HarnessFailure::new(
                code::SESSION_NOT_FOUND,
                "The delegated result belongs to a different Codex conversation.",
            ));
        }
        Ok(())
    }

    fn delegated_completion_matches_context(&self, message: &UserMessage) -> bool {
        let Some(expected) = message
            .source
            .data
            .get("parentNativeSessionId")
            .and_then(Value::as_str)
        else {
            return false;
        };
        let Some(origin) = message
            .source
            .data
            .get("parentMessageSeq")
            .and_then(Value::as_u64)
        else {
            return false;
        };
        self.require_native_context(Some(expected)).is_ok()
            && self
                .model
                .model
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|model| {
                    message
                        .source
                        .data
                        .get("parentModel")
                        .and_then(Value::as_str)
                        == Some(model.as_ref())
                })
            && !self.session.own_events().iter().any(|event| {
                event.seq().get() > origin
                    && event.event_type() == "turn/end"
                    && event.data()["reason"]["kind"] == "aborted"
                    && event.data()["reason"]["reason"]["kind"] == "user"
            })
    }

    fn remember_title_route(&self, boundary: SessionSeq, native: &Arc<dyn HarnessSession>) {
        if self.shared.name != "codex" {
            return;
        }
        let Some(model) = lock(&self.model.model).clone() else {
            return;
        };
        let session = self.session.clone();
        let shared = self.shared.clone();
        let active = Arc::downgrade(native);
        let observed = native.title_route_fingerprint(model.clone());
        tokio::spawn(async move {
            let Some(fingerprint) = observed.await else {
                return;
            };
            session.atomic(|| {
                let Some(native) = active.upgrade() else { return };
                let id = session.id().as_ref();
                if crate::window::title_route_boundary(&session) != Some(boundary)
                    || !shared.running_session(id).is_some_and(|current| Arc::ptr_eq(&current, &native))
                {
                    return;
                }
                let _ = append_plugin_record(
                    &session,
                    crate::window::TITLE_ROUTE_RECORD,
                    json!({ "sessionId": id, "executor": shared.name, "model": model, "fingerprint": fingerprint }),
                );
            });
        });
    }

    fn capture_prompt_choice(&self, prompt: &UserMessage) -> crate::queued_prompts::QueuedChoice {
        let session = self.id.as_ref();
        if prompt.source.kind == hoh_agent::DELEGATED_COMPLETION_SOURCE {
            let access = self.shared.access_for(session);
            let state = lock(&self.state);
            return crate::queued_prompts::QueuedChoice {
                executor: self.shared.name.clone(),
                prompt: crate::PromptChoice {
                    model: None,
                    effort: state.effort.clone(),
                    service_tier: state.service_tier.clone(),
                    access: Some(access),
                },
                interaction: Some(state.interaction_mode),
            };
        }
        let id = prompt.id.as_ref();
        let choice = self
            .shared
            .choices
            .take_prompt(session, id)
            .unwrap_or_else(|| crate::PromptChoice {
                model: None,
                effort: None,
                service_tier: None,
                access: Some(self.shared.access_for(session)),
            });
        crate::queued_prompts::QueuedChoice {
            executor: self.shared.name.clone(),
            prompt: choice,
            interaction: self.shared.choices.take_interaction(session, id),
        }
    }

    /// The effort level of this turn (HOH-40): the one its own prompt named in `session/prompt`
    /// (none: the harness's own), so a prompt queued behind it does not decide it. A level the
    /// harness does not have is not passed on, and said in the log. A turn whose prompt named
    /// nothing through `session/prompt` (a wake, another method) keeps the last level.
    fn take_prompt_choices(&self, input: &TurnInput) {
        let Some(prompt) = input.primary_prompt() else {
            return;
        };
        let selected = crate::queued_prompts::read_choice(prompt, &self.shared.name)
            .unwrap_or_else(|| self.capture_prompt_choice(prompt));
        let mut choice = selected.prompt;
        if voice_codex(&self.shared.name, self.id.as_ref()) {
            self.model.choose(VOICE_MODEL.into());
            choice.effort = Some(VOICE_EFFORT.into());
            choice.service_tier = Some(VOICE_TIER.into());
        }
        if self.shared.name == "kimi"
            && let Some(model) = choice.model
        {
            self.model.choose(model);
        }
        let effort = choice.effort.filter(|effort| {
            let known = self.shared.harness.accepts_effort(effort);
            if !known {
                self.ctx.logger().warn(format_args!(
                    "harness \"{}\" has no effort level {}: the turn runs without one",
                    self.shared.name,
                    js_json_stringify(&json!(effort))
                ));
            }
            known
        });
        let service_tier = if self.shared.name == "codex" {
            choice
                .service_tier
                .filter(|tier| matches!(tier.as_str(), "fast" | "ultrafast"))
        } else {
            None
        };
        let mut state = lock(&self.state);
        state.effort = effort;
        state.service_tier = service_tier;
        // Unknown external bindings are never widened to a later global choice.
        state.access = choice.access.unwrap_or(AccessMode::Confirm);
        if let Some(mode) = selected.interaction {
            state.interaction_mode = mode;
        }
    }

    /// [`launch_policy`], said in the log when it caps the configuration; `never` without its
    /// build is refused.
    fn policy_for(&self, access: AccessMode) -> Result<HarnessPolicy, HarnessFailure> {
        let configured = self.shared.config.policy;
        if configured.approval == ApprovalMode::Never && !NEVER_MODE {
            // Before any process: checked at every start.
            return Err(HarnessFailure::new(
                code::POLICY_UNAVAILABLE,
                never_off(&self.shared.name),
            ));
        }
        let policy = launch_policy(&configured, access);
        if access.asks() && policy != configured {
            self.ctx.logger().warn(format_args!(
                "the configured policy {} of harness \"{}\" is wider than the access mode the \
                 user chose ({}): started with {}",
                js_json_stringify(&json!(configured)),
                self.shared.name,
                access.as_str(),
                js_json_stringify(&json!(policy))
            ));
        }
        Ok(policy)
    }

    /// Put `approval: never` to the user (a build with `never-mode` only); only `allowed-once`
    /// starts it.
    async fn ask_escalation(
        &self,
        policy: &HarnessPolicy,
        signal: &AbortSignal,
    ) -> Result<(), HarnessFailure> {
        let Some(agent) = self.as_dyn() else {
            return Err(HarnessFailure::new(code::CLOSED, "agent is gone"));
        };
        let headline = format!(
            "Allow {} to run commands and edit files within the session folder without asking? Deletions, overwrites, paths outside the folder and network access still require approval.",
            self.shared.name
        );
        let mut request = ApprovalRequest::new(agent, "external-harness");
        request.reason = Some(format!(
            "{headline}. {NEVER_RULE}. Approval lasts until this executor run ends"
        ));
        request.details = Some(format!(
            "Executor policy: {}",
            js_json_stringify(&json!(*policy))
        ));
        request.display_reason = Some(DisplayReason::new(one_line(&headline)));
        request.signal = Some(signal.clone());
        match self.shared.approval.request(request).await {
            Ok(ApprovalOutcome::AllowedOnce) => Ok(()),
            Ok(outcome) => Err(HarnessFailure::new(
                code::ESCALATION_DENIED,
                format!(
                    "the wider harness policy was not allowed ({})",
                    outcome.as_str()
                ),
            )),
            Err(error) => Err(HarnessFailure::new(
                code::ESCALATION_DENIED,
                format!("the wider harness policy could not be asked: {error}"),
            )),
        }
    }

    /// The step stays inside the session folder: a command run there whose every path-like word
    /// (arguments, option values, assignments, redirections, the program's own path) lies there
    /// and that runs no network program, or adding and changing files there. A command line the
    /// classifier's `command_reach` does not understand, a request for a wider permission or a
    /// tool call never is. Links in the part of a path that exists are followed (on a blocking
    /// thread).
    #[cfg(not(windows))]
    async fn within_workspace(&self, action: HarnessAction) -> bool {
        let base = PathBuf::from(self.cwd());
        let inside_all = move || match &action {
            HarnessAction::Command { command, cwd } => {
                let dir = cwd
                    .as_deref()
                    .map_or_else(|| base.clone(), |cwd| base.join(cwd));
                within(&base, &dir)
                    && command_reach(command).is_some_and(|reach| {
                        reach.network.is_empty()
                            && reach.paths.iter().all(|path| {
                                !path.starts_with('~') && within(&base, &dir.join(path))
                            })
                    })
            }
            HarnessAction::FileChange { changes } => {
                !changes.is_empty()
                    && changes.iter().all(|change| {
                        change.kind != FileChangeKind::Delete
                            && inside(&base, &change.path)
                            && change
                                .move_path
                                .as_deref()
                                .is_none_or(|path| inside(&base, path))
                    })
            }
            HarnessAction::Tool { .. } | HarnessAction::Permission { .. } => false,
        };
        tokio::task::spawn_blocking(inside_all)
            .await
            .unwrap_or(false)
    }

    #[cfg(windows)]
    async fn within_workspace(&self, _action: HarnessAction) -> bool {
        // The reach classifier covers POSIX shell syntax. Windows commands and filesystem
        // redirects need explicit approval until their reach can be established here.
        false
    }

    /// The classifier's question for an action; `None` when it is not dangerous.
    async fn danger(&self, action: &HarnessAction) -> Option<Question> {
        let base = PathBuf::from(self.cwd());
        let classifier = &self.shared.classifier;
        match action {
            HarnessAction::Command { command, cwd } => {
                let cwd = cwd
                    .as_ref()
                    .map_or_else(|| base.clone(), |cwd| base.join(cwd));
                classifier.command(command, Some(cwd)).await
            }
            HarnessAction::FileChange { changes } => {
                let deleted: Vec<String> = changes
                    .iter()
                    .filter(|change| change.kind == FileChangeKind::Delete)
                    .map(|change| change.path.clone())
                    .collect();
                let targets: Vec<String> = changes
                    .iter()
                    .filter_map(|change| change.move_path.clone())
                    .collect();
                // `overwrite` looks at the file system: on a blocking thread, like the command
                // classifier (review 220312, item 6). The question is the same either way.
                let decide = {
                    let classifier = classifier.clone();
                    move || {
                        classifier
                            .deletion(&deleted, Some(&base))
                            .or_else(|| classifier.overwrite(&targets, Some(&base)))
                    }
                };
                let retry = decide.clone();
                match tokio::task::spawn_blocking(decide).await {
                    Ok(question) => question,
                    // The blocking pool refused the task: decide here rather than not at all.
                    Err(_) => retry(),
                }
            }
            HarnessAction::Tool { .. } | HarnessAction::Permission { .. } => None,
        }
    }
}

/// External harnesses read the immutable originals with their normal file tools.
fn prompt_text(ctx: &Context, messages: &[UserMessage]) -> String {
    let store = ctx.get::<hoh_attachment::Attachments>();
    messages
        .iter()
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| {
                    if let Some(file) = block.file() {
                        let path = store.as_ref().and_then(|store| {
                            store.file_host_path(&file.attachment).ok().flatten()
                        });
                        return Some(hoh_llm::file_handle_text(&file.attachment, path.as_deref()));
                    }
                    block.text_value().map(str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn standalone_user_text(message: &UserMessage) -> Option<&str> {
    let [content] = message.content.as_slice() else {
        return None;
    };
    if message.source.kind != "user" {
        return None;
    }
    content.text_value()
}

const IMPORT_ACCEPTED: &str = "plugin:external-harness/import-accepted";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BranchContext {
    Edit,
    Import,
}

fn branch_context(session: &Session, resumed: bool, fresh: bool) -> Option<BranchContext> {
    let header = session.header();
    if fresh || header["isSeeded"] != true {
        return None;
    }
    if header["parentSession"].is_string() {
        return (!resumed).then_some(BranchContext::Edit);
    }
    let first = session.event_at(SessionSeq::default())?;
    if first.event_type() != BINDING_RECORD || !first.data()["importedFrom"].is_string() {
        return None;
    }
    // A native id is journaled at launch, before the first prompt can be refused.
    // Only an accepted prompt consumes the import. Replacing a lost conversation
    // starts over, but renaming the native id or switching models does not.
    if resumed {
        for event in session.own_events().iter().rev() {
            if event.event_type() == IMPORT_ACCEPTED {
                return None;
            }
            if event.event_type() == BINDING_RECORD && event.data()["replaces"].is_string() {
                break;
            }
        }
    }
    Some(BranchContext::Import)
}

/// Pass conversation text as context without invoking inherited tool calls.
/// The edit budget must not silently discard any part of an imported transcript.
fn branch_prompt(
    events: &[Arc<SessionEvent>],
    turn: u64,
    prompt: String,
    context: BranchContext,
) -> String {
    const MAX_HISTORY_BYTES: usize = 64 * 1024;
    let Some(start) = events
        .iter()
        .rposition(|event| event.event_type() == "turn/start" && event.data()["turn"] == turn)
    else {
        return prompt;
    };
    let mut history = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    for event in events[..start].iter().rev() {
        let data = event.data();
        let (role, content) = match event.event_type() {
            "user/message" if data["source"]["kind"] == "user" => ("user", &data["content"]),
            hoh_agent::WINDOW_QUEUE_STEER
                if event.ignorable()
                    && data["status"] == "applied"
                    && data["message"]["source"]["kind"] == "user" =>
            {
                ("user", &data["message"]["content"])
            }
            "assistant/message" if data.get("parentCallId").is_none() => {
                ("assistant", &data["message"]["content"])
            }
            _ => continue,
        };
        for block in content.as_array().into_iter().flatten().rev() {
            let Some(text) = block["text"].as_str().filter(|_| block["type"] == "text") else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            let line = json!({"role": role, "text": text}).to_string();
            if context == BranchContext::Edit && bytes + line.len() + 1 > MAX_HISTORY_BYTES {
                truncated = true;
                break;
            }
            bytes += line.len() + 1;
            history.push(line);
        }
        if truncated {
            break;
        }
    }
    if history.is_empty() {
        return prompt;
    }
    history.reverse();
    let earlier = if truncated {
        " (older messages omitted)"
    } else {
        ""
    };
    format!(
        "Earlier messages in this chat{earlier}, provided as context in JSON lines:\n{}\n\nCurrent user message:\n{prompt}",
        history.join("\n")
    )
}

/// The pictures of a turn's messages (HOH-41), read back from the engine's attachment store: the
/// copy the store made when the window sent the bytes (`session/prompt`, checked there against the
/// store's limits and types), never a file the window named.
async fn prompt_images(
    ctx: &Context,
    messages: &[UserMessage],
    signal: &AbortSignal,
) -> Result<Vec<PromptImage>, HarnessFailure> {
    use base64::Engine as _;
    let mut images = Vec::new();
    for image in messages
        .iter()
        .flat_map(|message| message.content.iter().filter_map(ContentBlock::image))
    {
        let store = ctx.get::<hoh_attachment::Attachments>().ok_or_else(|| {
            HarnessFailure::new(code::HARNESS, "the engine has no attachment store")
        })?;
        let stored = store
            .read_image(&image.attachment, Some(signal))
            .await
            .map_err(|error| {
                HarnessFailure::new(code::HARNESS, format!("an attached picture: {error}"))
            })?;
        images.push(PromptImage {
            media_type: stored.r#ref.media_type.as_str().to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(&stored.data),
            name: stored.r#ref.name.clone(),
        });
    }
    Ok(images)
}

/// One line the window shows as it is, at most [`MAX_HEADLINE_CHARS`] characters: every character
/// the protocol refuses in `humanText` (a control, spacing other than a plain space, an invisible
/// mark such as U+FE0F, U+00A0 or U+200B) becomes a space, and runs of spaces become one. A
/// refused headline would be replaced by the host's fallback without the command.
fn one_line(text: &str) -> String {
    let mut buffer = [0; 4];
    let cleaned: String = text
        .chars()
        .map(|c| {
            let refused =
                hoh_protocol::approval::validate_human_text(c.encode_utf8(&mut buffer)).is_err();
            if refused { ' ' } else { c }
        })
        .collect();
    let words: Vec<&str> = cleaned.split(' ').filter(|word| !word.is_empty()).collect();
    truncate_chars(&words.join(" "), MAX_HEADLINE_CHARS)
}

/// `path` (relative to `base`, or absolute) lies within `base`, as the system would open it.
#[cfg(not(windows))]
fn inside(base: &Path, path: &str) -> bool {
    within(base, &base.join(path))
}

/// `path` lies within `base`, as the system would open it.
#[cfg(not(windows))]
fn within(base: &Path, path: &Path) -> bool {
    match (resolved(base), resolved(path)) {
        (Some(base), Some(path)) => path.starts_with(base),
        _ => false,
    }
}

/// `path` the way the system walks it: each existing part with its links followed before the
/// next, so `..` leaves the real folder a link points to. The part that does not exist yet is
/// kept as written; `..` there, a broken link or an unreadable part give `None` (not judged).
#[cfg(not(windows))]
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut real = PathBuf::new();
    let mut exists = true;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !exists || !real.pop() {
                    return None;
                }
            }
            other => {
                real.push(other);
                if exists {
                    match real.symlink_metadata() {
                        Ok(_) => real = real.canonicalize().ok()?,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            exists = false;
                        }
                        Err(_) => return None,
                    }
                }
            }
        }
    }
    Some(real)
}

/// A question that cannot show the whole action says so where it is always seen: the user must
/// not approve a command whose hidden tail was not read.
fn flag_incomplete(mut question: Question, action: &HarnessAction) -> Question {
    let (complete, size) = match action {
        HarnessAction::Command { command, .. } => (
            question.details.contains(command.as_str()),
            format!("{} characters", command.chars().count()),
        ),
        HarnessAction::Tool { input, .. } => {
            let input = js_json_stringify(input);
            (
                question.details.contains(&input),
                format!("{} characters", input.chars().count()),
            )
        }
        HarnessAction::Permission { description } => (
            question.details.contains(description.as_str()),
            format!("{} characters", description.chars().count()),
        ),
        HarnessAction::FileChange { changes } => (
            question.details.contains(&change_list(changes)),
            format!("{} file changes", changes.len()),
        ),
    };
    if complete {
        return question;
    }
    const SUFFIX: &str = " (partially shown)";
    let room = MAX_HEADLINE_CHARS - SUFFIX.chars().count();
    question.headline = format!("{}{SUFFIX}", truncate_chars(&question.headline, room));
    question.details.push_str(&format!(
        "\n[Partially shown, {size} in total. Approve only if you trust the executor with the entire action.]"
    ));
    question
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Keep the last [`MAX_OUTPUT_CHARS`] characters of `buffer`.
fn keep_tail(buffer: &mut String) {
    let count = buffer.chars().count();
    if count > MAX_OUTPUT_CHARS {
        let skip = count - MAX_OUTPUT_CHARS;
        let start = buffer
            .char_indices()
            .nth(skip)
            .map_or(buffer.len(), |(index, _)| index);
        buffer.replace_range(..start, "");
    }
}

/// How a step appears in the log: the tool name and arguments the window already knows.
fn step_call(action: &HarnessAction) -> (String, Value) {
    match action {
        HarnessAction::Command { command, cwd } => {
            let mut arguments = json!({"command": command});
            if let Some(cwd) = cwd {
                arguments["workdir"] = json!(cwd);
            }
            ("bash".to_owned(), arguments)
        }
        HarnessAction::FileChange { changes } => (
            "edit_file".to_owned(),
            json!({
                "path": changes.first().map(|change| change.path.clone()),
                "changes": changes,
            }),
        ),
        HarnessAction::Tool { name, input } => (name.clone(), input.clone()),
        HarnessAction::Permission { description } => {
            ("permission".to_owned(), json!({"description": description}))
        }
    }
}

/// The question for an action the classifier finds harmless (or cannot judge).
fn plain_question(harness: &str, action: &HarnessAction, reason: Option<&str>) -> Question {
    // The executor by its name as a word (`Claude`), and what it asks for by what it does: the
    // words of a person who never saw a command line.
    let who = display_name(harness);
    let (headline, details) = match action {
        HarnessAction::Command { command, .. } => (
            format!("{who} asks to run: {command}"),
            format!("Command: {command}"),
        ),
        HarnessAction::FileChange { changes } => {
            let shown = match changes.as_slice() {
                [only] => match (&only.move_path, only.kind) {
                    (Some(_), _) => format!("move file {}", only.path),
                    (None, FileChangeKind::Add) => format!("create file {}", only.path),
                    (None, FileChangeKind::Update) => format!("edit file {}", only.path),
                    (None, FileChangeKind::Delete) => format!("delete file {}", only.path),
                },
                _ => {
                    let names: Vec<&str> =
                        changes.iter().map(|change| change.path.as_str()).collect();
                    let more = if names.len() > 4 { " and more" } else { "" };
                    format!(
                        "edit files: {}{more}",
                        names.iter().take(4).copied().collect::<Vec<_>>().join(", ")
                    )
                }
            };
            (format!("{who} asks to {shown}"), change_list(changes))
        }
        HarnessAction::Tool { name, input } => (
            format!("{who} asks to use {name}"),
            format!("Input: {}", js_json_stringify(input)),
        ),
        HarnessAction::Permission { description } => (
            format!("{who} asks for additional permission"),
            description.clone(),
        ),
    };
    let details = match reason {
        Some(reason) => format!("{details}\nExecutor justification: {reason}"),
        None => details,
    };
    // Nothing to add to the headline: the explanation stays empty (the window shows no block).
    Question {
        explanation: String::new(),
        headline: one_line(&headline),
        details: truncate_chars(&details, MAX_DETAILS_CHARS),
    }
}

/// Every change of a file change, one per line: the user approves them all at once.
fn change_list(changes: &[FileChange]) -> String {
    let lines: Vec<String> = changes
        .iter()
        .map(|change| match (&change.move_path, change.kind) {
            (Some(target), _) => format!("move: {} → {target}", change.path),
            (None, FileChangeKind::Add) => format!("create: {}", change.path),
            (None, FileChangeKind::Update) => format!("edit: {}", change.path),
            (None, FileChangeKind::Delete) => format!("delete: {}", change.path),
        })
        .collect();
    format!("Changes:\n{}", lines.join("\n"))
}

/// The tool name an approval request carries for an action.
fn approval_tool(action: &HarnessAction) -> String {
    step_call(action).0
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

fn visible_delta(kind: LiveKind, text: &str) -> Option<StreamChunk> {
    let kind = match kind {
        LiveKind::Text => "text-delta",
        LiveKind::Reasoning => "reasoning-delta",
    };
    serde_json::from_value(json!({"type": kind, "index": 0, "text": text})).ok()
}

pub(crate) struct LiveSession {
    control: Arc<dyn HarnessSession>,
    events: mpsc::Receiver<HarnessEvent>,
    escalated: bool,
    dead: bool,
    branch_context: Option<BranchContext>,
    /// The access mode it was started under: another choice in the window restarts it.
    access: AccessMode,
    /// The effort level it was started with: another one in a prompt restarts it.
    effort: Option<String>,
    service_tier: Option<String>,
    folder_trusted: bool,
    /// The interaction mode it was started with: another prompt mode restarts it.
    interaction_mode: InteractionMode,
    cwd: String,
    cwd_identity: [u64; 2],
}

enum TurnOutcome {
    Completed,
    Aborted,
    Failed(HarnessFailure),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LiveKind {
    Text,
    Reasoning,
}

struct LiveText {
    kind: LiveKind,
    message_id: String,
    attempt_id: LlmAttemptId,
    revision: u64,
    chunks: u64,
    /// The text as the harness sent it; masked when written or shown.
    text: String,
    /// How much of `text` the chunks showed (masked): the rest may still grow into a secret.
    shown: usize,
}

struct OpenItem {
    item_id: String,
    call_seq: SessionSeq,
    parent_item_id: Option<String>,
    command: bool,
    /// A command or a file change: under `approval: never` it runs only after `allow`.
    guarded: bool,
    /// The action it started as (`None`: completed without a start).
    action: Option<HarnessAction>,
    output: String,
}

/// Keep unfinished tokens private until enough output arrives to redact them together.
#[derive(Default)]
struct CommandOutputBuffer {
    pending: String,
    visible: hoh_agent::LiveCommandOutput,
    discontinuity: bool,
}

impl CommandOutputBuffer {
    fn push(&mut self, text: &str) {
        if self.discontinuity {
            return;
        }
        let remaining = MAX_OUTPUT_CHARS - self.pending.len();
        let accepted = text.floor_char_boundary(remaining.min(text.len()));
        self.pending.push_str(&text[..accepted]);
        let ready = ready_to_show(&self.pending, 0);
        self.visible.text.push_str(&redact(&self.pending[..ready]));
        self.pending.drain(..ready);
        if accepted < text.len() {
            self.discontinuity = true;
            self.visible.truncated = true;
            self.pending.clear();
        }
        if self.visible.text.len() > MAX_OUTPUT_CHARS {
            let skip = self
                .visible
                .text
                .ceil_char_boundary(self.visible.text.len() - MAX_OUTPUT_CHARS);
            self.visible.text.drain(..skip);
            self.visible.truncated = true;
        }
    }
}

type OpenQuestions = Arc<Mutex<HashMap<String, (SessionSeq, Option<String>)>>>;

/// Everything one turn writes to the log.
struct TurnLog {
    agent: Arc<ExternalAgent>,
    turn: u64,
    step: u64,
    signal: AbortSignal,
    live: Vec<LiveText>,
    reasoning: Vec<(String, String, Option<String>)>,
    items: Vec<OpenItem>,
    requests: HashMap<String, Arc<AbortController>>,
    tasks: Vec<Disposer>,
    /// Question calls of this turn still without a result, by call id. A question task writes
    /// its result only while the call is here; the end of the turn closes the rest.
    questions: OpenQuestions,
    /// Native message and item ids this turn already settled: a repeated final or completion
    /// is dropped.
    settled: HashSet<String>,
    /// `approval: never`: commands and file changes run only after an allowed request.
    never: bool,
    /// Steps HoH allowed in this turn, by item id, with the action that was allowed (inserted
    /// before the answer is sent).
    allowed: Arc<Mutex<HashMap<String, HarnessAction>>>,
    /// The harness broke the contract: the turn ends and the process is stopped.
    broken: bool,
    /// The harness opened this turn (`turn-started` with its id). A request before that was made
    /// between turns, whenever it reaches HoH: it is withdrawn, nobody is asked.
    opened: bool,
    usage: Option<HarnessUsage>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct HarnessUsage {
    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: u64,
    max_tokens: Option<u64>,
}

impl TurnLog {
    fn new(agent: Arc<ExternalAgent>, turn: u64, step: u64, signal: AbortSignal) -> Self {
        // Under full access the CLI asks nothing: `never`'s rule applies only with confirmation.
        let never = agent.shared.config.policy.approval == ApprovalMode::Never
            && lock(&agent.state).access.asks();
        Self {
            agent,
            turn,
            step,
            signal,
            live: Vec::new(),
            reasoning: Vec::new(),
            items: Vec::new(),
            requests: HashMap::new(),
            tasks: Vec::new(),
            questions: Arc::default(),
            settled: HashSet::new(),
            never,
            allowed: Arc::default(),
            broken: false,
            opened: false,
            usage: None,
        }
    }

    /// A step that ran without the allowed request `approval: never` requires: no `allow` for its
    /// id, or the step started as another action than the one allowed (`ls` asked, `rm` run).
    fn unasked(&self, item_id: &str, guarded: bool, started: Option<&HarnessAction>) -> bool {
        if !self.never || !guarded {
            return false;
        }
        match lock(&self.allowed).get(item_id) {
            None => true,
            Some(allowed) => started.is_some_and(|started| started != allowed),
        }
    }

    /// Record a step the harness ran without asking, and end the turn with the harness stopped.
    fn bypassed(&mut self, item_id: &str, output: Option<String>) -> TurnOutcome {
        self.broken = true;
        if self.settled.insert(format!("item:{item_id}")) {
            let item = match self.items.iter().position(|item| item.item_id == item_id) {
                Some(index) => Some(self.items.remove(index)),
                None => self
                    .write_call(item_id, "step", &json!({}), None)
                    .map(|call_seq| OpenItem {
                        item_id: item_id.to_owned(),
                        call_seq,
                        parent_item_id: None,
                        command: false,
                        guarded: true,
                        action: None,
                        output: String::new(),
                    }),
            };
            if let Some(item) = item {
                let mut text = redact(&output.unwrap_or(item.output));
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str("[The harness ran this step without asking for permission.]");
                self.write_result(
                    item_id,
                    item.call_seq,
                    text,
                    Some(code::APPROVAL_BYPASSED),
                    item.parent_item_id.as_deref(),
                );
            }
        }
        TurnOutcome::Failed(HarnessFailure::new(
            code::APPROVAL_BYPASSED,
            format!(
                "the harness ran step {item_id} without asking for permission (approval: never); \
                 it was stopped"
            ),
        ))
    }

    /// A request id used twice in a turn: the harness would wait for an answer that is not
    /// coming, or take one meant for another request.
    fn repeated(&mut self, request_id: &str) -> TurnOutcome {
        self.broken = true;
        TurnOutcome::Failed(HarnessFailure::new(
            code::PROTOCOL,
            format!("the harness repeated request id {request_id}"),
        ))
    }

    fn warn(&self, what: &str, error: impl std::fmt::Display) {
        self.agent
            .ctx
            .logger()
            .warn(format_args!("turn {}: {what}: {error}", self.turn));
    }

    /// Apply one event; `Some` ends the turn.
    fn apply(
        &mut self,
        event: HarnessEvent,
        session: &LiveSession,
        turn_id: &str,
    ) -> Option<TurnOutcome> {
        match event {
            HarnessEvent::NativeSession { native_session_id } => {
                if !self.agent.record_native(&native_session_id, None) {
                    self.broken = true;
                    return Some(TurnOutcome::Failed(HarnessFailure::new(
                        code::PROTOCOL,
                        FRESH_BINDING_REQUIRED,
                    )));
                }
            }
            HarnessEvent::TurnStarted { turn_id: id } => {
                if id == turn_id {
                    self.opened = true;
                    let target = {
                        let state = lock(&self.agent.state);
                        state
                            .control
                            .as_ref()
                            .filter(|control| control.can_steer(turn_id))
                            .and(state.claimed_prompt.as_ref())
                            .cloned()
                    };
                    if let Some(target) = target {
                        let _ = append_plugin_record(
                            &self.agent.session,
                            "plugin:external-harness/steering-ready",
                            json!({"sessionId": self.agent.id, "messageId": target, "turn": self.turn}),
                        );
                    }
                }
            }
            HarnessEvent::Status { .. } => {}
            HarnessEvent::Telemetry { record } => self.agent.record_telemetry(record),
            HarnessEvent::SubagentUpdated { update } => self.agent.record_subagent(update),
            HarnessEvent::GoalChanged { goal } => self.agent.record_goal(goal),
            HarnessEvent::Usage {
                input_tokens,
                cache_creation_input_tokens,
                cache_read_input_tokens,
                output_tokens,
                max_tokens,
            } => {
                let usage = HarnessUsage {
                    input_tokens,
                    cache_creation_input_tokens,
                    cache_read_input_tokens,
                    output_tokens,
                    max_tokens,
                };
                // Usage is a live projection, not merely turn-end accounting. Persisting the
                // snapshot also broadcasts it through session.event so T3 can repaint its native
                // context component while Claude is still streaming.
                if let Err(error) = append_plugin_record(
                    &self.agent.session,
                    "plugin:hoh/context-usage",
                    json!({"turn": self.turn, "usage": usage}),
                ) {
                    self.warn("cannot record context usage", error);
                }
                self.usage = Some(usage);
            }
            // Sent before the harness took this turn's prompt: the request belongs to the time
            // between turns (after the last turn ended), even when it reaches HoH only now. It is
            // withdrawn like one found before the prompt, never put to the user as this turn's.
            HarnessEvent::ApprovalRequested { request_id, .. }
            | HarnessEvent::QuestionAsked { request_id, .. }
            | HarnessEvent::DelegationRequested { request_id, .. }
                if !self.opened =>
            {
                return self.refuse(session, request_id, "it came before the turn started");
            }
            HarnessEvent::TurnCompleted { turn_id: id } if id == turn_id => {
                return Some(TurnOutcome::Completed);
            }
            HarnessEvent::TurnAborted { turn_id: id } if id == turn_id => {
                return Some(if self.signal.aborted() {
                    TurnOutcome::Aborted
                } else {
                    TurnOutcome::Failed(HarnessFailure::new(
                        code::HARNESS,
                        "The turn was interrupted without a reported reason.",
                    ))
                });
            }
            HarnessEvent::TurnFailed { turn_id: id, error } if id == turn_id => {
                return Some(TurnOutcome::Failed(error));
            }
            HarnessEvent::TurnCompleted { .. }
            | HarnessEvent::TurnAborted { .. }
            | HarnessEvent::TurnFailed { .. } => {
                // A stale end of an earlier turn.
            }
            HarnessEvent::TextDelta {
                message_id,
                text,
                parent_item_id,
            } => self.delta(LiveKind::Text, message_id, &text, parent_item_id.as_deref()),
            HarnessEvent::TextFinal {
                message_id,
                text,
                parent_item_id,
            } => self.final_text(&message_id, text, parent_item_id.as_deref()),
            HarnessEvent::MessageQuestions {
                message_id,
                questions,
            } => {
                if !self.opened || !self.settled.insert(format!("text:{message_id}")) {
                    return None;
                }
                // A notification has no pending native request to close at turn/end.
                let live = self
                    .live
                    .iter()
                    .position(|part| part.kind == LiveKind::Text && part.message_id == message_id)
                    .map(|index| self.live.remove(index));
                let data = json!({
                    "sessionId": self.agent.id, "turn": self.turn, "itemId": message_id,
                    "attemptId": live.as_ref().map(|part| &part.attempt_id),
                    "questions": redact_value(&json!(questions)),
                });
                if let Err(error) = append_plugin_record(
                    &self.agent.session,
                    "plugin:external-harness/message-questions",
                    data,
                ) {
                    self.warn("cannot record message questions", error);
                }
                if let Some(live) = live {
                    self.end_live(live, None);
                }
            }
            HarnessEvent::ReasoningDelta {
                message_id,
                text,
                parent_item_id,
            } => {
                self.delta(
                    LiveKind::Reasoning,
                    message_id.clone(),
                    &text,
                    parent_item_id.as_deref(),
                );
                match self.reasoning.iter_mut().find(|(id, _, parent)| {
                    *id == message_id && parent.as_deref() == parent_item_id.as_deref()
                }) {
                    Some((_, buffer, _)) => {
                        buffer.push_str(&text);
                        keep_tail(buffer);
                    }
                    None => self.reasoning.push((message_id, text, parent_item_id)),
                }
            }
            HarnessEvent::ReasoningFinal {
                message_id,
                text,
                parent_item_id,
            } => {
                if !self.settled.insert(format!("reasoning:{message_id}")) {
                    return None;
                }
                self.reasoning.retain(|(id, _, parent)| {
                    *id != message_id || parent.as_deref() != parent_item_id.as_deref()
                });
                self.reasoning.push((message_id, text, parent_item_id));
            }
            HarnessEvent::ProposedPlan { item_id, markdown } => {
                if self.opened && self.settled.insert(format!("plan:{item_id}")) {
                    if let Err(error) = append_plugin_record(
                        &self.agent.session,
                        "plugin:external-harness/proposed-plan",
                        json!({"turn":self.turn,"itemId":item_id,"markdown":redact(&markdown)}),
                    ) {
                        self.warn("cannot record proposed plan", error);
                    }
                }
            }
            HarnessEvent::ItemStarted {
                item_id,
                action,
                parent_item_id,
            } => self.start_item(item_id, &action, parent_item_id),
            HarnessEvent::ItemOutput {
                item_id,
                text,
                parent_item_id: _,
            } => {
                if let Some(item) = self.items.iter_mut().find(|item| item.item_id == item_id) {
                    item.output.push_str(&text);
                    keep_tail(&mut item.output);
                    let is_command = item.command && item.parent_item_id.is_none();
                    let (guarded, started) = (item.guarded, item.action.clone());
                    if self.unasked(&item_id, guarded, started.as_ref()) {
                        return Some(self.bypassed(&item_id, None));
                    }
                    if is_command {
                        lock(&self.agent.state)
                            .command_outputs
                            .entry(item_id)
                            .or_default()
                            .push(&text);
                    }
                }
            }
            HarnessEvent::ItemCompleted {
                item_id,
                outcome,
                output,
                exit_code,
                parent_item_id,
            } => {
                let ran = matches!(outcome, ItemOutcome::Completed | ItemOutcome::Failed);
                let (guarded, started) =
                    match self.items.iter().find(|item| item.item_id == item_id) {
                        Some(item) => (item.guarded, item.action.clone()),
                        // A completion without a start: a command when it has an exit code.
                        None => (exit_code.is_some(), None),
                    };
                if ran
                    && !self.settled.contains(&format!("item:{item_id}"))
                    && self.unasked(&item_id, guarded, started.as_ref())
                {
                    return Some(self.bypassed(&item_id, output));
                }
                self.complete_item(&item_id, outcome, output, exit_code, parent_item_id);
            }
            HarnessEvent::ApprovalRequested {
                request_id,
                item_id,
                action,
                reason,
                parent_item_id: _,
            } => return self.spawn_approval(session, request_id, item_id, action, reason),
            HarnessEvent::QuestionAsked {
                request_id,
                questions,
                parent_item_id,
            } => return self.spawn_question(session, request_id, questions, parent_item_id),
            HarnessEvent::DelegationRequested {
                request_id,
                call_id,
                task,
                title,
                wait_timeout_ms,
            } => {
                return self.spawn_delegation(
                    session,
                    request_id,
                    call_id,
                    task,
                    title,
                    wait_timeout_ms,
                );
            }
            HarnessEvent::RequestResolved { request_id } => {
                if let Some(controller) = self.requests.remove(&request_id) {
                    controller.abort();
                }
            }
            HarnessEvent::SessionEnded {
                reason,
                message,
                exit_code,
            } => {
                let what = match reason {
                    EndReason::Exited => "the harness process exited",
                    EndReason::Crashed => "the harness process crashed",
                    EndReason::StreamClosed => "the harness output stream broke",
                    EndReason::ProtocolError => "the harness broke the contract",
                    EndReason::Terminated => "the harness process was stopped",
                };
                let mut text = what.to_owned();
                if let Some(exit_code) = exit_code {
                    text.push_str(&format!(" (exit code {exit_code})"));
                }
                if let Some(message) = message.filter(|message| !message.is_empty()) {
                    text.push_str(": ");
                    text.push_str(&message);
                }
                return Some(TurnOutcome::Failed(HarnessFailure::new(code::CLOSED, text)));
            }
        }
        None
    }

    fn delta(
        &mut self,
        kind: LiveKind,
        message_id: String,
        text: &str,
        parent_item_id: Option<&str>,
    ) {
        let settled = match kind {
            LiveKind::Text => "text",
            LiveKind::Reasoning => "reasoning",
        };
        if self.settled.contains(&format!("{settled}:{message_id}")) {
            return;
        }
        // The window-only live stream has no parent field. Never flatten a subagent delta into
        // the root answer; its authoritative `text-final` is recorded below with `parentCallId`.
        if parent_item_id.is_some() {
            return;
        }
        let index = match self
            .live
            .iter()
            .position(|live| live.kind == kind && live.message_id == message_id)
        {
            Some(index) => index,
            None => {
                let attempt_id = LlmAttemptId::from(format!(
                    "{}:{}:{}:{}",
                    self.agent.id, self.turn, settled, message_id
                ));
                let revision = self.agent.revision.fetch_add(1, Ordering::Relaxed) + 1;
                self.agent.emit_frame(AssistantStreamFrame::Start {
                    attempt_id: attempt_id.clone(),
                    revision,
                    turn: self.turn,
                    step: self.step,
                });
                self.live.push(LiveText {
                    kind,
                    message_id,
                    attempt_id,
                    revision,
                    chunks: 0,
                    text: String::new(),
                    shown: 0,
                });
                self.live.len() - 1
            }
        };
        let live = &mut self.live[index];
        live.text.push_str(text);
        // A tail that may still be the start of a secret waits for the next chunk or the end.
        let cut = ready_to_show(&live.text, live.shown);
        let piece = redact(&live.text[live.shown..cut]);
        live.shown = cut;
        self.agent.emit_frame_of(live, &piece);
    }

    fn final_text(&mut self, message_id: &str, text: String, parent_item_id: Option<&str>) {
        if !self.settled.insert(format!("text:{message_id}")) {
            return;
        }
        let live = parent_item_id
            .is_none()
            .then(|| {
                self.live
                    .iter()
                    .position(|live| live.kind == LiveKind::Text && live.message_id == message_id)
                    .map(|index| self.live.remove(index))
                    .map(|live| self.shown_whole(live))
            })
            .flatten();
        let seq = self.write_assistant(text, false, Vec::new(), parent_item_id);
        if let Some(live) = live {
            self.end_live(live, seq);
        }
    }

    /// Append one `assistant/message`: the pending reasoning, `text`, then the tool calls it
    /// advertises; `None` when there is nothing to write.
    fn write_assistant(
        &mut self,
        text: String,
        interrupted: bool,
        calls: Vec<ContentBlock>,
        parent_item_id: Option<&str>,
    ) -> Option<SessionSeq> {
        let mut content = Vec::new();
        let mut reasoning = Vec::new();
        let mut reasoning_ids = Vec::new();
        let mut other_reasoning = Vec::new();
        for (message_id, text, parent) in self.reasoning.drain(..) {
            if parent.as_deref() == parent_item_id {
                reasoning_ids.push(message_id);
                if !text.is_empty() {
                    reasoning.push(text);
                }
            } else {
                other_reasoning.push((message_id, text, parent));
            }
        }
        self.reasoning = other_reasoning;
        if !reasoning.is_empty() {
            content.push(ContentBlock::reasoning(redact(&reasoning.join("\n\n"))));
        }
        if !text.is_empty() {
            content.push(ContentBlock::text(redact(&text)));
        }
        content.extend(calls);
        if content.is_empty() {
            if parent_item_id.is_none() {
                for message_id in reasoning_ids {
                    self.finish_live(LiveKind::Reasoning, &message_id, None);
                }
            }
            return None;
        }
        let message = create_assistant_message(NewAssistantMessage {
            content,
            source: AssistantProviderMetadata {
                provider: self.agent.shared.name.clone(),
                model: lock(&self.agent.model.model)
                    .clone()
                    .filter(|model| !model.is_empty())
                    .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
                replay_state: None,
            },
        });
        // `stream` is the loop's record of model chunks (a settlement field the store checks on
        // reload); the harness's own stream is not kept.
        let mut data = json!({"turn": self.turn, "step": self.step, "stream": []});
        match serde_json::to_value(&message) {
            Ok(message) => data["message"] = message,
            Err(error) => {
                self.warn("cannot encode the answer", error);
                return None;
            }
        }
        if interrupted {
            data["interrupted"] = json!(true);
        }
        if let Some(parent_item_id) = parent_item_id {
            data["parentCallId"] = json!(parent_item_id);
        }
        let seq = match self.agent.session.append(
            "assistant/message",
            data,
            Some(SurfaceIntent::append()),
        ) {
            Ok(event) => Some(event.seq()),
            Err(error) => {
                self.warn("cannot record the answer", error);
                None
            }
        };
        if parent_item_id.is_none() {
            for message_id in reasoning_ids {
                self.finish_live(LiveKind::Reasoning, &message_id, seq);
            }
        }
        seq
    }

    fn finish_live(&mut self, kind: LiveKind, message_id: &str, seq: Option<SessionSeq>) {
        let Some(index) = self
            .live
            .iter()
            .position(|live| live.kind == kind && live.message_id == message_id)
        else {
            return;
        };
        let live = self.live.remove(index);
        let live = self.shown_whole(live);
        self.end_live(live, seq);
    }

    /// The rest of a live text the wait for a whole word held back, shown before the answer is
    /// recorded: the window puts the recorded answer in the place of the live text it has seen, so
    /// a piece after the record would show the answer twice (pilot 22.11: a one-word «ok1» is held
    /// back whole until its final).
    fn shown_whole(&self, mut live: LiveText) -> LiveText {
        let rest = redact(&live.text[live.shown..]);
        self.agent.emit_frame_of(&mut live, &rest);
        live.shown = live.text.len();
        live
    }

    /// The end of a live text, [`shown_whole`](Self::shown_whole) already.
    fn end_live(&self, live: LiveText, seq: Option<SessionSeq>) {
        self.agent.emit_frame(AssistantStreamFrame::End {
            attempt_id: live.attempt_id.clone(),
            revision: live.revision,
            index: live.chunks,
            outcome: match seq {
                Some(seq) => AssistantStreamOutcome::Committed {
                    event_type: "assistant/message",
                    seq,
                },
                None => AssistantStreamOutcome::Abandoned,
            },
        });
    }

    fn start_item(
        &mut self,
        item_id: String,
        action: &HarnessAction,
        parent_item_id: Option<String>,
    ) {
        if self.settled.contains(&format!("item:{item_id}"))
            || self.items.iter().any(|item| item.item_id == item_id)
        {
            return;
        }
        let (name, arguments) = step_call(action);
        let Some(call_seq) =
            self.write_call(&item_id, &name, &arguments, parent_item_id.as_deref())
        else {
            return;
        };
        self.items.push(OpenItem {
            item_id,
            call_seq,
            parent_item_id,
            command: matches!(action, HarnessAction::Command { .. }),
            guarded: matches!(
                action,
                HarnessAction::Command { .. } | HarnessAction::FileChange { .. }
            ),
            action: Some(action.clone()),
            output: String::new(),
        });
    }

    /// Record a step as the loop does: an `assistant/message` advertising the call (with the
    /// reasoning that led to it), then `tool/call`. The stored log accepts no call it was not
    /// told of; every advertised call gets its `tool/result` before `step/end`.
    fn write_call(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &Value,
        parent_item_id: Option<&str>,
    ) -> Option<SessionSeq> {
        let arguments = js_json_stringify(&redact_value(arguments));
        let call = ContentBlock::from(ToolCallBlock {
            id: ToolCallId::from(call_id),
            name: name.to_owned(),
            arguments: arguments.clone(),
        });
        self.write_assistant(String::new(), false, vec![call], parent_item_id)?;
        let mut data = json!({
            "turn": self.turn,
            "step": self.step,
            "callId": call_id,
            "name": name,
            "arguments": arguments,
        });
        if let Some(parent_item_id) = parent_item_id {
            data["parentCallId"] = json!(parent_item_id);
        }
        match self.agent.session.append("tool/call", data, None) {
            Ok(event) => Some(event.seq()),
            Err(error) => {
                self.warn("cannot record a step", error);
                None
            }
        }
    }

    fn complete_item(
        &mut self,
        item_id: &str,
        outcome: ItemOutcome,
        output: Option<String>,
        exit_code: Option<i64>,
        parent_item_id: Option<String>,
    ) {
        if !self.settled.insert(format!("item:{item_id}")) {
            return;
        }
        let item = match self.items.iter().position(|item| item.item_id == item_id) {
            Some(index) => self.items.remove(index),
            None => {
                // A completion without a start: record the step it completes.
                let Some(call_seq) =
                    self.write_call(item_id, "step", &json!({}), parent_item_id.as_deref())
                else {
                    return;
                };
                OpenItem {
                    item_id: item_id.to_owned(),
                    call_seq,
                    parent_item_id,
                    command: exit_code.is_some(),
                    guarded: exit_code.is_some(),
                    action: None,
                    output: String::new(),
                }
            }
        };
        let mut text = redact(&output.unwrap_or(item.output));
        if item.command
            && let Some(exit_code) = exit_code
        {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("[Command finished with exit code {exit_code}]"));
        }
        if text.is_empty() {
            text = match outcome {
                ItemOutcome::Completed => String::new(),
                ItemOutcome::Failed => "The action failed.".to_owned(),
                ItemOutcome::Declined => "The action was not allowed.".to_owned(),
                ItemOutcome::Interrupted => "The action was interrupted.".to_owned(),
            };
        }
        let code = match outcome {
            ItemOutcome::Completed => None,
            ItemOutcome::Failed => Some("failed"),
            ItemOutcome::Declined => Some("declined"),
            ItemOutcome::Interrupted => Some("interrupted"),
        };
        self.write_result(
            item_id,
            item.call_seq,
            text,
            code,
            item.parent_item_id.as_deref(),
        );
        if item.command {
            lock(&self.agent.state).command_outputs.remove(item_id);
        }
    }

    fn write_result(
        &self,
        call_id: &str,
        call_seq: SessionSeq,
        text: String,
        error: Option<&str>,
        parent_item_id: Option<&str>,
    ) {
        let message = create_tool_result_message(ToolResultMessageInput {
            call_id: ToolCallId::from(call_id),
            content: vec![ContentBlock::text(text)],
            is_error: error.is_some(),
        });
        let mut data = json!({"turn": self.turn, "step": self.step});
        match serde_json::to_value(&message) {
            Ok(message) => data["message"] = message,
            Err(error) => {
                self.warn("cannot encode a step result", error);
                return;
            }
        }
        if let Some(code) = error {
            data["error"] = json!({"name": "ExternalHarnessError", "code": code});
        }
        if let Some(parent_item_id) = parent_item_id {
            data["parentCallId"] = json!(parent_item_id);
        }
        let intent = SurfaceIntent {
            surface_op: Some(SurfaceOp::append()),
            source_event_seqs: Some(vec![call_seq]),
        };
        if let Err(error) = self.agent.session.append("tool/result", data, Some(intent)) {
            self.warn("cannot record a step result", error);
        }
    }

    /// A per-request signal that also follows the turn.
    fn open_request(&mut self, request_id: &str) -> Option<AbortSignal> {
        if self.requests.contains_key(request_id) {
            return None;
        }
        let controller = Arc::new(AbortController::new());
        if self.signal.aborted() {
            controller.abort();
        }
        let signal = AbortSignal::any([controller.signal(), self.signal.clone()]);
        self.requests.insert(request_id.to_owned(), controller);
        Some(signal)
    }

    /// Answer a permission request in a task of its own; `Some` ends the turn (a repeated id).
    fn spawn_approval(
        &mut self,
        session: &LiveSession,
        request_id: String,
        item_id: Option<String>,
        action: HarnessAction,
        reason: Option<String>,
    ) -> Option<TurnOutcome> {
        let Some(signal) = self.open_request(&request_id) else {
            return Some(self.repeated(&request_id));
        };
        let agent = self.agent.clone();
        let control = session.control.clone();
        // Off in this build unless `never-mode` is built in (and then only for a session the
        // user let run without questions).
        let no_questions = NEVER_MODE && session.escalated && self.never;
        let allowed = self.allowed.clone();
        let id = request_id.clone();
        let label = format!("externalHarness.approval({request_id})");
        let task = self.agent.ctx.spawn(label, move |_| async move {
            let request = PermissionRequest {
                request_id,
                item_id,
                action,
                reason,
            };
            answer_approval(agent, control, no_questions, allowed, request, signal).await;
            Ok(())
        });
        match task {
            Ok(task) => {
                self.tasks.push(task);
                None
            }
            Err(error) => Some(self.unserved(&id, error)),
        }
    }

    /// Put a question to the user in a task of its own; `Some` ends the turn (a repeated id).
    fn spawn_question(
        &mut self,
        session: &LiveSession,
        request_id: String,
        questions: Vec<HarnessQuestion>,
        parent_item_id: Option<String>,
    ) -> Option<TurnOutcome> {
        let Some(signal) = self.open_request(&request_id) else {
            return Some(self.repeated(&request_id));
        };
        let call_id = format!("question-{request_id}");
        let Some(call_seq) = self.write_call(
            &call_id,
            "user_question",
            &json!({"questions": questions}),
            parent_item_id.as_deref(),
        ) else {
            // An unrecorded question is not asked; the harness hears so instead of waiting.
            return self.refuse(session, request_id, "the question could not be recorded");
        };
        lock(&self.questions).insert(call_id.clone(), (call_seq, parent_item_id));
        let asked = AskedQuestion {
            agent: self.agent.clone(),
            control: session.control.clone(),
            turn: self.turn,
            step: self.step,
            request_id: request_id.clone(),
            call_id,
            open: self.questions.clone(),
        };
        let label = format!("externalHarness.question({request_id})");
        let task = self.agent.ctx.spawn(label, move |_| async move {
            answer_question(asked, questions, signal).await;
            Ok(())
        });
        match task {
            Ok(task) => {
                self.tasks.push(task);
                None
            }
            Err(error) => Some(self.unserved(&request_id, error)),
        }
    }

    fn spawn_delegation(
        &mut self,
        session: &LiveSession,
        request_id: String,
        call_id: String,
        task: String,
        title: Option<String>,
        wait_timeout_ms: Option<u64>,
    ) -> Option<TurnOutcome> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use hoh_sdk_jsonrpc_server::{HohRpcMethods, ModelDelegationRequest};
        use sha2::{Digest, Sha256};

        let agent = self.agent.clone();
        let prompt_seq = agent
            .session
            .own_events()
            .iter()
            .rev()
            .take_while(|event| event.event_type() != "turn/start")
            .find_map(|event| {
                (event.event_type() == "user/message" && event.data()["source"]["kind"] == "user")
                    .then(|| event.seq().get())
            });
        let (Some(registry), Some(parent), Some(model), Some(parent_message_seq)) = (
            agent.shared.ctx.get::<HohRpcMethods>(),
            agent.as_dyn(),
            agent.model.current(),
            prompt_seq,
        ) else {
            return self.refuse(
                session,
                request_id,
                "there is no active parent prompt or task launcher",
            );
        };
        if agent.shared.name != "codex"
            || model.provider != "codex"
            || !registry.supports_model_delegation()
        {
            return self.refuse(
                session,
                request_id,
                "this harness cannot launch a delegated chat",
            );
        }
        let task = task.trim().to_owned();
        if task.is_empty()
            || task.len() > 32_000
            || call_id.trim().is_empty()
            || call_id.len() > 512
        {
            return self.refuse(
                session,
                request_id,
                "the delegated task or call id is invalid",
            );
        }
        let Some(signal) = self.open_request(&request_id) else {
            return Some(self.repeated(&request_id));
        };
        let provided_title = title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let title = redact(
            provided_title.unwrap_or_else(|| task.lines().next().unwrap_or("Delegated task")),
        );
        let identity = json!([agent.id.as_ref(), parent_message_seq, call_id]).to_string();
        let request = ModelDelegationRequest {
            parent,
            parent_message_seq,
            command_id: format!(
                "codex-{}",
                URL_SAFE_NO_PAD.encode(Sha256::digest(identity.as_bytes()))
            ),
            task_digest: URL_SAFE_NO_PAD.encode(Sha256::digest(task.as_bytes())),
            display_task: truncate_chars(&redact(&task), MAX_DETAILS_CHARS),
            title: title.chars().take(80).collect(),
            task,
            model: model.model,
            cwd: session.cwd.clone(),
            wait_timeout_ms,
            signal: signal.clone(),
        };
        let control = session.control.clone();
        let id = request_id.clone();
        let spawned = agent.ctx.clone().spawn(
            format!("externalHarness.delegate({request_id})"),
            move |_| async move {
                let response = match registry.launch_model_delegation(request).await {
                    Ok(result) => HarnessResponse::Delegation {
                        success: true,
                        content: result.to_string(),
                    },
                    Err(error) => HarnessResponse::Delegation {
                        success: false,
                        content: redact(&error.to_string()),
                    },
                };
                if !signal.aborted() {
                    respond(&agent, &control, request_id, response).await;
                }
                Ok(())
            },
        );
        match spawned {
            Ok(task) => {
                self.tasks.push(task);
                None
            }
            Err(error) => Some(self.unserved(&id, error)),
        }
    }

    /// Withdraw a request the turn cannot serve (`cancelled`, in a task of its own); `Some` ends
    /// the turn when not even that task can start.
    fn refuse(
        &mut self,
        session: &LiveSession,
        request_id: String,
        why: &str,
    ) -> Option<TurnOutcome> {
        self.warn(&format!("request {request_id} is withdrawn"), why);
        let (agent, control) = (self.agent.clone(), session.control.clone());
        let id = request_id.clone();
        let label = format!("externalHarness.withdraw({request_id})");
        let task = self.agent.ctx.spawn(label, move |_| async move {
            respond(&agent, &control, request_id, HarnessResponse::Cancelled).await;
            Ok(())
        });
        match task {
            Ok(task) => {
                self.tasks.push(task);
                None
            }
            Err(error) => Some(self.unserved(&id, error)),
        }
    }

    /// A request no task can serve (the agent's context is going away): the turn ends with the
    /// harness stopped, so it does not wait for an answer that never comes.
    fn unserved(&mut self, request_id: &str, error: impl std::fmt::Display) -> TurnOutcome {
        self.broken = true;
        TurnOutcome::Failed(HarnessFailure::new(
            code::CLOSED,
            format!("cannot serve request {request_id}: {error}"),
        ))
    }

    /// Withdraw every open request (the turn is stopping).
    fn withdraw_requests(&mut self) {
        for (_, controller) in self.requests.drain() {
            controller.abort();
        }
    }

    /// Close what the turn left open: requests, answers being written, steps without results.
    /// After a completed turn a text without its final is the whole text; after a stopped or
    /// failed one it is marked interrupted.
    async fn finish(&mut self, completed: bool) {
        self.withdraw_requests();
        let tasks = std::mem::take(&mut self.tasks);
        let settle = futures_util::future::join_all(tasks.into_iter().map(Disposer::dispose));
        if tokio::time::timeout(TASK_SETTLE, settle).await.is_err() {
            self.warn("requests did not settle", "timeout");
        }
        // Questions still unanswered are closed here, before `step/end`; a late answer finds
        // its call gone and writes nothing.
        let questions = self.questions.clone();
        let mut open = lock(&questions);
        for (call_id, (call_seq, parent_item_id)) in open.drain() {
            self.write_result(
                &call_id,
                call_seq,
                "The question was withdrawn before it was answered.".to_owned(),
                Some("interrupted"),
                parent_item_id.as_deref(),
            );
        }
        drop(open);
        while let Some(index) = self
            .live
            .iter()
            .position(|live| live.kind == LiveKind::Text)
        {
            let live = self.live.remove(index);
            self.settled.insert(format!("text:{}", live.message_id));
            let live = self.shown_whole(live);
            let seq = self.write_assistant(live.text.clone(), !completed, Vec::new(), None);
            self.end_live(live, seq);
        }
        // Reasoning no text followed (a turn of steps only) is kept as a message of its own.
        while let Some(parent_item_id) = self
            .reasoning
            .first()
            .map(|(_, _, parent_item_id)| parent_item_id.clone())
        {
            self.write_assistant(
                String::new(),
                !completed,
                Vec::new(),
                parent_item_id.as_deref(),
            );
        }
        for item in std::mem::take(&mut self.items) {
            self.settled.insert(format!("item:{}", item.item_id));
            self.write_result(
                &item.item_id,
                item.call_seq,
                "The action was interrupted before the harness reported its outcome.".to_owned(),
                Some("interrupted"),
                item.parent_item_id.as_deref(),
            );
        }
    }
}

/// A native permission request, as [`HarnessEvent::ApprovalRequested`] carries it.
struct PermissionRequest {
    request_id: String,
    item_id: Option<String>,
    action: HarnessAction,
    reason: Option<String>,
}

/// Decide a permission request and send the answer. An allowed step's item id is recorded in
/// `allowed` with its action before the answer goes out: the harness may run it, and only it,
/// after the answer.
async fn answer_approval(
    agent: Arc<ExternalAgent>,
    control: Arc<dyn HarnessSession>,
    no_questions: bool,
    allowed: Arc<Mutex<HashMap<String, HarnessAction>>>,
    asked: PermissionRequest,
    signal: AbortSignal,
) {
    let PermissionRequest {
        request_id,
        item_id,
        action,
        reason,
    } = asked;
    let danger = agent.danger(&action).await;
    // The user let this native session run without questions (`approval: never`, allowed in
    // the window): it still asks for anything the classifier finds dangerous, for any request
    // of a wider permission or tool, and for anything outside the session folder. Widening only
    // the sandbox or the network answers nothing by itself.
    let by_itself =
        no_questions && danger.is_none() && agent.within_workspace(action.clone()).await;
    let mut feedback = None;
    let decision = if by_itself {
        Some(ApprovalDecision::Allow)
    } else {
        // A question the classifier raised is a judged one; a plain one is not judged at all.
        let assessed = danger.is_some();
        let question = match (danger, &action) {
            // The classifier names only the dangerous files; the question shows every change.
            (Some(mut question), HarnessAction::FileChange { changes }) => {
                question.details = truncate_chars(&change_list(changes), MAX_DETAILS_CHARS);
                question
            }
            (Some(question), _) => question,
            (None, _) => plain_question(&agent.shared.name, &action, reason.as_deref()),
        };
        let question = flag_incomplete(question, &action);
        // A standing file decision must show every source and destination path in the chat.
        let scope_is_visible = match &action {
            HarnessAction::FileChange { changes } => {
                question.details.contains(&change_list(changes))
                    && changes
                        .iter()
                        .flat_map(|change| {
                            std::iter::once(change.path.as_str()).chain(change.move_path.as_deref())
                        })
                        .all(|path| hoh_protocol::approval::validate_human_text(path).is_ok())
            }
            HarnessAction::Permission { description } => {
                question.details.contains(description.as_str())
            }
            _ => true,
        };
        // The never policy requires a separate allow for every guarded native item.
        let session_id = agent.session.id();
        let can_allow_for_session = agent.shared.config.policy.approval != ApprovalMode::Never
            && scope_is_visible
            && control.can_allow_for_session(session_id.as_str(), &request_id);
        match agent.as_dyn() {
            // The agent is going away: the request is withdrawn, not left unanswered.
            None => None,
            Some(_)
                if can_allow_for_session
                    && control.has_session_approval(session_id.as_str(), &request_id) =>
            {
                Some(ApprovalDecision::AllowForSession)
            }
            Some(subject) => {
                let mut request = ApprovalRequest::new(subject, approval_tool(&action));
                request.call_id = item_id.clone().map(ToolCallId::from);
                request.reason = Some(question.explanation).filter(|text| !text.is_empty());
                request.details = Some(question.details);
                let mut headline = DisplayReason::new(question.headline);
                if !assessed {
                    // No judgment of the risk behind this question: the window says so. The key is
                    // that of `hoh-user-approval`'s `host.rs` (`UNASSESSED_RISK_KEY`).
                    headline.insert("x-risk", "unassessed");
                }
                request.display_reason = Some(headline);
                request.signal = Some(signal.clone());
                request.wait_for_user = true;
                request.can_allow_for_session = can_allow_for_session;
                let supports_rejection_feedback =
                    control.supports_rejection_feedback(agent.session.id().as_str(), &request_id);
                request.supports_rejection_feedback = supports_rejection_feedback;
                match agent.shared.approval.request_answer(request).await {
                    Ok(answer) => match answer.outcome {
                        ApprovalOutcome::AllowedOnce => Some(ApprovalDecision::Allow),
                        ApprovalOutcome::AllowedForSession if can_allow_for_session => {
                            Some(ApprovalDecision::AllowForSession)
                        }
                        ApprovalOutcome::Rejected if supports_rejection_feedback => {
                            feedback = answer.feedback;
                            Some(ApprovalDecision::Deny)
                        }
                        ApprovalOutcome::Rejected
                        | ApprovalOutcome::Unavailable
                        | ApprovalOutcome::AllowedForSession => Some(ApprovalDecision::Deny),
                        ApprovalOutcome::Cancelled if can_allow_for_session => None,
                        // An expired or dismissed command prompt from an older host must
                        // not interrupt the entire turn. Actual Stop and withdrawal are
                        // handled by the request signal below.
                        ApprovalOutcome::Cancelled
                            if matches!(
                                action,
                                HarnessAction::Command { .. } | HarnessAction::FileChange { .. }
                            ) =>
                        {
                            Some(ApprovalDecision::Deny)
                        }
                        ApprovalOutcome::Cancelled => None,
                    },
                    Err(error) => {
                        agent
                            .ctx
                            .logger()
                            .warn(format_args!("permission request {request_id}: {error}"));
                        Some(ApprovalDecision::Deny)
                    }
                }
            }
        }
    };
    if signal.aborted() {
        // The harness withdrew the request, or the turn is stopping: nobody waits for it.
        return;
    }
    if matches!(
        decision,
        Some(ApprovalDecision::Allow | ApprovalDecision::AllowForSession)
    ) && let Some(item_id) = item_id
    {
        lock(&allowed).insert(item_id, action);
    }
    let response = match (decision, feedback) {
        (Some(ApprovalDecision::Deny), Some(feedback)) => {
            HarnessResponse::DeclineWithFeedback { feedback }
        }
        (Some(decision), _) => HarnessResponse::Approval { decision },
        (None, _) => HarnessResponse::Cancelled,
    };
    respond(&agent, &control, request_id, response).await;
}

/// A question of the harness on its way to the user.
struct AskedQuestion {
    agent: Arc<ExternalAgent>,
    control: Arc<dyn HarnessSession>,
    turn: u64,
    step: u64,
    request_id: String,
    call_id: String,
    open: OpenQuestions,
}

async fn answer_question(
    asked: AskedQuestion,
    questions: Vec<HarnessQuestion>,
    signal: AbortSignal,
) {
    let AskedQuestion {
        agent,
        control,
        turn,
        step,
        request_id,
        call_id,
        open,
    } = asked;
    let log = TurnLog::new(agent.clone(), turn, step, signal.clone());
    let items = questions
        .iter()
        .map(|question| AskUserQuestionItem {
            id: question.id.clone(),
            question: redact(&question.question),
            detail: None,
            header: question.header.as_deref().map(redact),
            options: (!question.options.is_empty()).then(|| {
                question
                    .options
                    .iter()
                    .map(|option| AskUserQuestionOption {
                        label: option.label.clone(),
                        description: option.description.as_deref().map(redact),
                    })
                    .collect()
            }),
            multi_select: question.multi_select.then_some(true),
            intent: question
                .secret_file
                .then_some(hoh_user_questions::AskUserQuestionIntent::SecretFile),
        })
        .collect();
    let asked = agent
        .shared
        .questions
        .ask(AskUserQuestionRequest {
            questions: items,
            agent: agent.as_dyn(),
            signal: Some(signal.clone()),
            wait: None,
        })
        .await;
    let (text, error, response) = match asked {
        Ok(answer) => {
            let text = if questions.iter().any(|question| question.secret_file) {
                "The credential was provided through a temporary file.".to_owned()
            } else {
                serde_json::to_value(&answer)
                    .map(|value| js_json_stringify(&redact_value(&value)))
                    .unwrap_or_default()
            };
            let response = HarnessResponse::Answer {
                answers: answer
                    .answers
                    .into_iter()
                    .map(|item| QuestionAnswer {
                        id: item.id,
                        selected: item.selected,
                        custom: item.custom,
                    })
                    .collect(),
            };
            (text, None, response)
        }
        Err(error) => (
            redact(&format!("The question was not answered: {error}")),
            Some("unanswered"),
            HarnessResponse::Cancelled,
        ),
    };
    {
        // Under the lock: the end of the turn either waits for this result or has closed the
        // call already (then nothing is written after `step/end`).
        let mut open = lock(&open);
        let Some((call_seq, parent_item_id)) = open.remove(&call_id) else {
            return;
        };
        log.write_result(&call_id, call_seq, text, error, parent_item_id.as_deref());
    }
    if signal.aborted() {
        return;
    }
    respond(&agent, &control, request_id, response).await;
}

async fn respond(
    agent: &ExternalAgent,
    control: &Arc<dyn HarnessSession>,
    request_id: String,
    response: HarnessResponse,
) {
    let params = RespondParams {
        session_id: agent.id.to_string(),
        request_id: request_id.clone(),
        response,
    };
    if let Err(error) = control.respond(params).await {
        agent
            .ctx
            .logger()
            .warn(format_args!("cannot answer request {request_id}: {error}"));
    }
}

// ---- the Agent face ------------------------------------------------------------------------

impl ExternalAgent {
    fn begin_queue_edit(&self, id: Option<&MessageId>) -> Option<QueueEdit<'_>> {
        let mut state = lock(&self.state);
        if state.closed || state.editing_queue || id.is_some_and(|id| !self.inbox.contains_turn(id))
        {
            return None;
        }
        state.editing_queue = true;
        Some(QueueEdit(self))
    }

    fn active_steering_turn(
        &self,
        target: &MessageId,
        queued_access: Option<AccessMode>,
    ) -> Result<Option<ActiveSteeringTurn>, BoxError> {
        let state = lock(&self.state);
        if state.closed
            || state.cause.is_some()
            || state.queue_hold.held
            || state.claimed_prompt.as_ref() != Some(target)
        {
            return Ok(None);
        }
        if queued_access.is_some_and(|access| access != state.access) {
            return Err("This message has different permissions. Send it as a new turn.".into());
        }
        let turn = state.last_turn;
        let turn_id = format!("{}#{turn}", self.id);
        let Some(control) = state
            .control
            .as_ref()
            .filter(|control| control.can_steer(&turn_id))
        else {
            return Ok(None);
        };
        let Some(abort) = &state.abort else {
            return Ok(None);
        };
        Ok(Some(ActiveSteeringTurn {
            control: control.clone(),
            signal: abort.signal(),
            turn,
            turn_id,
        }))
    }

    async fn promote_queued_prompt(
        &self,
        id: &MessageId,
        target: &MessageId,
        command_id: &str,
    ) -> Result<bool, BoxError> {
        let _admission = self.deletion_gate.enter()?;
        // A replay of an acknowledgement may arrive after the queue row and turn are gone.
        if let Some(event) = self.session.own_events().iter().rev().find(|event| {
            event.event_type() == hoh_agent::WINDOW_QUEUE_STEER
                && event.ignorable()
                && event.data()["sessionId"] == self.id.as_ref()
                && event.data()["commandId"] == command_id
        }) {
            let data = event.data();
            if data["messageId"] != id.as_ref() || data["targetMessageId"] != target.as_ref() {
                return Err("This steer command belongs to another request.".into());
            }
            return match data["status"].as_str() {
                Some("applied") => Ok(true),
                Some("rejected") => Ok(false),
                _ => Err("Delivery of this steer is unconfirmed. Check the conversation before sending it again.".into()),
            };
        }
        let Some(_edit) = self.begin_queue_edit(Some(id)) else {
            return Ok(false);
        };
        let Some(message) = self
            .inbox
            .next_turn()
            .into_iter()
            .find(|message| &message.id == id)
        else {
            return Ok(false);
        };
        if message.source.kind != "user"
            || !crate::queued_prompts::is_durable_prompt(&message)
            || message.source.data.get("freshContext") == Some(&Value::Bool(true))
            || message.source.data.contains_key("mergeBack")
        {
            return Ok(false);
        }
        let queued_access = crate::queued_prompts::read_choice(&message, &self.shared.name)
            .and_then(|choice| choice.prompt.access)
            .unwrap_or(AccessMode::Confirm);
        let Some(active) = self.active_steering_turn(target, Some(queued_access))? else {
            return Ok(false);
        };
        let input = std::slice::from_ref(&message);
        let images = prompt_images(&self.ctx, input, &active.signal).await?;
        let text = prompt_text(&self.ctx, input);
        if !active.ready() {
            return Ok(false);
        }
        let turn = active.turn;
        let record = |status| -> Result<(), BoxError> {
            let mut receipt = json!({
                "sessionId": self.id, "messageId": id, "targetMessageId": target,
                "commandId": command_id, "turn": turn, "status": status,
            });
            if status == "applied" {
                receipt["message"] = serde_json::to_value(&message)?;
            }
            append_plugin_record(&self.session, hoh_agent::WINDOW_QUEUE_STEER, receipt)?;
            Ok(())
        };
        record("sending")?;
        if let Some(sessions) = self.ctx.get::<Sessions>()
            && let Err(failure) = sessions.flush(&self.session).await
        {
            record("rejected")?;
            return Err(failure.into());
        }
        let result = active.send(self.id.to_string(), text, images).await;
        let status = match &result {
            Ok(()) => "applied",
            Err(error) if definite_steer_rejection(error) => "rejected",
            Err(_) => "unconfirmed",
        };
        let recorded = record(status);
        // After dispatch, put the input back into circulation only on a definite rejection.
        if status != "rejected" {
            self.inbox.remove(id)?;
        }
        recorded?;
        if let Some(sessions) = self.ctx.get::<Sessions>() {
            sessions.flush(&self.session).await?;
        }
        match result {
            Ok(()) => Ok(true),
            Err(error) if status == "rejected" => Err(error.into()),
            Err(_) => Err("Delivery of this steer is unconfirmed. Check the conversation before sending it again.".into()),
        }
    }

    async fn deliver_active_delegated_completion(
        &self,
        message: UserMessage,
        target: &MessageId,
    ) -> Result<DelegatedCompletionSteer, BoxError> {
        use DelegatedCompletionSteer::{Applied, Deferred, Rejected, Unconfirmed};
        if self.shared.name != "codex"
            || message.source.kind != hoh_agent::DELEGATED_COMPLETION_SOURCE
        {
            return Ok(Deferred);
        }
        let _admission = self.deletion_gate.enter()?;
        let Some(_edit) = self.begin_queue_edit(None) else {
            return Ok(Deferred);
        };
        let Some(active) = self.active_steering_turn(target, None)? else {
            return Ok(Deferred);
        };
        if !self.delegated_completion_matches_context(&message) {
            return Ok(Deferred);
        }
        let Some(sessions) = self.ctx.get::<Sessions>() else {
            return Ok(Deferred);
        };
        let turn = active.turn;
        let record = |status| -> Result<(), BoxError> {
            append_plugin_record(
                &self.session,
                DELEGATED_COMPLETION_STEER,
                json!({
                    "sessionId": self.id, "messageId": message.id, "targetMessageId": target, "turn": turn, "status": status,
                    "childSessionId": message.source.data.get("childSessionId"),
                    "childTurnEndSeq": message.source.data.get("childTurnEndSeq"),
                }),
            )?;
            Ok(())
        };
        // A crash or transport loss after this record cannot prove the provider did not accept
        // the report. Keep this identity out of automatic delivery unless a rejection is known.
        record("sending")?;
        let persisted = sessions.flush(&self.session).await;
        let same_folder = self
            .ctx
            .get::<hoh_working_directory::WorkingDirectoryKey>()
            .and_then(|directory| directory.verify_for_read(&self.session).ok())
            .is_some_and(|(cwd, _)| {
                message.source.data.get("parentCwd").and_then(Value::as_str) == Some(cwd.as_str())
            });
        let (status, outcome) = if persisted.as_ref().is_ok_and(|participated| *participated)
            && same_folder
            && self.delegated_completion_matches_context(&message)
        {
            let text = prompt_text(&self.ctx, std::slice::from_ref(&message));
            match active.send(self.id.to_string(), text, Vec::new()).await {
                Ok(()) => ("applied", Applied),
                Err(error) if definite_steer_rejection(&error) => ("rejected", Rejected),
                Err(_) => ("unconfirmed", Unconfirmed),
            }
        } else {
            ("rejected", Rejected)
        };
        record(status)?;
        persisted?;
        sessions.flush(&self.session).await?;
        Ok(outcome)
    }

    fn record_cancelled_prompts(&self, ids: &[MessageId]) -> Result<(), BoxError> {
        let event_type = if self.shared.name == "kimi" {
            "plugin:external-harness/kimi-inbox-cancelled"
        } else {
            "plugin:external-harness/inbox-cancelled"
        };
        append_plugin_record(&self.session, event_type, json!({"messageIds": ids}))?;
        Ok(())
    }

    fn record_queue_hold(&self, change: Option<QueueHold>) {
        if let Some(hold) = change
            && let Err(error) = append_plugin_record(
                &self.session,
                QUEUE_HOLD_RECORD,
                json!({"sessionId": self.id, "revision": hold.revision, "held": hold.held}),
            )
        {
            self.ctx
                .logger()
                .warn(format_args!("cannot record queue state: {error}"));
        }
    }

    fn cancel_input(
        &self,
        target: Option<&MessageId>,
        cause: AgentCancelCause,
        options: CancelOptions,
        hold_queue: bool,
    ) -> Result<(), BoxError> {
        let mut cancelled_messages = Vec::new();
        let mut queue_change = None;
        let abort = {
            let mut state = lock(&self.state);
            if let Some(target) = target
                && state.claimed_prompt.as_ref() != Some(target)
            {
                if hold_queue || !self.inbox.remove(target)? {
                    return Ok(());
                }
                cancelled_messages.push(target.clone());
                None
            } else {
                if target.is_some() && state.cause.is_some() {
                    return Ok(());
                }
                if hold_queue {
                    queue_change = state.queue_hold.set(self.inbox.has_next_turn());
                } else if !options.keep_inbox {
                    cancelled_messages = self.inbox.drain_ids();
                    queue_change = state.queue_hold.set(false);
                    state.wake_pending = false;
                    state.discard_claimed_input = true;
                }
                state.goal_resume_pending = false;
                if let Some(control) = &state.control {
                    control.set_goal_resume_pending(false);
                }
                match (&state.abort, &state.cause) {
                    (Some(abort), None) => {
                        let abort = abort.clone();
                        state.cause = Some(cause.clone());
                        Some(abort)
                    }
                    _ => None,
                }
            }
        };
        self.record_queue_hold(queue_change);
        if let Some(abort) = abort {
            abort.abort_with(CancelCauseError(cause));
        }
        self.wake.notify_one();
        if !cancelled_messages.is_empty() {
            self.record_cancelled_prompts(&cancelled_messages)?;
        }
        Ok(())
    }

    fn enqueue(
        &self,
        mut message: UserMessage,
        target: InboxTarget,
        wakeup: bool,
    ) -> Result<(), BoxError> {
        if target == InboxTarget::NextTurn && crate::queued_prompts::is_durable_prompt(&message) {
            let choice = self.capture_prompt_choice(&message);
            crate::queued_prompts::save_choice(&mut message, choice)?;
            crate::queued_prompts::record(&self.session, &message, false)?;
        }
        let (runnable, queue_change) = {
            let mut state = lock(&self.state);
            // Removing the final queued prompt leaves no waiting turn for a previous Stop to hold.
            let queue_change = if state.queue_hold.held && !self.inbox.has_next_turn() {
                state.recovered_queue = false;
                state.queue_hold.set(false)
            } else {
                None
            };
            self.inbox.append(target, message)?;
            state.wake_pending |= wakeup;
            (wakeup && !state.queue_hold.held, queue_change)
        };
        self.record_queue_hold(queue_change);
        if runnable {
            self.emit_status(AgentStatus::Running);
            self.wake.notify_one();
        }
        Ok(())
    }

    fn reserve_idle(&self, require_subagents_idle: bool) -> Result<(), BoxError> {
        self.deletion_gate.reserve(|| {
            let state = lock(&self.state);
            !state.closed
                && state.abort.is_none()
                && !state.provider_stop.requested.is_cancelled()
                && !state.wake_pending
                && self.inbox.next_turn().is_empty()
                && self.inbox.next_step().is_empty()
                && (!require_subagents_idle
                    || (state.active_subagents.is_empty()
                        && state
                            .control
                            .as_ref()
                            .is_none_or(|control| !control.has_running_subagents())))
        })
    }
}

impl Agent for ExternalAgent {
    fn id(&self) -> &SessionId {
        &self.id
    }
    fn scope_key(&self) -> ScopeKey {
        self.scope_key.clone()
    }
    fn options(&self) -> &AgentOptions {
        &self.options
    }
    fn session(&self) -> &Session {
        &self.session
    }
    fn model(&self) -> &dyn Model {
        &self.model
    }
    fn inbox(&self) -> &dyn Inbox {
        &self.inbox
    }
    fn status(&self) -> AgentStatus {
        *self.status.borrow()
    }
    fn live_command_output(
        &self,
        turn: u64,
        call_id: &str,
    ) -> Option<hoh_agent::LiveCommandOutput> {
        let state = lock(&self.state);
        if state.last_turn != turn || state.closed {
            return None;
        }
        state
            .command_outputs
            .get(call_id)
            .map(|output| output.visible.clone())
    }
    fn ctx(&self) -> &Context {
        &self.ctx
    }

    fn cancel(&self, cause: AgentCancelCause, options: CancelOptions) -> Result<(), BoxError> {
        self.cancel_input(None, cause, options, false)
    }

    fn cancel_prompt(
        &self,
        id: &MessageId,
        cause: AgentCancelCause,
        options: CancelOptions,
    ) -> Result<bool, BoxError> {
        self.cancel_input(Some(id), cause, options, false)?;
        Ok(true)
    }

    fn interrupt_and_hold_queue(&self, id: &MessageId) -> Result<bool, BoxError> {
        self.cancel_input(
            Some(id),
            AgentCancelCause::User,
            CancelOptions::default(),
            true,
        )?;
        Ok(true)
    }

    fn resume_prompt_queue(
        &self,
        first: Option<&MessageId>,
        explicit: bool,
    ) -> Result<bool, BoxError> {
        let _admission = self.deletion_gate.enter()?;
        let change = {
            let mut state = lock(&self.state);
            if state.closed || state.editing_queue || (!explicit && state.recovered_queue) {
                return Ok(false);
            }
            if let Some(first) = first {
                if state.abort.is_some()
                    || state.provider_stop.requested.is_cancelled()
                    || !self.inbox.move_turn_first(first)
                {
                    return Ok(false);
                }
            } else if !state.queue_hold.held {
                return Ok(false);
            }
            state.wake_pending |= self.inbox.has_next_turn();
            state.recovered_queue = false;
            state.queue_hold.set(false)
        };
        self.record_queue_hold(change);
        self.wake.notify_one();
        Ok(true)
    }

    fn replace_queued_prompt(
        &self,
        id: &MessageId,
        message: UserMessage,
    ) -> Result<bool, BoxError> {
        let _admission = self.deletion_gate.enter()?;
        let Some(_edit) = self.begin_queue_edit(Some(id)) else {
            return Ok(false);
        };
        if crate::queued_prompts::is_durable_prompt(&message) {
            crate::queued_prompts::record(&self.session, &message, true)?;
        }
        self.inbox.replace(id, message)
    }

    fn remove_queued_prompt(&self, id: &MessageId) -> Result<Option<bool>, BoxError> {
        let _admission = self.deletion_gate.enter()?;
        let Some(_edit) = self.begin_queue_edit(Some(id)) else {
            return Ok(Some(false));
        };
        self.record_cancelled_prompts(std::slice::from_ref(id))?;
        Ok(Some(self.inbox.remove(id)?))
    }

    fn steer_queued_prompt<'a>(
        &'a self,
        id: &'a MessageId,
        target: &'a MessageId,
        command_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move { self.promote_queued_prompt(id, target, command_id).await })
    }

    fn force_stop_provider(&self, id: &MessageId) -> Option<BoxFuture<'static, ()>> {
        let stop = {
            let mut state = lock(&self.state);
            if state.closed || state.last_started_prompt.as_ref() != Some(id) {
                return None;
            }
            if state.abort.is_some() && state.claimed_prompt.as_ref() == Some(id) {
                state.cause.get_or_insert(AgentCancelCause::User);
            }
            state.goal_resume_pending = false;
            let stop = state.provider_stop.clone();
            stop.requested.cancel();
            stop
        };
        Some(Box::pin(async move { stop.finished.cancelled().await }))
    }

    fn when_idle(&self) -> BoxFuture<'static, ()> {
        let mut status = self.status.subscribe();
        Box::pin(async move {
            let _ = status.wait_for(|status| *status == AgentStatus::Idle).await;
        })
    }

    fn run_maintenance_erased(&self, task: MaintenanceTask) -> Result<MaintenanceFuture, BoxError> {
        if self.status() == AgentStatus::Running {
            return Err(format!("agent \"{}\" is running a turn", self.id).into());
        }
        Ok(task(AbortController::new().signal()))
    }

    fn send(
        &self,
        message: UserMessage,
        target: InboxTarget,
        wakeup: bool,
    ) -> Result<(), BoxError> {
        let _admission = self.deletion_gate.enter()?;
        self.enqueue(message, target, wakeup)
    }

    fn reserve_deletion(&self) -> Result<(), BoxError> {
        self.reserve_idle(false)
    }
    fn reserve_provider_restart(&self) -> Result<(), BoxError> {
        self.reserve_idle(true)
    }
    fn release_deletion(&self) {
        self.deletion_gate.release();
    }

    fn followup(&self, message: UserMessage) -> Result<(), BoxError> {
        self.send(message, InboxTarget::NextTurn, true)
    }

    fn offer_idle_delegated_completion(&self, message: UserMessage) -> Result<bool, BoxError> {
        if message.source.kind != hoh_agent::DELEGATED_COMPLETION_SOURCE
            || self.reserve_idle(true).is_err()
        {
            return Ok(false);
        }
        let held = {
            let state = lock(&self.state);
            state.queue_hold.held || state.recovered_queue
        };
        let offered = if held {
            Ok(false)
        } else {
            self.enqueue(message, InboxTarget::NextTurn, true)
                .map(|()| true)
        };
        self.deletion_gate.release();
        offered
    }

    fn steer_delegated_completion<'a>(
        &'a self,
        message: UserMessage,
        target: &'a MessageId,
    ) -> BoxFuture<'a, Result<DelegatedCompletionSteer, BoxError>> {
        Box::pin(async move {
            self.deliver_active_delegated_completion(message, target)
                .await
        })
    }

    fn supports_fresh_context(&self) -> bool {
        supports_fresh_context(&self.shared.name)
    }

    fn supports_question_attachments(&self) -> bool {
        self.shared.name == "codex"
    }

    /// Steering a running native turn is not part of the first slice: the message becomes the
    /// next turn.
    fn steer(&self, message: UserMessage) -> Result<(), BoxError> {
        self.send(message, InboxTarget::NextTurn, true)
    }

    fn inject(&self, message: UserMessage) -> Result<(), BoxError> {
        self.send(message, InboxTarget::NextStep, false)
    }
}

/// The model choice of an external session: the provider is the harness itself.
struct ExternalModel {
    provider: String,
    model: Mutex<Option<String>>,
    /// The model changed: the next turn starts the native session anew (continuing it).
    restart: AtomicBool,
    log: hoh_kernel::Logger,
}

impl ExternalModel {
    fn choose(&self, selected: String) {
        let mut model = lock(&self.model);
        if model.as_deref() != Some(selected.as_str()) {
            *model = Some(selected);
            self.restart.store(true, Ordering::SeqCst);
        }
    }
}

impl Model for ExternalModel {
    fn current(&self) -> Option<ModelSelection> {
        Some(ModelSelection {
            provider: self.provider.clone(),
            model: lock(&self.model)
                .clone()
                .filter(|model| !model.is_empty())
                .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
            reasoning_effort: None,
        })
    }

    fn select(&self, selection: &ModelSelection) -> Result<(), BoxError> {
        if selection.provider != self.provider {
            self.log.warn(format_args!(
                "external harness \"{}\" ignores a model selection for provider \"{}\"",
                self.provider, selection.provider
            ));
            return Ok(());
        }
        self.choose(selection.model.clone());
        Ok(())
    }
}

/// The pending input of an external session (process-local).
#[derive(Default)]
struct ExternalInbox {
    state: Mutex<InboxState>,
}

/// The input one turn took from the inbox.
pub(crate) struct TurnInput {
    messages: Vec<UserMessage>,
    /// The last message came from the next-turn list (the others from the next-step list).
    last_from_next_turn: bool,
}

impl TurnInput {
    fn primary_prompt(&self) -> Option<&UserMessage> {
        self.messages.last().filter(|_| self.last_from_next_turn)
    }
}

impl ExternalInbox {
    fn contains_turn(&self, id: &MessageId) -> bool {
        lock(&self.state)
            .next_turn
            .iter()
            .any(|message| &message.id == id)
    }

    fn has_next_turn(&self) -> bool {
        !lock(&self.state).next_turn.is_empty()
    }

    fn move_turn_first(&self, id: &MessageId) -> bool {
        let mut state = lock(&self.state);
        let Some(index) = state.next_turn.iter().position(|message| &message.id == id) else {
            return false;
        };
        let message = state.next_turn.remove(index);
        state.next_turn.insert(0, message);
        true
    }

    fn drain_ids(&self) -> Vec<MessageId> {
        let mut state = lock(&self.state);
        let mut ids: Vec<_> = state
            .next_step
            .drain(..)
            .map(|message| message.id)
            .collect();
        ids.extend(state.next_turn.drain(..).map(|message| message.id));
        ids
    }

    /// The next turn's input: all next-step input plus the first next-turn prompt; next-step
    /// input alone starts a turn only after a wake.
    fn take_turn(&self, woken: bool) -> TurnInput {
        let mut state = lock(&self.state);
        if state.next_turn.is_empty() && !woken {
            return TurnInput {
                messages: Vec::new(),
                last_from_next_turn: false,
            };
        }
        let mut messages: Vec<UserMessage> = state.next_step.drain(..).collect();
        let last_from_next_turn = !state.next_turn.is_empty();
        if last_from_next_turn {
            messages.push(state.next_turn.remove(0));
        }
        TurnInput {
            messages,
            last_from_next_turn,
        }
    }

    /// Put a turn's input back where it was taken from, ahead of what came since.
    fn give_back(&self, input: TurnInput) {
        let mut state = lock(&self.state);
        let mut messages = input.messages;
        if input.last_from_next_turn
            && let Some(last) = messages.pop()
        {
            state.next_turn.insert(0, last);
        }
        state.next_step.splice(0..0, messages);
    }
}

fn list_of(state: &mut InboxState, target: InboxTarget) -> &mut Vec<UserMessage> {
    match target {
        InboxTarget::NextTurn => &mut state.next_turn,
        InboxTarget::NextStep => &mut state.next_step,
    }
}

/// `ToIntegerOrInfinity` of JavaScript.
fn js_integer(value: f64) -> f64 {
    if value.is_nan() { 0.0 } else { value.trunc() }
}

impl Inbox for ExternalInbox {
    fn next_turn(&self) -> Vec<UserMessage> {
        lock(&self.state).next_turn.clone()
    }
    fn next_step(&self) -> Vec<UserMessage> {
        lock(&self.state).next_step.clone()
    }
    fn clear(&self) -> Result<(), BoxError> {
        let mut state = lock(&self.state);
        state.next_step.clear();
        state.next_turn.clear();
        Ok(())
    }
    fn append(&self, target: InboxTarget, message: UserMessage) -> Result<(), BoxError> {
        list_of(&mut lock(&self.state), target).push(message);
        Ok(())
    }
    fn prepend(&self, target: InboxTarget, message: UserMessage) -> Result<(), BoxError> {
        list_of(&mut lock(&self.state), target).insert(0, message);
        Ok(())
    }
    fn replace(&self, message_id: &MessageId, new_message: UserMessage) -> Result<bool, BoxError> {
        let mut state = lock(&self.state);
        for target in [InboxTarget::NextStep, InboxTarget::NextTurn] {
            if let Some(slot) = list_of(&mut state, target)
                .iter_mut()
                .find(|message| &message.id == message_id)
            {
                *slot = new_message;
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn remove(&self, message_id: &MessageId) -> Result<bool, BoxError> {
        let mut state = lock(&self.state);
        for target in [InboxTarget::NextStep, InboxTarget::NextTurn] {
            let list = list_of(&mut state, target);
            if let Some(index) = list.iter().position(|message| &message.id == message_id) {
                list.remove(index);
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn splice(
        &self,
        target: InboxTarget,
        start: f64,
        delete_count: f64,
        inserted: Vec<UserMessage>,
    ) -> Result<Vec<UserMessage>, BoxError> {
        let mut state = lock(&self.state);
        let list = list_of(&mut state, target);
        let len = list.len() as f64;
        let start = js_integer(start);
        let from = if start < 0.0 {
            (len + start).max(0.0)
        } else {
            start.min(len)
        };
        let count = js_integer(delete_count).max(0.0).min(len - from);
        // Both are whole numbers within `0..=len` here.
        let (from, count) = (from as usize, count as usize);
        Ok(list.splice(from..from + count, inserted).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::DEFAULT_ACCESS;
    use hoh_llm::{MessageSource, NewUserMessage, create_user_message};

    #[test]
    fn only_dedicated_codex_voice_sessions_use_the_voice_profile() {
        let id = "voice-assistant-8c96b68a-0803-4114-b151-0b398810b10a";
        assert!(voice_codex("codex", id));
        assert!(!voice_codex("claude", id));
        assert!(!voice_codex("codex", "Джарвис"));
        assert!(!voice_codex("codex", "voice-assistant-chat"));
        assert!(!voice_codex("codex", &format!("{id}-other")));
    }

    #[test]
    fn importing_retries_until_the_native_conversation_accepts_context() {
        let first = Arc::new(SessionEvent::from_value(json!({
            "type": BINDING_RECORD, "seq": 0, "time": 0, "ignorable": true,
            "data": {"harness": "claude", "nativeSessionId": null, "importedFrom": "codex"}
        })));
        let session = Session::create(
            "chat".into(),
            Some(&[first]),
            Some(json!({
                "id": "chat", "createdAt": 0, "version": hoh_session::SESSION_FORMAT_VERSION,
                "isSeeded": true
            })),
            Some(hoh_session::SessionLogOffset::new(1).unwrap()),
            None,
        )
        .unwrap();
        let import = Some(BranchContext::Import);
        assert_eq!(branch_context(&session, false, false), import);
        append_plugin_record(&session, BINDING_RECORD, json!({"nativeSessionId": "one"})).unwrap();
        assert_eq!(branch_context(&session, true, false), import);
        assert_eq!(branch_context(&session, true, true), None);
        assert_eq!(branch_context(&session, false, true), None);
        append_plugin_record(&session, IMPORT_ACCEPTED, json!({})).unwrap();
        assert_eq!(branch_context(&session, true, false), None);
        append_plugin_record(
            &session,
            BINDING_RECORD,
            json!({"nativeSessionId": "two", "replaces": "one"}),
        )
        .unwrap();
        assert_eq!(branch_context(&session, false, false), import);
        assert_eq!(branch_context(&session, true, false), import);
    }

    #[test]
    fn only_edits_limit_the_inherited_text() {
        let large = "λ".repeat(40_000);
        let events = [
            Arc::new(SessionEvent::from_value(json!({
                "type": "user/message", "data": {"source": {"kind":"user"},
                    "content": [{"type":"text", "text": large}]}
            }))),
            Arc::new(SessionEvent::from_value(json!({
                "type": "assistant/message", "data": {"message": {
                    "content": [{"type":"text", "text":"answer"}]}}
            }))),
            Arc::new(SessionEvent::from_value(
                json!({"type":"turn/start", "data":{"turn":2}}),
            )),
        ];
        let imported = branch_prompt(&events, 2, "next".into(), BranchContext::Import);
        assert!(imported.contains(&large));
        assert!(imported.contains("answer"));
        assert!(imported.ends_with("next"));
        let edited = branch_prompt(&events, 2, "next".into(), BranchContext::Edit);
        assert!(!edited.contains(&large));
        assert!(edited.contains("older messages omitted"));
        assert!(edited.contains("answer"));
    }

    #[test]
    fn child_transcript_masks_secrets_after_joining_fragments() {
        let fragments = ["API_", "KEY=synthetic-", "fixture-value\n"];
        let mut item = HarnessSubagentItem {
            id: "child-tool".to_owned(),
            kind: crate::contract::HarnessSubagentItemKind::Tool,
            status: HarnessSubagentStatus::Completed,
            text: fragments.concat() + &"λ".repeat(MAX_OUTPUT_CHARS),
            title: Some("Authorization: Bearer synthetic-fixture-value".to_owned()),
            input: Some("--password=synthetic-fixture-value".to_owned()),
        };
        assert!(scrub_subagent_item(&mut item));
        assert!(item.text.starts_with("API_KEY=[redacted]\n"));
        assert!(item.text.len() <= MAX_OUTPUT_CHARS);
        assert!(
            !serde_json::to_string(&item)
                .unwrap()
                .contains("synthetic-fixture-value")
        );
    }

    /// CEO 20.11: the words the window shows for Claude, exactly.
    #[test]
    fn the_window_gets_the_ceos_words_for_claude() {
        assert_eq!(
            never_off("claude"),
            "Этот режим пока недоступен для Claude: действия идут через подтверждение"
        );
        assert_eq!(
            access_text("claude", AccessMode::Full),
            "Full access: Claude runs commands without asking"
        );
        assert_eq!(
            access_text("claude", AccessMode::Confirm),
            "Supervised: Claude asks before running commands, editing files, or using the network"
        );
        assert_eq!(
            access_text("claude", AccessMode::AutoAcceptEdits),
            "Auto-accept edits: Claude edits files without asking; commands and expanded access require your approval"
        );
        assert_eq!(
            access_text("claude", AccessMode::AcceptEdits),
            "Accept edits: Claude edits files in the conversation folder without asking; commands and network access require your approval"
        );
        assert_eq!(
            access_text("claude", AccessMode::Auto),
            "Auto: Claude decides what is safe and does it without asking; other actions require your approval"
        );
        assert_eq!(DEFAULT_ACCESS, AccessMode::Confirm);
        assert_eq!(AccessMode::default(), DEFAULT_ACCESS);
    }

    /// `confirm` caps a configured sandbox and network; `full` runs without them.
    #[test]
    fn the_launch_policy_follows_the_users_mode() {
        let wide = HarnessPolicy {
            sandbox: SandboxMode::FullAccess,
            approval: ApprovalMode::OnRequest,
            network: NetworkAccess::Allowed,
        };
        assert_eq!(
            launch_policy(&wide, AccessMode::Confirm),
            HarnessPolicy::default()
        );
        let read_only = HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            ..HarnessPolicy::default()
        };
        assert_eq!(launch_policy(&read_only, AccessMode::Confirm), read_only);
        // Full access does not widen a read-only session (review 232500, item 4).
        assert_eq!(launch_policy(&read_only, AccessMode::Full), read_only);
        let reviewer = HarnessPolicy {
            sandbox: SandboxMode::ReadOnly,
            approval: ApprovalMode::OnRequest,
            network: NetworkAccess::Allowed,
        };
        assert_eq!(launch_policy(&reviewer, AccessMode::Full), reviewer);
        assert_eq!(
            launch_policy(&HarnessPolicy::default(), AccessMode::Full),
            wide
        );
        // The two modes between them (CEO 23.11 00:07) cap the configuration as confirm does.
        for between in [
            AccessMode::AutoAcceptEdits,
            AccessMode::AcceptEdits,
            AccessMode::Auto,
        ] {
            assert_eq!(launch_policy(&wide, between), HarnessPolicy::default());
            assert_eq!(
                launch_policy(&reviewer, between),
                launch_policy(&reviewer, AccessMode::Confirm)
            );
        }
    }

    /// Both native spellings of T3's auto-accept mode round-trip without weakening their common
    /// security boundary; only full access stops the questions.
    #[test]
    fn the_native_modes_keep_their_order_and_names() {
        let modes = [
            AccessMode::Confirm,
            AccessMode::AutoAcceptEdits,
            AccessMode::AcceptEdits,
            AccessMode::Auto,
            AccessMode::Full,
        ];
        assert!(modes.windows(2).all(|pair| pair[0] < pair[1]));
        for mode in modes {
            let wire = serde_json::to_value(mode).unwrap();
            assert_eq!(wire, mode.as_str());
            assert_eq!(serde_json::from_value::<AccessMode>(wire).unwrap(), mode);
            assert_eq!(mode.asks(), mode != AccessMode::Full);
            assert!(access_text("claude", mode).contains("Claude"));
        }
        assert_eq!(
            modes.map(AccessMode::as_str),
            [
                "confirm",
                "auto-accept-edits",
                "acceptEdits",
                "auto",
                "full",
            ]
        );
    }

    fn message(text: &str) -> UserMessage {
        create_user_message(NewUserMessage {
            content: vec![ContentBlock::text(text)],
            source: MessageSource::new("user"),
        })
    }

    fn texts(list: &[UserMessage]) -> Vec<String> {
        list.iter()
            .map(|message| {
                message
                    .content
                    .iter()
                    .filter_map(ContentBlock::text_value)
                    .collect()
            })
            .collect()
    }

    fn inbox(next_step: &[&str], next_turn: &[&str]) -> ExternalInbox {
        let inbox = ExternalInbox::default();
        for text in next_step {
            inbox
                .append(InboxTarget::NextStep, message(text))
                .expect("append");
        }
        for text in next_turn {
            inbox
                .append(InboxTarget::NextTurn, message(text))
                .expect("append");
        }
        inbox
    }

    #[test]
    fn a_turn_takes_all_step_input_and_one_turn_prompt() {
        let inbox = inbox(&["s1", "s2"], &["t1", "t2"]);
        let input = inbox.take_turn(false);
        assert_eq!(texts(&input.messages), ["s1", "s2", "t1"]);
        assert!(input.last_from_next_turn);
        assert_eq!(texts(&inbox.next_turn()), ["t2"]);
        // Step input alone waits for a wake.
        let inbox = self::inbox(&["s1"], &[]);
        assert!(inbox.take_turn(false).messages.is_empty());
        let input = inbox.take_turn(true);
        assert_eq!(texts(&input.messages), ["s1"]);
        assert!(!input.last_from_next_turn);
    }

    #[test]
    fn given_back_input_returns_ahead_of_what_came_since() {
        let inbox = inbox(&["s1"], &["t1", "t2"]);
        let input = inbox.take_turn(false);
        inbox
            .append(InboxTarget::NextStep, message("s-new"))
            .expect("append");
        inbox.give_back(input);
        assert_eq!(texts(&inbox.next_step()), ["s1", "s-new"]);
        assert_eq!(texts(&inbox.next_turn()), ["t1", "t2"]);
    }

    #[test]
    fn splice_follows_javascript_semantics() {
        let inbox = inbox(&[], &["a", "b", "c", "d"]);
        let removed = inbox
            .splice(InboxTarget::NextTurn, -2.0, 1.0, vec![message("x")])
            .expect("splice");
        assert_eq!(texts(&removed), ["c"]);
        assert_eq!(texts(&inbox.next_turn()), ["a", "b", "x", "d"]);
        // Start past the end appends; a negative count removes nothing; NaN counts as 0.
        inbox
            .splice(InboxTarget::NextTurn, 99.0, -5.0, vec![message("e")])
            .expect("splice");
        let removed = inbox
            .splice(InboxTarget::NextTurn, f64::NAN, 2.5, Vec::new())
            .expect("splice");
        assert_eq!(texts(&removed), ["a", "b"]);
        assert_eq!(texts(&inbox.next_turn()), ["x", "d", "e"]);
    }

    #[test]
    fn replace_and_remove_find_a_message_in_either_list() {
        let inbox = inbox(&["s1"], &["t1"]);
        let step_id = inbox.next_step()[0].id.clone();
        let turn_id = inbox.next_turn()[0].id.clone();
        assert!(inbox.replace(&turn_id, message("t1b")).expect("replace"));
        assert_eq!(texts(&inbox.next_turn()), ["t1b"]);
        assert!(inbox.remove(&step_id).expect("remove"));
        assert!(!inbox.remove(&step_id).expect("remove"));
        assert!(inbox.next_step().is_empty());
        inbox
            .prepend(InboxTarget::NextTurn, message("t0"))
            .expect("prepend");
        assert_eq!(texts(&inbox.next_turn()), ["t0", "t1b"]);
        inbox.clear().expect("clear");
        assert!(inbox.next_turn().is_empty());
    }
}
