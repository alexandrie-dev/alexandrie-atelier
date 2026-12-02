use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use hoh_external_harness::{
    EndReason, FileChange, FileChangeKind, Frame, HarnessAction, HarnessEvent, HarnessFailure,
    HarnessResult, HarnessSession, ItemOutcome, ProcessSpec, PromptParams, RespondParams,
    Supervisor, SupervisorLimits, code, redact::redact,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const QUEUE: usize = 64;
const CANCEL_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(30);
// Pi repeats attachments in stdout events. Leave space for text and metadata in the frame.
const MAX_ENCODED_IMAGES: usize = 6 * 1024 * 1024;

struct Call {
    request: Value,
    reply: oneshot::Sender<HarnessResult<Value>>,
    turn_id: Option<String>,
}

pub(crate) struct PiSession {
    supervisor: Arc<Supervisor>,
    calls: mpsc::Sender<Call>,
    worker: JoinHandle<()>,
}

impl PiSession {
    pub(crate) fn spawn(spec: &ProcessSpec) -> HarnessResult<(Self, mpsc::Receiver<HarnessEvent>)> {
        // Pi's agent_end record combines prompt attachments and tool results in one frame.
        let limits = SupervisorLimits {
            max_frame_bytes: 16 * 1024 * 1024,
            frame_queue: 16,
            ..SupervisorLimits::default()
        };
        let supervisor = Arc::new(Supervisor::spawn(spec, limits, None)?);
        let frames = supervisor
            .take_frames()
            .expect("new process owns its stdout");
        let (calls, receiver) = mpsc::channel(QUEUE);
        let (events, stream) = mpsc::channel(QUEUE);
        let worker = tokio::spawn(run(supervisor.clone(), frames, receiver, events));
        Ok((
            Self {
                supervisor,
                calls,
                worker,
            },
            stream,
        ))
    }

    pub(crate) fn call(&self, request: Value) -> BoxFuture<'static, HarnessResult<Value>> {
        self.request(request, None)
    }

    fn request(
        &self,
        request: Value,
        turn_id: Option<String>,
    ) -> BoxFuture<'static, HarnessResult<Value>> {
        let calls = self.calls.clone();
        let supervisor = self.supervisor.clone();
        Box::pin(async move {
            let (reply, response) = oneshot::channel();
            let result = tokio::time::timeout(crate::TIMEOUT, async {
                calls
                    .send(Call {
                        request,
                        reply,
                        turn_id,
                    })
                    .await
                    .map_err(|_| closed())?;
                response.await.map_err(|_| closed())?
            })
            .await;
            match result {
                Ok(result) => result,
                Err(_) => {
                    supervisor.abandon();
                    Err(HarnessFailure::new(
                        code::TIMEOUT,
                        "Pi did not answer an RPC command.",
                    ))
                }
            }
        })
    }
}

impl Drop for PiSession {
    fn drop(&mut self) {
        self.worker.abort();
        self.supervisor.abandon();
    }
}

impl HarnessSession for PiSession {
    fn prompt(&self, params: PromptParams) -> BoxFuture<'static, HarnessResult<()>> {
        if params
            .images
            .iter()
            .map(|image| image.data.len())
            .sum::<usize>()
            > MAX_ENCODED_IMAGES
        {
            return Box::pin(std::future::ready(Err(HarnessFailure::new(
                code::HARNESS,
                "Pi Agent supports up to about 4.5 MiB of images per message.",
            ))));
        }
        let images: Vec<_> = params
            .images
            .into_iter()
            .map(|image| {
                json!({
                    "type": "image",
                    "mimeType": image.media_type,
                    "data": image.data,
                })
            })
            .collect();
        let call = self.request(
            json!({
                "type": "prompt",
                "message": params.text,
                "images": images,
            }),
            Some(params.turn_id),
        );
        Box::pin(async move { call.await.map(|_| ()) })
    }

    fn interrupt(&self) -> BoxFuture<'static, HarnessResult<()>> {
        let call = self.call(json!({"type":"abort"}));
        Box::pin(async move { call.await.map(|_| ()) })
    }

    fn respond(&self, _params: RespondParams) -> BoxFuture<'static, HarnessResult<()>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::PROTOCOL,
            "Pi has no pending user request.",
        ))))
    }

    fn terminate(&self, grace: Duration) -> BoxFuture<'static, ()> {
        let supervisor = self.supervisor.clone();
        let worker = self.worker.abort_handle();
        Box::pin(async move {
            supervisor.terminate(grace).await;
            worker.abort();
        })
    }

    fn diagnostics(&self) -> String {
        self.supervisor.stderr_tail()
    }
}

fn closed() -> HarnessFailure {
    HarnessFailure::new(code::CLOSED, "The Pi process closed its RPC stream.")
}

async fn run(
    supervisor: Arc<Supervisor>,
    mut frames: mpsc::Receiver<Frame>,
    mut calls: mpsc::Receiver<Call>,
    events: mpsc::Sender<HarnessEvent>,
) {
    let mut next_id = 0_u64;
    let mut pending = HashMap::<String, Call>::new();
    let mut turn: Option<Turn> = None;
    let (reason, failure) = loop {
        let cancel_deadline = turn.as_ref().and_then(|turn| turn.cancel_deadline);
        tokio::select! {
            _ = async {
                match cancel_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(turn) = turn.take() else { continue };
                let error = HarnessFailure::new(
                    code::TIMEOUT,
                    "Pi did not confirm the Stop request. The original message is still in this chat; review the provider session before sending a follow-up. Atelier will not resend it automatically.",
                );
                let _ = events
                    .send(HarnessEvent::TurnFailed {
                        turn_id: turn.id,
                        error: error.clone(),
                    })
                    .await;
                break (EndReason::StreamClosed, error);
            }
            call = calls.recv() => {
                let Some(mut call) = call else { return };
                if let Some(id) = &call.turn_id {
                    if turn.is_some() {
                        let _ = call.reply.send(Err(HarnessFailure::new(
                            code::HARNESS,
                            "Pi is still working on the previous message. This message was not sent; wait for the current turn or stop it, then retry the saved message.",
                        )));
                        continue;
                    }
                    turn = Some(Turn {
                        id: id.clone(),
                        message: 0,
                        error: None,
                        tool_output: HashMap::new(),
                        cancel_deadline: None,
                    });
                }
                next_id += 1;
                let id = next_id.to_string();
                call.request["id"] = json!(id);
                if let Err(error) = supervisor.send(&call.request).await {
                    if let Some(turn_id) = call.turn_id.take() {
                        turn = None;
                        let _ = events.send(HarnessEvent::TurnFailed { turn_id, error: error.clone() }).await;
                    }
                    let _ = call.reply.send(Err(error.clone()));
                    break (EndReason::StreamClosed, error);
                }
                if let Some(turn_id) = &call.turn_id {
                    let _ = events.send(HarnessEvent::TurnStarted { turn_id: turn_id.clone() }).await;
                }
                pending.insert(id, call);
            }
            frame = frames.recv() => {
                let frame = match frame {
                    Some(Frame::Message(frame)) => frame,
                    Some(Frame::Violation(message)) => break (EndReason::ProtocolError, HarnessFailure::new(code::PROTOCOL, message)),
                    Some(Frame::Closed { .. }) | None => break (EndReason::StreamClosed, closed()),
                };
                if frame["type"] == "response" {
                    let call = frame["id"].as_str().and_then(|id| pending.remove(id));
                    let Some(call) = call else {
                        break (EndReason::ProtocolError, HarnessFailure::new(code::PROTOCOL, "Unexpected Pi RPC response ID."));
                    };
                    if frame["command"] != call.request["type"] || !frame["success"].is_boolean() {
                        let error = HarnessFailure::new(code::PROTOCOL, "Invalid Pi RPC response.");
                        let _ = call.reply.send(Err(error.clone()));
                        break (EndReason::ProtocolError, error);
                    }
                    if frame["success"] == true {
                        let data = frame["data"].clone();
                        if call.request["type"] == "abort"
                            && let Some(turn) = &mut turn
                        {
                            turn.cancel_deadline = Some(
                                tokio::time::Instant::now() + CANCEL_CONFIRMATION_TIMEOUT,
                            );
                        }
                        if data["disposition"] == "handled"
                            && let Some(turn_id) = call.turn_id
                        {
                            turn = None;
                            let _ = events.send(HarnessEvent::TurnCompleted { turn_id }).await;
                        }
                        let _ = call.reply.send(Ok(data));
                    } else {
                        let message = frame["error"].as_str().unwrap_or("Pi rejected an RPC command.");
                        let error = HarnessFailure::new(code::HARNESS, redact(message));
                        if let Some(turn_id) = call.turn_id {
                            turn = None;
                            let _ = events.send(HarnessEvent::TurnFailed { turn_id, error: error.clone() }).await;
                        }
                        let _ = call.reply.send(Err(error));
                    }
                } else if frame["type"] == "agent_settled" {
                    if let Some(turn) = turn.take() {
                        let event = if frame["aborted"] == true {
                            HarnessEvent::TurnAborted { turn_id: turn.id }
                        } else if let Some(error) = turn.error {
                            HarnessEvent::TurnFailed { turn_id: turn.id, error }
                        } else {
                            HarnessEvent::TurnCompleted { turn_id: turn.id }
                        };
                        let _ = events.send(event).await;
                    }
                } else if let Some(turn) = &mut turn {
                    turn.accept(&frame, &events).await;
                }
            }
        }
    };
    supervisor.abandon();
    if let Some(turn) = turn.take() {
        let _ = events
            .send(HarnessEvent::TurnFailed {
                turn_id: turn.id,
                error: HarnessFailure::new(
                    code::CLOSED,
                    "Pi's session ended before the outcome of this message was confirmed. The original message and output so far were preserved; review them before sending a follow-up. Atelier will not resend the message automatically.",
                ),
            })
            .await;
    }
    for (_, call) in pending {
        let _ = call.reply.send(Err(failure.clone()));
    }
    let _ = events
        .send(HarnessEvent::SessionEnded {
            reason,
            message: Some(failure.message),
            exit_code: supervisor
                .exit_status()
                .and_then(|exit| exit.code)
                .map(i64::from),
        })
        .await;
}

struct Turn {
    id: String,
    message: u64,
    error: Option<HarnessFailure>,
    tool_output: HashMap<String, String>,
    cancel_deadline: Option<tokio::time::Instant>,
}

impl Turn {
    async fn accept(&mut self, frame: &Value, events: &mpsc::Sender<HarnessEvent>) {
        let message_id = format!("{}:{}", self.id, self.message);
        let message = &frame["message"];
        let event = match frame["type"].as_str() {
            Some("message_update") => {
                let update = &frame["assistantMessageEvent"];
                let Some(text) = update["delta"].as_str().map(str::to_owned) else {
                    return;
                };
                match update["type"].as_str() {
                    Some("text_delta") => HarnessEvent::TextDelta {
                        message_id,
                        text,
                        parent_item_id: None,
                    },
                    Some("thinking_delta") => HarnessEvent::ReasoningDelta {
                        message_id,
                        text,
                        parent_item_id: None,
                    },
                    _ => return,
                }
            }
            Some("message_end") if message["role"] == "assistant" => {
                self.message += 1;
                self.error = (message["stopReason"] == "error").then(|| {
                    HarnessFailure::new(
                        code::HARNESS,
                        redact(
                            message["errorMessage"]
                                .as_str()
                                .unwrap_or("Pi's model request failed."),
                        ),
                    )
                });
                let text = content(message, "text");
                if let Some(text) = content(message, "thinking") {
                    let _ = events
                        .send(HarnessEvent::ReasoningFinal {
                            message_id: message_id.clone(),
                            text,
                            parent_item_id: None,
                        })
                        .await;
                }
                let Some(text) = text else { return };
                HarnessEvent::TextFinal {
                    message_id,
                    text,
                    parent_item_id: None,
                }
            }
            Some("tool_execution_start" | "tool_execution_update" | "tool_execution_end") => {
                let Some(event) = tool_event(frame, &mut self.tool_output) else {
                    return;
                };
                event
            }
            _ => return,
        };
        let _ = events.send(event).await;
    }
}

fn content(value: &Value, kind: &str) -> Option<String> {
    let text: String = value["content"]
        .as_array()?
        .iter()
        .filter(|block| block["type"] == kind)
        .filter_map(|block| block[kind].as_str())
        .collect();
    (!text.is_empty()).then_some(text)
}

fn tool_event(frame: &Value, output: &mut HashMap<String, String>) -> Option<HarnessEvent> {
    let item_id = frame["toolCallId"].as_str()?.to_owned();
    let parent_item_id = frame["parentToolCallId"].as_str().map(str::to_owned);
    Some(match frame["type"].as_str()? {
        "tool_execution_start" => HarnessEvent::ItemStarted {
            item_id,
            action: tool_action(frame["toolName"].as_str()?, &frame["args"]),
            parent_item_id,
        },
        "tool_execution_update" => {
            let snapshot = content(&frame["partialResult"], "text")?;
            let previous = output.entry(item_id.clone()).or_default();
            let delta = if let Some(delta) = snapshot.strip_prefix(previous.as_str()) {
                delta.to_owned()
            } else {
                // Pi updates are snapshots, and may be corrected or truncated. ItemOutput is
                // append-only, so mark the replacement explicitly and keep streaming from it.
                format!("\n[Output revised by Pi]\n{snapshot}")
            };
            if delta.is_empty() {
                return None;
            }
            *previous = snapshot;
            HarnessEvent::ItemOutput {
                item_id,
                text: delta,
                parent_item_id,
            }
        }
        "tool_execution_end" => {
            output.remove(&item_id);
            HarnessEvent::ItemCompleted {
                item_id,
                outcome: if frame["isError"] == true {
                    ItemOutcome::Failed
                } else {
                    ItemOutcome::Completed
                },
                output: content(&frame["result"], "text"),
                exit_code: None,
                parent_item_id,
            }
        }
        _ => return None,
    })
}

fn tool_action(name: &str, args: &Value) -> HarnessAction {
    match name {
        "bash" if args["command"].is_string() => HarnessAction::Command {
            command: args["command"].as_str().unwrap_or_default().to_owned(),
            cwd: None,
        },
        "edit" | "write" if args["path"].is_string() => HarnessAction::FileChange {
            changes: vec![FileChange {
                path: args["path"].as_str().unwrap_or_default().to_owned(),
                kind: FileChangeKind::Update,
                move_path: None,
            }],
        },
        _ => HarnessAction::Tool {
            name: name.to_owned(),
            input: args.clone(),
        },
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn corrected_tool_snapshots_emit_a_visible_replacement_and_continue_from_it() {
        let mut output = HashMap::new();
        let snapshot = |text| {
            json!({
                "type":"tool_execution_update",
                "toolCallId":"tool-1",
                "partialResult":{"content":[{"type":"text","text":text}]}
            })
        };
        let first = tool_event(&snapshot("first snapshot"), &mut output).unwrap();
        let correction = tool_event(&snapshot("corrected"), &mut output).unwrap();
        let continuation = tool_event(&snapshot("corrected tail"), &mut output).unwrap();
        assert!(matches!(first, HarnessEvent::ItemOutput { text, .. } if text == "first snapshot"));
        assert!(matches!(correction, HarnessEvent::ItemOutput { text, .. }
            if text == "\n[Output revised by Pi]\ncorrected"));
        assert!(matches!(continuation, HarnessEvent::ItemOutput { text, .. } if text == " tail"));
    }
}
