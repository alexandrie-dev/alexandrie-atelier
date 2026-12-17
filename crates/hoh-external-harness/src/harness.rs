//! The in-process face of the contract: what a harness package implements and registers.

use std::time::Duration;
use std::{path::PathBuf, sync::Arc};

use futures_util::future::BoxFuture;
use hoh_protocol::{ExecutorLimitsResetParams, ExecutorLimitsResetResult};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::contract::{
    AccessMode, Discovery, HarnessCommands, HarnessEvent, HarnessFailure, HarnessGoal,
    HarnessPolicy, PromptParams, RespondParams, StartParams, StartResult, VersionStatus, code,
};
use crate::{ProcessSpec, Supervisor, SupervisorLimits};

pub type HarnessResult<T> = Result<T, HarnessFailure>;

/// A finished turn read from the provider's shared transcript.
#[derive(Debug, PartialEq, Eq)]
pub struct SharedHistoryTurn {
    pub started_at: i64,
    pub completed_at: i64,
    pub messages: Vec<SharedHistoryMessage>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SharedHistoryMessage {
    User(String),
    Assistant(String),
}

pub struct AccountLimits {
    pub windows: Vec<crate::ExecutorLimitWindow>,
    pub reset_credits: Option<crate::ExecutorResetCredits>,
}

#[derive(Default)]
pub struct TitleRequest {
    pub prompt: String,
    pub model: Option<String>,
    pub workspace: Option<TitleWorkspace>,
    pub binding: TitleRouteBinding,
}

/// A cold title request must match the route fingerprint from its latest native launch.
#[derive(Default)]
pub enum TitleRouteBinding {
    #[default]
    Untracked,
    Verify([u8; 32]),
}

impl TitleRouteBinding {
    pub fn check(self, observed: Option<[u8; 32]>) -> HarnessResult<()> {
        if let Self::Verify(expected) = self
            && observed != Some(expected)
        {
            return Err(HarnessFailure::new(
                code::POLICY_UNAVAILABLE,
                "The chat's title route has changed.",
            ));
        }
        Ok(())
    }
}

pub fn title_route_digest(route: &impl Serialize) -> Option<[u8; 32]> {
    serde_json::to_vec(route)
        .ok()
        .map(|route| Sha256::digest(route).into())
}

pub struct TitleWorkspace {
    cwd: PathBuf,
    identity: [u64; 2],
    profile: PathBuf,
}

impl TitleWorkspace {
    pub fn new(cwd: PathBuf, identity: [u64; 2], profile: PathBuf) -> Self {
        Self {
            cwd,
            identity,
            profile,
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.cwd
    }

    pub async fn spawn_probe(
        &self,
        limits: SupervisorLimits,
        spec: impl FnOnce(&std::path::Path, bool) -> ProcessSpec,
    ) -> HarnessResult<(Supervisor, bool)> {
        crate::trust::with_status(&self.profile, &self.cwd, |trusted, changed| {
            if changed {
                return Err(HarnessFailure::new(
                    code::POLICY_UNAVAILABLE,
                    "The chat's directory trust changed before naming.",
                ));
            }
            let mut spec = spec(&self.cwd, trusted);
            spec.cwd = Some(self.cwd.clone());
            spec.cwd_identity = Some(self.identity);
            Ok((Supervisor::spawn(&spec, limits, None)?, trusted))
        })
        .await
        .map_err(|_| HarnessFailure::new(code::IO, "The chat's directory trust is unavailable."))?
    }
}

/// One kind of external harness (a CLI and its protocol), registered under a name through
/// [`crate::ExternalHarnessesService::register`].
pub trait ExternalHarness: Send + Sync + 'static {
    /// Installed, signed in, models — without reading secrets.
    fn discover(&self) -> BoxFuture<'static, HarnessResult<Discovery>>;
    /// Read the account's live quota windows when the provider exposes them.
    fn rate_limits(
        &self,
    ) -> BoxFuture<'static, HarnessResult<Option<Vec<crate::ExecutorLimitWindow>>>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    /// Read quota windows and any earned resets.
    fn account_limits(&self) -> BoxFuture<'static, HarnessResult<Option<AccountLimits>>> {
        let windows = self.rate_limits();
        Box::pin(async move {
            Ok(windows.await?.map(|windows| AccountLimits {
                windows,
                reset_credits: None,
            }))
        })
    }

    fn consume_reset_credit(
        &self,
        _params: ExecutorLimitsResetParams,
    ) -> BoxFuture<'static, HarnessResult<ExecutorLimitsResetResult>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "This provider does not support earned quota resets.",
        ))))
    }

    /// Read completed native messages without resuming the thread or acquiring its writer.
    fn read_shared_history(
        &self,
        _native_session_id: String,
        _after_ms: i64,
    ) -> BoxFuture<'static, HarnessResult<Vec<SharedHistoryTurn>>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// Start a native session for one HoH session, or continue `params.resume`. A `resume` the
    /// harness no longer knows fails with [`crate::code::SESSION_NOT_FOUND`].
    fn start_or_resume(&self, params: StartParams) -> BoxFuture<'static, HarnessResult<Started>>;

    /// [`start_or_resume`](Self::start_or_resume) under the access mode the user chose in the
    /// window; the slot starts every native session through this. The default starts it as
    /// `start_or_resume` unless [`AccessMode::Full`] would widen it ([`AccessMode::widens`]): a
    /// harness that does not say how it runs without questions is not run so.
    fn start_with_access(
        &self,
        params: StartParams,
        access: AccessMode,
    ) -> BoxFuture<'static, HarnessResult<Started>> {
        if access.widens(&params.policy) {
            return Box::pin(std::future::ready(Err(HarnessFailure::new(
                code::POLICY_UNAVAILABLE,
                "this harness has no full-access launch",
            ))));
        }
        self.start_or_resume(params)
    }

    /// Start with folder trust determined by the host, never by a prompt or session parameters.
    fn start_with_folder_trust(
        &self,
        params: StartParams,
        access: AccessMode,
        _trusted: bool,
    ) -> BoxFuture<'static, HarnessResult<Started>> {
        self.start_with_access(params, access)
    }

    /// The command-line switches that decide what a native session started with `policy` under
    /// `access` may do without asking (permission mode, permission prompt, tool limits), exactly
    /// as [`start_with_access`](Self::start_with_access) passes them: the window shows the mode
    /// from them. No ids, no secrets. Default: none.
    fn launch_flags(&self, policy: &HarnessPolicy, access: AccessMode) -> Vec<String> {
        let _ = (policy, access);
        Vec::new()
    }

    fn launch_flags_for_folder_trust(
        &self,
        policy: &HarnessPolicy,
        access: AccessMode,
        _trusted: bool,
    ) -> Vec<String> {
        self.launch_flags(policy, access)
    }

    fn launch_flags_for_turn(
        &self,
        policy: &HarnessPolicy,
        access: AccessMode,
        interaction: crate::InteractionMode,
    ) -> Vec<String> {
        let _ = interaction;
        self.launch_flags(policy, access)
    }

    fn launch_flags_for_turn_and_trust(
        &self,
        policy: &HarnessPolicy,
        access: AccessMode,
        interaction: crate::InteractionMode,
        trusted: bool,
    ) -> Vec<String> {
        let _ = interaction;
        self.launch_flags_for_folder_trust(policy, access, trusted)
    }

    /// Whether «Стоп» ends the process of the session, with every process under it, instead of
    /// trusting the native interrupt: for a harness whose interrupt may leave a command running.
    /// The next turn starts the process again on the same native session. Default: no.
    fn stop_ends_process(&self) -> bool {
        false
    }

    /// The effort levels the harness takes in [`StartParams::effort`], lowest first: the window
    /// names one in `session/prompt` (`effort`, HOH-40), and another level than the running
    /// process has starts the session anew. Default: none, so a level is not passed.
    fn effort_levels(&self) -> &'static [&'static str] {
        &[]
    }

    /// Whether a level supplied by the model catalog may be forwarded. Most harnesses use their
    /// fixed list above; catalog-driven harnesses can accept the value they just advertised.
    fn accepts_effort(&self, effort: &str) -> bool {
        self.effort_levels().contains(&effort)
    }

    /// The slash commands and skills the harness declares for the folder `cwd` (HOH-41), asked
    /// without a turn: the window's `/` and `$` before the first message. The caller has checked
    /// that the engine knows the folder. Default: none.
    fn commands(
        &self,
        cwd: std::path::PathBuf,
    ) -> BoxFuture<'static, HarnessResult<HarnessCommands>> {
        let _ = cwd;
        Box::pin(std::future::ready(Ok(HarnessCommands::default())))
    }

    /// The revision of [`commands`](Self::commands) available without starting a probe. A harness
    /// increments it when a real session supplies a newer snapshot for `cwd`, so the window can
    /// replace its short-lived pre-turn cache immediately. Default: no revisions.
    fn commands_revision(&self, cwd: &std::path::Path) -> u64 {
        let _ = cwd;
        0
    }

    /// One isolated, no-tools title request. The default harness does not provide it.
    /// An empty result means the model found no recognizable subject.
    fn generate_title(&self, _request: TitleRequest) -> BoxFuture<'static, HarnessResult<String>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::HARNESS,
            "this harness cannot generate conversation titles",
        ))))
    }

    /// [`discover`](Self::discover), and where the found version stands against the range the
    /// harness was checked with. Default: the range is not known.
    fn discover_with_status(
        &self,
    ) -> BoxFuture<'static, HarnessResult<(Discovery, VersionStatus)>> {
        let discovery = self.discover();
        Box::pin(async move { Ok((discovery.await?, VersionStatus::Unknown)) })
    }
}

/// A running native session: its control half and its events.
pub struct Started {
    pub result: StartResult,
    pub session: Arc<dyn HarnessSession>,
    /// Bounded: a slow reader holds the harness back instead of growing memory. The stream ends
    /// after [`HarnessEvent::SessionEnded`] (or without it when the session was closed cleanly).
    pub events: mpsc::Receiver<HarnessEvent>,
}

/// Control of one running native session.
pub trait HarnessSession: Send + Sync + 'static {
    fn prompt(&self, params: PromptParams) -> BoxFuture<'static, HarnessResult<()>>;
    /// The exact active turn can accept more input through the native provider.
    fn can_steer(&self, _turn_id: &str) -> bool {
        false
    }
    fn steer(&self, _params: PromptParams) -> BoxFuture<'static, HarnessResult<()>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "This native session cannot steer a running turn.",
        ))))
    }
    /// Suggest a prompt using the exact completed turn on this existing native conversation.
    fn prompt_suggestion(&self, _turn_id: String) -> BoxFuture<'static, Option<String>> {
        Box::pin(std::future::ready(None))
    }
    /// A fingerprint of the live settings that a later, isolated title process must match.
    fn title_route_fingerprint(&self, _model: String) -> BoxFuture<'static, Option<[u8; 32]>> {
        Box::pin(std::future::ready(None))
    }

    /// Return an empty string if the model found no recognizable subject.
    fn generate_title(&self, _request: TitleRequest) -> BoxFuture<'static, HarnessResult<String>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "This native session cannot generate conversation titles.",
        ))))
    }
    /// `history_prefix_len` marks the inherited context before the current turn's input.
    fn prompt_with_history_prefix(
        &self,
        params: PromptParams,
        _history_prefix_len: usize,
    ) -> BoxFuture<'static, HarnessResult<()>> {
        self.prompt(params)
    }
    /// The native interrupt of the running turn; the turn then ends with
    /// [`HarnessEvent::TurnAborted`].
    fn interrupt(&self) -> BoxFuture<'static, HarnessResult<()>>;
    /// Stop one independently addressable provider task in this exact session. Implementations
    /// without a provider-native child-stop primitive must leave this unsupported; callers must
    /// never substitute `interrupt` or `terminate`.
    fn stop_native_task(
        &self,
        _task_id: String,
        _tool_use_id: String,
    ) -> BoxFuture<'static, HarnessResult<()>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "This native session cannot stop a child task independently.",
        ))))
    }
    /// Upload feedback for this running native conversation after the host has confirmed it.
    fn upload_feedback(
        &self,
        _native_session_id: String,
        _reason: Option<String>,
    ) -> BoxFuture<'static, HarnessResult<String>> {
        Box::pin(std::future::ready(Err(HarnessFailure::new(
            code::POLICY_UNAVAILABLE,
            "This provider does not support feedback uploads.",
        ))))
    }
    /// The native provider can grant this exact pending approval for the life of its session.
    fn can_allow_for_session(&self, _session_id: &str, _request_id: &str) -> bool {
        false
    }
    /// A standing decision already covers this pending action in this native thread.
    fn has_session_approval(&self, _session_id: &str, _request_id: &str) -> bool {
        false
    }
    /// The provider accepts user feedback in the rejection of this exact pending approval.
    fn supports_rejection_feedback(&self, _session_id: &str, _request_id: &str) -> bool {
        false
    }
    fn respond(&self, params: RespondParams) -> BoxFuture<'static, HarnessResult<()>>;
    /// End the session for good: a graceful stop, then for a process SIGTERM to its group and,
    /// after `grace`, killing the group. Idempotent.
    fn terminate(&self, grace: Duration) -> BoxFuture<'static, ()>;
    /// The actual mode and flags when managed requirements narrowed the launch.
    fn effective_launch(&self) -> Option<(AccessMode, Vec<String>)> {
        None
    }
    /// Recent diagnostics (stderr of a process), with secrets masked.
    fn diagnostics(&self) -> String;
    fn is_running(&self) -> bool {
        true
    }
    /// Provider-native children that can continue after the parent turn completes.
    fn has_running_subagents(&self) -> bool {
        false
    }
    fn supports_goals(&self) -> bool {
        false
    }
    /// Handle a standalone goal command and report whether inherited context was used.
    fn goal_prompt(
        &self,
        _params: &PromptParams,
        _history_prefix: &str,
    ) -> Option<BoxFuture<'static, HarnessResult<bool>>> {
        None
    }
    /// Make room for a queued user message if native goal continuation owns this turn.
    fn yield_goal(
        &self,
        _next_prompt: Option<&str>,
    ) -> Option<BoxFuture<'static, HarnessResult<()>>> {
        None
    }
    /// Pause any goal owned by this process before Stop terminates it.
    fn pause_goal_on_stop(&self) -> Option<BoxFuture<'static, HarnessResult<Option<HarnessGoal>>>> {
        None
    }
    /// Whether a goal was paused to let the next prompt run.
    fn goal_resume_pending(&self) -> bool {
        false
    }
    fn set_goal_resume_pending(&self, _pending: bool) {}
}
