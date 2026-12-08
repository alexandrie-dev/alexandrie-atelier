//! Restore the provider-side tail before the Atelier session is published.

use std::sync::Arc;
use std::time::Duration;

use hoh_error::BoxError;
use hoh_llm::{
    AssistantProviderMetadata, ContentBlock, MessageSource, NewAssistantMessage, NewUserMessage,
    create_assistant_message, create_user_message,
};
use hoh_session::{SessionEvent, SessionSeq};
use serde_json::{Value, json};

use crate::executor::{BINDING_RECORD, Shared};
use crate::redact::redact;
use crate::{NativeSessionId, SharedHistoryMessage, SharedHistoryTurn};

pub(crate) async fn recover(
    shared: &Shared,
    seed: &[Arc<SessionEvent>],
    native: &NativeSessionId,
) -> Vec<Arc<SessionEvent>> {
    let (after_ms, turn) = journal_boundary(seed, native.as_ref());
    let history = shared
        .harness
        .read_shared_history(native.to_string(), after_ms);
    let history = match tokio::time::timeout(Duration::from_secs(8), history).await {
        Ok(Ok(history)) if history.is_empty() => return Vec::new(),
        Ok(Ok(history)) => history,
        Ok(Err(failure)) => {
            shared.ctx.logger().debug(format_args!(
                "could not read the shared transcript for {}: {}",
                shared.name,
                redact(&failure.message)
            ));
            return Vec::new();
        }
        Err(_) => {
            shared.ctx.logger().debug(format_args!(
                "the shared transcript read timed out for {}",
                shared.name
            ));
            return Vec::new();
        }
    };
    let seq = seed.last().map_or(0, |event| u64::from(event.seq()) + 1);
    match transcript_events(&shared.name, seq, turn, history) {
        Ok(events) => events,
        Err(error) => {
            shared.ctx.logger().warn(format_args!(
                "could not build the shared transcript: {error}"
            ));
            Vec::new()
        }
    }
}

/// The latest turn known to have reached this native thread. A refused attempt to write, or
/// other local-only turn, must never advance the boundary past somebody else's native messages.
fn journal_boundary(seed: &[Arc<SessionEvent>], native: &str) -> (i64, u64) {
    let mut time = 0;
    let mut last_turn = 0;
    let mut bound = false;
    let mut known_native_turn = false;
    for event in seed {
        let data = event.data();
        match event.event_type() {
            BINDING_RECORD => {
                let binding = data["nativeSessionId"].as_str();
                if !bound && binding == Some(native) {
                    time = event.time();
                }
                bound = binding == Some(native);
            }
            "turn/start" => {
                last_turn = last_turn.max(data["turn"].as_u64().unwrap_or_default());
                known_native_turn = false;
            }
            "assistant/message" | "plugin:external-harness/steering-ready" if bound => {
                known_native_turn = true;
            }
            "turn/end" if bound && (known_native_turn || data["reason"]["kind"] == "completed") => {
                time = time.max(event.time());
            }
            _ => {}
        }
    }
    (time, last_turn)
}

fn transcript_events(
    provider: &str,
    mut seq: u64,
    last_turn: u64,
    history: Vec<SharedHistoryTurn>,
) -> Result<Vec<Arc<SessionEvent>>, BoxError> {
    let mut events = Vec::new();
    let mut append = |kind: &str, time: i64, data: Value, message: bool| -> Result<(), BoxError> {
        let mut event =
            json!({"type": kind, "seq": SessionSeq::new(seq)?, "time": time, "data": data});
        if message {
            event["surfaceOp"] = json!("append");
        }
        events.push(Arc::new(SessionEvent::from_value(event)));
        seq += 1;
        Ok(())
    };
    for (index, record) in history.into_iter().enumerate() {
        let turn = last_turn + index as u64 + 1;
        let step = json!({"turn": turn, "step": 1});
        append(
            "turn/start",
            record.started_at,
            json!({"turn": turn}),
            false,
        )?;
        append("step/start", record.started_at, step.clone(), false)?;
        for message in record.messages {
            match message {
                SharedHistoryMessage::User(text) => {
                    let message = create_user_message(NewUserMessage {
                        content: vec![ContentBlock::text(redact(&text))],
                        source: MessageSource {
                            kind: "user".into(),
                            data: Default::default(),
                        },
                    });
                    append(
                        "user/message",
                        record.started_at,
                        serde_json::to_value(message)?,
                        true,
                    )?;
                }
                SharedHistoryMessage::Assistant(text) => {
                    let message = create_assistant_message(NewAssistantMessage {
                        content: vec![ContentBlock::text(redact(&text))],
                        source: AssistantProviderMetadata {
                            provider: provider.to_owned(),
                            model: "default".to_owned(),
                            replay_state: None,
                        },
                    });
                    append(
                        "assistant/message",
                        record.completed_at,
                        json!({"turn": turn, "step": 1, "stream": [], "message": message}),
                        true,
                    )?;
                }
            }
        }
        append("step/end", record.completed_at, step, false)?;
        append(
            "turn/end",
            record.completed_at,
            json!({"turn": turn, "reason": {"kind": "completed"}}),
            false,
        )?;
    }
    Ok(events)
}
