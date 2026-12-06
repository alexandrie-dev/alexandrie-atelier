//! Child thread metadata and lifecycle. Child items never enter the parent's turn stream.

use std::collections::{HashMap, HashSet, hash_map::Entry};

use hoh_external_harness::{
    HarnessEvent, HarnessSubagentItem, HarnessSubagentItemKind as ItemKind,
    HarnessSubagentStatus as Status, HarnessSubagentUpdate,
};
use serde_json::Value;

use super::{Inner, State, active_context, emit_event, is_step, lock, string, text_parts};

const MAX_TRANSCRIPT_BUFFER: usize = 128 * 1024;
const MAX_OPEN_ITEMS: usize = 64;

#[derive(Default)]
pub(super) struct Subagents {
    statuses: HashMap<String, Status>,
    turns: HashMap<String, ChildTurn>,
}

struct ChildTurn {
    id: String,
    pending: Vec<HarnessSubagentItem>,
    completed: HashSet<String>,
}

impl ChildTurn {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            pending: Vec::new(),
            completed: HashSet::new(),
        }
    }

    fn finish(&mut self, thread_id: &str, completed: bool) -> Vec<HarnessSubagentUpdate> {
        std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|item| item.kind == ItemKind::Tool || !item.text.is_empty())
            .map(|mut item| {
                item.status = if completed && item.kind != ItemKind::Tool {
                    Status::Completed
                } else {
                    Status::Interrupted
                };
                item_update(thread_id, item)
            })
            .collect()
    }
}

fn item_update(thread_id: &str, item: HarnessSubagentItem) -> HarnessSubagentUpdate {
    HarnessSubagentUpdate {
        id: thread_id.to_owned(),
        item: Some(item),
        ..Default::default()
    }
}

fn transcript_item(
    ordinal: &str,
    source: &Value,
    id: &str,
    completed: bool,
) -> Option<HarnessSubagentItem> {
    let source_kind = source["type"].as_str()?;
    let kind = match source_kind {
        "agentMessage" => ItemKind::Message,
        "reasoning" => ItemKind::Reasoning,
        kind if is_step(kind) => ItemKind::Tool,
        _ => return None,
    };
    let status = if !completed {
        Status::Running
    } else {
        match source["status"].as_str() {
            Some("failed" | "declined") => Status::Failed,
            Some("interrupted" | "cancelled") => Status::Interrupted,
            _ => Status::Completed,
        }
    };
    let (text, title, input) = match kind {
        ItemKind::Message => (string(source, "text").unwrap_or_default(), None, None),
        ItemKind::Reasoning => (text_parts(source.get("summary")).join("\n"), None, None),
        ItemKind::Tool => {
            let title = match source_kind {
                "commandExecution" => "Command".to_owned(),
                "fileChange" => "File change".to_owned(),
                "webSearch" => "Web search".to_owned(),
                _ => string(source, "tool").unwrap_or_else(|| source_kind.to_owned()),
            };
            let input = string(source, "command")
                .or_else(|| string(source, "query"))
                .or_else(|| {
                    source
                        .get("arguments")
                        .filter(|input| !input.is_null())
                        .map(Value::to_string)
                });
            let output = string(source, "aggregatedOutput")
                .or_else(|| string(source, "output"))
                .unwrap_or_default();
            (output, Some(title), input)
        }
    };
    Some(HarnessSubagentItem {
        id: format!("{}:{ordinal}:{id}", ordinal.len()),
        kind,
        status,
        text,
        title,
        input,
    })
}

fn notification_item_id<'a>(params: &'a Value, method: &str) -> Option<&'a str> {
    let id = if matches!(method, "item/started" | "item/completed") {
        params.pointer("/item/id")?.as_str()?
    } else {
        params["itemId"].as_str()?
    };
    (!id.is_empty() && id.len() <= 256).then_some(id)
}

fn active(status: Status) -> bool {
    matches!(status, Status::Pending | Status::Running | Status::Waiting)
}

impl Subagents {
    fn transcript(&mut self, method: &str, params: &Value) -> Option<HarnessSubagentUpdate> {
        let thread_id = params["threadId"].as_str()?;
        if !self.statuses.contains_key(thread_id) {
            return None;
        }
        let turn_id = params["turnId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)?;
        let item_id = notification_item_id(params, method)?;
        let turn = self
            .turns
            .entry(thread_id.to_owned())
            .or_insert_with(|| ChildTurn::new(turn_id));
        if turn.id != turn_id || turn.completed.contains(item_id) {
            return None;
        }
        let key = format!("{}:{turn_id}:{item_id}", turn_id.len());
        let index = turn.pending.iter().position(|item| item.id == key);
        match method {
            "item/started" | "item/completed" => {
                let completed = method == "item/completed";
                let mut item = transcript_item(turn_id, &params["item"], item_id, completed)?;
                if completed {
                    turn.completed.insert(item_id.to_owned());
                    if let Some(index) = index {
                        let buffered = turn.pending.remove(index);
                        if item.text.is_empty() {
                            item.text = buffered.text;
                        }
                    }
                    return Some(item_update(thread_id, item));
                }
                if index.is_some() || turn.pending.len() >= MAX_OPEN_ITEMS {
                    return None;
                }
                let update =
                    (item.kind == ItemKind::Tool).then(|| item_update(thread_id, item.clone()));
                turn.pending.push(item);
                update
            }
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta"
            | "item/mcpToolCall/outputDelta"
            | "item/dynamicToolCall/outputDelta" => {
                let delta = params["delta"].as_str()?;
                let index = if let Some(index) = index {
                    index
                } else {
                    if turn.pending.len() >= MAX_OPEN_ITEMS {
                        return None;
                    }
                    let kind = match method {
                        "item/agentMessage/delta" => ItemKind::Message,
                        "item/reasoning/summaryTextDelta" => ItemKind::Reasoning,
                        _ => ItemKind::Tool,
                    };
                    turn.pending.push(HarnessSubagentItem {
                        id: key,
                        kind,
                        status: Status::Running,
                        text: String::new(),
                        title: None,
                        input: None,
                    });
                    turn.pending.len() - 1
                };
                let item = &mut turn.pending[index];
                let remaining = MAX_TRANSCRIPT_BUFFER.saturating_sub(item.text.len());
                item.text
                    .push_str(&delta[..delta.floor_char_boundary(remaining.min(delta.len()))]);
                None
            }
            _ => None,
        }
    }

    fn track_turn(&mut self, method: &str, params: &Value) -> Vec<HarnessSubagentUpdate> {
        let Some(thread_id) = params["threadId"]
            .as_str()
            .filter(|id| self.statuses.contains_key(*id))
        else {
            return Vec::new();
        };
        if method == "thread/closed" {
            return self
                .turns
                .get_mut(thread_id)
                .map_or_else(Vec::new, |turn| turn.finish(thread_id, false));
        }
        let Some(turn_id) = params
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            return Vec::new();
        };
        if method == "turn/started" {
            if self
                .turns
                .get(thread_id)
                .is_none_or(|turn| turn.id != turn_id)
            {
                return self
                    .turns
                    .insert(thread_id.to_owned(), ChildTurn::new(turn_id))
                    .map_or_else(Vec::new, |mut turn| turn.finish(thread_id, false));
            }
            return Vec::new();
        }
        let Some(turn) = self
            .turns
            .get_mut(thread_id)
            .filter(|turn| turn.id == turn_id)
        else {
            return Vec::new();
        };
        turn.finish(
            thread_id,
            params.pointer("/turn/status").and_then(Value::as_str) == Some("completed"),
        )
    }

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
        let mut updates: Vec<_> = self
            .turns
            .drain()
            .flat_map(|(id, mut turn)| turn.finish(&id, false))
            .collect();
        updates.extend(
            self.statuses
                .drain()
                .filter(|(_, status)| active(*status))
                .map(|(id, _)| HarnessSubagentUpdate {
                    id,
                    status: Some(Status::Interrupted),
                    ..Default::default()
                }),
        );
        updates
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
    let (items, update) = {
        let mut state = lock(&inner.state);
        if state.closed || state.thread_id.is_empty() {
            return;
        }
        let State {
            thread_id,
            subagents,
            ..
        } = &mut *state;
        let items = if matches!(method, "turn/started" | "turn/completed" | "thread/closed") {
            subagents.track_turn(method, params)
        } else {
            Vec::new()
        };
        (
            items,
            subagents.thread_notification(thread_id, method, params),
        )
    };
    for update in items {
        emit_event(inner, HarnessEvent::SubagentUpdated { update }).await;
    }
    if let Some(update) = update {
        emit_event(inner, HarnessEvent::SubagentUpdated { update }).await;
    }
}

pub(super) async fn transcript_notification(inner: &Inner, method: &str, params: &Value) {
    let update = {
        let mut state = lock(&inner.state);
        if state.closed {
            return;
        }
        state.subagents.transcript(method, params)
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
