mod support;
use hoh_agent::{Agents, CreateAgentOptions};
use hoh_error::HarnessError;
use hoh_sdk_jsonrpc_server::{
    user_question_helpers::UserQuestionError, user_questions::AskUserQuestionRequest,
};
use hoh_timeout::AbortController;
use hoh_user_questions::{AskUserQuestionAnswer as SdkUserQuestionAnswer, AskUserQuestionItem};
use serde_json::{Value, json};
use std::sync::Arc;
use support::*;
fn questions() -> Vec<AskUserQuestionItem> {
    serde_json::from_value(json!([{"id":"format","question":"Which format?","options":[{"label":"CSV"},{"label":"JSON"}]}])).unwrap()
}
fn answer() -> Value {
    json!({"answers":[{"id":"format","selected":["CSV"],"custom":"include a header"}]})
}
async fn setup(enabled: bool) -> Env {
    let h = Env::new().await;
    let mut p = h.params();
    p.capabilities = Some(serde_json::from_value(json!({"userQuestions":enabled})).unwrap());
    h.server.initialize(p).await.unwrap();
    h.open("main").await;
    h
}
async fn ask(
    h: &Env,
    agent: Option<Arc<dyn hoh_agent::Agent>>,
    signal: Option<hoh_timeout::AbortSignal>,
) -> Result<SdkUserQuestionAnswer, hoh_error::BoxError> {
    h.ctx
        .waterfall(
            AskUserQuestionRequest {
                agent,
                questions: questions(),
                signal,
                wait: None,
            },
            |_| async { Err(UserQuestionError::new("no provider", "NO_PROVIDER").into()) },
        )
        .await
}
fn code(error: &hoh_error::BoxError) -> String {
    HarnessError::of(error.as_ref()).unwrap().code().into()
}
#[tokio::test]
async fn forwards_the_original_questions_and_maps_the_host_answer_to_the_sdk_owned_root() {
    let h = setup(true).await;
    h.peer.answer(answer());
    assert_eq!(
        serde_json::to_value(ask(&h, Some(h.agent("main")), None).await.unwrap()).unwrap(),
        answer()
    );
    {
        let r = lock(&h.peer.requests);
        assert_eq!(r[0].0, "user-question/ask");
        assert!(r[0].1["requestId"].as_str().is_some_and(|s| s.len() == 36));
        assert_eq!(r[0].1["sessionId"], "main");
        assert_eq!(
            r[0].1["questions"],
            serde_json::to_value(questions()).unwrap()
        );
    }
    assert!(h.peer.events("user-question.cancelled").is_empty());
    h.close().await;
}
#[tokio::test]
async fn keeps_native_answerers_when_the_sdk_host_did_not_advertise_question_support() {
    let h = setup(false).await;
    assert_eq!(
        code(&ask(&h, Some(h.agent("main")), None).await.unwrap_err()),
        "NO_PROVIDER"
    );
    h.ctx
        .on_waterfall::<AskUserQuestionRequest, SdkUserQuestionAnswer, _>(|_, _| async {
            Ok(serde_json::from_value(answer()).unwrap())
        })
        .unwrap();
    assert_eq!(
        serde_json::to_value(ask(&h, Some(h.agent("main")), None).await.unwrap()).unwrap(),
        answer()
    );
    assert!(lock(&h.peer.requests).is_empty());
    h.close().await;
}
#[tokio::test]
async fn does_not_forward_questions_belonging_to_another_runtime_root() {
    let h = setup(true).await;
    let foreign = h
        .ctx
        .get::<Agents>()
        .unwrap()
        .create(&h.ctx, CreateAgentOptions::new("foreign".into()))
        .await
        .unwrap();
    assert_eq!(
        code(
            &ask(&h, Some(foreign.agent.clone()), None)
                .await
                .unwrap_err()
        ),
        "NO_PROVIDER"
    );
    assert!(lock(&h.peer.requests).is_empty());
    foreign.dispose().await.unwrap();
    h.close().await;
}
#[tokio::test]
async fn rejects_an_invalid_host_answer_without_treating_it_as_approval() {
    let h = setup(true).await;
    for value in [
        Value::Null,
        json!(42),
        json!({}),
        json!({"answers":false}),
        json!({"answers":[null]}),
        json!({"answers":["wrong"]}),
        json!({"answers":[{"selected":[]}]}),
        json!({"answers":[{"id":42,"selected":[]}]}),
        json!({"answers":[{"id":"format"}]}),
        json!({"answers":[{"id":"format","selected":false}]}),
        json!({"answers":[]}),
        json!({"answers":[{"id":"wrong","selected":[]}]}),
        json!({"answers":[{"id":"format","selected":[]},{"id":"format","selected":[]}]}),
        json!({"answers":[{"id":"format","selected":[1]}]}),
        json!({"answers":[{"id":"format","selected":[],"custom":false}]}),
        json!({"cancelled":false}),
        json!({"cancelled":true,"answers":[]}),
    ] {
        h.peer.answer(value.clone());
        assert_eq!(
            code(&ask(&h, Some(h.agent("main")), None).await.unwrap_err()),
            "BAD_ANSWER",
            "{value}"
        );
    }
    h.close().await;
}
#[tokio::test]
async fn maps_an_explicit_user_dismissal_to_native_ask_cancelled() {
    let h = setup(true).await;
    h.peer.answer(json!({"cancelled":true}));
    assert_eq!(
        code(&ask(&h, Some(h.agent("main")), None).await.unwrap_err()),
        "ASK_CANCELLED"
    );
    assert!(h.peer.events("user-question.cancelled").is_empty());
    h.close().await;
}
async fn cancelled(shutdown: bool, broken_notify: bool) {
    let h = setup(true).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let notified = entered.clone();
    *lock(&h.peer.host) = Some(Arc::new(move |_, _, signal| {
        let entered = notified.clone();
        Box::pin(async move {
            entered.notify_one();
            Err(signal.unwrap().cancelled().await.into())
        })
    }));
    if broken_notify {
        *lock(&h.peer.notify_failure) = Some("broken output".into());
    }
    let control = AbortController::new();
    let signal = control.signal();
    let ctx = h.ctx.clone();
    let agent = h.agent("main");
    let pending = tokio::spawn(async move {
        ctx.waterfall(
            AskUserQuestionRequest {
                agent: Some(agent),
                questions: questions(),
                signal: Some(signal),
                wait: None,
            },
            |_| async { Err("must not delegate".into()) },
        )
        .await
    });
    entered.notified().await;
    if shutdown {
        h.server.shutdown().await.unwrap();
    } else {
        control.abort_with("user cancelled the tool");
    }
    let e = pending.await.unwrap().unwrap_err();
    assert_eq!(code(&e), "ASK_ABORTED");
    if broken_notify {
        assert!(
            h.ctx
                .logger()
                .buffer()
                .iter()
                .any(|r| r.message.contains("cancellation could not reach the host"))
        );
    } else {
        let notices = h.peer.events("user-question.cancelled");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["sessionId"], "main");
        assert!(notices[0]["requestId"].is_string());
    }
    h.close().await;
}
#[tokio::test]
async fn cancels_an_outstanding_host_request_on_tool_cancellation() {
    cancelled(false, false).await;
}
#[tokio::test]
async fn cancels_an_outstanding_host_request_on_shutdown() {
    cancelled(true, false).await;
}
#[tokio::test]
async fn contains_cancellation_notification_write_failure_while_aborting_the_pending_question() {
    cancelled(false, true).await;
}
#[tokio::test]
async fn reports_a_host_or_transport_failure_and_does_not_synthesize_an_answer() {
    let h = setup(true).await;
    assert_eq!(
        code(&ask(&h, Some(h.agent("main")), None).await.unwrap_err()),
        "PROVIDER_ERROR"
    );
    h.close().await;
}
#[tokio::test]
async fn source_constructor_returns_shared_harness_error_with_cause() {
    let error = UserQuestionError::new("message", "ASK_ABORTED").with_cause("cause");
    assert_eq!(error.name(), "UserQuestionError");
    assert_eq!(error.code(), "ASK_ABORTED");
    assert_eq!(error.cause().unwrap().to_string(), "cause");
}
#[tokio::test]
async fn response_sanitizes_unknown_keys_and_keeps_selected_order() {
    let result=hoh_sdk_jsonrpc_server::user_questions::parse_host_answer(json!({"ignored":true,"answers":[{"id":"format","selected":["JSON","CSV"],"custom":"","extra":true}]}),&["format"]).unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"answers":[{"id":"format","selected":["JSON","CSV"],"custom":""}]})
    );
}

/// The owner service dispatches its own `user-questions/request` event; the bridge must hear
/// exactly that event (a private copy of the event had a different type id and was never reached).
#[tokio::test]
async fn answers_a_question_asked_through_the_owner_service() {
    let h = Env::new().await;
    mount::<hoh_user_questions::UserQuestionsPlugin>(&h.ctx, json!({})).await;
    let mut p = h.params();
    p.capabilities = Some(serde_json::from_value(json!({"userQuestions":true})).unwrap());
    h.server.initialize(p).await.unwrap();
    h.open("main").await;
    h.peer.answer(answer());
    let service = h.ctx.get::<hoh_user_questions::UserQuestions>().unwrap();
    let got = service
        .ask(hoh_user_questions::AskUserQuestionRequest {
            questions: questions(),
            agent: Some(h.agent("main")),
            signal: None,
            wait: None,
        })
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(got).unwrap(), answer());
    assert_eq!(lock(&h.peer.requests)[0].0, "user-question/ask");
    h.close().await;
}

// T3 RuntimeRequestService.test.ts distinguishes responses from expired requests and preserves
// feedback. Atelier forwards live question answers through its host request and rejects malformed
// or incomplete batches rather than executing a response against a different question.
#[tokio::test]
async fn multi_question_responses_preserve_order_and_reject_mismatched_batches() {
    let h = setup(true).await;
    let items: Vec<AskUserQuestionItem> = serde_json::from_value(json!([
        {"id":"format","question":"Which format?","options":[{"label":"CSV"},{"label":"JSON"}]},
        {"id":"detail","question":"Which detail?","options":[{"label":"Brief"},{"label":"Full"}]}
    ]))
    .unwrap();
    let cases = [
        (
            json!({"answers":[{"id":"format","selected":["JSON","CSV"]},{"id":"detail","selected":["Full"],"custom":"with notes"}]}),
            true,
        ),
        (
            json!({"answers":[{"id":"detail","selected":[],"custom":""},{"id":"format","selected":["CSV"]}]}),
            true,
        ),
        (
            json!({"answers":[{"id":"format","selected":["CSV"]}]}),
            false,
        ),
        (
            json!({"answers":[{"id":"format","selected":[]},{"id":"format","selected":[]}]}),
            false,
        ),
        (
            json!({"answers":[{"id":"format","selected":[]},{"id":"unknown","selected":[]}]}),
            false,
        ),
        (
            json!({"answers":[{"id":"format","selected":[]},{"id":"detail","selected":[null]}]}),
            false,
        ),
        (
            json!({"answers":[{"id":"format","selected":[]},{"id":"detail","selected":[],"custom":null}]}),
            false,
        ),
    ];
    for (response, valid) in cases {
        h.peer.answer(response.clone());
        let result = h
            .ctx
            .waterfall(
                AskUserQuestionRequest {
                    agent: Some(h.agent("main")),
                    questions: items.clone(),
                    signal: None,
                    wait: None,
                },
                |_| async { Err(UserQuestionError::new("no provider", "NO_PROVIDER").into()) },
            )
            .await;
        if valid {
            assert_eq!(serde_json::to_value(result.unwrap()).unwrap(), response);
        } else {
            assert_eq!(code(&result.unwrap_err()), "BAD_ANSWER", "{response}");
        }
        let requests = lock(&h.peer.requests);
        let request = &requests.last().unwrap().1;
        assert_eq!(request["sessionId"], "main");
        assert_eq!(request["questions"], json!(items));
    }
    h.close().await;
}

// The runtime request belongs to one session: cancelling it must not cancel an independent
// request or deliver its late answer to the other session (T3 RuntimeRequestService.test.ts).
#[tokio::test]
async fn cancelling_one_session_question_leaves_another_answer_and_request_id_intact() {
    let h = setup(true).await;
    let other = h.open("other").await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let notified = entered.clone();
    *lock(&h.peer.host) = Some(Arc::new(move |_, params, signal| {
        let entered = notified.clone();
        Box::pin(async move {
            match params["sessionId"].as_str().unwrap() {
                "main" => {
                    entered.notify_one();
                    Err(signal.unwrap().cancelled().await.into())
                }
                "other" => Ok(answer()),
                id => panic!("unexpected session {id}"),
            }
        })
    }));
    let controller = AbortController::new();
    let first = ask(&h, Some(h.agent("main")), Some(controller.signal()));
    let second = async {
        entered.notified().await;
        let result = ask(&h, Some(other), None).await;
        controller.abort_with("cancel only main");
        result
    };
    let (cancelled, answered) = tokio::join!(first, second);
    assert_eq!(code(&cancelled.unwrap_err()), "ASK_ABORTED");
    assert_eq!(serde_json::to_value(answered.unwrap()).unwrap(), answer());
    let requests = lock(&h.peer.requests).clone();
    assert_eq!(requests.len(), 2);
    let main = requests
        .iter()
        .find(|(_, p)| p["sessionId"] == "main")
        .unwrap();
    let other = requests
        .iter()
        .find(|(_, p)| p["sessionId"] == "other")
        .unwrap();
    assert_ne!(main.1["requestId"], other.1["requestId"]);
    let cancelled = h.peer.events("user-question.cancelled");
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0]["sessionId"], "main");
    assert_eq!(cancelled[0]["requestId"], main.1["requestId"]);
    h.close().await;
}

#[tokio::test]
async fn a_preaborted_question_never_reaches_the_host_and_the_same_question_can_retry() {
    let h = setup(true).await;
    let control = AbortController::new();
    control.abort_with("expired before dispatch");
    let agent = h.agent("main");
    assert!(
        ask(&h, Some(agent.clone()), Some(control.signal()))
            .await
            .is_err()
    );
    assert!(lock(&h.peer.requests).is_empty());
    assert!(h.peer.events("user-question.cancelled").is_empty());

    h.peer.answer(answer());
    let reply = ask(&h, Some(agent), None).await.unwrap();
    assert_eq!(json!(reply), answer());
    assert_eq!(lock(&h.peer.requests).len(), 1);
    h.close().await;
}

#[tokio::test]
async fn repeated_question_ids_in_one_session_do_not_cross_deliver_concurrent_replies() {
    let h = setup(true).await;
    let slow_arrived = Arc::new(tokio::sync::Notify::new());
    let release_slow = Arc::new(tokio::sync::Semaphore::new(0));
    let arrived = slow_arrived.clone();
    let release = release_slow.clone();
    *lock(&h.peer.host) = Some(Arc::new(move |_, params, _| {
        let arrived = arrived.clone();
        let release = release.clone();
        Box::pin(async move {
            assert_eq!(params["sessionId"], "main");
            assert_eq!(params["questions"][0]["id"], "format");
            let label = match params["questions"][0]["question"].as_str().unwrap() {
                "First format?" => {
                    arrived.notify_one();
                    release.acquire().await.unwrap().forget();
                    "CSV"
                }
                "Second format?" => "JSON",
                question => panic!("unexpected question {question}"),
            };
            Ok(json!({"answers":[{"id":"format","selected":[label]}]}))
        })
    }));
    let request = |text: &'static str| {
        let h = &h;
        async move {
            let mut items = questions();
            items[0].question = text.into();
            h.ctx
                .waterfall(
                    AskUserQuestionRequest {
                        agent: Some(h.agent("main")),
                        questions: items,
                        signal: None,
                        wait: None,
                    },
                    |_| async { Err("must not delegate".into()) },
                )
                .await
                .unwrap()
        }
    };
    let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(request("First format?"), async {
            slow_arrived.notified().await;
            let response = request("Second format?").await;
            release_slow.add_permits(1);
            response
        })
    })
    .await
    .unwrap();
    assert_eq!(json!(first)["answers"][0]["selected"], json!(["CSV"]));
    assert_eq!(json!(second)["answers"][0]["selected"], json!(["JSON"]));
    {
        let requests = lock(&h.peer.requests);
        assert_eq!(requests.len(), 2);
        assert_ne!(requests[0].1["requestId"], requests[1].1["requestId"]);
    }
    assert!(h.peer.events("user-question.cancelled").is_empty());
    h.close().await;
}

#[tokio::test]
async fn question_answer_keeps_exact_text_without_admitting_attachment_or_permission_fields() {
    let h = setup(true).await;
    let custom = "  selected\r\n日本語 and e\u{301}\t ";
    h.peer.answer(json!({
        "answers":[{"id":"format","selected":["JSON","CSV"],"custom":custom,
                    "attachments":[{"path":"/synthetic/not-admitted"}],"persist":true}],
        "approval":"always"
    }));
    let reply = ask(&h, Some(h.agent("main")), None).await.unwrap();
    assert_eq!(
        json!(reply),
        json!({"answers":[{"id":"format","selected":["JSON","CSV"],"custom":custom}]})
    );
    assert_eq!(lock(&h.peer.requests).len(), 1);
    h.close().await;
}

#[tokio::test]
async fn a_failed_question_provider_does_not_expose_its_payload_or_poison_later_answers() {
    let h = setup(true).await;
    let marker = "synthetic-provider-only-note";
    *lock(&h.peer.host) = Some(Arc::new(move |_, _, _| {
        Box::pin(async move { Err(marker.into()) })
    }));
    let agent = h.agent("main");
    let failure = ask(&h, Some(agent.clone()), None).await.unwrap_err();
    assert_eq!(code(&failure), "PROVIDER_ERROR");
    let typed = HarnessError::of(failure.as_ref()).unwrap();
    assert!(!typed.message().contains(marker));
    assert!(typed.cause().unwrap().to_string().contains(marker));

    h.peer.answer(answer());
    assert_eq!(json!(ask(&h, Some(agent), None).await.unwrap()), answer());
    assert_eq!(lock(&h.peer.requests).len(), 2);
    assert!(h.peer.events("user-question.cancelled").is_empty());
    h.close().await;
}
