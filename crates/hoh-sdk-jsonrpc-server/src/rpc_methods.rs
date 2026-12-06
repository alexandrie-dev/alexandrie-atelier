//! Registration table for HoH window methods owned by sibling plugins.
use crate::{error::error, lock};
use futures_util::future::BoxFuture;
use hoh_error::BoxError;
use hoh_kernel::{Context, Disposer, Undo};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    sync::{Arc, Mutex, Weak},
};

use tokio_util::sync::CancellationToken;

const RECENT_TITLE_CANCELLATIONS: usize = 256;

#[derive(Default)]
struct TitleCancellations {
    active: BTreeMap<String, Weak<CancellationToken>>,
    cancelled: VecDeque<String>,
}

impl TitleCancellations {
    fn contains(scope: &str, id: &str) -> bool {
        id == scope
            || id
                .strip_prefix(scope)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }

    fn token(&mut self, id: &str) -> Arc<CancellationToken> {
        self.active.retain(|_, token| token.strong_count() != 0);
        if let Some(token) = self.active.get(id).and_then(Weak::upgrade) {
            return token;
        }
        let token = Arc::new(CancellationToken::new());
        if self.cancelled.iter().any(|scope| Self::contains(scope, id)) {
            token.cancel();
        } else {
            self.active.insert(id.to_owned(), Arc::downgrade(&token));
        }
        token
    }

    fn cancel(&mut self, id: String) {
        self.active.retain(|request, token| {
            if !Self::contains(&id, request) {
                return true;
            }
            if let Some(token) = token.upgrade() {
                token.cancel();
            }
            false
        });
        if !self.cancelled.contains(&id) {
            if self.cancelled.len() == RECENT_TITLE_CANCELLATIONS {
                self.cancelled.pop_front();
            }
            self.cancelled.push_back(id);
        }
    }
}

type MethodHandler =
    Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Value, BoxError>> + Send + Sync>;
type PromptListener = Arc<dyn Fn(&str, &str, &Value) + Send + Sync>;
type ModelDelegationLauncher = Arc<
    dyn Fn(crate::ModelDelegationRequest) -> BoxFuture<'static, Result<Value, BoxError>>
        + Send
        + Sync,
>;

struct MethodEntry {
    token: u64,
    handler: MethodHandler,
}

#[derive(Default)]
struct State {
    next_token: u64,
    methods: HashMap<String, MethodEntry>,
    prompt_listener: Option<(u64, PromptListener)>,
    model_delegation: Option<ModelDelegationLauncher>,
}

/// GLUE-SHIM(4): decides one privileged call (`hoh_protocol::PRIVILEGED_METHODS`) in host mode.
/// `Ok(())` means the user allowed exactly this call; any error refuses it. The approval part
/// mounts the real one (human text, `approval/request`, mac); until then the server fails closed.
/// Handlers of privileged methods must not ask the user again: the server asks before them.
pub trait PrivilegedApprover: Send + Sync + 'static {
    fn approve(&self, method: &str, params: &Value) -> BoxFuture<'static, Result<(), BoxError>>;
}
hoh_kernel::service!(pub HohPrivilegedApprover: dyn PrivilegedApprover = "hohPrivilegedApprover");

/// Shared dispatch table for the `hoh/*` methods implemented by composed plugins.
#[derive(Clone, Default)]
pub struct HohRpcMethodRegistry {
    state: Arc<Mutex<State>>,
    title_cancellations: Arc<Mutex<TitleCancellations>>,
}

hoh_kernel::service!(pub HohRpcMethods: HohRpcMethodRegistry = "hohRpcMethods");

impl HohRpcMethodRegistry {
    pub(crate) fn set_model_delegation(&self, launch: ModelDelegationLauncher) {
        lock(&self.state).model_delegation = Some(launch);
    }

    pub fn supports_model_delegation(&self) -> bool {
        lock(&self.state).model_delegation.is_some()
    }

    pub async fn launch_model_delegation(
        &self,
        request: crate::ModelDelegationRequest,
    ) -> Result<Value, BoxError> {
        let launch = lock(&self.state)
            .model_delegation
            .clone()
            .ok_or_else(|| error("Model delegation is unavailable."))?;
        launch(request).await
    }

    pub fn title_token(&self, id: &str) -> Arc<CancellationToken> {
        lock(&self.title_cancellations).token(id)
    }

    pub fn cancel_title(&self, id: String) {
        lock(&self.title_cancellations).cancel(id);
    }

    pub(crate) fn commit_title<T>(
        &self,
        id: &str,
        commit: impl FnOnce() -> Result<T, BoxError>,
    ) -> Result<T, BoxError> {
        let mut cancellations = lock(&self.title_cancellations);
        if cancellations.token(id).is_cancelled() {
            return Err(error("The title request was cancelled."));
        }
        commit()
    }

    /// Register one protocol-declared `hoh/*` method for the lifetime of `ctx`.
    pub fn register<F, Fut>(
        &self,
        ctx: &Context,
        method: impl Into<String>,
        handler: F,
    ) -> Result<Disposer, BoxError>
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, BoxError>> + Send + 'static,
    {
        let method = method.into();
        if !method.starts_with("hoh/") || !hoh_protocol::REQUEST_METHODS.contains(&method.as_str())
        {
            return Err(error(format!(
                "cannot register undeclared HoH RPC method: {method}"
            )));
        }
        let handler: MethodHandler = Arc::new(move |params| Box::pin(handler(params)));
        let registry = self.clone();
        let label = format!("hohRpcMethods.register({method})");
        ctx.try_effect(label, move |undos| -> Result<(), BoxError> {
            let token = {
                let mut state = lock(&registry.state);
                if state.methods.contains_key(&method) {
                    return Err(error(format!(
                        "HoH RPC method is already registered: {method}"
                    )));
                }
                state.next_token += 1;
                let token = state.next_token;
                state.methods.insert(
                    method.clone(),
                    MethodEntry {
                        token,
                        handler: handler.clone(),
                    },
                );
                token
            };
            let cleanup = registry.clone();
            undos.push(Undo::sync(move || {
                let mut state = lock(&cleanup.state);
                if state
                    .methods
                    .get(&method)
                    .is_some_and(|entry| entry.token == token)
                {
                    state.methods.remove(&method);
                }
            }))?;
            Ok(())
        })
    }

    /// GLUE (HOH-40): hear every `session/prompt` — the session id, the id of the message it
    /// queues, the whole `params` — after the message id is allocated and before any asynchronous
    /// session/attachment preparation or a following request can overtake its settings, for the
    /// lifetime of `ctx`. The fields the server does not read itself (the window's `effort`)
    /// reach the plugin that serves them, tied to their own message. One listener.
    pub fn on_prompt<F>(&self, ctx: &Context, listener: F) -> Result<Disposer, BoxError>
    where
        F: Fn(&str, &str, &Value) + Send + Sync + 'static,
    {
        let listener: PromptListener = Arc::new(listener);
        let registry = self.clone();
        ctx.try_effect(
            "hohRpcMethods.onPrompt",
            move |undos| -> Result<(), BoxError> {
                let token = {
                    let mut state = lock(&registry.state);
                    if state.prompt_listener.is_some() {
                        return Err(error("a session/prompt listener is already registered"));
                    }
                    state.next_token += 1;
                    let token = state.next_token;
                    state.prompt_listener = Some((token, listener.clone()));
                    token
                };
                let cleanup = registry.clone();
                undos.push(Undo::sync(move || {
                    let mut state = lock(&cleanup.state);
                    if state
                        .prompt_listener
                        .as_ref()
                        .is_some_and(|(owner, _)| *owner == token)
                    {
                        state.prompt_listener = None;
                    }
                }))?;
                Ok(())
            },
        )
    }

    pub(crate) fn prompted(&self, session_id: &str, message_id: &str, params: &Value) {
        let listener = lock(&self.state)
            .prompt_listener
            .as_ref()
            .map(|(_, listener)| listener.clone());
        if let Some(listener) = listener {
            listener(session_id, message_id, params);
        }
    }

    pub(crate) fn is_registered(&self, method: &str) -> bool {
        lock(&self.state).methods.contains_key(method)
    }

    pub(crate) fn invoke(
        &self,
        method: &str,
        params: Value,
    ) -> Option<BoxFuture<'static, Result<Value, BoxError>>> {
        let handler = lock(&self.state)
            .methods
            .get(method)
            .map(|entry| entry.handler.clone())?;
        Some(handler(params))
    }
}

#[cfg(test)]
mod tests {
    use super::TitleCancellations;

    #[test]
    fn title_cancellation_is_shared_and_applies_to_late_requests() {
        let mut jobs = TitleCancellations::default();
        let running = jobs.token("automatic/first");
        let queued = jobs.token("automatic/second");
        let manual = jobs.token("manual");
        jobs.cancel("automatic/first".into());
        assert!(running.is_cancelled());
        assert!(!queued.is_cancelled());
        assert!(jobs.token("automatic/first").is_cancelled());

        jobs.cancel("automatic".into());

        assert!(queued.is_cancelled());
        assert!(jobs.token("automatic/late").is_cancelled());
        assert!(!manual.is_cancelled());
        assert!(!jobs.token("new-automatic").is_cancelled());
    }
}
