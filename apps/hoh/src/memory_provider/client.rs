use super::managed;
use hoh_agent::conversation_memory::valid_project_id;
use hoh_credentials::{CredentialRef, Credentials, credential_ref};
use hoh_kernel::{Error, Service};
#[cfg(unix)]
use reqwest::{Client, header::HeaderValue, redirect};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncReadExt;

#[cfg(unix)]
const REGISTRATION: &str = "atelier-memory-provider.json";
#[cfg(unix)]
const SOCKET: &str = "atelier-memory.sock";
const CONFIG_LIMIT: u64 = 64 * 1024;
#[cfg(unix)]
const REPLY_LIMIT: usize = 320 * 1024;
const RECALL_TIMEOUT: Duration = Duration::from_secs(2);
const SAVE_TIMEOUT: Duration = Duration::from_secs(32);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Registration {
    protocol_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub repository: Option<String>,
    token: String,
    credential_ref: Option<String>,
    package_digest: Option<String>,
    #[serde(default)]
    auto_capture_personal: bool,
    #[serde(default)]
    auto_capture_projects: Vec<String>,
}

impl Registration {
    pub(super) fn auto_capture(&self, project: Option<&str>) -> bool {
        match project {
            Some(project) => self.auto_capture_projects.iter().any(|id| id == project),
            None => self.auto_capture_personal,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MemoryContext {
    pub response_preferences: Vec<String>,
    pub project_rules: Vec<String>,
    pub personal_facts: Vec<String>,
    pub project_facts: Vec<String>,
}

pub(super) struct ProviderClient {
    pub registration: Registration,
    home: PathBuf,
    snapshot: [u8; 32],
    credential: Option<CredentialRef>,
    credentials: Service<Credentials>,
    transport: Transport,
}

enum Transport {
    Managed {
        client: managed::Client,
        settings: [u8; 32],
    },
    #[cfg(unix)]
    Socket {
        client: Client,
        authorization: HeaderValue,
    },
}

pub(super) fn valid_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) async fn bounded_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let kind = tokio::fs::symlink_metadata(path).await?;
    if !kind.is_file() || kind.len() > CONFIG_LIMIT {
        return Err(std::io::Error::other("Invalid memory provider file"));
    }
    tokio::fs::File::open(path)
        .await?
        .take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err(std::io::Error::other(
            "Memory provider file exceeds its limit",
        ));
    }
    Ok(bytes)
}

impl ProviderClient {
    pub(super) async fn load(
        home: &Path,
        credentials: Service<Credentials>,
    ) -> Result<Option<Self>, Error> {
        match tokio::fs::symlink_metadata(home.join(managed::MARKER)).await {
            Ok(_) => return Self::load_managed(home, credentials).await.map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        #[cfg(unix)]
        return Self::load_socket(home, credentials).await;
        #[cfg(not(unix))]
        Ok(None)
    }

    async fn load_managed(home: &Path, credentials: Service<Credentials>) -> Result<Self, Error> {
        let dir = tokio::fs::symlink_metadata(home).await?;
        if !dir.is_dir() {
            return Err("The managed memory profile directory is invalid".into());
        }
        #[cfg(unix)]
        if dir.permissions().mode() & 0o077 != 0 {
            return Err("The managed memory profile directory is not private".into());
        }
        let settings_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join(managed::SETTINGS_LOCK))?;
        settings_lock.try_lock_shared()?;
        let marker = bounded_file(&home.join(managed::MARKER)).await?;
        let settings = bounded_file(&home.join(managed::SETTINGS)).await?;
        if serde_json::from_slice::<Value>(&settings)?["enabled"] != true {
            return Err("The managed memory provider is disabled".into());
        }
        let install: managed::Install = serde_json::from_slice(&marker)?;
        if !install.verified_release() {
            return Err("The managed memory provider does not match the pinned release.".into());
        }
        let settings_digest = Sha256::digest(&settings);
        if hoh_protocol::approval::hex(&settings_digest) != install.settings_sha256 {
            return Err(
                "The managed memory settings did not match their committed activation.".into(),
            );
        }
        let (client, ready) = managed::Client::start(home, &install).await?;
        drop(settings_lock);
        let credential = ready
            .credential_ref
            .as_deref()
            .map(credential_ref)
            .transpose()?;
        Ok(Self {
            registration: Registration {
                protocol_version: 1,
                id: "mem0".into(),
                name: "Mem0 Memory".into(),
                version: install.version,
                repository: Some(
                    "https://github.com/alexandrie-dev/ah-plugins/tree/main/mem0".into(),
                ),
                token: String::new(),
                credential_ref: ready.credential_ref,
                package_digest: None,
                auto_capture_personal: ready.auto_capture_personal,
                auto_capture_projects: ready.auto_capture_projects,
            },
            home: home.to_owned(),
            snapshot: Sha256::digest(marker).into(),
            credential,
            credentials,
            transport: Transport::Managed {
                client,
                settings: settings_digest.into(),
            },
        })
    }

    #[cfg(unix)]
    async fn load_socket(
        home: &Path,
        credentials: Service<Credentials>,
    ) -> Result<Option<Self>, Error> {
        let bytes = match bounded_file(&home.join(REGISTRATION)).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let registration: Registration = serde_json::from_slice(&bytes)?;
        let id = &registration.id;
        if registration.protocol_version != 1
            || id.len() > 64
            || !id.split('-').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
            || !valid_hex(&registration.token)
            || registration.name.trim().is_empty()
            || registration.name.len() > 120
            || registration.version.is_empty()
            || registration.version.len() > 64
            || registration
                .package_digest
                .as_deref()
                .is_some_and(|digest| !valid_hex(digest))
            || registration
                .auto_capture_projects
                .iter()
                .any(|id| !valid_project_id(id))
        {
            return Err("Invalid memory provider registration".into());
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", registration.token))?;
        authorization.set_sensitive(true);
        let credential = registration
            .credential_ref
            .as_deref()
            .map(credential_ref)
            .transpose()?;
        let client = Client::builder()
            .unix_socket(home.join(SOCKET))
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(RECALL_TIMEOUT)
            .build()?;
        let provider = Self {
            registration,
            home: home.to_owned(),
            snapshot: Sha256::digest(&bytes).into(),
            credential,
            credentials,
            transport: Transport::Socket {
                client,
                authorization,
            },
        };
        Ok(provider.registered().await.then_some(provider))
    }

    pub(super) fn is_managed(&self) -> bool {
        matches!(self.transport, Transport::Managed { .. })
    }

    pub(super) async fn provider_unchanged(&self) -> bool {
        #[cfg(unix)]
        if matches!(self.transport, Transport::Socket { .. })
            && tokio::fs::symlink_metadata(self.home.join(managed::MARKER))
                .await
                .is_ok()
        {
            return false;
        }
        self.registered().await
    }

    pub(super) async fn registered(&self) -> bool {
        let Ok(directory) = tokio::fs::symlink_metadata(&self.home).await else {
            return false;
        };
        if !directory.is_dir() {
            return false;
        }
        #[cfg(unix)]
        if directory.permissions().mode() & 0o077 != 0 {
            return false;
        }
        match &self.transport {
            Transport::Managed { client, settings } => {
                return client.alive()
                    && matches!(bounded_file(&self.home.join(managed::MARKER)).await,
                        Ok(bytes) if <[u8; 32]>::from(Sha256::digest(&bytes)) == self.snapshot)
                    && matches!(bounded_file(&self.home.join(managed::SETTINGS)).await,
                        Ok(bytes) if <[u8; 32]>::from(Sha256::digest(&bytes)) == *settings);
            }
            #[cfg(unix)]
            Transport::Socket { .. } => self.socket_registered().await,
        }
    }

    #[cfg(unix)]
    async fn socket_registered(&self) -> bool {
        let Ok(current) = bounded_file(&self.home.join(REGISTRATION)).await else {
            return false;
        };
        let current: [u8; 32] = Sha256::digest(current).into();
        if current != self.snapshot {
            return false;
        }
        let Some(expected) = &self.registration.package_digest else {
            return true;
        };
        let Some(parent) = self.home.parent() else {
            return false;
        };
        let installed = parent
            .join("external_plugins")
            .join(&self.registration.id)
            .join("hoh-package.json");
        let Ok(manifest) = bounded_file(&installed).await else {
            return false;
        };
        hoh_protocol::approval::hex(&Sha256::digest(manifest)) == *expected
    }

    pub(super) async fn context(
        &self,
        project: Option<&str>,
        query: &str,
    ) -> Option<MemoryContext> {
        tokio::time::timeout(RECALL_TIMEOUT, async {
            let payload = json!({"projectId": project, "query": query});
            match &self.transport {
                Transport::Managed { client, .. } => {
                    let (status, data) = self.managed_request(client, "context", &payload).await?;
                    if status != 200 {
                        return Err("Managed memory provider rejected the lookup".into());
                    }
                    Ok(serde_json::from_value(data.unwrap_or_default())?)
                }
                #[cfg(unix)]
                Transport::Socket {
                    client,
                    authorization,
                } => {
                    let mut response = self
                        .post(client, authorization, "context", &payload, RECALL_TIMEOUT)
                        .await?;
                    let mut bytes = Vec::new();
                    while let Some(chunk) = response.chunk().await? {
                        if bytes.len() + chunk.len() > REPLY_LIMIT {
                            return Err("Memory provider response exceeded its limit".into());
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok::<_, Error>(serde_json::from_slice(&bytes)?)
                }
            }
        })
        .await
        .ok()?
        .ok()
    }

    pub(super) async fn save(&self, payload: &Value) -> Result<(), Error> {
        tokio::time::timeout(SAVE_TIMEOUT, async {
            let status = match &self.transport {
                Transport::Managed { client, .. } => {
                    self.managed_request(client, "capture", payload).await?.0
                }
                #[cfg(unix)]
                Transport::Socket {
                    client,
                    authorization,
                } => self
                    .post(client, authorization, "capture", payload, SAVE_TIMEOUT)
                    .await?
                    .status()
                    .as_u16(),
            };
            if status != 204 {
                return Err("The memory provider did not confirm the write".into());
            }
            Ok(())
        })
        .await?
    }

    async fn managed_request(
        &self,
        client: &managed::Client,
        method: &str,
        body: &Value,
    ) -> Result<(u16, Option<Value>), Error> {
        if !self.registered().await {
            return Err("The managed memory configuration changed".into());
        }
        let credential = if let Some(reference) = &self.credential {
            self.credentials.resolve(reference).await?
        } else {
            None
        };
        client
            .request(
                method,
                body,
                credential.as_ref().map(|value| value.value.as_str()),
            )
            .await
    }

    #[cfg(unix)]
    async fn post(
        &self,
        client: &Client,
        authorization: &HeaderValue,
        route: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<reqwest::Response, Error> {
        if !self.registered().await {
            return Err("The memory provider registration changed".into());
        }
        let socket = tokio::fs::symlink_metadata(self.home.join(SOCKET)).await?;
        if !socket.file_type().is_socket() || socket.permissions().mode() & 0o077 != 0 {
            return Err("The memory provider must use a private local socket".into());
        }
        let mut request = client
            .post(format!("http://localhost/v1/{route}"))
            .timeout(timeout)
            .header("Authorization", authorization.clone())
            .json(body);
        if let Some(reference) = &self.credential
            && let Ok(Some(resolved)) = self.credentials.resolve(reference).await
        {
            let mut credential = HeaderValue::from_str(&resolved.value)?;
            credential.set_sensitive(true);
            request = request.header("X-Atelier-Memory-Key", credential);
        }
        Ok(request.send().await?.error_for_status()?)
    }
}
