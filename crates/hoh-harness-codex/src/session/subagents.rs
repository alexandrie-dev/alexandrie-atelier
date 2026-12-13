//! Child thread metadata and lifecycle. Child items never enter the parent's turn stream.

use std::collections::{HashMap, HashSet, hash_map::Entry};

use hoh_external_harness::{
    HarnessAction, HarnessEvent, HarnessSubagentItem, HarnessSubagentItemKind as ItemKind,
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
    // Only turn/started can bind approvals to a parent. Transcript items alone cannot.
    parent_turn: Option<String>,
    pending: Vec<HarnessSubagentItem>,
    completed: HashSet<String>,
    // Approval checks need the original command/cwd or complete file list, not the display text.
    actions: HashMap<String, HarnessAction>,
}

impl ChildTurn {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            parent_turn: None,
            pending: Vec::new(),
            completed: HashSet::new(),
            actions: HashMap::new(),
        }
    }

    fn finish(&mut self, thread_id: &str, completed: bool) -> Vec<HarnessSubagentUpdate> {
        self.parent_turn = None;
        self.actions.clear();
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
    pub(super) fn knows(&self, thread: &str) -> bool {
        self.statuses.contains_key(thread)
    }

    pub(super) fn active_turn(&self, thread: &str, parent: Option<&str>) -> Option<&str> {
        self.statuses
            .get(thread)
            .filter(|status| active(**status))?;
        let turn = self.turns.get(thread)?;
        (turn.parent_turn.as_deref() == Some(parent?)).then_some(turn.id.as_str())
    }

    pub(super) fn actions(&self, thread: &str) -> Option<&HashMap<String, HarnessAction>> {
        self.turns.get(thread).map(|turn| &turn.actions)
    }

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
                    turn.actions.remove(item_id);
                    turn.completed.insert(item_id.to_owned());
                    if let Some(index) = index {
                        let buffered = turn.pending.remove(index);
                        if item.text.is_empty() {
                            item.text = buffered.text;
                        }
                    }
                    return Some(item_update(thread_id, item));
                }
                if matches!(
                    params["item"]["type"].as_str(),
                    Some("commandExecution" | "fileChange")
                ) && let Ok(Some((id, action))) = super::action_of(&params["item"])
                {
                    turn.actions.entry(id).or_insert(action);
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

    fn track_turn(
        &mut self,
        method: &str,
        params: &Value,
        parent: Option<&str>,
    ) -> Vec<HarnessSubagentUpdate> {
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
            let turn = self
                .turns
                .entry(thread_id.to_owned())
                .or_insert_with(|| ChildTurn::new(turn_id));
            let finished = if turn.id != turn_id {
                let finished = turn.finish(thread_id, false);
                *turn = ChildTurn::new(turn_id);
                finished
            } else {
                Vec::new()
            };
            let root = &params["turn"]["rootTurnId"];
            turn.parent_turn = parent
                .filter(|id| root.is_null() || root.as_str() == Some(*id))
                .map(str::to_owned);
            return finished;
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
                if self
                    .turns
                    .get(&update.id)
                    .is_some_and(|turn| params["turn"]["id"].as_str() != Some(turn.id.as_str()))
                {
                    return None;
                }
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
                    // A follow-up after thread/resume can be the first sight of this child.
                    Some("started" | "interacted") => Status::Running,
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
                            (spawn && succeeded) || restart,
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

// A closed or replaced child turn can no longer receive a human answer. Remove the
// request under the same lock as the lifecycle change, before publishing any updates.
fn withdraw_finished(state: &mut State) -> Vec<String> {
    state
        .server
        .extract_if(|_, request| {
            let context = &request.context;
            context.thread_id != state.thread_id
                && state
                    .subagents
                    .active_turn(&context.thread_id, state.native_turn.as_deref())
                    != Some(context.native_turn.as_str())
        })
        .map(|(id, _)| id)
        .collect()
}

pub(super) async fn thread_notification(inner: &Inner, method: &str, params: &Value) {
    let (items, update, withdrawn) = {
        let mut state = lock(&inner.state);
        if state.closed || state.thread_id.is_empty() {
            return;
        }
        // A replayed start from another parent turn must not replace the live turn
        // or withdraw its pending approvals.
        let parent = state.native_turn.as_deref();
        if method == "turn/started"
            && let Some(thread) = params["threadId"].as_str()
            && let Some(root) = params["turn"]["rootTurnId"].as_str()
            && Some(root) != parent
            && state.subagents.active_turn(thread, parent).is_some()
        {
            return;
        }
        let State {
            thread_id,
            subagents,
            native_turn,
            ..
        } = &mut *state;
        let items = if matches!(method, "turn/started" | "turn/completed" | "thread/closed") {
            subagents.track_turn(method, params, native_turn.as_deref())
        } else {
            Vec::new()
        };
        (
            items,
            subagents.thread_notification(thread_id, method, params),
            withdraw_finished(&mut state),
        )
    };
    for request_id in withdrawn {
        emit_event(inner, HarnessEvent::RequestResolved { request_id }).await;
    }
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
    let (updates, withdrawn) = {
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
        (
            subagents.item(thread_id, item),
            withdraw_finished(&mut state),
        )
    };
    for request_id in withdrawn {
        emit_event(inner, HarnessEvent::RequestResolved { request_id }).await;
    }
    for update in updates {
        emit_event(inner, HarnessEvent::SubagentUpdated { update }).await;
    }
    true
}
