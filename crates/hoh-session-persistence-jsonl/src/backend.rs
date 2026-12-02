use crate::native_path as node_path;
use crate::{
    JsonlError, NAME, Result,
    error::{cause, error},
    format::*,
    io::{FileSystem, IoHook, JsonlPhysicalIdentity, is_io, is_not_found, lock},
    lease::SessionWriteLease,
    storage::{JsonlBackendTracker, JsonlHandleStorage, JsonlSessionHandle, StorageHandleState},
    zstd::*,
};
use futures_util::{StreamExt, future::BoxFuture};
use hoh_error::BoxError;
use hoh_kernel::{Cfg, Context, Plugin, Undo};
use hoh_session::{
    SESSION_FORMAT_VERSION, SessionEvent, SessionHeader, SessionId, SessionLogOffset,
    SessionSeedEventState,
};
use hoh_session_persistence::*;
use hoh_timeout::AbortSignal;
use hoh_util_values::{js_json_parse, js_json_stringify};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

type HeaderProbe = (
    Selected,
    Option<JsonlPhysicalIdentity>,
    Option<HeaderMetadata>,
);

const MAX_RECOVERY_CANDIDATES: usize = 32;
const MAX_RECOVERY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RECOVERY_SCAN_BYTES: u64 = 128 * 1024 * 1024;
const MAX_RECOVERY_PROJECTS: usize = 512;
const MAX_RECOVERY_EVENTS: usize = 10_000;
const RECOVERY_INTENT_MARKER: &str = ".hoh-recovery-source";
fn is_recovery_session_id(id: &SessionId) -> bool {
    id.as_str().starts_with("recovered-")
}

fn diagnostic_id_from_session_dir(dir: &str) -> Option<SessionId> {
    let encoded = node_path::basename(dir);
    if encoded.is_empty() {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'~' {
            let digits = std::str::from_utf8(bytes.get(index + 1..index + 5)?).ok()?;
            units.push(u16::from_str_radix(digits, 16).ok()?);
            index += 5;
        } else {
            units.push(u16::from(bytes[index]));
            index += 1;
        }
    }
    let id = String::from_utf16_lossy(&units);
    (!id.is_empty()).then(|| SessionId::from(id))
}

fn default_concurrency() -> usize {
    3
}
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub root: String,
    #[serde(default)]
    pub compression: JsonlCompression,
    #[serde(default = "default_concurrency")]
    #[schemars(range(min = 1))]
    pub list_concurrency: usize,
}
impl Config {
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            compression: JsonlCompression::Zstd,
            list_concurrency: 3,
        }
    }
}
#[derive(Clone)]
pub struct JsonlSessionPersistence(Arc<Backend>, JsonlCompression);
struct Backend {
    ctx: Context,
    root: String,
    list_concurrency: usize,
    list_limit: tokio::sync::Semaphore,
    fs: FileSystem,
    tracker: Arc<JsonlBackendTracker>,
    identity: SessionPersistenceIdentity,
    memo: Mutex<IndexMap<SessionId, Arc<StoredLog>>>,
    listed: Mutex<IndexMap<String, ListedHeader>>,
}
#[derive(Clone)]
struct StoredLog {
    meta: SessionHeader,
    events: Vec<Arc<SessionEvent>>,
    cut: SessionLogOffset,
    torn: Option<u64>,
    recovered: Vec<Arc<SessionEvent>>,
    revision: SessionPersistenceRevision,
}
#[derive(Clone)]
struct Selected {
    source_path: String,
    version: u64,
    current_path: String,
    compression: JsonlCompression,
}
#[derive(Clone)]
struct HeaderMetadata {
    header: SessionHeader,
    status: SessionFormatStatus,
}
#[derive(Clone)]
struct ListedHeader {
    revision: SessionPersistenceRevision,
    metadata: Option<HeaderMetadata>,
}
struct DirectoryBatch {
    dirs: Vec<String>,
    failure: Option<BoxError>,
}
struct WriteClaimGuard {
    tracker: Arc<JsonlBackendTracker>,
    id: SessionId,
    active: bool,
}
impl Drop for WriteClaimGuard {
    fn drop(&mut self) {
        if self.active {
            self.tracker.release_claim(&self.id);
        }
    }
}
fn check(signal: Option<&AbortSignal>) -> Result<()> {
    if let Some(signal) = signal {
        signal.throw_if_aborted()?;
    }
    Ok(())
}
fn location(path: &str) -> Arc<SessionLocation> {
    Arc::new(SessionLocation {
        kind: "jsonl".into(),
        path: path.into(),
    })
}
fn snapshot(
    header: SessionHeader,
    revision: SessionPersistenceRevision,
    status: Option<SessionFormatStatus>,
    size: Option<u64>,
    path: Option<&str>,
) -> SessionPersistenceSnapshot {
    SessionPersistenceSnapshot {
        header,
        revision,
        format_status: status,
        event_count: None,
        size_bytes: size,
        location: path.map(location),
    }
}
fn random_token(bytes: usize) -> Result<String> {
    let mut value = vec![0; bytes];
    getrandom::fill(&mut value).map_err(|e| error(e.to_string()))?;
    Ok(value.iter().map(|byte| format!("{byte:02x}")).collect())
}
fn recovery_version(selected: &Selected, identity: &JsonlPhysicalIdentity, bytes: &[u8]) -> String {
    let material = format!(
        "{}\0{}\0{}\0",
        selected.source_path,
        selected.version,
        identity.revision()
    );
    let mut digest = Sha256::new();
    digest.update(material.as_bytes());
    digest.update(bytes);
    let digest = digest.finalize();
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("sha256:{hex}")
}
fn recovery_target_id(version: &str) -> SessionId {
    let digest = Sha256::digest(version.as_bytes());
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    SessionId::from(format!("recovered-{}", &hex[..32]))
}
fn recovery_events(
    events: &[Arc<SessionEvent>],
    source_id: &SessionId,
    target_id: &SessionId,
) -> Vec<Arc<SessionEvent>> {
    events
        .iter()
        .map(|event| {
            let mut value = event.as_value().clone();
            if value["type"] == "plugin:hoh-window/chat-title"
                && value["data"]["sessionId"].as_str() == Some(source_id.as_str())
            {
                value["data"]["sessionId"] = Value::String(target_id.to_string());
                Arc::new(SessionEvent::from_value(value))
            } else {
                event.clone()
            }
        })
        .collect()
}

impl JsonlSessionPersistence {
    pub async fn new(ctx: &Context, config: Config) -> Result<Self> {
        Self::with_io_hook(ctx, config, None).await
    }
    pub async fn with_io_hook(ctx: &Context, config: Config, hook: Option<IoHook>) -> Result<Self> {
        if config.list_concurrency == 0
            || config.list_concurrency > hoh_session::MAX_SAFE_INTEGER as usize
        {
            return Err(error("listConcurrency must be a positive integer"));
        }
        #[cfg(unix)]
        let root = {
            let cwd = std::env::current_dir()?;
            node_path::resolve(&cwd.to_string_lossy(), &[&config.root])
        };
        #[cfg(windows)]
        let root = std::path::absolute(&config.root)?
            .to_string_lossy()
            .into_owned();
        let fs = FileSystem { hook };
        match fs.read_dir(&root).await {
            Ok(_) => {}
            Err(e) if is_not_found(e.as_ref()) => {}
            Err(e) => return Err(e),
        }
        Ok(Self(
            Arc::new(Backend {
                ctx: ctx.clone(),
                root,
                list_concurrency: config.list_concurrency,
                list_limit: tokio::sync::Semaphore::new(config.list_concurrency),
                fs,
                tracker: Arc::new(JsonlBackendTracker::new(NAME)),
                identity: SessionPersistenceIdentity::new(),
                memo: Mutex::new(IndexMap::new()),
                listed: Mutex::new(IndexMap::new()),
            }),
            config.compression,
        ))
    }
    pub fn root(&self) -> &str {
        &self.0.root
    }
    pub fn compression(&self) -> JsonlCompression {
        self.1
    }
    fn with_compression(&self, compression: JsonlCompression) -> Self {
        Self(self.0.clone(), compression)
    }
    pub(crate) fn writer_for_testing(&self, id: &SessionId) -> Option<Arc<JsonlSessionHandle>> {
        self.0.tracker.writer(id)
    }
    pub async fn close(&self) -> Result<()> {
        self.0.tracker.close_all().await
    }
    fn target(&self, header: &SessionHeader) -> Result<String> {
        log_path(&self.0.root, header.cwd.as_deref(), &header.id, self.1)
    }
    async fn limited<T>(&self, future: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        let _permit = self
            .0
            .list_limit
            .acquire()
            .await
            .map_err(|e| error(e.to_string()))?;
        future.await
    }
    async fn project_dirs(&self, signal: Option<&AbortSignal>) -> Result<Vec<String>> {
        check(signal)?;
        let entries = match self.0.fs.read_dir(&self.0.root).await {
            Ok(entries) => entries,
            Err(e) if is_not_found(e.as_ref()) => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        check(signal)?;
        Ok(entries
            .into_iter()
            .filter(|e| e.1 && e.0 != "trash")
            .map(|e| node_path::join(&[&self.0.root, &e.0]))
            .collect())
    }
    fn legacy_layout(&self, path: &str) -> BoxError {
        error(format!(
            "session artifact {} uses the unsupported flat-file layout; use a separate root or move it into a project/session directory before loading",
            js_json_stringify(&Value::from(path))
        ))
    }
    fn encoding_mismatch(&self, path: &str) -> BoxError {
        Box::new(SessionCompressionUnsupportedError::new(format!(
            "session artifact {} uses {}, but this backend is configured for compression {}; use a separate root or select the matching compression mode",
            js_json_stringify(&Value::from(path)),
            log_suffix(self.1.opposite()),
            js_json_stringify(&Value::from(self.1.label()))
        )))
    }
    async fn session_dirs(
        &self,
        project: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<Vec<String>> {
        check(signal)?;
        let entries = self.0.fs.read_dir(project).await?;
        check(signal)?;
        if let Some(entry) = entries
            .iter()
            .find(|e| e.2 && (e.0.ends_with(".jsonl") || e.0.ends_with(".jsonl.zstd")))
        {
            return Err(self.legacy_layout(&node_path::join(&[project, &entry.0])));
        }
        let mut dirs = Vec::new();
        for entry in entries.into_iter().filter(|entry| entry.1) {
            let path = node_path::join(&[project, &entry.0]);
            if entry.0 == "trash" {
                // `trash` can also be a legitimate session ID. Ignore a foreign nested trash
                // directory, but preserve a real session with this exact header and path.
                let valid = match self.resolve_generation(&path, signal).await {
                    Ok(Some(selected)) => matches!(
                        self.read_generation_header(
                            &selected,
                            Some(&SessionId::from("trash")),
                            signal
                        )
                        .await,
                        Ok(Some(_))
                    ),
                    _ => false,
                };
                if !valid {
                    continue;
                }
            }
            dirs.push(path);
        }
        Ok(dirs)
    }
    async fn all_dirs(&self, signal: Option<&AbortSignal>) -> Result<DirectoryBatch> {
        let projects = self.limited(self.project_dirs(signal)).await?;
        let mut jobs: Vec<BoxFuture<'static, Result<Vec<String>>>> = vec![];
        for project in projects {
            let backend = self.clone();
            let signal = signal.cloned();
            jobs.push(Box::pin(async move {
                backend
                    .limited(backend.session_dirs(&project, signal.as_ref()))
                    .await
            }));
        }
        let results = futures_util::stream::iter(jobs)
            .buffered(self.0.list_concurrency)
            .collect::<Vec<_>>()
            .await;
        let mut dirs = vec![];
        let mut failure = None;
        for result in results {
            match result {
                Ok(entries) => dirs.extend(entries),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        Ok(DirectoryBatch { dirs, failure })
    }
    async fn entries_optional(&self, dir: &str) -> Result<Vec<(String, bool, bool)>> {
        match self.0.fs.read_dir(dir).await {
            Ok(entries) => Ok(entries),
            Err(e) if is_not_found(e.as_ref()) => Ok(vec![]),
            Err(e) => Err(e),
        }
    }
    async fn find_opposite(&self, dir: &str) -> Result<Option<String>> {
        let entries = self.entries_optional(dir).await?;
        Ok(entries
            .iter()
            .filter_map(|entry| {
                parse_generation_log_filename(&entry.0, self.1.opposite())
                    .map(|version| (version, &entry.0))
            })
            .max_by_key(|entry| entry.0)
            .map(|(_, name)| node_path::join(&[dir, name])))
    }
    async fn resolve_generation(
        &self,
        dir: &str,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Selected>> {
        check(signal)?;
        let entries = self.entries_optional(dir).await?;
        check(signal)?;
        let mut selected = None;
        let mut opposite = None;
        for entry in entries {
            if let Some(version) = parse_generation_log_filename(&entry.0, self.1) {
                if selected.as_ref().is_none_or(|(old, _)| version > *old) {
                    selected = Some((version, entry.0));
                }
            } else if let Some(version) = parse_generation_log_filename(&entry.0, self.1.opposite())
            {
                if opposite.as_ref().is_none_or(|(old, _)| version > *old) {
                    opposite = Some((version, entry.0));
                }
            }
        }
        if selected.is_some() && opposite.is_some() {
            return Err(error(format!(
                "conflicting JSONL compression generations in session directory {}",
                js_json_stringify(&Value::from(dir))
            )));
        }
        let (version, name, compression) = match (selected, opposite) {
            (Some((version, name)), None) => (version, name, self.1),
            (None, Some((version, name))) => (version, name, self.1.opposite()),
            _ => return Ok(None),
        };
        let current_name = generation_log_filename(SESSION_FORMAT_VERSION, compression)?;
        Ok(Some(Selected {
            source_path: node_path::join(&[dir, &name]),
            version,
            current_path: node_path::join(&[dir, &current_name]),
            compression,
        }))
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        match self.0.fs.open(path, "r").await {
            Ok(file) => {
                file.close().await?;
                Ok(true)
            }
            Err(e) if is_not_found(e.as_ref()) => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn find_log(
        &self,
        id: &SessionId,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Selected>> {
        let mut matches = vec![];
        for project in self.project_dirs(signal).await? {
            check(signal)?;
            let encoded = encode_segment(id.as_str())?;
            for compression in [JsonlCompression::Zstd, JsonlCompression::None] {
                let path =
                    node_path::join(&[&project, &format!("{encoded}{}", log_suffix(compression))]);
                if self.exists(&path).await? {
                    return Err(self.legacy_layout(&path));
                }
                check(signal)?;
            }
            if let Some(selected) = self
                .resolve_generation(&node_path::join(&[&project, &encoded]), signal)
                .await?
            {
                matches.push(selected);
            }
        }
        if matches.len() > 1 {
            return Err(error(format!(
                "duplicate JSONL session id \"{id}\" appears in multiple project directories"
            )));
        }
        check(signal)?;
        Ok(matches.pop())
    }
    async fn first_line(&self, path: &str, signal: Option<&AbortSignal>) -> Result<Option<String>> {
        check(signal)?;
        let mut handle = self.0.fs.open(path, "r").await?;
        let mut content = vec![];
        let mut scratch = vec![0; 8192];
        let value=async {loop {check(signal)?;let count=handle.read(&mut scratch).await?;check(signal)?;if count==0 {return Ok(None);}let slice=&scratch[..count];
            if self.1==JsonlCompression::None {if let Some(nl)=slice.iter().position(|&b|b==b'\n') {content.extend_from_slice(&slice[..nl]);return Ok(Some(String::from_utf8_lossy(&content).into_owned()));}content.extend_from_slice(slice);}
            else {content.extend_from_slice(slice);let decoded=async {let scan=scan_zstd_frames(&content,Some(1))?;let Some(first)=scan.frames.first() else {return Ok(None);};let bytes=decompress_zstd_frame(&content[first.start..first.end]).await?;assert_header_frame(&bytes)?;Ok(Some(String::from_utf8_lossy(&bytes[..bytes.len()-1]).into_owned()))}.await;
                match decoded {Ok(Some(line))=>return Ok(Some(line)),Ok(None)=>{},Err(failure)=>{check(signal)?;return Err(Box::new(SessionPersistenceCorruptionError::new(format!("corrupt Zstandard session log: header frame failed validation: Error: {failure} (raw log: {path})"),failure)) as BoxError);}}
            }
        }}.await;
        let cleanup = handle.close().await;
        cleanup?;
        value
    }
    async fn assert_stored_identity(
        &self,
        path: &str,
        version: u64,
        header: &SessionHeader,
        id: Option<&SessionId>,
        signal: Option<&AbortSignal>,
    ) -> Result<()> {
        check(signal)?;
        if id.is_some_and(|id| *id != header.id) {
            return Err(error(format!(
                "corrupt session log \"{path}\": requested id \"{}\" does not match header id \"{}\"",
                id.map(SessionId::as_str).unwrap_or(""),
                header.id
            )));
        }
        let expected = generation_log_path(
            &self.0.root,
            header.cwd.as_deref(),
            &header.id,
            version,
            self.1,
        )
        .map_err(|e| {
            cause(
                format!("corrupt session log \"{path}\": header id cannot name a storage path"),
                e,
            )
        })?;
        if path != expected {
            let actual = self.0.fs.canonicalize(path).await;
            let expected_real = self.0.fs.canonicalize(&expected).await;
            let same = match (actual, expected_real) {
                (Ok(a), Ok(b)) => a == b,
                (Err(e), _) | (_, Err(e)) if is_not_found(e.as_ref()) => false,
                (Err(e), _) | (_, Err(e)) => return Err(e),
            };
            if !same {
                return Err(error(format!(
                    "corrupt session log \"{path}\": header id \"{}\" and cwd identify \"{expected}\"",
                    header.id
                )));
            }
        }
        check(signal)
    }
    async fn read_generation_header(
        &self,
        selected: &Selected,
        id: Option<&SessionId>,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<HeaderMetadata>> {
        let metadata = self.parse_generation_header(selected, signal).await?;
        if let Some(metadata) = metadata.as_ref() {
            self.with_compression(selected.compression)
                .assert_stored_identity(
                    &selected.source_path,
                    selected.version,
                    &metadata.header,
                    id,
                    signal,
                )
                .await?;
        }
        Ok(metadata)
    }

    async fn parse_generation_header(
        &self,
        selected: &Selected,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<HeaderMetadata>> {
        let backend = self.with_compression(selected.compression);
        let text = match backend.first_line(&selected.source_path, signal).await {
            Ok(text) => text,
            Err(e) => {
                check(signal)?;
                if is_not_found(e.as_ref()) {
                    return Ok(None);
                }
                return Err(e);
            }
        };
        check(signal)?;
        let Some(text) = text else {
            return Ok(None);
        };
        let value = match js_json_parse(&text) {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        assert_no_retired_header_fields(&value)?;
        let version = match hoh_session_format::session_format_count(
            &value["version"],
            "Session format version",
        ) {
            Ok(version) => version,
            Err(_) => return Ok(None),
        };
        if version != selected.version {
            return Err(error(format!(
                "session generation filename identifies v{}, but its header identifies v{version}",
                selected.version
            )));
        }
        if version > SESSION_FORMAT_VERSION {
            return Err(Box::new(SessionFormatUnsupportedError::new(
                format!(
                    "{} (raw log: {})",
                    session_format_version_refusal(
                        &hoh_util_values::js_string(&value["id"]),
                        version
                    ),
                    selected.source_path
                ),
                Some(location(&selected.source_path)),
            )));
        }
        let catalog = hoh_session_format_catalog::session_format_catalog()?;
        let (header, status) = match catalog.read_header(&value) {
            hoh_session_format::SessionFormatHeaderReadResult::Current { header, .. } => {
                (header, SessionFormatStatus::Current)
            }
            hoh_session_format::SessionFormatHeaderReadResult::MigrationRequired {
                header, ..
            } => (header, SessionFormatStatus::MigrationRequired),
            _ => return Ok(None),
        };
        let header: SessionHeader = serde_json::from_value(Value::Object(header))?;
        Ok(Some(HeaderMetadata { header, status }))
    }
    async fn read_listed_header(
        &self,
        selected: &Selected,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<HeaderMetadata>> {
        match self.read_generation_header(selected, None, signal).await {
            Ok(metadata) => Ok(metadata),
            Err(failure)
                if failure.is::<SessionFormatUnsupportedError>()
                    || failure.is::<SessionPersistenceCorruptionError>() =>
            {
                Ok(None)
            }
            Err(failure) => Err(failure),
        }
    }
    async fn selected_generations(&self, signal: Option<&AbortSignal>) -> Result<Vec<Selected>> {
        let batch = self.all_dirs(signal).await?;
        let mut jobs: Vec<BoxFuture<'static, Result<Option<Selected>>>> = vec![];
        for dir in batch.dirs {
            let backend = self.clone();
            let signal = signal.cloned();
            jobs.push(Box::pin(async move {
                backend
                    .limited(backend.resolve_generation(&dir, signal.as_ref()))
                    .await
            }));
        }
        let results = futures_util::stream::iter(jobs)
            .buffered(self.0.list_concurrency)
            .collect::<Vec<_>>()
            .await;
        let mut selected = vec![];
        for result in results {
            if let Some(value) = result? {
                selected.push(value);
            }
        }
        if let Some(failure) = batch.failure {
            return Err(failure);
        }
        Ok(selected)
    }
    async fn corpus_revision(&self, signal: Option<&AbortSignal>) -> Result<String> {
        let generations = self.selected_generations(signal).await?;
        let mut revisions = vec![];
        for selected in generations {
            check(signal)?;
            let revision = match self
                .limited(self.0.fs.identity(&selected.source_path))
                .await
            {
                Ok(identity) => identity.revision(),
                Err(e) if is_not_found(e.as_ref()) => "missing".into(),
                Err(e) => return Err(e),
            };
            revisions.push((selected.source_path, revision));
        }
        Ok(corpus_digest(revisions))
    }
    async fn list_artifacts(
        &self,
        signal: Option<&AbortSignal>,
    ) -> Result<Vec<SessionPersistenceSnapshot>> {
        let generations = self.selected_generations(signal).await?;
        let (sessions, issues) = self
            .list_artifacts_from(generations, Vec::new(), signal)
            .await?;
        if let Some(issue) = issues.iter().find(|issue| issue.state == "duplicate-id") {
            let id = issue
                .id
                .as_ref()
                .map_or_else(String::new, ToString::to_string);
            return Err(error(format!(
                "duplicate JSONL session id \"{id}\" appears in multiple project directories"
            )));
        }
        Ok(sessions)
    }
    async fn list_artifacts_from(
        &self,
        generations: Vec<Selected>,
        mut issues: Vec<SessionPersistenceListIssue>,
        signal: Option<&AbortSignal>,
    ) -> Result<(
        Vec<SessionPersistenceSnapshot>,
        Vec<SessionPersistenceListIssue>,
    )> {
        let previous = lock(&self.0.listed).clone();
        let mut jobs: Vec<BoxFuture<'static, Result<HeaderProbe>>> = vec![];
        for selected in generations {
            let backend = self.clone();
            let previous = previous.clone();
            let signal = signal.cloned();
            jobs.push(Box::pin(async move {
                let signal = signal.as_ref();
                backend
                    .limited(async {
                        check(signal)?;
                        let identity = match backend.0.fs.identity(&selected.source_path).await {
                            Ok(identity) => identity,
                            Err(e) if is_not_found(e.as_ref()) => {
                                return Ok((selected.clone(), None, None));
                            }
                            Err(e) => return Err(e),
                        };
                        check(signal)?;
                        let revision = SessionPersistenceRevision::from(identity.revision());
                        let metadata = if let Some(memo) = previous
                            .get(&selected.source_path)
                            .filter(|memo| memo.revision == revision)
                        {
                            memo.metadata.clone()
                        } else {
                            backend.read_listed_header(&selected, signal).await?
                        };
                        Ok((selected.clone(), Some(identity), metadata))
                    })
                    .await
            }));
        }
        let results = futures_util::stream::iter(jobs)
            .buffered(self.0.list_concurrency)
            .collect::<Vec<_>>()
            .await;
        let mut listed = IndexMap::new();
        let mut entries = vec![];
        let mut revisions = vec![];
        for result in results {
            let (selected, identity, metadata) = result?;
            revisions.push((
                selected.source_path.clone(),
                identity
                    .as_ref()
                    .map_or_else(|| "missing".into(), JsonlPhysicalIdentity::revision),
            ));
            if let Some(identity) = identity {
                listed.insert(
                    selected.source_path.clone(),
                    ListedHeader {
                        revision: SessionPersistenceRevision::from(identity.revision()),
                        metadata: metadata.clone(),
                    },
                );
                if let Some(metadata) = metadata {
                    let recovery_incomplete = if is_recovery_session_id(&metadata.header.id) {
                        if let Some(version) =
                            self.recovery_intent_version(&selected.source_path).await?
                        {
                            !self
                                .recovery_is_complete(&selected.source_path, &version)
                                .await?
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if recovery_incomplete {
                        issues.push(SessionPersistenceListIssue {
                            id: Some(metadata.header.id),
                            state: "recovery-incomplete".into(),
                        });
                        continue;
                    }
                    entries.push((selected, identity, metadata));
                } else {
                    let backend = self.with_compression(selected.compression);
                    let header = match backend.first_line(&selected.source_path, signal).await {
                        Ok(Some(line)) => js_json_parse(&line).ok(),
                        _ => None,
                    };
                    let id = header
                        .as_ref()
                        .and_then(|header| header.get("id"))
                        .and_then(Value::as_str)
                        .map(SessionId::from)
                        .or_else(|| {
                            diagnostic_id_from_session_dir(&node_path::dirname(
                                &selected.source_path,
                            ))
                        });
                    let state = if header
                        .as_ref()
                        .and_then(|header| header.get("version"))
                        .and_then(Value::as_u64)
                        .is_some_and(|version| version > SESSION_FORMAT_VERSION)
                    {
                        "unsupported-format"
                    } else {
                        "corrupt-header"
                    };
                    issues.push(SessionPersistenceListIssue {
                        id,
                        state: state.into(),
                    });
                }
            }
        }
        let historical = entries.iter().any(|e| e.0.version < 4);
        let corpus = if historical {
            Some(corpus_digest(revisions))
        } else {
            None
        };
        let mut ids = std::collections::HashSet::new();
        let mut snapshots = vec![];
        let mut duplicate_ids = std::collections::HashSet::new();
        for (selected, identity, metadata) in entries {
            if !ids.insert(metadata.header.id.clone()) {
                duplicate_ids.insert(metadata.header.id.clone());
                continue;
            }
            let revision = if selected.version < 4 {
                format!(
                    "{}:{}",
                    identity.revision(),
                    corpus.as_deref().unwrap_or("")
                )
            } else {
                identity.revision()
            };
            snapshots.push(snapshot(
                metadata.header,
                revision.into(),
                Some(metadata.status),
                Some(identity.size),
                Some(&selected.source_path),
            ));
        }
        for id in duplicate_ids {
            snapshots.retain(|snapshot| snapshot.header.id != id);
            issues.push(SessionPersistenceListIssue {
                id: Some(id),
                state: "duplicate-id".into(),
            });
        }
        check(signal)?;
        *lock(&self.0.listed) = listed;
        Ok((snapshots, issues))
    }
    async fn recovery_candidates_for(
        &self,
        id: &SessionId,
    ) -> Result<
        Vec<(
            Selected,
            JsonlPhysicalIdentity,
            HeaderMetadata,
            SessionRecoveryCandidate,
        )>,
    > {
        if id.as_str().is_empty() || id.as_str().len() > 128 {
            return Err(error("session ID is outside the recovery limit"));
        }
        let projects = self.project_dirs(None).await?;
        if projects.len() > MAX_RECOVERY_PROJECTS {
            return Err(error("session recovery exceeded the project scan limit"));
        }
        let encoded = encode_segment(id.as_str())?;
        let mut generations = Vec::new();
        for project in projects {
            let dir = node_path::join(&[&project, &encoded]);
            if let Some(selected) = self.resolve_generation(&dir, None).await? {
                generations.push(selected);
            }
        }
        let mut candidates = Vec::new();
        let mut scanned_bytes = 0u64;
        for selected in generations {
            if selected.version != SESSION_FORMAT_VERSION {
                continue;
            }
            let Some(metadata) = self.read_listed_header(&selected, None).await? else {
                continue;
            };
            if metadata.header.id.as_str() != id.as_str() {
                continue;
            }
            let identity = match self.0.fs.identity(&selected.source_path).await {
                Ok(identity) => identity,
                Err(failure) if is_not_found(failure.as_ref()) => continue,
                Err(failure) => return Err(failure),
            };
            if identity.size > MAX_RECOVERY_BYTES
                || scanned_bytes.saturating_add(identity.size) > MAX_RECOVERY_SCAN_BYTES
            {
                continue;
            }
            let bytes = self.0.fs.read(&selected.source_path).await?;
            if bytes.len() as u64 != identity.size {
                continue;
            }
            scanned_bytes += identity.size;
            let version = recovery_version(&selected, &identity, &bytes);
            candidates.push((
                selected,
                identity.clone(),
                metadata.clone(),
                SessionRecoveryCandidate {
                    copy_number: 0,
                    version,
                    created_at: metadata.header.created_at,
                    format_version: SESSION_FORMAT_VERSION,
                    size_bytes: identity.size,
                },
            ));
        }
        if candidates.len() < 2 {
            return Ok(Vec::new());
        }
        candidates.sort_by(|a, b| a.3.version.cmp(&b.3.version));
        candidates.truncate(MAX_RECOVERY_CANDIDATES);
        for (index, candidate) in candidates.iter_mut().enumerate() {
            candidate.3.copy_number = index as u32 + 1;
        }
        Ok(candidates)
    }

    fn recovery_marker_path(log_path: &str) -> String {
        node_path::join(&[&node_path::dirname(log_path), ".hoh-recovery-complete"])
    }

    fn recovery_intent_marker_path(log_path: &str) -> String {
        node_path::join(&[&node_path::dirname(log_path), RECOVERY_INTENT_MARKER])
    }

    async fn recovery_intent_version(&self, log_path: &str) -> Result<Option<String>> {
        match self
            .0
            .fs
            .read(&Self::recovery_intent_marker_path(log_path))
            .await
        {
            Ok(bytes) => {
                let version = String::from_utf8(bytes).unwrap_or_default();
                if version.len() == 71
                    && version.starts_with("sha256:")
                    && version.as_bytes()[7..]
                        .iter()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
                {
                    Ok(Some(version))
                } else {
                    Ok(Some(String::new()))
                }
            }
            Err(failure) if is_not_found(failure.as_ref()) => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    async fn publish_recovery_intent(&self, log_path: &str, version: &str) -> Result<()> {
        let marker = Self::recovery_intent_marker_path(log_path);
        if self.recovery_intent_version(log_path).await?.as_deref() == Some(version) {
            return Ok(());
        }
        match self.0.fs.read(&marker).await {
            Ok(bytes) if version.as_bytes().starts_with(&bytes) => {
                self.0.fs.remove(&marker).await?;
                self.0.fs.sync_dir(&node_path::dirname(log_path)).await?;
            }
            Ok(_) => return Err(error("recovery destination belongs to another copy")),
            Err(failure) if is_not_found(failure.as_ref()) => (),
            Err(failure) => return Err(failure),
        }
        let mut file = self.0.fs.open(&marker, "wx").await?;
        let result = async {
            file.write(version.as_bytes()).await?;
            file.flush().await?;
            file.sync().await?;
            Ok::<(), BoxError>(())
        }
        .await;
        let close = file.close().await;
        result?;
        close?;
        self.0.fs.sync_dir(&node_path::dirname(log_path)).await
    }

    async fn recovery_is_complete(&self, log_path: &str, version: &str) -> Result<bool> {
        match self.0.fs.read(&Self::recovery_marker_path(log_path)).await {
            Ok(bytes) => Ok(bytes == version.as_bytes()),
            Err(failure) if is_not_found(failure.as_ref()) => Ok(false),
            Err(failure) => Err(failure),
        }
    }

    async fn publish_recovery_marker(&self, log_path: &str, version: &str) -> Result<()> {
        let marker = Self::recovery_marker_path(log_path);
        if self.recovery_is_complete(log_path, version).await? {
            return Ok(());
        }
        match self.0.fs.read(&marker).await {
            Ok(bytes) if version.as_bytes().starts_with(&bytes) => {
                self.0.fs.remove(&marker).await?;
                self.0.fs.sync_dir(&node_path::dirname(log_path)).await?;
            }
            Ok(_) => {
                return Err(error(
                    "session recovery completion marker contains another version",
                ));
            }
            Err(failure) if is_not_found(failure.as_ref()) => (),
            Err(failure) => return Err(failure),
        }
        let mut file = match self.0.fs.open(&marker, "wx").await {
            Ok(file) => file,
            Err(failure)
                if failure
                    .downcast_ref::<crate::io::NodeFileError>()
                    .is_some_and(|e| e.code == Some("EEXIST")) =>
            {
                return Err(error(
                    "session recovery completion marker contains another version",
                ));
            }
            Err(failure) => return Err(failure),
        };
        let result = async {
            file.write(version.as_bytes()).await?;
            file.flush().await?;
            file.sync().await?;
            Ok::<(), BoxError>(())
        }
        .await;
        let close = file.close().await;
        result?;
        close?;
        self.0.fs.sync_dir(&node_path::dirname(log_path)).await
    }

    async fn restore_selected(&self, id: &SessionId, version: &str) -> Result<SessionId> {
        if id.as_str().is_empty() || id.as_str().len() > 128 {
            return Err(error("session ID is outside the recovery limit"));
        }
        let Some(digest) = version.strip_prefix("sha256:") else {
            return Err(error("invalid session recovery version"));
        };
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(error("invalid session recovery version"));
        }
        let target_id = recovery_target_id(version);
        // A retry after successful publication is idempotent even if the source later changes.
        if let Some(selected) = self.find_log(&target_id, None).await? {
            let backend = self.with_compression(selected.compression);
            let stored = backend
                .load_current(&selected.source_path, &target_id, None)
                .await?;
            if stored.torn.is_none()
                && stored.recovered.is_empty()
                && self
                    .recovery_intent_version(&selected.source_path)
                    .await?
                    .as_deref()
                    == Some(version)
                && self
                    .recovery_is_complete(&selected.source_path, version)
                    .await?
            {
                return Ok(target_id);
            }
        }

        self.0.tracker.claim_write(id)?;
        let _claim = WriteClaimGuard {
            tracker: self.0.tracker.clone(),
            id: id.clone(),
            active: true,
        };
        let candidates = self.recovery_candidates_for(id).await?;
        let (source, identity, _, _) = candidates
            .iter()
            .find(|candidate| candidate.3.version == version)
            .cloned()
            .ok_or_else(|| {
                Box::new(SessionPersistenceNotFoundError::new(id.clone())) as BoxError
            })?;
        if identity.size > MAX_RECOVERY_BYTES {
            return Err(error("session copy exceeds the recovery size limit"));
        }
        // The in-process claim is ID-wide; acquire every physical copy's lease too,
        // so another process cannot keep writing a sibling copy during the snapshot.
        let mut lease_dirs = candidates
            .iter()
            .map(|candidate| node_path::dirname(&candidate.0.source_path))
            .collect::<Vec<_>>();
        lease_dirs.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        lease_dirs.dedup();
        let mut _leases = Vec::with_capacity(lease_dirs.len());
        for dir in lease_dirs {
            _leases.push(SessionWriteLease::acquire(&dir, id).await?);
        }
        let current_identity = self.0.fs.identity(&source.source_path).await?;
        let current_bytes = self.0.fs.read(&source.source_path).await?;
        if recovery_version(&source, &current_identity, &current_bytes) != version {
            return Err(error("session copy changed while recovery was starting"));
        }
        let source_backend = self.with_compression(source.compression);
        let source_log = source_backend
            .load_current(&source.source_path, id, None)
            .await?;
        if source_log.torn.is_some() || !source_log.recovered.is_empty() {
            return Err(error(
                "session copy has an incomplete tail and cannot be restored safely",
            ));
        }
        if source_log.events.len() > MAX_RECOVERY_EVENTS {
            return Err(error("session copy exceeds the recovery event limit"));
        }
        let restored_events = recovery_events(&source_log.events, id, &target_id);
        let mut header = source_log.meta.clone();
        header.id = target_id.clone();

        let existing = match self.find_log(&target_id, None).await {
            Ok(Some(selected)) => {
                if self
                    .recovery_intent_version(&selected.source_path)
                    .await?
                    .as_deref()
                    != Some(version)
                {
                    return Err(error("the recovery destination ID is already in use"));
                }
                let backend = self.with_compression(selected.compression);
                let stored = backend
                    .load_current(&selected.source_path, &target_id, None)
                    .await?;
                let existing_events = &stored.events;
                if existing_events.len() > restored_events.len()
                    || existing_events
                        .iter()
                        .zip(&restored_events)
                        .any(|(a, b)| a.as_ref() != b.as_ref())
                {
                    return Err(error(
                        "incomplete recovery data does not match the selected copy",
                    ));
                }
                Some(existing_events.len())
            }
            Ok(None) => None,
            Err(failure) => return Err(failure),
        };

        if existing.is_none() {
            let project = project_dir(&self.0.root, header.cwd.as_deref())?;
            let target_dir = session_dir(&self.0.root, header.cwd.as_deref(), &target_id)?;
            self.0.fs.mkdir(&self.0.root).await?;
            self.0
                .fs
                .sync_dir(&node_path::dirname(&self.0.root))
                .await?;
            self.0.fs.mkdir(&project).await?;
            self.0.fs.sync_dir(&self.0.root).await?;
            self.0.fs.mkdir(&target_dir).await?;
            self.0.fs.sync_dir(&project).await?;
            let target = self.target(&header)?;
            self.publish_recovery_intent(&target, version).await?;
        }

        let handle = if existing.is_some() {
            self.open(&target_id, SessionAccess::Write, None).await?
        } else {
            let options = SessionPersistenceCreateOptions {
                inherited_event_count: Some(source_log.cut),
                ..Default::default()
            };
            self.create(&header, Some(&options)).await?
        };
        let result = async {
            let start = existing.unwrap_or(0);
            if start < restored_events.len() {
                handle.append(&restored_events[start..], None).await?;
            }
            handle.flush(None).await?;
            Ok::<(), BoxError>(())
        }
        .await;
        let close = handle.close().await;
        result?;
        close?;

        let selected = self
            .find_log(&target_id, None)
            .await?
            .ok_or_else(|| error("recovered session was not published"))?;
        let backend = self.with_compression(selected.compression);
        let restored = backend
            .load_current(&selected.source_path, &target_id, None)
            .await?;
        if restored.torn.is_some()
            || restored.recovered.len() != 0
            || restored.events.len() != restored_events.len()
            || restored
                .events
                .iter()
                .zip(&restored_events)
                .any(|(a, b)| a.as_ref() != b.as_ref())
        {
            return Err(error("recovered session failed its completion check"));
        }
        self.publish_recovery_marker(&selected.source_path, version)
            .await?;
        Ok(target_id)
    }
    async fn require_stored(
        &self,
        id: &SessionId,
        signal: Option<&AbortSignal>,
        publish: bool,
    ) -> Result<Arc<StoredLog>> {
        let selected = self.find_log(id, signal).await?.ok_or_else(|| {
            Box::new(SessionPersistenceNotFoundError::new(id.clone())) as BoxError
        })?;
        let backend = self.with_compression(selected.compression);
        if selected.version < 4 {
            return backend
                .prepare_historical(&selected, id, signal, publish)
                .await.map_err(|failure| {
                if signal.is_some_and(AbortSignal::aborted) || is_io(failure.as_ref()) || failure.is::<crate::generation::JsonlGenerationSourceChangedError>() || failure.is::<SessionFormatUnsupportedError>() || failure.is::<SessionPersistenceCorruptionError>() {return failure;}
                if let Some(error)=failure.downcast_ref::<crate::generation::JsonlGenerationUnsupportedMigrationError>() {
                    return Box::new(SessionFormatUnsupportedError::new(format!("{error}; source v{} artifact remains unchanged (raw log: {})",error.from_version,selected.source_path),Some(location(&selected.source_path)))) as BoxError;
                }
                Box::new(SessionPersistenceCorruptionError::new(format!("session \"{id}\": stored log is corrupt: {} (raw log: {})",crate::error::js_error(failure.as_ref()),selected.source_path),failure)) as BoxError
            });
        }
        if selected.version != 4 {
            if backend
                .read_generation_header(&selected, Some(id), signal)
                .await?
                .is_none()
            {
                let text = backend.first_line(&selected.source_path, signal).await?;
                let detail = match text {
                    None => "empty or header-less session log",
                    Some(ref text) => match js_json_parse(text) {
                        Err(_) => "corrupt session log: header line is not valid JSON",
                        Ok(value) if !value.is_object() => {
                            "corrupt session log: first line is not a JSON object"
                        }
                        Ok(_) => "corrupt session log: first line is not a session header",
                    },
                };
                return Err(Box::new(SessionPersistenceCorruptionError::new(
                    format!(
                        "session \"{id}\": stored log is corrupt: Error: {detail} (raw log: {})",
                        selected.source_path
                    ),
                    error(detail),
                )));
            }
            return Err(Box::new(SessionFormatUnsupportedError::new(
                format!(
                    "{} (raw log: {})",
                    session_format_version_refusal(id.as_str(), selected.version),
                    selected.source_path
                ),
                Some(location(&selected.source_path)),
            )));
        }
        backend
            .load_current(&selected.source_path, id, signal)
            .await
    }
    async fn prepare_historical(
        &self,
        selected: &Selected,
        id: &SessionId,
        signal: Option<&AbortSignal>,
        publish: bool,
    ) -> Result<Arc<StoredLog>> {
        use crate::generation::*;
        let mut sources = vec![];
        for child in self.selected_generations(signal).await? {
            if let Some(metadata) = self.read_listed_header(&child, signal).await?
                && metadata.header.parent_session.as_ref() == Some(id)
                && metadata.header.origin.as_deref() == Some("subagent")
            {
                sources.push(crate::catalog_migration::CatalogSource {
                    header: metadata.header,
                    path: child.source_path,
                    compression: child.compression,
                });
            }
        }
        let controller = hoh_timeout::AbortController::new();
        let fallback = controller.signal();
        let facts = Arc::new(
            crate::catalog_migration::prepare_catalog_facts(
                id,
                &sources,
                signal.unwrap_or(&fallback),
            )
            .await?,
        );
        for failure in &facts.failures {
            self.0
                .ctx
                .logger()
                .warn(format!("{NAME}: session \"{id}\" catalog retained a child with unknown descriptor (raw log: {}): {}", failure.path, crate::error::js_error(failure.error.as_ref())));
        }
        let catalog = hoh_session_format_catalog::create_session_format_catalog_with_children(
            facts.facts.clone(),
        )?;
        let backend = self.clone();
        let parent_id = id.clone();
        let mut membership = sources
            .iter()
            .map(|source| source.path.clone())
            .collect::<Vec<_>>();
        membership.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        let scheduler = crate::migration_verifier::VerificationScheduler::default();
        let prepared = prepare_jsonl_migration(PrepareJsonlMigrationOptions {
            source_path: selected.source_path.clone(),
            source_version: selected.version,
            current_path: selected.current_path.clone(),
            compression: self.1,
            format: Arc::new(crate::catalog_adapter::CatalogAdapter(catalog)),
            verify_current_file: Arc::new(move |path, compression, id, count, prefix, signal| {
                let scheduler = scheduler.clone();
                Box::pin(async move {
                    crate::migration_verifier::verify_current_generation_in_worker(
                        &scheduler,
                        &path,
                        compression,
                        &id,
                        count,
                        prefix.as_ref(),
                        signal.as_ref(),
                    )
                    .await
                })
            }),
            validate_related_sources: Some(Arc::new(move || {
                let facts = facts.clone();
                let backend = backend.clone();
                let membership = membership.clone();
                let parent_id = parent_id.clone();
                Box::pin(async move {
                    let mut current = vec![];
                    for child in backend.selected_generations(None).await? {
                        if let Some(metadata) = backend.read_listed_header(&child, None).await?
                            && metadata.header.parent_session.as_ref() == Some(&parent_id)
                            && metadata.header.origin.as_deref() == Some("subagent")
                        {
                            current.push(child.source_path);
                        }
                    }
                    current.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                    if let Some(path) = membership
                        .iter()
                        .filter(|p| !current.contains(p))
                        .chain(current.iter().filter(|p| !membership.contains(p)))
                        .next()
                    {
                        return Err(Box::new(JsonlGenerationSourceChangedError {
                            path: path.clone(),
                        }) as BoxError);
                    }
                    facts.validate().await?;
                    Ok(())
                })
            })),
            validate_historical_header: None,
            signal: signal.cloned(),
        })
        .await?;
        let artifact = &prepared.artifact;
        let meta: SessionHeader = serde_json::from_value(Value::Object(artifact.header.clone()))?;
        self.assert_stored_identity(
            &selected.source_path,
            selected.version,
            &meta,
            Some(id),
            signal,
        )
        .await?;
        let mut events = artifact
            .events
            .iter()
            .cloned()
            .map(|e| SessionEvent::from_value(e.into()))
            .collect::<Vec<_>>();
        validate_stored_events(&meta, &mut events, Some(&location(&selected.source_path)))?;
        if publish {
            prepared.publish().await?;
            return self.load_current(&selected.current_path, id, signal).await;
        }
        Ok(Arc::new(StoredLog {
            meta,
            cut: SessionLogOffset::new(artifact.inherited_event_count)?,
            events: events.into_iter().map(Arc::new).collect(),
            torn: None,
            recovered: vec![],
            revision: prepared.source_identity.revision().into(),
        }))
    }
    fn memo(
        &self,
        id: &SessionId,
        revision: &SessionPersistenceRevision,
    ) -> Option<Arc<StoredLog>> {
        let mut memo = lock(&self.0.memo);
        let value = memo
            .get(id)
            .filter(|value| value.revision == *revision)
            .cloned()?;
        memo.shift_remove(id);
        memo.insert(id.clone(), value.clone());
        Some(value)
    }
    fn memoize(&self, id: &SessionId, value: Arc<StoredLog>) {
        let mut memo = lock(&self.0.memo);
        memo.shift_remove(id);
        memo.insert(id.clone(), value);
        while memo.len() > 2 {
            memo.shift_remove_index(0);
        }
    }
    async fn load_current(
        &self,
        path: &str,
        id: &SessionId,
        signal: Option<&AbortSignal>,
    ) -> Result<Arc<StoredLog>> {
        check(signal)?;
        let probe = SessionPersistenceRevision::from(self.0.fs.identity(path).await?.revision());
        if let Some(memo) = self.memo(id, &probe) {
            return Ok(memo);
        }
        let current = crate::generation::read_stable_with(&self.0.fs, path, signal).await?;
        let parsed = self.decode_bytes(&current.bytes, signal).await;
        let (scan, torn, recovered) = match parsed {
            Ok(scan) => scan,
            Err(failure) => {
                check(signal)?;
                if failure.is::<SessionFormatUnsupportedError>() {
                    return Err(Box::new(SessionFormatUnsupportedError::new(
                        format!("{failure} (raw log: {path})"),
                        Some(location(path)),
                    )));
                }
                if is_io(failure.as_ref()) {
                    return Err(failure);
                }
                return Err(Box::new(SessionPersistenceCorruptionError::new(
                    format!(
                        "session \"{id}\": stored log is corrupt: {} (raw log: {path})",
                        crate::error::js_error(failure.as_ref())
                    ),
                    failure,
                )));
            }
        };
        check(signal)?;
        self.assert_stored_identity(path, 4, &scan.meta, Some(id), signal)
            .await?;
        check(signal)?;
        assert_stored_id(id, &scan.meta)?;
        let mut events = scan.events;
        validate_stored_events(&scan.meta, &mut events, Some(&location(path)))?;
        let stored = Arc::new(StoredLog {
            meta: scan.meta,
            cut: scan.inherited_event_count,
            events: events.into_iter().map(Arc::new).collect(),
            torn,
            recovered: recovered.into_iter().map(Arc::new).collect(),
            revision: current.identity.revision().into(),
        });
        self.memoize(id, stored.clone());
        Ok(stored)
    }
    pub(crate) async fn decode_bytes(
        &self,
        bytes: &[u8],
        signal: Option<&AbortSignal>,
    ) -> Result<(SessionLogScan, Option<u64>, Vec<SessionEvent>)> {
        check(signal)?;
        if self.1 == JsonlCompression::None {
            let scan = scan_log(bytes)?;
            let torn = (scan.committed_bytes < bytes.len()).then_some(scan.committed_bytes as u64);
            check(signal)?;
            return Ok((scan, torn, vec![]));
        }
        let frames = scan_zstd_frames(bytes, None)?;
        if frames.frames.is_empty() {
            return Err(error("empty or header-less Zstandard session log"));
        }
        let mut scanner = None;
        let mut deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
        for (index, frame) in frames.frames.iter().enumerate() {
            check(signal)?;
            let plaintext = decompress_zstd_frame(&bytes[frame.start..frame.end])
                .await
                .map_err(|e| {
                    cause(
                        format!(
                            "corrupt Zstandard session log: frame at byte {} failed validation",
                            frame.start
                        ),
                        e,
                    )
                })?;
            if index == 0 {
                assert_header_frame(&plaintext)?;
                scanner = Some(SessionLogScanner::new(
                    &plaintext,
                    hoh_session_format::SessionFormatRecovery::Recoverable,
                )?);
            } else {
                scanner
                    .as_mut()
                    .ok_or_else(|| error("empty or header-less Zstandard session log"))?
                    .write(&plaintext)?;
            }
            if index + 1 < frames.frames.len() && tokio::time::Instant::now() >= deadline {
                tokio::task::yield_now().await;
                check(signal)?;
                deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
            }
        }
        let mut scanner =
            scanner.ok_or_else(|| error("empty or header-less Zstandard session log"))?;
        let checkpoint = scanner.checkpoint()?;
        if checkpoint.input_bytes != checkpoint.committed_bytes {
            return Err(error(
                "corrupt Zstandard session log: complete frame contains a torn JSONL record",
            ));
        }
        if let Some(torn) = frames.torn_start {
            let recovered = decompress_zstd_prefix(&bytes[torn..])
                .await
                .unwrap_or_default();
            check(signal)?;
            scanner.write(&recovered)?;
            let scan = scanner.finish()?;
            let tail = scan.events[checkpoint.event_count.get() as usize..].to_vec();
            Ok((scan, Some(torn as u64), tail))
        } else {
            Ok((scanner.finish()?, None, vec![]))
        }
    }
    async fn acquire_lease(
        &self,
        header: &SessionHeader,
        dir: Option<&str>,
    ) -> Result<Arc<SessionWriteLease>> {
        let path = session_dir(&self.0.root, header.cwd.as_deref(), &header.id)?;
        if let Some(opposite) = self.find_opposite(&path).await? {
            return Err(self.encoding_mismatch(&opposite));
        }
        Ok(Arc::new(
            SessionWriteLease::acquire_with_io_hook(
                dir.unwrap_or(&path),
                &header.id,
                self.0.fs.hook.clone(),
            )
            .await?,
        ))
    }
    async fn materialize(
        &self,
        header: &SessionHeader,
        cut: SessionLogOffset,
        events: &[Arc<SessionEvent>],
    ) -> Result<()> {
        let project = project_dir(&self.0.root, header.cwd.as_deref())?;
        let dir = session_dir(&self.0.root, header.cwd.as_deref(), &header.id)?;
        let target = self.target(header)?;
        if let Some(path) = self.find_opposite(&dir).await? {
            return Err(self.encoding_mismatch(&path));
        }
        let header_line = format!(
            "{}\n",
            js_json_stringify(&to_header_line(header, header.is_seeded.then_some(cut))?)
        );
        let plain = events.iter().map(|e| (**e).clone()).collect::<Vec<_>>();
        let body = if events.is_empty() {
            None
        } else {
            Some(format!("{}\n", event_lines(&plain)?))
        };
        let content = if self.1 == JsonlCompression::Zstd {
            let mut bytes = compress_zstd_frame(header_line).await?;
            if let Some(body) = body {
                bytes.extend(compress_zstd_frame(body).await?);
            }
            bytes
        } else {
            format!("{header_line}{}", body.unwrap_or_default()).into_bytes()
        };
        self.0.fs.mkdir(&self.0.root).await?;
        self.0
            .fs
            .sync_dir(&node_path::dirname(&self.0.root))
            .await?;
        self.0.fs.mkdir(&project).await?;
        self.0.fs.sync_dir(&self.0.root).await?;
        self.0.fs.mkdir(&dir).await?;
        self.0.fs.sync_dir(&project).await?;
        if self.resolve_generation(&dir, None).await?.is_some() {
            return Err(error(format!(
                "refusing to materialize \"{}\": a log already exists on disk (open it instead)",
                header.id
            )));
        }
        let temporary = format!("{target}.{}.tmp", random_token(6)?);
        let mut file = self.0.fs.open(&temporary, "wx").await?;
        let written = async {
            file.write(&content).await?;
            file.sync().await
        }
        .await;
        let closed = file.close().await;
        closed?;
        written?;
        if let Err(failure) = self.0.fs.link(&temporary, &target).await {
            self.0.fs.remove(&temporary).await?;
            return Err(failure);
        }
        self.0.fs.sync_dir(&dir).await?;
        let _ = self.0.fs.remove(&temporary).await;
        Ok(())
    }
    async fn append_lines(
        &self,
        header: &SessionHeader,
        events: &[Arc<SessionEvent>],
    ) -> Result<()> {
        let plain = events.iter().map(|e| (**e).clone()).collect::<Vec<_>>();
        let text = format!("{}\n", event_lines(&plain)?);
        let content = if self.1 == JsonlCompression::Zstd {
            compress_zstd_frame(text).await?
        } else {
            text.into_bytes()
        };
        let path = self.target(header)?;
        let mut file = self.0.fs.open(&path, "a").await?;
        let before = file.size().await?;
        let written = async {
            file.write(&content).await?;
            file.sync().await
        }
        .await;
        if let Err(failure) = written {
            let rollback = async {
                file.close().await?;
                let mut handle = self.0.fs.open(&path, "r+").await?;
                let result = async {
                    handle.truncate(before).await?;
                    handle.sync().await
                }
                .await;
                handle.close().await?;
                result
            }
            .await;
            if let Err(rollback) = rollback {
                return Err(Box::new(JsonlError::Aggregate {
                    message: format!("failed to roll back append to \"{path}\""),
                    errors: vec![failure, rollback],
                }));
            }
            return Err(failure);
        }
        file.close().await
    }
    pub(crate) fn install(&self, ctx: &Context) -> Result<()> {
        let tracker = self.0.tracker.clone();
        ctx.effect("session-persistence-jsonl open handles", move || {
            Undo::future(move || async move { tracker.close_all().await })
        })?;
        let tracker = self.0.tracker.clone();
        let log = ctx.logger();
        ctx.on_contained::<hoh_session::SessionEventEmitted>(move|event|{
            if let Some(writer)=tracker.writer(event.session.id()) {let id=event.session.id().clone();let log=log.clone();writer.enqueue_live(&event.event,Arc::new(move|failure|log.warn(format!("session-persistence: background write for session \"{id}\" failed (buffered events retained): Error: {failure}"))));}
            Ok(())
        })?;
        let tracker = self.0.tracker.clone();
        ctx.on_contained::<hoh_session::SessionFlush>(move |event| {
            if let Some(writer) = tracker.writer(event.session.id()) {
                event.wait_for(async move {
                    writer.drain_live().await?;
                    writer.flush(None).await
                });
            }
            Ok(())
        })?;
        let tracker = self.0.tracker.clone();
        let log = ctx.logger();
        let owner = ctx.clone();
        ctx.on_contained::<hoh_session::SessionDisposed>(move|event|{if let Some(writer)=tracker.writer(event.session.id()) {let id=event.session.id().clone();let log=log.clone();owner.spawn("session-persistence-jsonl final drain",move|_|async move {if let Err(failure)=writer.close().await {log.warn(format!("session-persistence: final drain for session \"{id}\" failed: Error: {failure}"));}Ok(())})?;}Ok(())})?;
        Ok(())
    }
}

fn assert_header_frame(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.iter().position(|&b| b == b'\n') != Some(bytes.len() - 1) {
        Err(error(
            "corrupt Zstandard session log: first frame is not exactly one header line",
        ))
    } else {
        Ok(())
    }
}
fn corpus_digest(revisions: Vec<(String, String)>) -> String {
    use sha2::{Digest, Sha256};
    let mut values: IndexMap<_, _> = revisions.into_iter().collect();
    values.sort_by(|a, _, b, _| a.encode_utf16().cmp(b.encode_utf16()));
    let mut hash = Sha256::new();
    for (path, revision) in values {
        hash.update(js_json_stringify(&serde_json::json!([path, revision])).as_bytes());
    }
    crate::error::hex(&hash.finalize())
}

#[cfg(unix)]
fn move_session_directory(
    source: &std::path::Path,
    destination_dir: &std::path::Path,
    destination_name: &str,
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, FileType, OFlags, RenameFlags, renameat_with, statat};
    use std::{io, os::unix::fs::OpenOptionsExt};

    let pin_directory = |path: &std::path::Path| {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32)
            .open(path)
    };
    let source_dir = source
        .parent()
        .ok_or_else(|| io::Error::other("session directory has no parent"))?;
    let source_name = source
        .file_name()
        .ok_or_else(|| io::Error::other("session directory has no name"))?;
    let source_dir = pin_directory(source_dir)?;
    let destination_dir = pin_directory(destination_dir)?;
    let metadata = statat(&source_dir, source_name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory {
        return Err(io::Error::other(
            "session directory is not a real directory",
        ));
    }
    renameat_with(
        source_dir,
        source_name,
        destination_dir,
        destination_name,
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

#[cfg(windows)]
use crate::windows::move_to_trash as move_session_directory;

impl JsonlSessionPersistence {
    async fn move_to_trash(&self, id: &SessionId, verify_events: bool) -> Result<()> {
        self.0.tracker.claim_write(id)?;
        let _claim = WriteClaimGuard {
            tracker: self.0.tracker.clone(),
            id: id.clone(),
            active: true,
        };
        let Some(selected) = self.find_log(id, None).await? else {
            return Ok(());
        };
        let source = std::path::Path::new(&selected.source_path)
            .parent()
            .ok_or_else(|| error("session log has no parent directory"))?;
        let lease = SessionWriteLease::acquire(source.to_string_lossy().as_ref(), id).await?;
        self.read_generation_header(&selected, Some(id), None)
            .await?
            .ok_or_else(|| error("session header disappeared before deletion"))?;
        if verify_events {
            let stored = self.require_stored(id, None, false).await?;
            if stored.torn.is_some() {
                return Err(error(
                    "cannot delete a session with an incomplete or corrupt log",
                ));
            }
            let events = stored
                .events
                .iter()
                .map(|event| (**event).clone())
                .collect::<Vec<_>>();
            assert_contiguous(id, &events, 0)?;
        }
        let trash = std::path::Path::new(&self.0.root).join("trash");
        match std::fs::create_dir(&trash) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        let token = random_token(16)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let destination = format!(
            "{stamp}-{}-{token}",
            crate::format::encode_segment(id.as_str())?
        );
        let source = source.to_owned();
        tokio::task::spawn_blocking(move || move_session_directory(&source, &trash, &destination))
            .await??;
        let _ = lease.release().await;
        self.0
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shift_remove(id);
        self.0
            .listed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Ok(())
    }

    async fn list_trash_inner(&self) -> Result<Vec<SessionPersistenceTrashEntry>> {
        let trash = node_path::join(&[&self.0.root, "trash"]);
        let entries = match self.0.fs.read_dir(&trash).await {
            Ok(entries) => entries,
            Err(failure) if is_not_found(failure.as_ref()) => return Ok(Vec::new()),
            Err(failure) => return Err(failure),
        };
        let mut output = Vec::new();
        for (name, is_dir, _) in entries {
            if is_dir && let Ok(Some(entry)) = self.read_trash_entry(&name).await {
                output.push(entry);
            }
        }
        output.sort_by(|left, right| {
            left.header
                .created_at
                .cmp(&right.header.created_at)
                .then_with(|| left.entry_id.cmp(&right.entry_id))
        });
        Ok(output)
    }

    async fn read_trash_entry(&self, name: &str) -> Result<Option<SessionPersistenceTrashEntry>> {
        let Some((stamp, rest)) = name.split_once('-') else {
            return Ok(None);
        };
        let Some((encoded, token)) = rest.rsplit_once('-') else {
            return Ok(None);
        };
        if stamp.parse::<u128>().is_err()
            || token.len() != 32
            || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        let Some(id) = diagnostic_id_from_session_dir(encoded) else {
            return Ok(None);
        };
        let dir = node_path::join(&[&self.0.root, "trash", name]);
        let Some(selected) = self.resolve_generation(&dir, None).await? else {
            return Ok(None);
        };
        let Some(metadata) = self.parse_generation_header(&selected, None).await? else {
            return Ok(None);
        };
        // A trashed directory has a different location. Its entry name still binds the
        // header to the original session ID and the target is derived from that header.
        if metadata.header.id != id {
            return Err(error(
                "The saved chat identity does not match the trash entry.",
            ));
        }
        Ok(Some(SessionPersistenceTrashEntry {
            entry_id: name.to_owned(),
            header: metadata.header,
        }))
    }

    async fn restore_trash_inner(&self, entry_id: &str) -> Result<SessionId> {
        if entry_id.is_empty()
            || entry_id.len() > 256
            || entry_id.contains('/')
            || entry_id.contains('\\')
            || entry_id == "."
            || entry_id == ".."
        {
            return Err(error("invalid trash entry"));
        }
        let Some(entry) = self.read_trash_entry(entry_id).await? else {
            return Err(error("the selected trashed chat is no longer available"));
        };
        let id = entry.header.id.clone();
        self.0.tracker.claim_write(&id)?;
        let _claim = WriteClaimGuard {
            tracker: self.0.tracker.clone(),
            id: id.clone(),
            active: true,
        };
        let trash = std::path::Path::new(&self.0.root).join("trash");
        let source = trash.join(entry_id);
        let target = std::path::Path::new(&self.target(&entry.header)?)
            .parent()
            .ok_or_else(|| error("session restore target has no parent directory"))?
            .to_path_buf();
        let lease = SessionWriteLease::acquire(source.to_string_lossy().as_ref(), &id).await?;
        let target_parent = target
            .parent()
            .ok_or_else(|| error("session restore target has no project directory"))?
            .to_path_buf();
        let target_name = crate::format::encode_segment(id.as_str())?;
        tokio::task::spawn_blocking(move || {
            move_session_directory(&source, &target_parent, &target_name)
        })
        .await?
        .map_err(|failure| {
            if failure.kind() == std::io::ErrorKind::AlreadyExists {
                std::io::Error::new(
                    failure.kind(),
                    "A chat already exists at the restore destination.",
                )
            } else {
                failure
            }
        })?;
        let _ = lease.release().await;
        self.0
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shift_remove(&id);
        self.0
            .listed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Ok(id)
    }
}

impl SessionPersistence for JsonlSessionPersistence {
    fn identity(&self) -> SessionPersistenceIdentity {
        self.0.identity.clone()
    }
    fn create<'a>(
        &'a self,
        header: &'a SessionHeader,
        options: Option<&'a SessionPersistenceCreateOptions>,
    ) -> BoxFuture<'a, Result<Arc<dyn SessionHandle>>> {
        let admission = check(options.and_then(|o| o.signal.as_ref()))
            .and_then(|_| materialize_create_header(header));
        let options = options.cloned().unwrap_or_default();
        let backend = self.clone();
        Box::pin(async move {
            let header = admission?;
            to_header_line(&header, options.inherited_event_count)?;
            let cut = options.inherited_event_count.unwrap_or_default();
            check(options.signal.as_ref())?;
            if backend.0.tracker.has_pending(&header.id)
                || backend
                    .find_log(&header.id, options.signal.as_ref())
                    .await?
                    .is_some()
            {
                return Err(Box::new(SessionAlreadyExistsError::new(header.id)) as BoxError);
            }
            check(options.signal.as_ref())?;
            backend.0.tracker.register_created(header.clone(), cut)?;
            let handle = JsonlSessionHandle::new(
                Arc::new(backend.clone()),
                header.id.clone(),
                header,
                SessionAccess::Write,
                StorageHandleState {
                    inherited_event_count: cut,
                    ..Default::default()
                },
                None,
            );
            Ok(backend.0.tracker.adopt(handle) as Arc<dyn SessionHandle>)
        })
    }
    fn open<'a>(
        &'a self,
        id: &'a SessionId,
        access: SessionAccess,
        options: Option<&'a SessionPersistenceOpenOptions>,
    ) -> BoxFuture<'a, Result<Arc<dyn SessionHandle>>> {
        Box::pin(async move {
            let signal = options.and_then(|o| o.signal.as_ref());
            check(signal)?;
            if access == SessionAccess::Read
                && let Some(pending) = self.0.tracker.pending_of(id)
            {
                let handle = JsonlSessionHandle::new(
                    Arc::new(self.clone()),
                    id.clone(),
                    pending.header,
                    access,
                    StorageHandleState {
                        inherited_event_count: pending.inherited_event_count,
                        ..Default::default()
                    },
                    None,
                );
                return Ok(self.0.tracker.adopt(handle) as Arc<dyn SessionHandle>);
            }
            let mut claim = if access == SessionAccess::Write {
                self.0.tracker.claim_write(id)?;
                Some(WriteClaimGuard {
                    tracker: self.0.tracker.clone(),
                    id: id.clone(),
                    active: true,
                })
            } else {
                None
            };
            let mut lease = None;
            let opened = async {
                let selected = self.find_log(id, signal).await?.ok_or_else(|| {
                    Box::new(SessionPersistenceNotFoundError::new(id.clone())) as BoxError
                })?;
                let backend = self.with_compression(selected.compression);
                if access == SessionAccess::Write {
                    let provisional = SessionHeader::new(id.clone(), 0);
                    lease = Some(
                        backend
                            .acquire_lease(
                                &provisional,
                                Some(&node_path::dirname(&selected.current_path)),
                            )
                            .await?,
                    );
                }
                let stored = backend
                    .require_stored(id, signal, access == SessionAccess::Write)
                    .await?;
                check(signal)?;
                let state = StorageHandleState {
                    cursor: if access == SessionAccess::Write {
                        stored.events.len() as u64
                    } else {
                        0
                    },
                    materialized: true,
                    torn_truncate_to: if access == SessionAccess::Write {
                        stored.torn
                    } else {
                        None
                    },
                    recovered_tail: if access == SessionAccess::Write {
                        Some(stored.recovered.clone())
                    } else {
                        None
                    },
                    inherited_event_count: stored.cut,
                    primed: if access == SessionAccess::Write
                        || backend
                            .find_log(id, signal)
                            .await?
                            .is_some_and(|s| s.version < 4)
                    {
                        Some(SessionHandleReadResult {
                            events: stored.events.clone(),
                            event_state: SessionSeedEventState::SharedFrozen,
                        })
                    } else {
                        None
                    },
                };
                Ok(JsonlSessionHandle::new(
                    Arc::new(backend),
                    id.clone(),
                    stored.meta.clone(),
                    access,
                    state,
                    lease.clone(),
                ))
            }
            .await;
            match opened {
                Ok(handle) => {
                    let handle = self.0.tracker.adopt(handle);
                    if let Some(claim) = &mut claim {
                        claim.active = false;
                    }
                    Ok(handle as Arc<dyn SessionHandle>)
                }
                Err(failure) => {
                    if let Some(lease) = lease {
                        let released = lease.release().await;
                        if let Err(release) = released {
                            return Err(Box::new(JsonlError::Aggregate {
                                message: format!(
                                    "session \"{id}\": write open failed and its lock release failed"
                                ),
                                errors: vec![failure, release],
                            }) as BoxError);
                        }
                    }
                    Err(failure)
                }
            }
        })
    }
    fn trash<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.move_to_trash(id, true).await })
    }
    fn quarantine<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.move_to_trash(id, false).await })
    }
    fn list_trash<'a>(&'a self) -> BoxFuture<'a, Result<Vec<SessionPersistenceTrashEntry>>> {
        Box::pin(async move { self.list_trash_inner().await })
    }
    fn restore_trash<'a>(&'a self, entry_id: &'a str) -> BoxFuture<'a, Result<SessionId>> {
        Box::pin(async move { self.restore_trash_inner(entry_id).await })
    }
    fn is_trashed<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let path = std::path::Path::new(&self.0.root).join("trash");
            let encoded = encode_segment(id.as_str())?;
            tokio::task::spawn_blocking(move || -> Result<bool> {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    let directory = match std::fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(
                            (rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW).bits()
                                as i32,
                        )
                        .open(&path)
                    {
                        Ok(directory) => directory,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                        Err(e) => return Err(e.into()),
                    };
                    let entries = rustix::fs::Dir::new(directory).map_err(std::io::Error::from)?;
                    for entry in entries {
                        let entry = entry.map_err(std::io::Error::from)?;
                        if entry
                            .file_name()
                            .to_str()
                            .is_ok_and(|name| matches_trash_entry(name, &encoded))
                        {
                            return Ok(true);
                        }
                    }
                }
                #[cfg(windows)]
                {
                    let directory = match crate::windows::pin_directory(&path) {
                        Ok(directory) => directory,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                        Err(e) => return Err(e.into()),
                    };
                    for entry in std::fs::read_dir(crate::windows::path_for_handle(&directory)?)? {
                        let name = entry?.file_name();
                        if name
                            .to_str()
                            .is_some_and(|name| matches_trash_entry(name, &encoded))
                        {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            })
            .await?
        })
    }
    fn flush(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.0.tracker.flush_all())
    }
    fn unsaved_tail(&self, id: &SessionId) -> Option<SessionUnsavedTail> {
        self.0.tracker.writer(id)?.unsaved_tail()
    }
    fn prepare_delete<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.0.tracker.prepare_delete(id))
    }
    fn stat<'a>(
        &'a self,
        id: &'a SessionId,
        options: Option<&'a SessionPersistenceStatOptions>,
    ) -> BoxFuture<'a, Result<Option<SessionPersistenceSnapshot>>> {
        Box::pin(async move {
            let signal = options.and_then(|o| o.signal.as_ref());
            check(signal)?;
            if let Some(pending) = self.0.tracker.pending_of(id) {
                return Ok(Some(snapshot(
                    pending.header,
                    pending.revision,
                    None,
                    None,
                    None,
                )));
            }
            let Some(selected) = self.find_log(id, signal).await? else {
                return Ok(None);
            };
            let Some(metadata) = self
                .read_generation_header(&selected, Some(id), signal)
                .await?
            else {
                return Ok(None);
            };
            let identity = match self.0.fs.identity(&selected.source_path).await {
                Ok(identity) => identity,
                Err(e) => {
                    check(signal)?;
                    if is_not_found(e.as_ref()) {
                        return Ok(None);
                    }
                    return Err(e);
                }
            };
            check(signal)?;
            let revision = if selected.version < 4 {
                format!(
                    "{}:{}",
                    identity.revision(),
                    self.corpus_revision(signal).await?
                )
            } else {
                identity.revision()
            };
            Ok(Some(snapshot(
                metadata.header,
                revision.into(),
                Some(metadata.status),
                Some(identity.size),
                Some(&selected.source_path),
            )))
        })
    }
    fn list<'a>(
        &'a self,
        options: Option<&'a SessionPersistenceListOptions>,
    ) -> BoxFuture<'a, Result<Vec<SessionPersistenceSnapshot>>> {
        Box::pin(async move {
            let signal = options.and_then(|o| o.signal.as_ref());
            check(signal)?;
            let pending = self.0.tracker.pending_entries();
            check(signal)?;
            let mut snapshots = self.list_artifacts(signal).await?;
            let ids = snapshots
                .iter()
                .map(|s| s.header.id.clone())
                .collect::<std::collections::HashSet<_>>();
            for (id, pending) in pending {
                if !is_recovery_session_id(&id) && !ids.contains(&id) {
                    snapshots.push(snapshot(pending.header, pending.revision, None, None, None));
                }
            }
            check(signal)?;
            Ok(snapshots)
        })
    }
    fn list_tolerant<'a>(
        &'a self,
        options: Option<&'a SessionPersistenceListOptions>,
    ) -> BoxFuture<'a, std::result::Result<SessionPersistenceListReport, BoxError>> {
        Box::pin(async move {
            let signal = options.and_then(|o| o.signal.as_ref());
            check(signal)?;
            let pending = self.0.tracker.pending_entries();
            let batch = self.all_dirs(signal).await?;
            let mut selected = Vec::new();
            let mut issues = Vec::new();
            for dir in batch.dirs {
                check(signal)?;
                match self.resolve_generation(&dir, signal).await {
                    Ok(Some(generation)) => selected.push(generation),
                    Ok(None) => (),
                    Err(failure) => {
                        let message = failure.to_string().to_ascii_lowercase();
                        let state =
                            if message.contains("duplicate") || message.contains("conflicting") {
                                "ambiguous-generation"
                            } else if failure.is::<SessionCompressionUnsupportedError>() {
                                "compression-mismatch"
                            } else if failure.is::<SessionFormatUnsupportedError>() {
                                "unsupported-format"
                            } else if failure.is::<SessionPersistenceCorruptionError>() {
                                "corrupt-generation"
                            } else if is_io(failure.as_ref()) {
                                return Err(failure);
                            } else {
                                "unreadable-generation"
                            };
                        issues.push(SessionPersistenceListIssue {
                            id: diagnostic_id_from_session_dir(&dir),
                            state: state.into(),
                        });
                    }
                }
            }
            if let Some(failure) = batch.failure {
                return Err(failure);
            }
            let (mut sessions, issues) = self.list_artifacts_from(selected, issues, signal).await?;
            let ids = sessions
                .iter()
                .map(|s| s.header.id.clone())
                .collect::<std::collections::HashSet<_>>();
            for (id, pending) in pending {
                if !is_recovery_session_id(&id) && !ids.contains(&id) {
                    sessions.push(snapshot(pending.header, pending.revision, None, None, None));
                }
            }
            check(signal)?;
            Ok(SessionPersistenceListReport { sessions, issues })
        })
    }
    fn recovery_candidates<'a>(
        &'a self,
        id: &'a SessionId,
    ) -> BoxFuture<'a, std::result::Result<Vec<SessionRecoveryCandidate>, BoxError>> {
        Box::pin(async move {
            let candidates = self.recovery_candidates_for(id).await?;
            Ok(candidates
                .into_iter()
                .map(|candidate| candidate.3)
                .collect())
        })
    }
    fn restore_copy<'a>(
        &'a self,
        id: &'a SessionId,
        version: &'a str,
    ) -> BoxFuture<'a, std::result::Result<SessionId, BoxError>> {
        Box::pin(self.restore_selected(id, version))
    }
}
impl JsonlHandleStorage for JsonlSessionPersistence {
    fn persist_batch<'a>(
        &'a self,
        header: &'a SessionHeader,
        events: &'a [Arc<SessionEvent>],
        materialized: bool,
        cut: SessionLogOffset,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            lock(&self.0.memo).shift_remove(&header.id);
            if materialized {
                self.append_lines(header, events).await?;
            } else {
                self.materialize(header, cut, events).await?;
                self.0.tracker.materialized(&header.id);
            }
            Ok(())
        })
    }
    fn persist_header<'a>(
        &'a self,
        header: &'a SessionHeader,
        cut: SessionLogOffset,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            lock(&self.0.memo).shift_remove(&header.id);
            self.materialize(header, cut, &[]).await?;
            self.0.tracker.materialized(&header.id);
            Ok(())
        })
    }
    fn truncate_torn_tail<'a>(
        &'a self,
        header: &'a SessionHeader,
        offset: u64,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            lock(&self.0.memo).shift_remove(&header.id);
            let path = self.target(header)?;
            let mut file = self.0.fs.open(&path, "r+").await?;
            let result = async {
                file.truncate(offset).await?;
                file.sync().await
            }
            .await;
            file.close().await?;
            result?;
            self.0.ctx.logger().warn(format!("{NAME}: session \"{}\" recovered from a torn tail; incomplete tail bytes were discarded",header.id));
            Ok(())
        })
    }
    fn resolve_current_log<'a>(
        &'a self,
        id: &'a SessionId,
        signal: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            check(signal)?;
            let Some(selected) = self.find_log(id, signal).await? else {
                return Ok(None);
            };
            if selected.version == 4 {
                Ok(Some(selected.source_path))
            } else if selected.version < 4 {
                Ok(None)
            } else {
                Err(Box::new(SessionFormatUnsupportedError::new(
                    format!(
                        "{} (raw log: {})",
                        session_format_version_refusal(id.as_str(), selected.version),
                        selected.source_path
                    ),
                    Some(location(&selected.source_path)),
                )) as BoxError)
            }
        })
    }
    fn read_stored_log<'a>(
        &'a self,
        path: &'a str,
        id: &'a SessionId,
        signal: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<SessionHandleReadResult>> {
        Box::pin(async move {
            let stored = self.load_current(path, id, signal).await?;
            Ok(SessionHandleReadResult {
                events: stored.events.clone(),
                event_state: SessionSeedEventState::SharedFrozen,
            })
        })
    }
    fn has_pending_session(&self, id: &SessionId) -> bool {
        self.0.tracker.has_pending(id)
    }
    fn acquire_write_lease<'a>(
        &'a self,
        header: &'a SessionHeader,
    ) -> BoxFuture<'a, Result<Arc<SessionWriteLease>>> {
        Box::pin(self.acquire_lease(header, None))
    }
    fn release_handle(&self, handle: &JsonlSessionHandle, materialized: bool) {
        self.0.tracker.release(handle, materialized)
    }
}
pub struct JsonlSessionPersistencePlugin;
impl Plugin for JsonlSessionPersistencePlugin {
    const NAME: &'static str = NAME;
    type Config = Config;
    type Deps = ();
    async fn apply(
        ctx: Context,
        _deps: (),
        config: Cfg<Config>,
    ) -> std::result::Result<(), BoxError> {
        let backend = JsonlSessionPersistence::new(&ctx, (*config.get()).clone()).await?;
        backend.install(&ctx)?;
        ctx.provide::<SessionPersistenceService>(Arc::new(backend))
            .await?;
        Ok(())
    }
}

fn matches_trash_entry(name: &str, encoded: &str) -> bool {
    let Some((stamp, tail)) = name.split_once('-') else {
        return false;
    };
    let Some((key, nonce)) = tail.rsplit_once('-') else {
        return false;
    };
    key == encoded
        && !stamp.is_empty()
        && stamp.bytes().all(|c| c.is_ascii_digit())
        && nonce.len() == 32
        && nonce.bytes().all(|c| c.is_ascii_hexdigit())
}
