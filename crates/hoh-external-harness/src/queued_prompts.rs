use std::collections::{HashMap, HashSet};

use hoh_agent::{
    DELEGATED_COMPLETION_SOURCE, WINDOW_QUEUE_ADMITTED, WINDOW_QUEUE_EDITED, WINDOW_QUEUE_STEER,
    WINDOW_QUEUED_PROMPT,
};
use hoh_error::BoxError;
use hoh_llm::UserMessage;
use hoh_session::{Session, append_plugin_record};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{PromptChoice, contract::InteractionMode};

const CHOICE: &str = "atelierQueueChoice";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct QueuedChoice {
    pub(crate) executor: String,
    pub(crate) prompt: PromptChoice,
    pub(crate) interaction: Option<InteractionMode>,
}

pub(crate) fn is_durable_prompt(message: &UserMessage) -> bool {
    matches!(
        message.source.kind.as_str(),
        "user" | DELEGATED_COMPLETION_SOURCE
    ) && message.source.data.get(WINDOW_QUEUED_PROMPT) == Some(&Value::Bool(true))
}

pub(crate) fn save_choice(message: &mut UserMessage, choice: QueuedChoice) -> Result<(), BoxError> {
    message
        .source
        .data
        .insert(CHOICE.into(), serde_json::to_value(choice)?);
    Ok(())
}

pub(crate) fn read_choice(message: &UserMessage, executor: &str) -> Option<QueuedChoice> {
    if !is_durable_prompt(message) {
        return None;
    }
    let choice: QueuedChoice =
        serde_json::from_value(message.source.data.get(CHOICE)?.clone()).ok()?;
    (choice.executor == executor).then_some(choice)
}

pub(crate) fn record(session: &Session, message: &UserMessage, edit: bool) -> Result<(), BoxError> {
    append_plugin_record(
        session,
        if edit {
            WINDOW_QUEUE_EDITED
        } else {
            WINDOW_QUEUE_ADMITTED
        },
        json!({"sessionId": session.id().as_ref(), "message": message}),
    )?;
    Ok(())
}

/// A durable user message is the point at which the worker claims its admission.
/// Recovery never promotes a claim with an interrupted native response back into the queue.
pub(crate) struct Recovery {
    pub(crate) pending: Vec<UserMessage>,
    pub(crate) uncertain_steers: Vec<Value>,
}

pub(crate) fn recover(session: &Session, executor: &str) -> Recovery {
    let mut pending: Vec<UserMessage> = Vec::new();
    let mut terminal = HashSet::new();
    let mut steering = HashMap::new();
    for event in session.own_events().iter() {
        let data = event.data();
        match event.event_type() {
            WINDOW_QUEUE_ADMITTED | WINDOW_QUEUE_EDITED
                if event.ignorable() && data["sessionId"] == session.id().as_ref() =>
            {
                let Ok(message) = serde_json::from_value::<UserMessage>(data["message"].clone())
                else {
                    continue;
                };
                if message.id.as_ref().is_empty()
                    || terminal.contains(message.id.as_ref())
                    || read_choice(&message, executor).is_none()
                {
                    continue;
                }
                let previous = pending.iter_mut().find(|queued| queued.id == message.id);
                match (event.event_type(), previous) {
                    (WINDOW_QUEUE_EDITED, Some(previous)) => *previous = message,
                    (WINDOW_QUEUE_ADMITTED, None) => pending.push(message),
                    _ => {}
                }
            }
            "user/message"
                if matches!(
                    data["source"]["kind"].as_str(),
                    Some("user" | DELEGATED_COMPLETION_SOURCE)
                ) =>
            {
                if let Some(id) = data["id"].as_str() {
                    terminal.insert(id.to_owned());
                    pending.retain(|message| message.id.as_ref() != id);
                }
            }
            WINDOW_QUEUE_STEER
                if event.ignorable() && data["sessionId"] == session.id().as_ref() =>
            {
                if let Some(id) = data["messageId"].as_str() {
                    match data["status"].as_str() {
                        Some("sending") => {
                            steering.insert(id.to_owned(), data.clone());
                        }
                        Some("rejected") => {
                            steering.remove(id);
                        }
                        Some("applied" | "unconfirmed") => {
                            steering.remove(id);
                            terminal.insert(id.to_owned());
                            pending.retain(|message| message.id.as_ref() != id);
                        }
                        _ => {}
                    }
                }
            }
            "plugin:external-harness/inbox-cancelled"
            | "plugin:external-harness/kimi-inbox-cancelled" => {
                if let Some(ids) = data["messageIds"].as_array() {
                    terminal.extend(ids.iter().filter_map(|id| id.as_str().map(str::to_owned)));
                    pending.retain(|message| !ids.iter().any(|id| id == message.id.as_ref()));
                }
            }
            _ => {}
        }
    }
    // A disconnected provider may have accepted the steer after the last durable receipt.
    pending.retain(|message| !steering.contains_key(message.id.as_ref()));
    let uncertain_steers = steering
        .into_iter()
        .filter_map(|(id, mut receipt)| {
            if terminal.contains(&id) {
                return None;
            }
            receipt["status"] = json!("unconfirmed");
            Some(receipt)
        })
        .collect();
    Recovery {
        pending,
        uncertain_steers,
    }
}
