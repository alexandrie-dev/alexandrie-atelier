//! Optional context shared by the built-in loop and external harnesses.

use futures_util::future::BoxFuture;
use hoh_kernel::{Context, ServiceKey};
use hoh_llm::UserMessage;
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
        let scope = value
            .as_object()
            .filter(|scope| scope.keys().all(|key| key == "projectId"))?;
        let project_id = match scope.get("projectId") {
            Some(id) => {
                let id = id.as_str().filter(|id| valid_project_id(id))?;
                Some(id.to_owned())
            }
            None => None,
        };
        Some(Self { project_id })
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
    messages: &[UserMessage],
    signal: &AbortSignal,
) -> Option<(hoh_llm::MessageId, String)> {
    let memory = ctx.get::<ConversationMemoryKey>()?;
    let message = messages
        .iter()
        .rev()
        .find(|msg| msg.source.kind == "user")?;
    let scope = MemoryScope::from_value(message.source.data.get(MEMORY_SCOPE_FIELD)?)?;
    if let Some(text) = message.content.iter().find_map(|block| block.text_value())
        && text.trim_start().starts_with('/')
    {
        return None;
    }
    tokio::select! {
        biased;
        _ = signal.cancelled() => None,
        context = memory.context_for(scope, message) => context.map(|text| (message.id.clone(), text)),
    }
}
