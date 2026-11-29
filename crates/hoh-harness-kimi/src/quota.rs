use hoh_external_harness::{ExecutorLimitWindow, HarnessFailure, code};
use serde_json::Value;

use crate::api::parse_reset;

pub(crate) const USAGE_LIMIT: &str = "kimi-usage-limit";

#[derive(Clone, Copy)]
pub(crate) enum Quota {
    FiveHour,
    Weekly,
    Monthly,
    Balance,
    Unknown,
}

impl Quota {
    fn from_message(message: &str) -> Self {
        if [
            "credit balance",
            "extra usage balance",
            "extra usage limit set for",
        ]
        .iter()
        .any(|part| message.contains(part))
        {
            Self::Balance
        } else if message.contains("5-hour") {
            Self::FiveHour
        } else if message.contains("weekly") || message.contains("7-day") {
            Self::Weekly
        } else if message.contains("monthly") || message.contains("billing cycle") {
            Self::Monthly
        } else {
            Self::Unknown
        }
    }

    pub(crate) fn reset(self, windows: &[ExecutorLimitWindow]) -> Option<u64> {
        let mut exhausted = windows.iter().filter(|window| {
            window.remaining_percent == 0
                && match self {
                    Self::FiveHour => window.window_minutes == Some(300),
                    Self::Weekly => window.window_minutes == Some(10080),
                    Self::Monthly => window
                        .name
                        .as_deref()
                        .is_some_and(|name| name.starts_with("Monthly")),
                    Self::Balance => false,
                    Self::Unknown => true,
                }
        });
        exhausted
            .try_fold(0, |latest, window| Some(latest.max(window.resets_at?)))
            .filter(|time| *time > 0)
    }

    fn message(self) -> &'static str {
        match self {
            Self::FiveHour => "Kimi Code’s 5-hour usage limit has been reached.",
            Self::Weekly => "Kimi Code’s weekly usage limit has been reached.",
            Self::Monthly => "Kimi Code’s monthly usage limit has been reached.",
            Self::Balance => "The Kimi Code usage balance has run out.",
            Self::Unknown => "The Kimi Code usage limit has been reached.",
        }
    }
}

/// ACP errors can wrap provider data. The native journal puts the provider status in details.
/// Classify known quota errors without sending upstream error bodies to the window.
pub(crate) fn quota_failure(
    error: &Value,
    managed_model: bool,
) -> Option<(HarnessFailure, Option<Quota>)> {
    let data = &error["data"];
    let status = status(error);
    let typed = [error, data, &data["error"]].into_iter().any(|error| {
        error["name"] == "APIProviderQuotaExhaustedError"
            || ["code", "kind", "type"].into_iter().any(|key| {
                matches!(
                    error[key].as_str(),
                    Some(
                        "quota_exhausted"
                            | "provider.quota_exhausted"
                            | "insufficient_quota"
                            | "exceeded_current_quota_error"
                    )
                )
            })
    });
    let message = [&data["error"], data, error]
        .into_iter()
        .find_map(|value| value["message"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let quota_text = [
        "usage limit",
        "quota exhausted",
        "quota is exhausted",
        "quota has been exhausted",
        "quota exceeded",
        "exceeded your current quota",
        "insufficient quota",
        "credit balance is insufficient",
        "extra usage balance has run out",
        "extra usage limit set for your account",
    ]
    .iter()
    .any(|part| message.contains(part));
    if !(typed || matches!(status, Some(402 | 403 | 429)) && quota_text) {
        return None;
    }
    if !managed_model {
        return Some((
            HarnessFailure::new(
                code::HARNESS,
                "The model provider’s usage quota has been reached.",
            ),
            None,
        ));
    }
    let quota = Quota::from_message(&message);
    let mut failure = HarnessFailure::new(USAGE_LIMIT, quota.message());
    failure.resets_at = [error, data, &error["details"], &data["error"]]
        .into_iter()
        .find_map(|value| {
            ["resetsAt", "resetAt", "reset_at"]
                .into_iter()
                .find_map(|key| parse_reset(&value[key]))
        });
    Some((failure, Some(quota)))
}

fn status(error: &Value) -> Option<i64> {
    [
        error,
        &error["data"],
        &error["details"],
        &error["data"]["error"],
    ]
    .into_iter()
    .find_map(|value| {
        ["statusCode", "status_code", "status"]
            .into_iter()
            .find_map(|key| value[key].as_i64())
    })
    .or_else(|| error["code"].as_i64().filter(|code| *code >= 400))
}

pub(crate) fn turn_failure(error: &Value) -> HarnessFailure {
    let message = if status(error) == Some(429) {
        "Kimi Code is receiving too many requests. Try again shortly."
    } else {
        "Kimi Code could not complete the turn."
    };
    HarnessFailure::new(code::HARNESS, message)
}
