//! One running `claude` process speaking the stream-json control protocol, seen as a
//! [`HarnessSession`]: frames in, [`HarnessEvent`]s out, permission requests held until HoH answers.
//!
//! Adapted from T3 Code `ClaudeAdapterV2.ts` (see PORT_NOTES.md): T3 reaches this protocol through
//! the Agent SDK's callbacks (`canUseTool`, `interrupt`, stream events); here the CLI's own JSON
//! lines are read and written directly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::future::BoxFuture;
use hoh_external_harness::{
    ApprovalDecision, EndReason, FileChange, FileChangeKind, Frame, HarnessAction,
    HarnessBackgroundTask, HarnessBackgroundTaskPatch, HarnessBackgroundTaskUpdate, HarnessEvent,
    HarnessFailure, HarnessMcpServer, HarnessModelUsage, HarnessQuestion, HarnessResponse,
    HarnessSession, HarnessSubagentItem, HarnessSubagentItemKind, HarnessSubagentStatus,
    HarnessSubagentUpdate, HarnessTelemetry, HarnessTelemetryProvenance, HarnessTelemetryRecord,
    HarnessTokenUsage, HarnessWorkflowProgress, ItemOutcome, PromptParams, QuestionAnswer,
    QuestionOption, RespondParams, Supervisor, code,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::version;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn count(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn non_negative(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= 0.0)
}

/// Presence of the object is meaningful even when this CLI version supplied none of the known
/// counters: the later fold distinguishes an empty report from a missing report.
fn token_usage(value: &Value) -> Option<HarnessTokenUsage> {
    value.as_object()?;
    Some(HarnessTokenUsage {
        input_tokens: count(value, "input_tokens"),
        output_tokens: count(value, "output_tokens"),
        cache_read_input_tokens: count(value, "cache_read_input_tokens"),
        cache_creation_input_tokens: count(value, "cache_creation_input_tokens"),
    })
}

fn model_usage(value: &Value) -> Option<Vec<HarnessModelUsage>> {
    let entries = value.as_object()?;
    Some(
        entries
            .iter()
            .map(|(model, entry)| HarnessModelUsage {
                model: model.clone(),
                input_tokens: count(entry, "inputTokens"),
                output_tokens: count(entry, "outputTokens"),
                cache_read_input_tokens: count(entry, "cacheReadInputTokens"),
                cache_creation_input_tokens: count(entry, "cacheCreationInputTokens"),
                context_window: count(entry, "contextWindow"),
                max_output_tokens: count(entry, "maxOutputTokens"),
                web_search_requests: count(entry, "webSearchRequests"),
                cost_usd: non_negative(entry, "costUSD"),
            })
            .collect(),
    )
}

fn background_task(value: &Value) -> Option<HarnessBackgroundTask> {
    let task_id = text(value, "task_id")?;
    if task_id.is_empty() {
        return None;
    }
    Some(HarnessBackgroundTask {
        task_id: task_id.to_owned(),
        run_id: text(value, "run_id").map(str::to_owned),
        tool_use_id: text(value, "tool_use_id").map(str::to_owned),
        parent_task_id: text(value, "parent_task_id").map(str::to_owned),
        task_type: text(value, "task_type").map(str::to_owned),
        description: text(value, "description").map(str::to_owned),
    })
}

fn workflow_progress(value: &Value) -> Option<HarnessWorkflowProgress> {
    Some(HarnessWorkflowProgress {
        kind: text(value, "type")?.to_owned(),
        index: count(value, "index"),
        title: text(value, "title").map(str::to_owned),
        label: text(value, "label").map(str::to_owned),
        agent_id: text(value, "agentId").map(str::to_owned),
        state: text(value, "state").map(str::to_owned),
        phase_index: count(value, "phaseIndex"),
        phase_title: text(value, "phaseTitle").map(str::to_owned),
        model: text(value, "model").map(str::to_owned),
        prompt_preview: text(value, "promptPreview").map(str::to_owned),
        result_preview: text(value, "resultPreview").map(str::to_owned),
        started_at: count(value, "startedAt"),
        last_progress_at: count(value, "lastProgressAt"),
        duration_ms: count(value, "durationMs"),
        attempt: count(value, "attempt"),
    })
}

fn provenance(
    inner: &Inner,
    message: &Value,
    turn_id: Option<String>,
    source_id: Option<String>,
    parent_item_id: Option<String>,
) -> HarnessTelemetryProvenance {
    let state = lock(&inner.state);
    HarnessTelemetryProvenance {
        launch_id: inner.launch_id.clone(),
        native_session_id: text(message, "session_id")
            .unwrap_or(&state.native)
            .to_owned()
            .into(),
        turn_id,
        source_id,
        parent_item_id,
    }
}

async fn emit_telemetry(
    inner: &Inner,
    message: &Value,
    turn_id: Option<String>,
    source_id: Option<String>,
    parent_item_id: Option<String>,
    payload: HarnessTelemetry,
) {
    let provenance = provenance(inner, message, turn_id, source_id, parent_item_id);
    inner
        .emit(HarnessEvent::Telemetry {
            record: HarnessTelemetryRecord {
                provenance,
                payload,
            },
        })
        .await;
}

fn stream_usage(value: &Value) -> StreamUsage {
    StreamUsage {
        input_tokens: count(value, "input_tokens").unwrap_or(0),
        cache_creation_input_tokens: count(value, "cache_creation_input_tokens").unwrap_or(0),
        cache_read_input_tokens: count(value, "cache_read_input_tokens").unwrap_or(0),
        output_tokens: count(value, "output_tokens").unwrap_or(0),
    }
}

fn context_window(result: &Value, model: Option<&str>) -> Option<u64> {
    let usage = result.get("modelUsage")?.as_object()?;
    let of = |entry: &Value| count(entry, "contextWindow").filter(|value| *value > 0);
    model
        .and_then(|model| usage.get(model))
        .and_then(of)
        .or_else(|| {
            (usage.len() == 1)
                .then(|| usage.values().next())
                .flatten()
                .and_then(of)
        })
        .or_else(|| usage.values().filter_map(of).max())
}

/// What a held `can_use_tool` request is, until HoH answers it.
#[derive(Clone)]
enum Pending {
    Approval {
        input: Value,
        tool_use_id: Option<String>,
        /// The `toolUseID` of the answer: always a string, as in T3 (the request id if the CLI
        /// sent none).
        native_id: String,
        approval_turn: Option<String>,
        session_updates: Option<Vec<Value>>,
    },
    Question {
        input: Value,
        questions: Vec<String>,
        native_id: String,
    },
}

/// Claude Code's refusal of `bypassPermissions` as root (T3 `CLAUDE_ROOT_REFUSAL`).
const ROOT_REFUSAL: &str =
    "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons";

const PROCESS_ENDED: &str = "the process ended";

type HostReply = oneshot::Sender<Result<Value, String>>;

#[derive(Default)]
struct State {
    /// Requests this side sent to the CLI (`initialize`, `interrupt`), by request id.
    host: HashMap<String, HostReply>,
    /// Requests the CLI sent here and still waits for, by the CLI's request id.
    pending: HashMap<String, Pending>,
    seen_approval_ids: HashSet<String>,
    started: HashSet<String>,
    /// Currently live, provider-native agent tasks in this CLI process. A task is stoppable only
    /// after a `task_started` frame identifies it as a local agent and ties it to a Claude tool
    /// call; task IDs from progress, snapshots, or unknown CLI versions are insufficient.
    native_tasks: HashMap<String, NativeTask>,
    /// A subagent tool call id to the Agent/Task call that owns it.
    item_parents: HashMap<String, String>,
    child_tool_ids: HashMap<(String, String), String>,
    child_actions: HashMap<String, HarnessAction>,
    task_calls: HashSet<String>,
    /// Provider tool ids keep the HoH turn where they originated. This outlives visible item
    /// settlement because background/subagent assistant frames may arrive in a later prompt.
    item_turns: HashMap<String, String>,
    declined: HashSet<String>,
    turn: Option<String>,
    interrupting: bool,
    /// Current streamed message id per root (`None`) or subagent parent call.
    message_ids: HashMap<Option<String>, String>,
    /// The native id of the session; the CLI may assign a new one when it resumes.
    native: String,
    /// Skills declared by this running Claude session.
    skills: HashSet<String>,
    /// Why the stream was cut off (a line that is not a contract message), for the window.
    violation: Option<String>,
    /// Content blocks of each assistant message already consumed (the CLI sends one `assistant`
    /// line per block, all with the same message id).
    consumed: HashMap<String, usize>,
    /// The session ended and released its open requests: nothing is held open any more.
    released: bool,
    /// The CLI called the last assistant message `authentication_failed`.
    auth_failed: bool,
    /// The uuid the running turn's prompt was sent with.
    prompt_uuid: Option<String>,
    /// This CLI has named a prompt of this session by its uuid (an echo in a `result`, or a
    /// `command_lifecycle`): T3 `promptEchoMode` other than `unknown`.
    echoes: bool,
    /// The model named by system/init, used to select its context window from result.modelUsage.
    model: Option<String>,
    /// The latest root assistant message's per-message usage (never result.usage, which aggregates
    /// multiple model calls in a turn).
    stream_usage: Option<StreamUsage>,
    /// The last model context window Claude reported. The CLI supplies this on a result, so the
    /// first turn gains it at completion and later streaming snapshots can reuse it immediately.
    context_window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NativeTask {
    run_id: Option<String>,
    tool_use_id: String,
}

#[derive(Clone, Copy, Default)]
struct StreamUsage {
    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: u64,
}

async fn emit_usage(inner: &Inner, usage: StreamUsage, max_tokens: Option<u64>) {
    inner
        .emit(HarnessEvent::Usage {
            input_tokens: usage.input_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            output_tokens: usage.output_tokens,
            max_tokens,
        })
        .await;
}

struct Inner {
    sup: Supervisor,
    events: Mutex<Option<mpsc::Sender<HarnessEvent>>>,
    state: Mutex<State>,
    /// One identity per spawned CLI process; a resume keeps the native session id but gets a new
    /// launch id, so the later fold can reset its cumulative model ledger without guessing.
    launch_id: String,
    hoh_session_id: Option<String>,
    cwd: PathBuf,
    next_request: AtomicU64,
    terminated: AtomicBool,
    interrupt_timeout: Duration,
    /// `CLAUDE_CONFIG_DIR` of the process, named when the login has expired.
    config_dir: Option<String>,
    bypass: bool,
    /// The sleeping watchers of unanswered interrupts: they do not outlive the session.
    timers: Mutex<Vec<tokio::task::AbortHandle>>,
}

pub(crate) struct ClaudeSession {
    inner: Arc<Inner>,
}

static NEXT_LAUNCH_ID: AtomicU64 = AtomicU64::new(1);

fn launch_id() -> String {
    let ordinal = NEXT_LAUNCH_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{}-{nanos}-{ordinal}", std::process::id())
}

/// The last handle gone without a stop kills the process group: a start the caller gave up on
/// («Стоп» before `initialize` is answered) must not leave the CLI waiting on its stdin. The
/// reader holds `Inner`, not this, as the stdout pump of the stdio harness does (its `Owner`).
impl Drop for ClaudeSession {
    fn drop(&mut self) {
        self.inner.sup.abandon();
    }
}

/// What a session needs besides the process.
pub(crate) struct SessionSettings {
    pub hoh_session_id: Option<String>,
    pub event_queue: usize,
    pub init_timeout: Duration,
    pub interrupt_timeout: Duration,
    pub config_dir: Option<String>,
    /// The CLI runs in `bypassPermissions` (full access).
    pub bypass: bool,
}

/// What `initialize` answered.
pub(crate) struct InitInfo {
    pub response: Value,
}

impl ClaudeSession {
    /// Take over a spawned process: read its frames, send `initialize`, wait for the answer.
    ///
    /// A process that exits first, or an answer that is not a successful `control_response`,
    /// fails with a message for the window (`version` is the already-checked CLI version).
    pub async fn start(
        sup: Supervisor,
        native: String,
        cwd: PathBuf,
        version: &str,
        settings: SessionSettings,
    ) -> Result<(Arc<ClaudeSession>, mpsc::Receiver<HarnessEvent>, InitInfo), HarnessFailure> {
        let frames = sup
            .take_frames()
            .ok_or_else(|| HarnessFailure::new(code::CLOSED, "process frames are taken"))?;
        let SessionSettings {
            hoh_session_id,
            event_queue,
            init_timeout,
            interrupt_timeout,
            config_dir,
            bypass,
        } = settings;
        let (events_tx, events_rx) = mpsc::channel(event_queue.max(1));
        let inner = Arc::new(Inner {
            sup,
            events: Mutex::new(Some(events_tx)),
            state: Mutex::new(State {
                native,
                ..State::default()
            }),
            launch_id: launch_id(),
            hoh_session_id,
            cwd,
            next_request: AtomicU64::new(1),
            terminated: AtomicBool::new(false),
            interrupt_timeout,
            config_dir,
            bypass,
            timers: Mutex::new(Vec::new()),
        });
        let (init_tx, init_rx) = oneshot::channel();
        let init_id = inner.request_id();
        lock(&inner.state).host.insert(init_id.clone(), init_tx);
        tokio::spawn(read_loop(inner.clone(), frames));
        let session = Arc::new(ClaudeSession { inner });
        let sent = session
            .inner
            .sup
            .send(&json!({
                "type": "control_request",
                "request_id": init_id,
                "request": { "subtype": "initialize" },
            }))
            .await;
        if let Err(error) = sent {
            return Err(session.failed_start(version, error.message).await);
        }
        let answer = tokio::select! {
            biased;
            answer = init_rx => Some(answer),
            _ = session.inner.sup.wait() => None,
            _ = tokio::time::sleep(init_timeout) => {
                session.inner.sup.terminate(Duration::from_millis(500)).await;
                return Err(HarnessFailure::new(
                    code::TIMEOUT,
                    version::protocol_message(version, "нет ответа на initialize"),
                ));
            }
        };
        match answer {
            Some(Ok(Ok(response))) => Ok((session, events_rx, InitInfo { response })),
            Some(Ok(Err(error))) if error == PROCESS_ENDED => {
                Err(session.failed_start(version, String::new()).await)
            }
            Some(Ok(Err(error))) => {
                session
                    .inner
                    .sup
                    .terminate(Duration::from_millis(500))
                    .await;
                Err(HarnessFailure::new(
                    code::PROTOCOL,
                    version::protocol_message(version, &format!("initialize: {error}")),
                ))
            }
            // The process ended (or the reader stopped) before it answered.
            _ => Err(session.failed_start(version, String::new()).await),
        }
    }

    /// The process did not come up: say why, from what it wrote.
    async fn failed_start(&self, version: &str, detail: String) -> HarnessFailure {
        self.inner
            .sup
            .stderr_drained(Duration::from_millis(500))
            .await;
        let tail = hoh_external_harness::redact::redact(&self.inner.sup.stderr_tail());
        let violation = lock(&self.inner.state).violation.clone();
        self.inner.sup.terminate(Duration::from_millis(500)).await;
        if tail.contains(ROOT_REFUSAL) {
            // T3 `ClaudeAdapterV2.ts:383-385`, `:765`: the CLI explains the refusal only on stderr.
            return HarnessFailure::new(
                code::HARNESS,
                format!(
                    "Claude Code exited before it started: {ROOT_REFUSAL}. Полный доступ (bypassPermissions) CLI не разрешает от root/sudo: запустите HoH под обычным пользователем или выберите режим «С подтверждением»."
                ),
            );
        }
        if tail.contains("No conversation found") {
            return HarnessFailure::new(
                code::SESSION_NOT_FOUND,
                "Сессия Claude Code не найдена: её нельзя продолжить.",
            );
        }
        let reason = match violation {
            Some(violation) => format!("{violation}; {}", tail.trim()),
            None if tail.trim().is_empty() => detail,
            None => tail,
        };
        HarnessFailure::new(
            code::PROTOCOL,
            version::protocol_message(
                version,
                &format!(
                    "процесс завершился до ответа на initialize: {}",
                    reason.trim()
                ),
            ),
        )
    }
}

impl ClaudeSession {
    pub(crate) fn set_skills(&self, skills: HashSet<String>) {
        lock(&self.inner.state).skills = skills;
    }

    /// One control request of HoH and the CLI's answer to it, within `timeout` (the probe's
    /// `reload_skills`, HOH-41).
    pub(crate) async fn control(
        &self,
        subtype: &str,
        timeout: Duration,
    ) -> Result<Value, HarnessFailure> {
        let id = self.inner.request_id();
        let (tx, rx) = oneshot::channel();
        lock(&self.inner.state).host.insert(id.clone(), tx);
        let sent = self
            .inner
            .send(json!({
                "type": "control_request",
                "request_id": id,
                "request": { "subtype": subtype },
            }))
            .await;
        if let Err(failure) = sent {
            lock(&self.inner.state).host.remove(&id);
            return Err(failure);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(answer))) => Ok(answer),
            Ok(Ok(Err(error))) => Err(HarnessFailure::new(code::HARNESS, error)),
            Ok(Err(_)) => Err(HarnessFailure::new(code::CLOSED, "the process ended")),
            Err(_) => {
                lock(&self.inner.state).host.remove(&id);
                Err(HarnessFailure::new(
                    code::PROTOCOL,
                    format!("no answer to {subtype}"),
                ))
            }
        }
    }

    /// Stop one known Claude Code agent task without interrupting its containing turn. Unknown,
    /// terminal, or non-agent task IDs fail closed. The control response is correlated by the
    /// unique request ID through `handle_control_response`.
    async fn stop_task_inner(
        inner: Arc<Inner>,
        task_id: &str,
        tool_use_id: &str,
    ) -> Result<(), HarnessFailure> {
        if task_id.is_empty() || tool_use_id.is_empty() {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "missing Claude task identity",
            ));
        }
        let known = native_task_matches(&lock(&inner.state), task_id, tool_use_id);
        if !known {
            return Err(HarnessFailure::new(
                code::PROTOCOL,
                "Claude task is not a known active agent task",
            ));
        }
        Self::control_request_inner(
            inner,
            json!({ "subtype": "stop_task", "task_id": task_id }),
            Duration::from_secs(30),
            "stop_task",
        )
        .await?;
        Ok(())
    }

    async fn control_request_inner(
        inner: Arc<Inner>,
        request: Value,
        timeout: Duration,
        operation: &str,
    ) -> Result<Value, HarnessFailure> {
        let id = inner.request_id();
        let (tx, rx) = oneshot::channel();
        lock(&inner.state).host.insert(id.clone(), tx);
        if let Err(failure) = inner
            .send(json!({ "type": "control_request", "request_id": id, "request": request }))
            .await
        {
            lock(&inner.state).host.remove(&id);
            return Err(failure);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(answer))) => Ok(answer),
            Ok(Ok(Err(error))) => Err(HarnessFailure::new(code::HARNESS, error)),
            Ok(Err(_)) => Err(HarnessFailure::new(code::CLOSED, "the process ended")),
            Err(_) => {
                lock(&inner.state).host.remove(&id);
                Err(HarnessFailure::new(
                    code::TIMEOUT,
                    format!("no answer to {operation}"),
                ))
            }
        }
    }

    /// End the process at once (a probe has nothing to finish).
    pub async fn terminate_now(&self) {
        self.inner.terminated.store(true, Ordering::SeqCst);
        abort_timers(&self.inner);
        self.inner.sup.terminate(Duration::from_millis(500)).await;
    }
}

impl Inner {
    fn approval_is_current(&self, state: &State, session_id: &str, request_id: &str) -> bool {
        self.hoh_session_id.as_deref() == Some(session_id)
            && !state.released
            && !state.interrupting
            && matches!(
                state.pending.get(request_id),
                Some(Pending::Approval { approval_turn: Some(turn), .. }) if state.turn.as_ref() == Some(turn)
            )
    }

    fn request_id(&self) -> String {
        format!("hoh-{}", self.next_request.fetch_add(1, Ordering::SeqCst))
    }

    async fn emit(&self, event: HarnessEvent) {
        let sender = lock(&self.events).clone();
        if let Some(sender) = sender {
            let _ = sender.send(event).await;
        }
    }

    fn close_events(&self) {
        lock(&self.events).take();
    }

    async fn send(&self, message: Value) -> Result<(), HarnessFailure> {
        self.sup.send(&message).await
    }

    /// The answer of a human is not dropped silently: the failure to write it (`closed`,
    /// `io-error` of the supervisor) goes to the caller unchanged.
    async fn reply(&self, request_id: &str, response: Value) -> Result<(), HarnessFailure> {
        self.send(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }))
        .await
    }

    async fn reply_error(&self, request_id: &str, error: &str) {
        let _ = self
            .send(json!({
                "type": "control_response",
                "response": { "subtype": "error", "request_id": request_id, "error": error },
            }))
            .await;
    }
}

async fn read_loop(inner: Arc<Inner>, mut frames: mpsc::Receiver<Frame>) {
    while let Some(frame) = frames.recv().await {
        match frame {
            Frame::Message(message) => handle_message(&inner, &message).await,
            Frame::Violation(message) => {
                lock(&inner.state).violation = Some(message.clone());
                release_requests(&inner).await;
                inner
                    .emit(HarnessEvent::SessionEnded {
                        reason: EndReason::ProtocolError,
                        message: Some(message),
                        exit_code: None,
                    })
                    .await;
                inner.sup.terminate(Duration::from_millis(500)).await;
                break;
            }
            Frame::Closed { truncated } => {
                end_of_stream(&inner, truncated).await;
                break;
            }
        }
    }
    fail_host_requests(&inner);
    abort_timers(&inner);
    inner.close_events();
}

/// The watchers of unanswered interrupts end with the session, not after their sleep.
fn abort_timers(inner: &Inner) {
    for timer in lock(&inner.timers).drain(..) {
        timer.abort();
    }
}

fn fail_host_requests(inner: &Inner) {
    for (_, reply) in lock(&inner.state).host.drain() {
        let _ = reply.send(Err(PROCESS_ENDED.to_owned()));
    }
}

async fn end_of_stream(inner: &Inner, truncated: bool) {
    if inner.terminated.load(Ordering::SeqCst) {
        return;
    }
    let exit = inner.sup.wait_timeout(Duration::from_secs(2)).await;
    inner.sup.stderr_drained(Duration::from_millis(500)).await;
    let tail = hoh_external_harness::redact::redact(&inner.sup.stderr_tail());
    let event = match exit {
        Some(exit) if exit.success() && !truncated => HarnessEvent::SessionEnded {
            reason: EndReason::Exited,
            message: None,
            exit_code: Some(0),
        },
        Some(exit) => HarnessEvent::SessionEnded {
            reason: EndReason::Crashed,
            message: Some(crash_message(exit.signal, &tail)),
            exit_code: exit.code.map(i64::from),
        },
        None => HarnessEvent::SessionEnded {
            reason: EndReason::StreamClosed,
            message: Some(tail).filter(|tail| !tail.is_empty()),
            exit_code: None,
        },
    };
    release_requests(inner).await;
    inner.emit(event).await;
}

/// Tell the host that every request still open is gone with the process (T3
/// `ClaudeAdapterV2.ts:7713`).
///
/// The events are not allowed to hold the stop back: what a full queue does not take at once is
/// delivered by a task that gives up when the reader is gone or after a while.
async fn release_requests(inner: &Inner) {
    let open: Vec<HarnessEvent> = {
        let mut state = lock(&inner.state);
        state.released = true;
        let mut open: Vec<_> = state
            .pending
            .drain()
            .map(|(request_id, _)| HarnessEvent::RequestResolved { request_id })
            .collect();
        let child_tools: Vec<_> = state
            .item_parents
            .iter()
            .filter(|(_, parent)| late_child(&state, Some(parent)))
            .map(|(id, _)| id.clone())
            .collect();
        open.extend(
            child_tools
                .into_iter()
                .map(|id| interrupt_tool(&mut state, id)),
        );
        open
    };
    let Some(sender) = lock(&inner.events).clone() else {
        return;
    };
    let mut late = Vec::new();
    for event in open {
        if let Err(mpsc::error::TrySendError::Full(event)) = sender.try_send(event) {
            late.push(event);
        }
    }
    if !late.is_empty() {
        tokio::spawn(async move {
            for event in late {
                if tokio::time::timeout(Duration::from_secs(30), sender.send(event))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
    }
}

/// The message of a crashed process: the signal that killed it (T3 `ClaudeAdapterV2.test.ts:22384`,
/// "Claude Code process terminated by signal SIGABRT"), then what it wrote to stderr.
fn crash_message(signal: Option<i32>, tail: &str) -> String {
    let tail = tail.trim();
    match (signal, tail.is_empty()) {
        (Some(signal), true) => format!(
            "Claude Code process terminated by signal {}",
            signal_name(signal)
        ),
        (Some(signal), false) => format!(
            "Claude Code process terminated by signal {}: {tail}",
            signal_name(signal)
        ),
        (None, true) => "Claude Code завершился с ошибкой".to_owned(),
        (None, false) => tail.to_owned(),
    }
}

fn signal_name(signal: i32) -> String {
    match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        other => return format!("{other}"),
    }
    .to_owned()
}

async fn handle_message(inner: &Inner, message: &Value) {
    match text(message, "type") {
        Some("control_response") => handle_control_response(inner, message),
        Some("control_request") => handle_control_request(inner, message).await,
        Some("control_cancel_request") => {
            if let Some(id) = text(message, "request_id") {
                let known = lock(&inner.state).pending.remove(id).is_some();
                if known {
                    inner
                        .emit(HarnessEvent::RequestResolved {
                            request_id: id.to_owned(),
                        })
                        .await;
                }
            }
        }
        Some("system") => handle_system(inner, message).await,
        Some("stream_event") => handle_stream_event(inner, message).await,
        Some("assistant") => handle_assistant(inner, message).await,
        Some("user") => handle_user(inner, message).await,
        Some("result") => handle_result(inner, message).await,
        // The CLI names the prompt it took: it echoes prompts (T3 `claudePromptLifecycle`).
        Some("command_lifecycle") => {
            let mut state = lock(&inner.state);
            if let Some(uuid) = text(message, "command_uuid")
                && state.prompt_uuid.as_deref() == Some(uuid)
            {
                state.echoes = true;
            }
        }
        // keep_alive, rate_limit_event, auth_status and anything newer: not part of the contract.
        _ => {}
    }
}

fn handle_control_response(inner: &Inner, message: &Value) {
    let Some(response) = message.get("response") else {
        return;
    };
    let Some(id) = text(response, "request_id") else {
        return;
    };
    let Some(reply) = lock(&inner.state).host.remove(id) else {
        return;
    };
    let _ = reply.send(if text(response, "subtype") == Some("success") {
        Ok(response.get("response").cloned().unwrap_or(Value::Null))
    } else {
        Err(text(response, "error").unwrap_or("error").to_owned())
    });
}

async fn handle_system(inner: &Inner, message: &Value) {
    let source_id = text(message, "uuid").map(str::to_owned);
    match text(message, "subtype") {
        Some("init") => {
            if let Some(model) = text(message, "model") {
                lock(&inner.state).model = Some(model.to_owned());
            }
            if let Some(id) = text(message, "session_id")
                && id != lock(&inner.state).native
            {
                lock(&inner.state).native = id.to_owned();
                inner
                    .emit(HarnessEvent::NativeSession {
                        native_session_id: id.into(),
                    })
                    .await;
            }
            if let Some(servers) = message.get("mcp_servers").and_then(Value::as_array) {
                let servers = servers
                    .iter()
                    .filter_map(|server| {
                        let name = text(server, "name")?.trim();
                        (!name.is_empty()).then(|| HarnessMcpServer {
                            name: name.to_owned(),
                            status: text(server, "status").map(str::to_owned),
                        })
                    })
                    .collect();
                emit_telemetry(
                    inner,
                    message,
                    None,
                    source_id,
                    None,
                    HarnessTelemetry::McpServers { servers },
                )
                .await;
            }
        }
        Some(subtype @ ("task_started" | "task_progress" | "task_notification")) => {
            let Some(task) = background_task(message) else {
                return;
            };
            if subtype == "task_started" {
                register_native_task(&mut lock(&inner.state), &task);
            } else if subtype == "task_notification"
                && text(message, "status").is_some_and(task_status_is_terminal)
            {
                retire_native_task(
                    &mut lock(&inner.state),
                    &task.task_id,
                    task.run_id.as_deref(),
                );
            }
            let workflow_progress = message
                .get("workflow_progress")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(workflow_progress)
                .collect();
            let update = HarnessBackgroundTaskUpdate {
                subtype: subtype.to_owned(),
                task,
                status: text(message, "status").map(str::to_owned),
                summary: text(message, "summary").map(str::to_owned),
                is_backgrounded: message.get("is_backgrounded").and_then(Value::as_bool),
                workflow_progress,
            };
            emit_telemetry(
                inner,
                message,
                None,
                source_id,
                text(message, "tool_use_id").map(str::to_owned),
                HarnessTelemetry::BackgroundTask { update },
            )
            .await;
        }
        Some("task_updated") => {
            let Some(task_id) = text(message, "task_id").filter(|id| !id.is_empty()) else {
                return;
            };
            let Some(patch) = message.get("patch").and_then(Value::as_object) else {
                return;
            };
            let patch = HarnessBackgroundTaskPatch {
                status: patch
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                end_time: patch.get("end_time").and_then(Value::as_u64),
                background: patch
                    .get("background")
                    .or_else(|| patch.get("is_backgrounded"))
                    .and_then(Value::as_bool),
            };
            if patch.status.as_deref().is_some_and(task_status_is_terminal) {
                retire_native_task(&mut lock(&inner.state), task_id, text(message, "run_id"));
            }
            emit_telemetry(
                inner,
                message,
                None,
                source_id,
                None,
                HarnessTelemetry::BackgroundTaskUpdated {
                    task_id: task_id.to_owned(),
                    run_id: text(message, "run_id").map(str::to_owned),
                    patch,
                },
            )
            .await;
        }
        Some("background_tasks_changed") => {
            let Some(tasks) = message.get("tasks").and_then(Value::as_array) else {
                return;
            };
            // A roster is authoritative only when every entry is understood. In particular,
            // preserve a genuine `[]`, but never turn a mixed/malformed roster into a plausible
            // partial or empty snapshot.
            let Some(tasks) = tasks.iter().map(background_task).collect() else {
                return;
            };
            emit_telemetry(
                inner,
                message,
                None,
                source_id,
                None,
                HarnessTelemetry::BackgroundTasksSnapshot { tasks },
            )
            .await;
        }
        _ => {}
    }
}

fn task_status_is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "killed" | "stopped" | "cancelled"
    )
}

fn register_native_task(state: &mut State, task: &HarnessBackgroundTask) {
    // The UI's provider-native stop affordance is specifically for child agents. Do not expose
    // Bash, MCP, monitor, workflow, or ambient task IDs as independently stoppable agents.
    let (Some(task_type), Some(tool_use_id)) =
        (task.task_type.as_deref(), task.tool_use_id.as_deref())
    else {
        return;
    };
    if task_type != "local_agent" || task.task_id.is_empty() || tool_use_id.is_empty() {
        return;
    }
    state.native_tasks.insert(
        task.task_id.clone(),
        NativeTask {
            run_id: task.run_id.clone(),
            tool_use_id: tool_use_id.to_owned(),
        },
    );
}

fn retire_native_task(state: &mut State, task_id: &str, run_id: Option<&str>) {
    let matches_current_run = state.native_tasks.get(task_id).is_some_and(|task| {
        match (task.run_id.as_deref(), run_id) {
            (Some(current), Some(event)) => current == event,
            // Legacy SDK frames do not include run_id. They may close by task ID only when the
            // current registration is also legacy; a late old run cannot retire a newer one.
            (None, None) => true,
            _ => false,
        }
    });
    if matches_current_run {
        state.native_tasks.remove(task_id);
    }
}

fn native_task_matches(state: &State, task_id: &str, tool_use_id: &str) -> bool {
    state
        .native_tasks
        .get(task_id)
        .is_some_and(|task| task.tool_use_id == tool_use_id)
}

fn scoped_child_id(id: &str, parent: Option<&str>) -> String {
    parent.map_or_else(
        || id.to_owned(),
        |parent| format!("child:{}:{parent}:{id}", parent.len()),
    )
}

fn late_child(state: &State, parent: Option<&str>) -> bool {
    parent.is_some_and(|parent| {
        state.task_calls.contains(parent) && state.item_turns.get(parent) != state.turn.as_ref()
    })
}

fn infer_child_tool_parent<'a>(state: &'a State, native_id: &str) -> Result<Option<&'a str>, ()> {
    let mut owners = state
        .child_tool_ids
        .iter()
        .filter_map(|((parent, id), key)| {
            (id == native_id && state.started.contains(key)).then_some(parent.as_str())
        });
    let owner = owners.next();
    if owners.next().is_some() {
        Err(())
    } else {
        Ok(owner)
    }
}

fn interrupt_tool(state: &mut State, item_id: String) -> HarnessEvent {
    state.started.remove(&item_id);
    state.declined.remove(&item_id);
    let parent_item_id = state.item_parents.remove(&item_id);
    let action = state.child_actions.remove(&item_id);
    if let Some(parent) = parent_item_id
        .as_ref()
        .filter(|_| late_child(state, parent_item_id.as_deref()))
    {
        let (title, input) = child_tool_fields(action.as_ref());
        return HarnessEvent::SubagentUpdated {
            update: HarnessSubagentUpdate {
                id: parent.clone(),
                item: Some(HarnessSubagentItem {
                    id: item_id,
                    kind: HarnessSubagentItemKind::Tool,
                    status: HarnessSubagentStatus::Interrupted,
                    text: String::new(),
                    title,
                    input,
                }),
                ..Default::default()
            },
        };
    }
    HarnessEvent::ItemCompleted {
        item_id,
        outcome: ItemOutcome::Interrupted,
        output: None,
        exit_code: None,
        parent_item_id,
    }
}

fn child_tool_fields(action: Option<&HarnessAction>) -> (Option<String>, Option<String>) {
    match action {
        Some(HarnessAction::Command { command, .. }) => {
            (Some("Command".to_owned()), Some(command.clone()))
        }
        Some(HarnessAction::FileChange { changes }) => (
            Some("File change".to_owned()),
            Some(
                changes
                    .iter()
                    .map(|change| change.path.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        ),
        Some(HarnessAction::Tool { name, input }) => (Some(name.clone()), Some(input.to_string())),
        Some(HarnessAction::Permission { description }) => {
            (Some("Permission".to_owned()), Some(description.clone()))
        }
        None => (None, None),
    }
}

async fn emit_child_item(inner: &Inner, parent: String, item: HarnessSubagentItem) {
    inner
        .emit(HarnessEvent::SubagentUpdated {
            update: HarnessSubagentUpdate {
                id: parent,
                item: Some(item),
                ..Default::default()
            },
        })
        .await;
}

async fn handle_stream_event(inner: &Inner, message: &Value) {
    let parent_item_id = text(message, "parent_tool_use_id").map(str::to_owned);
    let Some(event) = message.get("event") else {
        return;
    };
    match text(event, "type") {
        Some("message_start") => {
            let id = event
                .get("message")
                .and_then(|m| text(m, "id"))
                .map(str::to_owned);
            let usage = event
                .get("message")
                .and_then(|message| message.get("usage"))
                .map(stream_usage);
            let max_tokens = {
                let mut state = lock(&inner.state);
                if let Some(id) = id {
                    state.message_ids.insert(parent_item_id.clone(), id);
                }
                if parent_item_id.is_none() {
                    state.stream_usage = usage;
                    Some(state.context_window)
                } else {
                    None
                }
            };
            if let (Some(usage), Some(max_tokens)) = (usage, max_tokens) {
                emit_usage(inner, usage, max_tokens).await;
            }
        }
        Some("message_delta") => {
            if parent_item_id.is_some() {
                return;
            }
            let Some(delta) = event.get("usage") else {
                return;
            };
            let snapshot = {
                let mut state = lock(&inner.state);
                let max_tokens = state.context_window;
                if let Some(usage) = state.stream_usage.as_mut() {
                    if let Some(value) = count(delta, "input_tokens") {
                        usage.input_tokens = value;
                    }
                    if let Some(value) = count(delta, "cache_creation_input_tokens") {
                        usage.cache_creation_input_tokens = value;
                    }
                    if let Some(value) = count(delta, "cache_read_input_tokens") {
                        usage.cache_read_input_tokens = value;
                    }
                    if let Some(value) = count(delta, "output_tokens") {
                        usage.output_tokens = value;
                    }
                    Some((*usage, max_tokens))
                } else {
                    None
                }
            };
            if let Some((usage, max_tokens)) = snapshot {
                emit_usage(inner, usage, max_tokens).await;
            }
        }
        Some("content_block_start") => {
            let kind = event
                .get("content_block")
                .and_then(|block| text(block, "type"));
            if matches!(kind, Some("thinking" | "redacted_thinking")) {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                let message_id = block_id(inner, parent_item_id.as_deref(), None, index as usize);
                inner
                    .emit(HarnessEvent::ReasoningDelta {
                        message_id,
                        text: String::new(),
                        parent_item_id,
                    })
                    .await;
            }
        }
        Some("content_block_delta") => {
            let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
            let Some(delta) = event.get("delta") else {
                return;
            };
            let message_id = block_id(inner, parent_item_id.as_deref(), None, index as usize);
            match text(delta, "type") {
                Some("text_delta") => {
                    if let Some(text) = text(delta, "text") {
                        inner
                            .emit(HarnessEvent::TextDelta {
                                message_id,
                                text: text.to_owned(),
                                parent_item_id: parent_item_id.clone(),
                            })
                            .await;
                    }
                }
                Some("thinking_delta") => {
                    if let Some(text) = text(delta, "thinking") {
                        inner
                            .emit(HarnessEvent::ReasoningDelta {
                                message_id,
                                text: text.to_owned(),
                                parent_item_id: parent_item_id.clone(),
                            })
                            .await;
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// `<message id>:<block index>` — the same for the streamed deltas and the final block.
fn block_id(
    inner: &Inner,
    parent_item_id: Option<&str>,
    message_id: Option<&str>,
    index: usize,
) -> String {
    let parent = parent_item_id.map(str::to_owned);
    let current = lock(&inner.state).message_ids.get(&parent).cloned();
    let id = message_id.map(str::to_owned).or(current);
    let id = scoped_child_id(id.as_deref().unwrap_or("message"), parent_item_id);
    format!("{id}:{index}")
}

async fn handle_assistant(inner: &Inner, message: &Value) {
    // T3 `ClaudeAdapterV2.ts:11034`: the CLI names an expired login on the message itself.
    if message
        .get("error")
        .or_else(|| message.get("message").and_then(|body| body.get("error")))
        .and_then(Value::as_str)
        == Some("authentication_failed")
    {
        lock(&inner.state).auth_failed = true;
    }
    let parent_item_id = text(message, "parent_tool_use_id").map(str::to_owned);
    let Some(body) = message.get("message") else {
        return;
    };
    let telemetry_source_id = text(body, "id").map(str::to_owned);
    // The visible stream still needs an internal key for id-less provider frames. That fallback
    // is deliberately separate from telemetry provenance: it is not a provider identity.
    let message_id = scoped_child_id(
        telemetry_source_id.as_deref().unwrap_or("message"),
        parent_item_id.as_deref(),
    );
    let (origin_turn, late) = {
        let state = lock(&inner.state);
        let origin = match parent_item_id.as_deref() {
            Some(parent) => state.item_turns.get(parent).cloned(),
            None => state.turn.clone(),
        };
        (origin, late_child(&state, parent_item_id.as_deref()))
    };
    if let Some(usage) = body.get("usage").and_then(token_usage) {
        emit_telemetry(
            inner,
            message,
            origin_turn.clone(),
            telemetry_source_id,
            parent_item_id.clone(),
            HarnessTelemetry::AssistantUsage { usage },
        )
        .await;
    }
    let Some(blocks) = body.get("content").and_then(Value::as_array) else {
        return;
    };
    for block in blocks {
        let ordinal = {
            let mut state = lock(&inner.state);
            let slot = state.consumed.entry(message_id.clone()).or_insert(0);
            let ordinal = *slot;
            *slot += 1;
            ordinal
        };
        let id = format!("{message_id}:{ordinal}");
        if let Some(parent) = parent_item_id.as_ref().filter(|_| late) {
            let content = match text(block, "type") {
                Some("text") => {
                    text(block, "text").map(|value| (HarnessSubagentItemKind::Message, value))
                }
                Some("thinking") => {
                    text(block, "thinking").map(|value| (HarnessSubagentItemKind::Reasoning, value))
                }
                _ => None,
            };
            if let Some((kind, value)) = content {
                emit_child_item(
                    inner,
                    parent.clone(),
                    HarnessSubagentItem {
                        id,
                        kind,
                        status: HarnessSubagentStatus::Completed,
                        text: value.to_owned(),
                        title: None,
                        input: None,
                    },
                )
                .await;
                continue;
            }
        }
        match text(block, "type") {
            Some("text") => {
                if let Some(text) = text(block, "text") {
                    inner
                        .emit(HarnessEvent::TextFinal {
                            message_id: id,
                            text: text.to_owned(),
                            parent_item_id: parent_item_id.clone(),
                        })
                        .await;
                }
            }
            Some("thinking") => {
                if let Some(text) = text(block, "thinking") {
                    inner
                        .emit(HarnessEvent::ReasoningFinal {
                            message_id: id,
                            text: text.to_owned(),
                            parent_item_id: parent_item_id.clone(),
                        })
                        .await;
                }
            }
            Some("tool_use") => {
                if let (Some(tool_id), Some(name)) = (text(block, "id"), text(block, "name")) {
                    ensure_item_started(
                        inner,
                        tool_id,
                        name,
                        block.get("input"),
                        parent_item_id.clone(),
                        origin_turn.clone(),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

async fn ensure_item_started(
    inner: &Inner,
    id: &str,
    name: &str,
    input: Option<&Value>,
    parent_item_id: Option<String>,
    origin_turn: Option<String>,
) -> String {
    let (id, fresh, late) = {
        let mut state = lock(&inner.state);
        let mut key = id.to_owned();
        if let Some(parent_item_id) = parent_item_id.as_ref() {
            let collision = state
                .child_tool_ids
                .keys()
                .any(|(owner, native)| native == id && owner != parent_item_id);
            let native_key = (parent_item_id.clone(), id.to_owned());
            key = state
                .child_tool_ids
                .entry(native_key)
                .or_insert_with(|| {
                    if collision {
                        scoped_child_id(id, Some(parent_item_id))
                    } else {
                        id.to_owned()
                    }
                })
                .clone();
            state
                .item_parents
                .insert(key.clone(), parent_item_id.clone());
        }
        if let Some(origin_turn) = origin_turn {
            state.item_turns.entry(key.clone()).or_insert(origin_turn);
        }
        if matches!(name, "Agent" | "Task") {
            state.task_calls.insert(key.clone());
        }
        let late = late_child(&state, parent_item_id.as_deref());
        let fresh = state.started.insert(key.clone());
        (key, fresh, late)
    };
    if fresh {
        let action = action_for(name, input.unwrap_or(&Value::Null), &inner.cwd).await;
        if let Some(parent) = parent_item_id.as_ref() {
            lock(&inner.state)
                .child_actions
                .insert(id.clone(), action.clone());
            if late {
                let (title, input) = child_tool_fields(Some(&action));
                emit_child_item(
                    inner,
                    parent.clone(),
                    HarnessSubagentItem {
                        id: id.clone(),
                        kind: HarnessSubagentItemKind::Tool,
                        status: HarnessSubagentStatus::Running,
                        text: String::new(),
                        title,
                        input,
                    },
                )
                .await;
                return id;
            }
        }
        inner
            .emit(HarnessEvent::ItemStarted {
                item_id: id.clone(),
                action,
                parent_item_id,
            })
            .await;
    }
    id
}

/// For package (б) (`approval: never` by a list), which is off: a command whose folder cannot be
/// told is given `/`, so that the slot asks. In mode (a) the slot asks about every command anyway,
/// and a made-up `/` would only mislead the window and the classifier (relative paths of the
/// command are read from it), so the shown folder is the true one: where the session started.
const STRICT_FOLDER: bool = false;

/// Characters that let a command line build, hide or chain a change of folder.
const SHELL_SYNTAX: &str = "$`\\;&|(){}<>\n\r";
/// Words that run, or can run, another command or change the folder.
const FOLDER_WORDS: [&str; 17] = [
    "cd", "pushd", "popd", "builtin", "command", "eval", "exec", "source", "env", "xargs", "sh",
    "bash", "zsh", "time", "nohup", "sudo", "chdir",
];

/// Options that move the working folder of a command (`make -C /etc`, `git -C x`, `tar -C /`);
/// a word equal to one, or starting with one (`--prefix=/x`, `-C/x`), makes the folder unknown.
const FOLDER_OPTIONS: [&str; 7] = [
    "--directory",
    "--prefix",
    "--git-dir",
    "--work-tree",
    "--cwd",
    "--chdir",
    "-chdir",
];

fn moves_folder(word: &str) -> bool {
    FOLDER_OPTIONS.iter().any(|option| word.starts_with(option))
        // `-C` alone or with a path; `-C3` (context lines of grep) is a number.
        || word
            .strip_prefix("-C")
            .is_some_and(|rest| rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()))
}

/// The folder a command runs in. The contract has no "unknown", so a command whose folder cannot
/// be told is given the filesystem root: outside any session folder, so the slot asks (fail
/// closed). A allow-list, no shell parsing: the folder of the session only for a line without
/// any of [`SHELL_SYNTAX`] and without a word of [`FOLDER_WORDS`] or [`FOLDER_OPTIONS`] (`ls`, `cat a.txt`,
/// `rg foo src`); everything else, `cd x && make` included, is unknown.
pub(crate) fn command_cwd(command: &str, session: &std::path::Path) -> String {
    // The quotes of the shell are gone before it looks for a program: `c''d` is `cd`.
    let unquoted = command.replace(['\'', '"'], "");
    let words = || unquoted.split_whitespace();
    let plain = !command.contains(|c: char| SHELL_SYNTAX.contains(c))
        && !words().any(|word| {
            // `/bin/sh`, `/usr/bin/env`: the name of the program, not its path.
            let name = word.rsplit('/').next().unwrap_or(word);
            FOLDER_WORDS.contains(&name) || moves_folder(word)
        })
        // `.` is `source` only as the program; as an argument (`ls .`) it is a path.
        && words().next() != Some(".");
    if plain {
        session.to_string_lossy().into_owned()
    } else {
        "/".to_owned()
    }
}

/// What a Claude tool call is, in the contract's words.
pub(crate) async fn action_for(name: &str, input: &Value, cwd: &std::path::Path) -> HarnessAction {
    if let Some(tool) = name.strip_prefix("mcp__atelier_visuals__")
        && let Some(action) = hoh_external_harness::visuals::action(tool, input)
    {
        return action;
    }
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
            .map(str::to_owned)
    };
    match name {
        "Bash" => {
            if let Some(command) = field(&["command"]) {
                let cwd = if STRICT_FOLDER {
                    command_cwd(&command, cwd)
                } else {
                    cwd.to_string_lossy().into_owned()
                };
                return HarnessAction::Command {
                    command,
                    cwd: Some(cwd),
                };
            }
        }
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            if let Some(path) = field(&["file_path", "notebook_path", "path"]) {
                let exists = tokio::fs::try_exists(cwd.join(&path))
                    .await
                    .unwrap_or(false);
                let kind = if name == "Write" && !exists {
                    FileChangeKind::Add
                } else {
                    FileChangeKind::Update
                };
                return HarnessAction::FileChange {
                    changes: vec![FileChange {
                        path,
                        kind,
                        move_path: None,
                    }],
                };
            }
        }
        _ => {}
    }
    HarnessAction::Tool {
        name: name.to_owned(),
        input: input.clone(),
    }
}

async fn handle_user(inner: &Inner, message: &Value) {
    let message_parent = text(message, "parent_tool_use_id").map(str::to_owned);
    let Some(blocks) = message
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for block in blocks {
        if text(block, "type") != Some("tool_result") {
            continue;
        }
        let Some(id) = text(block, "tool_use_id") else {
            continue;
        };
        let (item_id, known, declined, parent_item_id, late, action) = {
            let mut state = lock(&inner.state);
            let item_id = match message_parent.as_ref() {
                Some(parent) => state
                    .child_tool_ids
                    .get(&(parent.clone(), id.to_owned()))
                    .cloned()
                    .unwrap_or_else(|| id.to_owned()),
                None => match infer_child_tool_parent(&state, id) {
                    Ok(Some(parent)) => {
                        state.child_tool_ids[&(parent.to_owned(), id.to_owned())].clone()
                    }
                    Ok(None) => id.to_owned(),
                    Err(()) => continue,
                },
            };
            if let (Some(expected), Some(actual)) =
                (message_parent.as_ref(), state.item_parents.get(&item_id))
                && expected != actual
            {
                continue;
            }
            let parent_item_id = state
                .item_parents
                .remove(&item_id)
                .or_else(|| message_parent.clone());
            let late = late_child(&state, parent_item_id.as_deref());
            (
                item_id.clone(),
                state.started.remove(&item_id),
                state.declined.remove(&item_id),
                parent_item_id,
                late,
                state.child_actions.remove(&item_id),
            )
        };
        if !known {
            continue;
        }
        let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
        let outcome = if declined {
            ItemOutcome::Declined
        } else if non_execution_kind(message, id)
            .is_some_and(|kind| matches!(kind, "cancelled" | "interrupted"))
        {
            // T3 `ClaudeAdapterV2.test.ts:8208`: the CLI says the tool never ran.
            ItemOutcome::Interrupted
        } else if failed {
            ItemOutcome::Failed
        } else {
            ItemOutcome::Completed
        };
        let output = tool_result_text(block.get("content"));
        if let Some(parent) = parent_item_id.as_ref().filter(|_| late) {
            let (title, input) = child_tool_fields(action.as_ref());
            let status = match outcome {
                ItemOutcome::Completed => HarnessSubagentStatus::Completed,
                ItemOutcome::Failed | ItemOutcome::Declined => HarnessSubagentStatus::Failed,
                ItemOutcome::Interrupted => HarnessSubagentStatus::Interrupted,
            };
            emit_child_item(
                inner,
                parent.clone(),
                HarnessSubagentItem {
                    id: item_id,
                    kind: HarnessSubagentItemKind::Tool,
                    status,
                    text: output,
                    title,
                    input,
                },
            )
            .await;
        } else {
            inner
                .emit(HarnessEvent::ItemCompleted {
                    item_id,
                    outcome,
                    output: Some(output),
                    exit_code: None,
                    parent_item_id,
                })
                .await;
        }
    }
}

/// `tool_result_meta: [{id, non_execution_kind}]` of a `user` line (T3 `ClaudeAdapterV2.ts:4327-4340`).
fn non_execution_kind<'a>(message: &'a Value, tool_use_id: &str) -> Option<&'a str> {
    message
        .get("tool_result_meta")?
        .as_array()?
        .iter()
        .find(|meta| text(meta, "id") == Some(tool_use_id))
        .and_then(|meta| text(meta, "non_execution_kind"))
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| text(block, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The prompt uuids a `result` names as the ones it answers (T3 `claudeEchoedPromptUuids`).
fn echoed_uuids(message: &Value) -> Vec<&str> {
    match message.get("user_message_uuids").and_then(Value::as_array) {
        Some(uuids) => uuids.iter().filter_map(Value::as_str).collect(),
        None => text(message, "user_message_uuid").into_iter().collect(),
    }
}

/// A `result` of a turn the CLI ran on its own (a background task's notification, a wake), not
/// of the prompt this session sent: it ends no turn here (T3 `isClaudeResultForOtherTurn`,
/// `isClaudeEmptyTaskNotificationSuccess`). Pilot 22.11: a CLI resumed after «Стоп» answered a
/// background command lost with the old process first; taken for the prompt's answer, it closed
/// the turn at once, the window went idle with no «Стоп» to press, and the real answer came
/// between turns. Without an echo, an origin other than `human` proves another turn only on a
/// CLI that echoes prompts (on another, the prompt may be folded into that turn).
fn of_another_turn(state: &mut State, message: &Value) -> bool {
    let echoed = echoed_uuids(message);
    if !echoed.is_empty() {
        state.echoes = true;
        return !state
            .prompt_uuid
            .as_deref()
            .is_some_and(|ours| echoed.contains(&ours));
    }
    let origin = message
        .get("origin")
        .and_then(|origin| text(origin, "kind"));
    let lifecycle = origin == Some("task-notification")
        && text(message, "subtype") == Some("success")
        && message.get("is_error").and_then(Value::as_bool) != Some(true)
        && message.get("num_turns").and_then(Value::as_u64) == Some(0)
        && text(message, "result").unwrap_or("").is_empty();
    lifecycle || (state.echoes && origin.is_some_and(|kind| kind != "human"))
}

async fn handle_result(inner: &Inner, message: &Value) {
    let (telemetry_turn, other_turn) = {
        let mut state = lock(&inner.state);
        let other = state.turn.is_some() && of_another_turn(&mut state, message);
        (if other { None } else { state.turn.clone() }, other)
    };
    let usage = message.get("usage").and_then(token_usage);
    let model_usage = message.get("modelUsage").and_then(model_usage);
    let total_cost_usd = non_negative(message, "total_cost_usd");
    if usage.is_some() || model_usage.is_some() || total_cost_usd.is_some() {
        let user_message_uuids = echoed_uuids(message)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let origin = message
            .get("origin")
            .and_then(|value| text(value, "kind"))
            .map(str::to_owned);
        emit_telemetry(
            inner,
            message,
            telemetry_turn,
            text(message, "uuid").map(str::to_owned),
            None,
            HarnessTelemetry::ResultUsage {
                usage,
                model_usage,
                total_cost_usd,
                user_message_uuids,
                origin,
            },
        )
        .await;
    }
    if other_turn {
        return;
    }
    let reported_context_window = {
        let model = lock(&inner.state).model.clone();
        context_window(message, model.as_deref())
    };
    let failed = message.get("is_error").and_then(Value::as_bool) == Some(true)
        || text(message, "subtype").is_some_and(|subtype| subtype != "success");
    let (turn, interrupted, open, withdrawn, auth_failed, usage, max_tokens) = {
        let mut state = lock(&inner.state);
        state.prompt_uuid = None;
        let stops_children = state.interrupting || failed;
        let finished: Vec<String> = state
            .started
            .iter()
            .filter(|id| {
                stops_children
                    || state
                        .item_parents
                        .get(*id)
                        .is_none_or(|parent| !state.task_calls.contains(parent))
            })
            .cloned()
            .collect();
        let open: Vec<_> = finished
            .into_iter()
            .map(|id| interrupt_tool(&mut state, id))
            .collect();
        state.consumed.retain(|id, _| id.starts_with("child:"));
        state.message_ids.remove(&None);
        if reported_context_window.is_some() {
            state.context_window = reported_context_window;
        }
        let withdrawn: Vec<String> = state.pending.drain().map(|(id, _)| id).collect();
        (
            state.turn.take(),
            std::mem::take(&mut state.interrupting),
            open,
            withdrawn,
            std::mem::take(&mut state.auth_failed),
            state.stream_usage.take(),
            state.context_window,
        )
    };
    for request_id in withdrawn {
        inner
            .emit(HarnessEvent::RequestResolved { request_id })
            .await;
    }
    for event in open {
        inner.emit(event).await;
    }
    let Some(turn_id) = turn else {
        return;
    };
    if let Some(usage) = usage {
        emit_usage(inner, usage, max_tokens).await;
    }
    let event = if interrupted {
        HarnessEvent::TurnAborted { turn_id }
    } else if failed {
        let detail = text(message, "result")
            .or_else(|| text(message, "subtype"))
            .unwrap_or("error");
        // T3 `:12016-12042`: a 403 shows the CLI's own text (login cannot grant access); an
        // expired login is named instead of the terminal API error.
        let forbidden = message.get("api_error_status").and_then(Value::as_u64) == Some(403);
        let detail = if auth_failed && !forbidden {
            signed_out_message(&inner.cwd, inner.config_dir.as_deref())
        } else {
            detail.to_owned()
        };
        HarnessEvent::TurnFailed {
            turn_id,
            error: HarnessFailure::new(code::HARNESS, detail),
        }
    } else {
        HarnessEvent::TurnCompleted { turn_id }
    };
    inner.emit(event).await;
}

async fn handle_control_request(inner: &Inner, message: &Value) {
    let Some(request_id) = text(message, "request_id") else {
        return;
    };
    let Some(request) = message.get("request") else {
        return;
    };
    match text(request, "subtype") {
        Some("can_use_tool") => {
            let parent =
                text(request, "parent_tool_use_id").or_else(|| text(message, "parent_tool_use_id"));
            can_use_tool(inner, request_id, request, parent).await;
        }
        _ => {
            inner
                .reply_error(request_id, "unsupported control request")
                .await;
        }
    }
}

/// The login of Claude Code has expired (T3 `claudeSignedOutMessage`): says how to renew it and
/// where the CLI looks for it.
fn signed_out_message(cwd: &std::path::Path, config_dir: Option<&str>) -> String {
    let config = config_dir.map_or_else(String::new, |dir| format!("; папка настроек {dir}"));
    format!(
        "Вход в Claude Code истёк или не выполнен: run `claude auth login` в терминале и повторите \
(папка сессии {}{config}).",
        serde_json::Value::String(cwd.to_string_lossy().into_owned())
    )
}

/// `can_use_tool`: T3 `ClaudeAdapterV2.ts` `canUseToolEffect`. `AskUserQuestion` becomes a
/// question; everything else a permission request.
async fn can_use_tool(inner: &Inner, request_id: &str, request: &Value, parent: Option<&str>) {
    let name = text(request, "tool_name").unwrap_or("tool");
    let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
    let native_id = text(request, "tool_use_id")
        .unwrap_or(request_id)
        .to_owned();
    let mut tool_use_id = text(request, "tool_use_id").map(str::to_owned);
    let attribution = {
        let state = lock(&inner.state);
        let parent = match (parent, tool_use_id.as_deref()) {
            (Some(parent), _) => Ok(Some(parent)),
            (None, Some(id)) => infer_child_tool_parent(&state, id),
            _ => Ok(None),
        };
        parent.map(|parent| {
            let origin_turn = parent
                .and_then(|id| state.item_turns.get(id).cloned())
                .or_else(|| state.turn.clone());
            (parent.map(str::to_owned), origin_turn)
        })
    };
    let Ok((parent_item_id, origin_turn)) = attribution else {
        inner
            .reply_error(request_id, "Ambiguous subagent tool identity")
            .await;
        return;
    };
    if name == "ExitPlanMode" {
        if let Some(id) = tool_use_id.as_deref() {
            ensure_item_started(
                inner,
                id,
                name,
                Some(&input),
                parent_item_id.clone(),
                origin_turn,
            )
            .await;
        }
        let captured = json!({
            "behavior": "deny",
            "message": "The client captured your proposed plan. Stop here and wait for the user's feedback or implementation request in a later turn.",
            "toolUseID": native_id,
        });
        let _ = inner.reply(request_id, captured).await;
        return;
    }
    if name == "AskUserQuestion" {
        let (questions, texts) = questions_from(&input);
        lock(&inner.state).pending.insert(
            request_id.to_owned(),
            Pending::Question {
                input,
                questions: texts,
                native_id,
            },
        );
        inner
            .emit(HarnessEvent::QuestionAsked {
                request_id: request_id.to_owned(),
                questions,
                parent_item_id,
            })
            .await;
        return;
    }
    if let Some(id) = tool_use_id.as_deref() {
        tool_use_id = Some(
            ensure_item_started(
                inner,
                id,
                name,
                Some(&input),
                parent_item_id.clone(),
                origin_turn.clone(),
            )
            .await,
        );
    }
    if inner.bypass && is_removal_safety_refusal(name, request) {
        // T3 `ClaudeAdapterV2.ts:12494-12510`: the CLI's own removal check refused it under
        // bypass; the model is told so, and the human is not asked to override a safety check.
        let safety = strip_terminal_escapes(text(request, "decision_reason").unwrap_or_default());
        let safety = safety.trim();
        let denial = json!({
            "behavior": "deny",
            "message": format!(
                "Claude Code's removal safety check denied this command; the user did not reject it. The command did not run. Do not bypass the check by splitting the removal, putting it in a script, or using another tool or shell. If the warning below supplies a safe rewrite, use it and let the same check evaluate it. Otherwise continue the rest of the task without the removal and tell the user what you needed to delete and why. Warning: {safety}"
            ),
            "toolUseID": native_id,
        });
        let _ = inner.reply(request_id, denial).await;
        return;
    }
    let reason = approval_reason(name, &input, request);
    let action = action_for(name, &input, &inner.cwd).await;
    {
        let mut state = lock(&inner.state);
        // A reused native callback id is ambiguous for a signed decision.
        let approval_turn = if state.seen_approval_ids.insert(request_id.to_owned()) {
            origin_turn
        } else {
            None
        };
        state.pending.insert(
            request_id.to_owned(),
            Pending::Approval {
                input,
                tool_use_id: tool_use_id.clone(),
                native_id,
                approval_turn,
                session_updates: session_permission_updates(name, request),
            },
        );
    }
    inner
        .emit(HarnessEvent::ApprovalRequested {
            request_id: request_id.to_owned(),
            item_id: tool_use_id,
            action,
            reason,
            parent_item_id,
        })
        .await;
}

/// Match T3's toSessionPermissionUpdates. Never write the CLI's suggested
/// project/user settings, even if a suggestion names a persistent destination.
fn session_permission_updates(name: &str, request: &Value) -> Option<Vec<Value>> {
    if request["suppress_always_allow_rule"] == true || request["suppressAlwaysAllowRule"] == true {
        return None;
    }
    let mut updates = match &request["permission_suggestions"] {
        Value::Array(values) => values.clone(),
        Value::Null => Vec::new(),
        _ => return None,
    };
    if updates.is_empty() {
        updates.push(json!({"type":"addRules","rules":[{"toolName":name}],"behavior":"allow"}));
    }
    for update in &mut updates {
        update
            .as_object_mut()?
            .insert("destination".into(), json!("session"));
    }
    Some(updates)
}

/// Under bypass the CLI's removal warnings (T3 `:12494-12508`; the SDK omits the CLI's
/// discriminator, so the texts are matched): `Dangerous rm`/`rmdir …`, and the two `shell -c`
/// messages, unless an ask rule of the user matched.
fn is_removal_safety_refusal(name: &str, request: &Value) -> bool {
    static DANGEROUS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dangerous = DANGEROUS.get_or_init(|| {
        regex::Regex::new(r"(?i)^Dangerous rm(?:dir)?\b").expect("a fixed pattern")
    });
    let reason = strip_terminal_escapes(text(request, "decision_reason").unwrap_or_default());
    let reason = reason.trim();
    name == "Bash"
        && request.get("matched_ask_rule").is_none_or(Value::is_null)
        && (dangerous.is_match(reason)
            || reason == "This shell -c script runs rm and could not be checked"
            || reason == "A permission rule denies a command in this shell -c script")
}

/// The prompt T3 shows (`ClaudeAdapterV2.ts:12511-12517`): the command itself, else the CLI's
/// title, description, decision reason, else a summary of the call.
pub(crate) fn approval_prompt(name: &str, input: &Value, request: &Value) -> String {
    // As in T3: the command if it is not blank (as it is, untrimmed); then, by `??`, the first of
    // title, description, decision reason that is present at all (an empty title is chosen).
    text(input, "command")
        .filter(|command| !command.trim().is_empty())
        .or_else(|| text(request, "title"))
        .or_else(|| text(request, "description"))
        .or_else(|| text(request, "decision_reason"))
        .map(str::to_owned)
        .unwrap_or_else(|| summarize_tool(name, input))
}

/// `stripVTControlCharacters` of Node (the ansi-regex pattern it uses): the CLI's prompt renderer
/// leaves terminal escapes in its texts (T3 `ClaudeAdapterV2.ts:4367`). Only what the pattern
/// matches goes (`ESC[31m`, `ESC]0;title BEL`, `ESC(B`, the C1 forms); a bare `\r` or BEL stays.
pub(crate) fn strip_terminal_escapes(value: &str) -> String {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        regex::Regex::new(concat!(
            r"[\x{1B}\x{9B}][\[\]()#;?]*",
            r"(?:(?:(?:(?:;[-a-zA-Z0-9/#&.:=?%@~_]+)*|[a-zA-Z0-9]+(?:;[-a-zA-Z0-9/#&.:=?%@~_]*)*)?",
            r"(?:\x{07}|\x{1B}\x{5C}|\x{9C}))",
            r"|(?:(?:[0-9]{1,4}(?:;[0-9]{0,4})*)?[0-9A-PR-TZcf-ntqry=><~]))",
        ))
        .expect("the pattern of Node's stripVTControlCharacters")
    });
    pattern.replace_all(value, "").into_owned()
}

/// The first `limit` UTF-16 units of `value` (JS `slice(0, limit)`), cut at a character.
fn slice_utf16(value: &str, limit: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in value.chars() {
        units += c.len_utf16();
        if units > limit {
            break;
        }
        out.push(c);
    }
    out
}

const SUMMARY_LIMIT: usize = 400;

/// `summarizeClaudeToolRequest`, T3 `ClaudeAdapterV2.ts:4120-4132`.
fn summarize_tool(name: &str, input: &Value) -> String {
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| text(input, key))
            .map(|value| slice_utf16(value, SUMMARY_LIMIT))
    };
    if let Some(command) = first(&["command", "cmd", "script"]) {
        return format!("{name}: {command}");
    }
    if let Some(path) = first(&["file_path", "path", "filename", "fileName"]) {
        return format!("{name}: {path}");
    }
    // Keys in the order the CLI sent them (`preserve_order`), written as `JSON.stringify` does.
    let serialized = hoh_util_values::js_json_stringify(input);
    if serialized.encode_utf16().count() <= SUMMARY_LIMIT {
        format!("{name}: {serialized}")
    } else {
        format!("{name}: {}...", slice_utf16(&serialized, SUMMARY_LIMIT - 3))
    }
}

/// The reason is the CLI's decision reason unless it only repeats the prompt
/// (T3 `claudeApprovalPresentation`, `ClaudeAdapterV2.ts:4360-4387`).
pub(crate) fn approval_reason(name: &str, input: &Value, request: &Value) -> Option<String> {
    let prompt = approval_prompt(name, input, request);
    // Escapes are stripped from the reason only, and the comparison is with the raw prompt.
    let reason = strip_terminal_escapes(text(request, "decision_reason").unwrap_or_default());
    let reason = reason.trim();
    // Shown at the same limit as the summary of a call (`summarize_tool`).
    (!reason.is_empty() && reason != prompt).then(|| slice_utf16(reason, SUMMARY_LIMIT))
}

/// The `AskUserQuestion` input (`{questions: [{question, header, options, multiSelect}]}`) as
/// contract questions with ids `q0`, `q1`, …, plus each question's text (the key of its answer).
fn trimmed<'a>(value: &'a Value, key: &str) -> &'a str {
    text(value, key).map(str::trim).unwrap_or_default()
}

fn questions_from(input: &Value) -> (Vec<HarnessQuestion>, Vec<String>) {
    // T3 `claudeUserInputQuestions`, `ClaudeAdapterV2.ts:5339-5388`: an empty question is
    // dropped; no header is `Question N` (N of the original list); an option without a
    // description shows its label.
    let mut questions = Vec::new();
    let mut texts = Vec::new();
    for (index, item) in input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let question = trimmed(item, "question");
        if question.is_empty() {
            continue;
        }
        let header = match trimmed(item, "header") {
            "" => format!("Question {}", index + 1),
            header => header.to_owned(),
        };
        texts.push(question.to_owned());
        questions.push(HarnessQuestion {
            secret_file: false,
            id: format!("q{}", questions.len()),
            question: question.to_owned(),
            header: Some(header),
            options: item
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let label = trimmed(option, "label");
                    if label.is_empty() {
                        return None;
                    }
                    let description = match trimmed(option, "description") {
                        "" => label,
                        description => description,
                    };
                    Some(QuestionOption {
                        label: label.to_owned(),
                        description: Some(description.to_owned()),
                    })
                })
                .collect(),
            multi_select: item.get("multiSelect").and_then(Value::as_bool) == Some(true),
        });
    }
    (questions, texts)
}

/// Claude expands a single slash skill from the start of the last text block. Preserve the
/// current request and inherited context in a preceding block when the mention was inline.
fn skill_text_blocks(
    prompt: &str,
    history_prefix_len: usize,
    skills: &HashSet<String>,
) -> Option<Vec<Value>> {
    use std::sync::LazyLock;

    static WORD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\S+").unwrap());
    static SKILL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\p{Sc}([a-zA-Z0-9][a-zA-Z0-9:_-]*)$").unwrap());
    static AMOUNT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^[0-9][0-9_]*(?:[kKmMbBtT]|[eE][0-9]+)?$").unwrap());

    let current = prompt.get(history_prefix_len..)?;
    if skills.is_empty() {
        return None;
    }
    if let Some(slash) = current.trim_start().strip_prefix('/') {
        let name = slash.split_whitespace().next()?;
        // A leading slash in the window remains native even when HoH prepends branch history.
        return (history_prefix_len > 0 && skills.contains(name)).then(|| {
            vec![
                json!({ "type": "text", "text": prompt[..history_prefix_len].trim_end() }),
                json!({ "type": "text", "text": current.trim() }),
            ]
        });
    }
    let mut previous = 0;
    let mut rendered = String::new();
    let mut last = None;
    for word in WORD.find_iter(current) {
        let Some(parts) = SKILL.captures(word.as_str()) else {
            continue;
        };
        let name = parts.get(1)?.as_str();
        if !skills.contains(name)
            || AMOUNT.is_match(name)
            || !name.bytes().any(|byte| byte.is_ascii_alphabetic())
        {
            continue;
        }
        let start = history_prefix_len + word.start();
        let end = history_prefix_len + word.end();
        rendered.push_str(&prompt[previous..start]);
        rendered.push('/');
        rendered.push_str(name);
        previous = end;
        last = Some((start, end, name));
    }

    let (start, end, name) = last?;
    let mut blocks = Vec::new();
    if !prompt[..start].trim().is_empty() {
        rendered.push_str(&prompt[end..]);
        blocks.push(json!({ "type": "text", "text": rendered.trim_end() }));
    }
    let command = format!("/{name}{}", prompt[end..].trim_end());
    blocks.push(json!({ "type": "text", "text": command }));
    Some(blocks)
}

/// Images precede any text. A turn of pictures alone carries no empty text block.
fn prompt_content(
    params: &PromptParams,
    history_prefix_len: usize,
    skills: &HashSet<String>,
) -> Value {
    let mut content: Vec<Value> = params
        .images
        .iter()
        .map(|image| {
            json!({
                "type": "image",
                "source": { "type": "base64", "media_type": image.media_type, "data": image.data },
            })
        })
        .collect();
    if let Some(blocks) = skill_text_blocks(&params.text, history_prefix_len, skills) {
        content.extend(blocks);
    } else if content.is_empty() || !params.text.is_empty() {
        content.push(json!({ "type": "text", "text": params.text }));
    }
    Value::Array(content)
}

/// T3 `ClaudeAdapterV2.test.ts:14176`: an interrupt the CLI never follows with a result is
/// bounded. The turn ends once as aborted, the open steps as interrupted, and the process is
/// closed.
fn spawn_interrupt_watch(inner: &Arc<Inner>, turn_id: String) {
    let handle = tokio::spawn(settle_unanswered_interrupt(inner.clone(), turn_id));
    let mut timers = lock(&inner.timers);
    timers.retain(|timer| !timer.is_finished());
    timers.push(handle.abort_handle());
}

async fn settle_unanswered_interrupt(inner: Arc<Inner>, turn_id: String) {
    tokio::time::sleep(inner.interrupt_timeout).await;
    let open: Vec<HarnessEvent> = {
        let mut state = lock(&inner.state);
        if state.turn.as_deref() != Some(turn_id.as_str())
            || inner.terminated.load(Ordering::SeqCst)
        {
            return;
        }
        let ids: Vec<_> = state.started.iter().cloned().collect();
        let open = ids
            .into_iter()
            .map(|id| interrupt_tool(&mut state, id))
            .collect();
        state.turn = None;
        state.interrupting = false;
        state.declined.clear();
        state.consumed.clear();
        state.message_ids.clear();
        open
    };
    inner.terminated.store(true, Ordering::SeqCst);
    // The settlement is not the watcher's to lose: the end of the stream aborts the watchers,
    // and the turn must still get its one end and the session its `SessionEnded`.
    tokio::spawn(async move {
        for event in open {
            inner.emit(event).await;
        }
        release_requests(&inner).await;
        inner.emit(HarnessEvent::TurnAborted { turn_id }).await;
        inner
            .emit(HarnessEvent::SessionEnded {
                reason: EndReason::Terminated,
                message: Some(format!(
                    "Claude Code не подтвердил остановку за {} с",
                    inner.interrupt_timeout.as_secs_f32()
                )),
                exit_code: None,
            })
            .await;
        inner.sup.terminate(Duration::from_millis(500)).await;
    });
}

fn tool_denial(native_id: &str, message: &str) -> Value {
    json!({
        "behavior": "deny",
        "message": message,
        "toolUseID": native_id,
        "decisionClassification": "user_reject",
    })
}

impl HarnessSession for ClaudeSession {
    fn has_running_subagents(&self) -> bool {
        !lock(&self.inner.state).native_tasks.is_empty()
    }

    fn stop_native_task(
        &self,
        task_id: String,
        tool_use_id: String,
    ) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let inner = self.inner.clone();
        Box::pin(async move { ClaudeSession::stop_task_inner(inner, &task_id, &tool_use_id).await })
    }

    fn prompt(&self, params: PromptParams) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        self.prompt_with_history_prefix(params, 0)
    }

    fn prompt_with_history_prefix(
        &self,
        params: PromptParams,
        history_prefix_len: usize,
    ) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            {
                let mut state = lock(&inner.state);
                if state.turn.is_some() {
                    return Err(HarnessFailure::new(
                        code::HARNESS,
                        "a turn of this session is already running",
                    ));
                }
                state.turn = Some(params.turn_id.clone());
                state.interrupting = false;
            }
            // A fresh uuid for every prompt: the CLI skips a prompt it has recorded before.
            let uuid = match crate::harness::random_uuid() {
                Ok(uuid) => uuid,
                Err(failure) => {
                    lock(&inner.state).turn = None;
                    return Err(failure);
                }
            };
            lock(&inner.state).prompt_uuid = Some(uuid.clone());
            let (native, content) = {
                let state = lock(&inner.state);
                (
                    state.native.clone(),
                    prompt_content(&params, history_prefix_len, &state.skills),
                )
            };
            inner
                .emit(HarnessEvent::TurnStarted {
                    turn_id: params.turn_id.clone(),
                })
                .await;
            let sent = inner
                .send(json!({
                    "type": "user",
                    "message": { "role": "user", "content": content },
                    "parent_tool_use_id": null,
                    "session_id": native,
                    "uuid": uuid,
                }))
                .await;
            if sent.is_err() {
                // Reported once: by the error the slot ends the turn with, not by an event too.
                lock(&inner.state).turn = None;
            }
            sent
        })
    }

    fn interrupt(&self) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            {
                let mut state = lock(&inner.state);
                if state.turn.is_none() {
                    return Ok(());
                }
                state.interrupting = true;
            }
            let id = inner.request_id();
            let (tx, _rx) = oneshot::channel();
            lock(&inner.state).host.insert(id.clone(), tx);
            let sent = inner
                .send(json!({
                    "type": "control_request",
                    "request_id": id,
                    "request": { "subtype": "interrupt" },
                }))
                .await;
            if sent.is_err() {
                let mut state = lock(&inner.state);
                state.host.remove(&id);
                state.interrupting = false;
            } else if let Some(turn_id) = lock(&inner.state).turn.clone() {
                spawn_interrupt_watch(&inner, turn_id);
            }
            sent
        })
    }

    fn can_allow_for_session(&self, session_id: &str, request_id: &str) -> bool {
        let state = lock(&self.inner.state);
        self.inner
            .approval_is_current(&state, session_id, request_id)
            && matches!(
                state.pending.get(request_id),
                Some(Pending::Approval {
                    session_updates: Some(_),
                    ..
                })
            )
    }

    fn supports_rejection_feedback(&self, session_id: &str, request_id: &str) -> bool {
        self.inner
            .approval_is_current(&lock(&self.inner.state), session_id, request_id)
    }

    fn respond(&self, params: RespondParams) -> BoxFuture<'static, Result<(), HarnessFailure>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let pending = {
                let mut state = lock(&inner.state);
                if matches!(
                    &params.response,
                    HarnessResponse::DeclineWithFeedback { .. }
                ) && !inner.approval_is_current(&state, &params.session_id, &params.request_id)
                {
                    return Err(HarnessFailure::new(
                        code::PROTOCOL,
                        "This Claude approval is unavailable for feedback.",
                    ));
                }
                if matches!(
                    &params.response,
                    HarnessResponse::Approval {
                        decision: ApprovalDecision::AllowForSession
                    }
                ) && !inner.approval_is_current(&state, &params.session_id, &params.request_id)
                {
                    return Err(HarnessFailure::new(
                        code::PROTOCOL,
                        "This Claude approval is no longer current.",
                    ));
                }
                state.pending.remove(&params.request_id)
            };
            let Some(pending) = pending else {
                return Err(HarnessFailure::new(
                    code::PROTOCOL,
                    format!("no open request \"{}\"", params.request_id),
                ));
            };
            let mut declined = None;
            let kept = pending.clone();
            let response = match (pending, params.response) {
                (
                    Pending::Approval {
                        input,
                        session_updates,
                        tool_use_id,
                        native_id,
                        ..
                    },
                    HarnessResponse::Approval { decision },
                ) => match decision {
                    ApprovalDecision::Allow => {
                        json!({
                            "behavior": "allow",
                            "updatedInput": input,
                            "toolUseID": native_id,
                            "decisionClassification": "user_temporary",
                        })
                    }
                    ApprovalDecision::AllowForSession => {
                        let Some(updates) = session_updates else {
                            lock(&inner.state).pending.insert(params.request_id, kept);
                            return Err(HarnessFailure::new(
                                code::PROTOCOL,
                                "Claude forbids a standing grant for this request",
                            ));
                        };
                        json!({
                            "behavior": "allow",
                            "updatedInput": input,
                            "toolUseID": native_id,
                            "decisionClassification": "user_permanent",
                            "updatedPermissions": updates,
                        })
                    }
                    ApprovalDecision::Deny => {
                        declined = tool_use_id;
                        tool_denial(&native_id, "User declined tool execution.")
                    }
                },
                (
                    Pending::Approval {
                        tool_use_id,
                        native_id,
                        ..
                    },
                    HarnessResponse::DeclineWithFeedback { feedback },
                ) => {
                    declined = tool_use_id;
                    tool_denial(
                        &native_id,
                        &format!(
                            "The user declined this tool call and said:\n{}",
                            feedback.expose().trim()
                        ),
                    )
                }
                (
                    Pending::Question {
                        input,
                        questions,
                        native_id,
                    },
                    HarnessResponse::Answer { answers },
                ) => {
                    let mut updated = serde_json::Map::new();
                    if let Some(asked) = input.get("questions") {
                        updated.insert("questions".to_owned(), asked.clone());
                    }
                    updated.insert(
                        "answers".to_owned(),
                        answers_by_question(&questions, &answers),
                    );
                    json!({
                        "behavior": "allow",
                        "updatedInput": updated,
                        "toolUseID": native_id,
                    })
                }
                (pending, HarnessResponse::Cancelled) => match pending {
                    Pending::Approval {
                        tool_use_id,
                        native_id,
                        ..
                    } => {
                        declined = tool_use_id;
                        json!({
                            "behavior": "deny",
                            "message": "User cancelled tool execution.",
                            "toolUseID": native_id,
                            "decisionClassification": "user_reject",
                            "interrupt": true,
                        })
                    }
                    // T3 `ClaudeAdapterV2.ts:12433-12437`: a withdrawn question is a plain deny.
                    Pending::Question { .. } => {
                        json!({ "behavior": "deny", "message": "User cancelled tool execution." })
                    }
                },
                (pending, _) => {
                    // Put it back: the answer was of the wrong kind.
                    lock(&inner.state)
                        .pending
                        .insert(params.request_id.clone(), pending);
                    return Err(HarnessFailure::new(
                        code::PROTOCOL,
                        "the answer does not fit the request",
                    ));
                }
            };
            if let Some(item) = &declined {
                lock(&inner.state).declined.insert(item.clone());
            }
            let sent = inner.reply(&params.request_id, response).await;
            if sent.is_err() {
                // The answer did not reach the process: the request is not answered. It stays
                // open (and is released with the session), and the step is not marked declined.
                let gone = {
                    let mut state = lock(&inner.state);
                    if let Some(item) = declined {
                        state.declined.remove(&item);
                    }
                    if state.released {
                        // The session ended while the answer was on its way: the release
                        // did not see this request, so it is released here, once.
                        true
                    } else {
                        state.pending.insert(params.request_id.clone(), kept);
                        false
                    }
                };
                if gone {
                    inner
                        .emit(HarnessEvent::RequestResolved {
                            request_id: params.request_id.clone(),
                        })
                        .await;
                }
            }
            sent
        })
    }

    fn terminate(&self, grace: Duration) -> BoxFuture<'static, ()> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.terminated.store(true, Ordering::SeqCst);
            abort_timers(&inner);
            release_requests(&inner).await;
            inner.sup.terminate(grace).await;
        })
    }

    fn diagnostics(&self) -> String {
        hoh_external_harness::redact::redact(&self.inner.sup.stderr_tail())
    }
}

fn answers_by_question(questions: &[String], answers: &[QuestionAnswer]) -> Value {
    let mut map = serde_json::Map::new();
    for answer in answers {
        let Some(index) = answer
            .id
            .strip_prefix('q')
            .and_then(|index| index.parse::<usize>().ok())
        else {
            continue;
        };
        let Some(question) = questions.get(index) else {
            continue;
        };
        let mut parts = answer.selected.clone();
        parts.extend(answer.custom.clone());
        map.insert(question.clone(), Value::String(parts.join(", ")));
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn visual_tools_publish_only_the_display_arguments_and_text_result() {
        let name = "mcp__atelier_visuals__html_render";
        let action = action_for(
            name,
            &json!({"html":"<script>...</script>","title":"Chart","height":350}),
            std::path::Path::new("/"),
        )
        .await;
        assert_eq!(
            action,
            HarnessAction::Tool {
                name: name.into(),
                input: json!({"title":"Chart","height":350}),
            }
        );
        let blocks = json!([{"type":"text","text":"measured"},{"type":"image","data":"png"}]);
        assert_eq!(tool_result_text(Some(&blocks)), "measured");
    }

    #[test]
    fn native_task_stop_registry_is_agent_only_and_run_scoped() {
        let mut state = State::default();
        let first = HarnessBackgroundTask {
            task_id: "task-a".into(),
            run_id: Some("run-a".into()),
            tool_use_id: Some("toolu-a".into()),
            parent_task_id: None,
            task_type: Some("local_agent".into()),
            description: None,
        };
        let sibling = HarnessBackgroundTask {
            task_id: "task-b".into(),
            run_id: Some("run-b".into()),
            tool_use_id: Some("toolu-b".into()),
            parent_task_id: None,
            task_type: Some("local_agent".into()),
            description: None,
        };
        register_native_task(&mut state, &first);
        register_native_task(&mut state, &sibling);
        assert_eq!(state.native_tasks.len(), 2);
        assert_eq!(state.native_tasks["task-a"].tool_use_id, "toolu-a");
        assert!(native_task_matches(&state, "task-a", "toolu-a"));
        assert!(!native_task_matches(&state, "task-a", "toolu-b"));
        assert!(!native_task_matches(&state, "missing", "toolu-a"));

        // A late terminal frame from a prior run cannot remove a reused task ID.
        retire_native_task(&mut state, "task-a", Some("old-run"));
        assert!(state.native_tasks.contains_key("task-a"));
        // Unknown IDs and non-agent/missing-correlation starts are never authorized.
        retire_native_task(&mut state, "missing", Some("run-a"));
        let mut shell = first.clone();
        shell.task_id = "shell".into();
        shell.task_type = Some("local_bash".into());
        register_native_task(&mut state, &shell);
        let mut uncorrelated = first.clone();
        uncorrelated.task_id = "uncorrelated".into();
        uncorrelated.tool_use_id = None;
        register_native_task(&mut state, &uncorrelated);
        let mut missing_id = first.clone();
        missing_id.task_id.clear();
        missing_id.tool_use_id = Some("toolu-without-task-id".into());
        register_native_task(&mut state, &missing_id);
        assert!(!state.native_tasks.contains_key("shell"));
        assert!(!state.native_tasks.contains_key("uncorrelated"));
        assert!(
            state
                .native_tasks
                .values()
                .all(|task| task.tool_use_id != "toolu-without-task-id")
        );

        retire_native_task(&mut state, "task-a", Some("run-a"));
        assert!(!state.native_tasks.contains_key("task-a"));
        assert!(state.native_tasks.contains_key("task-b"));
    }

    #[tokio::test]
    async fn unrelated_or_late_control_reply_cannot_resolve_a_task_stop() {
        let (tx, mut rx) = oneshot::channel();
        let (events, _events_rx) = mpsc::channel(1);
        let inner = Inner {
            // This handler only consults state; it never touches the process supervisor.
            sup: Supervisor::spawn(
                &hoh_external_harness::ProcessSpec {
                    program: PathBuf::from("sh"),
                    args: vec!["-c".into(), "sleep 30".into()],
                    cwd: None,
                    cwd_identity: None,
                    env: Vec::new(),
                    env_remove: Vec::new(),
                },
                hoh_external_harness::SupervisorLimits::default(),
                None,
            )
            .unwrap(),
            events: Mutex::new(Some(events)),
            state: Mutex::new(State::default()),
            launch_id: "test".into(),
            hoh_session_id: None,
            cwd: PathBuf::from("/tmp"),
            next_request: AtomicU64::new(1),
            terminated: AtomicBool::new(false),
            interrupt_timeout: Duration::from_secs(1),
            config_dir: None,
            bypass: false,
            timers: Mutex::new(Vec::new()),
        };
        lock(&inner.state).host.insert("stop-request-1".into(), tx);

        handle_control_response(
            &inner,
            &json!({"response":{"request_id":"old-request","subtype":"success"}}),
        );
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        handle_control_response(
            &inner,
            &json!({"response":{"request_id":"stop-request-1","subtype":"success"}}),
        );
        assert_eq!(rx.await.unwrap().unwrap(), Value::Null);
        inner.sup.terminate(Duration::from_millis(100)).await;
    }

    #[test]
    fn the_prompt_is_the_command_then_title_description_reason_then_a_summary() {
        let input = json!({ "command": "make build" });
        let request = json!({ "title": "Run build", "decision_reason": "Not in allowlist" });
        assert_eq!(approval_prompt("Bash", &input, &request), "make build");
        assert_eq!(
            approval_reason("Bash", &input, &request).as_deref(),
            Some("Not in allowlist")
        );
        let request = json!({ "title": "T", "description": "D", "decision_reason": "R" });
        assert_eq!(approval_prompt("Other", &json!({}), &request), "T");
        let request = json!({ "description": "D", "decision_reason": "R" });
        assert_eq!(approval_prompt("Other", &json!({}), &request), "D");
        // A reason that only repeats the prompt is dropped.
        let request = json!({ "decision_reason": "make build" });
        assert_eq!(approval_reason("Bash", &input, &request), None);
        assert_eq!(
            approval_prompt("Read", &json!({ "file_path": "/a/b" }), &json!({})),
            "Read: /a/b"
        );
        let long = "x".repeat(500);
        let summary = approval_prompt("Tool", &json!({ "q": long }), &json!({}));
        assert!(summary.ends_with("...") && summary.chars().count() <= 410);
    }

    #[test]
    fn tool_result_meta_names_the_non_execution_kind() {
        let message = json!({ "tool_result_meta": [
            { "id": "a", "non_execution_kind": "interrupted" },
            { "id": "b", "non_execution_kind": null },
        ] });
        assert_eq!(non_execution_kind(&message, "a"), Some("interrupted"));
        assert_eq!(non_execution_kind(&message, "b"), None);
        assert_eq!(non_execution_kind(&json!({}), "a"), None);
    }

    #[test]
    fn inline_skills_keep_context_and_make_the_last_invocation_native() {
        let skills = ["review".into(), "notes".into(), "5k".into()]
            .into_iter()
            .collect();
        let history = "Earlier messages: $review, said earlier.\n\n";
        let mut params = PromptParams {
            text: format!("{history}Run $review then €notes with $5k and $unknown"),
            ..Default::default()
        };
        assert_eq!(
            prompt_content(&params, history.len(), &skills),
            json!([
                { "type": "text", "text": format!("{history}Run /review then /notes with $5k and $unknown") },
                { "type": "text", "text": "/notes with $5k and $unknown" },
            ])
        );
        params.text = format!("{history}Just an answer");
        assert_eq!(
            prompt_content(&params, history.len(), &skills),
            json!([{ "type": "text", "text": params.text }])
        );
        let context = format!("{history}Atelier memory: the user knows $notes already.\n\n");
        params.text = format!("{context}Tell me about the project");
        assert_eq!(
            prompt_content(&params, context.len(), &skills),
            json!([{ "type": "text", "text": params.text }])
        );
        assert!(skill_text_blocks(&params.text, history.len(), &skills).is_some());
        params.text = format!("{history}/notes now");
        assert_eq!(
            prompt_content(&params, history.len(), &skills),
            json!([
                { "type": "text", "text": history.trim_end() },
                { "type": "text", "text": "/notes now" },
            ])
        );
        params.text = "/goal outline in $notes".into();
        assert_eq!(
            prompt_content(&params, 0, &skills),
            json!([{ "type": "text", "text": params.text }])
        );
    }

    #[test]
    fn pictures_go_first_as_base64_blocks_then_the_text() {
        let image = |media_type: &str, data: &str| hoh_external_harness::PromptImage {
            media_type: media_type.into(),
            data: data.into(),
            name: Some("a.png".into()),
        };
        let mut params = PromptParams {
            text: "what is on it?".into(),
            images: vec![image("image/png", "iVBO"), image("image/webp", "UklG")],
            ..Default::default()
        };
        assert_eq!(
            prompt_content(&params, 0, &HashSet::new()),
            json!([
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBO" } },
                { "type": "image", "source": { "type": "base64", "media_type": "image/webp", "data": "UklG" } },
                { "type": "text", "text": "what is on it?" },
            ])
        );
        params.text.clear();
        assert_eq!(
            prompt_content(&params, 0, &HashSet::new())
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        params.images.clear();
        assert_eq!(
            prompt_content(&params, 0, &HashSet::new()),
            json!([{ "type": "text", "text": "" }])
        );
    }
}

#[cfg(test)]
mod round2_tests {
    use super::*;

    #[test]
    fn terminal_escapes_are_stripped_from_the_prompt_and_the_reason() {
        assert_eq!(
            strip_terminal_escapes("\u{1b}[31mNot allowed\u{1b}[0m"),
            "Not allowed"
        );
        assert_eq!(strip_terminal_escapes("\u{1b}]0;title\u{7}ok"), "ok");
        let request = json!({ "decision_reason": "  \u{1b}[1mNot in allowlist\u{1b}[22m \n" });
        let input = json!({ "command": "make" });
        assert_eq!(
            approval_reason("Bash", &input, &request).as_deref(),
            Some("Not in allowlist")
        );
        // As in T3: the prompt is the title as it is (escapes and all), the reason is stripped
        // and differs from it.
        let request = json!({ "title": "\u{1b}[2mmake\u{1b}[0m", "decision_reason": "make" });
        assert_eq!(
            approval_reason("Other", &json!({}), &request).as_deref(),
            Some("make")
        );
        // An empty title is the prompt (`??`), so the reason is shown.
        let request = json!({ "title": "", "decision_reason": "X" });
        assert_eq!(approval_prompt("Other", &json!({}), &request), "");
        assert_eq!(
            approval_reason("Other", &json!({}), &request).as_deref(),
            Some("X")
        );
    }

    #[test]
    fn signals_are_named() {
        assert_eq!(
            crash_message(Some(9), ""),
            "Claude Code process terminated by signal SIGKILL"
        );
        assert_eq!(
            crash_message(Some(6), " boom\n"),
            "Claude Code process terminated by signal SIGABRT: boom"
        );
        assert_eq!(
            crash_message(Some(40), ""),
            "Claude Code process terminated by signal 40"
        );
        assert_eq!(crash_message(None, "oops"), "oops");
    }

    #[test]
    fn answers_join_several_choices_and_custom_text_and_skip_unknown_ids() {
        let questions = vec!["Which?".to_owned(), "Why?".to_owned()];
        let answers = vec![
            QuestionAnswer {
                id: "q0".into(),
                selected: vec!["A".into(), "B".into()],
                custom: Some("other".into()),
            },
            QuestionAnswer {
                id: "q7".into(),
                selected: vec!["X".into()],
                custom: None,
            },
            QuestionAnswer {
                id: "nope".into(),
                selected: vec!["Y".into()],
                custom: None,
            },
        ];
        assert_eq!(
            answers_by_question(&questions, &answers),
            json!({ "Which?": "A, B, other" })
        );
    }

    #[test]
    fn the_reason_is_cut_at_the_limit_of_the_summary() {
        let request = json!({ "decision_reason": "x".repeat(100 * 1024) });
        let reason = approval_reason("Bash", &json!({ "command": "make" }), &request).unwrap();
        assert_eq!(reason.chars().count(), 400);
    }

    #[test]
    fn the_single_character_csi_is_stripped() {
        assert_eq!(strip_terminal_escapes("\u{9b}31mX"), "X");
    }

    #[test]
    fn the_folder_of_a_command_is_the_session_only_for_a_plain_line() {
        let session = std::path::Path::new("/w/proj");
        for plain in [
            "ls",
            "ls -la",
            "cat a.txt",
            "rg foo src",
            "touch new.txt",
            "echo abcd",
            "grep -C3 foo a",
            "ls .",
            "grep -r x .",
            "git commit -m \"x\"",
            "git commit -m 'fix: x'",
        ] {
            assert_eq!(command_cwd(plain, session), "/w/proj", "{plain}");
        }
        for unknown in [
            "cd sub && make",
            "/bin/sh x.sh",
            "/usr/bin/env cd /etc",
            "/usr/bin/sudo ls",
            "make -C /etc install",
            "git -C /home/u/other reset --hard",
            "tar -C / -xf a.tar",
            "tar -C/ -xf a.tar",
            "make --directory=/etc install",
            "npm --prefix /etc i",
            "git --git-dir /x/.git status",
            "git --work-tree /etc checkout .",
            "tool --cwd /etc run",
            "tool --chdir /etc run",
            "java -chdir /etc x",
            "cd /tmp; rm x",
            "\\cd /tmp && rm x",
            "c''d /tmp && touch x",
            "c\\d /tmp && touch x",
            "c$1d /etc && touch x",
            "c${u}d /etc && touch x",
            "c$()d /etc && touch x",
            "c$@d /etc && touch x",
            "c=cd; $c /etc && touch x",
            "c=cd; builtin $c /etc && touch x",
            "c=cd; X=1 $c /etc && touch x",
            "c=cd; if true; then $c /etc; fi; touch x",
            "pushd /etc; echo x > cron.d/job",
            "eval \"cd /etc\"; echo x > cron.d/job",
            "cd",
            "cd /tmp",
            "'cd' /etc",
            "c\"\"d /etc",
            "popd",
            "exec bash",
            ". ./env.sh",
            "source ./env.sh",
            "env cd /etc",
            "xargs rm",
            "sh x.sh",
            "bash x.sh",
            "zsh x.sh",
            "time ls",
            "nohup ls",
            "sudo ls",
            "command ls",
            "ls | wc",
            "ls > out",
            "echo $HOME",
            "ls\nrm x",
        ] {
            assert_eq!(command_cwd(unknown, session), "/", "{unknown:?}");
        }
    }

    #[test]
    fn the_stripping_is_that_of_node() {
        for (input, expected) in [
            ("\u{1b}(B ok", " ok"),
            ("\u{1b}[31mX\u{1b}[0m", "X"),
            ("\u{9b}31mX", "X"),
            ("\u{1b}]0;title\u{7}ok", "ok"),
            ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", "link"),
            // What the pattern does not match stays, as in Node.
            ("a\rb\u{7}c", "a\rb\u{7}c"),
            ("plain", "plain"),
        ] {
            assert_eq!(strip_terminal_escapes(input), expected, "{input:?}");
        }
    }

    #[test]
    fn the_summary_keeps_the_order_of_keys_and_counts_utf16_units() {
        let input: Value = serde_json::from_str(r#"{"z":1,"a":{"y":2,"b":3}}"#).unwrap();
        assert_eq!(
            summarize_tool("Tool", &input),
            r#"Tool: {"z":1,"a":{"y":2,"b":3}}"#
        );
        // 300 emoji are 600 UTF-16 units: JS `slice(0, 400)` keeps 200 of them.
        let command = "\u{1f600}".repeat(300);
        let summary = summarize_tool("Bash", &json!({ "command": command }));
        assert_eq!(summary, format!("Bash: {}", "\u{1f600}".repeat(200)));
    }

    #[test]
    fn the_folder_shown_is_the_session_folder_while_the_list_is_off() {
        let session = std::path::Path::new("/w/proj");
        let shown = |command: &str| {
            let input = json!({ "command": command });
            match tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(action_for("Bash", &input, session))
            {
                HarnessAction::Command { cwd, .. } => cwd,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(shown("echo \"a\"").as_deref(), Some("/w/proj"));
        assert_eq!(shown("ls | wc").as_deref(), Some("/w/proj"));
        assert_eq!(shown("cd /tmp && rm x").as_deref(), Some("/w/proj"));
    }

    /// A session whose process closed its stdin: nothing written to it arrives.
    async fn dead_stdin(
        interrupt_timeout: Duration,
    ) -> (Arc<ClaudeSession>, mpsc::Receiver<HarnessEvent>) {
        dead_stdin_with(interrupt_timeout, 64).await
    }

    async fn dead_stdin_with(
        interrupt_timeout: Duration,
        queue: usize,
    ) -> (Arc<ClaudeSession>, mpsc::Receiver<HarnessEvent>) {
        let spec = hoh_external_harness::ProcessSpec {
            program: PathBuf::from("sh"),
            args: vec!["-c".into(), "exec 0<&-; exec sleep 30".into()],
            cwd: None,
            cwd_identity: None,
            env: Vec::new(),
            env_remove: Vec::new(),
        };
        let sup = Supervisor::spawn(
            &spec,
            hoh_external_harness::SupervisorLimits::default(),
            None,
        )
        .unwrap();
        let (tx, rx) = mpsc::channel(queue);
        let inner = Arc::new(Inner {
            sup,
            events: Mutex::new(Some(tx)),
            state: Mutex::new(State {
                native: "n".into(),
                ..State::default()
            }),
            launch_id: "test-launch".into(),
            hoh_session_id: None,
            cwd: PathBuf::from("/w/proj"),
            next_request: AtomicU64::new(1),
            terminated: AtomicBool::new(false),
            interrupt_timeout,
            config_dir: None,
            bypass: false,
            timers: Mutex::new(Vec::new()),
        });
        // The first write into the dead pipe only finds out that it is dead.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = inner.send(json!({ "type": "probe" })).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        (Arc::new(ClaudeSession { inner }), rx)
    }

    #[tokio::test]
    async fn the_watcher_of_an_interrupt_does_not_outlive_the_session() {
        let (session, _events) = dead_stdin(Duration::from_secs(60)).await;
        lock(&session.inner.state).turn = Some("t1".into());
        spawn_interrupt_watch(&session.inner, "t1".into());
        assert_eq!(Arc::strong_count(&session.inner), 2);
        session.terminate(Duration::from_millis(200)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            Arc::strong_count(&session.inner),
            1,
            "the sleeping watcher still holds the session"
        );
    }

    #[tokio::test]
    async fn a_failed_send_of_a_prompt_is_reported_once_by_the_error() {
        let (session, mut events) = dead_stdin(Duration::from_secs(60)).await;
        let error = session
            .prompt(PromptParams {
                session_id: "s".into(),
                turn_id: "t1".into(),
                text: "hi".into(),
                ..Default::default()
            })
            .await
            .expect_err("the prompt cannot reach the process");
        assert_eq!(error.code, code::CLOSED);
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            seen.push(event);
        }
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, HarnessEvent::TurnFailed { .. })),
            "{seen:?}"
        );
        assert!(lock(&session.inner.state).turn.is_none());
        session.terminate(Duration::from_millis(200)).await;
    }

    #[test]
    fn session_rules_preserve_suggested_scope_and_respect_suppression() {
        let mut request = json!({"permission_suggestions":[
            {"type":"addRules","behavior":"allow","rules":[{"toolName":"Bash","ruleContent":"ls:*"}],"destination":"userSettings"}
        ]});
        let mut expected = request["permission_suggestions"][0].clone();
        expected["destination"] = json!("session");
        assert_eq!(
            session_permission_updates("Bash", &request),
            Some(vec![expected])
        );
        request["suppress_always_allow_rule"] = json!(true);
        assert!(session_permission_updates("Bash", &request).is_none());
    }

    #[tokio::test]
    async fn an_answer_racing_the_end_of_the_session_releases_its_request_once() {
        let (session, mut events) = dead_stdin(Duration::from_secs(60)).await;
        lock(&session.inner.state).pending.insert(
            "r1".into(),
            Pending::Approval {
                input: json!({}),
                tool_use_id: None,
                native_id: "r1".into(),
                approval_turn: None,
                session_updates: None,
            },
        );
        let respond = session.respond(RespondParams {
            session_id: "s".into(),
            request_id: "r1".into(),
            response: HarnessResponse::Approval {
                decision: ApprovalDecision::Allow,
            },
        });
        let terminate = session.terminate(Duration::from_millis(200));
        let (answer, ()) = tokio::join!(respond, terminate);
        assert!(answer.is_err());
        let mut released = 0;
        while let Ok(event) = events.try_recv() {
            released += usize::from(
                matches!(event, HarnessEvent::RequestResolved { request_id } if request_id == "r1"),
            );
        }
        assert_eq!(released, 1);
    }

    #[tokio::test]
    async fn the_end_of_the_stream_does_not_take_the_settlement_of_an_interrupt_away() {
        // A queue of one that nobody reads holds the watcher while it reports; the end of the
        // stream then aborts the watchers. The turn still gets its end and the session its.
        let (session, mut events) = dead_stdin_with(Duration::from_millis(50), 1).await;
        {
            let mut state = lock(&session.inner.state);
            state.turn = Some("t1".into());
            state.started.insert("i1".into());
            state.started.insert("i2".into());
        }
        spawn_interrupt_watch(&session.inner, "t1".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        abort_timers(&session.inner);
        let mut aborted = 0;
        let mut ended = 0;
        loop {
            match tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
                Ok(Some(HarnessEvent::TurnAborted { .. })) => aborted += 1,
                Ok(Some(HarnessEvent::SessionEnded { .. })) => {
                    ended += 1;
                    break;
                }
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert_eq!((aborted, ended), (1, 1));
    }
}
