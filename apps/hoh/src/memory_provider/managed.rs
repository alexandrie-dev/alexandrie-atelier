use hoh_kernel::Error;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

const VERSION: u32 = 1;
const RELEASE: &str = include_str!("../../assets/managed-mem0-release.json");
const MAX_REQUEST: usize = 96 * 1024;
const MAX_REPLY: usize = 320 * 1024;
const MAX_BINARY: u64 = 24 * 1024 * 1024;
pub(super) const MARKER: &str = "atelier-memory-managed.json";
pub(super) const SETTINGS: &str = "atelier-memory.json";
pub(super) const SETTINGS_LOCK: &str = "atelier-memory-settings.lock";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Install {
    pub version: String,
    pub executable_sha256: String,
    pub settings_sha256: String,
    #[serde(rename = "activation")]
    _activation: String,
}

impl Install {
    pub(super) fn verified_release(&self) -> bool {
        let Ok(release) = serde_json::from_str::<Value>(RELEASE) else {
            return false;
        };
        let platform = format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH);
        release["version"] == self.version.as_str()
            && release["targets"][platform]["executableSha256"] == self.executable_sha256.as_str()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Ready {
    protocol_version: u32,
    pub credential_ref: Option<String>,
    pub auto_capture_personal: bool,
    pub auto_capture_projects: Vec<String>,
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    status: u16,
    body: Option<Value>,
}

type Pending = Mutex<HashMap<u64, oneshot::Sender<Reply>>>;

pub(super) struct Client {
    id: AtomicU64,
    outgoing: mpsc::Sender<Vec<u8>>,
    pending: Arc<Pending>,
    owner: JoinHandle<()>,
}

struct Request<'a> {
    id: u64,
    pending: &'a Pending,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.owner.abort();
    }
}

fn executable(home: &Path, digest: &str) -> PathBuf {
    home.join(format!(
        "atelier-mem0-{digest}{}",
        std::env::consts::EXE_SUFFIX
    ))
}

async fn read_frame(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Vec<u8>, Error> {
    let mut line = Vec::new();
    let n = input
        .take(MAX_REPLY as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if n > MAX_REPLY || line.last() != Some(&b'\n') {
        return Err("The managed memory provider closed or exceeded its reply limit".into());
    }
    Ok(line)
}

impl Client {
    pub(super) async fn start(home: &Path, install: &Install) -> Result<(Self, Ready), Error> {
        if !super::client::valid_hex(&install.executable_sha256) {
            return Err("Invalid managed memory executable digest".into());
        }
        let path = executable(home, &install.executable_sha256);
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        if !metadata.is_file() || metadata.len() > MAX_BINARY {
            return Err("Invalid managed memory executable".into());
        }
        let mut file = tokio::fs::File::open(&path).await?.take(MAX_BINARY + 1);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await?;
        if bytes.len() as u64 > MAX_BINARY
            || hoh_protocol::approval::hex(&Sha256::digest(&bytes)) != install.executable_sha256
        {
            return Err("The managed memory executable failed verification".into());
        }

        let mut command = Command::new(path);
        command
            .args(["serve"])
            .arg(home)
            .arg("--managed-stdio")
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn()?;
        let mut output = BufReader::new(child.stdout.take().ok_or("Missing provider output pipe")?);
        let mut input = child.stdin.take().ok_or("Missing provider input pipe")?;
        let line = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut output)).await??;
        let ready: Ready = serde_json::from_slice(&line)?;
        if ready.protocol_version != VERSION
            || ready
                .auto_capture_projects
                .iter()
                .any(|id| !hoh_agent::conversation_memory::valid_project_id(id))
        {
            return Err("Invalid managed memory provider handshake".into());
        }
        let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(32);
        let pending = Arc::new(Pending::default());
        let reply_queue = pending.clone();
        let owner = tokio::spawn(async move {
            let send = async {
                while let Some(bytes) = receiver.recv().await {
                    input.write_all(&bytes).await?;
                }
                std::io::Result::Ok(())
            };
            let receive = async {
                loop {
                    let line = read_frame(&mut output).await?;
                    let reply: Reply = serde_json::from_slice(&line)?;
                    if let Some(waiting) = reply_queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&reply.id)
                    {
                        let _ = waiting.send(reply);
                    }
                }
                #[allow(unreachable_code)]
                Result::<(), Error>::Ok(())
            };
            tokio::select! {
                _ = child.wait() => {},
                _ = send => {},
                _ = receive => {},
            }
            reply_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        });
        Ok((
            Self {
                id: AtomicU64::new(1),
                outgoing: sender,
                pending,
                owner,
            },
            ready,
        ))
    }

    pub(super) fn alive(&self) -> bool {
        !self.owner.is_finished()
    }

    pub(super) async fn request(
        &self,
        method: &str,
        body: &Value,
        credential: Option<&str>,
    ) -> Result<(u16, Option<Value>), Error> {
        let permit = self.outgoing.reserve().await?;
        let id = self.id.fetch_add(1, Ordering::Relaxed);
        let mut raw = serde_json::to_vec(&json!({
            "id": id, "method": method, "body": body, "credential": credential,
        }))?;
        raw.push(b'\n');
        if raw.len() > MAX_REQUEST {
            return Err("Managed memory request exceeded its limit".into());
        }
        let (send, receive) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, send);
        let _request = Request {
            id,
            pending: &self.pending,
        };
        permit.send(raw);
        let reply = receive.await?;
        Ok((reply.status, reply.body))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[tokio::test]
    async fn a_cancelled_project_reply_cannot_be_read_by_the_next_request() {
        let home = tempfile::tempdir().unwrap();
        let executable_bytes = br#"#!/usr/bin/python3
import json
import sys
print(json.dumps({
    "protocolVersion": 1, "credentialRef": None,
    "autoCapturePersonal": False, "autoCaptureProjects": []
}), flush=True)
first = json.loads(sys.stdin.readline())
second = json.loads(sys.stdin.readline())
for request in (first, second):
    print(json.dumps({"id": request["id"], "status": 200, "body": request["body"]["projectId"]}), flush=True)
sys.stdin.read()
"#;
        let install = Install {
            version: "fixture".into(),
            _activation: "fixture".into(),
            settings_sha256: String::new(),
            executable_sha256: hoh_protocol::approval::hex(&Sha256::digest(executable_bytes)),
        };
        assert!(!install.verified_release());
        let bin = executable(home.path(), &install.executable_sha256);
        fs::write(&bin, executable_bytes).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let (client, _) = Client::start(home.path(), &install).await.unwrap();
        let first = json!({"projectId": "first"});
        let result = tokio::time::timeout(
            Duration::from_millis(100),
            client.request("context", &first, None),
        )
        .await;
        assert!(result.is_err());
        let reply = tokio::time::timeout(
            Duration::from_secs(3),
            client.request("context", &json!({"projectId": "second"}), None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(reply, (200, Some(json!("second"))));
    }
}
