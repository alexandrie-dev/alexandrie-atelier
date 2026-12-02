//! What the window gets when `engine_request` fails: the reason as a CODE next to the words, so the window never has to
//! recognise a refusal by its wording (HOH-35: after «Отклонить» nobody sees «Неизвестная ошибка»).
//!
//! The host's own failures carry the strings below; the engine's errors are reduced to a few codes in `engine.rs` (its text and
//! data can hold secrets and never travel on). The window reads `code`; `message` stays the words the host chose, in Russian,
//! and is the only thing older code (`error.message`) looks at, so the chat keeps working with either form.

use serde::Serialize;
use serde_json::Value;

/// The person pressed «Отклонить» in the protection window.
pub const REJECTED: &str = "Действие отклонено";
/// No answer in time: the confirmation expired and was rejected by the host.
pub const NOT_RECEIVED: &str = "Подтверждение не получено";
/// The engine is still starting.
pub const CONNECTING: &str = "Помощник ещё подключается";
pub const RECONNECTING: &str = "Помощник переподключается";
pub const CONNECTION_INTERRUPTED: &str = "Связь с Помощником прервана. Запрос не повторён";
pub const NO_ENGINE_REPLY: &str = "Помощник не ответил";
pub const ENGINE_DEADLINE: &str = "Время ожидания Помощника истекло";
/// The engine refused the request (its own text is never passed on).
pub const REFUSED: &str = "Помощник отклонил запрос";
/// The engine refused to change the folder of a chat that runs through an executor (`EXECUTOR_FOLDER_FIXED`).
pub const FOLDER_FIXED: &str = "executor-folder-fixed";
pub const FOLDER_CHANGED: &str = "conversation-folder-changed";
pub const TRUST_REVOKE_BUSY: &str = "trust-revoke-busy";
pub const CHAT_DELETE_BUSY: &str = "chat-delete-busy";
pub const SESSION_WRITE_LEASE_UNAVAILABLE: &str = "session-write-lease-unavailable";
pub const SESSION_NOT_DURABLE: &str = "session-not-durable";
pub const CHAT_TITLE_ROUTE_UNAVAILABLE: &str = "chat-title-route-unavailable";
pub const SESSION_FORMAT_UNSUPPORTED: &str = "session-format-unsupported";
pub const SESSION_DATA_CORRUPT: &str = "session-data-corrupt";
pub const SESSION_COMPRESSION_UNSUPPORTED: &str = "session-compression-unsupported";
pub const SESSION_TEMPORARY: &str = "session-temporary";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostError {
    /// `rejected` | `expired` | `connecting` | `unavailable` | `folder-fixed` | `refused` | `failed`.
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    through_seq: Option<u64>,
}

fn checked_range(from: u64, through: u64) -> Option<(u64, u64)> {
    (from <= through && through <= 9_007_199_254_740_991).then_some((from, through))
}

pub(crate) fn session_durability_error(data: Option<&Value>) -> String {
    let range = data.and_then(|data| {
        if data.get("code")?.as_str()? != "SESSION_NOT_DURABLE" {
            return None;
        }
        checked_range(
            data.get("fromSeq")?.as_u64()?,
            data.get("throughSeq")?.as_u64()?,
        )
    });
    match range {
        Some((from, through)) => format!("{SESSION_NOT_DURABLE}:{from}:{through}"),
        None => SESSION_NOT_DURABLE.into(),
    }
}

/// The code of a failure of the host or the engine. Only the host's own constants are recognised; any other text is `failed`.
pub fn host_error(message: String) -> HostError {
    let range = message
        .strip_prefix("session-not-durable:")
        .and_then(|encoded| {
            let (from, through) = encoded.split_once(':')?;
            checked_range(from.parse().ok()?, through.parse().ok()?)
        });
    let code = match message.as_str() {
        REJECTED => "rejected",
        NOT_RECEIVED => "expired",
        CONNECTING => "connecting",
        RECONNECTING => "reconnecting",
        CONNECTION_INTERRUPTED => "connection-interrupted",
        crate::engine::METHOD_UNAVAILABLE => "unavailable",
        FOLDER_FIXED => "folder-fixed",
        FOLDER_CHANGED => "folder-changed",
        TRUST_REVOKE_BUSY => "trust-revoke-busy",
        CHAT_DELETE_BUSY => "chat-delete-busy",
        SESSION_WRITE_LEASE_UNAVAILABLE => "session-write-lease-unavailable",
        SESSION_NOT_DURABLE => "session-not-durable",
        _ if range.is_some() => SESSION_NOT_DURABLE,
        CHAT_TITLE_ROUTE_UNAVAILABLE => "chat-title-route-unavailable",
        SESSION_FORMAT_UNSUPPORTED => "session-format-unsupported",
        SESSION_DATA_CORRUPT => "session-data-corrupt",
        SESSION_COMPRESSION_UNSUPPORTED => "session-compression-unsupported",
        SESSION_TEMPORARY => "session-temporary",
        REFUSED => "refused",
        _ => "failed",
    };
    // The folder refusal is shown in the person's words; the other messages are what they always were.
    let message = match code {
        "folder-fixed" => {
            "Чат с Claude работает в одной папке. Чтобы работать в другой, начните новый чат"
                .to_owned()
        }
        SESSION_NOT_DURABLE => "Не удалось сохранить последние изменения в чате".to_owned(),
        _ => message,
    };
    HostError {
        code,
        message,
        from_seq: range.map(|(from, _)| from),
        through_seq: range.map(|(_, through)| through),
    }
}

pub fn engine_request_error(message: String, kimi_prompt: bool) -> HostError {
    if kimi_prompt && matches!(message.as_str(), NO_ENGINE_REPLY | ENGINE_DEADLINE) {
        return HostError {
            code: "request-timeout",
            message,
            from_seq: None,
            through_seq: None,
        };
    }
    host_error(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_host_refusal_has_its_own_code_and_the_form_the_window_gets() {
        for (message, code) in [
            (REJECTED, "rejected"),
            (NOT_RECEIVED, "expired"),
            (CONNECTING, "connecting"),
            (RECONNECTING, "reconnecting"),
            (CONNECTION_INTERRUPTED, "connection-interrupted"),
            (crate::engine::METHOD_UNAVAILABLE, "unavailable"),
            (
                SESSION_WRITE_LEASE_UNAVAILABLE,
                "session-write-lease-unavailable",
            ),
            (SESSION_FORMAT_UNSUPPORTED, "session-format-unsupported"),
            (SESSION_DATA_CORRUPT, "session-data-corrupt"),
            (
                SESSION_COMPRESSION_UNSUPPORTED,
                "session-compression-unsupported",
            ),
            (SESSION_TEMPORARY, "session-temporary"),
            (REFUSED, "refused"),
            ("Метод не разрешён окну", "failed"),
        ] {
            let sent = serde_json::to_value(host_error(message.to_owned())).unwrap();
            assert_eq!(sent, json!({"code": code, "message": message}));
        }
    }

    #[test]
    fn kimi_prompt_deadlines_report_uncertain_admission() {
        for message in [NO_ENGINE_REPLY, ENGINE_DEADLINE] {
            assert_eq!(
                engine_request_error(message.to_owned(), true).code,
                "request-timeout"
            );
            assert_eq!(
                engine_request_error(message.to_owned(), false).code,
                "failed"
            );
        }
        assert_eq!(
            engine_request_error(REFUSED.to_owned(), true).code,
            "refused"
        );
    }

    #[test]
    fn unsaved_session_has_a_stable_window_code() {
        let sent = host_error(SESSION_NOT_DURABLE.to_owned());
        assert_eq!(sent.code, SESSION_NOT_DURABLE);
        assert_eq!(
            sent.message,
            "Не удалось сохранить последние изменения в чате"
        );
    }

    #[test]
    fn unsaved_range_reaches_the_window_without_engine_details() {
        let engine_data = json!({
            "code": "SESSION_NOT_DURABLE",
            "fromSeq": 10,
            "throughSeq": 12,
            "detail": "/local/profile/history.jsonl",
        });
        let sent =
            serde_json::to_value(host_error(session_durability_error(Some(&engine_data)))).unwrap();
        assert_eq!(
            sent,
            json!({
                "code": "session-not-durable",
                "message": "Не удалось сохранить последние изменения в чате",
                "fromSeq": 10,
                "throughSeq": 12,
            })
        );
        let unknown = json!({"code": "SESSION_NOT_DURABLE", "fromSeq": 3, "throughSeq": 1});
        let sent =
            serde_json::to_value(host_error(session_durability_error(Some(&unknown)))).unwrap();
        assert_eq!(sent["code"], SESSION_NOT_DURABLE);
        assert!(sent.get("fromSeq").is_none());
    }

    #[test]
    fn the_folder_refusal_comes_with_the_words_for_the_person() {
        let sent = serde_json::to_value(host_error(FOLDER_FIXED.to_owned())).unwrap();
        assert_eq!(sent["code"], "folder-fixed");
        assert_eq!(
            sent["message"],
            "Чат с Claude работает в одной папке. Чтобы работать в другой, начните новый чат"
        );
    }
}
