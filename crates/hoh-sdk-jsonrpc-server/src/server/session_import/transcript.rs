use hoh_error::BoxError;
use hoh_util_time::{InstantResult, parse_offset_instant};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::BufRead;

pub(super) struct Message {
    pub user: bool,
    pub text: String,
    pub time: i64,
    pub model: Option<String>,
}

#[derive(Default)]
pub(super) struct Transcript {
    pub provider: &'static str,
    pub title: String,
    pub folder: String,
    pub messages: Vec<Message>,
    pub fingerprint: String,
}

fn time(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return (1..=253_402_300_799_999)
            .contains(&number)
            .then_some(number);
    }
    match parse_offset_instant(value.as_str()?) {
        InstantResult::Accepted { epoch } if epoch > 0 => Some(epoch),
        _ => None,
    }
}

// Only conversational text. Tool results may contain arbitrary output, secrets,
// instructions and filesystem references. They are never promoted to prompts.
fn content(value: &Value, user: bool) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str()? {
            "text" | "input_text" | "output_text" => block["text"].as_str(),
            _ => None,
        })
        // The user request and harness reminders can occupy separate blocks
        // inside the same message. Never drop the whole request on that basis.
        .filter(|text| !user || !injected(text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn message(value: &Value, at: i64) -> Option<Message> {
    let user = match value["role"].as_str()? {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    let text = content(&value["content"], user);
    if text.trim().is_empty() {
        return None;
    }
    Some(Message {
        user,
        text,
        time: time(&value["timestamp"]).unwrap_or(at),
        model: value["model"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
    })
}

fn injected(text: &str) -> bool {
    let text = text.trim_start();
    [
        "# AGENTS.md instructions for ",
        "<environment_context>",
        "<permissions instructions>",
        "<system-reminder>",
        "<local-command-",
        "<command-name>",
        "<task-notification>",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

#[derive(Default)]
struct Branch {
    entries: HashMap<String, (Option<String>, Option<Message>)>,
    leaf: Option<String>,
}

impl Branch {
    fn insert(&mut self, row: &Value, id: &str, parent: &str, message: Option<Message>) {
        if let Some(key) = row[id].as_str() {
            // Claude also logs background progress, sometimes late and with
            // an older parent. It can connect two nodes but cannot select a branch.
            if row["type"] != "progress" {
                self.leaf = Some(key.to_owned());
            }
            self.entries.insert(
                key.to_owned(),
                (row[parent].as_str().map(str::to_owned), message),
            );
        }
    }

    fn messages(mut self) -> Result<Vec<Message>, BoxError> {
        let mut messages = Vec::new();
        let mut seen = HashSet::new();
        while let Some(key) = self.leaf.take() {
            if !seen.insert(key.clone()) {
                return Err("Invalid cycle in session history".into());
            }
            let Some((parent, message)) = self.entries.remove(&key) else {
                break;
            };
            if let Some(message) = message {
                messages.push(message);
            }
            self.leaf = parent;
        }
        messages.reverse();
        Ok(messages)
    }
}

impl Transcript {
    pub(super) fn parse(reader: impl BufRead, fallback_time: i64) -> Result<Self, BoxError> {
        let mut chat = Self::default();
        let mut digest = Sha256::new();
        let mut at = fallback_time;
        let mut codex_pending = None;
        let mut branch = Branch::default();
        let mut kimi_prompt: Option<String> = None;
        let mut kimi_parts: Option<Message> = None;
        for (index, line) in reader.lines().enumerate() {
            let line = line?;
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }
            digest.update(line.as_bytes());
            digest.update(b"\n");
            let row: Value = serde_json::from_str(line)
                .map_err(|_| format!("Invalid session JSON on line {}", index + 1))?;
            if !row.is_object() {
                return Err("Expected JSONL session records".into());
            }
            let kind = row["type"].as_str().unwrap_or("");
            let payload = &row["payload"];
            at = time(&row["timestamp"])
                .or_else(|| time(&row["time"]))
                .unwrap_or(at);
            let provider = match kind {
                "session_meta" | "event_msg" | "response_item" => "codex",
                "session" if row["version"].is_number() && row["id"].is_string() => "pi",
                "message" if row["message"]["role"].is_string() => "pi",
                "user" | "assistant" | "custom-title" => "claude",
                _ if chat.provider == "pi" && row["id"].is_string() => "pi",
                _ if row["uuid"].is_string() && row.get("parentUuid").is_some() => "claude",
                "turn.prompt"
                | "context.append_message"
                | "context.append_loop_event"
                | "turn.ended" => "kimi",
                _ if row["role"].is_string() => "kimi",
                _ => continue,
            };
            if !chat.provider.is_empty() && chat.provider != provider {
                return Err("Mixed session formats".into());
            }
            chat.provider = provider;
            if provider == "kimi" && row["agentId"].as_str().is_some_and(|id| id != "main") {
                continue;
            }
            let cwd = if provider == "codex" {
                &payload["cwd"]
            } else {
                &row["cwd"]
            };
            if chat.folder.is_empty()
                && let Some(path) = cwd.as_str()
            {
                chat.folder = path.to_owned();
            }
            let item = match provider {
                "codex" if kind == "event_msg" => {
                    let user = match payload["type"].as_str() {
                        Some("thread_rolled_back") => {
                            // Codex records edits by appending an undo followed by
                            // the new turn. Remove answers along with each prompt.
                            codex_pending = None;
                            let turns = payload["num_turns"]
                                .as_u64()
                                .ok_or("Missing rollback count in Codex history")?;
                            if turns != 0 {
                                let count = usize::try_from(turns).unwrap_or(usize::MAX);
                                let cut = chat
                                    .messages
                                    .iter()
                                    .enumerate()
                                    .rev()
                                    .filter(|(_, message)| message.user)
                                    .nth(count - 1)
                                    .map_or(0, |(index, _)| index);
                                chat.messages.truncate(cut);
                            }
                            continue;
                        }
                        Some("turn_started" | "turn_complete" | "turn_aborted") => {
                            codex_pending = None;
                            continue;
                        }
                        Some("user_message") => true,
                        Some("agent_message") => false,
                        _ => continue,
                    };
                    payload["message"]
                        .as_str()
                        .filter(|t| !t.trim().is_empty())
                        .map(|text| Message {
                            user,
                            text: text.to_owned(),
                            time: at,
                            model: None,
                        })
                }
                "codex" if kind == "response_item" && payload["type"] == "message" => {
                    message(payload, at)
                }
                "claude" if kind == "custom-title" => {
                    chat.title = row["customTitle"].as_str().unwrap_or("").to_owned();
                    continue;
                }
                "claude" if row["isSidechain"] == true => continue,
                "claude"
                    if matches!(kind, "user" | "assistant")
                        && row["isMeta"] != true
                        && row["isCompactSummary"] != true =>
                {
                    message(&row["message"], at)
                }
                "pi" => {
                    if kind == "session_info"
                        && let Some(title) = row["name"].as_str()
                    {
                        chat.title = title.into();
                    }
                    message(&row["message"], at)
                }
                "kimi" if kind == "context.append_loop_event" => {
                    let event = &row["event"];
                    if event["type"] == "content.part"
                        && event["part"]["type"] == "text"
                        && let Some(part) = event["part"]["text"].as_str()
                    {
                        kimi_parts
                            .get_or_insert_with(|| Message {
                                user: false,
                                text: String::new(),
                                time: at,
                                model: None,
                            })
                            .text
                            .push_str(part);
                    }
                    continue;
                }
                "kimi" => {
                    let next = if kind == "turn.prompt" {
                        let text = content(&row["input"], true);
                        kimi_prompt = Some(text.clone());
                        (!text.trim().is_empty()).then_some(Message {
                            user: true,
                            text,
                            time: at,
                            model: None,
                        })
                    } else if kind == "context.append_message" {
                        let item = message(&row["message"], at);
                        if let Some(item) = &item
                            && item.user
                            && kimi_prompt.take().as_ref() == Some(&item.text)
                        {
                            continue;
                        }
                        item
                    } else {
                        message(&row, at)
                    };
                    if let Some(parts) = kimi_parts.take()
                        && next.as_ref().is_none_or(|m| m.user)
                    {
                        chat.messages.push(parts);
                    }
                    next
                }
                _ => None,
            };
            let item = item.filter(|m| !m.user || !injected(&m.text));
            if provider == "pi" && kind != "session" && row["id"].is_string() {
                branch.insert(&row, "id", "parentId", item);
            } else if provider == "claude"
                && row["uuid"].is_string()
                && row.get("parentUuid").is_some()
            {
                // Compaction severs the model's prompt chain but leaves the
                // original conversation linked through logicalParentUuid.
                let parent = if row["subtype"] == "compact_boundary"
                    && row["logicalParentUuid"].is_string()
                {
                    "logicalParentUuid"
                } else {
                    "parentUuid"
                };
                branch.insert(&row, "uuid", parent, item);
            } else if let Some(item) = item {
                if provider == "codex" {
                    // A rollout can switch between event and response records mid-chat.
                    // Collapse only matching pairs, preserving intentional repeats.
                    let event = kind == "event_msg";
                    if codex_pending == Some(!event)
                        && let Some(previous) = chat.messages.last_mut()
                        && previous.user == item.user
                        && previous.text == item.text
                    {
                        if event == item.user {
                            *previous = item;
                        }
                        codex_pending = None;
                        continue;
                    }
                    codex_pending = Some(event);
                }
                chat.messages.push(item);
            }
        }
        chat.messages.extend(branch.messages()?);
        chat.messages.extend(kimi_parts);
        let first = chat
            .messages
            .iter()
            .find(|m| m.user)
            .ok_or("No user messages found in this session")?;
        let title = if chat.title.trim().is_empty() {
            &first.text
        } else {
            &chat.title
        };
        chat.title = title
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(super::super::session_rpc::TITLE_CHARS)
            .collect();
        chat.fingerprint = hoh_protocol::approval::hex(&digest.finalize());
        Ok(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_uses_one_copy_and_keeps_intermediate_assistant_text() {
        let input = r##"{"type":"session_meta","payload":{"cwd":"/untrusted","id":"../../bad"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for x"}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}}
{"type":"event_msg","timestamp":"2024-01-01T00:00:00Z","payload":{"type":"user_message","message":"hello"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"checking"}]}}
{"type":"response_item","payload":{"type":"function_call","arguments":"untrusted"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"done"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"##;
        let chat = Transcript::parse(input.as_bytes(), 1).unwrap();
        assert_eq!(chat.messages[0].time, 1704067200000);
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["hello", "checking", "done"]
        );
        assert_eq!(
            chat.fingerprint,
            Transcript::parse(input.replace('\n', "\r\n").as_bytes(), 2)
                .unwrap()
                .fingerprint
        );
    }

    #[test]
    fn mixed_codex_rollouts_keep_every_distinct_message() {
        let input = r#"{"type":"event_msg","payload":{"type":"user_message","message":"a"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"b"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"a"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":"d"}}"#;
        let chat = Transcript::parse(input.as_bytes(), 1).unwrap();
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "a", "d"]
        );
    }

    #[test]
    fn claude_rewind_follows_parents_and_ignores_sidechains() {
        let input = r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"role":"user","content":"question"}}
{"type":"assistant","uuid":"b","parentUuid":"a","message":{"role":"assistant","content":"obsolete"}}
{"type":"progress","uuid":"c","parentUuid":"a"}
{"type":"assistant","uuid":"d","parentUuid":"c","message":{"role":"assistant","content":"corrected"}}
{"type":"user","uuid":"e","parentUuid":"b","isSidechain":true,"message":{"role":"user","content":"sidechain"}}"#;
        let chat = Transcript::parse(input.as_bytes(), 1).unwrap();
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["question", "corrected"]
        );
    }

    #[test]
    fn codex_rollback_removes_whole_turns_before_edit() {
        let data = r#"{"type":"event_msg","payload":{"type":"user_message","message":"first"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"answer"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"discarded"}}
{"type":"event_msg","payload":{"type":"user_message","message":"discarded"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"checking"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"done"}}
{"type":"event_msg","payload":{"type":"user_message","message":"another prompt"}}
{"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":2}}
{"type":"event_msg","payload":{"type":"user_message","message":"edited"}}"#;
        let chat = Transcript::parse(data.as_bytes(), 1).unwrap();
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "answer", "edited"]
        );
    }

    #[test]
    fn claude_compaction_keeps_original_turns_and_ignores_late_progress() {
        let data = r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"role":"user","content":[{"type":"text","text":"<system-reminder>metadata</system-reminder>"},{"type":"text","text":"question"}]}}
{"type":"assistant","uuid":"b","parentUuid":"a","message":{"role":"assistant","content":"answer"}}
{"type":"system","subtype":"compact_boundary","uuid":"c","parentUuid":null,"logicalParentUuid":"b"}
{"type":"user","uuid":"d","parentUuid":"c","isCompactSummary":true,"message":{"role":"user","content":"synthetic"}}
{"type":"user","uuid":"e","parentUuid":"d","message":{"role":"user","content":[{"type":"text","text":"next"},{"type":"text","text":"<system-reminder>metadata</system-reminder>"}]}}
{"type":"progress","uuid":"f","parentUuid":"a"}"#;
        let chat = Transcript::parse(data.as_bytes(), 1).unwrap();
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["question", "answer", "next"]
        );
    }

    #[test]
    fn pi_follows_active_branch_through_non_message_entries() {
        let input = r#"{"type":"session","version":3,"id":"s","cwd":"/test"}
{"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"first"}}
{"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":"discarded"}}
{"type":"model_change","id":"c","parentId":"a"}
{"type":"message","id":"d","parentId":"c","message":{"role":"assistant","content":[{"type":"text","text":"kept"}]}}"#;
        let chat = Transcript::parse(input.as_bytes(), 1).unwrap();
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "kept");
        assert!(
            Transcript::parse(
                input
                    .replace("\"parentId\":\"c\"", "\"parentId\":\"d\"")
                    .as_bytes(),
                1
            )
            .is_err()
        );
    }

    #[test]
    fn kimi_wire_coalesces_parts_and_skips_duplicate_prompts() {
        let data = r#"{"type":"turn.prompt","input":[{"type":"text","text":"hello"}]}
{"type":"context.append_message","message":{"role":"user","content":"hello"}}
{"type":"context.append_loop_event","event":{"type":"content.part","part":{"type":"text","text":"hi"}}}
{"type":"context.append_loop_event","event":{"type":"content.part","part":{"type":"text","text":"!"}}}
{"type":"turn.ended"}"#;
        let chat = Transcript::parse(data.as_bytes(), 1).unwrap();
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "hi!");
    }

    #[test]
    fn kimi_omits_system_and_tool_records_and_rejects_broken_input() {
        let input = r#"{"role":"system","content":"system"}
{"role":"user","content":"request"}
{"role":"tool","content":"sensitive"}
{"role":"assistant","content":[{"type":"think","think":"internal"},{"type":"text","text":"answer"}]}"#;
        let chat = Transcript::parse(input.as_bytes(), 1).unwrap();
        assert_eq!(chat.provider, "kimi");
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "answer");
        assert!(Transcript::parse(format!("{input}\n{{").as_bytes(), 1).is_err());
        assert!(Transcript::parse(b"{}".as_slice(), 1).is_err());
    }
}
