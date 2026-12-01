//! T3 ProjectionStore.test.ts keeps pending user input visible across later work.
//! Atelier exposes a per-session projection checkpoint and tail replay rather
//! than T3's SQLite turn-item window.
use std::sync::Arc;

use hoh_kernel::Kernel;
use hoh_session::{SessionEvent, SessionHeader, SessionLogOffset};
use hoh_session_projection::SessionProjectionRegistry;
use hoh_user_questions::user_question_projection_definition;
use serde_json::{Value, json};

fn event(kind: &str, seq: u64, data: Value) -> Arc<SessionEvent> {
    Arc::new(SessionEvent::from_value(
        json!({"type":kind,"seq":seq,"time":seq,"data":data}),
    ))
}
fn offset(value: u64) -> SessionLogOffset {
    SessionLogOffset::new(value).unwrap()
}
fn call(id: &str, seq: u64, question: &str) -> Arc<SessionEvent> {
    event(
        "tool/call",
        seq,
        json!({"callId":id,"name":"ask_user_question","arguments":json!({"questions":[{"id":"q","question":question}]}).to_string()}),
    )
}
fn pending(id: &str, seq: u64) -> Arc<SessionEvent> {
    event(
        "tool/result",
        seq,
        json!({"message":{"toolCallId":id,"content":[{"type":"text","text":"{\"pending\":true}"}]}}),
    )
}
fn answer(id: &str, seq: u64, selected: &str) -> Arc<SessionEvent> {
    event(
        "user/message",
        seq,
        json!({"source":{"kind":"user-question-reply","callId":id,"outcome":"answered"},"content":[{"type":"text","text":json!({"answers":[{"id":"q","selected":[selected]}]}).to_string()}]}),
    )
}

#[tokio::test]
async fn pending_questions_survive_long_history_checkpoint_and_independent_replies() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let registry = SessionProjectionRegistry::new(&ctx).unwrap();
    registry
        .register(&ctx, user_question_projection_definition())
        .await
        .unwrap();
    let header = SessionHeader::new("questions".into(), 0);
    let mut history = vec![
        event(
            "request/header",
            0,
            json!({"header":{"tools":[{"name":"ask_user_question","parameters":{"properties":{"timeout":{}}}}]}}),
        ),
        call("first", 1, "First?"),
        pending("first", 2),
        call("second", 3, "Second?"),
        pending("second", 4),
    ];
    for seq in 5..305 {
        history.push(event(
            "tool/result",
            seq,
            json!({"message":{"toolCallId":format!("unrelated-{seq}"),"content":[]}}),
        ));
    }
    let base = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let view = &base.snapshot.values["userQuestions"];
    assert_eq!(view["active"].as_array().unwrap().len(), 2);
    assert_eq!(view["active"][0]["callId"], "first");
    assert_eq!(view["active"][1]["callId"], "second");
    assert_eq!(view["active"][0]["state"], "continued");
    assert_eq!(view["active"][1]["state"], "continued");
    assert!(view["settled"].as_array().unwrap().is_empty());

    let tail = vec![
        answer("unknown", 305, "ignore"),
        answer("second", 306, "B"),
        answer("second", 307, "stale"),
    ];
    let restored = registry
        .restore(&base.checkpoint, &tail, offset(305), &header, offset(0))
        .unwrap();
    let view = &restored.snapshot.values["userQuestions"];
    assert_eq!(view["active"].as_array().unwrap().len(), 1);
    assert_eq!(view["active"][0]["callId"], "first");
    assert_eq!(view["settled"].as_array().unwrap().len(), 1);
    assert_eq!(view["settled"][0]["callId"], "second");
    assert_eq!(view["settled"][0]["answers"][0]["selected"], json!(["B"]));
    history.extend(tail);
    let full = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    assert_eq!(
        restored.snapshot.values["userQuestions"],
        full.snapshot.values["userQuestions"]
    );
    kernel.shutdown().await;
}

// T3 ProjectionStore.test.ts keeps request rows scoped to their thread, even
// when native request identifiers repeat in another thread.
#[tokio::test]
async fn reused_question_call_id_stays_scoped_to_its_own_session_checkpoint() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let registry = SessionProjectionRegistry::new(&ctx).unwrap();
    registry
        .register(&ctx, user_question_projection_definition())
        .await
        .unwrap();
    let header_event = Arc::new(SessionEvent::from_value(
        json!({"type":"request/header","seq":0,"time":0,"data":{"header":{"tools":[{"name":"ask_user_question","parameters":{"properties":{"timeout":{}}}}]}}}),
    ));
    let left_log = vec![
        header_event.clone(),
        call("shared", 1, "Left?"),
        pending("shared", 2),
    ];
    let right_log = vec![
        header_event,
        call("shared", 1, "Right?"),
        pending("shared", 2),
    ];
    let left_header = SessionHeader::new("left".into(), 1);
    let right_header = SessionHeader::new("right".into(), 2);
    let left = registry
        .restore(
            &Default::default(),
            &left_log,
            offset(0),
            &left_header,
            offset(0),
        )
        .unwrap();
    let right = registry
        .restore(
            &Default::default(),
            &right_log,
            offset(0),
            &right_header,
            offset(0),
        )
        .unwrap();
    let settled = registry
        .restore(
            &left.checkpoint,
            &[answer("shared", 3, "left answer")],
            offset(3),
            &left_header,
            offset(0),
        )
        .unwrap();
    assert!(
        settled.snapshot.values["userQuestions"]["active"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        settled.snapshot.values["userQuestions"]["settled"][0]["answers"][0]["selected"],
        json!(["left answer"])
    );
    let unchanged = registry
        .restore(&right.checkpoint, &[], offset(3), &right_header, offset(0))
        .unwrap();
    assert_eq!(
        unchanged.snapshot.values["userQuestions"]["active"][0]["questions"][0]["question"],
        "Right?"
    );
    assert!(
        unchanged.snapshot.values["userQuestions"]["settled"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    kernel.shutdown().await;
}

// T3's 025_CleanupInvalidProjectionPendingApprovals migration repairs invalid
// projected pending rows. Atelier rejects a stale checkpoint version and
// rebuilds the question projection from the authoritative session events.
#[tokio::test]
async fn obsolete_question_checkpoint_forces_full_replay_before_tail_can_settle_it() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let registry = SessionProjectionRegistry::new(&ctx).unwrap();
    registry
        .register(&ctx, user_question_projection_definition())
        .await
        .unwrap();
    let header = SessionHeader::new("migration".into(), 0);
    let mut history = vec![
        event(
            "request/header",
            0,
            json!({"header":{"tools":[{"name":"ask_user_question","parameters":{"properties":{"timeout":{}}}}]}}),
        ),
        call("pending", 1, "Choose?"),
        pending("pending", 2),
    ];
    let first = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let mut obsolete = first.checkpoint.clone();
    obsolete.get_mut("userQuestions").unwrap().ver += 1;
    let tail = vec![answer("pending", 3, "yes")];
    let error = registry
        .restore(&obsolete, &tail, offset(3), &header, offset(0))
        .unwrap_err();
    assert!(error.to_string().contains("re-read from seq 0"), "{error}");
    history.extend(tail);
    let repaired = registry
        .restore(&obsolete, &history, offset(0), &header, offset(0))
        .unwrap();
    let view = &repaired.snapshot.values["userQuestions"];
    assert!(view["active"].as_array().unwrap().is_empty());
    assert_eq!(view["settled"].as_array().unwrap().len(), 1);
    assert_eq!(view["settled"][0]["callId"], "pending");
    assert_eq!(view["settled"][0]["answers"][0]["selected"], json!(["yes"]));
    assert_eq!(
        repaired.checkpoint["userQuestions"].ver,
        first.checkpoint["userQuestions"].ver
    );
    kernel.shutdown().await;
}

async fn registered_questions() -> (Kernel, SessionProjectionRegistry, SessionHeader) {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let registry = SessionProjectionRegistry::new(&ctx).unwrap();
    registry
        .register(&ctx, user_question_projection_definition())
        .await
        .unwrap();
    let header = SessionHeader::new("request-recovery".into(), 0);
    (kernel, registry, header)
}

fn timed_header(seq: u64) -> Arc<SessionEvent> {
    event(
        "request/header",
        seq,
        json!({"header":{"tools":[{"name":"ask_user_question","parameters":{"properties":{"timeout":{}}}}]}}),
    )
}

#[tokio::test]
async fn nonquestion_pending_artifacts_do_not_enter_a_rebuilt_question_projection() {
    let (kernel, registry, header) = registered_questions().await;
    let history = [
        timed_header(0),
        event(
            "tool/call",
            1,
            json!({"name":"file_read","callId":"not-question","arguments":"{\"questions\":[{\"id\":\"q\",\"question\":\"Synthetic?\"}]}"}),
        ),
        pending("not-question", 2),
        event(
            "approval/asked",
            3,
            json!({"id":"not-question","toolName":"file_read"}),
        ),
        answer("not-question", 4, "must never attach"),
        call("actual", 5, "Actual pending question?"),
        pending("actual", 6),
    ];
    let rebuilt = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let view = &rebuilt.snapshot.values["userQuestions"];
    assert_eq!(view["active"].as_array().unwrap().len(), 1);
    assert_eq!(view["active"][0]["callId"], "actual");
    assert_eq!(view["active"][0]["state"], "continued");
    assert!(view["settled"].as_array().unwrap().is_empty());
    kernel.shutdown().await;
}

#[tokio::test]
async fn a_terminal_error_with_answer_shaped_content_cannot_approve_a_pending_question() {
    let (kernel, registry, header) = registered_questions().await;
    let history = [
        timed_header(0),
        call("failed", 1, "Fails?"),
        pending("failed", 2),
        call("retained", 3, "Retained?"),
        pending("retained", 4),
    ];
    let initial = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    for error in [
        json!({"message":{"isError":true}}),
        json!({"error":{"code":"synthetic-failure"}}),
    ] {
        let mut failure = json!({"message":{"toolCallId":"failed","content":[
            {"type":"text","text":"{\"answers\":[{\"id\":\"q\",\"selected\":[\"unauthorized\"]}]}"}
        ]}});
        if error.get("error").is_some() {
            failure["error"] = error["error"].clone();
        } else {
            failure["message"]["isError"] = error["message"]["isError"].clone();
        }
        let tail = [
            event("tool/result", 5, failure),
            answer("failed", 6, "late"),
            answer("retained", 7, "accepted"),
        ];
        let restored = registry
            .restore(&initial.checkpoint, &tail, offset(5), &header, offset(0))
            .unwrap();
        let view = &restored.snapshot.values["userQuestions"];
        assert!(view["active"].as_array().unwrap().is_empty());
        assert_eq!(view["settled"].as_array().unwrap().len(), 1);
        assert_eq!(view["settled"][0]["callId"], "retained");
        assert_eq!(
            view["settled"][0]["answers"][0]["selected"],
            json!(["accepted"])
        );
        let full = history.iter().chain(&tail).cloned().collect::<Vec<_>>();
        let replayed = registry
            .restore(&Default::default(), &full, offset(0), &header, offset(0))
            .unwrap();
        assert_eq!(&replayed.snapshot.values["userQuestions"], view);
    }
    kernel.shutdown().await;
}

#[tokio::test]
async fn a_header_without_question_timeout_support_does_not_create_new_pending_cards() {
    let (kernel, registry, header) = registered_questions().await;
    let history = [
        timed_header(0),
        call("existing", 1, "Retained question?"),
        pending("existing", 2),
        event("request/header", 3, json!({"header":{"tools":[]}})),
    ];
    let initial = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let tail = [
        call("unsupported", 4, "Unavailable question?"),
        pending("unsupported", 5),
        answer("existing", 6, "settled"),
        timed_header(7),
        call("new", 8, "Restored question?"),
        pending("new", 9),
    ];
    let restored = registry
        .restore(&initial.checkpoint, &tail, offset(4), &header, offset(0))
        .unwrap();
    let view = &restored.snapshot.values["userQuestions"];
    assert_eq!(view["active"].as_array().unwrap().len(), 1);
    assert_eq!(view["active"][0]["callId"], "new");
    assert_eq!(view["settled"].as_array().unwrap().len(), 1);
    assert_eq!(view["settled"][0]["callId"], "existing");
    assert_eq!(
        view["settled"][0]["answers"][0]["selected"],
        json!(["settled"])
    );
    kernel.shutdown().await;
}

#[tokio::test]
async fn interruption_repair_preserves_a_continued_question_until_a_later_replay_settles_it() {
    let (kernel, registry, header) = registered_questions().await;
    let mut history = vec![
        timed_header(0),
        event("turn/start", 1, json!({"turn":1})),
        event("step/start", 2, json!({"turn":1,"step":1})),
        call("before-repair", 3, "Still answerable?"),
        pending("before-repair", 4),
    ];
    let before = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let repair = [
        event("step/end", 5, json!({"turn":1,"step":1})),
        event(
            "turn/end",
            6,
            json!({"turn":1,"reason":{"kind":"interrupted"}}),
        ),
    ];
    let repaired = registry
        .restore(&before.checkpoint, &repair, offset(5), &header, offset(0))
        .unwrap();
    let view = &repaired.snapshot.values["userQuestions"];
    assert_eq!(view, &before.snapshot.values["userQuestions"]);
    assert_eq!(view["active"][0]["state"], "continued");
    assert_eq!(view["active"][0]["callId"], "before-repair");

    let reply = [answer("before-repair", 7, "after repair")];
    let settled = registry
        .restore(&repaired.checkpoint, &reply, offset(7), &header, offset(0))
        .unwrap();
    let view = &settled.snapshot.values["userQuestions"];
    assert!(view["active"].as_array().unwrap().is_empty());
    assert_eq!(view["settled"].as_array().unwrap().len(), 1);
    assert_eq!(
        view["settled"][0]["answers"][0]["selected"],
        json!(["after repair"])
    );
    history.extend(repair);
    history.extend(reply);
    let replayed = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    assert_eq!(&replayed.snapshot.values["userQuestions"], view);
    kernel.shutdown().await;
}

async fn exercise_question_replay_with_sibling(first_turn_reason: &str) {
    let (kernel, registry, header) = registered_questions().await;
    let mut history = vec![
        timed_header(0),
        event("turn/start", 1, json!({"turn":1})),
        call("before", 2, "Earlier question?"),
        pending("before", 3),
        event(
            "turn/end",
            4,
            json!({"turn":1,"reason":{"kind":first_turn_reason}}),
        ),
    ];
    let prefix = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    let later = [
        event("turn/start", 5, json!({"turn":2})),
        call("after", 6, "Later question?"),
        pending("after", 7),
    ];
    let both = registry
        .restore(&prefix.checkpoint, &later, offset(5), &header, offset(0))
        .unwrap();
    let view = &both.snapshot.values["userQuestions"];
    assert_eq!(view["active"][0]["callId"], "before");
    assert_eq!(
        view["active"][0]["questions"][0]["question"],
        "Earlier question?"
    );
    assert_eq!(view["active"][1]["callId"], "after");
    assert_eq!(
        view["active"][1]["questions"][0]["question"],
        "Later question?"
    );

    let settlements = [
        answer("before", 8, "answer earlier"),
        answer("before", 9, "stale duplicate"),
    ];
    let settled = registry
        .restore(
            &both.checkpoint,
            &settlements,
            offset(8),
            &header,
            offset(0),
        )
        .unwrap();
    let view = &settled.snapshot.values["userQuestions"];
    assert_eq!(view["active"].as_array().unwrap().len(), 1);
    assert_eq!(view["active"][0]["callId"], "after");
    assert_eq!(view["settled"].as_array().unwrap().len(), 1);
    assert_eq!(view["settled"][0]["callId"], "before");
    assert_eq!(
        view["settled"][0]["answers"][0]["selected"],
        json!(["answer earlier"])
    );
    history.extend(later);
    history.extend(settlements);
    let reopened = registry
        .restore(&Default::default(), &history, offset(0), &header, offset(0))
        .unwrap();
    assert_eq!(view, &reopened.snapshot.values["userQuestions"]);
    kernel.shutdown().await;
}

#[tokio::test]
async fn replay_keeps_the_later_question_active_after_the_completed_turns_question_is_answered() {
    exercise_question_replay_with_sibling("completed").await;
}

#[tokio::test]
async fn replay_keeps_the_later_question_active_after_the_interrupted_turns_question_is_answered() {
    exercise_question_replay_with_sibling("interrupted").await;
}
