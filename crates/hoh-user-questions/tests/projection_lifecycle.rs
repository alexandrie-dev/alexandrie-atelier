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
