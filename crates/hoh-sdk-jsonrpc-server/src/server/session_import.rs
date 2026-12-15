//! Preview and import local history without opening or running an agent.
mod local;
mod log;
mod transcript;

use super::{HarnessSdkJsonRpcServer, error, session_rpc::summary_of};
use hoh_agent::{Agents, ExecutorSelection};
use hoh_error::BoxError;
use hoh_protocol::{
    SessionImportCandidate, SessionImportParams, SessionImportResult, SessionImportScanParams,
    SessionImportScanResult, SessionImportSource,
};
use hoh_session::SessionId;
use hoh_session_persistence::{
    SessionAccess, SessionPersistenceCreateOptions, SessionPersistenceService,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use transcript::Transcript;

// Keep preview pages within the same transport budget as journal pages.
const PAGE_BYTES: usize = super::session_rpc::MAX_SESSION_EVENTS_PAGE_BYTES;

impl Transcript {
    fn preview(self, locator: String) -> SessionImportCandidate {
        SessionImportCandidate {
            provider: self.provider.into(),
            title: self.title,
            folder: self.folder,
            updated_at: self.messages.last().map_or(0, |m| m.time),
            messages: self.messages.len() as u64,
            fingerprint: self.fingerprint,
            locator,
        }
    }

    fn from_file(text: &str) -> Result<Self, BoxError> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
        Self::parse(text.as_bytes(), now)
    }
}

impl HarnessSdkJsonRpcServer {
    pub(super) async fn session_import_scan(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionImportScanParams = serde_json::from_value(params)?;
        let result = tokio::task::spawn_blocking(move || match params.source {
            SessionImportSource::Local { provider, cursor } => local::scan(&provider, &cursor),
            SessionImportSource::File { text } => Ok(SessionImportScanResult {
                candidates: vec![Transcript::from_file(text.expose())?.preview(String::new())],
                skipped: 0,
                next_cursor: String::new(),
            }),
        })
        .await??;
        let mut result = result;
        // A provider can report an arbitrary string as the original working
        // directory. It is optional display metadata, never a project grant.
        if serde_json::to_vec(&result)?.len() > PAGE_BYTES {
            for item in &mut result.candidates {
                item.folder.clear();
            }
        }
        Ok(serde_json::to_value(result)?)
    }

    pub(super) async fn session_import(&self, params: Value) -> Result<Value, BoxError> {
        self.assert_initialized()?;
        let params: SessionImportParams = serde_json::from_value(params)?;
        let chat = tokio::task::spawn_blocking(move || match params.source {
            SessionImportSource::Local { provider, cursor } => local::selected(&provider, &cursor),
            SessionImportSource::File { text } => Transcript::from_file(text.expose()),
        })
        .await??;
        if chat.fingerprint != params.fingerprint {
            return Err(error("Session changed since preview. Scan again."));
        }
        let agents = self
            .inner
            .ctx
            .get::<Agents>()
            .ok_or("Missing agents service")?;
        // A per-session binding is independent of the global default for new chats.
        // Match the model validation of session/prompt. The log cannot select it.
        if !matches!(params.executor.as_str(), "codex" | "claude" | "pi" | "kimi")
            || agents.executor(&params.executor).is_none()
            || params.model.trim().is_empty()
            || params.model.len() > 512
        {
            return Err(error(
                "Select an available harness and model before importing",
            ));
        }
        let target = ExecutorSelection {
            executor: params.executor,
            model: params.model,
        };
        // Never use a path, external session id, or renderer-provided id as a storage key.
        let id = SessionId::from(format!("import-{}-{}", target.executor, chat.fingerprint));
        let persistence = self
            .inner
            .ctx
            .get::<SessionPersistenceService>()
            .ok_or("Session storage is unavailable")?;
        let _write = self.session_write_lock(&id).lock_owned().await;
        {
            let state = super::lock(&self.inner.state);
            if state.shutting_down || state.deleted.contains(&id) || state.deleting.contains(&id) {
                return Err(error("This conversation is unavailable for import."));
            }
        }
        if let Some(snapshot) = persistence.stat(&id, None).await? {
            let handle = persistence.open(&id, SessionAccess::Read, None).await?;
            let read = handle.read(None, None, None).await;
            handle.close().await?;
            let events = read?.events;
            if events
                .first()
                .is_none_or(|e| e.data()["importedFrom"] != chat.provider)
            {
                return Err(error("Import conflicts with another chat"));
            }
            return Ok(serde_json::to_value(SessionImportResult {
                session: summary_of(&id, &json!(snapshot.header), Some(&events)),
                created: false,
            })?);
        }
        if persistence.is_trashed(&id).await? {
            return Err(error("This imported conversation is in the trash."));
        }
        let (header, session) = log::build(id.clone(), chat, &target)?;
        let events = session.snapshot_events(None, None);
        let options = SessionPersistenceCreateOptions {
            inherited_event_count: Some(session.inherited_event_count()),
            signal: None,
        };
        let handle = persistence.create(&header, Some(&options)).await?;
        let write = async {
            handle.append(&events, None).await?;
            handle.flush(None).await
        }
        .await;
        let closed = handle.close().await;
        // A competing import can win the atomic create. Never remove by id on failure.
        write?;
        closed?;
        Ok(serde_json::to_value(SessionImportResult {
            session: summary_of(&id, &json!(header), Some(&events)),
            created: true,
        })?)
    }
}
