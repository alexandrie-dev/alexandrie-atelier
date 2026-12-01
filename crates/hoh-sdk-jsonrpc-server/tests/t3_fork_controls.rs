//! Durable fork boundaries and session ownership checks at the SDK RPC entry points.
mod support;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use support::*;

async fn initialize(h: &Env, cwd: &Path) {
    h.ctx
        .get::<hoh_llm::Llm>()
        .unwrap()
        .register_adapter(&h.ctx, vec!["codex".into()], h.model.clone())
        .unwrap();
    let mut params = h.params();
    params.provider = "codex".into();
    params.cwd = cwd.to_str().unwrap().into();
    h.server.initialize(params).await.unwrap();
}

async fn exchange(h: &Env, id: &str, input: &str) -> Value {
    let receipt = h.prompt(id, input).await;
    h.wait(id).await;
    receipt["messageId"].clone()
}

async fn pause_exchange(h: &Env, id: &str, input: &str) -> Arc<tokio::sync::Semaphore> {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *lock(&h.model.gate) = Some(gate.clone());
    h.prompt(id, input).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        h.model.entered.notified(),
    )
    .await
    .expect("model entered the paused turn");
    gate
}

async fn history(h: &Env, id: &str) -> Value {
    h.server
        .handle_request("session/events", json!({"sessionId":id,"limit":1000}))
        .await
        .unwrap()
}

fn texts(page: &Value) -> Vec<&str> {
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .map(|event| event["data"]["content"][0]["text"].as_str().unwrap())
        .collect()
}

async fn edit(
    h: &Env,
    source: &str,
    target: &str,
    message: Value,
) -> Result<Value, hoh_error::BoxError> {
    h.server
        .handle_request(
            "session/fork-for-edit",
            json!({"sessionId":source,"targetSessionId":target,"messageId":message}),
        )
        .await
}

async fn side(h: &Env, source: &str, target: &str) -> Result<Value, hoh_error::BoxError> {
    h.server
        .handle_request(
            "session/fork-side-chat",
            json!({"sessionId":source,"targetSessionId":target}),
        )
        .await
}

async fn summary(h: &Env, id: &str) -> Value {
    let list = h
        .server
        .handle_request("session/list", json!({"sessionId":id}))
        .await
        .unwrap();
    list["sessions"][0].clone()
}

async fn title(h: &Env, id: &str, kind: &str, title: &str) -> Value {
    h.server
        .handle_request(
            "session/chat-title/set",
            json!({"sessionId":id,"chatTitle":{"kind":kind,"title":title}}),
        )
        .await
        .unwrap()
}

async fn assert_absent(h: &Env, id: &str) {
    assert!(
        h.server
            .handle_request("session/events", json!({"sessionId":id,"limit":1}))
            .await
            .is_err(),
        "{id} unexpectedly exists"
    );
}

#[tokio::test]
async fn editing_an_older_turn_copies_prior_exchanges_and_omits_the_selected_turn() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    exchange(&h, "source", "visible prefix").await;
    let selected = exchange(&h, "source", "replace me").await;
    exchange(&h, "source", "later exchange").await;
    let source = history(&h, "source").await;
    let side_chat = side(&h, "source", "side").await.unwrap();
    let result = edit(&h, "source", "edited", selected).await.unwrap();
    assert_eq!(result, json!({"sessionId":"edited","attachments":[]}));
    assert_eq!(texts(&history(&h, "edited").await), ["visible prefix"]);
    assert_eq!(lock(&h.model.requests).len(), 3);
    assert!(summary(&h, "edited").await["sideChat"].is_null());
    assert_eq!(
        summary(&h, "side").await["sideChat"],
        json!({"parentSessionId":"source","seedEndSeq":side_chat["seedEndSeq"]})
    );

    exchange(&h, "edited", "replacement").await;
    assert_eq!(
        texts(&history(&h, "edited").await),
        ["visible prefix", "replacement"]
    );
    assert_eq!(history(&h, "source").await, source);
    h.close().await;
}

#[tokio::test]
async fn edit_rejects_assistant_and_missing_messages_without_reserving_the_target() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    let user = exchange(&h, "source", "editable").await;
    let page = history(&h, "source").await;
    let assistant = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "assistant/message")
        .unwrap()["data"]["message"]["id"]
        .clone();
    assert!(assistant.is_string());
    for id in [assistant, json!("absent-user-message")] {
        let error = edit(&h, "source", "retry", id).await.unwrap_err();
        assert!(error.to_string().contains("no longer available to edit"));
        assert_absent(&h, "retry").await;
    }
    edit(&h, "source", "retry", user).await.unwrap();
    assert!(texts(&history(&h, "retry").await).is_empty());
    assert_eq!(history(&h, "source").await, page);
    h.close().await;
}

#[tokio::test]
async fn a_running_source_rejects_edit_but_side_chat_copies_only_its_last_finished_turn() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    let finished = exchange(&h, "source", "stable exchange").await;
    let stable = history(&h, "source").await;
    let end_seq = stable["events"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let gate = pause_exchange(&h, "source", "in flight").await;
    let error = edit(&h, "source", "edit", finished.clone())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Stop the current turn"));
    assert_absent(&h, "edit").await;

    let result = side(&h, "source", "side").await.unwrap();
    assert_eq!(result["seedEndSeq"], end_seq + 1);
    let inherited = history(&h, "side").await;
    assert_eq!(texts(&inherited), ["stable exchange"]);
    gate.add_permits(1);
    h.wait("source").await;
    assert_eq!(history(&h, "side").await, inherited);
    edit(&h, "source", "edit", finished).await.unwrap();
    h.close().await;
}

#[tokio::test]
async fn self_duplicate_and_nested_side_chat_requests_preserve_existing_histories() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    initialize(&h, h.dir.path()).await;
    exchange(&h, "source", "root text").await;
    side(&h, "source", "side").await.unwrap();
    exchange(&h, "side", "private side text").await;
    let source = history(&h, "source").await;
    let child = history(&h, "side").await;
    for (from, to, fragment) in [
        ("source", "source", "distinct target"),
        ("source", "side", "already exists"),
        ("side", "nested", "top-level"),
    ] {
        let error = side(&h, from, to).await.unwrap_err();
        assert!(error.to_string().contains(fragment), "{error}");
    }
    assert_eq!(history(&h, "source").await, source);
    assert_eq!(history(&h, "side").await, child);
    assert_absent(&h, "nested").await;
    h.server
        .handle_request("session/delete", json!({"sessionId":"source"}))
        .await
        .unwrap();
    let error = side(&h, "source", "after-delete").await.unwrap_err();
    assert!(error.to_string().contains("Open the source chat"));
    assert_absent(&h, "after-delete").await;
    assert_eq!(history(&h, "side").await, child);
    h.close().await;
}

#[tokio::test]
async fn side_chat_during_the_first_turn_uses_the_pre_turn_boundary() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    h.open("source").await;
    let gate = pause_exchange(&h, "source", "first active input").await;
    let source = history(&h, "source").await;
    let start = source["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "turn/start")
        .unwrap();
    let first = side(&h, "source", "before-first-end").await.unwrap();
    assert_eq!(first["seedEndSeq"], start["seq"]);
    let inherited = history(&h, "before-first-end").await;
    assert!(texts(&inherited).is_empty());
    assert_eq!(summary(&h, "before-first-end").await["title"], "Side chat");
    gate.add_permits(1);
    h.wait("source").await;

    let after = side(&h, "source", "after-first-end").await.unwrap();
    assert!(after["seedEndSeq"].as_u64() > first["seedEndSeq"].as_u64());
    assert_eq!(
        texts(&history(&h, "after-first-end").await),
        ["first active input"]
    );
    assert_eq!(history(&h, "before-first-end").await, inherited);
    h.close().await;
}

#[tokio::test]
async fn empty_source_has_no_fork_boundary_until_it_finishes_a_turn() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    h.open("source").await;
    let error = side(&h, "source", "retry").await.unwrap_err();
    assert!(error.to_string().contains("Start the first message"));
    assert_absent(&h, "retry").await;
    exchange(&h, "source", "now stable").await;
    side(&h, "source", "retry").await.unwrap();
    assert_eq!(texts(&history(&h, "retry").await), ["now stable"]);
    h.close().await;
}

#[tokio::test]
async fn a_fork_owns_its_title_before_and_after_its_first_input_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    initialize(&h, h.dir.path()).await;
    h.open("source").await;
    title(&h, "source", "pending", "Parent provisional").await;
    exchange(&h, "source", "Parent history").await;
    side(&h, "source", "fork").await.unwrap();
    assert_eq!(summary(&h, "fork").await["title"], "Side chat");
    assert!(summary(&h, "fork").await["chatTitle"].is_null());

    title(&h, "fork", "manual", "Child manual").await;
    exchange(&h, "fork", "Child history").await;
    let generated = title(&h, "fork", "automatic", "Late generated").await;
    assert_eq!(generated["applied"], false);
    assert_eq!(generated["chatTitle"]["title"], "Child manual");
    title(&h, "source", "manual", "Parent manual").await;
    h.close().await;

    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    assert_eq!(summary(&reader, "fork").await["title"], "Child manual");
    assert_eq!(summary(&reader, "source").await["title"], "Parent manual");
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}

#[tokio::test]
async fn side_chat_title_uses_its_own_first_exchange_when_no_title_is_saved() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    exchange(&h, "source", "Parent text").await;
    side(&h, "source", "side").await.unwrap();
    assert_eq!(summary(&h, "side").await["title"], "Side chat");
    exchange(&h, "side", "Own topic").await;
    assert_eq!(summary(&h, "side").await["title"], "Own topic");
    assert_eq!(summary(&h, "source").await["title"], "Parent text");
    assert_eq!(
        texts(&history(&h, "side").await),
        ["Parent text", "Own topic"]
    );
    h.close().await;
}

#[tokio::test]
async fn a_manual_title_saved_before_input_is_not_replaced_by_a_generated_title() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    h.open("source").await;
    let manual = title(&h, "source", "manual", "Before input").await;
    exchange(&h, "source", "First input").await;
    let automatic = title(&h, "source", "automatic", "Generated from first input").await;
    assert_eq!(automatic["applied"], false);
    assert_eq!(automatic["seq"], manual["seq"]);
    assert_eq!(summary(&h, "source").await["title"], "Before input");
    assert_eq!(lock(&h.model.requests).len(), 1);
    h.close().await;
}

#[tokio::test]
async fn an_edit_fork_keeps_unrelated_queued_input_and_does_not_repeat_it_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    initialize(&writer, workspace.path()).await;
    let gate = pause_exchange(&writer, "source", "earlier exchange").await;
    let selected = writer.prompt("source", "replace queued input").await;
    let unrelated = writer.prompt("source", "keep queued input").await;
    gate.add_permits(1);
    writer.wait("source").await;
    let source = history(&writer, "source").await;
    edit(&writer, "source", "edited", selected["messageId"].clone())
        .await
        .unwrap();
    assert_eq!(
        texts(&history(&writer, "edited").await),
        ["earlier exchange"]
    );
    let pending = writer.agent("edited").inbox().next_turn();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].id.as_ref(),
        unrelated["messageId"].as_str().unwrap()
    );
    let replacement = exchange(&writer, "edited", "corrected input").await;
    let live = history(&writer, "edited").await;
    assert_eq!(
        texts(&live),
        ["earlier exchange", "keep queued input", "corrected input"]
    );
    let messages: Vec<_> = live["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .map(|event| &event["data"]["id"])
        .collect();
    assert_eq!(&messages[1..], [&unrelated["messageId"], &replacement]);
    assert_eq!(history(&writer, "source").await, source);
    writer.close().await;

    let reader = Env::persistent(root.path()).await;
    initialize(&reader, workspace.path()).await;
    exchange(&reader, "edited", "after reopen").await;
    let reopened = history(&reader, "edited").await;
    assert_eq!(
        texts(&reopened),
        [
            "earlier exchange",
            "keep queued input",
            "corrected input",
            "after reopen"
        ]
    );
    assert!(
        reopened["events"]
            .as_array()
            .unwrap()
            .starts_with(live["events"].as_array().unwrap())
    );
    let reopened_source = history(&reader, "source").await;
    assert!(
        reopened_source["events"]
            .as_array()
            .unwrap()
            .starts_with(source["events"].as_array().unwrap())
    );
    reader.close().await;
}

#[tokio::test]
async fn side_chat_pages_continue_from_the_exact_seed_marker_live_and_cold() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    initialize(&h, h.dir.path()).await;
    exchange(&h, "source", "inherited input").await;
    let child = side(&h, "source", "child").await.unwrap();
    let cut = child["seedEndSeq"].as_u64().unwrap();
    exchange(&h, "source", "only in parent").await;
    exchange(&h, "child", "only in child").await;
    let live = history(&h, "child").await;
    let check = async |h: &Env| {
        let first = h
            .server
            .handle_request(
                "session/events",
                json!({
                    "sessionId":"child","limit":1,"afterSeq":cut - 1
                }),
            )
            .await
            .unwrap();
        assert_eq!(first["events"][0]["type"], "session/end-seed");
        assert_eq!(first["events"][0]["data"]["inherited"], true);
        assert_eq!(first["nextSeq"], cut);
        let suffix = h
            .server
            .handle_request(
                "session/events",
                json!({
                    "sessionId":"child","limit":1000,"afterSeq":cut
                }),
            )
            .await
            .unwrap();
        assert_eq!(texts(&suffix), ["only in child"]);
        assert_eq!(suffix["events"][0]["seq"], cut + 1);
        assert_eq!(
            texts(&history(h, "child").await),
            ["inherited input", "only in child"]
        );
        assert_eq!(
            texts(&history(h, "source").await),
            ["inherited input", "only in parent"]
        );
    };
    check(&h).await;
    h.close().await;

    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    check(&reader).await;
    assert!(
        history(&reader, "child").await["events"]
            .as_array()
            .unwrap()
            .starts_with(live["events"].as_array().unwrap())
    );
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}

#[tokio::test]
async fn a_side_chat_opened_during_the_first_parent_turn_runs_only_its_own_input() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    h.open("source").await;
    let release = pause_exchange(&h, "source", "parent first input").await;
    side(&h, "source", "child").await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        exchange(&h, "child", "child first input"),
    )
    .await
    .unwrap();
    assert_eq!(texts(&history(&h, "child").await), ["child first input"]);
    assert_eq!(lock(&h.model.requests).len(), 2);

    release.add_permits(1);
    h.wait("source").await;
    assert_eq!(texts(&history(&h, "source").await), ["parent first input"]);
    assert_eq!(texts(&history(&h, "child").await), ["child first input"]);
    h.close().await;
}

#[tokio::test]
async fn a_side_chat_keeps_completed_parent_history_without_claiming_later_parent_work() {
    let h = Env::new().await;
    initialize(&h, h.dir.path()).await;
    let first = pause_exchange(&h, "source", "completed before fork").await;
    let second = Arc::new(tokio::sync::Semaphore::new(0));
    *lock(&h.model.gate) = Some(second.clone());
    h.prompt("source", "active at fork").await;
    let queued = h.prompt("source", "queued at fork").await;
    first.add_permits(1);
    let deadline = std::time::Duration::from_secs(3);
    tokio::time::timeout(deadline, h.model.entered.notified())
        .await
        .unwrap();
    side(&h, "source", "child").await.unwrap();
    assert_eq!(
        texts(&history(&h, "child").await),
        ["completed before fork"]
    );
    let pending = h.agent("source").inbox().next_turn();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].id.as_ref(),
        queued["messageId"].as_str().unwrap()
    );
    assert!(h.agent("child").inbox().next_turn().is_empty());

    tokio::time::timeout(deadline, exchange(&h, "child", "only child input"))
        .await
        .unwrap();
    assert_eq!(
        texts(&history(&h, "child").await),
        ["completed before fork", "only child input"]
    );
    assert_eq!(h.agent("source").inbox().next_turn().len(), 1);
    second.add_permits(1);
    tokio::time::timeout(deadline, h.wait("source"))
        .await
        .unwrap();
    assert_eq!(
        texts(&history(&h, "source").await),
        ["completed before fork", "active at fork", "queued at fork"]
    );
    assert_eq!(
        texts(&history(&h, "child").await),
        ["completed before fork", "only child input"]
    );
    assert_eq!(lock(&h.model.requests).len(), 4);
    h.close().await;
}

async fn exercise_side_chat_sibling_reopen(removed: &str, survivor: &str, expected: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    initialize(&writer, root.path()).await;
    exchange(&writer, "parent", "first parent exchange").await;
    assert_eq!(
        side(&writer, "parent", "first").await.unwrap()["sessionId"],
        "first"
    );
    exchange(&writer, "parent", "second parent exchange").await;
    assert_eq!(
        side(&writer, "parent", "second").await.unwrap()["sessionId"],
        "second"
    );
    exchange(&writer, "first", "private first branch").await;
    exchange(&writer, "second", "private second branch").await;
    writer
        .server
        .handle_request("session/delete", json!({"sessionId":removed}))
        .await
        .unwrap();
    writer.close().await;

    let reader = Env::persistent(root.path()).await;
    initialize(&reader, root.path()).await;
    assert_absent(&reader, removed).await;
    assert_eq!(
        texts(&history(&reader, "parent").await),
        ["first parent exchange", "second parent exchange"]
    );
    let remaining = history(&reader, survivor).await;
    assert_eq!(texts(&remaining), expected);
    let list = reader
        .server
        .handle_request("session/list", json!({"sessionId":survivor}))
        .await
        .unwrap();
    assert_eq!(list["sessions"][0]["id"], survivor);
    assert_eq!(list["sessions"][0]["sideChat"]["parentSessionId"], "parent");
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}

#[tokio::test]
async fn deleting_the_first_side_chat_preserves_the_later_sibling_boundary_on_reopen() {
    exercise_side_chat_sibling_reopen(
        "first",
        "second",
        &[
            "first parent exchange",
            "second parent exchange",
            "private second branch",
        ],
    )
    .await;
}

#[tokio::test]
async fn deleting_the_later_side_chat_preserves_the_earlier_sibling_boundary_on_reopen() {
    exercise_side_chat_sibling_reopen(
        "second",
        "first",
        &["first parent exchange", "private first branch"],
    )
    .await;
}
