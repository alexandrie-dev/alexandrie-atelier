//! Child thread metadata and lifecycle. Child items never enter the parent's turn stream.

use std::collections::{HashMap, hash_map::Entry};

use hoh_external_harness::{HarnessEvent, HarnessSubagentStatus as Status, HarnessSubagentUpdate};
use serde_json::Value;

use super::{Inner, State, active_context, emit_event, lock, string};

#[derive(Default)]
pub(super) struct Subagents {
    statuses: HashMap<String, Status>,
}

fn active(status: Status) -> bool {
    matches!(status, Status::Pending | Status::Running | Status::Waiting)
}

impl Subagents {
    fn update(
        &mut self,
        mut update: HarnessSubagentUpdate,
        can_discover: bool,
        can_restart: bool,
    ) -> Option<HarnessSubagentUpdate> {
        if update.id.is_empty() || update.id.len() > 256 {
            return None;
        }
        match self.statuses.entry(update.id.clone()) {
            Entry::Vacant(slot) if can_discover => {
                let status = update.status.unwrap_or(Status::Pending);
                slot.insert(status);
                update.status = Some(status);
            }
            Entry::Vacant(_) => return None,
            Entry::Occupied(mut slot) => {
                if let Some(next) = update.status {
                    let current = *slot.get();
                    // Spawn results and thread-status notifications may trail the child's turn
                    // end. Only a new turn or a successful follow-up reopens a settled agent.
                    let late = !active(current)
                        && ((!can_restart && active(next))
                            || next == Status::Interrupted
                            || (next == Status::Completed && current != Status::Completed));
                    if late || current == next {
                        update.status = None;
                        if late {
                            update.result = None;
                        }
                    } else {
                        slot.insert(next);
                    }
                }
            }
        }
        (update.status.is_some()
            || update.title.is_some()
            || update.model.is_some()
            || update.prompt.is_some()
            || update.result.is_some())
        .then_some(update)
    }

    fn thread_notification(
        &mut self,
        root: &str,
        method: &str,
        params: &Value,
    ) -> Option<HarnessSubagentUpdate> {
        if method == "thread/started" {
            let thread = params.get("thread")?;
            let spawn = thread.pointer("/source/subAgent/thread_spawn");
            let parent = thread
                .get("parentThreadId")
                .and_then(Value::as_str)
                .or_else(|| spawn?.get("parent_thread_id")?.as_str());
            let id = string(thread, "id")?;
            if parent != Some(root) || id == root {
                return None;
            }
            return self.update(
                HarnessSubagentUpdate {
                    id,
                    status: thread_status(thread.get("status"))
                        .filter(|status| *status != Status::Interrupted),
                    title: string(thread, "name")
                        .or_else(|| string(thread, "agentNickname"))
                        .or_else(|| string(spawn?, "agent_nickname")),
                    model: string(thread, "model"),
                    ..Default::default()
                },
                true,
                false,
            );
        }
        let id = string(params, "threadId")?;
        if !self.statuses.contains_key(&id) {
            return None;
        }
        let mut update = HarnessSubagentUpdate {
            id,
            ..Default::default()
        };
        match method {
            "thread/name/updated" => update.title = string(params, "threadName"),
            "thread/status/changed" => update.status = thread_status(params.get("status")),
            "thread/closed" => update.status = Some(Status::Interrupted),
            "turn/started" => update.status = Some(Status::Running),
            "turn/completed" => {
                update.status = match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("completed") => Some(Status::Completed),
                    Some("failed") => Some(Status::Failed),
                    Some("interrupted" | "cancelled") => Some(Status::Interrupted),
                    _ => None,
                };
                update.result = params
                    .pointer("/turn/error")
                    .and_then(|error| string(error, "message"));
            }
            _ => return None,
        }
        self.update(update, false, method == "turn/started")
    }

    fn item(&mut self, root: &str, item: &Value) -> Vec<HarnessSubagentUpdate> {
        match item.get("type").and_then(Value::as_str) {
            Some("subAgentActivity") => {
                let status = match item.get("kind").and_then(Value::as_str) {
                    Some("started") => Status::Running,
                    Some("completed") => Status::Completed,
                    Some("interrupted") => Status::Interrupted,
                    _ => return Vec::new(),
                };
                let Some(id) = string(item, "agentThreadId").filter(|id| id != root) else {
                    return Vec::new();
                };
                self.update(
                    HarnessSubagentUpdate {
                        id,
                        status: Some(status),
                        title: (status == Status::Running)
                            .then(|| string(item, "agentPath"))
                            .flatten(),
                        model: string(item, "model"),
                        ..Default::default()
                    },
                    status == Status::Running,
                    false,
                )
                .into_iter()
                .collect()
            }
            Some("collabAgentToolCall") if item["senderThreadId"].as_str() == Some(root) => {
                let tool = item["tool"].as_str().unwrap_or_default();
                let spawn = tool == "spawnAgent";
                let succeeded = item["status"].as_str() == Some("completed");
                let restart =
                    succeeded && matches!(tool, "resumeAgent" | "followupTask" | "sendInput");
                let receivers = item["receiverThreadIds"].as_array().into_iter().flatten();
                receivers
                    .filter_map(Value::as_str)
                    .filter(|id| *id != root)
                    .filter_map(|id| {
                        let state = &item["agentsStates"][id];
                        let status = match state["status"].as_str() {
                            Some("pendingInit") => Some(Status::Pending),
                            Some("running") => Some(Status::Running),
                            Some("completed") => Some(Status::Completed),
                            Some("errored") => Some(Status::Failed),
                            Some("shutdown" | "interrupted" | "notFound") => {
                                Some(Status::Interrupted)
                            }
                            _ if succeeded && tool == "closeAgent" => Some(Status::Interrupted),
                            _ => None,
                        };
                        self.update(
                            HarnessSubagentUpdate {
                                id: id.to_owned(),
                                status,
                                model: spawn.then(|| string(item, "model")).flatten(),
                                prompt: spawn.then(|| string(item, "prompt")).flatten(),
                                result: matches!(status, Some(Status::Completed | Status::Failed))
                                    .then(|| string(state, "message"))
                                    .flatten(),
                                ..Default::default()
                            },
                            spawn && succeeded,
                            restart,
                        )
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn interrupt_active(&mut self) -> Vec<HarnessSubagentUpdate> {
        self.statuses
            .drain()
            .filter(|(_, status)| active(*status))
            .map(|(id, _)| HarnessSubagentUpdate {
                id,
                status: Some(Status::Interrupted),
                ..Default::default()
            })
            .collect()
    }
}

fn thread_status(status: Option<&Value>) -> Option<Status> {
    let status = status?;
    match status.get("type")?.as_str()? {
        "active"
            if status["activeFlags"]
                .as_array()
                .is_some_and(|flags| !flags.is_empty()) =>
        {
            Some(Status::Waiting)
        }
        "active" => Some(Status::Running),
        "systemError" => Some(Status::Failed),
        "notLoaded" => Some(Status::Interrupted),
        _ => None,
    }
}

pub(super) async fn thread_notification(inner: &Inner, method: &str, params: &Value) {
    let update = {
        let mut state = lock(&inner.state);
        if state.closed || state.thread_id.is_empty() {
            return;
        }
        let State {
            thread_id,
            subagents,
            ..
        } = &mut *state;
        subagents.thread_notification(thread_id, method, params)
    };
    if let Some(update) = update {
        emit_event(inner, HarnessEvent::SubagentUpdated { update }).await;
    }
}

pub(super) async fn item_notification(inner: &Inner, params: &Value, completed: bool) -> bool {
    let Some(item) = params.get("item") else {
        return false;
    };
    let kind = item["type"].as_str();
    if !matches!(kind, Some("subAgentActivity" | "collabAgentToolCall")) {
        return false;
    }
    let updates = {
        let mut state = lock(&inner.state);
        if state.closed || params["threadId"].as_str() != Some(state.thread_id.as_str()) {
            return true;
        }
        let terminal_activity = kind == Some("subAgentActivity")
            && matches!(item["kind"].as_str(), Some("completed" | "interrupted"));
        // A child can finish after the parent turn. New children still have to come from a
        // current parent turn or name the parent in thread/started.
        if !terminal_activity && active_context(&state, params).is_err() {
            return true;
        }
        if !completed && kind == Some("collabAgentToolCall") {
            return true;
        }
        let State {
            thread_id,
            subagents,
            ..
        } = &mut *state;
        subagents.item(thread_id, item)
    };
    for update in updates {
        emit_event(inner, HarnessEvent::SubagentUpdated { update }).await;
    }
    true
}
