use super::*;
use hoh_external_harness::{HarnessGoal, HarnessGoalStatus};

const MAX_OBJECTIVE_CHARS: usize = 4000;
const CONTINUATION_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct GoalState {
    current: Option<HarnessGoal>,
    revision: u64,
    pub(super) diagnostic: Option<String>,
    pub(super) read_on_first_prompt: bool,
    pub(super) activating: bool,
    pub(super) activation_submitted: bool,
    pub(super) follow_up: Option<oneshot::Sender<bool>>,
    pub(super) activation_error: Option<HarnessFailure>,
    /// An ended native turn whose HoH run is waiting for the next native turn.
    pub(super) hold: Option<u64>,
    pub(super) next_hold: u64,
    pub(super) resume_for_prompt: bool,
    pub(super) suspending: bool,
    pub(super) retiring: bool,
    pub(super) awaiting_start: bool,
    pub(super) interrupting: Option<RequestContext>,
}

impl GoalState {
    pub(super) fn active(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|goal| goal.status == HarnessGoalStatus::Active)
    }
}

enum GoalCommand {
    Show,
    Set(String),
    Pause,
    Resume,
    Clear,
}

impl GoalCommand {
    fn validate(&self) -> Result<(), HarnessFailure> {
        if let Self::Set(objective) = self
            && (objective.is_empty() || objective.chars().count() > MAX_OBJECTIVE_CHARS)
        {
            return Err(HarnessFailure::new(
                code::HARNESS,
                "The goal must be between 1 and 4,000 characters.",
            ));
        }
        Ok(())
    }
}

enum GoalCommandResult {
    Message(String),
    Start(Option<String>),
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum GoalMutationOrigin {
    User,
    Automatic,
}

fn goal_command(text: &str) -> Option<GoalCommand> {
    let mut parts = text.trim().splitn(2, char::is_whitespace);
    if parts.next()? != "/goal" {
        return None;
    }
    let argument = parts.next().unwrap_or_default().trim();
    Some(match argument.to_ascii_lowercase().as_str() {
        "" | "edit" => GoalCommand::Show,
        "pause" => GoalCommand::Pause,
        "resume" => GoalCommand::Resume,
        "clear" => GoalCommand::Clear,
        _ => {
            let objective = argument
                .split_once(char::is_whitespace)
                .filter(|(verb, _)| verb.eq_ignore_ascii_case("edit"))
                .map_or(argument, |(_, objective)| objective.trim());
            GoalCommand::Set(objective.to_owned())
        }
    })
}

fn parse_goal(value: &Value) -> Option<HarnessGoal> {
    let objective = value.get("objective")?.as_str()?.trim();
    if objective.is_empty() {
        return None;
    }
    let status = match value.get("status")?.as_str()? {
        "active" => HarnessGoalStatus::Active,
        "paused" => HarnessGoalStatus::Paused,
        "blocked" => HarnessGoalStatus::Blocked,
        "usageLimited" => HarnessGoalStatus::UsageLimited,
        "budgetLimited" => HarnessGoalStatus::BudgetLimited,
        "complete" => HarnessGoalStatus::Complete,
        _ => return None,
    };
    Some(HarnessGoal {
        objective: objective.to_owned(),
        status,
        pause_reason: value
            .get("pauseReason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        tokens_used: value["tokensUsed"].as_u64().unwrap_or_default(),
        token_budget: value["tokenBudget"].as_u64(),
        time_used_seconds: value["timeUsedSeconds"].as_u64().unwrap_or_default(),
    })
}

/// Project a command reply only if no notification has superseded its snapshot.
pub(super) struct PendingGoalObservation {
    revision: Option<u64>,
    method: &'static str,
}

impl PendingGoalObservation {
    pub(super) fn for_request(method: &str, state: &State) -> Option<Self> {
        let method = match method {
            "thread/goal/get" => "thread/goal/get",
            "thread/goal/set" => "thread/goal/set",
            "thread/goal/clear" => "thread/goal/clear",
            _ => return None,
        };
        Some(Self {
            revision: (!state.thread_id.is_empty()).then_some(state.goal.revision),
            method,
        })
    }

    pub(super) fn unsupported(&self, code: Option<i64>, detail: &str) -> bool {
        code == Some(-32601)
            || (code == Some(-32600)
                && ["unknown variant ", "unknown method "]
                    .iter()
                    .any(|prefix| {
                        detail
                            .split_once(prefix)
                            .and_then(|(_, rest)| rest.split_ascii_whitespace().next())
                            .is_some_and(|method| {
                                method.trim_matches(['`', '"', '\'', ',', ':']) == self.method
                            })
                    }))
    }

    pub(super) async fn apply(self, inner: &Inner, result: &Value) {
        let Some(revision) = self.revision else {
            return;
        };
        let goal = if self.method == "thread/goal/clear" {
            if result["cleared"].as_bool().is_none() {
                return;
            }
            None
        } else if let Some(value) = result.get("goal") {
            if value.is_null() {
                None
            } else if let Some(goal) = parse_goal(value) {
                Some(goal)
            } else {
                return;
            }
        } else {
            return;
        };
        observe(inner, goal, Some(revision)).await;
    }
}

pub(super) async fn notification(inner: &Inner, method: &str, params: &Value) {
    let thread_id = lock(&inner.state).thread_id.clone();
    if thread_id.is_empty() || params["threadId"].as_str() != Some(thread_id.as_str()) {
        return;
    }
    let goal = if method == "thread/goal/cleared" {
        None
    } else if let Some(goal) = parse_goal(&params["goal"]) {
        Some(goal)
    } else {
        return;
    };
    observe(inner, goal, None).await;
}

async fn observe(inner: &Inner, goal: Option<HarnessGoal>, revision: Option<u64>) {
    let (changed, terminal) = {
        let mut state = lock(&inner.state);
        if state.closed || revision.is_some_and(|expected| expected != state.goal.revision) {
            return;
        }
        let changed = state.goal.revision == 0 || state.goal.current != goal;
        state.goal.revision += 1;
        state.goal.current.clone_from(&goal);
        (changed, release_hold(&mut state))
    };
    if changed {
        inner.goal_activity.notify_waiters();
        emit_event(inner, HarnessEvent::GoalChanged { goal }).await;
    }
    if let Some(terminal) = terminal {
        emit_event(inner, terminal).await;
    }
}

fn release_hold(state: &mut State) -> Option<HarnessEvent> {
    if state.goal.activating
        || state.goal.suspending
        || state.goal.active()
        || state.goal.hold.is_none()
    {
        return None;
    }
    finish_owned_run(state)
}

pub(super) fn finish_owned_run(state: &mut State) -> Option<HarnessEvent> {
    state.goal.hold = None;
    state.goal.awaiting_start = false;
    let turn_id = state.hoh_turn.take()?;
    let interrupted = std::mem::take(&mut state.interrupt_requested);
    state.interrupt_sent = false;
    Some(if interrupted {
        HarnessEvent::TurnAborted { turn_id }
    } else if let Some(error) = state.goal.activation_error.take() {
        HarnessEvent::TurnFailed { turn_id, error }
    } else {
        HarnessEvent::TurnCompleted { turn_id }
    })
}

pub(super) fn schedule_hold_timeout(inner: &Arc<Inner>, hold: u64) {
    let inner = Arc::downgrade(inner);
    tokio::spawn(async move {
        tokio::time::sleep(CONTINUATION_GRACE).await;
        let Some(inner) = inner.upgrade() else { return };
        if let Err(error) = pause_held_goal(&inner, Some(hold)).await {
            protocol_violation(
                &inner,
                format!("Could not suspend the Codex goal: {}", error.message),
            )
            .await;
        }
    });
}

async fn pause_held_goal(inner: &Arc<Inner>, expected: Option<u64>) -> Result<(), HarnessFailure> {
    let _operations = inner.goal_operations.lock().await;
    {
        let mut state = lock(&inner.state);
        if state.goal.hold.is_none()
            || expected.is_some_and(|hold| state.goal.hold != Some(hold))
            || !state.goal.active()
        {
            return Ok(());
        }
        state.goal.awaiting_start = false;
    }
    suspend_owned_goal(inner, false, GoalMutationOrigin::Automatic).await
}

pub(super) fn should_resume_for_prompt(inner: &Inner) -> bool {
    let state = lock(&inner.state);
    state.goal.resume_for_prompt
        && state.goal.current.as_ref().is_some_and(|goal| {
            matches!(
                goal.status,
                HarnessGoalStatus::Active | HarnessGoalStatus::Paused
            )
        })
}

fn goal_snapshot(result: &Value) -> Result<Option<HarnessGoal>, HarnessFailure> {
    match result.get("goal") {
        Some(Value::Null) => Ok(None),
        Some(goal) if let Some(goal) = parse_goal(goal) => Ok(Some(goal)),
        _ => Err(HarnessFailure::new(
            code::PROTOCOL,
            "Codex did not return a valid goal snapshot",
        )),
    }
}

async fn read_goal(
    inner: &Arc<Inner>,
    thread_id: &str,
) -> Result<Option<HarnessGoal>, HarnessFailure> {
    let result = request(inner, "thread/goal/get", json!({"threadId": thread_id})).await?;
    goal_snapshot(&result)
}

async fn pause_goal(
    inner: &Arc<Inner>,
    thread_id: &str,
    origin: GoalMutationOrigin,
) -> Result<Option<HarnessGoal>, HarnessFailure> {
    let result = request(
        inner,
        "thread/goal/set",
        json!({"threadId": thread_id, "status": "paused", "origin": origin}),
    )
    .await?;
    let goal = goal_snapshot(&result)?;
    if goal
        .as_ref()
        .is_some_and(|goal| goal.status == HarnessGoalStatus::Active)
    {
        return Err(HarnessFailure::new(
            code::PROTOCOL,
            "Codex left the goal active",
        ));
    }
    Ok(goal)
}

struct GoalSuspension {
    goal: Option<HarnessGoal>,
    paused_by_hoh: bool,
}

fn goals_unavailable(error: &HarnessFailure) -> bool {
    error.code == code::POLICY_UNAVAILABLE
        || error.message == "goals feature is disabled"
        || error.message == "sqlite state db unavailable for thread goals"
}

async fn interrupt_goal_turn(
    inner: &Arc<Inner>,
    context: &RequestContext,
) -> Result<(), HarnessFailure> {
    let ended = async {
        loop {
            let activity = inner.goal_activity.notified();
            tokio::pin!(activity);
            activity.as_mut().enable();
            if !context_is_current(&lock(&inner.state), context) {
                return;
            }
            activity.await;
        }
    };
    tokio::select! {
        () = ended => Ok(()),
        result = send_interrupt_if_current(inner, context) => match result {
            Err(error)
                if error.message == "no active turn to interrupt"
                    || error.message.starts_with("expected active turn id ") => Ok(()),
            result => result,
        }
    }
}

async fn suspend_goal(
    inner: &Arc<Inner>,
    thread_id: &str,
    allow_unsupported: bool,
    origin: GoalMutationOrigin,
) -> Result<GoalSuspension, HarnessFailure> {
    let settled = async {
        let mut paused_by_hoh = false;
        loop {
            let activity = inner.goal_activity.notified();
            tokio::pin!(activity);
            activity.as_mut().enable();
            let (context, pending_turn, generation) = {
                let mut state = lock(&inner.state);
                if state.closed {
                    return Err(HarnessFailure::new(
                        code::CLOSED,
                        "Codex app-server is closed",
                    ));
                }
                let current = owned_native_context(&state).ok();
                let pending_turn = current.is_some()
                    || (state.hoh_turn.is_some()
                        && (state.goal.hold.is_none() || state.goal.awaiting_start));
                let context = current.filter(|context| {
                    if state.goal.interrupting.as_ref() == Some(context) {
                        return false;
                    }
                    state.goal.interrupting = Some(context.clone());
                    true
                });
                (context, pending_turn, state.goal.next_hold)
            };
            if let Some(context) = context {
                interrupt_goal_turn(inner, &context).await?;
                continue;
            }
            if pending_turn {
                activity.await;
                continue;
            }

            let goal = match read_goal(inner, thread_id).await {
                Err(error) if allow_unsupported && goals_unavailable(&error) => None,
                result => result?,
            };
            let turn_changed = || {
                let state = lock(&inner.state);
                state.turn_opened || state.goal.next_hold != generation
            };
            if turn_changed() {
                continue;
            }
            let goal = if goal
                .as_ref()
                .is_some_and(|goal| goal.status == HarnessGoalStatus::Active)
            {
                let paused = pause_goal(inner, thread_id, origin).await?;
                paused_by_hoh = paused
                    .as_ref()
                    .is_some_and(|goal| goal.status == HarnessGoalStatus::Paused);
                if turn_changed() {
                    continue;
                }
                paused
            } else {
                goal
            };
            return Ok(GoalSuspension {
                goal,
                paused_by_hoh,
            });
        }
    };
    tokio::time::timeout(inner.request_timeout, settled)
        .await
        .map_err(|_| {
            HarnessFailure::new(code::PROTOCOL, "Codex did not settle the active goal turn")
        })?
}

async fn suspend_owned_goal(
    inner: &Arc<Inner>,
    resume: bool,
    origin: GoalMutationOrigin,
) -> Result<(), HarnessFailure> {
    let thread_id = {
        let mut state = lock(&inner.state);
        state.goal.suspending = true;
        state.thread_id.clone()
    };
    let suspension = suspend_goal(inner, &thread_id, false, origin).await?;
    let resume = resume
        && suspension.paused_by_hoh
        && suspension
            .goal
            .as_ref()
            .is_some_and(|goal| goal.status == HarnessGoalStatus::Paused);
    observe(inner, suspension.goal, None).await;
    {
        let mut state = lock(&inner.state);
        state.goal.resume_for_prompt = resume && !state.interrupt_requested;
        state.goal.retiring = true;
    }
    if !inner.terminated.swap(true, Ordering::SeqCst) {
        inner.supervisor.terminate(Duration::ZERO).await;
    }
    Ok(())
}

impl CodexSession {
    pub(super) async fn prepare_resumed_goal(&self, thread_id: &str) -> Result<(), HarnessFailure> {
        let result = async {
            match read_goal(&self.inner, thread_id).await {
                Ok(Some(goal)) if goal.status == HarnessGoalStatus::Active => {
                    let mut paused =
                        pause_goal(&self.inner, thread_id, GoalMutationOrigin::Automatic).await?;
                    let should_observe = if let Some(goal) = paused.as_mut() {
                        if goal.status == HarnessGoalStatus::Paused {
                            goal.pause_reason = Some("Paused when Atelier restored this chat. Review the current Codex state before continuing; prior access settings remain in force.".into());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if should_observe {
                        observe(&self.inner, paused, None).await;
                    }
                    Ok(())
                }
                Ok(Some(mut goal)) if goal.status == HarnessGoalStatus::Paused => {
                    goal.pause_reason = Some("This goal is paused. Atelier cannot verify why the previous session stopped; review the current Codex state before continuing. Prior access settings remain in force.".into());
                    observe(&self.inner, Some(goal), None).await;
                    Ok(())
                }
                Ok(_) => Ok(()),
                Err(error) if error.message.starts_with("thread not found:") => Ok(()),
                Err(error) => Err(error),
            }
        }
        .await;
        if let Err(error) = result {
            lock(&self.inner.state).goal.diagnostic = Some(if goals_unavailable(&error) {
                "Codex goal controls are unavailable. The chat was restored; update Codex to use /goal.".to_owned()
            } else {
                "The saved goal could not be checked. The chat was restored without changing it.".to_owned()
            });
        }
        Ok(())
    }

    pub(super) async fn pause_held_goal(
        &self,
        expected: Option<u64>,
    ) -> Result<(), HarnessFailure> {
        pause_held_goal(&self.inner, expected).await
    }

    pub(super) async fn read_resumed_goal(&self) -> Result<(), HarnessFailure> {
        let thread_id = {
            let mut state = lock(&self.inner.state);
            if !std::mem::take(&mut state.goal.read_on_first_prompt) {
                return Ok(());
            }
            state.thread_id.clone()
        };
        // Older servers and an unsaved thread may not return goal state.
        if let Err(error) = read_goal(&self.inner, &thread_id).await {
            let mut state = lock(&self.inner.state);
            state.goal.resume_for_prompt = false;
            state.goal.diagnostic = Some(if goals_unavailable(&error) {
                "Codex goal controls are unavailable. The turn will continue without changing the saved goal.".to_owned()
            } else {
                "The saved goal could not be checked. The turn will continue without changing it.".to_owned()
            });
        }
        Ok(())
    }

    pub(super) fn take_goal_diagnostic(&self) -> Option<String> {
        lock(&self.inner.state).goal.diagnostic.take()
    }

    pub(super) fn goal_prompt_impl(
        &self,
        params: &PromptParams,
        history_prefix: &str,
    ) -> Option<BoxFuture<'static, Result<bool, HarnessFailure>>> {
        let command = goal_command(&params.text)?;
        let session = self.owned();
        let params = params.clone();
        let history_prefix = history_prefix
            .strip_suffix("\n\nCurrent user message:\n")
            .unwrap_or(history_prefix)
            .to_owned();
        Some(Box::pin(async move {
            let _operations = session.inner.goal_operations.lock().await;
            let turn_id = params.turn_id.clone();
            match session.run_goal_command(command, &history_prefix).await {
                Ok(GoalCommandResult::Start(objective)) => {
                    let activated = session
                        .activate_native_goal(&turn_id, objective.as_deref())
                        .await?;
                    return Ok(activated || !history_prefix.is_empty());
                }
                Ok(GoalCommandResult::Message(text)) => {
                    emit_event(
                        &session.inner,
                        HarnessEvent::TurnStarted {
                            turn_id: turn_id.clone(),
                        },
                    )
                    .await;
                    emit_event(
                        &session.inner,
                        HarnessEvent::TextFinal {
                            message_id: format!("{turn_id}/goal"),
                            text,
                            parent_item_id: None,
                        },
                    )
                    .await;
                    emit_event(&session.inner, HarnessEvent::TurnCompleted { turn_id }).await;
                }
                Err(error) => {
                    let unsupported = goals_unavailable(&error);
                    if unsupported {
                        emit_event(
                            &session.inner,
                            HarnessEvent::TurnStarted { turn_id: turn_id.clone() },
                        )
                        .await;
                        emit_event(
                            &session.inner,
                            HarnessEvent::TextFinal {
                                message_id: format!("{turn_id}/goal"),
                                text: "Codex goal controls are unavailable. This chat is unchanged; update Codex to use /goal.".to_owned(),
                                parent_item_id: None,
                            },
                        )
                        .await;
                        emit_event(&session.inner, HarnessEvent::TurnCompleted { turn_id }).await;
                    } else {
                        emit_event(&session.inner, HarnessEvent::TurnFailed { turn_id, error }).await;
                    }
                }
            }
            Ok(false)
        }))
    }

    async fn run_goal_command(
        &self,
        command: GoalCommand,
        history_prefix: &str,
    ) -> Result<GoalCommandResult, HarnessFailure> {
        command.validate()?;
        let thread_id = lock(&self.inner.state).thread_id.clone();
        let current = read_goal(&self.inner, &thread_id).await?;
        lock(&self.inner.state).goal.read_on_first_prompt = false;
        use GoalCommandResult::{Message, Start};
        if matches!(command, GoalCommand::Show) {
            return Ok(Message(current.map_or_else(
                || "No goal is set. Use /goal followed by the outcome you want.".to_owned(),
                |goal| format!("Goal {}: {}", goal_label(goal.status), goal.objective),
            )));
        }
        if current.is_none() && !matches!(command, GoalCommand::Set(_)) {
            lock(&self.inner.state).goal.resume_for_prompt = false;
            return Ok(Message("No goal is set.".to_owned()));
        }
        match command {
            GoalCommand::Show => unreachable!(),
            GoalCommand::Clear => {
                self.request(
                    "thread/goal/clear",
                    json!({"threadId": thread_id, "origin": GoalMutationOrigin::User}),
                )
                .await?;
                lock(&self.inner.state).goal.resume_for_prompt = false;
                Ok(Message("Goal cleared.".to_owned()))
            }
            GoalCommand::Pause => {
                let status = current.expect("goal is set").status;
                let message = match status {
                    HarnessGoalStatus::Complete => "The goal is already complete.",
                    HarnessGoalStatus::BudgetLimited => "The goal has reached its token budget.",
                    HarnessGoalStatus::Paused => "Goal paused.",
                    _ => {
                        pause_goal(&self.inner, &thread_id, GoalMutationOrigin::User).await?;
                        "Goal paused."
                    }
                };
                lock(&self.inner.state).goal.resume_for_prompt = false;
                Ok(Message(message.to_owned()))
            }
            GoalCommand::Set(objective) => {
                self.update_goal_turn_settings().await?;
                self.inject_goal_history(&thread_id, history_prefix).await?;
                Ok(Start(Some(objective)))
            }
            GoalCommand::Resume => {
                if current.is_some_and(|goal| goal.status == HarnessGoalStatus::Complete) {
                    lock(&self.inner.state).goal.resume_for_prompt = false;
                    return Ok(Message("The goal is already complete.".to_owned()));
                }
                self.update_goal_turn_settings().await?;
                self.inject_goal_history(&thread_id, history_prefix).await?;
                Ok(Start(None))
            }
        }
    }

    async fn update_goal_turn_settings(&self) -> Result<(), HarnessFailure> {
        self.request("thread/settings/update", self.turn_settings())
            .await?;
        Ok(())
    }

    async fn inject_goal_history(
        &self,
        thread_id: &str,
        history_prefix: &str,
    ) -> Result<(), HarnessFailure> {
        if !history_prefix.is_empty() {
            self.request(
                "thread/inject_items",
                json!({
                    "threadId": thread_id,
                    "items": [{
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": history_prefix}]
                    }]
                }),
            )
            .await?;
        }
        Ok(())
    }

    async fn activate_native_goal(
        &self,
        turn_id: &str,
        objective: Option<&str>,
    ) -> Result<bool, HarnessFailure> {
        let hold = {
            let mut state = lock(&self.inner.state);
            own_turn(&mut state, turn_id)?;
            state.goal.activating = true;
            state.goal.awaiting_start = true;
            state.goal.activation_submitted = true;
            state.goal.next_hold += 1;
            let hold = state.goal.next_hold;
            state.goal.hold = Some(hold);
            hold
        };
        let result = self
            .set_goal_active(objective, GoalMutationOrigin::User)
            .await;
        let activated = matches!(result, Ok(None));
        self.finish_activation(result).await?;
        schedule_hold_timeout(&self.inner, hold);
        Ok(activated)
    }

    pub(super) async fn prompt_then_resume_goal(
        &self,
        params: PromptParams,
    ) -> Result<(), HarnessFailure> {
        let (follow_up, ended) = oneshot::channel();
        self.start_turn(params, Some(follow_up)).await?;
        if ended.await != Ok(true) {
            return Ok(());
        }

        let thread_id = lock(&self.inner.state).thread_id.clone();
        let result = match read_goal(&self.inner, &thread_id).await {
            Ok(Some(goal)) if goal.status == HarnessGoalStatus::Paused => {
                let submit = {
                    let mut state = lock(&self.inner.state);
                    let submit = !state.interrupt_requested;
                    state.goal.activation_submitted = submit;
                    state.goal.awaiting_start = submit;
                    submit
                };
                if submit {
                    self.set_goal_active(None, GoalMutationOrigin::Automatic)
                        .await
                } else {
                    Ok(None)
                }
            }
            Ok(_) => {
                lock(&self.inner.state).goal.resume_for_prompt = false;
                Ok(None)
            }
            Err(error) => Ok(Some(error)),
        };
        self.finish_activation(result).await
    }

    async fn set_goal_active(
        &self,
        objective: Option<&str>,
        origin: GoalMutationOrigin,
    ) -> Result<Option<HarnessFailure>, HarnessFailure> {
        let thread_id = lock(&self.inner.state).thread_id.clone();
        let mut params = json!({"threadId": thread_id, "status": "active", "origin": origin});
        if let Some(objective) = objective {
            params["objective"] = json!(objective);
            params["tokenBudget"] = Value::Null;
        }
        let result = self.request("thread/goal/set", params).await;
        let goal = match result {
            Ok(result) => goal_snapshot(&result)?.ok_or_else(|| {
                HarnessFailure::new(code::PROTOCOL, "Codex returned no goal after activation")
            })?,
            Err(error)
                if matches!(
                    error.code.as_str(),
                    code::HARNESS | code::POLICY_UNAVAILABLE
                ) =>
            {
                return Ok(Some(error));
            }
            Err(error) => return Err(error),
        };
        lock(&self.inner.state).goal.resume_for_prompt = false;
        match goal.status {
            HarnessGoalStatus::Active => Ok(None),
            HarnessGoalStatus::BudgetLimited => Ok(Some(HarnessFailure::new(
                code::HARNESS,
                "The goal has reached its token budget.",
            ))),
            _ => Ok(Some(HarnessFailure::new(
                code::HARNESS,
                format!("Codex left the goal {}.", goal_label(goal.status)),
            ))),
        }
    }

    async fn finish_activation(
        &self,
        result: Result<Option<HarnessFailure>, HarnessFailure>,
    ) -> Result<(), HarnessFailure> {
        let activation_error = match result {
            Ok(error) => error,
            Err(error) => {
                self.terminate_now(Duration::ZERO).await;
                return Err(error);
            }
        };
        let terminal = {
            let mut state = lock(&self.inner.state);
            state.goal.activation_submitted = false;
            state.goal.activating = false;
            if state.goal.activation_error.is_none() {
                state.goal.activation_error = activation_error;
            }
            release_hold(&mut state)
        };
        if let Some(terminal) = terminal {
            emit_event(&self.inner, terminal).await;
        }
        Ok(())
    }

    pub(super) fn pause_goal_on_stop_impl(
        &self,
    ) -> Option<BoxFuture<'static, Result<Option<HarnessGoal>, HarnessFailure>>> {
        let (thread_id, activation_submitted, allow_unsupported) = {
            let mut state = lock(&self.inner.state);
            state.goal.resume_for_prompt = false;
            if state.closed || (state.goal.current.is_none() && state.hoh_turn.is_none()) {
                return None;
            }
            state.interrupt_requested = true;
            state.goal.suspending = true;
            (
                state.thread_id.clone(),
                state.goal.activation_submitted,
                state.goal.current.is_none(),
            )
        };
        let session = self.owned();
        Some(Box::pin(async move {
            if activation_submitted {
                return Err(HarnessFailure::new(
                    code::PROTOCOL,
                    "Codex goal activation was still pending",
                ));
            }
            suspend_goal(
                &session.inner,
                &thread_id,
                allow_unsupported,
                GoalMutationOrigin::Automatic,
            )
            .await
            .map(|suspension| suspension.goal)
        }))
    }

    pub(super) fn yield_goal_impl(
        &self,
        next_prompt: Option<&str>,
    ) -> Option<BoxFuture<'static, Result<(), HarnessFailure>>> {
        if !lock(&self.inner.state).goal.active() {
            return None;
        }
        let command = next_prompt.and_then(goal_command);
        if command.as_ref().is_some_and(|command| {
            matches!(command, GoalCommand::Show) || command.validate().is_err()
        }) {
            return None;
        }
        let session = self.owned();
        Some(Box::pin(async move {
            let _operations = session.inner.goal_operations.lock().await;
            {
                let state = lock(&session.inner.state);
                if !state.goal.active() || state.interrupt_requested {
                    return Ok(());
                }
            }
            let pause = matches!(command, Some(GoalCommand::Pause));
            let resume = !pause && !matches!(command, Some(GoalCommand::Clear));
            let origin = if pause {
                GoalMutationOrigin::User
            } else {
                GoalMutationOrigin::Automatic
            };
            suspend_owned_goal(&session.inner, resume, origin).await
        }))
    }
}

fn goal_label(status: HarnessGoalStatus) -> &'static str {
    match status {
        HarnessGoalStatus::Active => "active",
        HarnessGoalStatus::Paused => "paused",
        HarnessGoalStatus::Blocked => "blocked",
        HarnessGoalStatus::UsageLimited => "usage limit reached",
        HarnessGoalStatus::BudgetLimited => "token budget reached",
        HarnessGoalStatus::Complete => "complete",
    }
}
