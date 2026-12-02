//! Port of @deepseek-ai/dsh-session-persistence (packages/session/session-persistence).
//! Provider-neutral durable session storage. Providers own the storage runtime.
pub mod errors;
pub mod handle;
pub mod revision;
pub mod storage_contract;
pub use errors::*;
pub use handle::*;
pub use hoh_session::SessionHeader;
pub use revision::SessionPersistenceRevision;
pub use storage_contract::*;

use futures_util::future::BoxFuture;
use hoh_error::BoxError;
use hoh_session::{SessionEvent, SessionId, SessionLogOffset};
use hoh_timeout::AbortSignal;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A process-local identity shared by context views, distinct after replacement.
#[derive(Clone, Debug, Default)]
pub struct SessionPersistenceIdentity(Arc<()>);
impl SessionPersistenceIdentity {
    pub fn new() -> Self {
        Self::default()
    }
}
impl PartialEq for SessionPersistenceIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SessionPersistenceIdentity {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionFormatStatus {
    Current,
    MigrationRequired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPersistenceSnapshot {
    pub header: SessionHeader,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_status: Option<SessionFormatStatus>,
    pub revision: SessionPersistenceRevision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Arc<SessionLocation>>,
}
#[derive(Clone, Default)]
pub struct SessionPersistenceCreateOptions {
    pub signal: Option<AbortSignal>,
    pub inherited_event_count: Option<SessionLogOffset>,
}
#[derive(Clone, Default)]
pub struct SessionPersistenceOpenOptions {
    pub signal: Option<AbortSignal>,
}
#[derive(Clone, Default)]
pub struct SessionPersistenceStatOptions {
    pub signal: Option<AbortSignal>,
}
#[derive(Clone, Default)]
pub struct SessionPersistenceListOptions {
    pub signal: Option<AbortSignal>,
}

/// A storage entry that could not be safely included in a tolerant inventory.
/// `id` is absent when the stored header and directory name cannot identify it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPersistenceListIssue {
    pub id: Option<SessionId>,
    /// Stable, non-sensitive state label such as `compression-mismatch` or `duplicate-id`.
    pub state: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPersistenceListReport {
    pub sessions: Vec<SessionPersistenceSnapshot>,
    pub issues: Vec<SessionPersistenceListIssue>,
}

/// A recoverable session directory already moved to trash. `entry_id` is an opaque leaf name.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPersistenceTrashEntry {
    pub entry_id: String,
    pub header: SessionHeader,
}

/// Safe, bounded metadata for one explicitly selectable copy of an ambiguous
/// session. `version` is an opaque storage identity; it is never a filesystem path.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecoveryCandidate {
    pub copy_number: u32,
    pub version: String,
    pub created_at: i64,
    pub format_version: u64,
    pub size_bytes: u64,
}

/// A live append range retained after a failed durable write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUnsavedTail {
    pub from_seq: u64,
    pub through_seq: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStorageMetadata {
    pub meta: SessionHeader,
    pub inherited_event_count: SessionLogOffset,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInspection {
    pub meta: SessionHeader,
    pub inherited_event_count: SessionLogOffset,
    pub events: Vec<Arc<SessionEvent>>,
}

/// Durable append-only storage. Append acknowledges ordered visibility; flush
/// is the durability barrier. Create/open(write) claim single-writer ownership.
pub trait SessionPersistence: Send + Sync + 'static {
    fn identity(&self) -> SessionPersistenceIdentity;
    fn create<'a>(
        &'a self,
        header: &'a SessionHeader,
        options: Option<&'a SessionPersistenceCreateOptions>,
    ) -> BoxFuture<'a, Result<Arc<dyn SessionHandle>, BoxError>>;
    fn open<'a>(
        &'a self,
        id: &'a SessionId,
        access: SessionAccess,
        options: Option<&'a SessionPersistenceOpenOptions>,
    ) -> BoxFuture<'a, Result<Arc<dyn SessionHandle>, BoxError>>;
    /// Move a session's complete durable storage to the backend's recoverable trash.
    /// Backends without trash support must reject the operation.
    fn trash<'a>(&'a self, _id: &'a SessionId) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async {
            Err(std::io::Error::other("session trash is unsupported by this backend").into())
        })
    }
    /// Move a session directory to recoverable trash without parsing its event tail.
    /// The caller must have explicit user confirmation and ensure there is no live writer.
    fn quarantine<'a>(&'a self, _id: &'a SessionId) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async {
            Err(std::io::Error::other("session quarantine is unsupported by this backend").into())
        })
    }
    fn list_trash<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<SessionPersistenceTrashEntry>, BoxError>> {
        Box::pin(async {
            Err(
                std::io::Error::other("session trash listing is unsupported by this backend")
                    .into(),
            )
        })
    }
    fn restore_trash<'a>(
        &'a self,
        _entry_id: &'a str,
    ) -> BoxFuture<'a, Result<SessionId, BoxError>> {
        Box::pin(async {
            Err(
                std::io::Error::other("session trash restore is unsupported by this backend")
                    .into(),
            )
        })
    }
    /// Whether this ID is reserved by a session already in recoverable trash.
    fn is_trashed<'a>(&'a self, _id: &'a SessionId) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async { Ok(false) })
    }
    /// Flush every active writer; aggregate failures without abandoning the sweep.
    fn flush(&self) -> BoxFuture<'_, Result<(), BoxError>>;
    /// Return the buffered sequence range when a background append has failed.
    fn unsaved_tail(&self, _id: &SessionId) -> Option<SessionUnsavedTail> {
        None
    }
    /// Prepare one writer for deletion; preserve its buffered tail if its close fails.
    fn prepare_delete<'a>(&'a self, _id: &'a SessionId) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async {
            Err(
                std::io::Error::other("safe session deletion is unsupported by this backend")
                    .into(),
            )
        })
    }
    fn stat<'a>(
        &'a self,
        id: &'a SessionId,
        options: Option<&'a SessionPersistenceStatOptions>,
    ) -> BoxFuture<'a, Result<Option<SessionPersistenceSnapshot>, BoxError>>;
    fn list<'a>(
        &'a self,
        options: Option<&'a SessionPersistenceListOptions>,
    ) -> BoxFuture<'a, Result<Vec<SessionPersistenceSnapshot>, BoxError>>;
    /// Enumerate readable sessions while reporting isolated damaged or ambiguous entries.
    /// Backends that do not support partial enumeration keep their strict list behavior.
    fn list_tolerant<'a>(
        &'a self,
        options: Option<&'a SessionPersistenceListOptions>,
    ) -> BoxFuture<'a, Result<SessionPersistenceListReport, BoxError>> {
        Box::pin(async move {
            Ok(SessionPersistenceListReport {
                sessions: self.list(options).await?,
                issues: Vec::new(),
            })
        })
    }
    /// Return selectable copies of an ambiguous ID without exposing backend paths.
    fn recovery_candidates<'a>(
        &'a self,
        _id: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<SessionRecoveryCandidate>, BoxError>> {
        Box::pin(async {
            Err(std::io::Error::other("session recovery is unsupported by this backend").into())
        })
    }
    /// Restore the selected copy under a deterministic new ID, preserving the source.
    fn restore_copy<'a>(
        &'a self,
        _id: &'a SessionId,
        _version: &'a str,
    ) -> BoxFuture<'a, Result<SessionId, BoxError>> {
        Box::pin(async {
            Err(std::io::Error::other("session recovery is unsupported by this backend").into())
        })
    }
}
hoh_kernel::service!(pub SessionPersistenceService: dyn SessionPersistence = "sessionPersistence");
