//! Account metadata from Kimi's local API. The CLI keeps OAuth and model credentials.

use std::path::Path;
use std::time::Duration;

use hoh_external_harness::{
    ExecutorLimitWindow, Frame, HarnessEffort, HarnessFailure, HarnessModel, HarnessResult,
    ProcessSpec, Supervisor, SupervisorLimits, code,
};
use reqwest::{Client, Method, Url, redirect};
use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: usize = 2 * 1024 * 1024;

pub(crate) struct Api {
    process: Supervisor,
    client: Client,
    origin: Url,
    token: String,
}

impl Api {
    pub(crate) fn supported(version: Option<&str>) -> bool {
        let minor = version
            .and_then(|version| version.strip_prefix("2."))
            .and_then(|version| version.split('.').next())
            .and_then(|version| version.parse::<u32>().ok());
        // Kimi added the ephemeral-token bootstrap in 2.7.
        minor.is_none_or(|minor| minor >= 7)
    }

    pub(crate) async fn open(executable: &Path, cwd: &Path) -> HarnessResult<Self> {
        let process = Supervisor::spawn(
            &ProcessSpec {
                program: executable.to_owned(),
                args: ["web", "--json", "--host", "127.0.0.1", "--port", "0"]
                    .map(str::to_owned)
                    .to_vec(),
                cwd: Some(cwd.to_owned()),
                ..Default::default()
            },
            SupervisorLimits::default(),
            None,
        )?;
        let mut frames = process.take_frames().expect("new process owns its stdout");
        let ready = match tokio::time::timeout(TIMEOUT, frames.recv()).await {
            Ok(Some(Frame::Message(ready))) => ready,
            Ok(Some(Frame::Closed { .. }) | None) => {
                process.stderr_drained(Duration::from_millis(100)).await;
                let detail = process.stderr_tail();
                return Err(HarnessFailure::new(
                    code::CLOSED,
                    if detail.is_empty() {
                        "Kimi Code account service exited before it was ready.".to_owned()
                    } else {
                        format!("Kimi Code account service exited before it was ready: {detail}")
                    },
                ));
            }
            Ok(Some(Frame::Violation(_))) => return Err(api_error()),
            Err(_) => {
                return Err(HarnessFailure::new(
                    code::TIMEOUT,
                    "Kimi Code account service did not start.",
                ));
            }
        };
        let origin = ready["origin"]
            .as_str()
            .and_then(|origin| Url::parse(origin).ok())
            .filter(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port().is_some_and(|port| port > 0)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
            .ok_or_else(api_error)?;
        let token = ready["token"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(api_error)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| api_error())?;
        Ok(Self {
            process,
            client,
            origin,
            token: token.to_owned(),
        })
    }

    async fn request(&self, method: Method, path: &str) -> HarnessResult<reqwest::Response> {
        let url = self.origin.join(path).map_err(|_| api_error())?;
        self.client
            .request(method, url)
            .bearer_auth(&self.token)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| api_error())
    }

    async fn get(&self, path: &str) -> HarnessResult<Value> {
        let mut response = self.request(Method::GET, path).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| api_error())? {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err(api_error());
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut result: Value = serde_json::from_slice(&bytes).map_err(|_| api_error())?;
        if result["code"] != 0 {
            return Err(api_error());
        }
        Ok(result["data"].take())
    }

    pub(crate) async fn close(self) {
        let shutdown = self.request(Method::POST, "/api/v1/shutdown");
        let _ = tokio::time::timeout(Duration::from_secs(1), shutdown).await;
        let _ = self.process.wait_timeout(Duration::from_secs(1)).await;
    }

    pub(crate) async fn models(&self) -> HarnessResult<Vec<HarnessModel>> {
        let (catalog, config) =
            tokio::join!(self.get("/api/v1/models"), self.get("/api/v1/config"));
        let config = config.unwrap_or_default();
        let default = config["default_model"].as_str();
        let catalog = catalog?;
        let models = catalog["items"].as_array().ok_or_else(api_error)?;
        Ok(model_catalog(models, default))
    }

    pub(crate) async fn usage(&self) -> HarnessResult<Option<Vec<ExecutorLimitWindow>>> {
        let providers = self.get("/api/v1/providers").await?;
        let providers = providers["items"].as_array().ok_or_else(api_error)?;
        if !providers.iter().any(|provider| {
            provider["id"] == "managed:kimi-code" && provider["status"] == "connected"
        }) {
            return Ok(None);
        }
        let result = self.get("/api/v1/oauth/usage").await?;
        if result["kind"] != "ok" {
            return Err(api_error());
        }
        Ok(Some(usage_windows(&result["quota"]["usages"])))
    }
}

const WINDOWS: [(&str, Option<&str>, Option<u32>); 4] = [
    ("limit5h", None, Some(300)),
    ("limit7d", None, Some(10080)),
    ("monthTotal", Some("Monthly"), None),
    ("monthCode", Some("Monthly Kimi Code"), None),
];

pub(crate) fn parse_reset(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| {
            let timestamp = value.as_str()?.parse::<jiff::Timestamp>().ok()?;
            u64::try_from(timestamp.as_second()).ok()
        })
        .filter(|seconds| *seconds > 0 && *seconds <= 8_640_000_000_000)
}

fn usage_windows(usage: &Value) -> Vec<ExecutorLimitWindow> {
    WINDOWS
        .into_iter()
        .filter_map(|(id, name, window_minutes)| {
            let window = &usage[id];
            let used = window["usedRatio"].as_f64()?.clamp(0.0, 1.0);
            Some(ExecutorLimitWindow {
                name: name.map(str::to_owned),
                window_minutes,
                remaining_percent: 100 - (used * 100.0).floor() as u8,
                resets_at: parse_reset(&window["resetAt"]),
            })
        })
        .collect()
}

fn model_catalog(models: &[Value], default: Option<&str>) -> Vec<HarnessModel> {
    let mut models: Vec<_> = models
        .iter()
        .filter_map(|model| model_info(model, default))
        .collect();
    let Some(current) = models.iter().find(|model| model.is_default) else {
        return with_native_default(models, false);
    };
    if current.id != "default" && models.iter().all(|model| model.id != "default") {
        models.push(native_default(Some(current), false));
    }
    models
}

pub(crate) fn with_native_default(
    mut models: Vec<HarnessModel>,
    use_current_effort: bool,
) -> Vec<HarnessModel> {
    let current = models
        .iter()
        .find(|model| use_current_effort && model.is_default);
    let native = native_default(current, true);
    models.retain(|model| model.id != "default");
    for model in &mut models {
        model.is_default = false;
    }
    models.insert(0, native);
    models
}

fn native_default(current: Option<&HarnessModel>, is_default: bool) -> HarnessModel {
    HarnessModel {
        id: "default".into(),
        display_name: Some("Kimi Code default".into()),
        is_default,
        effort_levels: current
            .map(|model| model.effort_levels.clone())
            .unwrap_or_default(),
        default_effort: current.and_then(|model| model.default_effort.clone()),
    }
}

fn model_info(model: &Value, default: Option<&str>) -> Option<HarnessModel> {
    let id = model["model"].as_str().filter(|id| !id.is_empty())?;
    let capabilities = model["capabilities"].as_array();
    let supports = |capability: &str| {
        capabilities.is_some_and(|caps| caps.iter().any(|value| value == capability))
    };
    let always_thinking = supports("always_thinking");
    let selectable_efforts: Vec<&str> = model["support_efforts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let thinking = always_thinking
        || supports("thinking")
        || !selectable_efforts.is_empty()
        || id.ends_with("/kimi-for-coding")
        || id.ends_with("/kimi-code");
    let (effort_levels, default_effort) = if thinking {
        let fallback = selectable_efforts
            .get(selectable_efforts.len() / 2)
            .copied()
            .unwrap_or("on");
        let default_effort = if id == default.unwrap_or_default() && !always_thinking {
            None // The account's current thinking setting can override the model default.
        } else {
            Some(
                model["default_effort"]
                    .as_str()
                    .unwrap_or(fallback)
                    .to_owned(),
            )
        };
        let levels = (!always_thinking)
            .then_some("off")
            .into_iter()
            .chain(if selectable_efforts.is_empty() {
                vec!["on"]
            } else {
                selectable_efforts
            })
            .map(|id| HarnessEffort {
                id: id.to_owned(),
                description: None,
            })
            .collect();
        (levels, default_effort)
    } else {
        (Vec::new(), None)
    };
    Some(HarnessModel {
        id: id.to_owned(),
        display_name: model["display_name"].as_str().map(str::to_owned),
        is_default: default == Some(id),
        effort_levels,
        default_effort,
    })
}

fn api_error() -> HarnessFailure {
    HarnessFailure::new(
        code::HARNESS,
        "Could not read Kimi Code account information.",
    )
}

#[cfg(test)]
mod tests {
    use super::{model_catalog, with_native_default};
    use serde_json::json;

    #[test]
    fn uses_the_native_default_when_account_configuration_cannot_name_a_model() {
        let items = [
            json!({"model": "kimi-code/compact"}),
            json!({"model": "kimi-code/pro"}),
        ];
        for default in [None, Some("removed")] {
            let models = model_catalog(&items, default);
            assert_eq!(models[0].id, "default");
            assert!(models[0].is_default);
            assert!(models[0].effort_levels.is_empty());
            assert_eq!(models[1].id, "kimi-code/compact");
            assert_eq!(models[2].id, "kimi-code/pro");
            assert!(models[1..].iter().all(|model| !model.is_default));
        }
    }

    #[test]
    fn keeps_the_configured_models_effort_controls_on_the_native_alias() {
        let models = model_catalog(
            &[json!({
                "model": "kimi-code/pro",
                "capabilities": ["always_thinking"],
                "support_efforts": ["high", "max"],
                "default_effort": "max"
            })],
            Some("kimi-code/pro"),
        );
        assert!(models[0].is_default);
        let alias = &models[1];
        assert_eq!(alias.id, "default");
        assert!(!alias.is_default);
        assert_eq!(alias.default_effort.as_deref(), Some("max"));
        assert_eq!(
            alias
                .effort_levels
                .iter()
                .map(|level| level.id.as_str())
                .collect::<Vec<_>>(),
            ["high", "max"]
        );
    }

    #[test]
    fn cached_catalog_drops_the_last_known_default_marker() {
        let models = model_catalog(
            &[json!({
                "model": "kimi-code/pro",
                "display_name": "Kimi Pro",
                "capabilities": ["thinking"]
            })],
            Some("kimi-code/pro"),
        );
        assert!(models[0].is_default);
        let models = with_native_default(models, false);
        assert_eq!(models[0].id, "default");
        assert!(models[0].is_default);
        assert!(models[0].effort_levels.is_empty());
        assert!(!models[1].effort_levels.is_empty());
        assert_eq!(models[1].id, "kimi-code/pro");
        assert_eq!(models[1].display_name.as_deref(), Some("Kimi Pro"));
        assert!(!models[1].is_default);
    }
}
