//! packages/sdk/server/src/server.ts. One SDK owner over an existing harness runtime.
use crate::{
    HohRpcMethods,
    error::{
        ForeignErrorValue, SdkServerError, SessionNotDurable, SessionWriteLeaseUnavailable, error,
        type_error,
    },
    lock,
    query_activity::{QUERY_INVOCATION, QueryActivity},
    query_content::{query_command_images, query_content},
    query_input::query_command,
    shim::{ScheduleResolveAgent, SubagentRunEndInfo, Subagents, directory_agent},
    transport::JsonRpcTransportPeer,
    user_questions::SdkUserQuestionBridge,
};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared, join_all},
};
use hoh_agent::conversation_memory::{ConversationMemoryKey, MEMORY_SCOPE_FIELD, MemoryScope};
use hoh_agent::{
    Agent, AgentAssistantStream, AgentError, AgentHandle, AgentOptions, AgentSessionMeta,
    AgentStatus, AgentStatusChanged, Agents, AssistantStreamFrame as AgentAssistantStreamFrame,
    AssistantStreamOutcome as AgentAssistantStreamOutcome, CreateAgentOptions, Live,
    ModelSelection, ResumeAgentOptions,
};
use hoh_attachment::{
    AttachmentError, AttachmentErrorCode, Attachments, EncodedImageAttachment, ImageMediaType,
    admit_encoded_images,
};
use hoh_commands::{
    CommandExecution as NativeCommandExecution, CommandResult as NativeCommandResult, Commands,
};
use hoh_error::{BoxError, HarnessError, SharedError};
use hoh_goal::Goals;
use hoh_kernel::{Context, Disposer, Fiber, Inject, Service, Undo};
use hoh_llm::{
    ContentBlock, Llm, LlmCallConfig, LlmCallControls, MessageId, MessageSource, ReasoningEffortId,
    StreamChunk, UserMessage,
};
use hoh_protocol::{
    ApprovalHost, HohInitializeResult, InitializeParams, InitializeResult, KimiStopGeneration,
    SecretString, ServerInfo, SessionAssistantStreamChunk, SessionAssistantStreamFrame,
    SessionAssistantStreamNotification, SessionAssistantStreamOutcome, SessionPromptParams,
    SessionPromptResult, SessionQueryParams, SessionQueryResult, SessionResumeParams,
    SessionWaitParams, SessionWorkingDirectoryParams, SessionWorkingDirectoryRebindParams,
    SessionWorkingDirectoryResult, SessionWorkingDirectorySetParams, StopGeneration,
    WorkingDirectoryRootIdentity,
};
use hoh_session::{SessionCreated, SessionEventEmitted, SessionId, SessionLogOffset, Sessions};
use hoh_session_persistence::{
    SessionAlreadyOwnedError, SessionPersistenceRevision, SessionPersistenceService,
};
use hoh_timeout::{AbortController, AbortSignal};
use hoh_util_values::js_trim;
use hoh_working_directory::WorkingDirectoryKey;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};

mod attachments;
mod delegate_task;
pub use delegate_task::ModelDelegationRequest;
mod merge_back;
mod session_import;
mod session_rpc;

const HOH_PROTOCOL_VERSION: u32 = 1;

/// The validated host-approval part of `initialize`. The key is never logged or echoed.
struct HostHandshake {
    key: SecretString,
}
impl HostHandshake {
    /// `Ok(None)` is the plain SDK handshake; every host-mode rule fails before any state change.
    fn from_params(params: &InitializeParams) -> Result<Option<Self>, BoxError> {
        let host = params
            .capabilities
            .as_ref()
            .is_some_and(|c| c.approvals.is_some());
        let hoh = params.hoh.as_ref();
        if hoh.is_some_and(|h| h.protocol_version != HOH_PROTOCOL_VERSION) {
            return Err(error(format!(
                "unsupported hoh.protocolVersion; this server speaks {HOH_PROTOCOL_VERSION}"
            )));
        }
        let key = hoh.and_then(|h| h.approval_key.as_ref());
        if !host {
            return if key.is_some() {
                Err(error("approvalKey requires host approvals"))
            } else {
                Ok(None)
            };
        }
        if hoh.is_none() {
            return Err(error(format!(
                "host approvals require hoh.protocolVersion {HOH_PROTOCOL_VERSION}"
            )));
        }
        let key = key.ok_or_else(|| error("host approvals require approvalKey"))?;
        hoh_protocol::approval::key_from_hex(key.expose()).map_err(error)?;
        Ok(Some(Self { key: key.clone() }))
    }
}

/// Lets the approval service reach the window through this server's transport without a
/// dependency from `hoh-user-approval` back to this crate.
struct TransportApprovalPeer(Arc<dyn JsonRpcTransportPeer>);
impl hoh_user_approval::HostApprovalPeer for TransportApprovalPeer {
    fn request(
        &self,
        method: &'static str,
        params: Value,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'static, Result<Value, BoxError>> {
        self.0.request(method, params, signal)
    }
    fn notify(&self, method: &'static str, params: Value) -> Result<(), BoxError> {
        self.0.notify(method, Some(params))
    }
}

fn protocol_command_execution(execution: NativeCommandExecution) -> hoh_protocol::CommandExecution {
    let result = match execution.result {
        NativeCommandResult::Success {
            text,
            source_event_seq,
        } => hoh_protocol::CommandResult::Success {
            text,
            source_event_seq: source_event_seq.map(|seq| seq.get()),
        },
        NativeCommandResult::Error { text } => hoh_protocol::CommandResult::Error { text },
    };
    hoh_protocol::CommandExecution {
        command_id: execution.command_id.to_string(),
        result,
    }
}

fn assistant_stream_frame(
    frame: &AgentAssistantStreamFrame,
) -> Option<SessionAssistantStreamFrame> {
    Some(match frame {
        AgentAssistantStreamFrame::Start {
            attempt_id,
            revision,
            turn,
            step,
        } => SessionAssistantStreamFrame::Start {
            attempt_id: attempt_id.to_string(),
            revision: *revision,
            turn: *turn,
            step: *step,
        },
        AgentAssistantStreamFrame::Chunk {
            attempt_id,
            revision,
            index,
            time,
            chunk: StreamChunk::TextDelta { text, .. },
        } => SessionAssistantStreamFrame::Chunk {
            attempt_id: attempt_id.to_string(),
            revision: *revision,
            index: *index,
            time: *time,
            chunk: SessionAssistantStreamChunk::TextDelta { text: text.clone() },
        },
        AgentAssistantStreamFrame::Chunk {
            attempt_id,
            revision,
            index,
            time,
            chunk: StreamChunk::ReasoningDelta { text, .. },
        } => SessionAssistantStreamFrame::Chunk {
            attempt_id: attempt_id.to_string(),
            revision: *revision,
            index: *index,
            time: *time,
            chunk: SessionAssistantStreamChunk::ReasoningDelta { text: text.clone() },
        },
        AgentAssistantStreamFrame::Chunk { .. } => return None,
        AgentAssistantStreamFrame::End {
            attempt_id,
            revision,
            index,
            outcome,
        } => SessionAssistantStreamFrame::End {
            attempt_id: attempt_id.to_string(),
            revision: *revision,
            index: *index,
            outcome: match outcome {
                AgentAssistantStreamOutcome::Committed { .. } => {
                    SessionAssistantStreamOutcome::Committed
                }
                AgentAssistantStreamOutcome::Abandoned => SessionAssistantStreamOutcome::Abandoned,
            },
        },
    })
}

fn is_current_owned_agent<T: ?Sized>(
    owned: Option<&Arc<T>>,
    registered: Option<&Arc<T>>,
    event: &Arc<T>,
) -> bool {
    owned.is_some_and(|agent| Arc::ptr_eq(agent, event))
        && registered.is_some_and(|agent| Arc::ptr_eq(agent, event))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessSdkJsonRpcServerOptions {
    #[serde(default)]
    pub max_tokens_as_success: bool,
}

struct SessionRecord {
    handle: AgentHandle,
    failure: Mutex<Option<(SharedError, SessionLogOffset)>>,
    prompt_cancellation: Mutex<PromptCancellation>,
}

#[derive(Default)]
struct PromptCancellation {
    generation: u64,
    stops: HashMap<String, u64>,
    active_run_id: Option<String>,
    active_message_run_id: Option<String>,
    run_aliases: HashMap<String, HashMap<String, MessageId>>,
    admitted_prompts: HashMap<MessageId, u64>,
    queued_edits: HashMap<String, (MessageId, u64, String)>,
    merge_back_claim: Option<(String, MessageId)>,
    stop_generation: u64,
    stop_source: Option<String>,
}

impl PromptCancellation {
    fn admits(&self, stop: Option<&KimiStopGeneration>) -> bool {
        stop.is_none_or(|stop| {
            self.stops
                .get(&stop.source)
                .is_none_or(|latest| stop.generation >= *latest)
        })
    }

    fn admits_stop(&self, stop: Option<&StopGeneration>) -> bool {
        stop.is_none_or(|stop| {
            self.stop_source.as_deref() != Some(&stop.source)
                || stop.generation >= self.stop_generation
        })
    }

    fn stop_targets_active_run(&self, stop: &StopGeneration) -> bool {
        self.active_run_id.as_deref() == Some(&stop.run_id)
            || self.active_message_run_id.as_deref() == Some(&stop.run_id)
    }

    fn record_prompt_run(&mut self, message_id: &MessageId, stamp: Option<StopGeneration>) {
        let canonical = format!("run-{message_id}");
        self.active_run_id = stamp.map(|stamp| {
            if stamp.run_id != canonical {
                self.run_aliases
                    .entry(stamp.source)
                    .or_default()
                    .insert(stamp.run_id.clone(), message_id.clone());
            } else if let Some(aliases) = self.run_aliases.get_mut(&stamp.source) {
                aliases.remove(&stamp.run_id);
            }
            stamp.run_id
        });
        self.active_message_run_id = Some(canonical);
    }

    fn message_for_run(&self, stop: &StopGeneration) -> Option<MessageId> {
        self.run_aliases
            .get(&stop.source)
            .and_then(|runs| runs.get(&stop.run_id))
            .cloned()
            .or_else(|| {
                stop.run_id
                    .strip_prefix("run-")
                    .filter(|id| !id.is_empty())
                    .map(MessageId::from)
            })
    }
}

const PROMPT_CANCELLED: &str = "The prompt was cancelled before admission";

fn prompt_fingerprint(
    content: &Value,
    presentation: Option<&Value>,
    fresh_context: bool,
    memory_scope: Option<&Value>,
) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher as _};
    let mut digest = DefaultHasher::new();
    content.to_string().hash(&mut digest);
    presentation.map(Value::to_string).hash(&mut digest);
    fresh_context.hash(&mut digest);
    memory_scope.map(Value::to_string).hash(&mut digest);
    digest.finish()
}

type Creation = Shared<BoxFuture<'static, Result<Arc<SessionRecord>, SharedError>>>;
type Shutdown = Shared<BoxFuture<'static, Result<Value, SharedError>>>;

fn session_open_error(failure: SharedError) -> BoxError {
    if failure.downcast_ref::<SessionAlreadyOwnedError>().is_some() {
        return Box::new(SessionWriteLeaseUnavailable);
    }
    failure.into()
}

#[derive(Clone)]
struct Route {
    cwd: String,
    provider: String,
    model: String,
    reasoning_effort: Option<ReasoningEffortId>,
    max_tokens: Option<u64>,
}
#[derive(Clone, Copy)]
enum SessionOpen {
    Create,
    Resume,
    ResumeStored,
}
struct State {
    route: Route,
    initialized: bool,
    initializing: bool,
    host_approvals: bool,
    shutting_down: bool,
    approval_requests: bool,
    sessions: IndexMap<SessionId, Arc<SessionRecord>>,
    deleting: std::collections::HashSet<SessionId>,
    deleted: std::collections::HashSet<SessionId>,
    prompt_admissions: std::collections::HashMap<SessionId, usize>,
    creations: IndexMap<SessionId, Creation>,
    scheduled: IndexMap<SessionId, Creation>,
    activities: IndexMap<u64, Arc<QueryActivity>>,
    command_tasks: IndexMap<u64, Shared<BoxFuture<'static, ()>>>,
    next_task: u64,
    llm_fiber: Option<Fiber>,
    shutdown: Option<Shutdown>,
}
struct Inner {
    ctx: Context,
    transport: Arc<dyn JsonRpcTransportPeer>,
    options: HarnessSdkJsonRpcServerOptions,
    state: Mutex<State>,
    session_writes: Mutex<IndexMap<SessionId, Weak<tokio::sync::Mutex<()>>>>,
    stored_summaries:
        Mutex<IndexMap<SessionId, (SessionPersistenceRevision, hoh_protocol::SessionSummary)>>,
    lifetime: AbortController,
    initialization: tokio::sync::watch::Sender<bool>,
    disposers: Mutex<Vec<Disposer>>,
    questions: Mutex<Option<SdkUserQuestionBridge>>,
    goal_lifetime: Mutex<Option<Fiber>>,
}
#[derive(Clone)]
pub struct HarnessSdkJsonRpcServer {
    inner: Arc<Inner>,
}
#[derive(Inject)]
struct GoalDeps {
    _goals: Service<Goals>,
}

impl HarnessSdkJsonRpcServer {
    pub fn new(
        ctx: Context,
        transport: Arc<dyn JsonRpcTransportPeer>,
        options: HarnessSdkJsonRpcServerOptions,
    ) -> Result<Self, BoxError> {
        let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
        let this = Self {
            inner: Arc::new(Inner {
                ctx: ctx.clone(),
                transport: transport.clone(),
                options,
                state: Mutex::new(State {
                    route: Route {
                        cwd,
                        provider: "deepseek-official".into(),
                        model: "deepseek-official".into(),
                        reasoning_effort: None,
                        max_tokens: None,
                    },
                    initialized: false,
                    initializing: false,
                    host_approvals: false,
                    shutting_down: false,
                    approval_requests: false,
                    sessions: IndexMap::new(),
                    deleting: std::collections::HashSet::new(),
                    deleted: std::collections::HashSet::new(),
                    prompt_admissions: std::collections::HashMap::new(),
                    creations: IndexMap::new(),
                    scheduled: IndexMap::new(),
                    activities: IndexMap::new(),
                    command_tasks: IndexMap::new(),
                    next_task: 0,
                    llm_fiber: None,
                    shutdown: None,
                }),
                stored_summaries: Mutex::new(IndexMap::new()),
                session_writes: Mutex::new(IndexMap::new()),
                lifetime: AbortController::new(),
                initialization: tokio::sync::watch::channel(false).0,
                disposers: Mutex::new(Vec::new()),
                questions: Mutex::new(None),
                goal_lifetime: Mutex::new(None),
            }),
        };
        if let Some(registry) = ctx.get::<HohRpcMethods>() {
            let weak = Arc::downgrade(&this.inner);
            registry.set_model_delegation(Arc::new(move |request| {
                let inner = weak.upgrade();
                Box::pin(async move {
                    let server = Self {
                        inner: inner.ok_or_else(|| error("SDK server is shutting down"))?,
                    };
                    server.launch_model_delegation(request).await
                })
            }));
        }
        let weak = Arc::downgrade(&this.inner);
        *lock(&this.inner.goal_lifetime) =
            Some(ctx.inject(move |ctx: Context, _deps: GoalDeps| {
                let weak = weak.clone();
                async move {
                    ctx.effect("jsonrpc.goalLifetime", move || {
                        Undo::sync(move || {
                            if let Some(inner) = weak.upgrade() {
                                let activities = lock(&inner.state)
                                    .activities
                                    .values()
                                    .cloned()
                                    .collect::<Vec<_>>();
                                for activity in activities {
                                    if let Err(e) = activity.goal_unavailable() {
                                        inner.ctx.logger().warn(e.to_string());
                                    }
                                }
                            }
                        })
                    })?;
                    Ok(())
                }
            })?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_waterfall::<hoh_user_approval::ApprovalRequest, Value, _>(move |request, next| {
            let inner = weak.upgrade();
            async move {
                let Some(inner) = inner else { return next.run().await; };
                let this = Self { inner };
                let approval_requests = lock(&this.inner.state).approval_requests;
                if !approval_requests || !this.owns_agent(&request.agent)? { return next.run().await; }
                let params = hoh_protocol::ApprovalRequestParams {
                    session_id:request.agent.session().id().to_string(), tool_name:request.tool_name.clone(), call_id:request.call_id.as_ref().map(ToString::to_string), reason:request.reason.clone(), approval_id:None, risk:None, human_text:None, action_hash:None,
                };
                let signal = request.signal.as_ref().map_or_else(|| this.inner.lifetime.signal(), |s| AbortSignal::any([s.clone(), this.inner.lifetime.signal()]));
                let result = this.inner.transport.request("approval/request", serde_json::to_value(params)?, Some(signal)).await?;
                let outcome = result.as_object().and_then(|v| v.get("outcome")).and_then(Value::as_str);
                match outcome {
                    Some("allowed-once" | "rejected" | "cancelled") => Ok(Value::String(outcome.unwrap_or_default().into())),
                    _ => Err(type_error("approval/request response requires an allowed-once, rejected, or cancelled outcome")),
                }
            }
        })?);
        let weak = Arc::downgrade(&this.inner);
        *lock(&this.inner.questions) =
            Some(SdkUserQuestionBridge::new(&ctx, transport, move |agent| {
                weak.upgrade().is_some_and(|inner| {
                    lock(&inner.state)
                        .sessions
                        .get(agent.session().id())
                        .is_some_and(|r| Arc::ptr_eq(&r.handle.agent, agent))
                })
            })?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(
            ctx.on_waterfall::<ScheduleResolveAgent, Arc<dyn Agent>, _>(move |event, _next| {
                let inner = weak.upgrade();
                async move {
                    let this = Self {
                        inner: inner.ok_or_else(|| error("SDK server is shutting down"))?,
                    };
                    let mut initialized = this.inner.initialization.subscribe();
                    initialized
                        .wait_for(|ready| *ready)
                        .await
                        .map_err(|_| error("SDK server is shutting down"))?;
                    let creation = {
                        let mut state = lock(&this.inner.state);
                        if state.shutting_down {
                            return Err(error("SDK server is shutting down"));
                        }
                        if let Some(record) = state.sessions.get(&event.session_id) {
                            let record = record.clone();
                            drop(state);
                            this.assert_live_agent(&record, &event.session_id)?;
                            return Ok(record.handle.agent.clone());
                        }
                        if let Some(pending) = state.creations.get(&event.session_id) {
                            pending.clone()
                        } else {
                            let creation = this.open_session_locked(
                                &mut state,
                                event.session_id.clone(),
                                SessionOpen::Resume,
                            );
                            state
                                .scheduled
                                .insert(event.session_id.clone(), creation.clone());
                            creation
                        }
                    };
                    match creation.await {
                        Ok(rec) => Ok(rec.handle.agent.clone()),
                        Err(e) => {
                            lock(&this.inner.state)
                                .scheduled
                                .shift_remove(&event.session_id);
                            Err(e.into())
                        }
                    }
                }
            })?,
        );
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<SessionEventEmitted>(
            move |event| {
                let Some(inner) = weak.upgrade() else {
                    return Ok(());
                };
                let rec = lock(&inner.state).sessions.get(event.session.id()).cloned();
                if event.event.event_type() == "turn/end"
                    && let Some(rec) = rec
                    && rec.handle.agent.session() == &event.session
                {
                    let mut failure = lock(&rec.failure);
                    if failure
                        .as_ref()
                        .is_some_and(|(_, offset)| event.event.seq().get() >= offset.get())
                    {
                        *failure = None;
                    }
                    drop(failure);
                    if let Err(error) = (HarnessSdkJsonRpcServer {
                        inner: inner.clone(),
                    })
                    .record_delegated_completion(&event.session, event.event.seq())
                    {
                        inner
                            .ctx
                            .logger()
                            .warn(format_args!("cannot record delegated completion: {error}"));
                    }
                }
                inner.transport.notify(
                    "session.event",
                    Some(json!({"sessionId":event.session.id(), "event":event.event})),
                )
            },
        )?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<AgentAssistantStream>(
            move |event| {
                let Some(inner) = weak.upgrade() else {
                    return Ok(());
                };
                let session_id = event.agent.session().id();
                let owned_agent = lock(&inner.state)
                    .sessions
                    .get(session_id)
                    .map(|rec| rec.handle.agent.clone());
                let registered_agent = inner
                    .ctx
                    .get::<Agents>()
                    .and_then(|agents| agents.get(event.agent.id()));
                if !is_current_owned_agent(
                    owned_agent.as_ref(),
                    registered_agent.as_ref(),
                    &event.agent,
                ) {
                    return Ok(());
                }
                let Some(frame) = assistant_stream_frame(&event.frame) else {
                    return Ok(());
                };
                inner.transport.notify(
                    "session.assistant-stream",
                    Some(serde_json::to_value(SessionAssistantStreamNotification {
                        session_id: session_id.to_string(),
                        frame,
                    })?),
                )
            },
        )?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<AgentError>(move |event| {
            if let Some(inner) = weak.upgrade()
                && let Some(rec) = lock(&inner.state).sessions.get(event.agent.session().id())
                && Arc::ptr_eq(&rec.handle.agent, &event.agent)
            {
                *lock(&rec.failure) = Some((event.error.clone(), event.agent.session().seq()));
            }
            Ok(())
        })?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<AgentStatusChanged>(move |event| {
            if let Some(inner) = weak.upgrade() { inner.transport.notify("session.status", Some(json!({"sessionId":event.agent.session().id(), "status":event.status.as_str()})))?; }
            Ok(())
        })?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<SessionCreated>(move |event| {
            let header = event.session.header();
            if header["origin"] != "subagent" {
                return Ok(());
            }
            if let Some(parent) = header.get("parentSession")
                && let Some(inner) = weak.upgrade()
            {
                inner.transport.notify(
                    "subagent.started",
                    Some(json!({"parentSessionId":parent, "childSessionId":event.session.id()})),
                )?;
            }
            Ok(())
        })?);
        let weak = Arc::downgrade(&this.inner);
        lock(&this.inner.disposers).push(ctx.on_contained::<SubagentRunEndInfo>(move |event| {
            if !event.local { return Ok(()); }
            let Some(inner) = weak.upgrade() else { return Ok(()); };
            let mut payload = json!({"provider":event.provider, "agentId":event.id, "parentSessionId":event.parent_session_id, "childSessionId":event.id, "status":success_status(&event.stop_reason, &inner.options), "stopReason":event.stop_reason});
            if let Some(message) = &event.last_assistant_message { payload["lastAssistantMessage"] = serde_json::to_value(message)?; }
            inner.transport.notify("subagent.finished", Some(payload))
        })?);
        Ok(this)
    }

    /// The one-time handshake. A second call is an error, whatever the first one carried:
    /// the host approval key is set once (docs/window.md §4).
    pub async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult, BoxError> {
        {
            let mut state = lock(&self.inner.state);
            if state.initialized || state.initializing {
                return Err(error("SDK server is already initialized"));
            }
            state.initializing = true;
        }
        let result = self.initialize_once(params).await;
        if result.is_err() {
            lock(&self.inner.state).initializing = false;
        }
        result
    }
    async fn initialize_once(
        &self,
        params: InitializeParams,
    ) -> Result<InitializeResult, BoxError> {
        let host = HostHandshake::from_params(&params)?;
        let approval = match &host {
            Some(_) => Some(
                self.inner
                    .ctx
                    .get::<hoh_user_approval::Approval>()
                    .ok_or_else(|| error("host approvals require the approval service"))?,
            ),
            None => None,
        };
        if params
            .reasoning_effort
            .as_ref()
            .is_some_and(String::is_empty)
        {
            return Err(type_error(
                "initialize reasoningEffort must be a non-empty string",
            ));
        }
        #[cfg(not(windows))]
        let cwd = hoh_util_workspace_path::node_path::resolve(
            &std::env::current_dir()?.to_string_lossy(),
            &[&params.cwd],
        );
        #[cfg(windows)]
        let cwd = tokio::fs::canonicalize(std::path::absolute(&params.cwd)?)
            .await?
            .into_os_string()
            .into_string()
            .map_err(|_| type_error("initialize cwd must be UTF-8"))?;
        let has_adapter = self
            .inner
            .ctx
            .get::<Llm>()
            .is_some_and(|llm| llm.list_providers().iter().any(|p| p.id == params.provider));
        if !has_adapter {
            if params.provider != "deepseek-official" {
                return Err(error(format!(
                    "no adapter registered for provider \"{}\"",
                    params.provider
                )));
            }
            let fiber = self
                .inner
                .ctx
                .plugin::<hoh_llm_deepseek_api_key::DeepSeekApiKey>(
                    json!({"apiKeyEnv":"ATELIER_DEEPSEEK_API_KEY"}),
                )?;
            fiber.settled().await?;
            lock(&self.inner.state).llm_fiber = Some(fiber);
        }
        let llm = self
            .inner
            .ctx
            .get::<Llm>()
            .ok_or_else(|| error("llm service is unavailable"))?;
        let reasoning_effort = params.reasoning_effort.map(ReasoningEffortId::from);
        let max_tokens = params.max_tokens.map(|n| n.get());
        // Desktop must still initialize when official DeepSeek is not ready yet: the native
        // Model Connections screen has to remain available for credential and catalog repair.
        // DeepSeek validates its key/catalog/model in `prepare_call` before a task is dispatched.
        if params.provider != "deepseek-official" {
            llm.resolve_call_config(
                LlmCallConfig {
                    provider: params.provider.clone(),
                    model: params.model.clone(),
                    controls: LlmCallControls {
                        reasoning_effort: reasoning_effort.clone(),
                        max_tokens,
                        ..LlmCallControls::default()
                    },
                },
                None,
            )
            .await?;
        }
        // Last fallible step: a failed initialize must leave no key behind for a retry.
        if let (Some(host), Some(approval)) = (&host, &approval) {
            approval.install_host_mode(
                host.key.expose(),
                Arc::new(TransportApprovalPeer(self.inner.transport.clone())),
            )?;
        }
        if let Some(working_directory) = self.inner.ctx.get::<WorkingDirectoryKey>() {
            working_directory.set_initial_default_directory(cwd.clone());
        }
        {
            let mut state = lock(&self.inner.state);
            state.route = Route {
                cwd,
                provider: params.provider,
                model: params.model,
                reasoning_effort,
                max_tokens,
            };
            state.approval_requests = params.approval_requests == Some(true);
            state.host_approvals = host.is_some();
            state.initializing = false;
            state.initialized = true;
            if let Some(questions) = lock(&self.inner.questions).as_ref() {
                questions
                    .set_enabled(params.capabilities.and_then(|c| c.user_questions) == Some(true));
            }
        }
        self.inner.initialization.send_replace(true);
        Ok(InitializeResult {
            server_info: ServerInfo {
                name: "deepseek-harness-sdk-runtime".into(),
                version: "0.0.1".into(),
            },
            hoh: host.map(|_| HohInitializeResult {
                protocol_version: HOH_PROTOCOL_VERSION,
                approvals: ApprovalHost::Host,
                prompt_memory_scope: Some(true),
            }),
        })
    }
    pub async fn prompt(
        &self,
        params: SessionPromptParams,
    ) -> Result<SessionPromptResult, BoxError> {
        let listener_params = serde_json::to_value(&params)?;
        let blocks = params
            .content_blocks
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        self.prompt_blocks(
            SessionId::from(params.session_id),
            blocks,
            Some(&listener_params),
            None,
            None,
        )
        .await
    }
    /// `params`: those of a `session/prompt` request, for its listener (HOH-40).
    async fn prompt_blocks(
        &self,
        session_id: SessionId,
        blocks: Vec<Value>,
        params: Option<&Value>,
        stop: Option<KimiStopGeneration>,
        hoh_stop: Option<StopGeneration>,
    ) -> Result<SessionPromptResult, BoxError> {
        self.assert_initialized()?;
        let memory_scope = params.and_then(|params| params.get(MEMORY_SCOPE_FIELD));
        if memory_scope.is_some_and(|scope| MemoryScope::from_value(scope).is_none()) {
            return Err(type_error("Invalid session/prompt memory scope"));
        }
        let requested_id = params.and_then(|params| params["messageId"].as_str());
        let fresh_context = params.is_some_and(|params| params["freshContext"] == true);
        if requested_id.is_some_and(|id| {
            id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        }) {
            return Err(type_error("Invalid session/prompt messageId"));
        }
        let message_id: MessageId = match requested_id {
            Some(id) => id.into(),
            None => hoh_util_crypto::random_uuid().as_str().into(),
        };
        let has_model = params
            .and_then(|params| params["executorModel"].as_str())
            .is_some()
            || hoh_stop.is_some();
        let admitted_generation = if has_model {
            if let Some(rec) = self.live_session(&session_id) {
                let cancellation = lock(&rec.prompt_cancellation);
                if !cancellation.admits(stop.as_ref())
                    || !cancellation.admits_stop(hoh_stop.as_ref())
                {
                    return Err(error(PROMPT_CANCELLED));
                }
                Some(cancellation.generation)
            } else {
                Some(0)
            }
        } else {
            None
        };
        // Capture the permission selected when the request is accepted, before attachment I/O
        // can let a later access change overtake this message.
        if let Some(methods) = self.inner.ctx.get::<HohRpcMethods>() {
            methods.prompted(
                session_id.as_ref(),
                message_id.as_ref(),
                params.unwrap_or(&Value::Null),
            );
        }
        let rec = self.get_or_create_session(session_id.clone()).await?;
        self.inner.lifetime.signal().throw_if_aborted()?;
        self.assert_live_agent(&rec, &session_id)?;
        if fresh_context && !rec.handle.agent.supports_fresh_context() {
            return Err(error(
                "This conversation's executor does not support Fresh context.",
            ));
        }
        let content = durable_prompt_content(&self.inner.ctx, blocks).await?;
        self.inner.lifetime.signal().throw_if_aborted()?;
        self.assert_live_agent(&rec, &session_id)?;
        let flush_admission = hoh_stop.is_some() && requested_id.is_some();
        let receipt = (|| -> Result<SessionPromptResult, BoxError> {
            let mut cancellation = lock(&rec.prompt_cancellation);
            let presentation = params.and_then(|params| params.get("promptPresentation"));
            let own_events = rec.handle.agent.session().own_events();
            let fingerprint = if requested_id.is_some() {
                let content_value = serde_json::to_value(&content)?;
                let fingerprint =
                    prompt_fingerprint(&content_value, presentation, fresh_context, memory_scope);
                let journal_entry = own_events.iter().rev().find(|event| {
                    (event.event_type() == "user/message"
                        && event.data()["source"]["kind"] == "user"
                        && event.data()["id"] == message_id.as_ref())
                        || (event.ignorable()
                            && matches!(
                                event.event_type(),
                                hoh_agent::WINDOW_QUEUE_ADMITTED | hoh_agent::WINDOW_QUEUE_EDITED
                            )
                            && event.data()["sessionId"] == session_id.as_ref()
                            && event.data()["message"]["id"] == message_id.as_ref())
                        || merge_back::cancelled(event, message_id.as_ref())
                });
                let matches = if let Some(event) = journal_entry {
                    if merge_back::cancelled(event, message_id.as_ref()) {
                        return Err(error("This queued message was cancelled."));
                    }
                    let accepted = if event.event_type() == "user/message" {
                        event.data()
                    } else {
                        &event.data()["message"]
                    };
                    Some(
                        accepted["content"] == content_value
                            && accepted["source"].get("promptPresentation") == presentation
                            && accepted["source"].get(MEMORY_SCOPE_FIELD) == memory_scope
                            && (accepted["source"]["freshContext"] == true) == fresh_context,
                    )
                } else {
                    cancellation
                        .admitted_prompts
                        .get(&message_id)
                        .map(|admitted| *admitted == fingerprint)
                };
                match matches {
                    Some(true) => {
                        return Ok(SessionPromptResult {
                            message_id: message_id.to_string(),
                        });
                    }
                    Some(false) => {
                        return Err(error(
                            "This message ID was already accepted with different content. Refresh the chat before retrying.",
                        ));
                    }
                    None => Some(fingerprint),
                }
            } else {
                None
            };
            let pending_merge_back = merge_back::pending(&own_events);
            if cancellation.merge_back_claim.is_none()
                && let Some(transfer) = &pending_merge_back
            {
                cancellation.merge_back_claim = own_events.iter().rev().find_map(|event| {
                    let data = event.data();
                    if !event.ignorable()
                        || !matches!(
                            event.event_type(),
                            hoh_agent::WINDOW_QUEUE_ADMITTED | hoh_agent::WINDOW_QUEUE_EDITED
                        )
                        || data["sessionId"] != session_id.as_ref()
                        || data["message"]["source"]["mergeBack"]["commandId"]
                            != transfer.command_id
                    {
                        return None;
                    }
                    let claimed = data["message"]["id"].as_str().map(MessageId::from)?;
                    Some((transfer.command_id.clone(), claimed))
                });
            }
            if let Some((command_id, claimed_id)) = &cancellation.merge_back_claim {
                let still_pending = pending_merge_back
                    .as_ref()
                    .is_some_and(|transfer| &transfer.command_id == command_id);
                if !still_pending
                    || own_events
                        .iter()
                        .any(|event| merge_back::cancelled(event, claimed_id.as_ref()))
                {
                    cancellation.merge_back_claim = None;
                } else {
                    return Err(error(
                        "Wait for the message that is using the prepared merge-back context.",
                    ));
                }
            }
            let merge_back = pending_merge_back.filter(|_| merge_back::carries_context(&content));
            let mut source = MessageSource::new("user");
            if let Some(memory_scope) = memory_scope {
                source
                    .data
                    .insert(MEMORY_SCOPE_FIELD.into(), memory_scope.clone());
            }
            if flush_admission {
                source
                    .data
                    .insert(hoh_agent::WINDOW_QUEUED_PROMPT.into(), Value::Bool(true));
            }
            if fresh_context {
                source.data.insert("freshContext".into(), Value::Bool(true));
            }
            if let Some(presentation) = presentation {
                source
                    .data
                    .insert("promptPresentation".into(), presentation.clone());
            }
            if let Some(transfer) = &merge_back {
                source
                    .data
                    .insert("mergeBack".into(), serde_json::to_value(transfer)?);
            }
            let message = UserMessage {
                content,
                source,
                id: message_id.clone(),
            };
            if admitted_generation.is_some_and(|generation| {
                (cancellation.generation != generation && (hoh_stop.is_none() || stop.is_some()))
                    || !cancellation.admits(stop.as_ref())
                    || !cancellation.admits_stop(hoh_stop.as_ref())
            }) {
                return Err(error(PROMPT_CANCELLED));
            }
            {
                let mut state = lock(&self.inner.state);
                if state.deleting.contains(&session_id)
                    || !state
                        .sessions
                        .get(&session_id)
                        .is_some_and(|live| Arc::ptr_eq(live, &rec))
                {
                    return Err(error("Chat is being deleted"));
                }
                *state
                    .prompt_admissions
                    .entry(session_id.clone())
                    .or_default() += 1;
            }
            // followup emits synchronous events that themselves need the server lock.
            let sent = rec.handle.agent.followup(message);
            if sent.is_ok() {
                if let Some(fingerprint) = fingerprint {
                    cancellation
                        .admitted_prompts
                        .insert(message_id.clone(), fingerprint);
                }
                if let Some(transfer) = merge_back {
                    cancellation.merge_back_claim = Some((transfer.command_id, message_id.clone()));
                }
                // Only a new prompt from the Atelier composer releases held work on admission.
                if hoh_stop.is_some()
                    && let Err(error) = rec.handle.agent.resume_prompt_queue(None, false)
                {
                    self.inner
                        .ctx
                        .logger()
                        .warn(format_args!("cannot resume the prompt queue: {error}"));
                }
                cancellation.record_prompt_run(&message_id, hoh_stop);
            }
            drop(cancellation);
            {
                let mut state = lock(&self.inner.state);
                if let Some(count) = state.prompt_admissions.get_mut(&session_id) {
                    *count -= 1;
                    if *count == 0 {
                        state.prompt_admissions.remove(&session_id);
                    }
                }
            }
            sent?;
            Ok(SessionPromptResult {
                message_id: message_id.to_string(),
            })
        })()?;
        if flush_admission {
            self.flush_queue_change(&rec).await?;
        }
        Ok(receipt)
    }

    async fn flush_queue_change(&self, record: &SessionRecord) -> Result<(), BoxError> {
        if let Some(sessions) = self.inner.ctx.get::<Sessions>() {
            sessions.flush(record.handle.agent.session()).await?;
        }
        Ok(())
    }
    pub async fn query(&self, params: SessionQueryParams) -> Result<SessionQueryResult, BoxError> {
        self.query_blocks(
            SessionId::from(params.session_id),
            params
                .content_blocks
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()?,
        )
        .await
    }
    async fn query_blocks(
        &self,
        session_id: SessionId,
        blocks: Vec<Value>,
    ) -> Result<SessionQueryResult, BoxError> {
        self.assert_initialized()?;
        self.assert_accepting()?;
        if let Some((text_index, text)) =
            blocks.iter().enumerate().find(|(_, b)| b["type"] == "text")
            && let Some(text) = text["text"].as_str()
            && js_trim(text).starts_with('/')
            && let Some(commands) = self.inner.ctx.get::<Commands>()
        {
            let rec = self.get_or_create_session(session_id.clone()).await?;
            self.inner.lifetime.signal().throw_if_aborted()?;
            self.assert_live_agent(&rec, &session_id)?;
            if let Some(line) = query_command(text, &commands.list(&rec.handle.agent)) {
                let images = query_command_images(&blocks, text_index)?;
                let weak = Arc::downgrade(&self.inner);
                let activity = QueryActivity::new(
                    self.inner.ctx.clone(),
                    rec.handle.agent.clone(),
                    self.inner.transport.clone(),
                    self.inner.lifetime.signal(),
                    move |id| {
                        if let Some(inner) = weak.upgrade() {
                            lock(&inner.state).activities.shift_remove(&id);
                        }
                    },
                )?;
                let admitted = {
                    let mut state = lock(&self.inner.state);
                    if state.deleting.contains(&session_id)
                        || !state
                            .sessions
                            .get(&session_id)
                            .is_some_and(|live| Arc::ptr_eq(live, &rec))
                    {
                        false
                    } else {
                        state.activities.insert(activity.id(), activity.clone());
                        true
                    }
                };
                if !admitted {
                    activity.close();
                    return Err(error("Chat is being deleted"));
                }
                let id = {
                    let mut state = lock(&self.inner.state);
                    state.next_task += 1;
                    state.next_task
                };
                let signal = self.inner.lifetime.signal();
                let agent = rec.handle.agent.clone();
                let server = self.clone();
                let command_activity = activity.clone();
                // Source promises are eager and remain owned by shutdown even if the
                // JSON-RPC request that started one is abandoned during plugin unload.
                let job = QUERY_INVOCATION
                    .scope(activity.id(), async move {
                        let result = commands.execute(agent, line, images, signal).await;
                        let outcome = match result {
                            Ok(Some(execution)) => {
                                command_activity.accept(execution.clone()).map_or_else(
                                    |e| {
                                        command_activity.close();
                                        Err(e)
                                    },
                                    |()| Ok(execution),
                                )
                            }
                            Ok(None) => {
                                command_activity.close();
                                Err(error(
                                    "The selected command is unavailable in this SDK profile",
                                ))
                            }
                            Err(error) => {
                                command_activity.close();
                                Err(error)
                            }
                        };
                        lock(&server.inner.state).command_tasks.shift_remove(&id);
                        outcome.map_err(SharedError::new)
                    })
                    .boxed()
                    .shared();
                let completed = job.clone().map(|_| ()).boxed().shared();
                // Source: the shutting-down check and the registration of the task are one
                // synchronous step, so shutdown either sees the task or the command never
                // starts. `job` is lazy: dropping it unpolled never calls the handler.
                {
                    let mut state = lock(&self.inner.state);
                    if state.shutting_down {
                        drop(state);
                        activity.close();
                        return Err(error("SDK server is shutting down"));
                    }
                    state.command_tasks.insert(id, completed);
                }
                let drive = job.clone();
                tokio::spawn(async move {
                    let _ = drive.await;
                });
                let execution = job.await.map_err(|error| Box::new(error) as BoxError)?;
                return Ok(SessionQueryResult::Command {
                    execution: protocol_command_execution(execution),
                });
            }
        }
        let receipt = self
            .prompt_blocks(session_id, blocks, None, None, None)
            .await?;
        Ok(SessionQueryResult::Prompt {
            message_id: receipt.message_id,
        })
    }
    pub async fn resume(&self, params: SessionResumeParams) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let id = SessionId::from(params.session_id);
        let open = if params.preserve_model == Some(true) {
            SessionOpen::ResumeStored
        } else {
            SessionOpen::Resume
        };
        let (creation, scheduled) = {
            let mut state = lock(&self.inner.state);
            if state.shutting_down {
                return Err(error("SDK server is shutting down"));
            }
            if state.deleting.contains(&id) {
                return Err(error("Chat is being deleted"));
            }
            if let Some(pending) = state.scheduled.shift_remove(&id) {
                (pending, true)
            } else {
                if state.sessions.contains_key(&id) || state.creations.contains_key(&id) {
                    return Err(error(format!(
                        "SDK session is already open or opening: {id}"
                    )));
                }
                (
                    self.open_session_locked(&mut state, id.clone(), open),
                    false,
                )
            }
        };
        let rec = creation.await.map_err(session_open_error)?;
        if scheduled {
            self.assert_live_agent(&rec, &id)?;
        }
        Ok(json!({}))
    }
    pub async fn wait(&self, params: SessionWaitParams) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let id = SessionId::from(params.session_id);
        let rec = lock(&self.inner.state)
            .sessions
            .get(&id)
            .cloned()
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        let agent = &rec.handle.agent;
        let subagents = self.inner.ctx.get::<Subagents>();
        loop {
            self.assert_live_agent(&rec, &id)?;
            agent.when_idle().await;
            let idle_seq = agent.session().seq();
            let children = match &subagents {
                Some(s) => s.wait_for_tree_work(agent.clone()).await?,
                None => false,
            };
            self.assert_live_agent(&rec, &id)?;
            if !children && agent.status() == AgentStatus::Idle && agent.session().seq() == idle_seq
            {
                if let Some(sessions) = self.inner.ctx.get::<Sessions>() {
                    sessions.flush(agent.session()).await.map_err(|failure| {
                        if let Some(tail) = self
                            .inner
                            .ctx
                            .get::<SessionPersistenceService>()
                            .and_then(|persistence| persistence.unsaved_tail(&id))
                        {
                            return SessionNotDurable {
                                from_seq: tail.from_seq,
                                through_seq: tail.through_seq,
                            }
                            .into();
                        }
                        failure
                    })?;
                }
                // A flush may have taken long enough for a replacement agent or new event to
                // arrive. Only settle the wait for the same agent and idle sequence it flushed.
                self.assert_live_agent(&rec, &id)?;
                if agent.status() != AgentStatus::Idle || agent.session().seq() != idle_seq {
                    continue;
                }
                if let Some((e, _)) = lock(&rec.failure).as_ref() {
                    return Err(e.clone().into());
                }
                return Ok(json!({}));
            }
        }
    }
    fn owns_agent(&self, agent: &Arc<dyn Agent>) -> Result<bool, BoxError> {
        let agents = self
            .inner
            .ctx
            .get::<Agents>()
            .ok_or_else(|| error("agents service is unavailable"))?;
        if !agents
            .get(agent.id())
            .is_some_and(|a| Arc::ptr_eq(&a, agent))
        {
            return Ok(false);
        }
        if lock(&self.inner.state)
            .sessions
            .get(agent.session().id())
            .is_some_and(|r| Arc::ptr_eq(&r.handle.agent, agent))
        {
            return Ok(true);
        }
        let Some(subagents) = self.inner.ctx.get::<Subagents>() else {
            return Ok(false);
        };
        let root = match subagents.root_of(agent) {
            Ok(root) => root,
            Err(e) if is_unauthorized_subagent_error(e.as_ref()) => return Ok(false),
            Err(e) => return Err(e),
        };
        Ok(lock(&self.inner.state)
            .sessions
            .get(root.session().id())
            .is_some_and(|r| Arc::ptr_eq(&r.handle.agent, &root)))
    }
    fn assert_live_agent(
        &self,
        rec: &SessionRecord,
        session_id: &SessionId,
    ) -> Result<(), BoxError> {
        if self
            .inner
            .ctx
            .get::<Agents>()
            .and_then(|a| a.get(rec.handle.agent.id()))
            .is_some_and(|a| Arc::ptr_eq(&a, &rec.handle.agent))
        {
            return Ok(());
        }
        Err(error(format!(
            "session agent was disposed outside the server: {session_id}"
        )))
    }
    pub async fn get_working_directory(
        &self,
        params: SessionWorkingDirectoryParams,
    ) -> Result<SessionWorkingDirectoryResult, BoxError> {
        let agent = self
            .working_directory_agent(SessionId::from(params.session_id))
            .await?;
        let directory = self
            .inner
            .ctx
            .get::<WorkingDirectoryKey>()
            .ok_or_else(|| error("workingDirectory service is unavailable"))?;
        let cwd = directory
            .ensure(&directory_agent(agent.clone()), None)
            .await?;
        let (verified, identity) = directory.verify_for_read(agent.session())?;
        if verified != cwd {
            return Err(error(
                "The conversation folder changed while it was being read",
            ));
        }
        let root_identity = Some(WorkingDirectoryRootIdentity {
            device: identity[0].to_string(),
            inode: identity[1].to_string(),
        });
        Ok(SessionWorkingDirectoryResult { cwd, root_identity })
    }
    pub async fn set_working_directory(
        &self,
        params: SessionWorkingDirectorySetParams,
    ) -> Result<SessionWorkingDirectoryResult, BoxError> {
        let agent = self
            .working_directory_agent(SessionId::from(params.session_id))
            .await?;
        let directory = self
            .inner
            .ctx
            .get::<WorkingDirectoryKey>()
            .ok_or_else(|| error("workingDirectory service is unavailable"))?;
        let cwd = directory
            .set(&directory_agent(agent.clone()), &params.path, None)
            .await?;
        let (_, identity) = directory.verify_for_spawn(agent.session())?;
        let root_identity = Some(WorkingDirectoryRootIdentity {
            device: identity[0].to_string(),
            inode: identity[1].to_string(),
        });
        Ok(SessionWorkingDirectoryResult { cwd, root_identity })
    }
    async fn working_directory_agent(&self, id: SessionId) -> Result<Arc<dyn Agent>, BoxError> {
        self.assert_initialized()?;
        let rec = self.get_or_create_session(id.clone()).await?;
        self.assert_live_agent(&rec, &id)?;
        Ok(rec.handle.agent.clone())
    }
    fn assert_initialized(&self) -> Result<(), BoxError> {
        if lock(&self.inner.state).initialized {
            Ok(())
        } else {
            Err(error("SDK server is not initialized"))
        }
    }
    fn assert_accepting(&self) -> Result<(), BoxError> {
        if lock(&self.inner.state).shutting_down {
            Err(error("SDK server is shutting down"))
        } else {
            Ok(())
        }
    }
    async fn get_or_create_session(&self, id: SessionId) -> Result<Arc<SessionRecord>, BoxError> {
        let stored = if let Some(persistence) = self.inner.ctx.get::<SessionPersistenceService>() {
            let exists = persistence.stat(&id, None).await?.is_some();
            if !exists && persistence.is_trashed(&id).await? {
                return Err(error("Chat was deleted"));
            }
            exists
        } else {
            false
        };
        let pending = {
            let mut state = lock(&self.inner.state);
            if state.shutting_down {
                return Err(error("SDK server is shutting down"));
            }
            if state.deleted.contains(&id) {
                return Err(error("Chat was deleted"));
            }
            if state.deleting.contains(&id) {
                return Err(error("Chat is being deleted"));
            }
            state.scheduled.shift_remove(&id);
            if let Some(rec) = state.sessions.get(&id) {
                return Ok(rec.clone());
            }
            if let Some(pending) = state.creations.get(&id) {
                pending.clone()
            } else {
                let open = if stored {
                    SessionOpen::Resume
                } else {
                    SessionOpen::Create
                };
                self.open_session_locked(&mut state, id, open)
            }
        };
        pending.await.map_err(session_open_error)
    }
    fn open_session_locked(&self, state: &mut State, id: SessionId, open: SessionOpen) -> Creation {
        let route = state.route.clone();
        let this = self.clone();
        self.reserve_session_creation(state, id.clone(), async move {
            this.create_session(id, open, route).await
        })
    }
    fn session_write_lock(&self, id: &SessionId) -> Arc<tokio::sync::Mutex<()>> {
        let mut writes = lock(&self.inner.session_writes);
        if let Some(gate) = writes.get(id).and_then(Weak::upgrade) {
            return gate;
        }
        writes.retain(|_, gate| gate.strong_count() > 0);
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        writes.insert(id.clone(), Arc::downgrade(&gate));
        gate
    }
    fn reserve_session_creation(
        &self,
        state: &mut State,
        id: SessionId,
        create: impl Future<Output = Result<Arc<SessionRecord>, BoxError>> + Send + 'static,
    ) -> Creation {
        let this = self.clone();
        let key = id.clone();
        let gate = self.session_write_lock(&id);
        let pending = async move {
            let _write = gate.lock().await;
            let result = create.await.map_err(SharedError::new);
            lock(&this.inner.state).creations.shift_remove(&id);
            result
        }
        .boxed()
        .shared();
        state.creations.insert(key, pending.clone());
        // Source Promises start eagerly and settle even if their caller abandons the waiter.
        // A shared driver is owned by the server's creations set and drained by shutdown.
        let drive = pending.clone();
        tokio::spawn(async move {
            let _ = drive.await;
        });
        pending
    }
    async fn create_session(
        &self,
        id: SessionId,
        open: SessionOpen,
        route: Route,
    ) -> Result<Arc<SessionRecord>, BoxError> {
        let resume = !matches!(open, SessionOpen::Create);
        if resume
            && let Some(persistence) = self.inner.ctx.get::<SessionPersistenceService>()
            && let Some(snapshot) = persistence.stat(&id, None).await?
            && snapshot.header.origin.as_deref() == Some("subagent")
        {
            return Err(error(format!(
                "subagent session \"{id}\" cannot be resumed directly; resume its root session instead"
            )));
        }
        let options = AgentOptions {
            provider: Some(Live::Value(route.provider.clone())),
            model: Some(Live::Value(route.model.clone())),
            reasoning_effort: route.reasoning_effort.clone().map(Live::Value),
            max_tokens: route.max_tokens.map(Live::Value),
        };
        let agents = self
            .inner
            .ctx
            .get::<Agents>()
            .ok_or_else(|| error("agents service is unavailable"))?;
        let handle = if matches!(open, SessionOpen::ResumeStored) {
            agents
                .resume(&self.inner.ctx, ResumeAgentOptions::new(id.clone()))
                .await?
        } else if resume {
            let selection = ModelSelection {
                provider: route.provider,
                model: route.model,
                reasoning_effort: route.reasoning_effort,
            };
            agents
                .resume(
                    &self.inner.ctx,
                    ResumeAgentOptions {
                        resume_session_id: id.clone(),
                        agent_options: Some(options),
                        signal: None,
                        setup: Some(Arc::new(move |_ctx, agent| {
                            let mut selection = selection.clone();
                            Box::pin(async move {
                                if selection.reasoning_effort.is_none()
                                    && let Some(previous) = agent.model().current()
                                    && previous.provider == selection.provider
                                    && previous.model == selection.model
                                {
                                    selection.reasoning_effort = previous.reasoning_effort;
                                }
                                agent.model().select(&selection)?;
                                Ok(None)
                            })
                        })),
                    },
                )
                .await?
        } else {
            agents
                .create(
                    &self.inner.ctx,
                    CreateAgentOptions {
                        session_id: Some(id.clone()),
                        meta: Some(AgentSessionMeta {
                            cwd: Some(route.cwd),
                            ..AgentSessionMeta::default()
                        }),
                        agent_options: Some(options),
                        ..CreateAgentOptions::default()
                    },
                )
                .await?
        };
        let record = Arc::new(SessionRecord {
            handle,
            failure: Mutex::new(None),
            prompt_cancellation: Default::default(),
        });
        lock(&self.inner.state).sessions.insert(id, record.clone());
        Ok(record)
    }
    pub fn shutdown(&self) -> BoxFuture<'static, Result<Value, BoxError>> {
        let shutdown = {
            let mut state = lock(&self.inner.state);
            if let Some(shutdown) = &state.shutdown {
                shutdown.clone()
            } else {
                state.shutting_down = true;
                let this = self.clone();
                let task = async move { this.perform_shutdown().await.map_err(SharedError::new) }
                    .boxed()
                    .shared();
                state.shutdown = Some(task.clone());
                task
            }
        };
        self.inner
            .lifetime
            .abort_with(error("SDK server is shutting down"));
        // Abort listeners run in kernel tasks; close synchronously as the source's
        // AbortSignal callback does, before any agent teardown can emit failures.
        let activities = lock(&self.inner.state)
            .activities
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for activity in activities {
            activity.close();
        }
        if let Some(q) = lock(&self.inner.questions).as_ref() {
            q.close();
        }
        self.inner.initialization.send_replace(true);
        let drive = shutdown.clone();
        tokio::spawn(async move {
            let _ = drive.await;
        });
        Box::pin(async move { shutdown.await.map_err(Into::into) })
    }
    async fn perform_shutdown(&self) -> Result<Value, BoxError> {
        let pending = lock(&self.inner.state)
            .creations
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let _ = join_all(pending).await;
        let writes = lock(&self.inner.session_writes)
            .values()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        join_all(writes.into_iter().map(|gate| async move {
            let _write = gate.lock().await;
        }))
        .await;
        let commands = lock(&self.inner.state)
            .command_tasks
            .values()
            .cloned()
            .collect::<Vec<_>>();
        join_all(commands).await;
        let records = {
            let mut state = lock(&self.inner.state);
            state.creations.clear();
            state.scheduled.clear();
            std::mem::take(&mut state.sessions)
                .into_values()
                .collect::<Vec<_>>()
        };
        let mut failures = Vec::new();
        let disposers = std::mem::take(&mut *lock(&self.inner.disposers));
        for disposer in disposers.into_iter().rev() {
            disposer.dispose().await;
        }
        if let Some(subagents) = self.inner.ctx.get::<Subagents>()
            && let Err(e) = subagents
                .drain_descendants(records.iter().map(|r| r.handle.agent.clone()).collect())
                .await
        {
            failures.push(SharedError::new(e));
        }
        if let Some(memory) = self.inner.ctx.get::<ConversationMemoryKey>() {
            memory.shutdown().await;
        }
        let mut tasks: Vec<BoxFuture<'static, Result<(), BoxError>>> = Vec::new();
        if let Some(goal) = lock(&self.inner.goal_lifetime).take() {
            tasks.push(
                async move {
                    goal.dispose().await;
                    Ok(())
                }
                .boxed(),
            );
        }
        for rec in records {
            tasks.push(async move { rec.handle.dispose().await }.boxed());
        }
        if let Some(llm) = lock(&self.inner.state).llm_fiber.take() {
            tasks.push(
                async move {
                    llm.dispose().await;
                    Ok(())
                }
                .boxed(),
            );
        }
        for result in join_all(tasks).await {
            if let Err(e) = result {
                failures.push(SharedError::new(e));
            }
        }
        match failures.len() {
            0 => Ok(json!({})),
            1 => Err(failures.remove(0).into()),
            _ => Err(Box::new(SdkServerError::Aggregate { errors: failures })),
        }
    }

    pub async fn handle_request(&self, method: &str, params: Value) -> Result<Value, BoxError> {
        match method {
            "initialize" => {
                if params
                    .get("approvalRequests")
                    .is_some_and(|v| !v.is_boolean())
                {
                    return Err(type_error("initialize approvalRequests must be a boolean"));
                }
                if params
                    .get("reasoningEffort")
                    .is_some_and(|v| !v.as_str().is_some_and(|s| !s.is_empty()))
                {
                    return Err(type_error(
                        "initialize reasoningEffort must be a non-empty string",
                    ));
                }
                if let Some(n) = params.get("maxTokens") {
                    let safe = n.as_f64().is_some_and(|n| {
                        n > 0.0 && n <= 9_007_199_254_740_991.0 && n.fract() == 0.0
                    });
                    if !n.is_number() || !safe {
                        return Err(type_error(
                            "initialize maxTokens must be a positive safe integer",
                        ));
                    }
                }
                if !params.get("cwd").is_some_and(Value::is_string) {
                    return Err(type_error(node_path_resolve_argument_error(
                        params.get("cwd"),
                    )));
                }
                // Source: a provider that is no string matches no adapter id and is not
                // "deepseek-official", so the failure names `String(provider)`.
                if !params.get("provider").is_some_and(Value::is_string) {
                    let shown = params
                        .get("provider")
                        .map_or_else(|| "undefined".to_owned(), hoh_util_values::js_string);
                    return Err(error(format!(
                        "no adapter registered for provider \"{shown}\""
                    )));
                }
                let mut normalized = params;
                // Source: `params.capabilities?.userQuestions === true` reads any other shape as
                // "not enabled" instead of rejecting the request.
                match normalized.get_mut("capabilities") {
                    Some(Value::Object(capabilities)) => {
                        if capabilities
                            .get("userQuestions")
                            .is_some_and(|v| !v.is_boolean())
                        {
                            capabilities.remove("userQuestions");
                        }
                    }
                    Some(_) => {
                        normalized
                            .as_object_mut()
                            .map(|object| object.remove("capabilities"));
                    }
                    None => {}
                }
                if let Some(n) = normalized.get("maxTokens").and_then(Value::as_f64) {
                    normalized["maxTokens"] = Value::from(n as u64);
                }
                serde_json::to_value(
                    self.initialize(
                        serde_json::from_value(normalized)
                            .map_err(|e| type_error(e.to_string()))?,
                    )
                    .await?,
                )
                .map_err(Into::into)
            }
            "session/prompt" => {
                self.assert_initialized()?;
                // Preserve the SDK-compatible diagnostics for the two required fields while the
                // typed decode below enforces the rest of the closed request contract.
                string_field(
                    &params,
                    "sessionId",
                    "session/prompt requires a sessionId string",
                )?;
                params
                    .get("contentBlocks")
                    .and_then(Value::as_array)
                    .ok_or_else(|| type_error("session/prompt requires contentBlocks"))?;
                // The window's executor choices go to the prompt listener. Other fields cross
                // the typed SDK boundary before a session, message or followup can be created.
                if let Some(model) = params.get("executorModel")
                    && !model
                        .as_str()
                        .is_some_and(|model| !model.trim().is_empty() && model.len() <= 512)
                {
                    return Err(type_error("executorModel must be a non-empty model ID"));
                }
                let stop = KimiStopGeneration::from_params(&params).map_err(type_error)?;
                let hoh_stop = StopGeneration::from_params(&params).map_err(type_error)?;
                if stop.is_some() && params.get("executorModel").is_none() {
                    return Err(type_error("kimiStopGeneration requires executorModel"));
                }
                let mut typed = params.clone();
                if let Some(object) = typed.as_object_mut() {
                    object.remove("effort");
                    object.remove("executorModel");
                    object.remove(KimiStopGeneration::FIELD);
                    object.remove(StopGeneration::FIELD);
                }
                let typed: SessionPromptParams =
                    serde_json::from_value(typed).map_err(|error| type_error(error.to_string()))?;
                let blocks = typed
                    .content_blocks
                    .iter()
                    .map(serde_json::to_value)
                    .collect::<Result<Vec<_>, _>>()?;
                serde_json::to_value(
                    self.prompt_blocks(
                        SessionId::from(typed.session_id),
                        blocks,
                        Some(&params),
                        stop,
                        hoh_stop,
                    )
                    .await?,
                )
                .map_err(Into::into)
            }
            "session/query" => {
                let valid = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                    && params.as_object().is_some_and(|o| {
                        o.keys().all(|k| k == "sessionId" || k == "contentBlocks")
                    });
                if !valid {
                    return Err(type_error(
                        "session/query requires only a non-empty sessionId and contentBlocks",
                    ));
                }
                let blocks = query_content(params.get("contentBlocks").unwrap_or(&Value::Null))?;
                serde_json::to_value(
                    self.query_blocks(
                        SessionId::from(params["sessionId"].as_str().unwrap_or_default()),
                        blocks,
                    )
                    .await?,
                )
                .map_err(Into::into)
            }
            "session/resume" => {
                let id = string_field(
                    &params,
                    "sessionId",
                    "session/resume requires a non-empty sessionId string",
                )?;
                if id.is_empty() {
                    return Err(type_error(
                        "session/resume requires a non-empty sessionId string",
                    ));
                }
                let typed: SessionResumeParams = serde_json::from_value(params)
                    .map_err(|error| type_error(error.to_string()))?;
                self.resume(typed).await
            }
            "session/wait" => {
                self.wait(SessionWaitParams {
                    session_id: string_field(
                        &params,
                        "sessionId",
                        "session/wait requires a sessionId string",
                    )?
                    .into(),
                })
                .await
            }
            "session/working-directory/status" | "session/working-directory/rebind" => {
                let id = string_field(
                    &params,
                    "sessionId",
                    "working-directory requests require a sessionId",
                )?;
                if id.is_empty() {
                    return Err(type_error(
                        "working-directory requests require a non-empty sessionId",
                    ));
                }
                self.assert_initialized()?;
                let session_id = SessionId::from(id.to_owned());
                let record = lock(&self.inner.state)
                    .sessions
                    .get(&session_id)
                    .cloned()
                    .ok_or_else(|| error(format!("unknown SDK session: {session_id}")))?;
                self.assert_live_agent(&record, &session_id)?;
                let agent = record.handle.agent.clone();
                let directory = self
                    .inner
                    .ctx
                    .get::<WorkingDirectoryKey>()
                    .ok_or_else(|| error("workingDirectory service is unavailable"))?;
                if method == "session/working-directory/status" {
                    let (cwd, identity, changed) = directory.folder_status(agent.session())?;
                    Ok(
                        json!({"cwd": cwd, "rootIdentity": {"device": identity[0].to_string(), "inode": identity[1].to_string()}, "changed": changed}),
                    )
                } else {
                    let request: SessionWorkingDirectoryRebindParams =
                        serde_json::from_value(params.clone())?;
                    let identity = [
                        request.root_identity.device.parse::<u64>()?,
                        request.root_identity.inode.parse::<u64>()?,
                    ];
                    self.approve_privileged(method, &params).await?;
                    let cwd = directory.rebind(&agent, &request.path, identity).await?;
                    Ok(json!({"cwd": cwd, "rootIdentity": request.root_identity}))
                }
            }
            "session/working-directory/get" | "session/working-directory/set" => {
                let id = string_field(
                    &params,
                    "sessionId",
                    "working-directory requests require a non-empty sessionId",
                )?;
                if id.is_empty() {
                    return Err(type_error(
                        "working-directory requests require a non-empty sessionId",
                    ));
                }
                let result = if method == "session/working-directory/get" {
                    self.get_working_directory(SessionWorkingDirectoryParams {
                        session_id: id.into(),
                    })
                    .await?
                } else {
                    self.approve_privileged(method, &params).await?;
                    self.set_working_directory(SessionWorkingDirectorySetParams {
                        session_id: id.into(),
                        path: string_field(
                            &params,
                            "path",
                            "working-directory set requires a path string",
                        )?
                        .into(),
                    })
                    .await?
                };
                serde_json::to_value(result).map_err(Into::into)
            }
            "session/delete" => self.session_delete(params).await,
            "session/list" => self.session_list(params).await,
            "session/trash/list" => self.session_trash_list(params).await,
            "session/trash/restore" => self.session_trash_restore(params).await,
            "session/quarantine" => self.session_quarantine(params).await,
            "session/recovery/restore" => self.session_recovery_restore(params).await,
            "session/events" => self.session_events(params).await,
            "session/import/scan" => self.session_import_scan(params).await,
            "session/import" => self.session_import(params).await,
            "session/fork-for-edit" => self.session_fork_for_edit(params).await,
            "session/attachment/read" => {
                self.assert_initialized()?;
                attachments::read(&self.inner.ctx, serde_json::from_value(params)?).await
            }
            "session/question/attachments/prepare" => {
                self.assert_initialized()?;
                let params = serde_json::from_value(params)
                    .map_err(|error| type_error(error.to_string()))?;
                let pending = lock(&self.inner.questions)
                    .as_ref()
                    .ok_or_else(|| error("Questions are unavailable."))?
                    .prepare_attachments(self.inner.ctx.clone(), params);
                Ok(serde_json::to_value(pending.await?)?)
            }
            "session/question/attachments/status" => {
                self.assert_initialized()?;
                let params: hoh_protocol::SessionQuestionAttachmentsStatusParams =
                    serde_json::from_value(params)
                        .map_err(|error| type_error(error.to_string()))?;
                let supported = lock(&self.inner.questions)
                    .as_ref()
                    .is_some_and(|questions| {
                        questions.supports_attachments(&params.session_id, &params.request_id)
                    });
                Ok(serde_json::to_value(
                    hoh_protocol::SessionQuestionAttachmentsStatusResult { supported },
                )?)
            }
            "session/fork-side-chat" => self.session_fork_side_chat(params).await,
            "session/fork-at-turn" => self.session_fork_at_turn(params).await,
            "session/delegate-task" => self.session_delegate_task(params).await,
            "session/delegated-completion/wake" => {
                self.session_delegated_completion_wake(params).await
            }
            "session/merge-back" => self.session_merge_back(params).await,
            "session/chat-title/set" => self.session_chat_title_set(params).await,
            "session/cancel" => self.session_cancel(params).await,
            "session/force-stop" => self.session_force_stop(params).await,
            "session/queue/edit" => self.session_queue_edit(params).await,
            "session/queue/steer" => self.session_queue_steer(params).await,
            "session/queue/resume" => self.session_queue_resume(params),
            "hoh/queued-message/cancel" => self.cancel_queued_message(params).await,
            "shutdown" => self.shutdown().await,
            method if method.starts_with("hoh/") => self.hoh_method(method, params).await,
            _ => Err(error(format!(
                "unknown DeepSeek Harness SDK runtime method: {method}"
            ))),
        }
    }
}

fn is_unauthorized_subagent_error(error: &(dyn std::error::Error + 'static)) -> bool {
    if HarnessError::of(error)
        .is_some_and(|error| error.name() == "SubagentError" && error.code() == "UNAUTHORIZED")
    {
        return true;
    }
    let error: &(dyn std::error::Error + 'static) = match SharedError::of(error) {
        Some(shared) => shared.get_ref(),
        None => error,
    };
    error
        .downcast_ref::<ForeignErrorValue>()
        .is_some_and(|error| {
            error.field("name") == Some("SubagentError")
                && error.field("code") == Some("UNAUTHORIZED")
        })
}
fn string_field<'a>(params: &'a Value, name: &str, message: &str) -> Result<&'a str, BoxError> {
    params
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| type_error(message))
}
fn success_status(reason: &str, options: &HarnessSdkJsonRpcServerOptions) -> &'static str {
    if reason == "completed" || reason == "max-tokens" && options.max_tokens_as_success {
        "ok"
    } else {
        "error"
    }
}
async fn durable_prompt_content(
    ctx: &Context,
    blocks: Vec<Value>,
) -> Result<Vec<ContentBlock>, BoxError> {
    let encoded = blocks
        .iter()
        .filter(|block| block["type"] == "image" && block.get("data").is_some())
        .collect::<Vec<_>>();
    let refs = if encoded.is_empty() {
        Vec::new()
    } else {
        let attachments = ctx
            .get::<Attachments>()
            .ok_or_else(|| error("SDK image prompt requires an attachment store"))?;
        let images = encoded
            .into_iter()
            .map(|block| {
                let data = block["data"].as_str().ok_or_else(|| {
                    type_error(
                        "The first argument must be of type string or an instance of Buffer, \
                         ArrayBuffer, or Array or an Array-like Object.",
                    )
                })?;
                let media_type = match block["mimeType"].as_str() {
                    Some("image/png") => ImageMediaType::Png,
                    Some("image/jpeg") => ImageMediaType::Jpeg,
                    Some("image/webp") => ImageMediaType::Webp,
                    Some("image/gif") => ImageMediaType::Gif,
                    other => {
                        let received = other.unwrap_or("undefined");
                        return Err(AttachmentError::new(
                            format!("Image type {received} is not accepted by this deployment."),
                            AttachmentErrorCode::UnsupportedImageType,
                        )
                        .into());
                    }
                };
                Ok(EncodedImageAttachment {
                    data: data.into(),
                    media_type,
                    name: block.get("name").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect::<Result<Vec<_>, BoxError>>()?;
        admit_encoded_images(&*attachments, &images).await?
    };
    let mut refs = refs.into_iter();
    let mut total_file_bytes = 0;
    let mut content = Vec::with_capacity(blocks.len());
    for block in blocks {
        let value = match block["type"].as_str() {
            Some("image") if block.get("data").is_some() => {
                json!({"type": "image", "attachment": refs.next()})
            }
            Some("file") if block.get("data").is_some() => {
                attachments::admit(ctx, block, &mut total_file_bytes).await?
            }
            _ => block,
        };
        content.push(serde_json::from_value(value)?);
    }
    Ok(content)
}

fn node_path_resolve_argument_error(value: Option<&Value>) -> String {
    let received = match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(value)) => format!("type boolean ({value})"),
        Some(Value::Number(value)) => format!("type number ({value})"),
        Some(Value::Array(_)) => "an instance of Array".into(),
        Some(Value::Object(_)) => "an instance of Object".into(),
        Some(Value::String(_)) => unreachable!("strings are accepted above"),
    };
    format!("The \"paths[0]\" argument must be of type string. Received {received}")
}

#[cfg(test)]
mod assistant_stream_ownership_tests {
    use super::is_current_owned_agent;
    use std::sync::Arc;

    #[test]
    fn requires_the_event_to_be_both_owned_and_current_by_arc_identity() {
        let old = Arc::new(());
        let replacement = Arc::new(());
        assert!(is_current_owned_agent(Some(&old), Some(&old), &old));
        assert!(!is_current_owned_agent(
            Some(&old),
            Some(&replacement),
            &old
        ));
        assert!(!is_current_owned_agent(
            Some(&old),
            Some(&replacement),
            &replacement
        ));
        assert!(!is_current_owned_agent(None, Some(&old), &old));
    }
}

#[cfg(test)]
mod stop_generation_tests {
    use super::*;

    #[test]
    fn a_late_stop_fences_old_prompt_admission_without_targeting_the_new_run() {
        let mut cancellation = PromptCancellation::default();
        cancellation.generation = 1;
        cancellation.stop_source = Some("window".into());
        cancellation.stop_generation = 1;
        cancellation.active_run_id = Some("run-next".into());
        let old_stop = StopGeneration {
            source: "window".into(),
            generation: 1,
            run_id: "run-old".into(),
            hold_queue: false,
        };
        let next_prompt = StopGeneration {
            source: "window".into(),
            generation: 1,
            run_id: "run-next".into(),
            hold_queue: false,
        };
        let old_prompt = StopGeneration {
            generation: 0,
            ..next_prompt.clone()
        };

        assert!(!cancellation.stop_targets_active_run(&old_stop));
        assert!(cancellation.stop_targets_active_run(&next_prompt));
        assert!(!cancellation.admits_stop(Some(&old_prompt)));
        assert!(cancellation.admits_stop(Some(&next_prompt)));
        assert_eq!(cancellation.active_run_id.as_deref(), Some("run-next"));
    }
}
