//! Questions the engine asks the person (`user-question/ask`, from the ask-user tool).
//! The main window shows them. Rust validates each answer against the original request.
//! A credential request has a separate answer path that sends the engine only a private file path.
use crate::chat_secrets::ChatSecrets;
use hoh_protocol::{
    AskUserQuestionIntent, AskUserQuestionItem, SdkUserQuestionAnswer, SdkUserQuestionRequest,
    SdkUserQuestionResult, SecretString,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

const MAX_PENDING: usize = 8;
const MAX_QUESTIONS: usize = 16;
const MAX_CUSTOM_CHARS: usize = 8_000;

struct Pending {
    generation: u64,
    rpc_id: Value,
    session_id: String,
    questions: Vec<AskUserQuestionItem>,
}

#[derive(Default)]
pub struct QuestionBroker {
    pending: Mutex<HashMap<String, Pending>>,
    answering: Mutex<HashSet<String>>,
}

/// What the main window needs to show. The broker epoch lets a reloaded window
/// distinguish a still-open request from a stale event from an earlier engine.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionView {
    #[serde(flatten)]
    pub request: SdkUserQuestionRequest,
    pub generation: u64,
}

impl QuestionBroker {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn begin(
        &self,
        generation: u64,
        rpc_id: Value,
        params: Value,
    ) -> Result<QuestionView, String> {
        let request: SdkUserQuestionRequest =
            serde_json::from_value(params).map_err(|_| "Получен некорректный вопрос".to_owned())?;
        let mut ids = std::collections::HashSet::new();
        if request.questions.is_empty()
            || request.questions.len() > MAX_QUESTIONS
            || request.questions.iter().any(|q| !ids.insert(q.id.as_str()))
        {
            return Err("Получен некорректный вопрос".into());
        }
        if request.questions.iter().any(is_secret)
            && !matches!(request.questions.as_slice(), [question] if is_secret(question)
               && question.options.as_ref().is_none_or(Vec::is_empty) && question.multi_select != Some(true))
        {
            return Err("Invalid credential request.".into());
        }
        let mut pending = self.lock();
        if pending.len() >= MAX_PENDING || pending.contains_key(&request.request_id) {
            return Err("Слишком много неотвеченных вопросов".into());
        }
        pending.insert(
            request.request_id.clone(),
            Pending {
                generation,
                rpc_id,
                session_id: request.session_id.clone(),
                questions: request.questions.clone(),
            },
        );
        Ok(QuestionView {
            request,
            generation,
        })
    }

    pub fn pending(&self) -> Vec<QuestionView> {
        self.lock()
            .iter()
            .map(|(request_id, entry)| QuestionView {
                request: SdkUserQuestionRequest {
                    request_id: request_id.clone(),
                    session_id: entry.session_id.clone(),
                    questions: entry.questions.clone(),
                },
                generation: entry.generation,
            })
            .collect()
    }

    /// Validates and reserves one answer attempt. The caller commits it only after the engine
    /// accepts the response, or releases the reservation so the person can retry.
    pub fn answer(&self, request_id: &str, answer: &Value) -> Result<(u64, Value), String> {
        self.answer_at_generation(request_id, None, answer)
    }

    pub fn answer_at_generation(
        &self,
        request_id: &str,
        expected_generation: Option<u64>,
        answer: &Value,
    ) -> Result<(u64, Value), String> {
        let pending = self.lock();
        let entry = pending
            .get(request_id)
            .ok_or_else(|| "Вопрос уже закрыт".to_owned())?;
        if expected_generation.is_some_and(|generation| generation != entry.generation) {
            return Err("Вопрос уже закрыт".to_owned());
        }
        if entry.questions.iter().any(is_secret) {
            return Err("Use the private credential form for this request.".into());
        }
        let result = if answer.get("cancelled") == Some(&Value::Bool(true))
            && answer.as_object().is_some_and(|o| o.len() == 1)
        {
            json!({"cancelled":true})
        } else {
            let answer = validate(entry, expected_generation, answer)?;
            serde_json::to_value(SdkUserQuestionResult::Answer(answer))
                .map_err(|_| "Ответ не удалось подготовить".to_owned())?
        };
        if !self
            .answering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id.to_owned())
        {
            return Err("An answer is already being sent.".into());
        }
        Ok((
            entry.generation,
            hoh_protocol::framing::success(entry.rpc_id.clone(), result),
        ))
    }

    pub fn finish_answer(&self, request_id: &str) {
        self.lock().remove(request_id);
        self.answering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
    }

    pub fn release_answer(&self, request_id: &str) {
        self.answering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
    }

    pub fn answer_secret(
        &self,
        store: &ChatSecrets,
        session_id: &str,
        request_id: &str,
        secret: Option<&SecretString>,
    ) -> Result<(u64, Value, Option<String>), String> {
        let mut pending = self.lock();
        let entry = pending
            .get(request_id)
            .ok_or("The request is already closed.")?;
        let [question] = entry.questions.as_slice() else {
            return Err("The request is not for a credential.".into());
        };
        if entry.session_id != session_id || !is_secret(question) {
            return Err("The request is not for a credential in this chat.".into());
        }
        let path = secret
            .map(|value| store.store_for_turn(session_id, value))
            .transpose()?;
        let result = match &path {
            Some(path) => json!({"answers":[{"id":question.id,"selected":[],"custom":path}]}),
            None => json!({"cancelled":true}),
        };
        let entry = pending.remove(request_id).expect("checked above");
        Ok((
            entry.generation,
            hoh_protocol::framing::success(entry.rpc_id, result),
            path,
        ))
    }

    pub fn close_session_secrets(&self, session_id: &str) {
        self.lock().retain(|_, entry| {
            entry.session_id != session_id || !entry.questions.iter().any(is_secret)
        });
    }

    /// The engine withdrew the question (`user-question.cancelled`).
    pub fn cancel(&self, request_id: &str) -> bool {
        let removed = self.lock().remove(request_id).is_some();
        self.answering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
        removed
    }

    /// The engine went away: nobody is waiting for these answers any more.
    pub fn clear(&self) {
        self.lock().clear();
        self.answering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}

pub fn is_secret(question: &AskUserQuestionItem) -> bool {
    matches!(question.intent, Some(AskUserQuestionIntent::SecretFile))
}

fn validate(
    pending: &Pending,
    expected_generation: Option<u64>,
    answer: &Value,
) -> Result<SdkUserQuestionAnswer, String> {
    let bad = || "Ответ не подходит к вопросу".to_owned();
    let answers: SdkUserQuestionAnswer =
        serde_json::from_value(answer.clone()).map_err(|_| bad())?;
    if answers.attachment_receipt.as_ref().is_some_and(|receipt| {
        expected_generation.is_none()
            || receipt.len() != 36
            || !receipt
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    }) || answers.answers.len() != pending.questions.len()
    {
        return Err(bad());
    }
    for question in &pending.questions {
        let given = answers
            .answers
            .iter()
            .filter(|a| a.id == question.id)
            .collect::<Vec<_>>();
        let [given] = given.as_slice() else {
            return Err(bad());
        };
        if given
            .custom
            .as_ref()
            .is_some_and(|c| c.chars().count() > MAX_CUSTOM_CHARS)
        {
            return Err(bad());
        }
        if let Some(options) = &question.options {
            let known = |label: &String| options.iter().any(|o| &o.label == label);
            if !given.selected.iter().all(known) {
                return Err(bad());
            }
        } else if !given.selected.is_empty() {
            return Err(bad());
        }
        if question.multi_select != Some(true) && given.selected.len() > 1 {
            return Err(bad());
        }
        let mut distinct = std::collections::HashSet::new();
        if !given.selected.iter().all(|s| distinct.insert(s)) {
            return Err(bad());
        }
    }
    Ok(answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn ask(broker: &QuestionBroker, request_id: &str) -> QuestionView {
        broker
            .begin(
                3,
                json!(7),
                json!({"requestId":request_id,"sessionId":"s","questions":[
                    {"id":"q1","question":"Какой формат?","options":[{"label":"PDF"},{"label":"Word"}]},
                    {"id":"q2","question":"Свободный ответ","multiSelect":true,"options":[{"label":"а"},{"label":"б"}]}
                ]}),
            )
            .unwrap()
    }

    fn secret_request(request_id: &str, session_id: &str) -> Value {
        json!({"requestId":request_id,"sessionId":session_id,"questions":[
            {"id":"credential","question":"Try the test","intent":{"kind":"secret-file"}}
        ]})
    }

    #[test]
    fn answers_match_question_ids_and_preserve_exact_text_and_option_order() {
        let broker = QuestionBroker::default();
        ask(&broker, "ordered");
        let exact_text = "  второй ответ\nс пробелами  ";
        let answer = json!({"answers":[
            {"id":"q2","selected":["б","а"],"custom":exact_text},
            {"id":"q1","selected":["Word"],"custom":""}
        ]});
        let (generation, frame) = broker.answer("ordered", &answer).unwrap();
        assert_eq!(generation, 3);
        assert_eq!(frame["result"], answer);
    }

    #[test]
    fn duplicate_selected_labels_are_refused_even_for_multi_select() {
        let broker = QuestionBroker::default();
        ask(&broker, "multiselect");
        let mut answer = json!({"answers":[
            {"id":"q1","selected":["Word"]},
            {"id":"q2","selected":["а","а"],"custom":"another choice"}
        ]});
        assert!(broker.answer("multiselect", &answer).is_err());
        answer["answers"][1]["selected"] = json!(["а", "б"]);
        assert_eq!(
            broker.answer("multiselect", &answer).unwrap().1["result"],
            answer
        );
    }

    #[test]
    fn file_receipts_require_the_exact_native_question_generation() {
        let broker = QuestionBroker::default();
        broker
            .begin(
                7,
                json!(11),
                json!({
                    "requestId":"attachments", "sessionId":"codex-chat",
                    "questions":[{"id":"proof","question":"Which file?"}],
                }),
            )
            .unwrap();
        let reply = json!({
            "answers":[{"id":"proof","selected":[]}],
            "attachmentReceipt":"f4bca7e1-a6d2-48f5-9fbe-2fd670e71da3",
        });
        assert!(
            broker
                .answer_at_generation("attachments", Some(6), &reply)
                .is_err()
        );
        let (_, frame) = broker
            .answer_at_generation("attachments", Some(7), &reply)
            .unwrap();
        assert_eq!(frame["result"], reply);
        broker.finish_answer("attachments");
        assert!(
            broker
                .answer_at_generation("attachments", Some(7), &reply)
                .is_err()
        );

        ask(&broker, "without-capability");
        let reply = json!({
            "answers":[{"id":"q1","selected":[]},{"id":"q2","selected":[]}],
            "attachmentReceipt":"f4bca7e1-a6d2-48f5-9fbe-2fd670e71da3",
        });
        assert!(broker.answer("without-capability", &reply).is_err());
    }

    #[test]
    fn free_form_limit_counts_unicode_characters_instead_of_bytes() {
        let broker = QuestionBroker::default();
        broker
            .begin(
                4,
                json!("unicode"),
                json!({"requestId":"free","sessionId":"chat","questions":[
                    {"id":"free-form","question":"Your text?"}
                ]}),
            )
            .unwrap();
        let answer = |custom: String, selected: Value| json!({"answers":[{"id":"free-form","selected":selected,"custom":custom}]});
        assert!(
            broker
                .answer("free", &answer(String::new(), json!(["unknown"])))
                .is_err()
        );
        assert!(
            broker
                .answer(
                    "free",
                    &answer("🧪".repeat(MAX_CUSTOM_CHARS + 1), json!([]))
                )
                .is_err()
        );
        let boundary = answer("🧪".repeat(MAX_CUSTOM_CHARS), json!([]));
        let (generation, frame) = broker.answer("free", &boundary).unwrap();
        assert_eq!(generation, 4);
        assert_eq!(frame["id"], "unicode");
        assert_eq!(frame["result"], boundary);
    }

    #[test]
    fn duplicate_and_capacity_refusals_preserve_the_original_questions() {
        let broker = QuestionBroker::default();
        let begin = |request_id: &str, id: usize| {
            broker.begin(
                2,
                json!(id),
                json!({"requestId":request_id,"sessionId":format!("chat-{id}"),"questions":[
                    {"id":"q","question":"Continue?"}
                ]}),
            )
        };
        begin("original", 0).unwrap();
        assert!(begin("original", 999).is_err());
        for id in 1..MAX_PENDING {
            begin(&format!("pending-{id}"), id).unwrap();
        }
        assert!(begin("overflow", 1000).is_err());
        let (_, original) = broker
            .answer("original", &json!({"cancelled":true}))
            .unwrap();
        assert_eq!(original["id"], 0);
        assert!(begin("overflow", 1000).is_err());
        broker.finish_answer("original");
        begin("overflow", 1000).unwrap();
        assert_eq!(
            broker
                .answer("overflow", &json!({"cancelled":true}))
                .unwrap()
                .1["id"],
            1000
        );
        assert_eq!(
            broker
                .answer("pending-1", &json!({"cancelled":true}))
                .unwrap()
                .1["id"],
            1
        );
    }

    #[test]
    fn mixed_or_choice_based_credential_questions_are_not_admitted() {
        let broker = QuestionBroker::default();
        for questions in [
            json!([{"id":"credential","question":"Try one","intent":{"kind":"secret-file"},"multiSelect":true}]),
            json!([{"id":"credential","question":"Try one","intent":{"kind":"secret-file"},"options":[{"label":"fixture"}]}]),
            json!([{"id":"credential","question":"Try one","intent":{"kind":"secret-file"}},{"id":"extra","question":"Also answer this"}]),
        ] {
            assert!(
                broker
                    .begin(
                        2,
                        json!(1),
                        json!({"requestId":"same","sessionId":"s","questions":questions})
                    )
                    .is_err()
            );
        }
        broker
            .begin(2, json!(7), secret_request("same", "s"))
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn closing_a_chats_credential_questions_keeps_ordinary_and_sibling_requests() {
        let broker = QuestionBroker::default();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("secrets");
        let store = ChatSecrets::new(directory.clone());
        ask(&broker, "ordinary");
        broker
            .begin(3, json!(81), secret_request("closed", "s"))
            .unwrap();
        broker
            .begin(4, json!("sibling"), secret_request("sibling", "other"))
            .unwrap();
        broker.close_session_secrets("s");
        assert!(broker.answer_secret(&store, "s", "closed", None).is_err());
        assert!(
            broker
                .answer("ordinary", &json!({"cancelled":true}))
                .is_ok()
        );
        let (generation, frame, path) = broker
            .answer_secret(&store, "other", "sibling", None)
            .unwrap();
        assert_eq!(generation, 4);
        assert_eq!(frame["id"], "sibling");
        assert_eq!(frame["result"], json!({"cancelled":true}));
        assert!(path.is_none());
        assert!(!directory.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_submission_leaves_no_file_and_can_be_dismissed() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("secrets");
        let store = ChatSecrets::new(directory.clone());
        let broker = QuestionBroker::default();
        broker
            .begin(3, json!(7), secret_request("credential", "s"))
            .unwrap();
        let secret = SecretString::from("synthetic-secret");

        assert!(
            broker
                .answer_secret(&store, "s", "credential", Some(&secret))
                .is_err()
        );
        assert!(!directory.exists());
        let (_, answer, path) = broker
            .answer_secret(&store, "s", "credential", None)
            .unwrap();
        assert_eq!(answer["result"]["cancelled"], true);
        assert!(path.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_credential_write_does_not_consume_the_request() {
        let broker = QuestionBroker::default();
        let root = tempfile::tempdir().unwrap();
        let blocked = root.path().join("blocked-directory");
        fs::write(&blocked, "untouched placeholder").unwrap();
        let unavailable = ChatSecrets::new(blocked.clone());
        let available = ChatSecrets::new(root.path().join("secrets"));
        let fixture = SecretString::from("synthetic-value-for-retry");
        broker
            .begin(3, json!("attempt"), secret_request("try", "s"))
            .unwrap();

        assert!(
            broker
                .answer_secret(&unavailable, "s", "try", Some(&fixture))
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(blocked).unwrap(),
            "untouched placeholder"
        );
        let (generation, frame, path) = broker
            .answer_secret(&available, "s", "try", Some(&fixture))
            .unwrap();
        let path = path.unwrap();
        assert_eq!(generation, 3);
        assert_eq!(frame["id"], "attempt");
        assert_eq!(frame["result"]["answers"][0]["custom"], path);
        assert!(!frame.to_string().contains(fixture.expose()));
        assert_eq!(fs::read_to_string(path).unwrap(), fixture.expose());
        assert!(
            broker
                .answer_secret(&available, "s", "try", Some(&fixture))
                .is_err()
        );
    }

    #[test]
    fn an_answer_racing_cancellation_settles_one_question_at_most_once() {
        let broker = QuestionBroker::default();
        ask(&broker, "racing");
        ask(&broker, "neighbor");
        let start = std::sync::Barrier::new(2);
        let (answered, withdrawn) = std::thread::scope(|scope| {
            let answer = scope.spawn(|| {
                start.wait();
                broker.answer("racing", &json!({"cancelled":true}))
            });
            let cancel = scope.spawn(|| {
                start.wait();
                broker.cancel("racing")
            });
            (answer.join().unwrap(), cancel.join().unwrap())
        });
        assert_ne!(answered.is_ok(), withdrawn);
        if let Ok((generation, frame)) = answered {
            assert_eq!(generation, 3);
            assert_eq!(frame["id"], 7);
        }
        assert!(!broker.cancel("racing"));
        assert!(
            broker
                .answer("neighbor", &json!({"cancelled":true}))
                .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn simultaneous_credential_submissions_write_exactly_one_private_file() {
        let broker = QuestionBroker::default();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("secrets");
        let store = ChatSecrets::new(directory.clone());
        broker
            .begin(5, json!("credential"), secret_request("one", "s"))
            .unwrap();
        let start = std::sync::Barrier::new(2);
        let submit = |value: &str| {
            let secret = SecretString::from(value);
            start.wait();
            broker.answer_secret(&store, "s", "one", Some(&secret))
        };
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| submit("synthetic-first"));
            let second = scope.spawn(|| submit("synthetic-second"));
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_ne!(first.is_ok(), second.is_ok());
        for (reply, fixture) in [(first, "synthetic-first"), (second, "synthetic-second")] {
            if let Ok((generation, frame, Some(path))) = reply {
                assert_eq!(generation, 5);
                assert_eq!(frame["id"], "credential");
                assert_eq!(frame["result"]["answers"][0]["custom"], path);
                assert_eq!(fs::read_to_string(path).unwrap(), fixture);
            }
        }
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
        assert!(!broker.cancel("one"));
    }

    #[cfg(unix)]
    #[test]
    fn an_idle_transition_racing_a_credential_answer_leaves_no_file_for_that_chat() {
        let broker = QuestionBroker::default();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("secrets");
        let store = ChatSecrets::new(directory.clone());
        let fixture = SecretString::from("synthetic-idle-fixture");
        let neighbor = store.store_for_turn("other", &fixture).unwrap();
        broker
            .begin(6, json!("idle"), secret_request("racing", "s"))
            .unwrap();
        let start = std::sync::Barrier::new(2);
        let result = std::thread::scope(|scope| {
            let answer = scope.spawn(|| {
                start.wait();
                broker.answer_secret(&store, "s", "racing", Some(&fixture))
            });
            let idle = scope.spawn(|| {
                start.wait();
                // This is the order used by the desktop's session.status notification.
                broker.close_session_secrets("s");
                store.close_session("s");
            });
            idle.join().unwrap();
            answer.join().unwrap()
        });
        if let Ok((generation, _, Some(path))) = result {
            assert_eq!(generation, 6);
            assert!(!std::path::Path::new(&path).exists());
        }
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(neighbor).unwrap(), fixture.expose());
        assert!(!broker.cancel("racing"));
    }

    #[test]
    fn a_valid_answer_goes_to_the_asking_generation_once() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        let answer = json!({"answers":[
            {"id":"q1","selected":["PDF"]},
            {"id":"q2","selected":["а","б"],"custom":"и ещё"}
        ]});
        let (generation, frame) = broker.answer("r1", &answer).unwrap();
        assert_eq!(generation, 3);
        assert_eq!(frame["id"], 7);
        assert_eq!(frame["result"]["answers"][1]["custom"], "и ещё");
        assert!(broker.answer("r1", &answer).is_err());
        broker.release_answer("r1");
        let (_, retry_frame) = broker.answer("r1", &answer).unwrap();
        assert_eq!(retry_frame, frame);
        broker.finish_answer("r1");
        assert!(broker.answer("r1", &answer).is_err());
    }

    #[test]
    fn a_failed_delivery_releases_the_question_for_a_manual_retry() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        let answer = json!({"answers":[{"id":"q1","selected":["PDF"]},{"id":"q2","selected":[]}]});
        assert!(broker.answer("r1", &answer).is_ok());
        assert!(
            broker.answer("r1", &answer).is_err(),
            "parallel duplicate answer is refused"
        );
        broker.release_answer("r1");
        assert!(
            broker.answer("r1", &answer).is_ok(),
            "a failed bridge send can be retried"
        );
        broker.finish_answer("r1");
        assert!(
            broker.answer("r1", &answer).is_err(),
            "a successful answer closes once"
        );
    }

    #[test]
    fn a_wrong_answer_is_refused_and_the_question_stays_open() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        for bad in [
            json!({"answers":[{"id":"q1","selected":["PDF"]}]}),
            json!({"answers":[{"id":"q1","selected":["Excel"]},{"id":"q2","selected":[]}]}),
            json!({"answers":[{"id":"q1","selected":["PDF","Word"]},{"id":"q2","selected":[]}]}),
            json!({"answers":[{"id":"q1","selected":["PDF"]},{"id":"q9","selected":[]}]}),
            json!({"answers":[{"id":"q1","selected":["PDF"]},{"id":"q1","selected":["PDF"]}]}),
            json!({"cancelled":true,"x":1}),
            json!("PDF"),
        ] {
            assert!(broker.answer("r1", &bad).is_err(), "{bad}");
        }
        let good = json!({"answers":[{"id":"q1","selected":["Word"]},{"id":"q2","selected":[]}]});
        assert!(broker.answer("r1", &good).is_ok());
    }

    #[test]
    fn dismissing_answers_with_cancelled() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        let (_, frame) = broker.answer("r1", &json!({"cancelled":true})).unwrap();
        assert_eq!(frame["result"], json!({"cancelled":true}));
    }

    #[cfg(unix)]
    #[test]
    fn protected_answers_validate_the_chat_and_only_deliver_a_private_file_path() {
        let broker = QuestionBroker::default();
        let directory =
            std::env::temp_dir().join(format!("hoh-credential-card-test-{}", std::process::id()));
        let store = ChatSecrets::new(directory.clone());
        let request = |id: &str| secret_request(id, "s");
        broker.begin(3, json!(7), request("r1")).unwrap();
        let dummy = "synthetic-card-token";
        let secret = SecretString::from(dummy);
        assert!(
            broker
                .answer(
                    "r1",
                    &json!({"answers":[{"id":"credential","selected":[],"custom":dummy}]})
                )
                .is_err()
        );
        assert!(
            broker
                .answer_secret(&store, "other", "r1", Some(&secret))
                .is_err()
        );
        assert!(
            broker
                .answer_secret(&store, "s", "r1", Some(&"  ".into()))
                .is_err()
        );
        assert!(!directory.exists());

        let manual = store.store(&secret).unwrap();
        let (generation, frame, path) = broker
            .answer_secret(&store, "s", "r1", Some(&secret))
            .unwrap();
        let path = path.unwrap();
        assert_eq!(generation, 3);
        assert_eq!(frame["id"], 7);
        assert_eq!(frame["result"]["answers"][0]["custom"], path);
        assert!(!frame.to_string().contains(dummy));
        assert_eq!(fs::read_to_string(&path).unwrap(), dummy);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            broker
                .answer_secret(&store, "s", "r1", Some(&secret))
                .is_err()
        );

        broker.begin(3, json!(8), request("r2")).unwrap();
        let (_, frame, path_on_decline) = broker.answer_secret(&store, "s", "r2", None).unwrap();
        assert_eq!(frame["result"], json!({"cancelled":true}));
        assert!(path_on_decline.is_none());

        broker.begin(3, json!(9), request("r3")).unwrap();
        broker.close_session_secrets("s");
        store.close_session("s");
        assert!(
            broker
                .answer_secret(&store, "s", "r3", Some(&secret))
                .is_err()
        );
        assert!(!std::path::Path::new(&path).exists());
        assert!(std::path::Path::new(&manual).is_file());
        store.close();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn engine_withdrawal_and_restart_close_questions() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        ask(&broker, "r2");
        assert!(broker.cancel("r1"));
        assert!(!broker.cancel("r1"));
        broker.clear();
        assert!(broker.answer("r2", &json!({"cancelled":true})).is_err());
    }

    #[test]
    fn pending_snapshot_keeps_generation_and_rejects_an_old_window_answer() {
        let broker = QuestionBroker::default();
        ask(&broker, "r1");
        let snapshot = broker.pending();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].generation, 3);
        assert_eq!(snapshot[0].request.request_id, "r1");
        let answer = json!({"answers":[{"id":"q1","selected":["PDF"]},{"id":"q2","selected":[]}]});
        assert!(broker.answer_at_generation("r1", Some(2), &answer).is_err());
        assert!(broker.answer_at_generation("r1", Some(3), &answer).is_ok());
    }

    #[test]
    fn malformed_duplicate_and_excess_questions_are_refused() {
        let broker = QuestionBroker::default();
        assert!(broker.begin(1, json!(1), json!({"requestId":"a"})).is_err());
        assert!(
            broker
                .begin(
                    1,
                    json!(1),
                    json!({"requestId":"a","sessionId":"s","questions":[]})
                )
                .is_err()
        );
        ask(&broker, "r1");
        assert!(
            broker
                .begin(1, json!(2), json!({"requestId":"r1","sessionId":"s","questions":[{"id":"q","question":"?"}]}))
                .is_err()
        );
        for n in 0..10 {
            let _ = broker.begin(1, json!(n), json!({"requestId":format!("x{n}"),"sessionId":"s","questions":[{"id":"q","question":"?"}]}));
        }
        assert!(
            broker
                .begin(1, json!(99), json!({"requestId":"late","sessionId":"s","questions":[{"id":"q","question":"?"}]}))
                .is_err()
        );
    }
}
