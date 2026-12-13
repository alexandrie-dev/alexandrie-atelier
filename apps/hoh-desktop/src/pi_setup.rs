//! Edit the local Pi CLI profile. Only the fields used by the setup form cross IPC.
use hoh_protocol::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

mod models_json;

type Object = Map<String, Value>;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MODELS: &str = "models.json";
const SETTINGS: &str = "settings.json";
const AUTH: &str = "auth.json";

pub(super) fn agent_dir() -> Result<PathBuf, String> {
    let home = std::env::home_dir().ok_or("Could not locate the Pi home directory.")?;
    match std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path),
        Some(path) if path.starts_with("~") => Ok(home.join(path.strip_prefix("~").unwrap())),
        Some(path) if !path.as_os_str().is_empty() => Err(
            "Set PI_CODING_AGENT_DIR to an absolute path so all Pi sessions use the same profile."
                .into(),
        ),
        _ => Ok(home.join(".pi").join("agent")),
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    stored_key: bool,
    other_login: bool,
    models_file_key: bool,
    models: Vec<Model>,
    base_url: Option<String>,
    api: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    id: String,
    name: Option<String>,
    base_url: Option<String>,
    api: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    directory: PathBuf,
    providers: BTreeMap<String, Provider>,
    default_provider: Option<String>,
    default_model: Option<String>,
    default_thinking_level: Option<String>,
    compaction_enabled: bool,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Change {
    SetKey {
        provider: String,
        key: SecretString,
    },
    RemoveKey {
        provider: String,
    },
    SaveModel {
        provider: String,
        id: String,
        name: String,
        base_url: Option<String>,
        api: Option<String>,
    },
    RemoveModel {
        provider: String,
        id: String,
    },
    Defaults {
        model: Option<String>,
        thinking: Option<String>,
        compaction: Option<bool>,
    },
}

fn read_bytes(dir: &Path, file: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(file);
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(b"{}".to_vec()),
        Ok(meta) if meta.is_file() => {}
        _ => return Err(format!("Pi's {file} must be a readable regular file.")),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| format!("Could not read Pi's {file}."))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("Pi's {file} exceeds the 8 MiB editing limit."));
    }
    if bytes.starts_with(b"\xef\xbb\xbf") {
        bytes.drain(..3);
    }
    Ok(bytes)
}

fn parse_object(bytes: &[u8], file: &str) -> Result<Object, String> {
    serde_json::from_slice(bytes).map_err(|e| {
        format!(
            "Expected a JSON object in Pi's {file} (line {}, column {}).",
            e.line(),
            e.column()
        )
    })
}

fn read_object(dir: &Path, file: &str) -> Result<Object, String> {
    let bytes = read_bytes(dir, file)?;
    if file == MODELS {
        models_json::Document::new(&bytes).parse()
    } else {
        parse_object(&bytes, file)
    }
}

fn pretty(value: &Value) -> Result<Vec<u8>, String> {
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|_| "Could not encode the Pi configuration.")?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn text(field: Option<&Value>) -> Option<String> {
    field?.as_str().map(str::to_owned)
}

fn valid_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    }) && !value.chars().any(char::is_whitespace)
}

fn visible_url(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|url| valid_url(url))
        .map(str::to_owned)
}

pub(super) fn read(dir: &Path) -> Result<Profile, String> {
    let mut providers = BTreeMap::<String, Provider>::new();
    for (id, auth) in read_object(dir, AUTH)? {
        let p = providers.entry(id).or_default();
        p.other_login = auth["type"] != "api_key";
        p.stored_key = !p.other_login && auth["key"].as_str().is_some_and(|key| !key.is_empty());
    }
    let config = read_object(dir, MODELS)?;
    if let Some(entries) = config.get("providers") {
        for (id, entry) in entries
            .as_object()
            .ok_or("Expected a providers object in models.json.")?
        {
            let p = providers.entry(id.clone()).or_default();
            let entry = entry
                .as_object()
                .ok_or("Expected a provider object in models.json.")?;
            p.models_file_key = entry.contains_key("apiKey");
            p.base_url = entry.get("baseUrl").and_then(visible_url);
            p.api = text(entry.get("api"));
            if let Some(models) = entry.get("models") {
                for model in models
                    .as_array()
                    .ok_or("Expected a models array in models.json.")?
                {
                    p.models.push(Model {
                        id: model["id"]
                            .as_str()
                            .ok_or("A Pi model is missing its ID in models.json.")?
                            .into(),
                        name: text(model.get("name")),
                        base_url: visible_url(&model["baseUrl"]),
                        api: text(model.get("api")),
                    });
                }
            }
        }
    }
    let settings = read_object(dir, SETTINGS)?;
    Ok(Profile {
        directory: dir.to_owned(),
        providers,
        default_provider: text(settings.get("defaultProvider")),
        default_model: text(settings.get("defaultModel")),
        default_thinking_level: text(settings.get("defaultThinkingLevel")),
        compaction_enabled: settings
            .get("compaction")
            .and_then(|c| c["enabled"].as_bool())
            .unwrap_or(true),
    })
}

fn validate_id(id: &str, provider: bool) -> Result<(), String> {
    if id.trim() != id
        || id.is_empty()
        || id.len() > 512
        || id.chars().any(char::is_control)
        || (provider
            && (id.contains('/') || matches!(id, "__proto__" | "constructor" | "prototype")))
    {
        return Err(if provider {
            "Enter a valid Pi provider ID."
        } else {
            "Enter a valid model ID."
        }
        .into());
    }
    Ok(())
}

fn object_field<'a>(obj: &'a mut Object, key: &str) -> Result<&'a mut Object, String> {
    obj.entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("Expected an object in the existing Pi configuration.".into())
}

fn save_model(
    obj: &mut Object,
    provider: String,
    id: String,
    name: String,
    base_url: Option<String>,
    api: Option<String>,
) -> Result<(), String> {
    validate_id(&provider, true)?;
    validate_id(&id, false)?;
    if base_url.as_deref().is_some_and(|s| !valid_url(s)) {
        return Err(
            "Enter an HTTP or HTTPS base URL without credentials, a query, or a fragment.".into(),
        );
    }
    if api.as_deref().is_some_and(|s| {
        !matches!(
            s,
            "openai-completions"
                | "openai-responses"
                | "anthropic-messages"
                | "google-generative-ai"
        )
    }) {
        return Err("Choose a supported API format.".into());
    }
    let entry = object_field(object_field(obj, "providers")?, &provider)?;
    let inherited_url = entry.get("baseUrl").and_then(Value::as_str).is_some();
    let inherited_api = entry.get("api").and_then(Value::as_str).is_some();
    let models = entry
        .entry("models")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("Expected a models array in models.json.")?;
    let model = match models.iter().position(|m| m["id"] == id) {
        Some(i) => &mut models[i],
        None => {
            if (base_url.is_none() && !inherited_url) || (api.is_none() && !inherited_api) {
                return Err("Enter a base URL and an API format for the new model.".into());
            }
            models.push(json!({"id": id}));
            models.last_mut().unwrap()
        }
    };
    let fields = model
        .as_object_mut()
        .ok_or("Expected a model object in models.json.")?;
    if name.trim().is_empty() {
        fields.remove("name");
    } else {
        fields.insert("name".into(), json!(name.trim()));
    }
    if let Some(url) = base_url {
        fields.insert("baseUrl".into(), json!(url));
    }
    if let Some(api) = api {
        fields.insert("api".into(), json!(api));
    }
    Ok(())
}

fn remove_model(obj: &mut Object, provider: &str, id: &str) -> Result<(), String> {
    let Some(providers) = obj.get_mut("providers").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let Some(entry) = providers.get_mut(provider).and_then(Value::as_object_mut) else {
        return Ok(());
    };
    if let Some(models) = entry.get_mut("models") {
        let models = models
            .as_array_mut()
            .ok_or("Expected a models array in models.json.")?;
        let Some(index) = models.iter().position(|model| model["id"] == id) else {
            return Ok(());
        };
        models.remove(index);
        if models.is_empty() {
            entry.remove("models");
            if entry.is_empty() {
                providers.remove(provider);
            } else if ![
                "baseUrl",
                "headers",
                "compat",
                "apiKey",
                "oauth",
                "authHeader",
            ]
            .iter()
            .any(|field| entry.contains_key(*field))
                && !entry
                    .get("modelOverrides")
                    .and_then(Value::as_object)
                    .is_some_and(|m| !m.is_empty())
            {
                // Pi requires a provider override when only metadata such as its API format remains.
                entry.insert("headers".into(), json!({}));
            }
        }
    }
    Ok(())
}

fn update_key(obj: &mut Object, provider: String, key: Option<SecretString>) -> Result<(), String> {
    validate_id(&provider, true)?;
    if obj
        .get(&provider)
        .is_some_and(|value| value["type"] != "api_key")
    {
        return Err("This provider uses another Pi sign-in. Its credential has been kept.".into());
    }
    if let Some(secret) = key {
        let key = secret.expose().trim();
        if key.is_empty() || key.len() > 16 * 1024 || key.chars().any(char::is_control) {
            return Err("Enter a nonempty, single-line API key.".into());
        }
        // Pi interprets ! as a shell command and $ as interpolation. Store a literal credential.
        let key = key.replace('$', "$$").replace('!', "$!");
        let entry = object_field(obj, &provider)?;
        entry.insert("type".into(), json!("api_key"));
        entry.insert("key".into(), json!(key));
    } else if let Some(entry) = obj.get_mut(&provider).and_then(Value::as_object_mut) {
        entry.remove("key");
        if entry.len() == 1 {
            obj.remove(&provider);
        }
    }
    Ok(())
}

fn set_optional(obj: &mut Object, field: &str, value: &str) {
    if value.is_empty() {
        obj.remove(field);
    } else {
        obj.insert(field.into(), json!(value));
    }
}

impl Change {
    fn file(&self) -> &'static str {
        match self {
            Self::SetKey { .. } | Self::RemoveKey { .. } => AUTH,
            Self::SaveModel { .. } | Self::RemoveModel { .. } => MODELS,
            Self::Defaults { .. } => SETTINGS,
        }
    }

    fn apply(self, obj: &mut Object) -> Result<(), String> {
        match self {
            Self::SetKey { provider, key } => update_key(obj, provider, Some(key)),
            Self::RemoveKey { provider } => update_key(obj, provider, None),
            Self::SaveModel {
                provider,
                id,
                name,
                base_url,
                api,
            } => save_model(obj, provider, id, name, base_url, api),
            Self::RemoveModel { provider, id } => remove_model(obj, &provider, &id),
            Self::Defaults {
                model,
                thinking,
                compaction,
            } => {
                if let Some(slug) = model {
                    let (provider, id) = if slug.is_empty() {
                        ("", "")
                    } else {
                        let (provider, id) =
                            slug.split_once('/').ok_or("Choose a provider and model.")?;
                        validate_id(provider, true)?;
                        validate_id(id, false)?;
                        (provider, id)
                    };
                    set_optional(obj, "defaultProvider", provider);
                    set_optional(obj, "defaultModel", id);
                }
                if let Some(level) = thinking {
                    if !matches!(
                        level.as_str(),
                        "" | "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    ) {
                        return Err("Choose a Pi thinking level.".into());
                    }
                    set_optional(obj, "defaultThinkingLevel", &level);
                }
                if let Some(enabled) = compaction {
                    object_field(obj, "compaction")?.insert("enabled".into(), json!(enabled));
                }
                Ok(())
            }
        }
    }
}

/// Pi's proper-lockfile takes a directory lock next to auth.json and settings.json.
struct PiLock(PathBuf);
impl Drop for PiLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) fn save(dir: &Path, change: Change) -> Result<(), String> {
    let file = change.file();
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dirs.mode(0o700);
    }
    dirs.create(dir)
        .map_err(|_| "Could not create the Pi profile directory.")?;
    // Pi only reads models.json. An OS lock serializes our editors and releases on process exit.
    let _models_lock;
    let _pi_lock;
    if file == MODELS {
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".atelier-models.lock"))
            .map_err(|_| "Could not open the Pi models lock.")?;
        lock.try_lock()
            .map_err(|_| "Pi models are being edited. Try saving again.")?;
        _models_lock = lock;
    } else {
        let path = dir.join(format!("{file}.lock"));
        fs::create_dir(&path).map_err(|err| {
            if err.kind() == ErrorKind::AlreadyExists {
                format!("Pi is using {file}. Try saving again.")
            } else {
                format!("Could not lock Pi's {file}.")
            }
        })?;
        _pi_lock = PiLock(path);
    }
    let bytes = if file == MODELS {
        let original = read_bytes(dir, file)?;
        let document = models_json::Document::new(&original);
        let before = document.parse()?;
        let mut after = before.clone();
        change.apply(&mut after)?;
        document.encode(&Value::Object(before), &Value::Object(after))?
    } else {
        let mut obj = read_object(dir, file)?;
        change.apply(&mut obj)?;
        pretty(&Value::Object(obj))?
    };
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("Pi's {file} would exceed 8 MiB."));
    }
    super::host_config::write_atomic(&dir.join(file), &bytes)
        .map_err(|_| format!("Could not save Pi's {file}."))
}

#[cfg(test)]
mod tests;
