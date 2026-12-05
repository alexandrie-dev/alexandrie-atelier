//! Optional context shared by the built-in loop and external harnesses.

use futures_util::future::BoxFuture;
use hoh_kernel::{Context, ServiceKey};
use hoh_llm::UserMessage;
use hoh_session::{Session, SessionLogOffset};
use hoh_timeout::AbortSignal;
use serde_json::Value;

pub const MEMORY_SCOPE_FIELD: &str = "memoryScope";

/// Scope supplied by the Atelier host for a person's chat. An empty object means a chat
/// without a project. Omitting it leaves private plugin chats and other SDK calls out of memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub project_id: Option<String>,
}

impl MemoryScope {
    pub fn from_message_source(source: &Value) -> Option<Self> {
        if source["kind"] != "user" {
            return None;
        }
        Self::from_value(source.get(MEMORY_SCOPE_FIELD)?)
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            project_id: project_id(value)?.map(str::to_owned),
        })
    }

    /// Keep a conversation in its original memory scope. Inherited and recovered
    /// input needs a recorded scope, including after a private chat is given a new ID.
    pub fn allows_history(&self, session: &Session, to: Option<SessionLogOffset>) -> bool {
        let inherited = u64::from(session.inherited_event_count());
        // Recovery uses a new session ID and retains the original journal, including
        // messages that deliberately omitted memory scope.
        let recovered = session.id().as_str().starts_with("recovered-");
        let end = to.map_or(usize::MAX, |to| u64::from(to) as usize);
        session
            .snapshot_events(None, None)
            .iter()
            .take(end)
            .all(|event| {
                let source = &event.data()["source"];
                if event.event_type() != "user/message" || source["kind"] != "user" {
                    return true;
                }
                match source.get(MEMORY_SCOPE_FIELD) {
                    Some(value) => self.matches(value),
                    None => !recovered && u64::from(event.seq()) >= inherited,
                }
            })
    }

    fn matches(&self, value: &Value) -> bool {
        project_id(value) == Some(self.project_id.as_deref())
    }
}

fn project_id(value: &Value) -> Option<Option<&str>> {
    let scope = value
        .as_object()
        .filter(|scope| scope.keys().all(|key| key == "projectId"))?;
    match scope.get("projectId") {
        Some(id) => Some(Some(id.as_str().filter(|id| valid_project_id(id))?)),
        None => Some(None),
    }
}

pub fn valid_project_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.trim() == id && !id.chars().any(char::is_control)
}

pub trait ConversationMemory: Send + Sync {
    fn context_for<'a>(
        &'a self,
        scope: MemoryScope,
        message: &'a UserMessage,
    ) -> BoxFuture<'a, Option<String>>;

    /// Stop background writes while the sessions can still journal their outcomes.
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }
}

pub struct ConversationMemoryKey;

impl ServiceKey for ConversationMemoryKey {
    type Value = dyn ConversationMemory;
    const NAME: &'static str = "conversationMemory";
}

/// Consult memory for the most recent eligible user message in the current request.
/// Slash commands keep their original syntax. Cancellation stops any outstanding recall.
pub async fn recall_context(
    ctx: &Context,
    session: &Session,
    messages: &[UserMessage],
    signal: &AbortSignal,
) -> Option<(hoh_llm::MessageId, String)> {
    let memory = ctx.get::<ConversationMemoryKey>()?;
    let mut users = messages
        .iter()
        .rev()
        .filter(|msg| msg.source.kind == "user");
    let message = users.next()?;
    let scope = MemoryScope::from_value(message.source.data.get(MEMORY_SCOPE_FIELD)?)?;
    if let Some(text) = message.content.iter().find_map(|block| {
        block
            .text_value()
            .map(str::trim_start)
            .filter(|text| !text.is_empty())
    }) && text.starts_with('/')
    {
        return None;
    }
    if users.any(|msg| {
        !msg.source
            .data
            .get(MEMORY_SCOPE_FIELD)
            .is_some_and(|value| scope.matches(value))
    }) || !scope.allows_history(session, None)
    {
        return None;
    }
    tokio::select! {
        biased;
        _ = signal.cancelled() => None,
        context = memory.context_for(scope, message) => context.map(|text| (message.id.clone(), text)),
    }
}
