use super::{
    HarnessSdkJsonRpcServer, HohRpcMethods, SessionRecord, error, lock, session_rpc, type_error,
};
use hoh_agent::{
    Agent, AgentOptions, AgentSessionMeta, AgentStatus, Agents, CreateAgentOptions,
    DELEGATED_COMPLETION_SOURCE, DELEGATED_COMPLETION_STEER, DelegatedCompletionSteer, Live,
    WINDOW_QUEUE_ADMITTED, WINDOW_QUEUED_PROMPT,
};
use hoh_error::BoxError;
use hoh_llm::{ContentBlock, MessageId, MessageSource, UserMessage};
use hoh_protocol::{
    DelegatedCompletionWakeStatus, SessionChatTitleKind, SessionDelegateTaskParams,
    SessionDelegatedCompletionWakeParams, SessionDelegatedCompletionWakeResult, SessionDelegation,
};
use hoh_session::{
    Session, SessionEvent, SessionEventEmitted, SessionId, SessionSeq, Sessions,
    append_plugin_record,
};
use hoh_session_persistence::{SessionAccess, SessionPersistenceService};
use hoh_timeout::AbortSignal;
use hoh_user_approval::{Approval, ApprovalOutcome, ApprovalRequest, DisplayReason};
use hoh_working_directory::{WORKING_DIRECTORY_CHANGE, WorkingDirectoryKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

const THREAD_PREFIX: &str = "hoh-task-";
const RECORD: &str = "plugin:hoh-window/delegated-task";
const WAIT_OUTCOME: &str = "plugin:hoh-window/delegated-wait-outcome";
const COMPLETION: &str = "plugin:hoh-window/delegated-completion";
const NATIVE_BINDING: &str = "plugin:external-harness/session";
const MAX_INLINE_REPORT_BYTES: usize = 16_000;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DelegatedCompletion {
    session_id: String,
    child_session_id: String,
    parent_message_seq: u64,
    child_turn_end_seq: u64,
    parent_context_seq: Option<u64>,
    title: String,
    cwd: String,
    model: String,
    report: Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum DelegatedWaitOutcome {
    Returned { child_turn_end_seq: u64 },
    TimedOut,
}

enum DelegatedWake {
    Outcome(DelegatedCompletionWakeStatus),
    Active {
        message: UserMessage,
        target: MessageId,
    },
}

/// The external harness supplies the live parent and turn signal. The provider passes only task text and title.
pub struct ModelDelegationRequest {
    pub parent: Arc<dyn Agent>,
    pub parent_message_seq: u64,
    pub command_id: String,
    pub task: String,
    pub title: String,
    pub task_digest: String,
    pub display_task: String,
    pub model: String,
    pub cwd: String,
    pub wait_timeout_ms: Option<u64>,
    pub signal: AbortSignal,
}

fn receipt<'a>(id: &SessionId, events: &'a [Arc<SessionEvent>]) -> Option<&'a Value> {
    events.iter().find_map(|event| {
        (event.event_type() == RECORD
            && event.ignorable()
            && event.data()["sessionId"] == id.as_ref())
        .then(|| event.data())
    })
}

fn wait_outcome(id: &SessionId, events: &[Arc<SessionEvent>]) -> Option<DelegatedWaitOutcome> {
    events.iter().find_map(|event| {
        (event.event_type() == WAIT_OUTCOME
            && event.ignorable()
            && event.data()["sessionId"] == id.as_ref())
        .then(|| serde_json::from_value(event.data()["outcome"].clone()).ok())
        .flatten()
    })
}

pub(super) fn lineage_of(
    id: &SessionId,
    header: &Value,
    events: &[Arc<SessionEvent>],
) -> Option<SessionDelegation> {
    let parent = header["parentSession"].as_str()?;
    if !id.as_ref().starts_with(THREAD_PREFIX)
        || header["isSeeded"] == true
        || parent == id.as_ref()
    {
        return None;
    }
    let saved = receipt(id, events);
    if !events.is_empty() && saved.is_none() {
        return None;
    }
    let root = saved
        .and_then(|record| record["rootSessionId"].as_str())
        .unwrap_or(parent);
    Some(SessionDelegation {
        parent_session_id: parent.to_owned(),
        root_session_id: root.to_owned(),
        model_initiated: saved
            .is_some_and(|record| record["request"]["modelInitiated"] == true)
            .then_some(true),
    })
}

fn require_same_request(
    id: &SessionId,
    events: &[Arc<SessionEvent>],
    request: &Value,
) -> Result<(), BoxError> {
    if receipt(id, events).is_some_and(|record| record["request"] == *request) {
        Ok(())
    } else {
        Err(error("This delegation ID belongs to another request."))
    }
}

fn native_context(events: &[Arc<SessionEvent>]) -> Option<(u64, &str)> {
    let mut previous = None;
    let mut boundary = None;
    for event in events
        .iter()
        .filter(|event| event.event_type() == NATIVE_BINDING && event.ignorable())
    {
        let current = event.data()["nativeSessionId"].as_str();
        if current != previous || event.data()["freshContextMessageId"].as_str().is_some() {
            boundary = Some(event.seq().get());
            previous = current;
        }
    }
    boundary.zip(previous)
}

fn delegated_turn_result(session: &Session, prompt_id: &str) -> Option<(SessionSeq, Value)> {
    let events = session.own_events();
    let begin = events.iter().position(|event| {
        event.event_type() == "user/message"
            && event.data()["id"] == prompt_id
            && event.data()["source"]["kind"] == "user"
    })? + 1;
    let end = begin
        + events[begin..]
            .iter()
            .position(|event| matches!(event.event_type(), "turn/start" | "turn/end"))?;
    let terminal = &events[end];
    if terminal.event_type() != "turn/end" {
        return None;
    }
    let status = match terminal.data()["reason"]["kind"].as_str()? {
        "completed" => "completed",
        "aborted" => "interrupted",
        "error" => "failed",
        _ => return None,
    };
    let mut result = json!({"status":status,"childThreadId":session.id().as_ref()});
    // Keep the report scoped to the task turn. Later prompts, tool data and the parent's
    // history do not belong in this tool result.
    if let Some(text) = events[begin..end].iter().rev().find_map(|event| {
        if event.event_type() != "assistant/message" {
            return None;
        }
        let content = event.data()["message"]["content"].as_array()?;
        let text = content
            .iter()
            .filter_map(|block| {
                (block["type"] == "text")
                    .then(|| block["text"].as_str())
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n");
        (!text.trim().is_empty()).then_some(text)
    }) {
        let length = text.floor_char_boundary(MAX_INLINE_REPORT_BYTES.min(text.len()));
        result["result"] = json!(&text[..length]);
        if length < text.len() {
            result["resultTruncated"] = json!(true);
        }
    }
    Some((terminal.seq(), result))
}

impl HarnessSdkJsonRpcServer {
    pub(super) async fn session_delegated_completion_wake(
        &self,
        params: Value,
    ) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let input: SessionDelegatedCompletionWakeParams =
            session_rpc::params_of("session/delegated-completion/wake", params)?;
        if input.target_message_id.as_ref().is_some_and(|id| {
            id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        }) {
            return Err(type_error("Invalid active delegated completion target."));
        }
        let through = SessionSeq::new(input.child_turn_end_seq)?;
        let parent = SessionId::from(input.session_id.as_str());
        let _write = self.session_write_lock(&parent).lock_owned().await;
        let Some(target) = self.live_session(&parent) else {
            return Ok(serde_json::to_value(
                SessionDelegatedCompletionWakeResult {
                    status: DelegatedCompletionWakeStatus::Disposed,
                },
            )?);
        };
        self.assert_live_agent(&target, &parent)?;
        let status = match self.offer_delegated_completion(
            &target,
            &input.child_session_id,
            through,
            input.target_message_id.as_deref(),
        )? {
            DelegatedWake::Outcome(status) => status,
            DelegatedWake::Active {
                message,
                target: active,
            } => {
                match target
                    .handle
                    .agent
                    .steer_delegated_completion(message, &active)
                    .await?
                {
                    DelegatedCompletionSteer::Deferred => DelegatedCompletionWakeStatus::Deferred,
                    DelegatedCompletionSteer::Applied => DelegatedCompletionWakeStatus::Steered,
                    DelegatedCompletionSteer::Rejected => DelegatedCompletionWakeStatus::IdleOnly,
                    DelegatedCompletionSteer::Unconfirmed => {
                        DelegatedCompletionWakeStatus::Unconfirmed
                    }
                }
            }
        };
        if status == DelegatedCompletionWakeStatus::Queued
            && let Some(sessions) = self.inner.ctx.get::<Sessions>()
        {
            sessions.flush(target.handle.agent.session()).await?;
        }
        Ok(serde_json::to_value(
            SessionDelegatedCompletionWakeResult { status },
        )?)
    }

    fn offer_delegated_completion(
        &self,
        target: &Arc<SessionRecord>,
        child_id: &str,
        through: SessionSeq,
        active: Option<&str>,
    ) -> Result<DelegatedWake, BoxError> {
        use DelegatedCompletionWakeStatus::{
            Deferred, Disposed, IdleOnly, Queued, Steered, Unconfirmed,
        };
        use DelegatedWake::Outcome;
        let _admission = lock(&target.prompt_cancellation);
        let agent = &target.handle.agent;
        let session = agent.session();
        let events = session.own_events();
        let Some(receipt) = events.iter().find(|event| {
            event.event_type() == COMPLETION
                && event.ignorable()
                && event.data()["sessionId"] == session.id().as_ref()
                && event.data()["childSessionId"] == child_id
                && event.data()["childTurnEndSeq"] == through.get()
        }) else {
            return Ok(Outcome(Disposed));
        };
        let completion: DelegatedCompletion = serde_json::from_value(receipt.data().clone())?;
        let message_id = format!("delegated-result-{}", completion.child_session_id);
        if events
            .iter()
            .any(|event| super::merge_back::cancelled(event, &message_id))
        {
            return Ok(Outcome(Disposed));
        }
        let prior_steer = events
            .iter()
            .rev()
            .find(|event| {
                event.event_type() == DELEGATED_COMPLETION_STEER
                    && event.ignorable()
                    && event.data()["sessionId"] == session.id().as_ref()
                    && event.data()["childSessionId"] == child_id
                    && event.data()["childTurnEndSeq"] == through.get()
                    && event.data()["messageId"] == message_id
            })
            .map(|event| &event.data()["status"]);
        if let Some(status) = prior_steer {
            match status.as_str() {
                Some("applied") => return Ok(Outcome(Steered)),
                Some("rejected") => {}
                _ => return Ok(Outcome(Unconfirmed)),
            }
        }
        if let Some(sent) = events.iter().find_map(|event| {
            let message = match event.event_type() {
                "user/message" => event.data(),
                WINDOW_QUEUE_ADMITTED
                    if event.ignorable() && event.data()["sessionId"] == session.id().as_ref() =>
                {
                    &event.data()["message"]
                }
                _ => return None,
            };
            (message["id"] == message_id).then_some(message)
        }) {
            return Ok(Outcome(
                if sent["source"]["kind"] == DELEGATED_COMPLETION_SOURCE
                    && sent["source"]["childSessionId"] == child_id
                    && sent["source"]["childTurnEndSeq"] == through.get()
                {
                    Queued
                } else {
                    Disposed
                },
            ));
        }
        if active.is_some() && prior_steer.is_some_and(|status| status == "rejected") {
            return Ok(Outcome(IdleOnly));
        }
        {
            let child = SessionId::from(child_id);
            let state = lock(&self.inner.state);
            if state.deleted.contains(&child) || state.deleting.contains(&child) {
                return Ok(Outcome(Disposed));
            }
        }
        let Some(spawn) = events.iter().position(|event| {
            event.seq().get() == completion.parent_message_seq
                && event.event_type() == "user/message"
                && event.data()["source"]["kind"] == "user"
        }) else {
            return Ok(Outcome(Disposed));
        };
        let spawning_end = events[spawn + 1..]
            .iter()
            .find(|event| matches!(event.event_type(), "turn/start" | "turn/end"));
        if spawning_end.is_none() && active.is_none() {
            return Ok(Outcome(Deferred));
        }
        let Some((context_seq, native_session_id)) = native_context(&events) else {
            return Ok(Outcome(Disposed));
        };
        if spawning_end.is_some_and(|end| {
            end.event_type() != "turn/end" || end.data()["reason"]["kind"] != "completed"
        }) || Some(context_seq) != completion.parent_context_seq
            || events[spawn + 1..].iter().any(|event| {
                event.event_type() == "turn/end"
                    && event.data()["reason"]["kind"] == "aborted"
                    && event.data()["reason"]["reason"]["kind"] == "user"
            })
            || !agent
                .model()
                .current()
                .is_some_and(|model| model.provider == "codex" && model.model == completion.model)
        {
            return Ok(Outcome(Disposed));
        }
        let directory = self
            .inner
            .ctx
            .get::<WorkingDirectoryKey>()
            .ok_or_else(|| error("The parent working folder is unavailable."))?;
        if directory.verify_for_read(session)?.0 != completion.cwd {
            return Ok(Outcome(Disposed));
        }
        let mut source = MessageSource::new(DELEGATED_COMPLETION_SOURCE);
        source
            .data
            .insert(WINDOW_QUEUED_PROMPT.into(), Value::Bool(true));
        source
            .data
            .insert("childSessionId".into(), json!(completion.child_session_id));
        source.data.insert(
            "childTurnEndSeq".into(),
            json!(completion.child_turn_end_seq),
        );
        source.data.insert(
            "parentMessageSeq".into(),
            json!(completion.parent_message_seq),
        );
        source
            .data
            .insert("parentNativeSessionId".into(), json!(native_session_id));
        source
            .data
            .insert("parentModel".into(), json!(completion.model));
        source
            .data
            .insert("parentCwd".into(), json!(completion.cwd));
        let status = completion.report["status"].as_str().unwrap_or("unknown");
        let detail = completion.report["result"].as_str().unwrap_or_default();
        let text = format!(
            "Delegated task “{}” [{status}]\n\n{detail}",
            completion.title
        );
        let message = UserMessage {
            id: message_id.as_str().into(),
            source,
            content: vec![ContentBlock::text(text)],
        };
        if let Some(active) = active {
            return Ok(DelegatedWake::Active {
                message,
                target: MessageId::from(active),
            });
        }
        let queued = agent.offer_idle_delegated_completion(message)?;
        Ok(Outcome(if queued { Queued } else { Deferred }))
    }

    pub(super) fn record_delegated_completion(
        &self,
        child: &Session,
        observed_end: SessionSeq,
    ) -> Result<(), BoxError> {
        if !child.id().as_ref().starts_with(THREAD_PREFIX) {
            return Ok(());
        }
        let own = child.own_events();
        let Some(lineage) = lineage_of(child.id(), &child.header(), &own) else {
            return Ok(());
        };
        let Some(saved) = receipt(child.id(), &own) else {
            return Ok(());
        };
        let request = &saved["request"];
        let may_wake = match saved["completionWake"]["policy"].as_str() {
            Some("always") => true,
            Some("settled_only") => {
                wait_outcome(child.id(), &own) == Some(DelegatedWaitOutcome::TimedOut)
            }
            _ => false,
        };
        if lineage.model_initiated != Some(true)
            || !may_wake
            || request["sessionId"] != lineage.parent_session_id
            || request["targetSessionId"] != child.id().as_ref()
        {
            return Ok(());
        }
        let (Some(command), Some(parent_message_seq), Some(title), Some(cwd), Some(model)) = (
            request["commandId"].as_str(),
            request["parentMessageSeq"].as_u64(),
            request["title"].as_str(),
            request["cwd"].as_str(),
            request["model"].as_str(),
        ) else {
            return Ok(());
        };
        let Some((end, report)) = delegated_turn_result(child, &format!("task-{command}")) else {
            return Ok(());
        };
        if end != observed_end {
            return Ok(());
        }
        let completion = DelegatedCompletion {
            session_id: lineage.parent_session_id,
            child_session_id: child.id().to_string(),
            parent_message_seq,
            child_turn_end_seq: end.get(),
            parent_context_seq: saved["completionWake"]["parentContextSeq"].as_u64(),
            title: title.to_owned(),
            cwd: cwd.to_owned(),
            model: model.to_owned(),
            report,
        };
        let server = self.clone();
        let child = child.clone();
        self.inner
            .ctx
            .clone()
            .spawn("record delegated completion", move |_| async move {
                server
                    .persist_delegated_completion(&child, completion)
                    .await
            })?;
        Ok(())
    }

    async fn persist_delegated_completion(
        &self,
        child: &Session,
        completion: DelegatedCompletion,
    ) -> Result<(), BoxError> {
        let Some(sessions) = self.inner.ctx.get::<Sessions>() else {
            return Err(error("The delegated completion journal is unavailable."));
        };
        sessions.flush(child).await?;
        let parent = SessionId::from(completion.session_id.as_str());
        let _write = self.session_write_lock(&parent).lock_owned().await;
        // A live parent has already proved its workspace and owns a writable journal.
        let Some(target) = self.live_session(&parent) else {
            return Ok(());
        };
        self.assert_live_agent(&target, &parent)?;
        let session = target.handle.agent.session();
        let events = session.own_events();
        if !events.iter().any(|event| {
            event.event_type() == "user/message"
                && event.data()["source"]["kind"] == "user"
                && event.seq().get() == completion.parent_message_seq
        }) {
            return Ok(());
        }
        if !events.iter().any(|event| {
            event.event_type() == COMPLETION
                && event.ignorable()
                && event.data()["sessionId"] == parent.as_ref()
                && event.data()["childSessionId"] == child.id().as_ref()
                && event.data()["childTurnEndSeq"] == completion.child_turn_end_seq
        }) {
            append_plugin_record(session, COMPLETION, serde_json::to_value(completion)?)?;
        }
        sessions.flush(session).await?;
        Ok(())
    }

    pub(super) async fn session_delegate_task(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let input = session_rpc::params_of("session/delegate-task", params)?;
        self.create_delegation(input, None).await
    }

    pub(super) async fn launch_model_delegation(
        &self,
        mut source: ModelDelegationRequest,
    ) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let signal = AbortSignal::any([self.inner.lifetime.signal(), source.signal.clone()]);
        source.signal = signal.clone();
        let parent_id = source.parent.session().id();
        let gate = self.session_write_lock(parent_id);
        let admission = tokio::select! {
            biased;
            _ = signal.cancelled() => return Err(error("The parent turn stopped.")),
            lock = gate.lock() => lock,
        };
        if !self.owns_agent(&source.parent)?
            || source.parent.status() != AgentStatus::Running
            || !source.parent.model().current().is_some_and(|selected| {
                selected.provider == "codex" && selected.model == source.model
            })
        {
            return Err(error("Delegation requires the active Codex parent turn."));
        }
        let child_id = format!("{THREAD_PREFIX}{}", source.command_id);
        let message_id = format!("task-{}", source.command_id);
        let input = SessionDelegateTaskParams {
            session_id: parent_id.to_string(),
            target_session_id: child_id.clone(),
            parent_message_seq: source.parent_message_seq,
            command_id: source.command_id.clone(),
            executor: "codex".to_owned(),
            model: source.model.clone(),
            title: source.title.clone(),
            cwd: source.cwd.clone(),
        };
        // Await the approval even on withdrawal so its audit pair closes inside the parent turn.
        self.create_delegation(input, Some(&source)).await?;
        let launch = async {
            let target = SessionId::from(child_id.as_str());
            if self.live_session(&target).is_none() {
                self.handle_request(
                    "session/resume",
                    json!({"sessionId":child_id,"preserveModel":true}),
                )
                .await?;
            }
            let child = self
                .live_session(&target)
                .ok_or_else(|| error("The delegated chat is closing."))?;
            let child_session = child.handle.agent.session().clone();
            if child_session.own_events().iter().any(|event| {
                event.event_type() == "user/message" && event.data()["id"] == message_id
            }) {
                return Ok(child_session);
            }
            // The approved launch owns this child and always parks its session at the
            // supervised preset. This is an internal restriction, not a window access change.
            let set_access = self.inner.ctx.get::<HohRpcMethods>().and_then(|methods| {
                methods.invoke("hoh/executor/access/set", json!({"executor":"codex","sessionId":child_id,"mode":"confirm","runtimeMode":"confirm"}))
            }).ok_or_else(|| error("The child access service is unavailable."))?;
            set_access.await?;
            signal.throw_if_aborted()?;
            self.handle_request(
                "session/prompt",
                json!({
                    "sessionId": child_id, "messageId": message_id, "executorModel": source.model,
                    "contentBlocks": [{"type":"text","text":source.task}]
                }),
            )
            .await?;
            Ok(child_session)
        };
        // A cancelled tool request can leave a saved chat and cannot send a pending prompt.
        let child = tokio::select! {
            biased;
            _ = signal.cancelled() => Err(error("The parent turn stopped.")),
            result = launch => result,
        }?;
        drop(admission);
        let Some(timeout_ms) = source.wait_timeout_ms else {
            return Ok(json!({"status":"started","childThreadId":child_id}));
        };
        self.wait_for_delegated_turn(child, &message_id, timeout_ms, &signal)
            .await
    }

    async fn wait_for_delegated_turn(
        &self,
        child: Session,
        prompt_id: &str,
        timeout_ms: u64,
        signal: &AbortSignal,
    ) -> Result<Value, BoxError> {
        let changed = Arc::new(Notify::new());
        let listener = self.inner.ctx.on_contained::<SessionEventEmitted>({
            let child = child.clone();
            let changed = changed.clone();
            move |event| {
                if event.session == child
                    && matches!(event.event.event_type(), "turn/end" | WAIT_OUTCOME)
                {
                    changed.notify_one();
                }
                Ok(())
            }
        })?;
        let observed = async {
            loop {
                if wait_outcome(child.id(), &child.own_events()).is_some()
                    || delegated_turn_result(&child, prompt_id).is_some()
                {
                    break;
                }
                changed.notified().await;
            }
        };
        let saved_timeout = receipt(child.id(), &child.own_events())
            .and_then(|saved| saved["completionWake"]["waitTimeoutMs"].as_u64());
        let timeout = Duration::from_millis(saved_timeout.unwrap_or(timeout_ms).clamp(1, 45_000));
        let waited = tokio::select! {
            biased;
            _ = signal.cancelled() => Err(error("The parent turn stopped.")),
            result = tokio::time::timeout(timeout, observed) => Ok(result.is_err()),
        };
        listener.dispose().await;
        let timed_out = waited?;

        // The native provider may retry the same call after its receipt was lost. Settle the
        // choice once in the child's own journal before any of those callers can return it.
        signal.throw_if_aborted()?;
        let outcome = child.atomic(|| -> Result<DelegatedWaitOutcome, BoxError> {
            if let Some(outcome) = wait_outcome(child.id(), &child.own_events()) {
                return Ok(outcome);
            }
            let outcome = if timed_out {
                DelegatedWaitOutcome::TimedOut
            } else {
                let (end, _) = delegated_turn_result(&child, prompt_id)
                    .ok_or_else(|| error("The delegated turn result is unavailable."))?;
                DelegatedWaitOutcome::Returned {
                    child_turn_end_seq: end.get(),
                }
            };
            append_plugin_record(
                &child,
                WAIT_OUTCOME,
                json!({"sessionId":child.id().as_ref(),"outcome":outcome}),
            )?;
            Ok(outcome)
        })?;
        let sessions = self
            .inner
            .ctx
            .get::<Sessions>()
            .ok_or_else(|| error("The delegated wait journal is unavailable."))?;
        sessions.flush(&child).await?;

        let terminal = delegated_turn_result(&child, prompt_id);
        match outcome {
            DelegatedWaitOutcome::Returned { child_turn_end_seq } => terminal
                .filter(|(end, _)| end.get() == child_turn_end_seq)
                .map(|(_, result)| result)
                .ok_or_else(|| error("The saved delegated turn result is unavailable.")),
            DelegatedWaitOutcome::TimedOut => {
                // The terminal event could have arrived just before the policy changed. Offer
                // that exact terminal through the same idempotent path as a later live event.
                if let Some((end, _)) = terminal {
                    self.record_delegated_completion(&child, end)?;
                }
                Ok(
                    json!({"status":"started","childThreadId":child.id().as_ref(),"waitTimedOut":true}),
                )
            }
        }
    }

    async fn create_delegation(
        &self,
        input: SessionDelegateTaskParams,
        source: Option<&ModelDelegationRequest>,
    ) -> Result<Value, BoxError> {
        let command = input.command_id.as_str();
        if input.session_id.is_empty()
            || input.target_session_id.is_empty()
            || input.session_id == input.target_session_id
            || input.target_session_id.strip_prefix(THREAD_PREFIX) != Some(command)
            || command.is_empty()
            || command.len() > 112
            || !command
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
            || input.model.trim().is_empty()
            || input.model.len() > 192
            || input.title.trim().is_empty()
            || input.title.chars().count() > 80
            || !matches!(input.executor.as_str(), "claude" | "codex" | "pi" | "kimi")
        {
            return Err(type_error("Invalid delegated task identity or model."));
        }
        let id = SessionId::from(input.target_session_id.as_str());
        let parent_id = SessionId::from(input.session_id.as_str());
        let parent_message_seq = SessionSeq::new(input.parent_message_seq)?;
        let mut request = serde_json::to_value(&input)?;
        if let Some(source) = source {
            request["modelInitiated"] = json!(true);
            request["taskDigest"] = json!(source.task_digest);
            if source.wait_timeout_ms.is_some() {
                request["completionWake"] = json!("settled_only");
            }
        }
        let outcome = json!({"sessionId": id.as_ref()});
        let pending = {
            let state = lock(&self.inner.state);
            if state.shutting_down || state.deleted.contains(&id) || state.deleting.contains(&id) {
                return Err(error("The delegated chat is closing."));
            }
            state.creations.get(&id).cloned()
        };
        if let Some(pending) = pending {
            let target = pending.await?;
            require_same_request(&id, &target.handle.agent.session().own_events(), &request)?;
            return Ok(outcome);
        }
        if let Some(target) = self.live_session(&id) {
            require_same_request(&id, &target.handle.agent.session().own_events(), &request)?;
            return Ok(outcome);
        }
        if let Some(persistence) = self.inner.ctx.get::<SessionPersistenceService>()
            && persistence.stat(&id, None).await?.is_some()
        {
            // A concurrent request can publish the header before flushing the delegation receipt.
            let pending = lock(&self.inner.state).creations.get(&id).cloned();
            if let Some(pending) = pending {
                let target = pending.await?;
                require_same_request(&id, &target.handle.agent.session().own_events(), &request)?;
                return Ok(outcome);
            }
            let handle = persistence.open(&id, SessionAccess::Read, None).await?;
            let read = handle.read(None, None, None).await;
            handle.close().await?;
            require_same_request(&id, &read?.events, &request)?;
            return Ok(outcome);
        }
        let parent = self
            .live_session(&parent_id)
            .ok_or_else(|| error("Open the parent chat first."))?
            .handle
            .agent
            .clone();
        let session = parent.session();
        let events = session.own_events();
        if !events.iter().any(|event| {
            event.seq() == parent_message_seq
                && event.event_type() == "user/message"
                && event.data()["source"]["kind"] == "user"
        }) {
            return Err(error("Choose a started turn in the parent chat."));
        }
        let header = session.header();
        let root = lineage_of(&parent_id, &header, &events)
            .map(|lineage| lineage.root_session_id)
            .or_else(|| {
                session_rpc::fork_origin_of(&parent_id, &events)
                    .map(|origin| origin.root_session_id)
            })
            .unwrap_or_else(|| parent_id.to_string());
        let directory = self
            .inner
            .ctx
            .get::<WorkingDirectoryKey>()
            .ok_or_else(|| error("workingDirectory service is unavailable"))?;
        let (cwd, [dev, ino]) = directory.verify_for_read(session)?;
        if cwd != input.cwd {
            return Err(error(
                "The parent chat folder changed. Open the delegation again.",
            ));
        }
        if let Some(source) = source {
            let approval = self
                .inner
                .ctx
                .get::<Approval>()
                .ok_or_else(|| error("Task approval is unavailable."))?;
            let mut request =
                ApprovalRequest::new(source.parent.clone(), "delegate_task".to_owned());
            request.reason = Some(if source.wait_timeout_ms.is_some() {
                "Start a supervised child chat in the same folder and wait for its report. If the wait times out, return the report to this chat when the task ends."
            } else {
                "Start a supervised child chat in the same folder and return its report to this chat."
            }.to_owned());
            request.details = Some(source.display_task.clone());
            request.display_reason = Some(DisplayReason::new("Allow Codex to delegate this task?"));
            request.signal = Some(source.signal.clone());
            if !matches!(
                approval.request(request).await?,
                ApprovalOutcome::AllowedOnce
            ) {
                return Err(error("Task delegation was declined."));
            }
            source.signal.throw_if_aborted()?;
        }
        let agents = self
            .inner
            .ctx
            .get::<Agents>()
            .ok_or_else(|| error("agents service is unavailable"))?;
        let mut saved =
            json!({"sessionId": id.as_ref(), "rootSessionId": root, "request": request});
        if let Some(source) = source {
            let policy = if source.wait_timeout_ms.is_some() {
                "settled_only"
            } else {
                "always"
            };
            saved["completionWake"] = json!({"policy":policy,"parentContextSeq":native_context(&events).map(|(seq, _)| seq)});
            if let Some(timeout_ms) = source.wait_timeout_ms {
                saved["completionWake"]["waitTimeoutMs"] = json!(timeout_ms.clamp(1, 45_000));
            }
        }
        let title = json!({"sessionId": id.as_ref(), "kind": SessionChatTitleKind::Manual, "title": input.title});
        let options = CreateAgentOptions {
            session_id: Some(id.clone()),
            meta: Some(AgentSessionMeta {
                cwd: Some(cwd.clone()),
                parent_session: Some(parent_id.clone()),
                ..Default::default()
            }),
            signal: source.map(|source| source.signal.clone()),
            agent_options: Some(AgentOptions {
                provider: Some(Live::Value(input.executor)),
                model: Some(Live::Value(input.model)),
                ..Default::default()
            }),
            setup: Some(Arc::new(move |_ctx, agent| {
                let working_directory =
                    json!({"cwd": cwd, "identity": {"path": cwd, "dev": dev, "ino": ino}});
                let saved = saved.clone();
                let title = title.clone();
                Box::pin(async move {
                    let session = agent.session();
                    session.append(WORKING_DIRECTORY_CHANGE, working_directory, None)?;
                    append_plugin_record(session, RECORD, saved)?;
                    append_plugin_record(session, session_rpc::CHAT_TITLE_RECORD, title)?;
                    Ok(None)
                })
            })),
            ..Default::default()
        };
        let creation = {
            let mut state = lock(&self.inner.state);
            if state.shutting_down
                || state.deleted.contains(&id)
                || state.deleting.contains(&id)
                || state.deleting.contains(&parent_id)
                || !state
                    .sessions
                    .get(&parent_id)
                    .is_some_and(|record| Arc::ptr_eq(&record.handle.agent, &parent))
            {
                return Err(error("The parent or delegated chat is closing."));
            }
            if let Some(target) = state.sessions.get(&id).cloned() {
                drop(state);
                require_same_request(&id, &target.handle.agent.session().own_events(), &request)?;
                return Ok(outcome);
            }
            if let Some(pending) = state.creations.get(&id) {
                pending.clone()
            } else {
                let this = self.clone();
                let target_id = id.clone();
                self.reserve_session_creation(&mut state, id.clone(), async move {
                    let handle = agents.create(&this.inner.ctx, options).await?;
                    if let Some(sessions) = this.inner.ctx.get::<Sessions>() {
                        sessions.flush(handle.agent.session()).await?;
                    }
                    let record = Arc::new(SessionRecord {
                        handle,
                        failure: Default::default(),
                        prompt_cancellation: Default::default(),
                    });
                    lock(&this.inner.state)
                        .sessions
                        .insert(target_id, record.clone());
                    Ok(record)
                })
            }
        };
        let target = creation.await?;
        require_same_request(&id, &target.handle.agent.session().own_events(), &request)?;
        Ok(outcome)
    }
}
