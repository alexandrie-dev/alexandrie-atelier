use hoh_agent::conversation_memory::valid_project_id;
use hoh_kernel::Error;
use serde::Deserialize;
use std::{collections::BTreeMap, io::ErrorKind, path::Path};
use tokio::io::AsyncReadExt;
use url::{Host, Url};

pub const SETTINGS_FILE: &str = "atelier-memory.json";
const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_LIST_BYTES: usize = 2 * 1024;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub credential_ref: Option<String>,
    pub response_preferences: Vec<String>,
    pub auto_capture_personal: bool,
    pub projects: BTreeMap<String, ProjectSettings>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectSettings {
    pub rules: Vec<String>,
    pub auto_capture: bool,
}

impl Settings {
    pub async fn load(home: &Path) -> Result<Self, Error> {
        let file = match tokio::fs::File::open(home.join(SETTINGS_FILE)).await {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err("Atelier memory settings exceed 64 KiB".into());
        }
        let settings: Self = serde_json::from_slice(&bytes)?;
        settings.validate()?;
        Ok(settings)
    }

    fn validate(&self) -> Result<(), Error> {
        if self
            .response_preferences
            .iter()
            .map(String::len)
            .sum::<usize>()
            > MAX_LIST_BYTES
        {
            return Err("Atelier response preferences exceed 2 KiB".into());
        }
        for (project, settings) in &self.projects {
            if !valid_project_id(project) {
                return Err("Invalid Atelier project ID in memory settings".into());
            }
            if settings.rules.iter().map(String::len).sum::<usize>() > MAX_LIST_BYTES {
                return Err("Atelier project memory rules exceed 2 KiB".into());
            }
        }
        Ok(())
    }

    pub fn project(&self, id: Option<&str>) -> Option<&ProjectSettings> {
        id.and_then(|id| self.projects.get(id))
    }

    pub fn auto_capture(&self, id: Option<&str>) -> bool {
        match id {
            Some(id) => self
                .project(Some(id))
                .is_some_and(|settings| settings.auto_capture),
            None => self.auto_capture_personal,
        }
    }
}

pub fn endpoint(value: &str) -> Result<Url, Error> {
    let url = Url::parse(value).map_err(|_| "Invalid Mem0 server URL")?;
    let loopback = match url.host() {
        Some(Host::Ipv4(addr)) => addr.is_loopback(),
        Some(Host::Ipv6(addr)) => addr.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    };
    if url.host().is_none()
        || !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Mem0 needs a credential-free HTTPS URL or a local HTTP URL".into());
    }
    Ok(url)
}
