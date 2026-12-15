//! Native host approval path. Cryptographic records stay owned by `hoh-protocol`.
use crate::{ApprovalAnswer, ApprovalOutcome, ApprovalRequest};
use futures_util::future::BoxFuture;
use hoh_error::BoxError;
use hoh_kernel::Context;
use hoh_protocol::{
    ApprovalOutcome as ProtocolOutcome, ApprovalPending, ApprovalResolved, HostApprovalDecision,
    HostApprovalRequest, Risk,
};
use hoh_timeout::{AbortSignal, deadline};
use serde_json::{Map, Value, json};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HOST_APPROVAL_LIFETIME: Duration =
    Duration::from_millis(hoh_protocol::approval::MAX_APPROVAL_LIFETIME_MS);
const HOST_APPROVAL_TIMEOUT_CODE: &str = "HOST_APPROVAL_EXPIRED";

/// GLUE-SHIM(2b): the SDK JSON-RPC transport implements this without creating a
/// dependency cycle from user-approval back to the server crate.
pub trait HostApprovalPeer: Send + Sync + 'static {
    fn request(
        &self,
        method: &'static str,
        params: Value,
        signal: Option<AbortSignal>,
    ) -> BoxFuture<'static, Result<Value, BoxError>>;

    fn notify(&self, method: &'static str, params: Value) -> Result<(), BoxError>;
}

#[derive(Clone)]
pub(crate) struct HostApprovalMode {
    key: [u8; 32],
    peer: Arc<dyn HostApprovalPeer>,
}

impl HostApprovalMode {
    pub(crate) fn new(key: [u8; 32], peer: Arc<dyn HostApprovalPeer>) -> Self {
        Self { key, peer }
    }

    pub(crate) async fn resolve(
        &self,
        context: &Context,
        approval: Arc<ApprovalRequest>,
        approval_id: &str,
    ) -> ApprovalAnswer {
        let request = match build_request(&approval, approval_id, now_ms()) {
            Ok(request) => request,
            Err(error) => {
                context
                    .logger()
                    .warn(format!("host approval request was invalid: {error}"));
                return ApprovalOutcome::Unavailable.into();
            }
        };
        self.ask(context, request, approval.signal.as_ref()).await
    }

    /// The pending notification, the signed `approval/request`, the verified answer and the
    /// resolved notification of one request; `signal` is the caller's abort.
    pub(crate) async fn ask(
        &self,
        context: &Context,
        request: HostApprovalRequest,
        signal: Option<&AbortSignal>,
    ) -> ApprovalAnswer {
        let pending = ApprovalPending::from(&request);
        let wait_for_user = hoh_protocol::approval::waits_for_user(&request);
        if !wait_for_user && let Err(error) = self.notify("approval.pending", &pending) {
            context.logger().warn(format!(
                "host approval pending notification failed: {error}"
            ));
            return ApprovalOutcome::Unavailable.into();
        }

        // Zero keeps the upstream abort signal without starting a timer. The
        // host signs a fresh, short-lived decision when the person answers.
        let timeout_ms = if wait_for_user {
            0.0
        } else {
            HOST_APPROVAL_LIFETIME.as_millis() as f64
        };
        let mut deadline = match deadline(signal, timeout_ms, HOST_APPROVAL_TIMEOUT_CODE) {
            Ok(deadline) => deadline,
            Err(error) => {
                context
                    .logger()
                    .warn(format!("host approval deadline failed: {error}"));
                return self.finish(
                    context,
                    &request.approval_id,
                    ApprovalOutcome::Unavailable.into(),
                );
            }
        };
        let params = match serde_json::to_value(&request) {
            Ok(value) => value,
            Err(error) => {
                context.logger().warn(format!(
                    "host approval request serialization failed: {error}"
                ));
                return self.finish(
                    context,
                    &request.approval_id,
                    ApprovalOutcome::Unavailable.into(),
                );
            }
        };
        let answer = self
            .peer
            .request("approval/request", params, Some(deadline.signal.clone()));
        // Register a long-lived prompt in the native broker before publishing the card.
        // A reloading renderer can then always recover it from the broker snapshot.
        if wait_for_user && let Err(error) = self.notify("approval.pending", &pending) {
            context.logger().warn(format!(
                "host approval pending notification failed: {error}"
            ));
            return self.finish(
                context,
                &request.approval_id,
                ApprovalOutcome::Unavailable.into(),
            );
        }
        let reply = tokio::select! {
            biased;
            _ = deadline.signal.cancelled() => ApprovalOutcome::Cancelled.into(),
            answer = answer => self.verify_answer(context, &request, answer),
        };
        deadline.dispose();
        self.finish(context, &request.approval_id, reply)
    }

    /// Ask for one privileged JSON-RPC method call; only `allowed-once` lets it run.
    pub(crate) async fn approve_method(
        &self,
        context: &Context,
        method: &str,
        params: &Value,
        approval_id: String,
    ) -> Result<(), BoxError> {
        let expires_at = now_ms().saturating_add(HOST_APPROVAL_LIFETIME.as_millis() as u64);
        let request = crate::method::build_method_request(method, params, approval_id, expires_at)
            .map_err(|error| format!("{method} cannot be approved: {error}"))?;
        match self.ask(context, request, None).await.outcome {
            ApprovalOutcome::AllowedOnce => Ok(()),
            outcome => Err(format!("{method} was not approved: {}", outcome.as_str()).into()),
        }
    }

    fn verify_answer(
        &self,
        context: &Context,
        request: &HostApprovalRequest,
        answer: Result<Value, BoxError>,
    ) -> ApprovalAnswer {
        let decision = match answer.map_err(|error| error.to_string()).and_then(|value| {
            serde_json::from_value::<HostApprovalDecision>(value).map_err(|error| error.to_string())
        }) {
            Ok(decision) => decision,
            Err(error) => {
                context
                    .logger()
                    .warn(format!("host approval answer was unavailable: {error}"));
                return ApprovalOutcome::Unavailable.into();
            }
        };
        if let Err(error) =
            hoh_protocol::approval::verify_decision(&self.key, request, &decision, now_ms())
        {
            context
                .logger()
                .warn(format!("host approval answer was rejected: {error}"));
            return ApprovalOutcome::Unavailable.into();
        }
        ApprovalAnswer {
            outcome: from_protocol(decision.outcome),
            feedback: decision.feedback,
        }
    }

    fn finish(
        &self,
        context: &Context,
        approval_id: &str,
        reply: ApprovalAnswer,
    ) -> ApprovalAnswer {
        let resolved = ApprovalResolved {
            approval_id: approval_id.to_owned(),
            outcome: to_protocol(reply.outcome),
        };
        if let Err(error) = self.notify("approval.resolved", &resolved) {
            context.logger().warn(format!(
                "host approval resolved notification failed: {error}"
            ));
        }
        reply
    }

    fn notify<T: serde::Serialize>(
        &self,
        method: &'static str,
        params: &T,
    ) -> Result<(), BoxError> {
        self.peer.notify(method, serde_json::to_value(params)?)
    }
}

/// The prefix of the reason the sandbox's escalation ask carries (`hoh-sandbox`'s
/// `approve_escalation`): `escalate sandbox to {mode}: {justification}`.
const ESCALATION_PREFIX: &str = "escalate sandbox to ";
const MAX_JUSTIFICATION_CHARS: usize = 3600;

/// What the window shows for an escalation ask: built here in English, so that not a word of the
/// model's justification is in `humanText` or `reason`; the justification goes to `details`.
struct EscalationText {
    human_text: String,
    reason: String,
    details: String,
}

fn escalation_text(approval: &ApprovalRequest) -> Option<EscalationText> {
    let rest = approval
        .reason
        .as_deref()?
        .strip_prefix(ESCALATION_PREFIX)?;
    let (mode, justification) = rest.split_once(": ")?;
    let what = if approval.tool_name == "bash" {
        "the command"
    } else {
        "the action"
    };
    // Words for people who never wrote code (HOH-35): no jargon, as the destructive guard
    // words the same escalation.
    let human_text = match mode {
        "danger-full-access" => format!("The assistant asks to run {what} outside its folder"),
        "workspace-write" => {
            format!("The assistant asks to run {what} with write access to its working folder")
        }
        _ => format!("The assistant asks to run {what} with additional permissions"),
    };
    let justification: String = justification
        .chars()
        .take(MAX_JUSTIFICATION_CHARS)
        .collect();
    Some(EscalationText {
        reason: format!("{human_text}. See details for the assistant’s justification"),
        human_text,
        details: format!("Assistant justification: {justification}"),
    })
}

fn build_request(
    approval: &ApprovalRequest,
    approval_id: &str,
    now: u64,
) -> Result<HostApprovalRequest, String> {
    let escalation = escalation_text(approval);
    let reason = match &escalation {
        Some(text) => Some(text.reason.clone()),
        None => approval.reason.clone(),
    };
    let details = match (&approval.details, &escalation) {
        (Some(details), _) => Some(details.clone()),
        (None, Some(text)) => Some(text.details.clone()),
        (None, None) => None,
    };
    let mut params = Map::new();
    params.insert(
        "sessionId".into(),
        Value::String(approval.agent.session().id().to_string()),
    );
    params.insert("toolName".into(), Value::String(approval.tool_name.clone()));
    if let Some(call_id) = &approval.call_id {
        params.insert("callId".into(), Value::String(call_id.to_string()));
    }
    if let Some(reason) = &reason {
        params.insert("reason".into(), Value::String(reason.clone()));
    }
    if approval.wait_for_user && approval.signal.is_some() {
        params.insert("waitForUser".into(), Value::Bool(true));
    }
    if approval.can_allow_for_session {
        params.insert("canAllowForSession".into(), Value::Bool(true));
    }
    if approval.supports_rejection_feedback {
        params.insert("supportsRejectionFeedback".into(), Value::Bool(true));
    }
    let action = json!({"method":"approval/request","params":params});
    let request = HostApprovalRequest {
        session_id: approval.agent.session().id().to_string(),
        tool_name: approval.tool_name.clone(),
        call_id: approval.call_id.as_ref().map(ToString::to_string),
        reason,
        details,
        approval_id: approval_id.to_owned(),
        risk: risk_of(approval),
        human_text: match &escalation {
            Some(text) => text.human_text.clone(),
            None => human_text(approval),
        },
        action_hash: hoh_protocol::approval::action_hash(&action),
        expires_at: now.saturating_add(HOST_APPROVAL_LIFETIME.as_millis() as u64),
        action,
    };
    hoh_protocol::approval::validate_host_request(&request)?;
    Ok(request)
}

/// The key of the display reason that marks a request nothing judged the risk of: a request of an
/// external executor the destructive classifier found harmless or could not weigh. Not a locale.
pub const UNASSESSED_RISK_KEY: &str = "x-risk";

/// Every request is high risk unless its sender says it was not assessed; a request the
/// classifier found dangerous carries no such mark and stays high.
fn risk_of(approval: &ApprovalRequest) -> Risk {
    match approval
        .display_reason
        .as_ref()
        .and_then(|reason| reason.get(UNASSESSED_RISK_KEY))
    {
        Some("unassessed") => Risk::Unassessed,
        _ => Risk::High,
    }
}

fn human_text(approval: &ApprovalRequest) -> String {
    if let Some(text) = approval
        .display_reason
        .as_ref()
        .and_then(|reason| reason.get("en"))
        .map(str::trim)
        .filter(|text| hoh_protocol::approval::validate_human_text(text).is_ok())
    {
        return text.to_owned();
    }
    let fallback = format!("Allow tool action {}?", approval.tool_name);
    if hoh_protocol::approval::validate_human_text(&fallback).is_ok() {
        fallback
    } else {
        "Allow this tool action?".into()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn from_protocol(outcome: ProtocolOutcome) -> ApprovalOutcome {
    match outcome {
        ProtocolOutcome::AllowedOnce => ApprovalOutcome::AllowedOnce,
        ProtocolOutcome::AllowedForSession => ApprovalOutcome::AllowedForSession,
        ProtocolOutcome::Rejected => ApprovalOutcome::Rejected,
        ProtocolOutcome::Cancelled => ApprovalOutcome::Cancelled,
        ProtocolOutcome::Unavailable => ApprovalOutcome::Unavailable,
    }
}

fn to_protocol(outcome: ApprovalOutcome) -> ProtocolOutcome {
    match outcome {
        ApprovalOutcome::AllowedOnce => ProtocolOutcome::AllowedOnce,
        ApprovalOutcome::AllowedForSession => ProtocolOutcome::AllowedForSession,
        ApprovalOutcome::Rejected => ProtocolOutcome::Rejected,
        ApprovalOutcome::Cancelled => ProtocolOutcome::Cancelled,
        ApprovalOutcome::Unavailable => ProtocolOutcome::Unavailable,
    }
}
