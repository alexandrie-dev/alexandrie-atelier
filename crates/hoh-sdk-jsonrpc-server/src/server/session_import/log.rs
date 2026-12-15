//! Reconstruct completed turns. No event, path, permission, native session id or
//! provider configuration from a transcript may enter the live session as-is.
use super::Transcript;
use hoh_agent::{EXECUTOR_BINDING_RECORD, ExecutorSelection};
use hoh_error::BoxError;
use hoh_llm::{
    AssistantProviderMetadata, ContentBlock, MessageSource, NewAssistantMessage, NewUserMessage,
    create_assistant_message, create_user_message,
};
use hoh_session::{Session, SessionEvent, SessionHeader, SessionId, SessionLogOffset};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Default)]
struct Log(Vec<Arc<SessionEvent>>);

impl Log {
    fn push(&mut self, time: i64, kind: &str, data: Value) {
        let mut event = json!({"seq": self.0.len(), "time": time, "type": kind, "data": data});
        match kind {
            "user/message" | "assistant/message" => event["surfaceOp"] = json!("append"),
            EXECUTOR_BINDING_RECORD => event["ignorable"] = json!(true),
            _ => {}
        }
        self.0.push(Arc::new(SessionEvent::from_value(event)));
    }

    fn finish_turn(&mut self, at: i64, turn: u64, step: u64) {
        self.push(at, "step/end", json!({"turn":turn,"step":step}));
        self.push(
            at,
            "turn/end",
            json!({"turn":turn,"reason":{"kind":"completed"}}),
        );
    }
}

pub(super) fn build(
    id: SessionId,
    transcript: Transcript,
    target: &ExecutorSelection,
) -> Result<(SessionHeader, Session), BoxError> {
    let first = transcript
        .messages
        .first()
        .ok_or("Empty conversation")?
        .time;
    let mut header = SessionHeader::new(id.clone(), first);
    header.is_seeded = true;
    let mut log = Log::default();
    log.push(
        first,
        EXECUTOR_BINDING_RECORD,
        json!({
            "harness":target.executor, "model":target.model, "nativeSessionId":null,
            "importedFrom":transcript.provider
        }),
    );
    log.push(
        first,
        "session/title",
        json!({
            "title":transcript.title, "source":{"kind":"user"}, "messageSeqs":[]
        }),
    );
    let (mut turn, mut step, mut last) = (0, 0, first);
    let mut answered = false;
    for message in transcript.messages {
        let at = message.time;
        if message.user || turn == 0 {
            if turn != 0 {
                log.finish_turn(last, turn, step);
            }
            turn += 1;
            step = 1;
            log.push(at, "turn/start", json!({"turn":turn}));
            log.push(at, "step/start", json!({"turn":turn,"step":step}));
        } else if answered {
            log.push(last, "step/end", json!({"turn":turn,"step":step}));
            step += 1;
            log.push(at, "step/start", json!({"turn":turn,"step":step}));
        }
        let content = vec![ContentBlock::text(message.text)];
        if message.user {
            let mut source = MessageSource::new("user");
            source.data.insert("imported".into(), Value::Bool(true));
            let user = create_user_message(NewUserMessage { content, source });
            log.push(at, "user/message", serde_json::to_value(user)?);
        } else {
            let assistant = create_assistant_message(NewAssistantMessage {
                content,
                source: AssistantProviderMetadata {
                    provider: transcript.provider.to_owned(),
                    model: message.model.unwrap_or_else(|| "unknown".into()),
                    replay_state: None,
                },
            });
            log.push(
                at,
                "assistant/message",
                json!({
                    "turn":turn, "step":step, "stream":[], "message":assistant, "imported":true
                }),
            );
        }
        answered = !message.user;
        last = at;
    }
    log.finish_turn(last, turn, step);
    let cut = SessionLogOffset::new(log.0.len() as u64)?;
    log.push(last, "session/end-seed", json!({"inherited":true}));
    let session = Session::create(id, Some(&log.0), Some(json!(header)), Some(cut), None)?;
    Ok((header, session))
}
