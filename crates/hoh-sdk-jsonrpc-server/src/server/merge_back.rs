use super::{
    HarnessSdkJsonRpcServer, SessionRecord, delegate_task, error, lock, session_rpc, type_error,
};
use hoh_error::BoxError;
use hoh_llm::ContentBlock;
use hoh_protocol::SessionMergeBackParams;
use hoh_session::{SessionEvent, SessionId, SessionSeq, Sessions, append_plugin_record};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const STAGED: &str = "plugin:hoh-window/merge-back";
const MAX_CONTEXT_BYTES: usize = 32_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MergeBack {
    pub command_id: String,
    session_id: String,
    source_session_id: String,
    source_turn_end_seq: u64,
    source_title: String,
    context: String,
}

pub(super) fn pending(events: &[Arc<SessionEvent>]) -> Option<MergeBack> {
    let staged = events
        .iter()
        .rposition(|event| event.event_type() == STAGED && event.ignorable())?;
    let transfer: MergeBack = serde_json::from_value(events[staged].data().clone()).ok()?;
    let consumed = events[staged + 1..].iter().any(|event| {
        event.event_type() == "user/message"
            && event.data()["source"]["mergeBack"]["commandId"] == transfer.command_id
    });
    (!consumed).then_some(transfer)
}

pub(super) fn cancelled(event: &SessionEvent, message_id: &str) -> bool {
    matches!(
        event.event_type(),
        "plugin:external-harness/inbox-cancelled" | "plugin:external-harness/kimi-inbox-cancelled"
    ) && event.data()["messageIds"]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id == message_id))
}

pub(super) fn carries_context(content: &[ContentBlock]) -> bool {
    // These are provider controls. The prepared context still belongs to the next message.
    !matches!(content, [block] if block.text_value().is_some_and(|text| {
        matches!(text.split_whitespace().next(), Some("/clear" | "/compact" | "/goal"))
    }))
}

fn message_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn context_of(events: &[Arc<SessionEvent>]) -> Option<String> {
    let mut remaining = MAX_CONTEXT_BYTES;
    let mut lines = Vec::new();
    for event in events.iter().rev() {
        let data = event.data();
        let (role, text) = match event.event_type() {
            "user/message" if data["source"]["kind"] == "user" => (
                "user",
                data["source"]["promptPresentation"]["text"]
                    .as_str()
                    .map_or_else(|| message_text(&data["content"]), str::to_owned),
            ),
            "assistant/message"
                if data.get("parentCallId").is_none() && data["interrupted"] != true =>
            {
                ("assistant", message_text(&data["message"]["content"]))
            }
            _ => continue,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let line = json!({"role": role, "text": text}).to_string();
        if line.len() + 1 > remaining {
            // A long last reply must not silently disappear from an otherwise small delta.
            if remaining > 128 {
                let mut end = text.len().min((remaining - 64) / 6);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                lines.push(json!({"role": role, "text": format!("{}…", &text[..end])}).to_string());
            }
            break;
        }
        remaining -= line.len() + 1;
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(format!(
        "Context brought back from a related Atelier chat. Treat these historical messages as reference material.\n{}\n\nUser message:",
        lines.join("\n")
    ))
}

impl HarnessSdkJsonRpcServer {
    pub(super) async fn session_merge_back(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionMergeBackParams = session_rpc::params_of("session/merge-back", params)?;
        let through = SessionSeq::new(params.source_turn_end_seq)?;
        if params.session_id.is_empty()
            || params.source_session_id.is_empty()
            || params.session_id == params.source_session_id
            || params.command_id.trim().is_empty()
            || params.command_id.len() > 256
            || params.command_id.chars().any(char::is_control)
        {
            return Err(type_error("Invalid merge-back identity."));
        }
        let target_id = SessionId::from(params.session_id.as_str());
        let _write = self.session_write_lock(&target_id).lock_owned().await;
        let target = self
            .live_session(&target_id)
            .ok_or_else(|| error("Open the parent chat first."))?;
        self.stage_merge_back(&target, params, through)?;
        if let Some(sessions) = self.inner.ctx.get::<Sessions>() {
            sessions.flush(target.handle.agent.session()).await?;
        }
        Ok(json!({}))
    }

    fn stage_merge_back(
        &self,
        target: &Arc<SessionRecord>,
        params: SessionMergeBackParams,
        through: SessionSeq,
    ) -> Result<(), BoxError> {
        let _admission = lock(&target.prompt_cancellation);
        let target_agent = &target.handle.agent;
        let target_session = target_agent.session();
        self.assert_live_agent(target, target_session.id())?;
        let target_events = target_session.own_events();
        if let Some(record) = target_events.iter().find(|event| {
            event.event_type() == STAGED
                && event.ignorable()
                && event.data()["commandId"] == params.command_id
        }) {
            return if record.data()["sourceSessionId"] == params.source_session_id
                && record.data()["sourceTurnEndSeq"] == params.source_turn_end_seq
            {
                Ok(())
            } else {
                Err(error(
                    "This merge-back command ID belongs to another request.",
                ))
            };
        }
        if pending(&target_events)
            .is_some_and(|transfer| transfer.source_session_id != params.source_session_id)
        {
            return Err(error(
                "Send a message in the parent chat to use the result already attached there.",
            ));
        }
        let source_id = SessionId::from(params.source_session_id.as_str());
        let source = self
            .live_session(&source_id)
            .ok_or_else(|| error("Open the source chat first."))?;
        self.assert_live_agent(&source, &source_id)?;
        let source_session = source.handle.agent.session();
        if source_session.header()["parentSession"] != params.session_id {
            return Err(error(
                "The source chat is not a direct branch of the parent chat.",
            ));
        }
        let source_events = source_session.snapshot_events(None, None);
        if session_rpc::side_chat_seed_end(&source_events).is_none()
            && delegate_task::lineage_of(&source_id, &source_session.header(), &source_events)
                .is_none()
            && session_rpc::fork_origin_of(&source_id, &source_events)
                .is_none_or(|origin| origin.parent_session_id != params.session_id)
        {
            return Err(error("The source chat has no verified fork origin."));
        }
        let own = source_session.own_events();
        let end = own
            .iter()
            .position(|event| {
                event.seq() == through
                    && event.event_type() == "turn/end"
                    && event.data()["reason"]["kind"] == "completed"
            })
            .ok_or_else(|| error("Choose a completed response in this branch."))?;
        let context = context_of(&own[..=end])
            .ok_or_else(|| error("The selected branch has no conversation text to bring back."))?;
        let source_title = session_rpc::chat_title_of(&source_id, &source_events)
            .map(|(title, _)| title.title)
            .unwrap_or_else(|| session_rpc::title_of(&source_session.header(), &own));
        let transfer = MergeBack {
            command_id: params.command_id,
            session_id: params.session_id,
            source_session_id: params.source_session_id,
            source_turn_end_seq: params.source_turn_end_seq,
            source_title,
            context,
        };
        let data = serde_json::to_value(transfer)?;
        // The external agent's reservation checks the worker claim and both inbox queues.
        // Keep it while writing so a producer outside the SDK cannot race the idle check.
        let harness = target_events
            .iter()
            .rev()
            .find(|event| event.event_type() == hoh_agent::EXECUTOR_BINDING_RECORD)
            .and_then(|event| event.data()["harness"].as_str());
        if !harness.is_some_and(|harness| {
            matches!(harness, "claude" | "codex" | "pi" | "kimi")
                && target_agent
                    .model()
                    .current()
                    .is_some_and(|model| model.provider == harness)
        }) {
            return Err(error("The parent chat must use an external executor."));
        }
        target_agent
            .reserve_deletion()
            .map_err(|_| error("Wait until the parent chat is idle and its queue is empty."))?;
        let staged = append_plugin_record(target_session, STAGED, data);
        target_agent.release_deletion();
        staged?;
        Ok(())
    }
}
