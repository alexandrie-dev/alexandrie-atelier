//! Read the saved transcript without attaching to its writer.

use hoh_external_harness::{
    HarnessFailure, SharedHistoryMessage, SharedHistoryTurn, Supervisor, code,
};
use serde_json::{Value, json};
use std::time::Duration;

use super::{CodexSession, METHOD_NOT_FOUND};

impl CodexSession {
    pub(crate) async fn read_shared_history(
        supervisor: Supervisor,
        timeout: Duration,
        cwd: String,
        thread: &str,
        after_ms: i64,
    ) -> Result<Vec<SharedHistoryTurn>, HarnessFailure> {
        let (session, _events, _) =
            Self::open(supervisor, 1, timeout, cwd, false, None, None, None).await?;
        let result = session.read_history_pages(thread, after_ms).await;
        session.terminate_now(Duration::from_millis(300)).await;
        result
    }

    async fn read_history_pages(
        &self,
        thread: &str,
        after_ms: i64,
    ) -> Result<Vec<SharedHistoryTurn>, HarnessFailure> {
        let mut turns = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..32 {
            let response = self
                .request(
                    "thread/turns/list",
                    json!({
                        "threadId": thread, "cursor": cursor, "limit": 20, "sortDirection": "desc",
                        "itemsView": "summary",
                    }),
                )
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) if cursor.is_none() && error.code == METHOD_NOT_FOUND => {
                    let response = self
                        .request(
                            "thread/read",
                            json!({
                                "threadId": thread, "includeTurns": true,
                            }),
                        )
                        .await?;
                    if response["thread"]["id"].as_str() != Some(thread) {
                        return Err(invalid_history());
                    }
                    return Ok(response["thread"]["turns"]
                        .as_array()
                        .ok_or_else(invalid_history)?
                        .iter()
                        .filter_map(|turn| read_turn(turn, after_ms))
                        .collect());
                }
                Err(error) => return Err(error),
            };
            let page = response["data"].as_array().ok_or_else(invalid_history)?;
            turns.extend(page.iter().filter_map(|turn| read_turn(turn, after_ms)));
            let next = response["nextCursor"].as_str();
            if next.is_none()
                || page
                    .iter()
                    .any(|turn| turn_start(turn).is_some_and(|at| at <= after_ms))
            {
                turns.reverse();
                return Ok(turns);
            }
            if next == cursor.as_deref() || page.is_empty() {
                return Err(invalid_history());
            }
            cursor = next.map(str::to_owned);
        }
        Err(HarnessFailure::new(
            code::PROTOCOL,
            "Codex history exceeds the supported number of pages.",
        ))
    }
}

fn invalid_history() -> HarnessFailure {
    HarnessFailure::new(code::PROTOCOL, "Codex returned an invalid transcript page.")
}

fn unix_ms(seconds: &Value) -> Option<i64> {
    seconds
        .as_i64()
        .filter(|value| *value > 0)?
        .checked_mul(1000)
}

fn turn_start(turn: &Value) -> Option<i64> {
    if let Some(time) = turn["items"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| item["type"] == "userMessage")?["startedAtMs"].as_i64()
        })
        .filter(|at| *at > 0)
    {
        return Some(time);
    }
    // Native UUIDv7 turn IDs preserve millisecond precision even in rollouts with seconds-only times.
    if let Some((high, low)) = turn["id"]
        .as_str()
        .filter(|id| id.len() == 36 && id.as_bytes().get(14) == Some(&b'7'))
        .and_then(|id| Some((id.get(..8)?, id.get(9..13)?)))
        && let (Ok(high), Ok(low)) = (i64::from_str_radix(high, 16), i64::from_str_radix(low, 16))
    {
        return Some((high << 16) | low);
    }
    unix_ms(&turn["startedAt"])
}

fn read_turn(turn: &Value, after_ms: i64) -> Option<SharedHistoryTurn> {
    let started_at = turn_start(turn).filter(|at| *at > after_ms)?;
    if turn["status"] != "completed" {
        return None;
    }
    let items = turn["items"].as_array()?;
    let mut messages = Vec::new();
    for item in items {
        match item["type"].as_str() {
            Some("userMessage") => {
                let prompt = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|content| content["type"] == "text")
                    .filter_map(|content| content["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !prompt.is_empty() {
                    messages.push(SharedHistoryMessage::User(prompt));
                }
            }
            Some("agentMessage") => {
                if let Some(text) = item["text"].as_str().filter(|text| !text.is_empty()) {
                    messages.push(SharedHistoryMessage::Assistant(text.to_owned()));
                }
            }
            _ => {}
        }
    }
    if !messages
        .iter()
        .any(|message| matches!(message, SharedHistoryMessage::User(_)))
    {
        return None;
    }
    let completed_at = items
        .iter()
        .filter_map(|item| item["completedAtMs"].as_i64())
        .max()
        .into_iter()
        .chain(unix_ms(&turn["completedAt"]))
        .max()
        .unwrap_or(started_at)
        .max(started_at);
    Some(SharedHistoryTurn {
        started_at,
        completed_at,
        messages,
    })
}
