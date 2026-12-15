//! HoH additions. Open design decisions are documented in PORT_NOTES.md.
use crate::{
    ApprovalOutcome, JsonObject, SecretString, SessionEvent, SessionInteractionMode,
    WorkingDirectoryRootIdentity, choices,
    object, optional,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KimiStopGeneration {
    pub source: String,
    pub generation: u64,
}

impl KimiStopGeneration {
    pub const FIELD: &str = "kimiStopGeneration";

    pub fn from_params(params: &Value) -> Result<Option<Self>, &'static str> {
        let Some(value) = params.get(Self::FIELD) else {
            return Ok(None);
        };
        let invalid = "Invalid Kimi Stop generation";
        let stamp = Self::deserialize(value).map_err(|_| invalid)?;
        if stamp.source.trim().is_empty()
            || stamp.source.len() > 128
            || stamp.generation > 9_007_199_254_740_991
        {
            return Err(invalid);
        }
        Ok(Some(stamp))
    }
}

/// Window stop/admission identity shared by every executor. It is deliberately an
/// optional prompt field so ordinary SDK prompt callers keep their existing contract.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StopGeneration {
    pub source: String,
    pub generation: u64,
    pub run_id: String,
    #[serde(default)]
    pub hold_queue: bool,
}

impl StopGeneration {
    pub const FIELD: &str = "hohStopGeneration";

    pub fn from_params(params: &Value) -> Result<Option<Self>, &'static str> {
        let Some(value) = params.get(Self::FIELD) else {
            return Ok(None);
        };
        let invalid = "Invalid Stop generation";
        let stamp = Self::deserialize(value).map_err(|_| invalid)?;
        if stamp.source.trim().is_empty()
            || stamp.source.len() > 128
            || stamp.generation > 9_007_199_254_740_991
            || stamp.run_id.trim().is_empty()
            || stamp.run_id.len() > 256
        {
            return Err(invalid);
        }
        Ok(Some(stamp))
    }
}

object!(IdParams { id: String });
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueuedMessageCancelParams {
    pub session_id: String,
    pub message_id: String,
}
object!(QueuedMessageCancelResult { cancelled: bool });
object!(SessionForceStopParams {
    session_id: String,
    message_id: String
});
choices!(SessionForceStopOutcome { Released => "released", Releasing => "releasing", Superseded => "superseded" });
object!(SessionForceStopResult {
    outcome: SessionForceStopOutcome
});
optional!(SessionQueueResumeParams {
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    message_id: Option<String>,
});
object!(SessionQueueResumeResult { resumed: bool });
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorCommandOutputParams {
    pub session_id: String,
    pub turn: u64,
    pub call_id: String,
}
object!(CommandOutputSnapshot { text: String, truncated: bool });
object!(ExecutorCommandOutputResult { output: Option<CommandOutputSnapshot> });
object!(JobOutputParams {
    id: String,
    session_id: String,
    from: f64
});
object!(JobKillParams {
    id: String,
    session_id: String
});
choices!(JobOutputChannel { Stdout => "stdout", Stderr => "stderr", Log => "log" });
optional!(JobOutputChunk {
    at: u64, text: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    channel: Option<JobOutputChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    gap_before: Option<bool>,
});
object!(JobOutputResult { chunks: Vec<JobOutputChunk>, next: u64, lossy: bool });
choices!(JobKillOutcome { Requested => "requested", AlreadyFinished => "already-finished" });
object!(JobKillResult {
    outcome: JobKillOutcome
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentStopParams {
    pub session_id: String,
    pub task_id: String,
    pub tool_use_id: String,
}
object!(SubagentStopResult { stopped: bool });
object!(IdRev {
    id: String,
    rev: u64
});
object!(SessionIdResult { session_id: String });
optional!(SessionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    headers_only: Option<bool>,
});
object!(SessionSideChat {
    parent_session_id: String,
    seed_end_seq: u64
});
optional!(SessionDelegation {
    parent_session_id: String,
    root_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    model_initiated: Option<bool>,
});
object!(SessionForkOrigin {
    parent_session_id: String,
    root_session_id: String,
    source_turn_end_seq: u64
});
choices!(SessionChatTitleKind { Pending => "pending", Automatic => "automatic", Manual => "manual" });
object!(SessionChatTitle {
    kind: SessionChatTitleKind,
    title: String
});
optional!(SessionChatTitleSetParams {
    session_id: String,
    chat_title: SessionChatTitle,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    cancellation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    expected_seq: Option<u64>,
});
object!(SessionChatTitleSetResult {
    applied: bool,
    chat_title: SessionChatTitle,
    seq: u64
});
optional!(SessionSummary {
    id: String,
    title: String,
    employee_id: String,
    updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    side_chat: Option<SessionSideChat>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    fork_origin: Option<SessionForkOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    delegation: Option<SessionDelegation>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    chat_title: Option<SessionChatTitle>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    chat_title_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    chat_title_read: Option<bool>,
});
optional!(SessionListResult {
    sessions: Vec<SessionSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    inventory_complete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    inventory_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<SessionListDiagnostic>,
});
optional!(SessionListDiagnostic {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    id: Option<String>,
    state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recovery_candidates: Vec<SessionRecoveryCandidate>,
});
object!(SessionRecoveryCandidate {
    copy_number: u32,
    version: String,
    created_at: i64,
    format_version: u64,
    size_bytes: u64,
});
object!(SessionRecoveryRestoreParams {
    session_id: String,
    version: String,
});
object!(SessionRecoveryRestoreResult { session_id: String });
object!(SessionTrashRestoreParams { entry_id: String });
object!(SessionTrashEntry {
    entry_id: String,
    id: String,
    created_at: u64
});
object!(SessionTrashListResult { entries: Vec<SessionTrashEntry> });
optional!(SessionEventsParams {
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    after_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    tail: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    fragment_offset: Option<usize>,
    limit: u32,
});
optional!(SessionEventFragment {
    seq: u64,
    offset: usize,
    total_bytes: usize,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    sha256: Option<String>,
});
impl SessionEventFragment {
    pub fn checksum(json: &str) -> String {
        use sha2::{Digest, Sha256};
        crate::approval::hex(&Sha256::digest(json.as_bytes()))
    }
}
optional!(SessionEventsResult {
    events: Vec<SessionEvent>,
    next_seq: i64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::present"
    )]
    has_more: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    fragment: Option<SessionEventFragment>,
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SessionImportSource {
    Local { provider: String, cursor: String },
    File { text: crate::SecretString },
}
object!(SessionImportScanParams {
    source: SessionImportSource
});
object!(SessionImportCandidate {
    provider: String,
    title: String,
    folder: String,
    updated_at: i64,
    messages: u64,
    fingerprint: String,
    locator: String
});
object!(SessionImportScanResult {
    candidates: Vec<SessionImportCandidate>, next_cursor: String, skipped: u64
});
object!(SessionImportParams {
    source: SessionImportSource,
    fingerprint: String,
    executor: String,
    model: String
});
object!(SessionImportResult {
    session: SessionSummary,
    created: bool
});
object!(SessionForkForEditParams {
    session_id: String,
    message_id: String,
    target_session_id: String
});
object!(SessionForkForEditResult {
    session_id: String,
    attachments: Vec<Value>
});
optional!(SessionForkSideChatParams {
    session_id: String,
    target_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    include_active_prompt: Option<bool>,
});
object!(SessionForkSideChatResult {
    session_id: String,
    seed_end_seq: u64
});
object!(SessionForkAtTurnParams {
    session_id: String,
    target_session_id: String,
    turn_end_seq: u64,
    title: String
});
object!(SessionForkAtTurnResult {
    session_id: String,
    seed_end_seq: u64
});
object!(SessionDelegateTaskParams {
    session_id: String,
    target_session_id: String,
    parent_message_seq: u64,
    command_id: String,
    executor: String,
    model: String,
    title: String,
    cwd: String
});
optional!(SessionDelegatedCompletionWakeParams {
    session_id: String,
    child_session_id: String,
    child_turn_end_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(with = "String")]
    target_message_id: Option<String>,
});
choices!(DelegatedCompletionWakeStatus {
    Queued => "queued", Steered => "steered", Deferred => "deferred", IdleOnly => "idle-only",
    Unconfirmed => "unconfirmed", Disposed => "disposed"
});
object!(SessionDelegatedCompletionWakeResult { status: DelegatedCompletionWakeStatus });
object!(SessionMergeBackParams {
    session_id: String,
    source_session_id: String,
    source_turn_end_seq: u64,
    command_id: String
});
choices!(EmployeeStatus { Working => "working", Waiting => "waiting", Sleeping => "sleeping" });
choices!(InternetMode { Ask => "ask", Public => "public", Deny => "deny" });
object!(Permissions { internet: InternetMode, domains: Vec<String>, folders: Vec<String>, write_files: bool, programs: bool, program_network: Vec<String>, act_as_user: bool });
object!(EmployeeDraft { name: String, role: String, rules: Vec<String>, task_ids: Vec<String>, permissions: Permissions });
optional!(EmployeePatch {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    task_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    permissions: Option<Permissions>,
});
optional!(Employee {
    id: String, rev: u64, name: String, role: String, rules: Vec<String>, task_ids: Vec<String>,
    permissions: Permissions, status: EmployeeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    next_run_at: Option<u64>,
});
object!(EmployeeCreateParams {
    draft: EmployeeDraft
});
object!(EmployeeUpdateParams {
    id: String,
    patch: EmployeePatch,
    rev: u64
});
object!(MemoryItem {
    item_id: String,
    text: String,
    updated_at: u64
});
optional!(MemoryPutParams {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    item_id: Option<String>,
    text: String,
});
object!(MemoryDeleteParams {
    id: String,
    item_id: String
});
optional!(TaskDraftStartParams {
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
});
object!(TaskDraftStartResult {
    draft_id: String,
    session_id: String
});
choices!(DraftDecision { Yes => "yes", Fix => "fix", Cancel => "cancel" });
optional!(TaskDraftDecideParams {
    draft_id: String, decision: DraftDecision,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    correction: Option<String>,
});
choices!(DraftState { Asking => "asking", Researching => "researching", Building => "building", ExampleReady => "example_ready", Checking => "checking", Saved => "saved", Failed => "failed" });
object!(TaskDraftDecideResult { state: DraftState });
object!(Task {
    id: String,
    title: String,
    description: String,
    version: u64,
    permissions: Permissions,
    active: bool
});
object!(TaskVersion {
    version: u64,
    created_at: u64,
    description: String
});
object!(TaskRollbackParams {
    id: String,
    version: u64
});
optional!(TaskRunParams {
    task_id: String, input: JsonObject,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
});
object!(TaskRunResult {
    run_id: String,
    session_id: String
});
object!(TaskIdParams { task_id: String });
object!(TaskKnowledgeEditParams {
    task_id: String,
    instruction: String
});
object!(KnowledgeSource {
    title: String,
    uri: String
});
object!(TaskKnowledge { rules: Vec<String>, sources: Vec<KnowledgeSource>, artifact_ids: Vec<String> });
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ButtonTarget {
    Task { id: String },
    Prompt { text: String },
}
object!(ButtonInput {
    name: String,
    label: String,
    required: bool
});
optional!(ButtonDraft {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    icon: Option<String>,
    target: ButtonTarget,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    inputs: Option<Vec<ButtonInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
});
optional!(Button {
    id: String, label: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    icon: Option<String>,
    target: ButtonTarget,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    inputs: Option<Vec<ButtonInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
});
optional!(ButtonPatch {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    target: Option<ButtonTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    inputs: Option<Vec<ButtonInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    employee_id: Option<String>,
});
object!(ButtonCreateParams { draft: ButtonDraft });
object!(ButtonUpdateParams {
    id: String,
    patch: ButtonPatch
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum ScheduleTarget {
    Task {
        #[serde(rename = "taskId")]
        task_id: String,
        #[serde(rename = "employeeId")]
        employee_id: String,
    },
    Prompt {
        #[serde(rename = "employeeId")]
        employee_id: String,
        prompt: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ScheduleWhen {
    Once {
        at: u64,
    },
    Interval {
        #[serde(rename = "everyMs")]
        every_ms: u64,
    },
    Cron {
        expression: String,
        timezone: String,
    },
}
object!(ScheduleDraft {
    target: ScheduleTarget,
    when: ScheduleWhen,
    enabled: bool
});
object!(Schedule {
    id: String,
    target: ScheduleTarget,
    when: ScheduleWhen,
    enabled: bool
});
object!(ScheduleCreateParams {
    draft: ScheduleDraft
});
optional!(SchedulePatch {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    target: Option<ScheduleTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    when: Option<ScheduleWhen>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    enabled: Option<bool>,
});
object!(ScheduleUpdateParams {
    id: String,
    patch: SchedulePatch
});
choices!(ScheduleRunStatus { Ok => "ok", Error => "error", Missed => "missed", Running => "running" });
optional!(ScheduleRun {
    run_id: String, scheduled_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    fired_at: Option<u64>,
    status: ScheduleRunStatus,
});
object!(ScheduleCatalogPage { items: Vec<JsonObject>, shown: u64, total: u64, limit: u64, offset: u64 });
object!(ScheduleDeliveryRetention {
    days: u64,
    records: u64
});
optional!(ScheduleDeliveryRecord {
    scheduled_at: String, delivered_at: String, message_id: String, target_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    prompt: Option<String>,
});
optional!(ScheduleDeliveryPage {
    id: String, records: Vec<ScheduleDeliveryRecord>, earlier_records_unavailable: bool,
    earlier_records_pruned: bool, retention: ScheduleDeliveryRetention,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    next_before: Option<String>,
});
choices!(ScheduleResultCode {
    NotFound => "schedule_not_found", CursorNotFound => "delivery_cursor_not_found",
    Conflict => "schedule_conflict", ExecutionPending => "schedule_execution_pending"
});
object!(ScheduleServiceFailure {
    id: String,
    code: ScheduleResultCode
});
object!(ScheduleServiceDelete {
    id: String,
    deleted: bool
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScheduleCatalogResult {
    Page(ScheduleCatalogPage),
    Legacy(Vec<Schedule>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScheduleDeliveryResult {
    Page(ScheduleDeliveryPage),
    Failure(ScheduleServiceFailure),
    Legacy(Vec<ScheduleRun>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScheduleRemoveResult {
    Deleted(ScheduleServiceDelete),
    Failure(ScheduleServiceFailure),
    Legacy(crate::Empty),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum ArtifactListParams {
    Run {
        #[serde(rename = "runId")]
        run_id: String,
    },
    Session {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    Employee {
        #[serde(rename = "employeeId")]
        employee_id: String,
    },
}
object!(Artifact {
    id: String,
    title: String,
    mime: String,
    size: u64,
    created_at: u64
});
optional!(ArtifactReadParams {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    length: Option<u32>,
});
choices!(ArtifactEncoding { Utf8 => "utf8", Base64 => "base64" });
object!(ArtifactReadResult {
    mime: String,
    size: u64,
    encoding: ArtifactEncoding,
    data: String,
    truncated: bool
});
choices!(ArtifactRenderAs { Pages => "pages", Table => "table", Text => "text" });
optional!(ArtifactRenderParams {
    id: String,
    #[serde(rename = "as")]
    r#as: ArtifactRenderAs,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    page: Option<u32>,
});
object!(RenderedPage {
    page: u32,
    mime: String,
    encoding: ArtifactEncoding,
    data: String
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ArtifactRenderResult {
    Pages {
        pages: Vec<RenderedPage>,
        #[serde(rename = "totalPages")]
        total_pages: u32,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        truncated: bool,
    },
    Text {
        text: String,
        truncated: bool,
    },
}
optional!(ModelProbeParams {
    base_url: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    api_key: Option<SecretString>
});
optional!(ModelProbeResult {
    ok: bool,
    latency_ms: u64,
    tool_calls: bool,
    models: Vec<String>,
    #[serde(default)]
    model_listed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<ModelProbeError>
});
object!(ModelProbeError {
    code: String,
    message: String
});

pub const SECRETARY_PROPOSE_METHOD: &str = "hoh/model/secretary/propose";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretaryProposeParams {
    #[serde(deserialize_with = "secretary_message")]
    #[schemars(length(min = 1, max = 4096))]
    pub message: String,
    #[serde(deserialize_with = "secretary_instructions")]
    #[schemars(length(max = 12288))]
    pub instructions: String,
    pub context: JsonObject,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretaryProposeResult {
    #[serde(deserialize_with = "secretary_text")]
    #[schemars(length(min = 1, max = 49152))]
    pub text: String,
}

fn secretary_message<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let message = String::deserialize(d)?;
    if message.trim().is_empty() || message.len() > 4 * 1024 {
        return Err(serde::de::Error::custom(
            "secretary message must contain 1–4096 bytes",
        ));
    }
    Ok(message)
}

fn secretary_instructions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let instructions = String::deserialize(d)?;
    if instructions.len() > 12 * 1024 {
        return Err(serde::de::Error::custom(
            "secretary instructions exceed 12 KiB",
        ));
    }
    Ok(instructions)
}

fn secretary_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    if text.trim().is_empty() || text.len() > 48 * 1024 {
        return Err(serde::de::Error::custom(
            "secretary response must contain 1–49152 bytes",
        ));
    }
    Ok(text)
}

object!(ModelSettings {
    base_url: String,
    model: String
});
choices!(Theme { Light => "light", Dark => "dark", System => "system" });
object!(ViewSettings {
    theme: Theme,
    font_size: u32
});
optional!(Settings {
    model: ModelSettings,
    security: Permissions,
    view: ViewSettings,
    #[serde(default, skip_serializing_if = "is_false")]
    model_recovery_required: bool
});
fn is_false(value: &bool) -> bool {
    !value
}
optional!(SettingsSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    model: Option<ModelSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    security: Option<Permissions>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    view: Option<ViewSettings>,
});
// `unassessed`: nothing judged how risky the action is (a request of an external executor the
// classifier could not weigh); the window says so instead of showing a risk.
choices!(Risk { Low => "low", Medium => "medium", High => "high", Unassessed => "unassessed" });
object!(SecurityModel {
    local: bool,
    host: String
});
object!(EgressSummary {
    domain: String,
    count: u64,
    last_at: u64
});
object!(PermissionSummary {
    employee_id: String,
    permissions: Permissions
});
optional!(ApprovalSummary {
    approval_id: String, session_id: String, risk: Risk, human_text: String, action_hash: String,
    created_at: u64, expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    outcome: Option<ApprovalOutcome>,
});
object!(SecuritySummary { model: SecurityModel, egress: Vec<EgressSummary>, permissions: Vec<PermissionSummary>, approvals: Vec<ApprovalSummary> });
choices!(ChangeKind { Created => "created", Updated => "updated", Deleted => "deleted" });
object!(EmployeeChanged {
    id: String,
    rev: u64,
    change: ChangeKind
});
object!(TaskChanged {
    id: String,
    version: u64,
    change: ChangeKind
});
optional!(TaskDraftState {
    draft_id: String, state: DraftState,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    error: Option<String>,
});
object!(TaskExample {
    draft_id: String,
    input: JsonObject,
    artifact_id: String
});
object!(ScheduleFired {
    id: String,
    run_id: String,
    scheduled_at: u64,
    fired_at: u64
});
object!(ScheduleChanged {
    id: String,
    change: ChangeKind
});
object!(ArtifactPresented {
    artifact_id: String,
    title: String,
    mime: String,
    run_id: String,
    session_id: String
});
optional!(ApprovalPending {
    approval_id: String,
    session_id: String,
    risk: Risk,
    human_text: String,
    expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    details: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    can_allow_for_session: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    supports_rejection_feedback: bool,
});
object!(ApprovalResolved {
    approval_id: String,
    outcome: ApprovalOutcome
});
object!(SecurityEgress {
    domain: String,
    employee_id: String,
    size: u64,
    at: u64
});
optional!(HostApprovalRequest {
    session_id: String, tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    reason: Option<String>,
    /// What the window shows folded away: the raw command of a bash approval. Not part of
    /// `action`, so not part of `actionHash` or the decision MAC; the host closes secret parts
    /// of addresses in it as it does in `reason`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    details: Option<String>,
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.:-]+$"))]
    approval_id: String,
    risk: Risk,
    #[schemars(length(min = 1, max = 4096))]
    human_text: String,
    #[schemars(length(min = 64, max = 64), regex(pattern = "^[0-9a-f]{64}$"))]
    action_hash: String,
    #[schemars(range(min = 1, max = 9007199254740991u64))]
    expires_at: u64,
    action: Value,
});
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostApprovalDecision {
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_.:-]+$"))]
    pub approval_id: String,
    pub outcome: ApprovalOutcome,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::present"
    )]
    #[schemars(required)]
    pub feedback: Option<SecretString>,
    /// Fresh signature deadline for a tool decision made in a still-open chat.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::present"
    )]
    #[schemars(required, range(min = 1, max = 9007199254740991u64))]
    pub renewed_expires_at: Option<u64>,
    #[schemars(length(min = 64, max = 64), regex(pattern = "^[0-9a-f]{64}$"))]
    pub mac: String,
}
impl std::fmt::Debug for HostApprovalDecision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostApprovalDecision")
            .field("approval_id", &self.approval_id)
            .field("outcome", &self.outcome)
            .field("mac", &"[REDACTED]")
            .finish()
    }
}
object!(ModelKeySetParams {
    api_key: crate::SecretString,
    base_url: String
});
choices!(SetupInternetMode { Ask => "ask", Public => "public" });
object!(SettingsRulesSetParams {
    internet: SetupInternetMode,
    folder: String
});
// External agent harnesses in the window (HOH-18): the access mode of an executor (Claude Code),
// chosen only by the user; discovery and the choice of the executor that new chats go to.
choices!(ExecutorAccessMode { Confirm => "confirm", Full => "full" });
// Exact T3 runtime mode. `ExecutorAccessMode` remains the downgrade-safe two-value projection
// used by older hosts and by the privileged approval copy; each executor translates the middle
// choices to its native spelling (`auto-accept-edits` for Codex, `acceptEdits` for Claude).
choices!(ExecutorRuntimeMode {
    Confirm => "confirm",
    AutoAcceptEdits => "auto-accept-edits",
    Auto => "auto",
    Full => "full"
});
// A running Plan is a Claude process policy, not a selectable access/set value.
choices!(ExecutorRunningRuntimeMode {
    Confirm => "confirm",
    AutoAcceptEdits => "auto-accept-edits",
    Auto => "auto",
    Full => "full",
    Plan => "plan"
});
choices!(ExecutorVersionStatus { Supported => "supported", Unsupported => "unsupported", Unknown => "unknown" });
choices!(ExecutorAuth { Authenticated => "authenticated", Unauthenticated => "unauthenticated", Unknown => "unknown" });
object!(ExecutorParams { executor: String });
object!(ExecutorTrustGetParams {
    executor: String,
    cwd: String
});
object!(ExecutorTrustSetParams {
    executor: String,
    cwd: String,
    trust: bool
});
object!(ExecutorTrustResult {
    executor: String,
    cwd: String,
    trusted: bool,
    changed: bool
});
pub const EXECUTOR_TITLE_PROMPT_MAX_CHARS: usize = 16 * 1024;

fn title_prompt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let prompt = String::deserialize(deserializer)?;
    if prompt.chars().count() > EXECUTOR_TITLE_PROMPT_MAX_CHARS {
        return Err(serde::de::Error::custom("title prompt is too long"));
    }
    Ok(prompt)
}

fn title_cancellation_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    if !(1..=128).contains(&id.chars().count()) {
        return Err(serde::de::Error::custom(
            "invalid title cancellation ID length",
        ));
    }
    Ok(id)
}

fn optional_title_cancellation_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    title_cancellation_id(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorTitleGenerateParams {
    pub executor: String,
    #[serde(deserialize_with = "title_prompt")]
    #[schemars(length(max = 16384))]
    pub prompt: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::present"
    )]
    #[schemars(with = "String")]
    pub session_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_title_cancellation_id"
    )]
    #[schemars(with = "String", length(min = 1, max = 128))]
    pub cancellation_id: Option<String>,
}
object!(ExecutorTitleGenerateResult { title: String });
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorTitleCancelParams {
    #[serde(deserialize_with = "title_cancellation_id")]
    #[schemars(length(min = 1, max = 128))]
    pub cancellation_id: String,
}
object!(ExecutorTitleCancelResult { cancelled: bool });
object!(ExecutorSessionRestartResult { restarted: bool });
object!(ExecutorPromptSuggestionParams { session_id: String, turn_end_seq: u64 });
optional!(ExecutorPromptSuggestionResult {
    #[schemars(required)]
    text: Option<String>,
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorFeedbackUploadParams {
    pub session_id: String,
    pub native_session_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::present"
    )]
    #[schemars(with = "String")]
    pub reason: Option<String>,
}
object!(ExecutorFeedbackUploadResult {
    feedback_id: String
});
optional!(ExecutorAccessSetParams {
    executor: String,
    mode: ExecutorAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    runtime_mode: Option<ExecutorRuntimeMode>,
});
optional!(ExecutorAccessSetResult {
    executor: String,
    mode: ExecutorAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    runtime_mode: Option<ExecutorRuntimeMode>,
});
object!(ExecutorEffectiveAccess {
    mode: ExecutorAccessMode,
    flags: Vec<String>,
    text: String
});
object!(ExecutorSelection {
    executor: Option<String>,
    model: Option<String>
});
// `hoh/executor/access/get`: the executor's mode, and with `sessionId` also what one open
// conversation runs with.
optional!(ExecutorAccessGetParams {
    executor: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    session_id: Option<String>,
});
// What one conversation runs with, from its own binding in the engine (not from the choice for
// new chats). `executor` is null for a conversation the agent loop drives; then `model`, `mode`
// and `running` are null and `pending` is false.
optional!(ExecutorSessionAccess {
    executor: Option<String>,
    model: Option<String>,
    privacy: Option<String>,
    mode: Option<ExecutorAccessMode>,
    running: Option<ExecutorAccessMode>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    runtime_mode: Option<ExecutorRuntimeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    running_runtime_mode: Option<ExecutorRunningRuntimeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    running_interaction_mode: Option<SessionInteractionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    builtin: Option<bool>,
    pending: bool
});
optional!(ExecutorAccessGetResult {
    executor: String,
    mode: ExecutorAccessMode,
    effective: ExecutorEffectiveAccess,
    selected: ExecutorSelection,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    session: Option<ExecutorSessionAccess>,
});
object!(ExecutorSelectParams {
    executor: Option<String>,
    model: String
});
optional!(ExecutorEffort {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    description: Option<String>,
});
optional!(ExecutorModel {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    is_default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    effort_levels: Option<Vec<ExecutorEffort>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    default_effort: Option<String>,
});
choices!(ExecutorDiscoveryOperation { Version => "version", Initialize => "initialize" });
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ExecutorDiscoveryFailure {
    Timeout {
        operation: ExecutorDiscoveryOperation,
        #[serde(rename = "timeoutSeconds")]
        timeout_seconds: u64,
    },
    Exit {
        operation: ExecutorDiscoveryOperation,
        #[serde(rename = "exitCode")]
        exit_code: Option<i32>,
    },
}
optional!(ExecutorDiscoverResult {
    executor: String,
    installed: bool,
    version: Option<String>,
    version_status: ExecutorVersionStatus,
    auth: ExecutorAuth,
    models: Vec<ExecutorModel>,
    detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    models_complete: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    failure: Option<ExecutorDiscoveryFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    supported_runtime_modes: Option<Vec<ExecutorRuntimeMode>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    supports_plan_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    supports_fresh_context: Option<bool>,
});
choices!(ExecutorLimitsState {
    Available => "available",
    Unavailable => "unavailable",
    Failed => "failed",
});
object!(ExecutorLimitWindow {
    name: Option<String>,
    remaining_percent: u8,
    window_minutes: Option<u32>,
    resets_at: Option<u64>,
});
object!(ExecutorResetCredits {
    available_count: u32,
    next_credit_id: Option<String>,
    next_expires_at: Option<u64>,
});
optional!(ExecutorLimitsResult {
    state: ExecutorLimitsState,
    windows: Vec<ExecutorLimitWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    reset_credits: Option<ExecutorResetCredits>,
});
optional!(ExecutorLimitsResetParams {
    executor: String,
    idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    credit_id: Option<String>,
});
choices!(ExecutorLimitsResetOutcome {
    Reset => "reset",
    AlreadyRedeemed => "alreadyRedeemed",
    NothingToReset => "nothingToReset",
    NoCredit => "noCredit",
});
object!(ExecutorLimitsResetResult {
    outcome: ExecutorLimitsResetOutcome,
});
// `hoh/executor/commands` (HOH-41): the slash commands and skills the executor itself declares
// for a folder the engine knows (its default one when `cwd` is absent, a project added with
// `hoh/workspace/add`, or the folder of an open conversation), asked before the first turn without
// starting one. Nothing here is read from the executor's files by HoH. The answer names the
// folder it is for.
optional!(ExecutorCommandsParams {
    executor: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    cwd: Option<String>,
});
optional!(ExecutorCommand {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    argument_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    preview_id: Option<String>,
});
optional!(ExecutorCommandsResult {
    executor: String,
    cwd: String,
    commands: Vec<ExecutorCommand>,
    skills: Vec<ExecutorCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::present")]
    #[schemars(required)]
    skills_error: Option<String>,
});
// Read the instruction file recorded by the native skill catalog for this executor and folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorSkillReadParams {
    pub executor: String,
    pub cwd: String,
    pub skill_id: String,
}
object!(ExecutorSkillReadResult { contents: String });
// `hoh/workspace/add` (HOH-41): a folder the person added as a project in the main window; the
// engine keeps it (next to its profile) as a folder `/`, `$` and `@` answer for before the
// project's first conversation. Privileged. The answer is the folder as the engine resolved it.
object!(WorkspaceAddParams { cwd: String });
object!(WorkspaceAddResult { cwd: String });
// The desktop host binds an authorized project folder to its filesystem identity before use.
object!(WorkspaceResolveParams { cwd: String });
object!(WorkspaceResolveResult {
    cwd: String,
    root_identity: WorkingDirectoryRootIdentity
});

object!(WindowTerminalParams {
    session_id: String,
    terminal_id: String,
    request: WindowTerminalRequest
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WindowTerminalRequest {
    Open {
        cols: u16,
        rows: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        expected_cwd: Option<String>,
    },
    Read {
        lease: SecretString,
        after: u64,
    },
    Write {
        lease: SecretString,
        input_base64: SecretString,
    },
    Resize {
        lease: SecretString,
        cols: u16,
        rows: u16,
    },
    Close {
        lease: SecretString,
    },
}

object!(WindowTerminalExit {
    code: Option<i64>,
    signal: Option<String>,
    error: Option<String>
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WindowTerminalResult {
    Opened {
        cwd: String,
        lease: SecretString,
    },
    Output {
        output_base64: SecretString,
        from_byte: u64,
        next_byte: u64,
        exit: Option<WindowTerminalExit>,
    },
    Applied,
}

// `hoh/workspace/entries` (HOH-41): files and folders of a folder the engine knows whose relative
// path matches `query` (the window's `@`), at most `limit` (1..=200) of them. Names and relative
// paths only, never contents.
object!(WorkspaceEntriesParams {
    cwd: String,
    query: String,
    limit: u32
});
choices!(WorkspaceEntryKind { File => "file", Directory => "directory" });
object!(WorkspaceEntry {
    path: String,
    kind: WorkspaceEntryKind
});
object!(WorkspaceEntriesResult {
    entries: Vec<WorkspaceEntry>,
    truncated: bool
});
