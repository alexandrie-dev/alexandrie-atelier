use hoh_credentials::{CredentialRef, Credentials, credential_ref};
use hoh_kernel::{Error, Service};
use reqwest::{Client, Url, header::HeaderValue, redirect};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

const RECALL_TIMEOUT: Duration = Duration::from_secs(1);
const SAVE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const TOP_K: usize = 4;
const NAMESPACE_FILE: &str = "atelier-memory-id";

fn read_namespace(mut file: File) -> io::Result<[u8; 32]> {
    let mut namespace = [0; 32];
    file.read_exact(&mut namespace)?;
    if file.read(&mut [0])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid memory ID",
        ));
    }
    Ok(namespace)
}

pub fn profile_namespace(home: &Path) -> io::Result<[u8; 32]> {
    let path = home.join(NAMESPACE_FILE);
    match File::open(&path) {
        Ok(file) => return read_namespace(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut namespace = [0; 32];
    getrandom::fill(&mut namespace).map_err(|error| io::Error::other(error.to_string()))?;
    let mut file = tempfile::NamedTempFile::new_in(home)?;
    file.write_all(&namespace)?;
    file.as_file().sync_all()?;
    // Concurrent engine starts read the same fully written ID. The losing temporary
    // file is removed by its owner.
    match file.persist_noclobber(&path) {
        Ok(_) => Ok(namespace),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            read_namespace(File::open(path)?)
        }
        Err(error) => Err(error.error),
    }
}

pub struct Mem0 {
    client: Client,
    endpoint: Url,
    credential: Option<CredentialRef>,
    credentials: Service<Credentials>,
    profile_namespace: [u8; 32],
}

#[derive(Deserialize)]
struct SearchResponse {
    results: Vec<Memory>,
}

#[derive(Deserialize)]
struct Memory {
    user_id: Option<String>,
    memory: Option<String>,
}

impl Mem0 {
    pub fn new(
        endpoint: Url,
        credential: Option<&str>,
        credentials: Service<Credentials>,
        profile_namespace: [u8; 32],
    ) -> Result<Self, Error> {
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(RECALL_TIMEOUT)
            .build()?;
        Ok(Self {
            client,
            endpoint,
            credential: credential.map(credential_ref).transpose()?,
            credentials,
            profile_namespace,
        })
    }

    pub fn user_id(&self, project_id: Option<&str>) -> String {
        let domain = if project_id.is_some() {
            "project"
        } else {
            "personal"
        };
        let mut hash = Sha256::new();
        hash.update(self.profile_namespace);
        hash.update(b"\0");
        hash.update(domain);
        hash.update(b"\0");
        hash.update(project_id.unwrap_or("").as_bytes());
        let digest: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("atelier-{domain}-{digest}")
    }

    pub async fn search(&self, project_id: Option<&str>, query: &str) -> Vec<String> {
        let scope = self.user_id(project_id);
        let payload = json!({"query": query, "filters": {"user_id": scope}, "top_k": TOP_K});
        let Ok(Ok(response)) = tokio::time::timeout(RECALL_TIMEOUT, async {
            let mut response = self.post("search", &payload, RECALL_TIMEOUT).await?;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err("Mem0 search response exceeded its limit".into());
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice::<SearchResponse>(&body).map_err(Error::from)
        })
        .await
        else {
            return Vec::new();
        };
        response
            .results
            .into_iter()
            .filter(|item| item.user_id.as_deref() == Some(scope.as_str()))
            .filter_map(|item| item.memory)
            .filter(|text| !text.trim().is_empty())
            .take(TOP_K)
            .collect()
    }

    pub async fn save(&self, payload: &Value) -> Result<(), Error> {
        tokio::time::timeout(SAVE_TIMEOUT, self.post("memories", payload, SAVE_TIMEOUT)).await??;
        Ok(())
    }

    async fn post(
        &self,
        route: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<reqwest::Response, Error> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| "Invalid Mem0 path")?
            .pop_if_empty()
            .push(route);
        let mut request = self.client.post(url).timeout(timeout).json(body);
        if let Some(reference) = &self.credential {
            let credential = self
                .credentials
                .resolve(reference)
                .await?
                .ok_or("Mem0 credential is unavailable")?;
            let mut key = HeaderValue::from_str(&credential.value)?;
            key.set_sensitive(true);
            request = request.header("X-API-Key", key);
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(format!("Mem0 returned HTTP {}", response.status().as_u16()).into());
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_starts_use_one_random_id_per_engine_home() {
        let home = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(2);
        let open = || {
            barrier.wait();
            profile_namespace(home.path()).unwrap()
        };
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(open);
            let second = open();
            (first.join().unwrap(), second)
        });
        assert_eq!(first, second);
        assert_eq!(first, profile_namespace(home.path()).unwrap());
        let other = tempfile::tempdir().unwrap();
        assert_ne!(first, profile_namespace(other.path()).unwrap());
        std::fs::write(home.path().join(NAMESPACE_FILE), b"invalid").unwrap();
        assert!(profile_namespace(home.path()).is_err());
    }
}
