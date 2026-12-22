//! The slot for an external agent harness (HOH-18): a CLI such as Claude Code or Codex that runs
//! its own agent loop, tools and continuation, and drives a HoH session instead of the agent loop.
//! No dsh counterpart; see `PORT_NOTES.md`.
//!
//! This crate knows no concrete harness. It holds:
//! - the contract ([`contract`]): discover, start or resume, prompt, interrupt, respond, and the
//!   stream of [`HarnessEvent`]s — plain JSON, versioned, the same messages in process
//!   ([`ExternalHarness`]) and over JSON-RPC ([`StdioHarness`]);
//! - the [`ExternalHarnesses`] service a harness package registers itself with, under the name
//!   that is also the session's provider route;
//! - the session executor behind that name: events go to the session log in the agent loop's
//!   shapes, permission requests through the destructive classifier and the approval service,
//!   questions through the user-questions service, the native id to the log for a later resume;
//! - process supervision shared by every harness that runs a program ([`Supervisor`]).

mod agent;
pub mod contract;
mod entries;
mod executor;
mod harness;
mod history;
mod queued_prompts;
pub mod redact;
mod skills;
mod stdio;
pub mod supervisor;
mod trust;
pub mod visuals;
mod window;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use hoh_agent::{AgentStatus, Agents, SessionExecutor, bound_executor};
use hoh_destructive_classifier::DestructiveClassifier;
use hoh_error::BoxError;
use hoh_kernel::{Cfg, Context, Disposer, Inject, Plugin, Service, Undo};
use hoh_llm::Llm;
use hoh_session::{SessionId, Sessions};
use hoh_user_approval::Approval;
use hoh_user_questions::UserQuestions;
use hoh_working_directory::WorkingDirectoryAccess;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use contract::*;
pub use executor::BINDING_RECORD;
pub use harness::{
    AccountLimits, ExternalHarness, HarnessResult, HarnessSession, SharedHistoryMessage,
    SharedHistoryTurn, Started, TitleRequest, TitleRouteBinding, TitleWorkspace,
    title_route_digest,
};
pub use hoh_protocol::{
    ExecutorLimitWindow, ExecutorLimitsResetParams, ExecutorLimitsResetResult, ExecutorResetCredits,
};
pub use stdio::{StdioHarness, StdioHarnessConfig};
pub use supervisor::{ExitInfo, Frame, ProcessSpec, StderrSink, Supervisor, SupervisorLimits};
pub use trust::settings_roots;

pub use window::{
    CHOICES_FILE, CODEX_SELECTION_FILE, ExternalHarnessWindowPlugin, SESSION_ACCESS_FILE,
};

use executor::{ExternalExecutor, Shared};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Configuration of the `ExternalHarness` plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Config {
    /// What a native session may do on its own. The default is the safe one. The sandbox and the
    /// network are capped by the access mode the user chose in the window: under `confirm` a
    /// native session never gets more than the folder and no network, whatever this says.
    pub policy: HarnessPolicy,
    /// How long the native interrupt may take before the process is terminated.
    pub interrupt_grace_ms: u64,
    /// How long SIGTERM may take before the process group is killed.
    pub terminate_grace_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            policy: HarnessPolicy::default(),
            interrupt_grace_ms: 5000,
            terminate_grace_ms: 3000,
        }
    }
}

/// The registry of external harnesses (`externalHarnesses`).
pub struct ExternalHarnessesService {
    inner: Arc<Inner>,
}

struct Inner {
    ctx: Context,
    deps: Deps,
    config: Arc<Config>,
    choices: Arc<Choices>,
    harnesses: Mutex<Vec<Arc<Shared>>>,
}

/// What the user chose in the window for each executor. Changed only by the window's privileged
/// commands ([`window`]); read at every start of a native session.
#[derive(Default)]
pub(crate) struct Choices {
    access: Mutex<HashMap<String, AccessMode>>,
    /// Exact access selected for a conversation. Unlike the executor-wide legacy default this
    /// survives independently for each T3 thread.
    session_access: Mutex<HashMap<String, SessionAccessChoice>>,
    /// Exact choices are independent for each executor, even before a session is bound.
    session_access_pairs: Mutex<HashMap<String, HashMap<String, AccessMode>>>,
    /// For each conversation an external agent serves (by HoH session id), the levels its
    /// prompts named, until their turns take them (HOH-40).
    prompts: Mutex<HashMap<String, ServedPrompts>>,
    /// Interaction modes are paired to the same message ids as prompt effort/access.
    interactions: Mutex<HashMap<String, PromptInteractions>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionAccessChoice {
    pub executor: String,
    pub mode: AccessMode,
}

/// Turn choices captured when the prompt was accepted.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PromptChoice {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
    pub access: Option<AccessMode>,
}

struct PendingPrompt {
    message: String,
    model: Option<String>,
    effort: Option<String>,
    service_tier: Option<String>,
    access: Option<(String, AccessMode)>,
    defaults: HashMap<String, AccessMode>,
    per_executor: HashMap<String, AccessMode>,
}

#[derive(Default)]
struct ServedPrompts {
    executor: String,
    pending: VecDeque<PendingPrompt>,
}
type PromptInteractions = VecDeque<(String, InteractionMode)>;

impl Choices {
    pub(crate) fn access(&self, executor: &str) -> AccessMode {
        lock(&self.access)
            .get(executor)
            .copied()
            .unwrap_or(DEFAULT_ACCESS)
    }

    pub(crate) fn set_access(&self, executor: &str, mode: AccessMode) {
        lock(&self.access).insert(executor.to_owned(), mode);
    }

    pub(crate) fn all_access(&self) -> HashMap<String, AccessMode> {
        lock(&self.access).clone()
    }

    pub(crate) fn access_for(&self, executor: &str, session: &str) -> AccessMode {
        lock(&self.session_access_pairs)
            .get(session)
            .and_then(|choices| choices.get(executor).copied())
            .unwrap_or_else(|| self.access(executor))
    }

    pub(crate) fn set_session_access(&self, session: &str, executor: &str, mode: AccessMode) {
        lock(&self.session_access).insert(
            session.to_owned(),
            SessionAccessChoice {
                executor: executor.to_owned(),
                mode,
            },
        );
        lock(&self.session_access_pairs)
            .entry(session.to_owned())
            .or_default()
            .insert(executor.to_owned(), mode);
    }

    pub(crate) fn all_session_access_pairs(&self) -> HashMap<String, HashMap<String, AccessMode>> {
        lock(&self.session_access_pairs).clone()
    }

    pub(crate) fn restore_session_access_pair(
        &self,
        session: &str,
        executor: &str,
        mode: AccessMode,
    ) {
        lock(&self.session_access_pairs)
            .entry(session.to_owned())
            .or_default()
            .insert(executor.to_owned(), mode);
    }

    pub(crate) fn all_session_access(&self) -> HashMap<String, SessionAccessChoice> {
        lock(&self.session_access).clone()
    }

    /// An external agent serves `session`: the levels its prompts name are kept from now on.
    /// Conversations of the engine's own model keep nothing.
    pub(crate) fn serve_prompts(&self, session: &str, executor: &str) {
        lock(&self.interactions)
            .entry(session.to_owned())
            .or_default();
        let mut prompts = lock(&self.prompts);
        match prompts.entry(session.to_owned()) {
            std::collections::hash_map::Entry::Occupied(mut served) => {
                // `session/prompt` can be accepted before the external agent is constructed.
                // Keep those already snapshotted messages and bind later ones to the executor
                // the engine actually selected for the session.
                served.get_mut().executor = executor.to_owned();
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(ServedPrompts {
                    executor: executor.to_owned(),
                    pending: VecDeque::new(),
                });
            }
        }
    }

    /// Keep the model, effort and privileged access in force when this prompt was accepted.
    pub(crate) fn note_prompt(
        &self,
        session: &str,
        message: &str,
        effort: Option<String>,
        model: Option<String>,
        service_tier: Option<String>,
    ) {
        let mut prompts = lock(&self.prompts);
        if !prompts.contains_key(session) {
            // The prompt hook runs before agent construction. A session-specific choice already
            // names the executor and exact access; a legacy/global selection does not, but its
            // effort still has to survive until `serve_prompts` binds the eventual executor.
            let choice = lock(&self.session_access).get(session).cloned();
            prompts.insert(
                session.to_owned(),
                ServedPrompts {
                    executor: choice.map_or_else(String::new, |choice| choice.executor),
                    pending: VecDeque::new(),
                },
            );
        }
        let served = prompts.get_mut(session).expect("inserted above");
        let access = (!served.executor.is_empty()).then(|| {
            (
                served.executor.clone(),
                self.access_for(&served.executor, session),
            )
        });
        let defaults = lock(&self.access).clone();
        let per_executor = lock(&self.session_access_pairs)
            .get(session)
            .cloned()
            .unwrap_or_default();
        served.pending.push_back(PendingPrompt {
            message: message.to_owned(),
            model,
            effort,
            service_tier,
            access,
            defaults,
            per_executor,
        });
    }

    /// The prompt settings for this message.
    pub(crate) fn take_prompt(&self, session: &str, message: &str) -> Option<PromptChoice> {
        let mut prompts = lock(&self.prompts);
        let served = prompts.get_mut(session)?;
        let pending = &mut served.pending;
        let at = pending
            .iter()
            .position(|prompt| prompt.message == message)?;
        let prompt = pending.remove(at)?;
        let executor = &served.executor;
        Some(PromptChoice {
            model: prompt.model,
            effort: prompt.effort,
            service_tier: prompt.service_tier,
            access: prompt
                .per_executor
                .get(executor)
                .copied()
                .or_else(|| {
                    prompt
                        .access
                        .filter(|(owner, _)| owner == executor)
                        .map(|(_, mode)| mode)
                })
                .or_else(|| prompt.defaults.get(executor).copied())
                .or(Some(AccessMode::Confirm)),
        })
    }

    pub(crate) fn note_interaction(&self, session: &str, message: &str, mode: InteractionMode) {
        lock(&self.interactions)
            .entry(session.to_owned())
            .or_default()
            .push_back((message.to_owned(), mode));
    }

    pub(crate) fn take_interaction(&self, session: &str, message: &str) -> Option<InteractionMode> {
        let mut interactions = lock(&self.interactions);
        let pending = interactions.get_mut(session)?;
        let at = pending.iter().position(|(id, _)| id == message)?;
        pending.remove(at).map(|(_, mode)| mode)
    }
}

#[cfg(test)]
mod access_snapshot_tests {
    use super::{AccessMode, Choices, InteractionMode, PromptChoice};

    #[test]
    fn a_prebinding_snapshot_never_transfers_another_executors_access() {
        let choices = Choices::default();
        choices.set_access("claude", AccessMode::Confirm);
        choices.set_session_access("chat", "claude", AccessMode::Confirm);
        choices.set_session_access("chat", "codex", AccessMode::Full);
        choices.note_prompt("chat", "message", None, None, None);
        choices.serve_prompts("chat", "claude");
        assert_eq!(
            choices.take_prompt("chat", "message"),
            Some(PromptChoice {
                model: None,
                effort: None,
                service_tier: None,
                access: Some(AccessMode::Confirm),
            })
        );
    }

    #[test]
    fn out_of_order_preparation_keeps_each_messages_original_access() {
        let choices = Choices::default();
        choices.set_session_access("chat", "kimi", AccessMode::Confirm);
        choices.note_prompt("chat", "a", None, Some("first".into()), None);
        choices.set_session_access("chat", "kimi", AccessMode::Full);
        choices.note_prompt("chat", "b", None, Some("second".into()), None);
        choices.serve_prompts("chat", "kimi");
        assert_eq!(
            choices.take_prompt("chat", "b"),
            Some(PromptChoice {
                model: Some("second".into()),
                effort: None,
                service_tier: None,
                access: Some(AccessMode::Full),
            })
        );
        assert_eq!(
            choices.take_prompt("chat", "a"),
            Some(PromptChoice {
                model: Some("first".into()),
                effort: None,
                service_tier: None,
                access: Some(AccessMode::Confirm),
            })
        );
    }

    #[test]
    fn interaction_modes_remain_bound_when_preparation_finishes_out_of_order() {
        let choices = Choices::default();
        choices.note_interaction("chat", "a", InteractionMode::Plan);
        choices.note_interaction("chat", "b", InteractionMode::Default);
        assert_eq!(
            choices.take_interaction("chat", "b"),
            Some(InteractionMode::Default)
        );
        assert_eq!(
            choices.take_interaction("chat", "a"),
            Some(InteractionMode::Plan)
        );
    }

    #[test]
    fn parallel_sessions_keep_the_mode_bound_to_each_accepted_message() {
        let choices = Choices::default();
        choices.set_session_access("chat-a", "codex", AccessMode::AutoAcceptEdits);
        choices.set_session_access("chat-b", "codex", AccessMode::Auto);
        // The window prompt hook wins the race against agent construction.
        choices.note_prompt("chat-a", "message-a1", Some("high".into()), None, None);
        choices.note_prompt("chat-b", "message-b1", Some("low".into()), None, None);
        choices.set_session_access("chat-a", "codex", AccessMode::Full);
        choices.serve_prompts("chat-a", "codex");
        choices.serve_prompts("chat-b", "codex");

        assert_eq!(
            choices.take_prompt("chat-b", "message-b1"),
            Some(PromptChoice {
                model: None,
                effort: Some("low".into()),
                service_tier: None,
                access: Some(AccessMode::Auto),
            })
        );
        assert_eq!(
            choices.take_prompt("chat-a", "message-a1"),
            Some(PromptChoice {
                model: None,
                effort: Some("high".into()),
                service_tier: None,
                access: Some(AccessMode::AutoAcceptEdits),
            })
        );

        choices.note_prompt("chat-a", "message-a2", None, None, None);
        assert_eq!(
            choices.take_prompt("chat-a", "message-a2"),
            Some(PromptChoice {
                model: None,
                effort: None,
                service_tier: None,
                access: Some(AccessMode::Full),
            })
        );
    }

    #[test]
    fn a_prompt_before_legacy_agent_construction_keeps_its_effort() {
        let choices = Choices::default();
        choices.note_prompt("chat-a", "message-a1", Some("high".into()), None, None);
        choices.serve_prompts("chat-a", "claude");

        assert_eq!(
            choices.take_prompt("chat-a", "message-a1"),
            Some(PromptChoice {
                model: None,
                effort: Some("high".into()),
                service_tier: None,
                access: Some(AccessMode::Confirm),
            })
        );
    }

    #[test]
    fn unbound_prompt_captures_the_provider_default_before_it_changes() {
        let choices = Choices::default();
        choices.set_access("claude", AccessMode::Full);
        choices.note_prompt("chat", "a", None, None, None);
        choices.set_access("claude", AccessMode::Confirm);
        choices.serve_prompts("chat", "claude");
        assert_eq!(
            choices.take_prompt("chat", "a"),
            Some(PromptChoice {
                model: None,
                effort: None,
                service_tier: None,
                access: Some(AccessMode::Full),
            })
        );
    }

    #[test]
    fn codex_service_tier_stays_bound_to_the_accepted_prompt() {
        let choices = Choices::default();
        choices.note_prompt("chat", "fast", None, None, Some("fast".into()));
        choices.serve_prompts("chat", "codex");
        assert_eq!(
            choices.take_prompt("chat", "fast").unwrap().service_tier,
            Some("fast".into())
        );
    }
}

hoh_kernel::service!(pub ExternalHarnesses: ExternalHarnessesService = "externalHarnesses");

impl ExternalHarnessesService {
    /// Register `harness` under `name`, as an effect of `ctx` (the harness package's context).
    /// The name is also the provider route that selects the harness for a new session. Fails
    /// when the name is taken. Unregistering does not stop sessions it already drives.
    pub fn register(
        &self,
        ctx: &Context,
        name: &str,
        harness: Arc<dyn ExternalHarness>,
    ) -> Result<Disposer, BoxError> {
        if name.is_empty() {
            return Err("an external harness needs a name".into());
        }
        // The name is the provider route of a new session: one a model provider already has
        // would take that provider's sessions away from the agent loop.
        if let Some(llm) = self.inner.ctx.get::<Llm>()
            && llm
                .list_providers()
                .iter()
                .any(|provider| provider.id == name)
        {
            return Err(format!(
                "an external harness cannot be named \"{name}\": a model provider has that name"
            )
            .into());
        }
        let inner = self.inner.clone();
        let name = name.to_owned();
        let shared = Arc::new(Shared {
            ctx: inner.ctx.clone(),
            name: name.clone(),
            harness,
            agents: inner.deps.agents.clone(),
            sessions: inner.deps.sessions.clone(),
            approval: inner.deps.approval.clone(),
            questions: inner.deps.questions.clone(),
            classifier: inner.deps.classifier.clone(),
            config: inner.config.clone(),
            choices: inner.choices.clone(),
            launched: Mutex::new(Vec::new()),
        });
        let executor: Arc<dyn SessionExecutor> = Arc::new(ExternalExecutor(shared.clone()));
        ctx.try_effect(
            format!("externalHarnesses.register({name})"),
            |undos| -> Result<(), BoxError> {
                {
                    let mut harnesses = lock(&inner.harnesses);
                    if harnesses.iter().any(|taken| taken.name == name) {
                        return Err(format!(
                            "an external harness named \"{name}\" is already registered"
                        )
                        .into());
                    }
                    harnesses.push(shared.clone());
                }
                let registry = inner.clone();
                undos.push(Undo::sync(move || {
                    lock(&registry.harnesses).retain(|taken| !Arc::ptr_eq(taken, &shared));
                }))?;
                undos.push(inner.deps.agents.set_executor(ctx, &name, executor)?)?;
                Ok(())
            },
        )
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn ExternalHarness>> {
        self.shared(name).map(|shared| shared.harness.clone())
    }

    pub(crate) fn shared(&self, name: &str) -> Option<Arc<Shared>> {
        lock(&self.inner.harnesses)
            .iter()
            .find(|shared| shared.name == name)
            .cloned()
    }

    pub(crate) fn choices(&self) -> &Arc<Choices> {
        &self.inner.choices
    }

    /// The access mode the user chose in the window for `name` ([`DEFAULT_ACCESS`] until then).
    /// Read-only: only the window's privileged command changes it.
    pub fn access(&self, name: &str) -> AccessMode {
        self.inner.choices.access(name)
    }

    /// Registered names, in registration order.
    pub fn names(&self) -> Vec<String> {
        lock(&self.inner.harnesses)
            .iter()
            .map(|shared| shared.name.clone())
            .collect()
    }

    /// Remote: externalHarness.discover
    pub async fn discover(&self, name: &str) -> Result<Discovery, BoxError> {
        let harness = self
            .get(name)
            .ok_or_else(|| format!("no external harness named \"{name}\""))?;
        Ok(harness.discover().await?)
    }

    /// Stop one active Claude child task in the exact already-loaded conversation. The durable
    /// executor binding and running native session are both required; this never creates or
    /// resumes an agent and never falls back to interrupt or terminate.
    pub async fn stop_subagent_task(
        &self,
        session_id: &str,
        task_id: String,
        tool_use_id: String,
    ) -> Result<(), BoxError> {
        let id = SessionId::from(session_id);
        let agent = self
            .inner
            .deps
            .agents
            .get(&id)
            .ok_or("The requested conversation is not loaded.")?;
        if agent.id() != &id
            || bound_executor(&agent.session().snapshot_events(None, None)) != Some("claude")
            || !agent
                .model()
                .current()
                .is_some_and(|route| route.provider == "claude")
        {
            return Err("The requested conversation is not bound to Claude Code.".into());
        }
        let shared = self
            .shared("claude")
            .ok_or("Claude Code is not registered in this engine.")?;
        let session = shared
            .running_session(id.as_ref())
            .ok_or("The requested Claude session is not running.")?;
        if !session.is_running() {
            return Err("The requested Claude session is not running.".into());
        }
        session
            .stop_native_task(task_id, tool_use_id)
            .await
            .map_err(|failure| -> BoxError { Box::new(failure) })
    }
}

/// Dependencies of the plugin: the executor needs every one of them, so without the classifier
/// or the approval service no external session can start (fail closed).
#[derive(Inject)]
pub struct Deps {
    agents: Service<Agents>,
    sessions: Service<Sessions>,
    approval: Service<Approval>,
    questions: Service<UserQuestions>,
    classifier: Service<DestructiveClassifier>,
}

/// The code of the refusal to change the folder of a conversation of an external executor; the
/// wire carries only the message, so the message starts with it.
pub const EXECUTOR_FOLDER_FIXED: &str = "EXECUTOR_FOLDER_FIXED";

fn folder_fixed(executor: &str) -> BoxError {
    let name = agent::display_name(executor);
    Box::new(hoh_error::HarnessError::new(
        format!(
            "{EXECUTOR_FOLDER_FIXED}: Чат с {name} работает в одной папке. Чтобы работать в \
             другой, начните новый чат"
        ),
        EXECUTOR_FOLDER_FIXED,
    ))
}

pub struct ExternalHarnessPlugin;

impl Plugin for ExternalHarnessPlugin {
    const NAME: &'static str = "ExternalHarness";
    type Config = Config;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, config: Cfg<Config>) -> Result<(), BoxError> {
        // The user's choices from the window, kept next to the profile (none: the defaults).
        let choices = Arc::new(Choices::default());
        window::restore_choices(&ctx, &choices, &deps.agents).await;
        let service = ExternalHarnessesService {
            inner: Arc::new(Inner {
                ctx: ctx.clone(),
                deps,
                config: config.get(),
                choices,
                harnesses: Mutex::new(Vec::new()),
            }),
        };
        let service = Arc::new(service);
        // A conversation of an external executor works in the folder it started in: the process
        // runs there, and Claude keeps its conversations by folder. Once it has worked there, the
        // window's folder change is refused with a word the window can tell from other failures;
        // a new chat (no turn yet) still takes another folder.
        let known = service.clone();
        ctx.listen()
            .prepend()
            .on_waterfall::<WorkingDirectoryAccess, String, _>(move |event, next| {
                let known = known.clone();
                async move {
                    // The event's agent is the folder service's adapter without a model: the
                    // conversation's own agent says whose it is.
                    if event.path.is_some()
                        && let Some(live) = known.inner.deps.agents.get(event.agent.id())
                        && let Some(chosen) = live.model().current()
                        && let Some(shared) = known.shared(&chosen.provider)
                        && (live.status() == AgentStatus::Running
                            || shared.started_in_folder(live.session()))
                    {
                        return Err(folder_fixed(&chosen.provider));
                    }
                    next.run().await
                }
            })?;
        ctx.provide::<ExternalHarnesses>(service).await?;
        Ok(())
    }
}
