//! Shared HTTP pieces: client, headers, model list parsing, abort/timeout guard.
use crate::error::failure;
use hoh_error::{HarnessError, SharedError};
use hoh_llm::{BuiltinLlmFailureCode as Code, LlmErrorOptions};
use hoh_timeout::AbortSignal;
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

fn is_loopback_target(base_url: &str) -> bool {
    url::Url::parse(base_url).ok().is_some_and(|url| {
        url.host_str().is_some_and(|host| {
            let host = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        })
    })
}

fn configured_proxy(base_url: &str, env: &HashMap<String, String>) -> Result<Option<url::Url>, ()> {
    let target = url::Url::parse(base_url).map_err(|_| ())?;
    let host = target.host_str().ok_or(())?;
    let no_proxy = env
        .get("NO_PROXY")
        .or_else(|| env.get("no_proxy"))
        .into_iter()
        .flat_map(|value| value.split([',', ' ']))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .any(|entry| {
            entry == "*"
                || host.eq_ignore_ascii_case(entry.trim_start_matches('.'))
                || host.to_ascii_lowercase().ends_with(&format!(
                    ".{}",
                    entry.trim_start_matches('.').to_ascii_lowercase()
                ))
        });
    if no_proxy || is_loopback_target(base_url) {
        return Ok(None);
    }
    let names = match target.scheme() {
        "https" => ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"],
        "http" => ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"],
        _ => return Ok(None),
    };
    let proxy = names.iter().find_map(|name| {
        env.get(*name)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    });
    proxy
        .map(|value| url::Url::parse(value).map_err(|_| ()))
        .transpose()
}

pub fn client(connect_timeout_ms: u64, base_url: &str) -> Result<reqwest::Client, HarnessError> {
    let local = is_loopback_target(base_url);
    let mut builder =
        reqwest::Client::builder().connect_timeout(Duration::from_millis(connect_timeout_ms));
    if local {
        builder = builder.no_proxy();
    } else {
        let env: HashMap<_, _> = [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
        .collect();
        if let Some(proxy) = configured_proxy(base_url, &env).map_err(|_| {
            failure(
                Code::InvalidConfig,
                "Configured HTTP proxy URL is invalid".into(),
            )
        })? {
            builder = builder.proxy(reqwest::Proxy::all(proxy.as_str()).map_err(|_| {
                failure(
                    Code::InvalidConfig,
                    "Configured HTTP proxy URL is invalid".into(),
                )
            })?);
        }
    }
    builder
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| {
            failure(
                Code::InvalidConfig,
                format!("HTTP client cannot be built: {e}"),
            )
        })
}

#[cfg(test)]
mod proxy_tests {
    use super::{configured_proxy, is_loopback_target};
    use std::collections::HashMap;

    #[test]
    fn only_loopback_destinations_bypass_environment_proxies() {
        for local in [
            "http://localhost:8080/v1",
            "http://127.0.0.1:8080/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(is_loopback_target(local), "{local}");
        }
        for remote in [
            "http://192.168.1.20:8080/v1",
            "https://api.deepseek.com/anthropic",
            "https://models.example/v1",
        ] {
            assert!(!is_loopback_target(remote), "{remote}");
        }
    }

    #[test]
    fn remote_requests_use_configured_proxy_and_respect_no_proxy() {
        let env = HashMap::from([
            ("HTTPS_PROXY".into(), "http://proxy.fixture:8080".into()),
            ("NO_PROXY".into(), ".direct.fixture".into()),
        ]);
        assert_eq!(
            configured_proxy("https://api.deepseek.com/anthropic", &env)
                .unwrap()
                .unwrap()
                .host_str(),
            Some("proxy.fixture")
        );
        assert!(
            configured_proxy("https://models.direct.fixture/v1", &env)
                .unwrap()
                .is_none()
        );
        assert!(
            configured_proxy("http://127.0.0.1:8080/v1", &env)
                .unwrap()
                .is_none()
        );
    }
}

pub fn user_agent() -> String {
    hoh_llm::attribution_headers(None)
        .ok()
        .and_then(|mut headers| headers.shift_remove("user-agent"))
        .unwrap_or_else(|| "hoh".into())
}

pub fn authorized(
    request: reqwest::RequestBuilder,
    api_key: Option<&str>,
    user_agent: &str,
) -> reqwest::RequestBuilder {
    let request = request.header("user-agent", user_agent);
    match api_key {
        Some(key) => request.header("authorization", format!("Bearer {key}")),
        None => request,
    }
}

/// Ids from a `GET /models` body: `{"data": [{"id": ..}]}`; Ollama's native `models` list also.
/// A model whose id contains the API key in use is dropped: the id would carry the key into the
/// model list and the probe result.
pub fn model_ids(body: &Value, api_key: Option<&str>) -> Vec<String> {
    ["data", "models"]
        .iter()
        .find_map(|key| body.get(*key).and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry
                .get("id")
                .or_else(|| entry.get("name"))
                .and_then(Value::as_str)
        })
        .filter(|id| !crate::error::mentions_secret(id, api_key))
        .map(str::to_owned)
        .collect()
}

pub fn aborted(reason: Option<SharedError>) -> HarnessError {
    failure_with_cause(Code::Aborted, "OpenAI-compatible request aborted", reason)
}

pub fn failure_with_cause(code: Code, message: &str, cause: Option<SharedError>) -> HarnessError {
    crate::error::failure_with(
        code,
        message.to_owned(),
        LlmErrorOptions {
            cause,
            ..Default::default()
        },
    )
}

pub fn transport(error: &reqwest::Error) -> HarnessError {
    failure(
        Code::Transport,
        format!("OpenAI-compatible request failed: {error}"),
    )
}

/// Run one network wait with the caller's abort signal and an idle limit.
pub async fn guarded<T, F>(
    signal: Option<&AbortSignal>,
    idle: Duration,
    what: &str,
    future: F,
) -> Result<T, HarnessError>
where
    F: Future<Output = Result<T, reqwest::Error>>,
{
    let abort = async {
        match signal {
            Some(signal) => Some(signal.cancelled().await),
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        reason = abort => Err(aborted(reason)),
        result = tokio::time::timeout(idle, future) => match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(transport(&error)),
            Err(_) => Err(failure(
                Code::Timeout,
                format!("OpenAI-compatible {what} idle timeout ({} ms without data)", idle.as_millis()),
            )),
        },
    }
}
