use super::{ProviderClient, clean_text};
use hoh_agent::conversation_memory::MemoryScope;
use hoh_session::{Session, SessionEvent, SessionLogOffset, SessionSeq, append_plugin_record};
use serde_json::{Value, json};

const READY: &str = "Ready for explicit memory requests";
const INPUT_BYTES: usize = 6 * 1024;

pub enum Action {
    Status(&'static str),
    Save {
        payload: Value,
        success: &'static str,
        failure: &'static str,
    },
}

pub struct Capture {
    session: Session,
    record_type: String,
    turn: Value,
    project_id: Option<String>,
    pub action: Action,
}

impl Capture {
    pub fn record(&self, status: &str) -> Result<(), hoh_kernel::Error> {
        append_plugin_record(
            &self.session,
            &self.record_type,
            json!({
                "turn": self.turn,
                "projectId": self.project_id.as_deref().unwrap_or("No project"),
                "status": status,
                "ready": status == READY,
            }),
        )?;
        Ok(())
    }
}

fn text(content: &Value) -> String {
    let mut result = String::new();
    for block in content.as_array().into_iter().flatten() {
        let Some(text) = block["text"].as_str().filter(|_| block["type"] == "text") else {
            continue;
        };
        let separator = usize::from(!result.is_empty());
        let text = clean_text(text, INPUT_BYTES.saturating_sub(result.len() + separator));
        if text.is_empty() {
            continue;
        }
        if separator != 0 {
            result.push('\n');
        }
        result.push_str(&text);
        if result.len() >= INPUT_BYTES {
            break;
        }
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Personal,
    Project,
}

fn explicit_fact(text: &str) -> Option<(Target, &str)> {
    [
        ("запомни обо мне", Target::Personal),
        ("remember about me", Target::Personal),
        ("запомни для этого проекта", Target::Project),
        ("запомни для проекта", Target::Project),
        ("remember for this project", Target::Project),
    ]
    .into_iter()
    .find_map(|(prefix, target)| {
        let head = text.get(..prefix.len())?;
        if head.to_lowercase() != prefix {
            return None;
        }
        let rest = &text[prefix.len()..];
        if !rest.is_empty()
            && !rest.starts_with(|c: char| c.is_whitespace() || c == ':' || c == ',')
        {
            return None;
        }
        Some((
            target,
            rest.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == ','),
        ))
    })
}

impl ProviderClient {
    pub fn prepare_capture(&self, session: &Session, end: &SessionEvent) -> Option<Capture> {
        let end_seq = u64::from(end.seq());
        let start = (u64::from(session.inherited_event_count())..end_seq)
            .rev()
            .find(|&seq| {
                SessionSeq::new(seq)
                    .ok()
                    .and_then(|seq| session.event_at(seq))
                    .is_some_and(|event| {
                        event.event_type() == "turn/start"
                            && event.data()["turn"] == end.data()["turn"]
                    })
            })?;
        let end_offset = SessionLogOffset::new(end_seq).ok()?;
        let events = session.snapshot_events(
            Some(SessionLogOffset::new(start + 1).ok()?),
            Some(end_offset),
        );
        let mut users = events.iter().enumerate().rev().filter(|(_, event)| {
            event.event_type() == "user/message" && event.data()["source"]["kind"] == "user"
        });
        let (user_index, user_event) = users.next()?;
        let data = user_event.data();
        let scope = MemoryScope::from_message_source(&data["source"])?;
        let project_id = scope.project_id.as_deref();
        let record_type = format!("plugin:{}/capture", self.registration.id);
        let mut lines = data["content"].as_array()?.iter().filter_map(|block| {
            block["text"]
                .as_str()
                .map(str::trim)
                .filter(|text| block["type"] == "text" && !text.is_empty())
        });
        let first = lines.next()?;
        if first.starts_with('/') {
            return None;
        }
        let action = if users.any(|(_, event)| {
            MemoryScope::from_message_source(&event.data()["source"]).as_ref() != Some(&scope)
        }) || !scope.allows_history(session, Some(end_offset))
        {
            self.capture_status(
                session,
                &record_type,
                project_id,
                "Memory is paused for this conversation's history",
            )?
        } else if explicit_fact(first).is_some() {
            let user = text(&data["content"]);
            let (target, fact) = explicit_fact(&user)?;
            if target == Target::Project && project_id.is_none() {
                Action::Status("Choose a project to save this fact")
            } else if fact.is_empty() {
                Action::Status("Enter a fact after the colon")
            } else {
                let id = (target == Target::Project).then_some(project_id).flatten();
                Action::Save {
                    payload: json!({
                        "kind": "fact", "projectId": id, "text": fact,
                        "sessionId": session.id().as_ref(), "turn": end.data()["turn"],
                    }),
                    success: if target == Target::Personal {
                        "Saved a personal fact"
                    } else {
                        "Saved a project fact"
                    },
                    failure: "Could not save this fact to the memory provider",
                }
            }
        } else if self.registration.auto_capture(project_id)
            && let Some(assistant) = events[user_index + 1..].iter().rev().find_map(|event| {
                let data = event.data();
                if event.event_type() != "assistant/message"
                    || data.get("parentCallId").is_some()
                    || data["interrupted"] == true
                {
                    return None;
                }
                let text = text(&data["message"]["content"]);
                (!text.is_empty()).then_some(text)
            })
        {
            Action::Save {
                payload: json!({
                    "kind": "exchange", "projectId": project_id,
                    "user": text(&data["content"]), "assistant": assistant,
                    "sessionId": session.id().as_ref(), "turn": end.data()["turn"],
                }),
                success: if project_id.is_some() {
                    "Sent the turn for project fact extraction"
                } else {
                    "Sent the turn for personal fact extraction"
                },
                failure: "Could not send this turn to the memory provider",
            }
        } else {
            self.capture_status(session, &record_type, project_id, READY)?
        };
        Some(Capture {
            session: session.clone(),
            record_type,
            turn: end.data()["turn"].clone(),
            project_id: scope.project_id,
            action,
        })
    }

    fn capture_status(
        &self,
        session: &Session,
        record_type: &str,
        project_id: Option<&str>,
        status: &'static str,
    ) -> Option<Action> {
        let events = session.own_events();
        let previous = events
            .iter()
            .rev()
            .find(|event| event.event_type() == record_type);
        if let Some(previous) = previous
            && previous.data()["projectId"] == project_id.unwrap_or("No project")
            && (status == READY || previous.data()["status"] == status)
        {
            return None;
        }
        Some(Action::Status(status))
    }
}
