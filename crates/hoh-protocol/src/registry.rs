use crate::*;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum VoiceControlParams {
    Start {},
    Detect { pcm: String },
    Speak { text: String },
    Stop {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum VoiceControlResult {
    Ready {},
    Detection { scores: Vec<f32> },
    Audio { wav: String },
    Stopped {},
    Unavailable {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WhisperDictationParams {
    GetSettings {},
    SetSettings {
        #[schemars(length(max = 2048))]
        server_url: String,
    },
    CheckServer {
        #[schemars(length(min = 1, max = 2048))]
        server_url: String,
    },
    Transcribe {
        #[schemars(length(min = 1, max = 2048))]
        server_url: String,
        #[schemars(length(min = 1, max = 12_800_060))]
        wav_base64: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WhisperDictationResult {
    Settings { server_url: Option<String> },
    Checked {},
    Transcript { text: String },
    Error { failure: WhisperDictationFailure },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "camelCase", deny_unknown_fields)]
pub enum WhisperDictationFailure {
    InvalidAddress {},
    SaveFailed {},
    AddressChanged {},
    InvalidAudio {},
    Unreachable {},
    Timeout {},
    ServerRejected { status: u16 },
    InvalidResponse {},
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginInventoryItem {
    pub id: String,
    pub manifest: Value,
    pub status: String,
    pub diagnostic: Option<String>,
    pub data: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    #[serde(rename = "session/prompt")]
    SessionPrompt(SessionPromptParams),
    #[serde(rename = "session/query")]
    SessionQuery(SessionQueryParams),
    #[serde(rename = "session/resume")]
    SessionResume(SessionResumeParams),
    #[serde(rename = "session/wait")]
    SessionWait(SessionWaitParams),
    #[serde(rename = "session/working-directory/get")]
    WorkingDirectoryGet(SessionWorkingDirectoryParams),
    #[serde(rename = "session/working-directory/set")]
    WorkingDirectorySet(SessionWorkingDirectorySetParams),
    #[serde(rename = "session/working-directory/status")]
    WorkingDirectoryStatus(SessionWorkingDirectoryParams),
    #[serde(rename = "session/working-directory/rebind")]
    WorkingDirectoryRebind(SessionWorkingDirectoryRebindParams),
    #[serde(rename = "shutdown")]
    Shutdown,
    #[serde(rename = "session/list")]
    SessionList(SessionListParams),
    #[serde(rename = "session/trash/list")]
    SessionTrashList(Empty),
    #[serde(rename = "session/trash/restore")]
    SessionTrashRestore(SessionTrashRestoreParams),
    #[serde(rename = "session/quarantine")]
    SessionQuarantine(SessionIdParams),
    #[serde(rename = "session/recovery/restore")]
    SessionRecoveryRestore(SessionRecoveryRestoreParams),
    #[serde(rename = "session/events")]
    SessionEvents(SessionEventsParams),
    #[serde(rename = "session/import/scan")]
    SessionImportScan(SessionImportScanParams),
    #[serde(rename = "session/import")]
    SessionImport(SessionImportParams),
    #[serde(rename = "session/fork-for-edit")]
    SessionForkForEdit(SessionForkForEditParams),
    #[serde(rename = "session/attachment/read")]
    SessionAttachmentRead(SessionAttachmentReadParams),
    #[serde(rename = "session/question/attachments/prepare")]
    SessionQuestionAttachmentsPrepare(SessionQuestionAttachmentsPrepareParams),
    #[serde(rename = "session/question/attachments/status")]
    SessionQuestionAttachmentsStatus(SessionQuestionAttachmentsStatusParams),
    #[serde(rename = "session/fork-side-chat")]
    SessionForkSideChat(SessionForkSideChatParams),
    #[serde(rename = "session/fork-at-turn")]
    SessionForkAtTurn(SessionForkAtTurnParams),
    #[serde(rename = "session/delegate-task")]
    SessionDelegateTask(SessionDelegateTaskParams),
    #[serde(rename = "session/delegated-completion/wake")]
    SessionDelegatedCompletionWake(SessionDelegatedCompletionWakeParams),
    #[serde(rename = "session/merge-back")]
    SessionMergeBack(SessionMergeBackParams),
    #[serde(rename = "session/chat-title/set")]
    SessionChatTitleSet(SessionChatTitleSetParams),
    #[serde(rename = "session/cancel")]
    SessionCancel(SessionIdParams),
    #[serde(rename = "session/force-stop")]
    SessionForceStop(SessionForceStopParams),
    #[serde(rename = "session/queue/edit")]
    SessionQueueEdit(SessionQueueEditParams),
    #[serde(rename = "session/queue/resume")]
    SessionQueueResume(SessionQueueResumeParams),
    #[serde(rename = "session/queue/steer")]
    SessionQueueSteer(SessionQueueSteerParams),
    #[serde(rename = "session/delete")]
    SessionDelete(SessionIdParams),
    #[serde(rename = "hoh/employee/list")]
    EmployeeList(Empty),
    #[serde(rename = "hoh/employee/get")]
    EmployeeGet(IdParams),
    #[serde(rename = "hoh/employee/create")]
    EmployeeCreate(EmployeeCreateParams),
    #[serde(rename = "hoh/employee/update")]
    EmployeeUpdate(EmployeeUpdateParams),
    #[serde(rename = "hoh/employee/delete")]
    EmployeeDelete(IdParams),
    #[serde(rename = "hoh/employee/memory/list")]
    EmployeeMemoryList(IdParams),
    #[serde(rename = "hoh/employee/memory/put")]
    EmployeeMemoryPut(MemoryPutParams),
    #[serde(rename = "hoh/employee/memory/delete")]
    EmployeeMemoryDelete(MemoryDeleteParams),
    #[serde(rename = "hoh/employee/open")]
    EmployeeOpen(IdParams),
    #[serde(rename = "hoh/task/draft/start")]
    TaskDraftStart(TaskDraftStartParams),
    #[serde(rename = "hoh/task/draft/decide")]
    TaskDraftDecide(TaskDraftDecideParams),
    #[serde(rename = "hoh/task/list")]
    TaskList(Empty),
    #[serde(rename = "hoh/task/get")]
    TaskGet(IdParams),
    #[serde(rename = "hoh/task/versions")]
    TaskVersions(IdParams),
    #[serde(rename = "hoh/task/rollback")]
    TaskRollback(TaskRollbackParams),
    #[serde(rename = "hoh/task/delete")]
    TaskDelete(IdParams),
    #[serde(rename = "hoh/task/run")]
    TaskRun(TaskRunParams),
    #[serde(rename = "hoh/task/knowledge/get")]
    TaskKnowledgeGet(TaskIdParams),
    #[serde(rename = "hoh/task/knowledge/edit")]
    TaskKnowledgeEdit(TaskKnowledgeEditParams),
    #[serde(rename = "hoh/button/list")]
    ButtonList(Empty),
    #[serde(rename = "hoh/button/create")]
    ButtonCreate(ButtonCreateParams),
    #[serde(rename = "hoh/button/update")]
    ButtonUpdate(ButtonUpdateParams),
    #[serde(rename = "hoh/button/delete")]
    ButtonDelete(IdParams),
    #[serde(rename = "hoh/schedule/list")]
    ScheduleList(Empty),
    #[serde(rename = "hoh/schedule/create")]
    ScheduleCreate(ScheduleCreateParams),
    #[serde(rename = "hoh/schedule/update")]
    ScheduleUpdate(ScheduleUpdateParams),
    #[serde(rename = "hoh/schedule/delete")]
    ScheduleDelete(IdParams),
    #[serde(rename = "hoh/schedule/run-now")]
    ScheduleRunNow(IdParams),
    #[serde(rename = "hoh/schedule/history")]
    ScheduleHistory(IdParams),
    #[serde(rename = "hoh/queued-message/cancel")]
    QueuedMessageCancel(QueuedMessageCancelParams),
    #[serde(rename = "hoh/jobs/output")]
    JobOutput(JobOutputParams),
    #[serde(rename = "hoh/jobs/kill")]
    JobKill(JobKillParams),
    #[serde(rename = "hoh/subagent/stop")]
    SubagentStop(SubagentStopParams),
    #[serde(rename = "hoh/artifact/list")]
    ArtifactList(ArtifactListParams),
    #[serde(rename = "hoh/artifact/read")]
    ArtifactRead(ArtifactReadParams),
    #[serde(rename = "hoh/artifact/render")]
    ArtifactRender(ArtifactRenderParams),
    #[serde(rename = "hoh/model/key/set")]
    ModelKeySet(ModelKeySetParams),
    #[serde(rename = "hoh/settings/rules/set")]
    SettingsRulesSet(SettingsRulesSetParams),
    #[serde(rename = "hoh/model/probe")]
    ModelProbe(ModelProbeParams),
    #[serde(rename = "hoh/model/secretary/propose")]
    SecretaryPropose(SecretaryProposeParams),
    #[serde(rename = "hoh/plugins/list")]
    PluginsList(PluginListParams),
    #[serde(rename = "hoh/voice/whisper")]
    WhisperDictation(WhisperDictationParams),
    #[serde(rename = "hoh/voice/control")]
    VoiceControl(VoiceControlParams),
    #[serde(rename = "hoh/settings/get")]
    SettingsGet(Empty),
    #[serde(rename = "hoh/settings/set")]
    SettingsSet(SettingsSetParams),
    #[serde(rename = "hoh/security/summary")]
    SecuritySummary(Empty),
    #[serde(rename = "hoh/executor/discover")]
    ExecutorDiscover(ExecutorParams),
    #[serde(rename = "hoh/executor/limits")]
    ExecutorLimits(ExecutorParams),
    #[serde(rename = "hoh/executor/limits/reset")]
    ExecutorLimitsReset(ExecutorLimitsResetParams),
    #[serde(rename = "hoh/executor/select")]
    ExecutorSelect(ExecutorSelectParams),
    #[serde(rename = "hoh/executor/access/get")]
    ExecutorAccessGet(ExecutorAccessGetParams),
    #[serde(rename = "hoh/executor/access/set")]
    ExecutorAccessSet(ExecutorAccessSetParams),
    #[serde(rename = "hoh/executor/session/restart")]
    ExecutorSessionRestart(SessionIdParams),
    #[serde(rename = "hoh/executor/feedback/upload")]
    ExecutorFeedbackUpload(ExecutorFeedbackUploadParams),
    #[serde(rename = "hoh/executor/prompt-suggestion")]
    ExecutorPromptSuggestion(ExecutorPromptSuggestionParams),
    #[serde(rename = "hoh/executor/trust/get")]
    ExecutorTrustGet(ExecutorTrustGetParams),
    #[serde(rename = "hoh/executor/trust/set")]
    ExecutorTrustSet(ExecutorTrustSetParams),
    #[serde(rename = "hoh/executor/commands")]
    ExecutorCommands(ExecutorCommandsParams),
    #[serde(rename = "hoh/executor/command-output")]
    ExecutorCommandOutput(ExecutorCommandOutputParams),
    #[serde(rename = "hoh/executor/skill/read")]
    ExecutorSkillRead(ExecutorSkillReadParams),
    #[serde(rename = "hoh/workspace/entries")]
    WorkspaceEntries(WorkspaceEntriesParams),
    #[serde(rename = "hoh/workspace/add")]
    WorkspaceAdd(WorkspaceAddParams),
    #[serde(rename = "hoh/workspace/resolve")]
    WorkspaceResolve(WorkspaceResolveParams),
    #[serde(rename = "hoh/terminal")]
    WindowTerminal(WindowTerminalParams),
    #[serde(rename = "hoh/executor/title/generate")]
    ExecutorTitleGenerate(ExecutorTitleGenerateParams),
    #[serde(rename = "hoh/executor/title/cancel")]
    ExecutorTitleCancel(ExecutorTitleCancelParams),
    #[serde(rename = "approval/request")]
    ApprovalRequest(ApprovalRequestParams),
    #[serde(rename = "user-question/ask")]
    UserQuestionAsk(SdkUserQuestionRequest),
}
impl Request {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Initialize(_) => "initialize",
            Self::SessionPrompt(_) => "session/prompt",
            Self::SessionQuery(_) => "session/query",
            Self::SessionResume(_) => "session/resume",
            Self::SessionWait(_) => "session/wait",
            Self::WorkingDirectoryGet(_) => "session/working-directory/get",
            Self::WorkingDirectorySet(_) => "session/working-directory/set",
            Self::WorkingDirectoryStatus(_) => "session/working-directory/status",
            Self::WorkingDirectoryRebind(_) => "session/working-directory/rebind",
            Self::Shutdown => "shutdown",
            Self::SessionList(_) => "session/list",
            Self::SessionTrashList(_) => "session/trash/list",
            Self::SessionTrashRestore(_) => "session/trash/restore",
            Self::SessionQuarantine(_) => "session/quarantine",
            Self::SessionRecoveryRestore(_) => "session/recovery/restore",
            Self::SessionEvents(_) => "session/events",
            Self::SessionImportScan(_) => "session/import/scan",
            Self::SessionImport(_) => "session/import",
            Self::SessionForkForEdit(_) => "session/fork-for-edit",
            Self::SessionAttachmentRead(_) => "session/attachment/read",
            Self::SessionQuestionAttachmentsPrepare(_) => "session/question/attachments/prepare",
            Self::SessionQuestionAttachmentsStatus(_) => "session/question/attachments/status",
            Self::SessionForkSideChat(_) => "session/fork-side-chat",
            Self::SessionForkAtTurn(_) => "session/fork-at-turn",
            Self::SessionDelegateTask(_) => "session/delegate-task",
            Self::SessionDelegatedCompletionWake(_) => "session/delegated-completion/wake",
            Self::SessionMergeBack(_) => "session/merge-back",
            Self::SessionChatTitleSet(_) => "session/chat-title/set",
            Self::SessionCancel(_) => "session/cancel",
            Self::SessionForceStop(_) => "session/force-stop",
            Self::SessionQueueEdit(_) => "session/queue/edit",
            Self::SessionQueueResume(_) => "session/queue/resume",
            Self::SessionQueueSteer(_) => "session/queue/steer",
            Self::SessionDelete(_) => "session/delete",
            Self::EmployeeList(_) => "hoh/employee/list",
            Self::EmployeeGet(_) => "hoh/employee/get",
            Self::EmployeeCreate(_) => "hoh/employee/create",
            Self::EmployeeUpdate(_) => "hoh/employee/update",
            Self::EmployeeDelete(_) => "hoh/employee/delete",
            Self::EmployeeMemoryList(_) => "hoh/employee/memory/list",
            Self::EmployeeMemoryPut(_) => "hoh/employee/memory/put",
            Self::EmployeeMemoryDelete(_) => "hoh/employee/memory/delete",
            Self::EmployeeOpen(_) => "hoh/employee/open",
            Self::TaskDraftStart(_) => "hoh/task/draft/start",
            Self::TaskDraftDecide(_) => "hoh/task/draft/decide",
            Self::TaskList(_) => "hoh/task/list",
            Self::TaskGet(_) => "hoh/task/get",
            Self::TaskVersions(_) => "hoh/task/versions",
            Self::TaskRollback(_) => "hoh/task/rollback",
            Self::TaskDelete(_) => "hoh/task/delete",
            Self::TaskRun(_) => "hoh/task/run",
            Self::TaskKnowledgeGet(_) => "hoh/task/knowledge/get",
            Self::TaskKnowledgeEdit(_) => "hoh/task/knowledge/edit",
            Self::ButtonList(_) => "hoh/button/list",
            Self::ButtonCreate(_) => "hoh/button/create",
            Self::ButtonUpdate(_) => "hoh/button/update",
            Self::ButtonDelete(_) => "hoh/button/delete",
            Self::ScheduleList(_) => "hoh/schedule/list",
            Self::ScheduleCreate(_) => "hoh/schedule/create",
            Self::ScheduleUpdate(_) => "hoh/schedule/update",
            Self::ScheduleDelete(_) => "hoh/schedule/delete",
            Self::ScheduleRunNow(_) => "hoh/schedule/run-now",
            Self::ScheduleHistory(_) => "hoh/schedule/history",
            Self::QueuedMessageCancel(_) => "hoh/queued-message/cancel",
            Self::JobOutput(_) => "hoh/jobs/output",
            Self::JobKill(_) => "hoh/jobs/kill",
            Self::SubagentStop(_) => "hoh/subagent/stop",
            Self::ArtifactList(_) => "hoh/artifact/list",
            Self::ArtifactRead(_) => "hoh/artifact/read",
            Self::ArtifactRender(_) => "hoh/artifact/render",
            Self::ModelKeySet(_) => "hoh/model/key/set",
            Self::SettingsRulesSet(_) => "hoh/settings/rules/set",
            Self::ModelProbe(_) => "hoh/model/probe",
            Self::SecretaryPropose(_) => SECRETARY_PROPOSE_METHOD,
            Self::PluginsList(_) => "hoh/plugins/list",
            Self::WhisperDictation(_) => "hoh/voice/whisper",
            Self::VoiceControl(_) => "hoh/voice/control",
            Self::SettingsGet(_) => "hoh/settings/get",
            Self::SettingsSet(_) => "hoh/settings/set",
            Self::SecuritySummary(_) => "hoh/security/summary",
            Self::ExecutorDiscover(_) => "hoh/executor/discover",
            Self::ExecutorLimits(_) => "hoh/executor/limits",
            Self::ExecutorLimitsReset(_) => "hoh/executor/limits/reset",
            Self::ExecutorSelect(_) => "hoh/executor/select",
            Self::ExecutorAccessGet(_) => "hoh/executor/access/get",
            Self::ExecutorAccessSet(_) => "hoh/executor/access/set",
            Self::ExecutorSessionRestart(_) => "hoh/executor/session/restart",
            Self::ExecutorFeedbackUpload(_) => "hoh/executor/feedback/upload",
            Self::ExecutorPromptSuggestion(_) => "hoh/executor/prompt-suggestion",
            Self::ExecutorTrustGet(_) => "hoh/executor/trust/get",
            Self::ExecutorTrustSet(_) => "hoh/executor/trust/set",
            Self::ExecutorCommands(_) => "hoh/executor/commands",
            Self::ExecutorCommandOutput(_) => "hoh/executor/command-output",
            Self::ExecutorSkillRead(_) => "hoh/executor/skill/read",
            Self::WorkspaceEntries(_) => "hoh/workspace/entries",
            Self::WorkspaceAdd(_) => "hoh/workspace/add",
            Self::WorkspaceResolve(_) => "hoh/workspace/resolve",
            Self::WindowTerminal(_) => "hoh/terminal",
            Self::ExecutorTitleGenerate(_) => "hoh/executor/title/generate",
            Self::ExecutorTitleCancel(_) => "hoh/executor/title/cancel",
            Self::ApprovalRequest(_) => "approval/request",
            Self::UserQuestionAsk(_) => "user-question/ask",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params")]
pub enum Notification {
    #[serde(rename = "user-question.cancelled")]
    UserQuestionCancelled(SdkUserQuestionCancelled),
    #[serde(rename = "session.event")]
    SessionEvent(SessionEventNotification),
    #[serde(rename = "session.assistant-stream")]
    SessionAssistantStream(SessionAssistantStreamNotification),
    #[serde(rename = "session.status")]
    SessionStatus(SessionStatusNotification),
    #[serde(rename = "session.query.completed")]
    SessionQueryCompleted(SessionQueryCompleted),
    #[serde(rename = "subagent.started")]
    SubagentStarted(SubagentStartedNotification),
    #[serde(rename = "subagent.finished")]
    SubagentFinished(SubagentFinishedNotification),
    #[serde(rename = "employee.changed")]
    EmployeeChanged(EmployeeChanged),
    #[serde(rename = "task.changed")]
    TaskChanged(TaskChanged),
    #[serde(rename = "task.draft.state")]
    TaskDraftState(TaskDraftState),
    #[serde(rename = "task.example")]
    TaskExample(TaskExample),
    #[serde(rename = "schedule.fired")]
    ScheduleFired(ScheduleFired),
    #[serde(rename = "schedule.changed")]
    ScheduleChanged(ScheduleChanged),
    #[serde(rename = "artifact.presented")]
    ArtifactPresented(ArtifactPresented),
    #[serde(rename = "approval.pending")]
    ApprovalPending(ApprovalPending),
    #[serde(rename = "approval.resolved")]
    ApprovalResolved(ApprovalResolved),
    #[serde(rename = "security.egress")]
    SecurityEgress(SecurityEgress),
}
pub const REQUEST_METHODS: &[&str] = &[
    "initialize",
    "session/prompt",
    "session/query",
    "session/resume",
    "session/wait",
    "session/working-directory/get",
    "session/working-directory/set",
    "session/working-directory/status",
    "session/working-directory/rebind",
    "shutdown",
    "session/list",
    "session/trash/list",
    "session/trash/restore",
    "session/quarantine",
    "session/recovery/restore",
    "session/events",
    "session/import/scan",
    "session/import",
    "session/fork-for-edit",
    "session/attachment/read",
    "session/question/attachments/prepare",
    "session/question/attachments/status",
    "session/fork-side-chat",
    "session/fork-at-turn",
    "session/delegate-task",
    "session/delegated-completion/wake",
    "session/merge-back",
    "session/chat-title/set",
    "session/cancel",
    "session/force-stop",
    "session/queue/edit",
    "session/queue/resume",
    "session/queue/steer",
    "session/delete",
    "hoh/employee/list",
    "hoh/employee/get",
    "hoh/employee/create",
    "hoh/employee/update",
    "hoh/employee/delete",
    "hoh/employee/memory/list",
    "hoh/employee/memory/put",
    "hoh/employee/memory/delete",
    "hoh/employee/open",
    "hoh/task/draft/start",
    "hoh/task/draft/decide",
    "hoh/task/list",
    "hoh/task/get",
    "hoh/task/versions",
    "hoh/task/rollback",
    "hoh/task/delete",
    "hoh/task/run",
    "hoh/task/knowledge/get",
    "hoh/task/knowledge/edit",
    "hoh/button/list",
    "hoh/button/create",
    "hoh/button/update",
    "hoh/button/delete",
    "hoh/schedule/list",
    "hoh/schedule/create",
    "hoh/schedule/update",
    "hoh/schedule/delete",
    "hoh/schedule/run-now",
    "hoh/schedule/history",
    "hoh/queued-message/cancel",
    "hoh/jobs/output",
    "hoh/jobs/kill",
    "hoh/subagent/stop",
    "hoh/artifact/list",
    "hoh/artifact/read",
    "hoh/artifact/render",
    "hoh/model/key/set",
    "hoh/settings/rules/set",
    "hoh/model/probe",
    SECRETARY_PROPOSE_METHOD,
    "hoh/plugins/list",
    "hoh/voice/whisper",
    "hoh/voice/control",
    "hoh/settings/get",
    "hoh/settings/set",
    "hoh/security/summary",
    "hoh/executor/discover",
    "hoh/executor/limits",
    "hoh/executor/limits/reset",
    "hoh/executor/select",
    "hoh/executor/access/get",
    "hoh/executor/access/set",
    "hoh/executor/session/restart",
    "hoh/executor/feedback/upload",
    "hoh/executor/prompt-suggestion",
    "hoh/executor/trust/get",
    "hoh/executor/trust/set",
    "hoh/executor/commands",
    "hoh/executor/command-output",
    "hoh/executor/skill/read",
    "hoh/workspace/entries",
    "hoh/workspace/add",
    "hoh/workspace/resolve",
    "hoh/terminal",
    "hoh/executor/title/generate",
    "hoh/executor/title/cancel",
    "approval/request",
    "user-question/ask",
];
pub const NOTIFICATION_METHODS: &[&str] = &[
    "user-question.cancelled",
    "session.event",
    "session.assistant-stream",
    "session.status",
    "session.query.completed",
    "subagent.started",
    "subagent.finished",
    "employee.changed",
    "task.changed",
    "task.draft.state",
    "task.example",
    "schedule.fired",
    "schedule.changed",
    "artifact.presented",
    "approval.pending",
    "approval.resolved",
    "security.egress",
];
fn admit<T: serde::de::DeserializeOwned>(value: &Value) -> Result<(), String> {
    serde_json::from_value::<T>(value.clone())
        .map(|_| ())
        .map_err(|e| e.to_string())
}
pub fn validate_params(method: &str, value: &Value) -> Result<(), String> {
    match method {
        "initialize" => admit::<InitializeParams>(value),
        "session/prompt" => admit::<SessionPromptParams>(value),
        "session/query" => admit::<SessionQueryParams>(value),
        "session/resume" => admit::<SessionResumeParams>(value),
        "session/wait" => admit::<SessionWaitParams>(value),
        "session/working-directory/get" => admit::<SessionWorkingDirectoryParams>(value),
        "session/working-directory/set" => admit::<SessionWorkingDirectorySetParams>(value),
        "session/working-directory/status" => admit::<SessionWorkingDirectoryParams>(value),
        "session/working-directory/rebind" => admit::<SessionWorkingDirectoryRebindParams>(value),
        "shutdown" => admit::<Empty>(value),
        "session/list" => admit::<SessionListParams>(value),
        "session/trash/list" => admit::<Empty>(value),
        "session/trash/restore" => admit::<SessionTrashRestoreParams>(value),
        "session/quarantine" => admit::<SessionIdParams>(value),
        "session/recovery/restore" => admit::<SessionRecoveryRestoreParams>(value),
        "session/events" => admit::<SessionEventsParams>(value),
        "session/import/scan" => admit::<SessionImportScanParams>(value),
        "session/import" => admit::<SessionImportParams>(value),
        "session/fork-for-edit" => admit::<SessionForkForEditParams>(value),
        "session/attachment/read" => admit::<SessionAttachmentReadParams>(value),
        "session/question/attachments/prepare" => {
            admit::<SessionQuestionAttachmentsPrepareParams>(value)
        }
        "session/question/attachments/status" => {
            admit::<SessionQuestionAttachmentsStatusParams>(value)
        }
        "session/fork-side-chat" => admit::<SessionForkSideChatParams>(value),
        "session/fork-at-turn" => admit::<SessionForkAtTurnParams>(value),
        "session/delegate-task" => admit::<SessionDelegateTaskParams>(value),
        "session/delegated-completion/wake" => admit::<SessionDelegatedCompletionWakeParams>(value),
        "session/merge-back" => admit::<SessionMergeBackParams>(value),
        "session/chat-title/set" => admit::<SessionChatTitleSetParams>(value),
        "session/cancel" | "session/delete" => admit::<SessionIdParams>(value),
        "session/force-stop" => admit::<SessionForceStopParams>(value),
        "session/queue/edit" => admit::<SessionQueueEditParams>(value),
        "session/queue/resume" => admit::<SessionQueueResumeParams>(value),
        "session/queue/steer" => admit::<SessionQueueSteerParams>(value),
        "hoh/employee/list" => admit::<Empty>(value),
        "hoh/employee/get" => admit::<IdParams>(value),
        "hoh/employee/create" => admit::<EmployeeCreateParams>(value),
        "hoh/employee/update" => admit::<EmployeeUpdateParams>(value),
        "hoh/employee/delete" => admit::<IdParams>(value),
        "hoh/employee/memory/list" => admit::<IdParams>(value),
        "hoh/employee/memory/put" => admit::<MemoryPutParams>(value),
        "hoh/employee/memory/delete" => admit::<MemoryDeleteParams>(value),
        "hoh/employee/open" => admit::<IdParams>(value),
        "hoh/task/draft/start" => admit::<TaskDraftStartParams>(value),
        "hoh/task/draft/decide" => admit::<TaskDraftDecideParams>(value),
        "hoh/task/list" => admit::<Empty>(value),
        "hoh/task/get" => admit::<IdParams>(value),
        "hoh/task/versions" => admit::<IdParams>(value),
        "hoh/task/rollback" => admit::<TaskRollbackParams>(value),
        "hoh/task/delete" => admit::<IdParams>(value),
        "hoh/task/run" => admit::<TaskRunParams>(value),
        "hoh/task/knowledge/get" => admit::<TaskIdParams>(value),
        "hoh/task/knowledge/edit" => admit::<TaskKnowledgeEditParams>(value),
        "hoh/button/list" => admit::<Empty>(value),
        "hoh/button/create" => admit::<ButtonCreateParams>(value),
        "hoh/button/update" => admit::<ButtonUpdateParams>(value),
        "hoh/button/delete" => admit::<IdParams>(value),
        "hoh/schedule/list" => admit::<Empty>(value),
        "hoh/schedule/create" => admit::<ScheduleCreateParams>(value),
        "hoh/schedule/update" => admit::<ScheduleUpdateParams>(value),
        "hoh/schedule/delete" => admit::<IdParams>(value),
        "hoh/schedule/run-now" => admit::<IdParams>(value),
        "hoh/schedule/history" => admit::<IdParams>(value),
        "hoh/queued-message/cancel" => admit::<QueuedMessageCancelParams>(value),
        "hoh/jobs/output" => admit::<JobOutputParams>(value),
        "hoh/jobs/kill" => admit::<JobKillParams>(value),
        "hoh/subagent/stop" => admit::<SubagentStopParams>(value),
        "hoh/artifact/list" => admit::<ArtifactListParams>(value),
        "hoh/artifact/read" => admit::<ArtifactReadParams>(value),
        "hoh/artifact/render" => admit::<ArtifactRenderParams>(value),
        "hoh/model/key/set" => admit::<ModelKeySetParams>(value),
        "hoh/settings/rules/set" => admit::<SettingsRulesSetParams>(value),
        "hoh/model/probe" => admit::<ModelProbeParams>(value),
        SECRETARY_PROPOSE_METHOD => admit::<SecretaryProposeParams>(value),
        "hoh/plugins/list" => admit::<PluginListParams>(value),
        "hoh/voice/whisper" => admit::<WhisperDictationParams>(value),
        "hoh/voice/control" => admit::<VoiceControlParams>(value),
        "hoh/settings/get" => admit::<Empty>(value),
        "hoh/settings/set" => admit::<SettingsSetParams>(value),
        "hoh/security/summary" => admit::<Empty>(value),
        "hoh/executor/discover" | "hoh/executor/limits" => admit::<ExecutorParams>(value),
        "hoh/executor/limits/reset" => admit::<ExecutorLimitsResetParams>(value),
        "hoh/executor/select" => admit::<ExecutorSelectParams>(value),
        "hoh/executor/access/get" => admit::<ExecutorAccessGetParams>(value),
        "hoh/executor/access/set" => admit::<ExecutorAccessSetParams>(value),
        "hoh/executor/session/restart" => admit::<SessionIdParams>(value),
        "hoh/executor/feedback/upload" => admit::<ExecutorFeedbackUploadParams>(value),
        "hoh/executor/prompt-suggestion" => admit::<ExecutorPromptSuggestionParams>(value),
        "hoh/executor/trust/get" => admit::<ExecutorTrustGetParams>(value),
        "hoh/executor/trust/set" => admit::<ExecutorTrustSetParams>(value),
        "hoh/executor/commands" => admit::<ExecutorCommandsParams>(value),
        "hoh/executor/command-output" => admit::<ExecutorCommandOutputParams>(value),
        "hoh/executor/skill/read" => admit::<ExecutorSkillReadParams>(value),
        "hoh/workspace/entries" => admit::<WorkspaceEntriesParams>(value),
        "hoh/workspace/add" => admit::<WorkspaceAddParams>(value),
        "hoh/workspace/resolve" => admit::<WorkspaceResolveParams>(value),
        "hoh/terminal" => admit::<WindowTerminalParams>(value),
        "hoh/executor/title/generate" => admit::<ExecutorTitleGenerateParams>(value),
        "hoh/executor/title/cancel" => admit::<ExecutorTitleCancelParams>(value),
        "approval/request" => admit::<ApprovalRequestParams>(value),
        "user-question/ask" => admit::<SdkUserQuestionRequest>(value),
        _ => Err(format!("unknown method: {method}")),
    }
}
fn schedule_catalog_entry(value: &Value) -> bool {
    ["id", "kind", "title", "prompt", "scheduledAt"]
        .into_iter()
        .all(|field| value[field].is_string())
        && matches!(
            value["status"].as_str(),
            Some("active" | "paused" | "ended")
        )
}

pub fn validate_result(method: &str, value: &Value) -> Result<(), String> {
    if matches!(method, "hoh/schedule/update" | "hoh/schedule/run-now")
        && (schedule_catalog_entry(value) || admit::<ScheduleServiceFailure>(value).is_ok())
    {
        return Ok(());
    }
    if method == "user-question/ask" && value.get("cancelled").is_some() {
        return if value.as_object().is_some_and(|v| v.len() == 1) && value["cancelled"] == true {
            Ok(())
        } else {
            Err("cancellation requires only {cancelled:true}".into())
        };
    }
    match method {
        "initialize" => admit::<InitializeResult>(value),
        "session/prompt" => admit::<SessionPromptResult>(value),
        "session/query" => admit::<SessionQueryResult>(value),
        "session/resume" => admit::<Empty>(value),
        "session/wait" => admit::<Empty>(value),
        "session/working-directory/get" => admit::<SessionWorkingDirectoryResult>(value),
        "session/working-directory/set" => admit::<SessionWorkingDirectoryResult>(value),
        "session/working-directory/status" => admit::<SessionWorkingDirectoryStatusResult>(value),
        "session/working-directory/rebind" => admit::<SessionWorkingDirectoryResult>(value),
        "shutdown" => admit::<Empty>(value),
        "session/list" => admit::<SessionListResult>(value),
        "session/trash/list" => admit::<SessionTrashListResult>(value),
        "session/trash/restore" => admit::<SessionIdResult>(value),
        "session/quarantine" => admit::<Empty>(value),
        "session/recovery/restore" => admit::<SessionRecoveryRestoreResult>(value),
        "session/events" => admit::<SessionEventsResult>(value),
        "session/import/scan" => admit::<SessionImportScanResult>(value),
        "session/import" => admit::<SessionImportResult>(value),
        "session/fork-for-edit" => admit::<SessionForkForEditResult>(value),
        "session/attachment/read" => admit::<SessionAttachmentReadResult>(value),
        "session/question/attachments/prepare" => {
            admit::<SessionQuestionAttachmentsPrepareResult>(value)
        }
        "session/question/attachments/status" => {
            admit::<SessionQuestionAttachmentsStatusResult>(value)
        }
        "session/fork-side-chat" => admit::<SessionForkSideChatResult>(value),
        "session/fork-at-turn" => admit::<SessionForkAtTurnResult>(value),
        "session/delegate-task" => admit::<SessionIdResult>(value),
        "session/delegated-completion/wake" => admit::<SessionDelegatedCompletionWakeResult>(value),
        "session/merge-back" => admit::<Empty>(value),
        "session/chat-title/set" => admit::<SessionChatTitleSetResult>(value),
        "session/cancel" | "session/delete" => admit::<Empty>(value),
        "session/force-stop" => admit::<SessionForceStopResult>(value),
        "session/queue/edit" => admit::<SessionQueueEditResult>(value),
        "session/queue/resume" => admit::<SessionQueueResumeResult>(value),
        "session/queue/steer" => admit::<SessionQueueSteerResult>(value),
        "hoh/employee/list" => admit::<Vec<Employee>>(value),
        "hoh/employee/get" => admit::<Employee>(value),
        "hoh/employee/create" => admit::<IdRev>(value),
        "hoh/employee/update" => admit::<IdRev>(value),
        "hoh/employee/delete" => admit::<IdRev>(value),
        "hoh/employee/memory/list" => admit::<Vec<MemoryItem>>(value),
        "hoh/employee/memory/put" => admit::<MemoryItem>(value),
        "hoh/employee/memory/delete" => admit::<Empty>(value),
        "hoh/employee/open" => admit::<SessionIdResult>(value),
        "hoh/task/draft/start" => admit::<TaskDraftStartResult>(value),
        "hoh/task/draft/decide" => admit::<TaskDraftDecideResult>(value),
        "hoh/task/list" => admit::<Vec<Task>>(value),
        "hoh/task/get" => admit::<Task>(value),
        "hoh/task/versions" => admit::<Vec<TaskVersion>>(value),
        "hoh/task/rollback" => admit::<Task>(value),
        "hoh/task/delete" => admit::<Empty>(value),
        "hoh/task/run" => admit::<TaskRunResult>(value),
        "hoh/task/knowledge/get" => admit::<TaskKnowledge>(value),
        "hoh/task/knowledge/edit" => admit::<TaskDraftStartResult>(value),
        "hoh/button/list" => admit::<Vec<Button>>(value),
        "hoh/button/create" => admit::<Button>(value),
        "hoh/button/update" => admit::<Button>(value),
        "hoh/button/delete" => admit::<Empty>(value),
        "hoh/schedule/list" => {
            let result: ScheduleCatalogResult =
                serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
            if let ScheduleCatalogResult::Page(_) = result
                && !value["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().all(schedule_catalog_entry))
            {
                return Err("invalid schedule entry".into());
            }
            Ok(())
        }
        "hoh/schedule/create" => admit::<Schedule>(value),
        "hoh/schedule/update" => admit::<Schedule>(value),
        "hoh/schedule/delete" => admit::<ScheduleRemoveResult>(value),
        "hoh/schedule/run-now" => admit::<TaskRunResult>(value),
        "hoh/schedule/history" => admit::<ScheduleDeliveryResult>(value),
        "hoh/queued-message/cancel" => admit::<QueuedMessageCancelResult>(value),
        "hoh/jobs/output" => admit::<JobOutputResult>(value),
        "hoh/jobs/kill" => admit::<JobKillResult>(value),
        "hoh/subagent/stop" => admit::<SubagentStopResult>(value),
        "hoh/artifact/list" => admit::<Vec<Artifact>>(value),
        "hoh/artifact/read" => admit::<ArtifactReadResult>(value),
        "hoh/artifact/render" => admit::<ArtifactRenderResult>(value),
        "hoh/model/key/set" | "hoh/settings/rules/set" => admit::<Empty>(value),
        "hoh/model/probe" => admit::<ModelProbeResult>(value),
        SECRETARY_PROPOSE_METHOD => admit::<SecretaryProposeResult>(value),
        "hoh/plugins/list" => admit::<Vec<PluginInventoryItem>>(value),
        "hoh/voice/whisper" => admit::<WhisperDictationResult>(value),
        "hoh/voice/control" => admit::<VoiceControlResult>(value),
        "hoh/settings/get" => admit::<Settings>(value),
        "hoh/settings/set" => admit::<Settings>(value),
        "hoh/security/summary" => admit::<SecuritySummary>(value),
        "hoh/executor/discover" => admit::<ExecutorDiscoverResult>(value),
        "hoh/executor/limits" => admit::<ExecutorLimitsResult>(value),
        "hoh/executor/limits/reset" => admit::<ExecutorLimitsResetResult>(value),
        "hoh/executor/select" => admit::<ExecutorSelection>(value),
        "hoh/executor/access/get" => admit::<ExecutorAccessGetResult>(value),
        "hoh/executor/access/set" => admit::<ExecutorAccessSetResult>(value),
        "hoh/executor/session/restart" => admit::<ExecutorSessionRestartResult>(value),
        "hoh/executor/feedback/upload" => admit::<ExecutorFeedbackUploadResult>(value),
        "hoh/executor/prompt-suggestion" => admit::<ExecutorPromptSuggestionResult>(value),
        "hoh/executor/trust/get" | "hoh/executor/trust/set" => admit::<ExecutorTrustResult>(value),
        "hoh/executor/commands" => admit::<ExecutorCommandsResult>(value),
        "hoh/executor/command-output" => admit::<ExecutorCommandOutputResult>(value),
        "hoh/executor/skill/read" => admit::<ExecutorSkillReadResult>(value),
        "hoh/workspace/entries" => admit::<WorkspaceEntriesResult>(value),
        "hoh/workspace/add" => admit::<WorkspaceAddResult>(value),
        "hoh/workspace/resolve" => admit::<WorkspaceResolveResult>(value),
        "hoh/terminal" => admit::<WindowTerminalResult>(value),
        "hoh/executor/title/generate" => admit::<ExecutorTitleGenerateResult>(value),
        "hoh/executor/title/cancel" => admit::<ExecutorTitleCancelResult>(value),
        "approval/request" => admit::<ApprovalRequestResult>(value),
        "user-question/ask" => admit::<SdkUserQuestionResult>(value),
        _ => Err(format!("unknown method: {method}")),
    }
}
pub fn validate_notification(method: &str, value: &Value) -> Result<(), String> {
    match method {
        "user-question.cancelled" => admit::<SdkUserQuestionCancelled>(value),
        "session.event" => admit::<SessionEventNotification>(value),
        "session.assistant-stream" => admit::<SessionAssistantStreamNotification>(value),
        "session.status" => admit::<SessionStatusNotification>(value),
        "session.query.completed" => admit::<SessionQueryCompleted>(value),
        "subagent.started" => admit::<SubagentStartedNotification>(value),
        "subagent.finished" => admit::<SubagentFinishedNotification>(value),
        "employee.changed" => admit::<EmployeeChanged>(value),
        "task.changed" => admit::<TaskChanged>(value),
        "task.draft.state" => admit::<TaskDraftState>(value),
        "task.example" => admit::<TaskExample>(value),
        "schedule.fired" => admit::<ScheduleFired>(value),
        "schedule.changed" => admit::<ScheduleChanged>(value),
        "artifact.presented" => admit::<ArtifactPresented>(value),
        "approval.pending" => admit::<ApprovalPending>(value),
        "approval.resolved" => admit::<ApprovalResolved>(value),
        "security.egress" => admit::<SecurityEgress>(value),
        _ => Err(format!("unknown notification: {method}")),
    }
}
/// Every endpoint has its own correlated result schema, rather than an ambiguous union.
pub fn schemas() -> Vec<(String, Value)> {
    let mut schemas = vec![
        (
            "HostApprovalRequest".into(),
            serde_json::to_value(schema_for!(HostApprovalRequest)).unwrap(),
        ),
        (
            "HostApprovalDecision".into(),
            serde_json::to_value(schema_for!(HostApprovalDecision)).unwrap(),
        ),
        (
            "Request".into(),
            serde_json::to_value(schema_for!(Request)).unwrap(),
        ),
        (
            "Notification".into(),
            serde_json::to_value(schema_for!(Notification)).unwrap(),
        ),
        (
            "RequestFrame".into(),
            serde_json::to_value(schema_for!(crate::framing::RequestFrame)).unwrap(),
        ),
        (
            "NotificationFrame".into(),
            serde_json::to_value(schema_for!(crate::framing::NotificationFrame)).unwrap(),
        ),
        (
            "ResponseFrame".into(),
            serde_json::to_value(schema_for!(crate::framing::ResponseFrame)).unwrap(),
        ),
    ];
    schemas.push((
        "InitializeParams".into(),
        serde_json::to_value(schema_for!(InitializeParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(InitializeResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("initialize".into()));
        schemas.push(("InitializeResult".into(), schema));
    }
    schemas.push((
        "SessionPromptParams".into(),
        serde_json::to_value(schema_for!(SessionPromptParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionPromptResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/prompt".into()));
        schemas.push(("SessionPromptResult".into(), schema));
    }
    schemas.push((
        "SessionQueryParams".into(),
        serde_json::to_value(schema_for!(SessionQueryParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionQueryResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/query".into()));
        schemas.push(("SessionQueryResult".into(), schema));
    }
    schemas.push((
        "SessionResumeParams".into(),
        serde_json::to_value(schema_for!(SessionResumeParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/resume".into()));
        schemas.push(("SessionResumeResult".into(), schema));
    }
    schemas.push((
        "SessionWaitParams".into(),
        serde_json::to_value(schema_for!(SessionWaitParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/wait".into()));
        schemas.push(("SessionWaitResult".into(), schema));
    }
    schemas.push((
        "WorkingDirectoryGetParams".into(),
        serde_json::to_value(schema_for!(SessionWorkingDirectoryParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionWorkingDirectoryResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/working-directory/get".into()),
        );
        schemas.push(("WorkingDirectoryGetResult".into(), schema));
    }
    schemas.push((
        "WorkingDirectorySetParams".into(),
        serde_json::to_value(schema_for!(SessionWorkingDirectorySetParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionWorkingDirectoryResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/working-directory/set".into()),
        );
        schemas.push(("WorkingDirectorySetResult".into(), schema));
    }
    for (name, method, params, result) in [
        (
            "WorkingDirectoryStatus",
            "session/working-directory/status",
            serde_json::to_value(schema_for!(SessionWorkingDirectoryParams)).unwrap(),
            serde_json::to_value(schema_for!(SessionWorkingDirectoryStatusResult)).unwrap(),
        ),
        (
            "WorkingDirectoryRebind",
            "session/working-directory/rebind",
            serde_json::to_value(schema_for!(SessionWorkingDirectoryRebindParams)).unwrap(),
            serde_json::to_value(schema_for!(SessionWorkingDirectoryResult)).unwrap(),
        ),
    ] {
        schemas.push((format!("{name}Params"), params));
        let mut result = result;
        result
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String(method.into()));
        schemas.push((format!("{name}Result"), result));
    }
    schemas.push((
        "ShutdownParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("shutdown".into()));
        schemas.push(("ShutdownResult".into(), schema));
    }
    schemas.push((
        "SessionListParams".into(),
        serde_json::to_value(schema_for!(SessionListParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionListResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/list".into()));
        schemas.push(("SessionListResult".into(), schema));
    }
    schemas.push((
        "SessionTrashListParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionTrashListResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/trash/list".into()),
        );
        schemas.push(("SessionTrashListResult".into(), schema));
    }
    schemas.push((
        "SessionTrashRestoreParams".into(),
        serde_json::to_value(schema_for!(SessionTrashRestoreParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionIdResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/trash/restore".into()),
        );
        schemas.push(("SessionTrashRestoreResult".into(), schema));
    }
    schemas.push((
        "SessionQuarantineParams".into(),
        serde_json::to_value(schema_for!(SessionIdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/quarantine".into()),
        );
        schemas.push(("SessionQuarantineResult".into(), schema));
    }
    schemas.push((
        "SessionRecoveryRestoreParams".into(),
        serde_json::to_value(schema_for!(SessionRecoveryRestoreParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionRecoveryRestoreResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/recovery/restore".into()),
        );
        schemas.push(("SessionRecoveryRestoreResult".into(), schema));
    }
    schemas.push((
        "SessionEventsParams".into(),
        serde_json::to_value(schema_for!(SessionEventsParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionEventsResult)).unwrap();
        schema["properties"]["hasMore"] = serde_json::json!({"type": "boolean"});
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/events".into()));
        schemas.push(("SessionEventsResult".into(), schema));
    }
    schemas.push((
        "SessionQuestionAttachmentsPrepareParams".into(),
        serde_json::to_value(schema_for!(SessionQuestionAttachmentsPrepareParams)).unwrap(),
    ));
    {
        let mut schema =
            serde_json::to_value(schema_for!(SessionQuestionAttachmentsPrepareResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/question/attachments/prepare".into()),
        );
        schemas.push(("SessionQuestionAttachmentsPrepareResult".into(), schema));
    }
    schemas.push((
        "SessionQuestionAttachmentsStatusParams".into(),
        serde_json::to_value(schema_for!(SessionQuestionAttachmentsStatusParams)).unwrap(),
    ));
    {
        let mut schema =
            serde_json::to_value(schema_for!(SessionQuestionAttachmentsStatusResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/question/attachments/status".into()),
        );
        schemas.push(("SessionQuestionAttachmentsStatusResult".into(), schema));
    }
    schemas.push((
        "SessionAttachmentReadParams".into(),
        serde_json::to_value(schema_for!(SessionAttachmentReadParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionAttachmentReadResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/attachment/read".into()),
        );
        schemas.push(("SessionAttachmentReadResult".into(), schema));
    }
    schemas.push((
        "SessionImportScanParams".into(),
        serde_json::to_value(schema_for!(SessionImportScanParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionImportScanResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/import/scan".into()),
        );
        schemas.push(("SessionImportScanResult".into(), schema));
    }
    schemas.push((
        "SessionImportParams".into(),
        serde_json::to_value(schema_for!(SessionImportParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionImportResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/import".into()));
        schemas.push(("SessionImportResult".into(), schema));
    }
    schemas.push((
        "SessionForkForEditParams".into(),
        serde_json::to_value(schema_for!(SessionForkForEditParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionForkForEditResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/fork-for-edit".into()),
        );
        schemas.push(("SessionForkForEditResult".into(), schema));
    }
    schemas.push((
        "SessionForkSideChatParams".into(),
        serde_json::to_value(schema_for!(SessionForkSideChatParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionForkSideChatResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/fork-side-chat".into()),
        );
        schemas.push(("SessionForkSideChatResult".into(), schema));
    }
    schemas.push((
        "SessionForkAtTurnParams".into(),
        serde_json::to_value(schema_for!(SessionForkAtTurnParams)).unwrap(),
    ));
    schemas.push((
        "SessionDelegateTaskParams".into(),
        serde_json::to_value(schema_for!(SessionDelegateTaskParams)).unwrap(),
    ));
    schemas.push((
        "SessionDelegatedCompletionWakeParams".into(),
        serde_json::to_value(schema_for!(SessionDelegatedCompletionWakeParams)).unwrap(),
    ));
    {
        let mut schema =
            serde_json::to_value(schema_for!(SessionDelegatedCompletionWakeResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/delegated-completion/wake".into()),
        );
        schemas.push(("SessionDelegatedCompletionWakeResult".into(), schema));
    }
    schemas.push((
        "SessionMergeBackParams".into(),
        serde_json::to_value(schema_for!(SessionMergeBackParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionForkAtTurnResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/fork-at-turn".into()),
        );
        schemas.push(("SessionForkAtTurnResult".into(), schema));
    }
    schemas.push((
        "SessionCancelParams".into(),
        serde_json::to_value(schema_for!(SessionIdParams)).unwrap(),
    ));
    schemas.push((
        "SessionForceStopParams".into(),
        serde_json::to_value(schema_for!(SessionForceStopParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionForceStopResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/force-stop".into()),
        );
        schemas.push(("SessionForceStopResult".into(), schema));
    }
    schemas.push((
        "SessionQueueEditParams".into(),
        serde_json::to_value(schema_for!(SessionQueueEditParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionQueueEditResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/queue/edit".into()),
        );
        schemas.push(("SessionQueueEditResult".into(), schema));
    }
    schemas.push((
        "SessionQueueResumeParams".into(),
        serde_json::to_value(schema_for!(SessionQueueResumeParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionQueueResumeResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("session/queue/resume".into()),
        );
        schemas.push(("SessionQueueResumeResult".into(), schema));
    }
    schemas.push((
        "SessionQueueSteerParams".into(),
        serde_json::to_value(schema_for!(SessionQueueSteerParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionQueueSteerResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-hoh-method".into(),
            Value::String("session/queue/steer".into()),
        );
        schemas.push(("SessionQueueSteerResult".into(), schema));
    }
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/cancel".into()));
        schemas.push(("SessionCancelResult".into(), schema));
    }
    schemas.push((
        "SessionDeleteParams".into(),
        serde_json::to_value(schema_for!(SessionIdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("session/delete".into()));
        schemas.push(("SessionDeleteResult".into(), schema));
    }
    schemas.push((
        "EmployeeListParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<Employee>)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/employee/list".into()));
        schemas.push(("EmployeeListResult".into(), schema));
    }
    schemas.push((
        "EmployeeGetParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Employee)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/employee/get".into()));
        schemas.push(("EmployeeGetResult".into(), schema));
    }
    schemas.push((
        "EmployeeCreateParams".into(),
        serde_json::to_value(schema_for!(EmployeeCreateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(IdRev)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/create".into()),
        );
        schemas.push(("EmployeeCreateResult".into(), schema));
    }
    schemas.push((
        "EmployeeUpdateParams".into(),
        serde_json::to_value(schema_for!(EmployeeUpdateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(IdRev)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/update".into()),
        );
        schemas.push(("EmployeeUpdateResult".into(), schema));
    }
    schemas.push((
        "EmployeeDeleteParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(IdRev)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/delete".into()),
        );
        schemas.push(("EmployeeDeleteResult".into(), schema));
    }
    schemas.push((
        "EmployeeMemoryListParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<MemoryItem>)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/memory/list".into()),
        );
        schemas.push(("EmployeeMemoryListResult".into(), schema));
    }
    schemas.push((
        "EmployeeMemoryPutParams".into(),
        serde_json::to_value(schema_for!(MemoryPutParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(MemoryItem)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/memory/put".into()),
        );
        schemas.push(("EmployeeMemoryPutResult".into(), schema));
    }
    schemas.push((
        "EmployeeMemoryDeleteParams".into(),
        serde_json::to_value(schema_for!(MemoryDeleteParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/employee/memory/delete".into()),
        );
        schemas.push(("EmployeeMemoryDeleteResult".into(), schema));
    }
    schemas.push((
        "EmployeeOpenParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SessionIdResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/employee/open".into()));
        schemas.push(("EmployeeOpenResult".into(), schema));
    }
    schemas.push((
        "TaskDraftStartParams".into(),
        serde_json::to_value(schema_for!(TaskDraftStartParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskDraftStartResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/task/draft/start".into()),
        );
        schemas.push(("TaskDraftStartResult".into(), schema));
    }
    schemas.push((
        "TaskDraftDecideParams".into(),
        serde_json::to_value(schema_for!(TaskDraftDecideParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskDraftDecideResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/task/draft/decide".into()),
        );
        schemas.push(("TaskDraftDecideResult".into(), schema));
    }
    schemas.push((
        "TaskListParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<Task>)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/list".into()));
        schemas.push(("TaskListResult".into(), schema));
    }
    schemas.push((
        "TaskGetParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Task)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/get".into()));
        schemas.push(("TaskGetResult".into(), schema));
    }
    schemas.push((
        "TaskVersionsParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<TaskVersion>)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/versions".into()));
        schemas.push(("TaskVersionsResult".into(), schema));
    }
    schemas.push((
        "TaskRollbackParams".into(),
        serde_json::to_value(schema_for!(TaskRollbackParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Task)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/rollback".into()));
        schemas.push(("TaskRollbackResult".into(), schema));
    }
    schemas.push((
        "TaskDeleteParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/delete".into()));
        schemas.push(("TaskDeleteResult".into(), schema));
    }
    schemas.push((
        "TaskRunParams".into(),
        serde_json::to_value(schema_for!(TaskRunParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskRunResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/task/run".into()));
        schemas.push(("TaskRunResult".into(), schema));
    }
    schemas.push((
        "TaskKnowledgeGetParams".into(),
        serde_json::to_value(schema_for!(TaskIdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskKnowledge)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/task/knowledge/get".into()),
        );
        schemas.push(("TaskKnowledgeGetResult".into(), schema));
    }
    schemas.push((
        "TaskKnowledgeEditParams".into(),
        serde_json::to_value(schema_for!(TaskKnowledgeEditParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskDraftStartResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/task/knowledge/edit".into()),
        );
        schemas.push(("TaskKnowledgeEditResult".into(), schema));
    }
    schemas.push((
        "ButtonListParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<Button>)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/button/list".into()));
        schemas.push(("ButtonListResult".into(), schema));
    }
    schemas.push((
        "ButtonCreateParams".into(),
        serde_json::to_value(schema_for!(ButtonCreateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Button)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/button/create".into()));
        schemas.push(("ButtonCreateResult".into(), schema));
    }
    schemas.push((
        "ButtonUpdateParams".into(),
        serde_json::to_value(schema_for!(ButtonUpdateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Button)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/button/update".into()));
        schemas.push(("ButtonUpdateResult".into(), schema));
    }
    schemas.push((
        "ButtonDeleteParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/button/delete".into()));
        schemas.push(("ButtonDeleteResult".into(), schema));
    }
    schemas.push((
        "ScheduleListParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ScheduleCatalogResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/schedule/list".into()));
        schemas.push(("ScheduleListResult".into(), schema));
    }
    schemas.push((
        "ScheduleCreateParams".into(),
        serde_json::to_value(schema_for!(ScheduleCreateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Schedule)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/schedule/create".into()),
        );
        schemas.push(("ScheduleCreateResult".into(), schema));
    }
    schemas.push((
        "ScheduleUpdateParams".into(),
        serde_json::to_value(schema_for!(ScheduleUpdateParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Schedule)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/schedule/update".into()),
        );
        schemas.push(("ScheduleUpdateResult".into(), schema));
    }
    schemas.push((
        "ScheduleDeleteParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ScheduleRemoveResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/schedule/delete".into()),
        );
        schemas.push(("ScheduleDeleteResult".into(), schema));
    }
    schemas.push((
        "ScheduleRunNowParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(TaskRunResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/schedule/run-now".into()),
        );
        schemas.push(("ScheduleRunNowResult".into(), schema));
    }
    schemas.push((
        "ScheduleHistoryParams".into(),
        serde_json::to_value(schema_for!(IdParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ScheduleDeliveryResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/schedule/history".into()),
        );
        schemas.push(("ScheduleHistoryResult".into(), schema));
    }
    schemas.push((
        "QueuedMessageCancelParams".into(),
        serde_json::to_value(schema_for!(QueuedMessageCancelParams)).unwrap(),
    ));
    schemas.push((
        "JobOutputParams".into(),
        serde_json::to_value(schema_for!(JobOutputParams)).unwrap(),
    ));
    schemas.push((
        "JobKillParams".into(),
        serde_json::to_value(schema_for!(JobKillParams)).unwrap(),
    ));
    schemas.push((
        "SubagentStopParams".into(),
        serde_json::to_value(schema_for!(SubagentStopParams)).unwrap(),
    ));
    for (name, method, mut schema) in [
        (
            "QueuedMessageCancelResult",
            "hoh/queued-message/cancel",
            serde_json::to_value(schema_for!(QueuedMessageCancelResult)).unwrap(),
        ),
        (
            "JobOutputResult",
            "hoh/jobs/output",
            serde_json::to_value(schema_for!(JobOutputResult)).unwrap(),
        ),
        (
            "JobKillResult",
            "hoh/jobs/kill",
            serde_json::to_value(schema_for!(JobKillResult)).unwrap(),
        ),
        (
            "SubagentStopResult",
            "hoh/subagent/stop",
            serde_json::to_value(schema_for!(SubagentStopResult)).unwrap(),
        ),
    ] {
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String(method.into()));
        schemas.push((name.into(), schema));
    }
    schemas.push((
        "ArtifactListParams".into(),
        serde_json::to_value(schema_for!(ArtifactListParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Vec<Artifact>)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/artifact/list".into()));
        schemas.push(("ArtifactListResult".into(), schema));
    }
    schemas.push((
        "ArtifactReadParams".into(),
        serde_json::to_value(schema_for!(ArtifactReadParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ArtifactReadResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/artifact/read".into()));
        schemas.push(("ArtifactReadResult".into(), schema));
    }
    schemas.push((
        "ArtifactRenderParams".into(),
        serde_json::to_value(schema_for!(ArtifactRenderParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ArtifactRenderResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/artifact/render".into()),
        );
        schemas.push(("ArtifactRenderResult".into(), schema));
    }
    schemas.push((
        "ModelProbeParams".into(),
        serde_json::to_value(schema_for!(ModelProbeParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ModelProbeResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/model/probe".into()));
        schemas.push(("ModelProbeResult".into(), schema));
    }
    schemas.push((
        "SecretaryProposeParams".into(),
        serde_json::to_value(schema_for!(SecretaryProposeParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SecretaryProposeResult)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String(SECRETARY_PROPOSE_METHOD.into()),
        );
        schemas.push(("SecretaryProposeResult".into(), schema));
    }
    schemas.push((
        "SettingsGetParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Settings)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/settings/get".into()));
        schemas.push(("SettingsGetResult".into(), schema));
    }
    schemas.push((
        "SettingsSetParams".into(),
        serde_json::to_value(schema_for!(SettingsSetParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(Settings)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("hoh/settings/set".into()));
        schemas.push(("SettingsSetResult".into(), schema));
    }
    schemas.push((
        "SecuritySummaryParams".into(),
        serde_json::to_value(schema_for!(Empty)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SecuritySummary)).unwrap();
        schema.as_object_mut().unwrap().insert(
            "x-method".into(),
            Value::String("hoh/security/summary".into()),
        );
        schemas.push(("SecuritySummaryResult".into(), schema));
    }
    schemas.push((
        "ApprovalRequestParams".into(),
        serde_json::to_value(schema_for!(ApprovalRequestParams)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(ApprovalRequestResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("approval/request".into()));
        schemas.push(("ApprovalRequestResult".into(), schema));
    }
    schemas.push((
        "UserQuestionAskParams".into(),
        serde_json::to_value(schema_for!(SdkUserQuestionRequest)).unwrap(),
    ));
    {
        let mut schema = serde_json::to_value(schema_for!(SdkUserQuestionResult)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String("user-question/ask".into()));
        schemas.push(("UserQuestionAskResult".into(), schema));
    }
    schemas.push((
        "ModelKeySetParams".into(),
        serde_json::to_value(schema_for!(ModelKeySetParams)).unwrap(),
    ));
    schemas.push((
        "SettingsRulesSetParams".into(),
        serde_json::to_value(schema_for!(SettingsRulesSetParams)).unwrap(),
    ));
    for (name, method) in [
        ("ModelKeySetResult", "hoh/model/key/set"),
        ("SettingsRulesSetResult", "hoh/settings/rules/set"),
    ] {
        let mut schema = serde_json::to_value(schema_for!(Empty)).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String(method.into()));
        schemas.push((name.into(), schema));
    }
    for (name, method, params, result) in [
        (
            "SessionChatTitleSet",
            "session/chat-title/set",
            schema_for!(SessionChatTitleSetParams),
            schema_for!(SessionChatTitleSetResult),
        ),
        (
            "WhisperDictation",
            "hoh/voice/whisper",
            schema_for!(WhisperDictationParams),
            schema_for!(WhisperDictationResult),
        ),
        (
            "VoiceControl",
            "hoh/voice/control",
            schema_for!(VoiceControlParams),
            schema_for!(VoiceControlResult),
        ),
        (
            "PluginsList",
            "hoh/plugins/list",
            schema_for!(PluginListParams),
            schema_for!(Vec<PluginInventoryItem>),
        ),
        (
            "ExecutorDiscover",
            "hoh/executor/discover",
            schema_for!(ExecutorParams),
            schema_for!(ExecutorDiscoverResult),
        ),
        (
            "ExecutorLimits",
            "hoh/executor/limits",
            schema_for!(ExecutorParams),
            schema_for!(ExecutorLimitsResult),
        ),
        (
            "ExecutorLimitsReset",
            "hoh/executor/limits/reset",
            schema_for!(ExecutorLimitsResetParams),
            schema_for!(ExecutorLimitsResetResult),
        ),
        (
            "ExecutorSelect",
            "hoh/executor/select",
            schema_for!(ExecutorSelectParams),
            schema_for!(ExecutorSelection),
        ),
        (
            "ExecutorAccessGet",
            "hoh/executor/access/get",
            schema_for!(ExecutorAccessGetParams),
            schema_for!(ExecutorAccessGetResult),
        ),
        (
            "ExecutorAccessSet",
            "hoh/executor/access/set",
            schema_for!(ExecutorAccessSetParams),
            schema_for!(ExecutorAccessSetResult),
        ),
        (
            "ExecutorSessionRestart",
            "hoh/executor/session/restart",
            schema_for!(SessionIdParams),
            schema_for!(ExecutorSessionRestartResult),
        ),
        (
            "ExecutorFeedbackUpload",
            "hoh/executor/feedback/upload",
            schema_for!(ExecutorFeedbackUploadParams),
            schema_for!(ExecutorFeedbackUploadResult),
        ),
        (
            "ExecutorPromptSuggestion",
            "hoh/executor/prompt-suggestion",
            schema_for!(ExecutorPromptSuggestionParams),
            schema_for!(ExecutorPromptSuggestionResult),
        ),
        (
            "ExecutorTrustGet",
            "hoh/executor/trust/get",
            schema_for!(ExecutorTrustGetParams),
            schema_for!(ExecutorTrustResult),
        ),
        (
            "ExecutorTrustSet",
            "hoh/executor/trust/set",
            schema_for!(ExecutorTrustSetParams),
            schema_for!(ExecutorTrustResult),
        ),
        (
            "ExecutorCommands",
            "hoh/executor/commands",
            schema_for!(ExecutorCommandsParams),
            schema_for!(ExecutorCommandsResult),
        ),
        (
            "ExecutorSkillRead",
            "hoh/executor/skill/read",
            schema_for!(ExecutorSkillReadParams),
            schema_for!(ExecutorSkillReadResult),
        ),
        (
            "ExecutorCommandOutput",
            "hoh/executor/command-output",
            schema_for!(ExecutorCommandOutputParams),
            schema_for!(ExecutorCommandOutputResult),
        ),
        (
            "WorkspaceEntries",
            "hoh/workspace/entries",
            schema_for!(WorkspaceEntriesParams),
            schema_for!(WorkspaceEntriesResult),
        ),
        (
            "WorkspaceAdd",
            "hoh/workspace/add",
            schema_for!(WorkspaceAddParams),
            schema_for!(WorkspaceAddResult),
        ),
        (
            "WorkspaceResolve",
            "hoh/workspace/resolve",
            schema_for!(WorkspaceResolveParams),
            schema_for!(WorkspaceResolveResult),
        ),
        (
            "WindowTerminal",
            "hoh/terminal",
            schema_for!(WindowTerminalParams),
            schema_for!(WindowTerminalResult),
        ),
        (
            "ExecutorTitleGenerate",
            "hoh/executor/title/generate",
            schema_for!(ExecutorTitleGenerateParams),
            schema_for!(ExecutorTitleGenerateResult),
        ),
        (
            "ExecutorTitleCancel",
            "hoh/executor/title/cancel",
            schema_for!(ExecutorTitleCancelParams),
            schema_for!(ExecutorTitleCancelResult),
        ),
    ] {
        schemas.push((
            format!("{name}Params"),
            serde_json::to_value(params).unwrap(),
        ));
        let mut schema = serde_json::to_value(result).unwrap();
        schema
            .as_object_mut()
            .unwrap()
            .insert("x-method".into(), Value::String(method.into()));
        schemas.push((format!("{name}Result"), schema));
    }
    schemas
}

#[derive(Deserialize)]
#[serde(remote = "Request", tag = "method", content = "params")]
#[allow(dead_code)]
enum RequestDecode {
    #[serde(rename = "initialize")]
    Initialize(InitializeParams),
    #[serde(rename = "session/prompt")]
    SessionPrompt(SessionPromptParams),
    #[serde(rename = "session/query")]
    SessionQuery(SessionQueryParams),
    #[serde(rename = "session/resume")]
    SessionResume(SessionResumeParams),
    #[serde(rename = "session/wait")]
    SessionWait(SessionWaitParams),
    #[serde(rename = "session/working-directory/get")]
    WorkingDirectoryGet(SessionWorkingDirectoryParams),
    #[serde(rename = "session/working-directory/set")]
    WorkingDirectorySet(SessionWorkingDirectorySetParams),
    #[serde(rename = "session/working-directory/status")]
    WorkingDirectoryStatus(SessionWorkingDirectoryParams),
    #[serde(rename = "session/working-directory/rebind")]
    WorkingDirectoryRebind(SessionWorkingDirectoryRebindParams),
    #[serde(rename = "shutdown")]
    Shutdown,
    #[serde(rename = "session/list")]
    SessionList(SessionListParams),
    #[serde(rename = "session/trash/list")]
    SessionTrashList(Empty),
    #[serde(rename = "session/trash/restore")]
    SessionTrashRestore(SessionTrashRestoreParams),
    #[serde(rename = "session/quarantine")]
    SessionQuarantine(SessionIdParams),
    #[serde(rename = "session/recovery/restore")]
    SessionRecoveryRestore(SessionRecoveryRestoreParams),
    #[serde(rename = "session/events")]
    SessionEvents(SessionEventsParams),
    #[serde(rename = "session/import/scan")]
    SessionImportScan(SessionImportScanParams),
    #[serde(rename = "session/import")]
    SessionImport(SessionImportParams),
    #[serde(rename = "session/fork-for-edit")]
    SessionForkForEdit(SessionForkForEditParams),
    #[serde(rename = "session/attachment/read")]
    SessionAttachmentRead(SessionAttachmentReadParams),
    #[serde(rename = "session/question/attachments/prepare")]
    SessionQuestionAttachmentsPrepare(SessionQuestionAttachmentsPrepareParams),
    #[serde(rename = "session/question/attachments/status")]
    SessionQuestionAttachmentsStatus(SessionQuestionAttachmentsStatusParams),
    #[serde(rename = "session/fork-side-chat")]
    SessionForkSideChat(SessionForkSideChatParams),
    #[serde(rename = "session/fork-at-turn")]
    SessionForkAtTurn(SessionForkAtTurnParams),
    #[serde(rename = "session/delegate-task")]
    SessionDelegateTask(SessionDelegateTaskParams),
    #[serde(rename = "session/delegated-completion/wake")]
    SessionDelegatedCompletionWake(SessionDelegatedCompletionWakeParams),
    #[serde(rename = "session/merge-back")]
    SessionMergeBack(SessionMergeBackParams),
    #[serde(rename = "session/chat-title/set")]
    SessionChatTitleSet(SessionChatTitleSetParams),
    #[serde(rename = "session/cancel")]
    SessionCancel(SessionIdParams),
    #[serde(rename = "session/force-stop")]
    SessionForceStop(SessionForceStopParams),
    #[serde(rename = "session/queue/edit")]
    SessionQueueEdit(SessionQueueEditParams),
    #[serde(rename = "session/queue/resume")]
    SessionQueueResume(SessionQueueResumeParams),
    #[serde(rename = "session/queue/steer")]
    SessionQueueSteer(SessionQueueSteerParams),
    #[serde(rename = "session/delete")]
    SessionDelete(SessionIdParams),
    #[serde(rename = "hoh/employee/list")]
    EmployeeList(Empty),
    #[serde(rename = "hoh/employee/get")]
    EmployeeGet(IdParams),
    #[serde(rename = "hoh/employee/create")]
    EmployeeCreate(EmployeeCreateParams),
    #[serde(rename = "hoh/employee/update")]
    EmployeeUpdate(EmployeeUpdateParams),
    #[serde(rename = "hoh/employee/delete")]
    EmployeeDelete(IdParams),
    #[serde(rename = "hoh/employee/memory/list")]
    EmployeeMemoryList(IdParams),
    #[serde(rename = "hoh/employee/memory/put")]
    EmployeeMemoryPut(MemoryPutParams),
    #[serde(rename = "hoh/employee/memory/delete")]
    EmployeeMemoryDelete(MemoryDeleteParams),
    #[serde(rename = "hoh/employee/open")]
    EmployeeOpen(IdParams),
    #[serde(rename = "hoh/task/draft/start")]
    TaskDraftStart(TaskDraftStartParams),
    #[serde(rename = "hoh/task/draft/decide")]
    TaskDraftDecide(TaskDraftDecideParams),
    #[serde(rename = "hoh/task/list")]
    TaskList(Empty),
    #[serde(rename = "hoh/task/get")]
    TaskGet(IdParams),
    #[serde(rename = "hoh/task/versions")]
    TaskVersions(IdParams),
    #[serde(rename = "hoh/task/rollback")]
    TaskRollback(TaskRollbackParams),
    #[serde(rename = "hoh/task/delete")]
    TaskDelete(IdParams),
    #[serde(rename = "hoh/task/run")]
    TaskRun(TaskRunParams),
    #[serde(rename = "hoh/task/knowledge/get")]
    TaskKnowledgeGet(TaskIdParams),
    #[serde(rename = "hoh/task/knowledge/edit")]
    TaskKnowledgeEdit(TaskKnowledgeEditParams),
    #[serde(rename = "hoh/button/list")]
    ButtonList(Empty),
    #[serde(rename = "hoh/button/create")]
    ButtonCreate(ButtonCreateParams),
    #[serde(rename = "hoh/button/update")]
    ButtonUpdate(ButtonUpdateParams),
    #[serde(rename = "hoh/button/delete")]
    ButtonDelete(IdParams),
    #[serde(rename = "hoh/schedule/list")]
    ScheduleList(Empty),
    #[serde(rename = "hoh/schedule/create")]
    ScheduleCreate(ScheduleCreateParams),
    #[serde(rename = "hoh/schedule/update")]
    ScheduleUpdate(ScheduleUpdateParams),
    #[serde(rename = "hoh/schedule/delete")]
    ScheduleDelete(IdParams),
    #[serde(rename = "hoh/schedule/run-now")]
    ScheduleRunNow(IdParams),
    #[serde(rename = "hoh/schedule/history")]
    ScheduleHistory(IdParams),
    #[serde(rename = "hoh/queued-message/cancel")]
    QueuedMessageCancel(QueuedMessageCancelParams),
    #[serde(rename = "hoh/jobs/output")]
    JobOutput(JobOutputParams),
    #[serde(rename = "hoh/jobs/kill")]
    JobKill(JobKillParams),
    #[serde(rename = "hoh/subagent/stop")]
    SubagentStop(SubagentStopParams),
    #[serde(rename = "hoh/artifact/list")]
    ArtifactList(ArtifactListParams),
    #[serde(rename = "hoh/artifact/read")]
    ArtifactRead(ArtifactReadParams),
    #[serde(rename = "hoh/artifact/render")]
    ArtifactRender(ArtifactRenderParams),
    #[serde(rename = "hoh/model/key/set")]
    ModelKeySet(ModelKeySetParams),
    #[serde(rename = "hoh/settings/rules/set")]
    SettingsRulesSet(SettingsRulesSetParams),
    #[serde(rename = "hoh/model/probe")]
    ModelProbe(ModelProbeParams),
    #[serde(rename = "hoh/model/secretary/propose")]
    SecretaryPropose(SecretaryProposeParams),
    #[serde(rename = "hoh/plugins/list")]
    PluginsList(PluginListParams),
    #[serde(rename = "hoh/voice/whisper")]
    WhisperDictation(WhisperDictationParams),
    #[serde(rename = "hoh/voice/control")]
    VoiceControl(VoiceControlParams),
    #[serde(rename = "hoh/settings/get")]
    SettingsGet(Empty),
    #[serde(rename = "hoh/settings/set")]
    SettingsSet(SettingsSetParams),
    #[serde(rename = "hoh/security/summary")]
    SecuritySummary(Empty),
    #[serde(rename = "hoh/executor/discover")]
    ExecutorDiscover(ExecutorParams),
    #[serde(rename = "hoh/executor/limits")]
    ExecutorLimits(ExecutorParams),
    #[serde(rename = "hoh/executor/limits/reset")]
    ExecutorLimitsReset(ExecutorLimitsResetParams),
    #[serde(rename = "hoh/executor/select")]
    ExecutorSelect(ExecutorSelectParams),
    #[serde(rename = "hoh/executor/access/get")]
    ExecutorAccessGet(ExecutorAccessGetParams),
    #[serde(rename = "hoh/executor/access/set")]
    ExecutorAccessSet(ExecutorAccessSetParams),
    #[serde(rename = "hoh/executor/session/restart")]
    ExecutorSessionRestart(SessionIdParams),
    #[serde(rename = "hoh/executor/feedback/upload")]
    ExecutorFeedbackUpload(ExecutorFeedbackUploadParams),
    #[serde(rename = "hoh/executor/prompt-suggestion")]
    ExecutorPromptSuggestion(ExecutorPromptSuggestionParams),
    #[serde(rename = "hoh/executor/trust/get")]
    ExecutorTrustGet(ExecutorTrustGetParams),
    #[serde(rename = "hoh/executor/trust/set")]
    ExecutorTrustSet(ExecutorTrustSetParams),
    #[serde(rename = "hoh/executor/commands")]
    ExecutorCommands(ExecutorCommandsParams),
    #[serde(rename = "hoh/executor/command-output")]
    ExecutorCommandOutput(ExecutorCommandOutputParams),
    #[serde(rename = "hoh/executor/skill/read")]
    ExecutorSkillRead(ExecutorSkillReadParams),
    #[serde(rename = "hoh/workspace/entries")]
    WorkspaceEntries(WorkspaceEntriesParams),
    #[serde(rename = "hoh/workspace/add")]
    WorkspaceAdd(WorkspaceAddParams),
    #[serde(rename = "hoh/workspace/resolve")]
    WorkspaceResolve(WorkspaceResolveParams),
    #[serde(rename = "hoh/terminal")]
    WindowTerminal(WindowTerminalParams),
    #[serde(rename = "hoh/executor/title/generate")]
    ExecutorTitleGenerate(ExecutorTitleGenerateParams),
    #[serde(rename = "hoh/executor/title/cancel")]
    ExecutorTitleCancel(ExecutorTitleCancelParams),
    #[serde(rename = "approval/request")]
    ApprovalRequest(ApprovalRequestParams),
    #[serde(rename = "user-question/ask")]
    UserQuestionAsk(SdkUserQuestionRequest),
}
impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut value = Value::deserialize(d)?;
        let method = value
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if method == "shutdown" {
            if let Some(object) = value.as_object_mut() {
                object.remove("params");
            }
        } else if matches!(
            method.as_str(),
            "session/list"
                | "hoh/employee/list"
                | "hoh/task/list"
                | "hoh/button/list"
                | "hoh/schedule/list"
                | "hoh/plugins/list"
                | "hoh/settings/get"
                | "hoh/settings/set"
                | "hoh/security/summary"
        ) && value.get("params").is_none()
        {
            value["params"] = serde_json::json!({});
        }
        RequestDecode::deserialize(value).map_err(serde::de::Error::custom)
    }
}
// The exported filter and engine predicate are generated from one method table.
macro_rules! privileged_methods {
    ($($method:literal => $predicate:expr),* $(,)?) => {
        pub const PRIVILEGED_METHODS: &[&str] = &[$($method),*];
        pub fn requires_host_approval(method:&str,params:&Value)->bool {
            match method { $($method => ($predicate)(params)),*, _=>false }
        }
    };
}
privileged_methods! {
    "hoh/employee/create" => |_:&Value| true,
    "hoh/employee/update" => |p:&Value| p.get("patch").is_some_and(|patch|patch.get("permissions").is_some() || patch.get("taskIds").is_some()),
    "hoh/task/draft/decide" => |p:&Value| p["decision"]=="yes",
    "hoh/task/rollback" => |_:&Value| true,
    "hoh/settings/set" => |p:&Value| p.get("security").is_some() || p.get("model").is_some(),
    "session/working-directory/set" => |_:&Value| true,
    "session/working-directory/rebind" => |_:&Value| true,
    "hoh/model/probe" => |p:&Value| p.get("baseUrl").is_some(),
    "hoh/model/key/set" => |_:&Value| true,
    "hoh/settings/rules/set" => |_:&Value| true,
    "hoh/executor/trust/set" => |_:&Value| true,
    "hoh/executor/feedback/upload" => |_:&Value| true,
    "hoh/executor/access/set" => |_:&Value| true,
    "hoh/executor/select" => |_:&Value| true,
    "hoh/workspace/add" => |_:&Value| true,
    "hoh/terminal" => |p:&Value| p["request"]["operation"] == "open",
}
pub fn validate_params_host(method: &str, value: &Value) -> Result<(), String> {
    if method == "approval/request" {
        let request = serde_json::from_value::<HostApprovalRequest>(value.clone())
            .map_err(|e| e.to_string())?;
        crate::approval::validate_host_request(&request)
    } else {
        validate_params(method, value)
    }
}
pub fn validate_result_host(method: &str, value: &Value) -> Result<(), String> {
    if method == "approval/request" {
        let decision = serde_json::from_value::<HostApprovalDecision>(value.clone())
            .map_err(|e| e.to_string())?;
        crate::approval::validate_host_decision(&decision)
    } else {
        validate_result(method, value)
    }
}

#[cfg(test)]
mod schedule_service_contract_tests {
    use super::{validate_params, validate_result};

    #[test]
    fn synthetic_schedule_fixtures_follow_the_sdk_service_contract() {
        let list: serde_json::Value = serde_json::from_str(include_str!(
            "../../../protocol/fixtures/hoh-schedule-list.response.json"
        ))
        .unwrap();
        let history: serde_json::Value = serde_json::from_str(include_str!(
            "../../../protocol/fixtures/hoh-schedule-history.response.json"
        ))
        .unwrap();
        let list_result = &list["result"];
        assert_eq!(list_result["items"][0]["id"], "schedule-fixture-local-only");
        validate_params("hoh/schedule/list", &serde_json::json!({})).unwrap();
        validate_result("hoh/schedule/list", list_result).unwrap();
        validate_result("hoh/schedule/history", &history["result"]).unwrap();
        validate_params(
            "hoh/schedule/update",
            &serde_json::json!({ "id": "schedule-fixture-local-only", "patch": { "enabled": false } }),
        )
        .unwrap();
    }
}
