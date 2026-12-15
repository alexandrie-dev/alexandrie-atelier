//! Window-facing methods that the SDK protocol lacks: `session/list`, `session/events`,
//! `session/cancel`, plus dispatch of `hoh/*` methods registered by sibling plugins.
use super::{HarnessSdkJsonRpcServer, SessionRecord, delegate_task, lock};
use crate::{
    HohPrivilegedApprover, HohRpcMethods,
    error::{HohMethodNotFound, error, type_error},
};
use hoh_agent::{
    Agent, AgentOptions, AgentSessionMeta, AgentStatus, Agents, CancelOptions, CreateAgentOptions,
    EXECUTOR_BINDING_RECORD, Live,
};
use hoh_error::BoxError;
use hoh_llm::MessageId;
use hoh_protocol::{
    KimiStopGeneration, SessionChatTitle, SessionChatTitleKind, SessionChatTitleSetParams,
    SessionChatTitleSetResult, SessionEventFragment, SessionEventsParams, SessionEventsResult,
    SessionForceStopOutcome, SessionForceStopParams, SessionForceStopResult,
    SessionForkAtTurnParams, SessionForkAtTurnResult, SessionForkForEditParams,
    SessionForkForEditResult, SessionForkOrigin, SessionForkSideChatParams,
    SessionForkSideChatResult, SessionIdResult, SessionListDiagnostic, SessionListParams,
    SessionListResult, SessionQueueEditParams, SessionQueueEditResult, SessionQueueResumeParams,
    SessionQueueResumeResult, SessionRecoveryCandidate, SessionRecoveryRestoreParams,
    SessionRecoveryRestoreResult, SessionSideChat, SessionSummary, SessionTrashEntry,
    SessionTrashListResult, SessionTrashRestoreParams, SessionWaitParams, StopGeneration,
};
use hoh_session::{
    AgentCancelCause, MAX_SAFE_INTEGER, SessionEvent, SessionId, SessionLogOffset, SessionSeq,
    Sessions, append_plugin_record, build_fork_seed,
};
use hoh_session_persistence::{
    SessionAccess, SessionAlreadyOwnedError, SessionPersistenceNotFoundError,
    SessionPersistenceService,
};
use hoh_working_directory::{WORKING_DIRECTORY_CHANGE, WorkingDirectoryKey};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

static SESSION_LIST_GENERATION: AtomicU64 = AtomicU64::new(0);
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_EVENTS_PER_PAGE: u32 = 1000;
// Leave most of the transport's 4 MiB output budget available to JSON-RPC
// framing and concurrent control frames.
pub(super) const MAX_SESSION_EVENTS_PAGE_BYTES: usize = 1024 * 1024;
const DEFAULT_EMPLOYEE_ID: &str = "default";
pub(super) const TITLE_CHARS: usize = 80;
const SIDE_CHAT_RECORD: &str = "plugin:hoh-window/side-chat";
pub(super) const CHAT_TITLE_RECORD: &str = "plugin:hoh-window/chat-title";

pub(super) fn params_of<T: serde::de::DeserializeOwned>(
    method: &str,
    params: Value,
) -> Result<T, BoxError> {
    serde_json::from_value(params).map_err(|e| type_error(format!("{method}: {e}")))
}

fn is_subagent(header: &Value) -> bool {
    header["origin"] == "subagent"
}

fn bounded_session_events_page(
    candidates: &[Arc<SessionEvent>],
    limit: usize,
    tail: bool,
    after: i64,
    fragment_offset: Option<usize>,
) -> Result<SessionEventsResult, BoxError> {
    let mut events = Vec::new();
    let mut event_bytes = 0;
    let mut fragment = None;
    let mut iter = candidates.iter();
    let offset = fragment_offset.unwrap_or_default();
    if offset > 0
        && !candidates
            .first()
            .is_some_and(|e| e.seq().get() as i64 - 1 == after)
    {
        return Err(type_error("The requested history event is unavailable."));
    }
    while events.len() < limit {
        let Some(event) = (if tail { iter.next_back() } else { iter.next() }) else {
            break;
        };
        let encoded = serde_json::to_string(event)?;
        let added = encoded.len() + usize::from(!events.is_empty());
        if event_bytes + added > MAX_SESSION_EVENTS_PAGE_BYTES {
            if events.is_empty() {
                let Some(offset) = fragment_offset else {
                    return Err(error(
                        "A single session event exceeds the history page limit. Use fragmentOffset to read it in parts.",
                    ));
                };
                if offset >= encoded.len() || !encoded.is_char_boundary(offset) {
                    return Err(type_error("Invalid history fragment offset."));
                }
                // Serialized JSON contains no raw control characters. Embedding it
                // as a string can at most double the size (quotes and backslashes).
                let end = encoded.floor_char_boundary(
                    (offset + MAX_SESSION_EVENTS_PAGE_BYTES / 2 - 1024).min(encoded.len()),
                );
                fragment = Some(SessionEventFragment {
                    seq: event.seq().get(),
                    offset,
                    total_bytes: encoded.len(),
                    sha256: (offset == 0).then(|| SessionEventFragment::checksum(&encoded)),
                    text: encoded[offset..end].to_owned(),
                });
            }
            break;
        }
        if offset != 0 {
            return Err(type_error("The requested history event has changed."));
        }
        events.push(hoh_protocol::SessionEvent::deserialize(event.as_value())?);
        event_bytes += added;
    }
    if tail {
        events.reverse();
    }
    let delivered = events.len() + usize::from(fragment.is_some());
    Ok(SessionEventsResult {
        next_seq: events.last().map_or(after, |event| event.seq as i64),
        events,
        fragment,
        has_more: (!tail).then_some(delivered < candidates.len()),
    })
}

/// Title for the session list: the logged title, else a header title, else the first
/// human message, so a session that never got a generated title is still recognisable.
pub(super) fn title_of(header: &Value, events: &[Arc<SessionEvent>]) -> String {
    // Latest `session/title` event (owner: hoh-session-title; read here without its crate).
    if let Some(title) = events
        .iter()
        .rev()
        .find(|e| e.event_type() == "session/title")
        .and_then(|e| e.data()["title"].as_str())
    {
        return title.to_owned();
    }
    if let Some(title) = header["title"].as_str() {
        return title.to_owned();
    }
    events
        .iter()
        .filter(|e| e.event_type() == "user/message" && e.data()["source"]["kind"] == "user")
        .find_map(|e| {
            let text = e.data()["content"]
                .as_array()?
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
            Some(line.chars().take(TITLE_CHARS).collect::<String>())
        })
        .unwrap_or_default()
}

pub(super) fn side_chat_seed_end(events: &[Arc<SessionEvent>]) -> Option<usize> {
    let cut = events.iter().rposition(|event| {
        event.event_type() == "session/end-seed" && event.data()["inherited"] == true
    })?;
    events[cut + 1..]
        .iter()
        .any(|event| event.event_type() == SIDE_CHAT_RECORD && event.ignorable())
        .then_some(cut)
}

const FORK_ORIGIN_RECORD: &str = "plugin:hoh-window/fork-origin";

pub(super) fn fork_origin_of(
    id: &SessionId,
    events: &[Arc<SessionEvent>],
) -> Option<SessionForkOrigin> {
    events
        .iter()
        .rev()
        .take_while(|event| {
            event.event_type() != "session/end-seed" || event.data()["inherited"] != true
        })
        .find(|event| {
            event.event_type() == FORK_ORIGIN_RECORD
                && event.ignorable()
                && event.data()["sessionId"] == id.as_ref()
        })
        .and_then(|event| serde_json::from_value(event.data()["origin"].clone()).ok())
}

pub(super) fn chat_title_of(
    id: &SessionId,
    events: &[Arc<SessionEvent>],
) -> Option<(SessionChatTitle, u64)> {
    events
        .iter()
        .rev()
        .take_while(|event| {
            !(event.event_type() == "session/end-seed" && event.data()["inherited"] == true)
        })
        .filter(|event| event.event_type() == CHAT_TITLE_RECORD && event.ignorable())
        .filter(|event| {
            event
                .data()
                .get("sessionId")
                .is_none_or(|owner| owner.as_str() == Some(id.as_ref()))
        })
        .find_map(|event| {
            serde_json::from_value(event.data().clone())
                .ok()
                .map(|title| (title, event.seq().get()))
        })
}

pub(super) fn summary_of(
    id: &SessionId,
    header: &Value,
    journal: Option<&[Arc<SessionEvent>]>,
) -> SessionSummary {
    let events = journal.unwrap_or_default();
    let updated_at = events
        .iter()
        .rev()
        .find(|event| {
            !matches!(
                event.event_type(),
                CHAT_TITLE_RECORD | "plugin:external-harness/title-route"
            )
        })
        .map(|event| event.time())
        .or_else(|| header["createdAt"].as_i64())
        .unwrap_or_default();
    let side_parent = header["parentSession"].as_str();
    let (title, side_chat) =
        if let Some((parent, cut)) = side_parent.zip(side_chat_seed_end(events)) {
            let title = title_of(&Value::Null, &events[cut + 1..]);
            let title = if title.is_empty() {
                "Side chat".to_owned()
            } else {
                title
            };
            (
                title,
                Some(SessionSideChat {
                    parent_session_id: parent.to_owned(),
                    seed_end_seq: u64::from(events[cut].seq()),
                }),
            )
        } else {
            (title_of(header, events), None)
        };
    let (chat_title, chat_title_seq) = chat_title_of(id, events).unzip();
    SessionSummary {
        id: id.to_string(),
        title: chat_title
            .as_ref()
            .map_or(title, |saved| saved.title.clone()),
        employee_id: header["employeeId"]
            .as_str()
            .unwrap_or(DEFAULT_EMPLOYEE_ID)
            .to_owned(),
        updated_at: u64::try_from(updated_at).unwrap_or_default(),
        created_at: header["createdAt"]
            .as_i64()
            .and_then(|value| u64::try_from(value).ok()),
        side_chat,
        fork_origin: fork_origin_of(id, events)
            .filter(|origin| side_parent == Some(origin.parent_session_id.as_str())),
        delegation: delegate_task::lineage_of(id, header, events),
        chat_title,
        chat_title_seq,
        chat_title_read: journal.is_some().then_some(true),
    }
}

fn edit_boundary<'a>(
    events: &'a [Arc<SessionEvent>],
    message_id: &str,
) -> Result<(&'a SessionEvent, Vec<Value>), BoxError> {
    let user_message = |event: &Arc<SessionEvent>| {
        event.event_type() == "user/message" && event.data()["source"]["kind"] == "user"
    };
    let index = events
        .iter()
        .position(|event| user_message(event) && event.data()["id"] == message_id)
        .ok_or_else(|| error("This message is no longer available to edit."))?;
    let start = events[..index]
        .iter()
        .rposition(|event| matches!(event.event_type(), "turn/start" | "turn/end"))
        .filter(|start| {
            events[*start].event_type() == "turn/start"
                && !events[*start + 1..index].iter().any(user_message)
        })
        .ok_or_else(|| error("This message does not start a turn."))?;
    let prefix = start
        .checked_sub(1)
        .and_then(|index| events.get(index))
        .ok_or_else(|| error("The history before this message is unavailable."))?;
    let attachments = events[index].data()["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| matches!(block["type"].as_str(), Some("image" | "file")))
        .cloned()
        .collect();
    Ok((prefix, attachments))
}

enum ForkBoundary {
    Edit(String),
    SideChat { include_active_prompt: bool },
    CompletedTurn { seq: SessionSeq, title: String },
}

fn side_chat_boundary(
    events: &[Arc<SessionEvent>],
    include_active_prompt: bool,
) -> Option<&SessionEvent> {
    let completed = events
        .iter()
        .rposition(|event| event.event_type() == "turn/end");
    let after_completed = completed.map_or(0, |index| index + 1);
    let active_start = events[after_completed..]
        .iter()
        .position(|event| event.event_type() == "turn/start")
        .map(|index| index + after_completed);
    // Include the prompt that reached the worker even during the first turn. Model output
    // and tools for the open turn still belong to the parent.
    let active_prompt = active_start
        .filter(|_| include_active_prompt)
        .and_then(|start| {
            events[start + 1..]
                .iter()
                .take_while(|event| {
                    !matches!(event.event_type(), "assistant/message" | "tool/call")
                })
                .find(|event| {
                    event.event_type() == "user/message" && event.data()["source"]["kind"] == "user"
                })
        });
    let before_first_turn = active_start.and_then(|index| index.checked_sub(1));
    active_prompt
        .or_else(|| {
            completed
                .or(before_first_turn)
                .and_then(|index| events.get(index))
        })
        .map(Arc::as_ref)
}

impl HarnessSdkJsonRpcServer {
    pub(super) fn live_session(&self, id: &SessionId) -> Option<Arc<SessionRecord>> {
        lock(&self.inner.state).sessions.get(id).cloned()
    }

    fn live_agent(&self, id: &SessionId) -> Option<Arc<dyn Agent>> {
        let record = self.live_session(id)?;
        Some(record.handle.agent.clone())
    }

    pub(super) async fn session_chat_title_set(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionChatTitleSetParams = params_of("session/chat-title/set", params)?;
        if params.session_id.is_empty() || params.chat_title.title.trim().is_empty() {
            return Err(type_error("Invalid chat title."));
        }
        let id = SessionId::from(params.session_id.as_str());
        let write = self.session_write_lock(&id).lock_owned().await;
        let record = {
            let state = lock(&self.inner.state);
            if state.shutting_down || state.deleting.contains(&id) || state.deleted.contains(&id) {
                return Err(error("This chat is unavailable for renaming."));
            }
            state.sessions.get(&id).cloned()
        };
        let result = if let Some(record) = record {
            self.assert_live_agent(&record, &id)?;
            let session = record.handle.agent.session();
            let result = self.commit_chat_title(
                &id,
                &params,
                &session.snapshot_events(None, None),
                |data| Ok(append_plugin_record(session, CHAT_TITLE_RECORD, data)?.get()),
            )?;
            if result.applied
                && let Some(sessions) = self.inner.ctx.get::<Sessions>()
            {
                sessions.flush(session).await?;
            }
            result
        } else if params.chat_title.kind == SessionChatTitleKind::Manual {
            let server = self.clone();
            tokio::spawn(async move {
                let _write = write;
                server.set_stored_chat_title(&id, &params).await
            })
            .await??
        } else {
            return Err(error(format!("unknown SDK session: {id}")));
        };
        Ok(serde_json::to_value(result)?)
    }

    fn commit_chat_title(
        &self,
        id: &SessionId,
        params: &SessionChatTitleSetParams,
        events: &[Arc<SessionEvent>],
        append: impl FnOnce(Value) -> Result<u64, BoxError>,
    ) -> Result<SessionChatTitleSetResult, BoxError> {
        let regeneration = params.cancellation_id.is_some()
            && params.chat_title.kind == SessionChatTitleKind::Manual;
        let commit = || -> Result<_, BoxError> {
            let previous = chat_title_of(id, events);
            Ok(match previous {
                Some((title, seq)) if title == params.chat_title => (true, title, seq),
                Some((title, seq)) if regeneration && Some(seq) != params.expected_seq => {
                    (false, title, seq)
                }
                None if regeneration && params.expected_seq.is_some() => {
                    return Err(error("The chat title changed."));
                }
                Some((title, seq))
                    if params.chat_title.kind != SessionChatTitleKind::Manual
                        && (title.kind != SessionChatTitleKind::Pending
                            || params.chat_title.kind == SessionChatTitleKind::Pending) =>
                {
                    (false, title, seq)
                }
                _ => {
                    let seq = append(json!({
                        "sessionId": id,
                        "kind": params.chat_title.kind,
                        "title": params.chat_title.title,
                    }))?;
                    (true, params.chat_title.clone(), seq)
                }
            })
        };
        let (applied, chat_title, seq) = match &params.cancellation_id {
            Some(id) => self
                .inner
                .ctx
                .get::<HohRpcMethods>()
                .ok_or_else(|| error("The title request registry is unavailable."))?
                .commit_title(id, commit)?,
            None => commit()?,
        };
        Ok(SessionChatTitleSetResult {
            applied,
            chat_title,
            seq,
        })
    }

    async fn set_stored_chat_title(
        &self,
        id: &SessionId,
        params: &SessionChatTitleSetParams,
    ) -> Result<SessionChatTitleSetResult, BoxError> {
        let storage = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        let handle = storage
            .open(id, SessionAccess::Write, None)
            .await
            .map_err(|failure| {
                if failure.is::<SessionAlreadyOwnedError>() {
                    Box::new(crate::error::SessionWriteLeaseUnavailable)
                } else {
                    failure
                }
            })?;
        let update = async {
            if handle.header().origin.as_deref() == Some("subagent") {
                return Err(error("This chat is unavailable for renaming."));
            }
            let events = handle.read(None, None, None).await?.events;
            let mut event = None;
            let result = self.commit_chat_title(id, params, &events, |data| {
                let seq = SessionSeq::new(events.len() as u64)?;
                let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                event = Some(Arc::new(SessionEvent::from_value(json!({
                    "type": CHAT_TITLE_RECORD, "seq": seq, "time": time, "data": data, "ignorable": true,
                }))));
                Ok(seq.get())
            })?;
            if let Some(event) = event {
                handle.append(&[event], None).await?;
                handle.flush(None).await?;
            }
            Ok(result)
        }.await;
        let closed = handle.close().await;
        let result = update?;
        closed?;
        Ok(result)
    }

    pub(super) async fn session_fork_for_edit(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionForkForEditParams = params_of("session/fork-for-edit", params)?;
        let (session_id, _, attachments) = self
            .fork_session(
                params.session_id,
                params.target_session_id,
                ForkBoundary::Edit(params.message_id),
            )
            .await?;
        Ok(serde_json::to_value(SessionForkForEditResult {
            session_id,
            attachments,
        })?)
    }

    pub(super) async fn session_fork_side_chat(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionForkSideChatParams = params_of("session/fork-side-chat", params)?;
        let (session_id, seed_end_seq, _) = self
            .fork_session(
                params.session_id,
                params.target_session_id,
                ForkBoundary::SideChat {
                    include_active_prompt: params.include_active_prompt.unwrap_or_default(),
                },
            )
            .await?;
        Ok(serde_json::to_value(SessionForkSideChatResult {
            session_id,
            seed_end_seq,
        })?)
    }

    pub(super) async fn session_fork_at_turn(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionForkAtTurnParams = params_of("session/fork-at-turn", params)?;
        let seq = SessionSeq::new(params.turn_end_seq)?;
        let title = params.title.trim();
        if title.is_empty()
            || params.target_session_id.is_empty()
            || params.session_id == params.target_session_id
        {
            return Err(type_error(
                "A response fork requires a title and a distinct target session id.",
            ));
        }
        let fork = self
            .fork_session(
                params.session_id.clone(),
                params.target_session_id.clone(),
                ForkBoundary::CompletedTurn {
                    seq,
                    title: title.to_owned(),
                },
            )
            .await;
        if let Err(failure) = fork {
            let id = SessionId::from(params.target_session_id.as_str());
            let pending = lock(&self.inner.state).creations.get(&id).cloned();
            if let Some(pending) = pending {
                let _ = pending.await;
            }
            let unavailable = {
                let state = lock(&self.inner.state);
                state.shutting_down || state.deleted.contains(&id) || state.deleting.contains(&id)
            };
            if unavailable {
                return Err(failure);
            }
            let inventory = self
                .session_inventory(SessionListParams {
                    session_id: Some(params.target_session_id.clone()),
                    employee_id: None,
                    headers_only: None,
                })
                .await;
            if !inventory.is_ok_and(|inventory| {
                inventory.sessions.into_iter().any(|session| {
                    session.id == params.target_session_id
                        && session.fork_origin.is_some_and(|origin| {
                            origin.parent_session_id == params.session_id
                                && origin.source_turn_end_seq == params.turn_end_seq
                        })
                })
            }) {
                return Err(failure);
            }
        }
        Ok(serde_json::to_value(SessionForkAtTurnResult {
            session_id: params.target_session_id,
            seed_end_seq: seq.get() + 1,
        })?)
    }

    async fn fork_session(
        &self,
        source_id: String,
        target_id: String,
        boundary: ForkBoundary,
    ) -> Result<(String, u64, Vec<Value>), BoxError> {
        let source_id = SessionId::from(source_id);
        let id = SessionId::from(target_id);
        if id.as_ref().is_empty() || id == source_id {
            return Err(type_error("A fork requires a distinct target session id."));
        }
        let source = self
            .live_agent(&source_id)
            .ok_or_else(|| error("Open the source chat before branching."))?;
        let side_chat = matches!(boundary, ForkBoundary::SideChat { .. });
        if matches!(&boundary, ForkBoundary::Edit(_)) && source.status() != AgentStatus::Idle {
            return Err(error("Stop the current turn before editing a message."));
        }
        let session = source.session();
        let source_header = session.header();
        let events = session.snapshot_events(None, None);
        if (side_chat || matches!(&boundary, ForkBoundary::CompletedTurn { .. }))
            && (is_subagent(&source_header) || side_chat_seed_end(&events).is_some())
        {
            return Err(error(if side_chat {
                "Side chats must start from a top-level conversation."
            } else {
                "Fork a response from a main conversation."
            }));
        }
        let selection = source
            .model()
            .current()
            .filter(|selection| {
                matches!(
                    selection.provider.as_str(),
                    "claude" | "codex" | "pi" | "kimi"
                )
            })
            .ok_or_else(|| error("Branching requires a Claude, Codex, Pi or Kimi conversation."))?;
        let (prefix, attachments, edited_message) = match &boundary {
            ForkBoundary::Edit(message_id) => {
                let (prefix, attachments) = edit_boundary(&events, message_id)?;
                (
                    prefix,
                    attachments,
                    Some(MessageId::from(message_id.as_str())),
                )
            }
            ForkBoundary::SideChat {
                include_active_prompt,
            } => (
                side_chat_boundary(&events, *include_active_prompt)
                    .ok_or_else(|| error("Start the first message before opening a side chat."))?,
                Vec::new(),
                None,
            ),
            ForkBoundary::CompletedTurn { seq, .. } => (
                events
                    .iter()
                    .find(|event| {
                        event.seq() == *seq
                            && event.event_type() == "turn/end"
                            && event.data()["reason"]["kind"] == "completed"
                    })
                    .map(Arc::as_ref)
                    .ok_or_else(|| error("The selected completed turn is unavailable."))?,
                Vec::new(),
                None,
            ),
        };
        let inherited_event_count = SessionLogOffset::new(u64::from(prefix.seq()) + 1)?;
        let mut seed = build_fork_seed(&events, prefix.seq())?;
        // Even if creation is interrupted before the new binding is written, this log
        // must never resume a native session belonging to the original conversation.
        for event in &mut seed {
            if event.event_type() == EXECUTOR_BINDING_RECORD {
                let mut value = event.as_value().clone();
                value["data"]["nativeSessionId"] = Value::Null;
                if let Some(data) = value["data"].as_object_mut() {
                    data.remove("replaces");
                }
                *event = Arc::new(SessionEvent::from_value(value));
            }
        }
        if side_chat {
            // Keep the Window relationship with the persisted seed and its existing header.
            seed.push(Arc::new(SessionEvent::from_value(json!({
                "type": SIDE_CHAT_RECORD,
                "seq": SessionLogOffset::new(seed.len() as u64)?,
                "time": prefix.time(),
                "data": {},
                "ignorable": true,
            }))));
        } else if let ForkBoundary::CompletedTurn { title, .. } = boundary {
            let root_session_id = fork_origin_of(&source_id, &events)
                .map(|origin| origin.root_session_id)
                .unwrap_or_else(|| source_id.to_string());
            let origin = SessionForkOrigin {
                parent_session_id: source_id.to_string(),
                root_session_id,
                source_turn_end_seq: prefix.seq().get(),
            };
            seed.push(Arc::new(SessionEvent::from_value(json!({
                "type": FORK_ORIGIN_RECORD,
                "seq": SessionLogOffset::new(seed.len() as u64)?,
                "time": prefix.time(),
                "data": {"sessionId": id.as_ref(), "origin": origin},
                "ignorable": true,
            }))));
            seed.push(Arc::new(SessionEvent::from_value(json!({
                "type": CHAT_TITLE_RECORD,
                "seq": SessionLogOffset::new(seed.len() as u64)?,
                "time": prefix.time(),
                "data": {"sessionId": id.as_ref(), "kind": SessionChatTitleKind::Manual, "title": title},
                "ignorable": true,
            }))));
        }
        let directory = self
            .inner
            .ctx
            .get::<WorkingDirectoryKey>()
            .ok_or_else(|| error("workingDirectory service is unavailable"))?;
        let (cwd, [dev, ino]) = directory.verify_for_read(session)?;
        let agents = self
            .inner
            .ctx
            .get::<Agents>()
            .ok_or_else(|| error("agents service is unavailable"))?;
        let options = CreateAgentOptions {
            session_id: Some(id.clone()),
            meta: Some(AgentSessionMeta {
                cwd: Some(cwd.clone()),
                parent_session: Some(source_id.clone()),
                is_seeded: Some(true),
                ..Default::default()
            }),
            inherited_event_count: Some(inherited_event_count),
            seed: Some(seed),
            agent_options: Some(AgentOptions {
                provider: Some(Live::Value(selection.provider)),
                model: Some(Live::Value(selection.model)),
                ..Default::default()
            }),
            setup: Some(Arc::new(move |_ctx, agent| {
                let data = json!({"cwd": cwd, "identity": {"path": cwd, "dev": dev, "ino": ino}});
                let edited_message = edited_message.clone();
                Box::pin(async move {
                    // Enqueue precedes turn/start, so the copied prefix can still contain
                    // pending source input. An edit replaces one ID. A side chat starts
                    // independently and must not run pending input from the parent.
                    if let Some(message_id) = edited_message {
                        agent.inbox().remove(&message_id)?;
                    } else {
                        agent.inbox().clear()?;
                    }
                    agent
                        .session()
                        .append(WORKING_DIRECTORY_CHANGE, data, None)?;
                    Ok(None)
                })
            })),
            ..Default::default()
        };
        let creation = {
            let mut state = lock(&self.inner.state);
            if state.shutting_down
                || state.deleting.contains(&source_id)
                || !state
                    .sessions
                    .get(&source_id)
                    .is_some_and(|current| Arc::ptr_eq(&current.handle.agent, &source))
            {
                return Err(error("The source chat is closing."));
            }
            if state.sessions.contains_key(&id)
                || state.creations.contains_key(&id)
                || state.deleting.contains(&id)
                || state.deleted.contains(&id)
            {
                return Err(error("The target chat already exists."));
            }
            let this = self.clone();
            let target_id = id.clone();
            self.reserve_session_creation(&mut state, id.clone(), async move {
                let handle = agents.create(&this.inner.ctx, options).await?;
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
        };
        creation.await?;
        Ok((id.to_string(), u64::from(prefix.seq()) + 1, attachments))
    }

    pub(super) async fn session_events(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionEventsParams = params_of("session/events", params)?;
        let after = params.after_seq.unwrap_or(-1);
        if !(1..=MAX_EVENTS_PER_PAGE).contains(&params.limit) || after < -1 {
            return Err(type_error(
                "session/events requires limit 1..1000 and afterSeq >= -1",
            ));
        }
        let tail = params.tail.unwrap_or_default();
        if tail && params.after_seq.is_some() {
            return Err(type_error(
                "session/events tail cannot be combined with afterSeq",
            ));
        }
        if params.fragment_offset.unwrap_or_default() > 0
            && (tail || params.limit != 1 || params.after_seq.is_none())
        {
            return Err(type_error(
                "A fragment continuation requires afterSeq and limit 1.",
            ));
        }
        let id = SessionId::from(params.session_id);
        let limit = params.limit as usize;
        let log = if let Some(agent) = self.live_agent(&id) {
            agent.session().snapshot_events(None, None)
        } else {
            let unknown = || error(format!("unknown SDK session: {id}"));
            let persistence = self
                .inner
                .ctx
                .get::<SessionPersistenceService>()
                .ok_or_else(unknown)?;
            let snapshot = persistence.stat(&id, None).await?.ok_or_else(unknown)?;
            let offset = if tail {
                snapshot
                    .event_count
                    .map(|count| count.saturating_sub(limit as u64))
            } else {
                Some((after.saturating_add(1) as u64).min(MAX_SAFE_INTEGER))
            };
            let handle = persistence.open(&id, SessionAccess::Read, None).await?;
            let read = handle
                // Forward reads one lookahead event so hasMore stays exact even
                // when the count limit, rather than the byte limit, ends a page.
                .read(offset, (!tail).then_some(limit as u64 + 1), None)
                .await;
            let closed = handle.close().await;
            let events = read?.events;
            closed?;
            events.into()
        };
        let start = if tail {
            log.len().saturating_sub(limit)
        } else {
            log.partition_point(|event| {
                i64::try_from(u64::from(event.seq())).is_ok_and(|seq| seq <= after)
            })
        };
        Ok(serde_json::to_value(bounded_session_events_page(
            &log[start..],
            limit,
            tail,
            after,
            params.fragment_offset,
        )?)?)
    }

    pub(super) async fn session_list(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionListParams = params_of("session/list", params)?;
        Ok(serde_json::to_value(self.session_inventory(params).await?)?)
    }

    async fn session_inventory(
        &self,
        params: SessionListParams,
    ) -> Result<SessionListResult, BoxError> {
        let only = params.session_id.as_deref().map(SessionId::from);
        let headers_only = params.headers_only.unwrap_or(false);
        let full_inventory = params.session_id.is_none() && params.employee_id.is_none();
        // Allocate before scanning so a slower older scan cannot arrive with a newer watermark.
        let inventory_generation =
            full_inventory.then(|| SESSION_LIST_GENERATION.fetch_add(1, Ordering::Relaxed) + 1);
        let mut sessions = Vec::new();
        let mut diagnostics = Vec::new();
        let mut inventory_scanned = false;
        let mut seen = HashSet::new();
        if let Some(persistence) = self.inner.ctx.get::<SessionPersistenceService>() {
            let snapshots = match &only {
                Some(id) => persistence.stat(id, None).await?.into_iter().collect(),
                None => {
                    let report = persistence.list_tolerant(None).await?;
                    inventory_scanned = true;
                    for issue in report.issues {
                        let identity = issue
                            .id
                            .as_ref()
                            .map(|id| format!("session {id}"))
                            .unwrap_or_else(|| "session with unknown ID".into());
                        self.inner.ctx.logger().warn(format!(
                            "session/list: {identity} requires attention ({})",
                            issue.state,
                        ));
                        diagnostics.push(SessionListDiagnostic {
                            id: issue.id.map(|id| id.to_string()),
                            state: issue.state,
                            recovery_candidates: Vec::new(),
                        });
                    }
                    report.sessions
                }
            };
            for snapshot in snapshots {
                let header = serde_json::to_value(&snapshot.header)?;
                let id = snapshot.header.id.clone();
                if is_subagent(&header) {
                    continue;
                }
                seen.insert(id.clone());
                if let Some(agent) = self.live_agent(&id) {
                    let events = agent.session().snapshot_events(None, None);
                    sessions.push(summary_of(&id, &header, Some(&events)));
                    continue;
                }
                let cached = lock(&self.inner.stored_summaries)
                    .get(&id)
                    .filter(|(revision, _)| *revision == snapshot.revision)
                    .map(|(_, summary)| summary.clone());
                if let Some(summary) = cached {
                    sessions.push(summary);
                    continue;
                }
                if headers_only {
                    // Header-only inventory keeps the first selectable rows ahead
                    // of cold journal reads. Opening one chat loads its history.
                    sessions.push(summary_of(&id, &header, None));
                    continue;
                }
                let read = async {
                    let handle = persistence.open(&id, SessionAccess::Read, None).await?;
                    let read = handle.read(None, None, None).await;
                    let closed = handle.close().await;
                    closed?;
                    Ok::<_, BoxError>(read?.events)
                }
                .await;
                let summary = match read {
                    Ok(events) => {
                        let summary = summary_of(&id, &header, Some(&events));
                        lock(&self.inner.stored_summaries)
                            .insert(id, (snapshot.revision, summary.clone()));
                        summary
                    }
                    Err(_e) => {
                        self.inner.ctx.logger().warn(format!(
                            "session/list: cannot read session {id} (stored data is preserved)"
                        ));
                        diagnostics.push(SessionListDiagnostic {
                            id: Some(id.to_string()),
                            state: "unreadable-session".into(),
                            recovery_candidates: Vec::new(),
                        });
                        summary_of(&id, &header, None)
                    }
                };
                sessions.push(summary);
            }
        }
        if full_inventory {
            lock(&self.inner.stored_summaries).retain(|id, _| seen.contains(id));
        }
        let live = lock(&self.inner.state)
            .sessions
            .iter()
            .filter(|(id, _)| only.as_ref().is_none_or(|only| *id == only) && !seen.contains(*id))
            .map(|(id, record)| (id.clone(), record.handle.agent.clone()))
            .collect::<Vec<_>>();
        for (id, agent) in live {
            let header = agent.session().header();
            if !is_subagent(&header) {
                let events = agent.session().snapshot_events(None, None);
                sessions.push(summary_of(&id, &header, Some(&events)));
            }
        }
        if let Some(employee_id) = &params.employee_id {
            sessions.retain(|session| &session.employee_id == employee_id);
        }
        sessions.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        diagnostics.truncate(100);
        if let Some(persistence) = self.inner.ctx.get::<SessionPersistenceService>() {
            for diagnostic in &mut diagnostics {
                if diagnostic.state != "duplicate-id" {
                    continue;
                }
                let Some(id) = diagnostic.id.as_deref().map(SessionId::from) else {
                    continue;
                };
                if let Ok(candidates) = persistence.recovery_candidates(&id).await {
                    diagnostic.recovery_candidates = candidates
                        .into_iter()
                        .map(|candidate| SessionRecoveryCandidate {
                            copy_number: candidate.copy_number,
                            version: candidate.version,
                            created_at: candidate.created_at,
                            format_version: candidate.format_version,
                            size_bytes: candidate.size_bytes,
                        })
                        .collect();
                }
            }
        }
        let inventory_complete = full_inventory && inventory_scanned && diagnostics.is_empty();
        Ok(SessionListResult {
            sessions,
            inventory_complete: Some(inventory_complete),
            inventory_generation,
            diagnostics,
        })
    }

    pub(super) async fn session_recovery_restore(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionRecoveryRestoreParams = params_of("session/recovery/restore", params)?;
        if params.session_id.is_empty()
            || params.session_id.len() > 128
            || params.version.len() != 71
        {
            return Err(type_error(
                "session/recovery/restore requires a sessionId and version",
            ));
        }
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        let id = persistence
            .restore_copy(&SessionId::from(params.session_id), &params.version)
            .await
            .map_err(|failure| {
                if failure.is::<SessionAlreadyOwnedError>() {
                    error("This chat copy is being written. Wait for the current operation to finish, then refresh diagnostics.")
                } else if failure.is::<SessionPersistenceNotFoundError>() {
                    error("The selected chat copy is no longer available. Refresh diagnostics and choose again.")
                } else {
                    // Storage errors may include native paths for local logs; never send those to the window.
                    error("Atelier could not finish restoring this copy. The original copies were preserved.")
                }
            })?;
        Ok(serde_json::to_value(SessionRecoveryRestoreResult {
            session_id: id.to_string(),
        })?)
    }

    pub(super) async fn session_trash_list(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let _: hoh_protocol::Empty = params_of("session/trash/list", params)?;
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        let entries = persistence
            .list_trash()
            .await?
            .into_iter()
            .map(|entry| SessionTrashEntry {
                entry_id: entry.entry_id,
                id: entry.header.id.to_string(),
                created_at: u64::try_from(entry.header.created_at).unwrap_or_default(),
            })
            .collect();
        Ok(serde_json::to_value(SessionTrashListResult { entries })?)
    }

    pub(super) async fn session_trash_restore(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionTrashRestoreParams = params_of("session/trash/restore", params)?;
        if params.entry_id.is_empty() || params.entry_id.len() > 256 {
            return Err(type_error("session/trash/restore requires a valid entryId"));
        }
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        let id = persistence.restore_trash(&params.entry_id).await?;
        lock(&self.inner.state).deleted.remove(&id);
        Ok(serde_json::to_value(SessionIdResult {
            session_id: id.to_string(),
        })?)
    }

    pub(super) async fn session_quarantine(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionWaitParams = params_of("session/quarantine", params)?;
        if params.session_id.is_empty() {
            return Err(type_error(
                "session/quarantine requires a non-empty sessionId",
            ));
        }
        let id = SessionId::from(params.session_id);
        let gate = self.session_write_lock(&id);
        let _guard = gate.lock().await;
        if self.live_agent(&id).is_some() {
            return Err(error(
                "CHAT_DELETE_BUSY: Stop this chat before moving its damaged journal to trash.",
            ));
        }
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        persistence.quarantine(&id).await?;
        let mut state = lock(&self.inner.state);
        state.deleted.insert(id.clone());
        state.deleting.remove(&id);
        Ok(json!({}))
    }

    pub(super) async fn session_delete(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionWaitParams = params_of("session/delete", params)?;
        if params.session_id.is_empty() {
            return Err(type_error("session/delete requires a non-empty sessionId"));
        }
        let id = SessionId::from(params.session_id);
        let gate = self.session_write_lock(&id);
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or_else(|| error("Session storage is unavailable"))?;
        let (record, _write) = {
            let mut state = lock(&self.inner.state);
            if state.deleted.contains(&id) {
                return Ok(json!({}));
            }
            let write = gate
                .try_lock()
                .map_err(|_| error("Chat is busy. Wait for the current operation to finish."))?;
            if state.deleting.contains(&id)
                || state.prompt_admissions.contains_key(&id)
                || state
                    .activities
                    .values()
                    .any(|activity| activity.session_id() == &id)
                || state.creations.contains_key(&id)
                || state.scheduled.contains_key(&id)
            {
                return Err(error(
                    "Chat is busy. Wait for the current operation to finish.",
                ));
            }
            if let Some(record) = state.sessions.get(&id) {
                let agent = &record.handle.agent;
                let mut turn_open = false;
                let mut approvals = std::collections::HashSet::new();
                for event in agent.session().snapshot_events(None, None).iter() {
                    match event.event_type() {
                        "turn/start" => turn_open = true,
                        "turn/end" => {
                            turn_open = false;
                            approvals.clear();
                        }
                        "approval/asked" => {
                            if let Some(id) = event.data()["id"].as_str() {
                                approvals.insert(id.to_owned());
                            }
                        }
                        "approval/decided" => {
                            if let Some(id) = event.data()["id"].as_str() {
                                approvals.remove(id);
                            }
                        }
                        _ => {}
                    }
                }
                if agent.status() != AgentStatus::Idle
                    || turn_open
                    || !approvals.is_empty()
                    || !agent.inbox().next_turn().is_empty()
                    || !agent.inbox().next_step().is_empty()
                {
                    return Err(error(
                        "CHAT_DELETE_BUSY: Chat is running or waiting for a response. Stop it before deleting.",
                    ));
                }
                agent.reserve_deletion().map_err(|failure| {
                    if failure.to_string() == "Chat is running or waiting for a response. Stop it before deleting." {
                        error("CHAT_DELETE_BUSY: Chat is running or waiting for a response. Stop it before deleting.")
                    } else { failure }
                })?;
            }
            state.deleting.insert(id.clone());
            (state.sessions.shift_remove(&id), write)
        };
        // Drain buffered user events while the reserved agent is still alive. A failed flush
        // leaves the agent and its writer intact, so a later retry can persist the tail.
        if let Err(failure) = persistence.prepare_delete(&id).await {
            let mut state = lock(&self.inner.state);
            if let Some(record) = record {
                record.handle.agent.release_deletion();
                state.sessions.insert(id.clone(), record);
            }
            state.deleting.remove(&id);
            return Err(failure);
        }
        let result = async {
            if let Some(record) = record {
                record.handle.dispose().await?;
            }
            persistence.trash(&id).await?;
            Ok(json!({}))
        }
        .await;
        {
            let mut state = lock(&self.inner.state);
            state.deleting.remove(&id);
            if result.is_ok() {
                state.deleted.insert(id);
            }
        }
        result
    }

    pub(super) async fn cancel_queued_message(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: hoh_protocol::QueuedMessageCancelParams =
            params_of("hoh/queued-message/cancel", params)?;
        if params.session_id.trim().is_empty()
            || params.message_id.trim().is_empty()
            || params.message_id.len() > 128
            || params.message_id.chars().any(char::is_control)
        {
            return Err(type_error("Invalid queued message identity."));
        }
        let id = SessionId::from(params.session_id.as_str());
        let record = self
            .live_session(&id)
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        self.assert_live_agent(&record, &id)?;
        let agent = &record.handle.agent;
        let native_id = MessageId::from(params.message_id.as_str());
        let cancelled = {
            let _admission = lock(&record.prompt_cancellation);
            match agent.remove_queued_prompt(&native_id)? {
                Some(cancelled) => cancelled,
                None => {
                    let events = agent.session().own_events();
                    let harness = events.iter().rev()
                        .find(|event| event.event_type() == "plugin:external-harness/session")
                        .and_then(|event| event.data()["harness"].as_str())
                        .ok_or_else(|| error("Addressed queued-message cancellation requires an external agent session."))?;
                    let cancelled = agent.inbox().remove(&native_id)?;
                    if cancelled {
                        let event_type = if harness == "kimi" {
                            "plugin:external-harness/kimi-inbox-cancelled"
                        } else {
                            "plugin:external-harness/inbox-cancelled"
                        };
                        append_plugin_record(
                            agent.session(),
                            event_type,
                            json!({"messageIds": [params.message_id]}),
                        )?;
                    }
                    cancelled
                }
            }
        };
        if cancelled
            || agent
                .session()
                .own_events()
                .iter()
                .any(|event| super::merge_back::cancelled(event, native_id.as_ref()))
        {
            self.flush_queue_change(&record).await?;
        }
        Ok(serde_json::to_value(
            hoh_protocol::QueuedMessageCancelResult { cancelled },
        )?)
    }

    pub(super) async fn session_cancel(&self, mut params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let stop = KimiStopGeneration::from_params(&params).map_err(type_error)?;
        let hoh_stop = StopGeneration::from_params(&params).map_err(type_error)?;
        if let Some(object) = params.as_object_mut() {
            object.remove(KimiStopGeneration::FIELD);
            object.remove(StopGeneration::FIELD);
        }
        let params: SessionWaitParams = params_of("session/cancel", params)?;
        let id = SessionId::from(params.session_id);
        let record = self
            .live_session(&id)
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        let agent = &record.handle.agent;
        (|| -> Result<(), BoxError> {
            let mut cancellation = lock(&record.prompt_cancellation);
            let matches_active_run = hoh_stop
                .as_ref()
                .is_some_and(|stop| cancellation.stop_targets_active_run(stop));
            if hoh_stop.as_ref().is_some_and(|stop| {
                cancellation.stop_source.as_deref() == Some(&stop.source)
                    && stop.generation <= cancellation.stop_generation
            }) || stop.as_ref().is_some_and(|stop| {
                cancellation
                    .stops
                    .get(&stop.source)
                    .is_some_and(|latest| stop.generation <= *latest)
            }) {
                return Ok(());
            }
            // Advance the admission fence even when a newer run owns the active turn.
            let handled = match hoh_stop.as_ref().and_then(|stop| {
                cancellation
                    .message_for_run(stop)
                    .map(|id| (id, stop.hold_queue))
            }) {
                Some((id, true)) => agent.interrupt_and_hold_queue(&id)?,
                Some((id, false)) => {
                    agent.cancel_prompt(&id, AgentCancelCause::User, CancelOptions::default())?
                }
                None => false,
            };
            if !handled && (hoh_stop.is_none() || matches_active_run) {
                agent.cancel(AgentCancelCause::User, CancelOptions::default())?;
            }
            cancellation.generation += 1;
            if let Some(stop) = hoh_stop {
                cancellation.stop_source = Some(stop.source);
                cancellation.stop_generation = stop.generation;
                if matches_active_run {
                    cancellation.active_run_id = None;
                    cancellation.active_message_run_id = None;
                }
            }
            if let Some(stop) = stop {
                cancellation.stops.insert(stop.source, stop.generation);
            }
            Ok(())
        })()?;
        self.flush_queue_change(&record).await?;
        Ok(json!({}))
    }

    pub(super) fn session_queue_resume(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionQueueResumeParams = params_of("session/queue/resume", params)?;
        if params.session_id.trim().is_empty()
            || params.message_id.as_ref().is_some_and(|id| {
                id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            })
        {
            return Err(type_error("Invalid queued message identity."));
        }
        let id = SessionId::from(params.session_id);
        let record = self
            .live_session(&id)
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        self.assert_live_agent(&record, &id)?;
        let _admission = lock(&record.prompt_cancellation);
        let message = params.message_id.as_deref().map(MessageId::from);
        let resumed = record
            .handle
            .agent
            .resume_prompt_queue(message.as_ref(), true)?;
        Ok(serde_json::to_value(SessionQueueResumeResult { resumed })?)
    }

    pub(super) async fn session_queue_steer(&self, params: Value) -> Result<Value, BoxError> {
        let params: hoh_protocol::SessionQueueSteerParams =
            params_of("session/queue/steer", params)?;
        self.assert_initialized()?;
        if params.session_id.trim().is_empty()
            || params.message_id == params.target_message_id
            || [
                &params.message_id,
                &params.target_message_id,
                &params.command_id,
            ]
            .iter()
            .any(|id| id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control))
        {
            return Err(type_error("Invalid queued steer identity."));
        }
        let id = SessionId::from(params.session_id);
        let record = self
            .live_session(&id)
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        self.assert_live_agent(&record, &id)?;
        let steered = record
            .handle
            .agent
            .steer_queued_prompt(
                &MessageId::from(params.message_id),
                &MessageId::from(params.target_message_id),
                &params.command_id,
            )
            .await?;
        Ok(serde_json::to_value(
            hoh_protocol::SessionQueueSteerResult { steered },
        )?)
    }

    pub(super) async fn session_queue_edit(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionQueueEditParams = params_of("session/queue/edit", params)?;
        if params.session_id.trim().is_empty()
            || [&params.message_id, &params.command_id].iter().any(|id| {
                id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            })
            || params.content_blocks.is_empty()
        {
            return Err(type_error("Invalid queued message edit."));
        }
        let id = SessionId::from(params.session_id);
        let record = self
            .live_session(&id)
            .ok_or_else(|| error(format!("unknown SDK session: {id}")))?;
        let agent = &record.handle.agent;
        if !agent.session().own_events().iter().any(|event| {
            matches!(
                event.event_type(),
                "plugin:external-harness/session" | hoh_agent::WINDOW_QUEUE_ADMITTED
            )
        }) {
            return Err(error("Queued editing requires an external agent session."));
        }
        let blocks = params
            .content_blocks
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        let content = super::durable_prompt_content(&self.inner.ctx, blocks).await?;
        let presentation = params
            .prompt_presentation
            .map(serde_json::to_value)
            .transpose()?;
        let content_value = serde_json::to_value(&content)?;
        let fingerprint =
            super::prompt_fingerprint(&content_value, presentation.as_ref(), false, None);
        let message_id = MessageId::from(params.message_id.as_str());
        self.assert_live_agent(&record, &id)?;
        let updated = (|| -> Result<bool, BoxError> {
            let mut cancellation = lock(&record.prompt_cancellation);
            let events = agent.session().own_events();
            let persisted = events.iter().find(|event| {
                event.event_type() == hoh_agent::WINDOW_QUEUE_EDITED
                    && event.ignorable()
                    && event.data()["sessionId"] == id.as_ref()
                    && event.data()["message"]["source"]["queuedEditCommand"] == params.command_id
            });
            let same_edit = if let Some(event) = persisted {
                let accepted = &event.data()["message"];
                Some(
                    accepted["id"] == message_id.as_ref()
                        && accepted["content"] == content_value
                        && accepted["source"].get("promptPresentation") == presentation.as_ref()
                        && accepted["source"]["queuedEditText"] == params.displayed_text,
                )
            } else {
                cancellation.queued_edits.get(&params.command_id).map(
                    |(previous_id, previous_hash, previous_text)| {
                        previous_id == &message_id
                            && *previous_hash == fingerprint
                            && previous_text == &params.displayed_text
                    },
                )
            };
            let waiting = agent
                .inbox()
                .next_turn()
                .into_iter()
                .find(|queued| queued.id == message_id && queued.source.kind == "user");
            if let Some(same_edit) = same_edit {
                if !same_edit {
                    return Err(error("This queued edit ID belongs to another request."));
                }
                return Ok(waiting.is_some_and(|message| {
                    message
                        .source
                        .data
                        .get("queuedEditCommand")
                        .and_then(Value::as_str)
                        == Some(params.command_id.as_str())
                }));
            }
            let Some(mut message) = waiting else {
                return Ok(false);
            };
            // An edit preserves the fresh-context boundary chosen at admission.
            let fresh_context = message.source.data.get("freshContext") == Some(&Value::Bool(true));
            let admitted_fingerprint = super::prompt_fingerprint(
                &content_value,
                presentation.as_ref(),
                fresh_context,
                message.source.data.get(super::MEMORY_SCOPE_FIELD),
            );
            message.content = content;
            message.source.data.remove("promptPresentation");
            if let Some(presentation) = presentation {
                message
                    .source
                    .data
                    .insert("promptPresentation".into(), presentation);
            }
            message
                .source
                .data
                .insert("queuedEditText".into(), json!(params.displayed_text));
            message
                .source
                .data
                .insert("queuedEditCommand".into(), json!(params.command_id));
            let updated = agent.replace_queued_prompt(&message_id, message)?;
            if updated {
                cancellation
                    .admitted_prompts
                    .insert(message_id.clone(), admitted_fingerprint);
                cancellation.queued_edits.insert(
                    params.command_id,
                    (message_id, fingerprint, params.displayed_text),
                );
            }
            Ok(updated)
        })()?;
        if updated {
            self.flush_queue_change(&record).await?;
        }
        Ok(serde_json::to_value(SessionQueueEditResult { updated })?)
    }

    pub(super) async fn session_force_stop(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionForceStopParams = params_of("session/force-stop", params)?;
        if params.session_id.trim().is_empty()
            || params.message_id.trim().is_empty()
            || params.message_id.len() > 128
            || params.message_id.chars().any(char::is_control)
        {
            return Err(type_error("Invalid prompt identity for force stop."));
        }
        let id = SessionId::from(params.session_id);
        let message = MessageId::from(params.message_id.as_str());
        let stop = self
            .live_agent(&id)
            .and_then(|agent| agent.force_stop_provider(&message));
        let outcome = match stop {
            Some(stop) => {
                if tokio::time::timeout(Duration::from_secs(2), stop)
                    .await
                    .is_ok()
                {
                    SessionForceStopOutcome::Released
                } else {
                    SessionForceStopOutcome::Releasing
                }
            }
            None => SessionForceStopOutcome::Superseded,
        };
        Ok(serde_json::to_value(SessionForceStopResult { outcome })?)
    }

    /// Host mode asks the user before a privileged call runs. Outside host mode no mac can be
    /// checked, so the new `hoh/*` surface refuses such calls; the legacy SDK method keeps
    /// its old behaviour.
    pub(super) async fn approve_privileged(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<(), BoxError> {
        if !hoh_protocol::requires_host_approval(method, params) {
            return Ok(());
        }
        if !lock(&self.inner.state).host_approvals {
            return if method.starts_with("hoh/") || method == "session/working-directory/rebind" {
                Err(error(format!("{method} requires host approvals")))
            } else {
                Ok(())
            };
        }
        let approver = self
            .inner
            .ctx
            .get::<HohPrivilegedApprover>()
            .ok_or_else(|| {
                error(format!(
                    "{method} requires host approval, none is available"
                ))
            })?;
        approver.approve(method, params).await
    }

    /// Dispatch to the plugin that registered `method` in [`HohRpcMethods`].
    pub(super) async fn hoh_method(&self, method: &str, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let registry = self.inner.ctx.get::<HohRpcMethods>();
        if !registry
            .as_ref()
            .is_some_and(|registry| registry.is_registered(method))
        {
            return Err(Box::new(HohMethodNotFound(method.to_owned())));
        }
        self.approve_privileged(method, &params).await?;
        match registry.and_then(|registry| registry.invoke(method, params)) {
            Some(call) => call.await,
            None => Err(Box::new(HohMethodNotFound(method.to_owned()))),
        }
    }
}

#[cfg(test)]
mod session_events_page_tests {
    use super::*;

    fn event(seq: u64, data: Value) -> Arc<hoh_session::SessionEvent> {
        Arc::new(hoh_session::SessionEvent::from_value(json!({
            "type": "test/event",
            "seq": seq,
            "time": seq,
            "data": data,
            "ignorable": true,
            "pluginMetadata": {"ordinal": seq, "labels": ["α", "β"]},
        })))
    }

    fn page(
        log: &[Arc<SessionEvent>],
        start: usize,
        limit: usize,
        tail: bool,
    ) -> Result<(Vec<hoh_protocol::SessionEvent>, bool), BoxError> {
        let page = bounded_session_events_page(&log[start..], limit, tail, -1, None)?;
        Ok((page.events, page.has_more.unwrap_or(false)))
    }
    #[test]
    fn byte_bounded_pages_advance_contiguously_and_report_full_and_short_endings() {
        let log = vec![
            event(0, json!({"text": "a".repeat(600 * 1024)})),
            event(1, json!({"text": "b".repeat(600 * 1024)})),
            event(2, json!({"text": "c"})),
            event(3, json!({"text": "d"})),
        ];
        let (first, more) = page(&log, 0, 1000, false).unwrap();
        assert_eq!(first.iter().map(|event| event.seq).collect::<Vec<_>>(), [0]);
        assert_eq!(&serde_json::to_value(&first[0]).unwrap(), log[0].as_value());
        assert!(more, "a short page stopped at the byte bound");
        assert!(
            first
                .iter()
                .map(|event| serde_json::to_vec(event).unwrap().len())
                .sum::<usize>()
                <= MAX_SESSION_EVENTS_PAGE_BYTES
        );

        let (second, more) = page(&log, 1, 1000, false).unwrap();
        assert_eq!(
            second.iter().map(|event| event.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(!more, "the final short page must finish pagination");

        let count_log = vec![
            event(0, json!({})),
            event(1, json!({})),
            event(2, json!({})),
            event(3, json!({})),
        ];
        let (full, more) = page(&count_log, 0, 2, false).unwrap();
        assert_eq!(
            full.iter().map(|event| event.seq).collect::<Vec<_>>(),
            [0, 1]
        );
        assert!(more, "a full non-final page must advertise another page");
        let (full_final, more) = page(&count_log, 2, 2, false).unwrap();
        assert_eq!(
            full_final.iter().map(|event| event.seq).collect::<Vec<_>>(),
            [2, 3]
        );
        assert!(
            !more,
            "a full final page must not request a repeated cursor"
        );
    }

    #[test]
    fn tail_is_a_continuous_suffix_and_oversized_single_event_is_a_request_error() {
        let log = vec![
            event(0, json!({"text": "a"})),
            event(1, json!({"text": "b".repeat(600 * 1024)})),
            event(2, json!({"text": "c".repeat(600 * 1024)})),
        ];
        let (tail, _) = page(&log, 0, 1000, true).unwrap();
        assert_eq!(tail.iter().map(|event| event.seq).collect::<Vec<_>>(), [2]);

        let oversized = vec![event(
            0,
            json!({"text": "x".repeat(MAX_SESSION_EVENTS_PAGE_BYTES)}),
        )];
        let error = page(&oversized, 0, 1000, false).unwrap_err().to_string();
        assert!(error.contains("single session event"), "{error}");
    }
    #[test]
    fn oversized_history_round_trips_in_bounded_utf8_fragments() {
        let original = event(1, json!({"output": "🦀\"\\".repeat(780_000)}));
        let log = [event(0, json!({})), original.clone(), event(2, json!({}))];
        let before = bounded_session_events_page(&log, 100, false, -1, Some(0)).unwrap();
        assert_eq!(before.next_seq, 0);
        assert_eq!(before.has_more, Some(true));
        for tail in [false, true] {
            let mut page = if tail {
                bounded_session_events_page(&log[..2], 100, true, -1, Some(0))
            } else {
                bounded_session_events_page(&log[1..], 100, false, 0, Some(0))
            }
            .unwrap();
            assert_eq!(page.has_more, (!tail).then_some(true));
            let mut json = String::new();
            let checksum = page.fragment.as_ref().unwrap().sha256.clone().unwrap();
            loop {
                assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_SESSION_EVENTS_PAGE_BYTES);
                assert!(page.events.is_empty());
                let fragment = page.fragment.unwrap();
                assert_eq!((fragment.seq, fragment.offset), (1, json.len()));
                json.push_str(&fragment.text);
                if json.len() == fragment.total_bytes {
                    break;
                }
                page =
                    bounded_session_events_page(&log[1..], 1, false, 0, Some(json.len())).unwrap();
            }
            assert_eq!(SessionEventFragment::checksum(&json), checksum);
            assert_eq!(
                serde_json::from_str::<Value>(&json).unwrap(),
                serde_json::to_value(&original).unwrap()
            );
        }
        let after = bounded_session_events_page(&log[2..], 100, false, 1, Some(0)).unwrap();
        assert_eq!(after.events[0].seq, 2);
        assert_eq!(after.has_more, Some(false));
    }
}
