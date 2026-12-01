//! Sequence-page equivalents of T3 orchestration-v2/threadHistoryPaging.test.ts and
//! ThreadStream.test.ts. Atelier exposes pull pages, rather than T3's bounded socket snapshots.
mod support;
use serde_json::{Value, json};
use support::*;

async fn check_pages(h: &Env, id: &str) {
    let full = h
        .server
        .handle_request("session/events", json!({"sessionId":id,"limit":1000}))
        .await
        .unwrap();
    let expected = full["events"].as_array().unwrap();
    assert!(expected.len() > 5);
    for limit in [1, 2, 3, 5, 1000] {
        let mut collected = Vec::<Value>::new();
        let mut cursor = -1;
        for _ in 0..=expected.len() {
            let page = h
                .server
                .handle_request(
                    "session/events",
                    json!({"sessionId":id,"limit":limit,"afterSeq":cursor}),
                )
                .await
                .unwrap();
            let events = page["events"].as_array().unwrap();
            if events.is_empty() {
                assert_eq!(page["nextSeq"], cursor);
                break;
            }
            assert!(events.len() <= limit);
            let next = page["nextSeq"].as_i64().unwrap();
            assert!(next > cursor);
            assert_eq!(page["nextSeq"], events.last().unwrap()["seq"]);
            cursor = next;
            collected.extend(events.iter().cloned());
            assert!(collected.len() <= expected.len());
        }
        assert_eq!(&collected, expected, "page size {limit}");
        let tail = h
            .server
            .handle_request(
                "session/events",
                json!({"sessionId":id,"limit":limit,"tail":true}),
            )
            .await
            .unwrap();
        assert_eq!(
            tail["events"],
            json!(&expected[expected.len().saturating_sub(limit)..])
        );
        assert_eq!(tail["nextSeq"], full["nextSeq"]);
    }
    for index in [0, expected.len() / 2, expected.len() - 1] {
        let cursor = expected[index]["seq"].as_i64().unwrap();
        let page = h
            .server
            .handle_request(
                "session/events",
                json!({"sessionId":id,"limit":1000,"afterSeq":cursor}),
            )
            .await
            .unwrap();
        assert_eq!(page["events"], json!(&expected[index + 1..]));
    }
    let beyond = full["nextSeq"].as_i64().unwrap() + 10;
    assert_eq!(
        h.server
            .handle_request(
                "session/events",
                json!({"sessionId":id,"limit":1,"afterSeq":beyond})
            )
            .await
            .unwrap(),
        json!({"events":[],"nextSeq":beyond})
    );
}

#[tokio::test]
async fn every_page_size_and_cursor_preserves_the_live_and_reopened_history() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    for text in ["first", "second", "third"] {
        h.prompt("history-matrix", text).await;
        h.wait("history-matrix").await;
    }
    check_pages(&h, "history-matrix").await;
    h.close().await;
    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    check_pages(&reopened, "history-matrix").await;
    reopened.close().await;
}

// T3's thread projection/search scopes results to visible threads. Atelier removes a deleted
// session from its list and store; the other session's history must survive the same operation.
#[tokio::test]
async fn deleting_one_history_never_removes_or_replays_the_other_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    for (id, message) in [
        ("delete-one", "first secret"),
        ("keep-two", "second history"),
    ] {
        h.prompt(id, message).await;
        h.wait(id).await;
    }
    let kept = h
        .server
        .handle_request(
            "session/events",
            json!({"sessionId":"keep-two","limit":1000}),
        )
        .await
        .unwrap();
    for _ in 0..2 {
        h.server
            .handle_request("session/delete", json!({"sessionId":"delete-one"}))
            .await
            .unwrap();
    }
    assert!(
        h.server
            .handle_request(
                "session/events",
                json!({"sessionId":"delete-one","limit":1000})
            )
            .await
            .is_err()
    );
    let current = h
        .server
        .handle_request(
            "session/events",
            json!({"sessionId":"keep-two","limit":1000}),
        )
        .await
        .unwrap();
    assert_eq!(current, kept);
    h.close().await;

    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    let list = reopened
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    let ids: Vec<_> = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["keep-two"]);
    assert!(
        reopened
            .server
            .handle_request(
                "session/events",
                json!({"sessionId":"delete-one","limit":1000})
            )
            .await
            .is_err()
    );
    let cold = reopened
        .server
        .handle_request(
            "session/events",
            json!({"sessionId":"keep-two","limit":1000}),
        )
        .await
        .unwrap();
    assert!(
        cold["events"]
            .as_array()
            .unwrap()
            .starts_with(kept["events"].as_array().unwrap())
    );
    assert!(cold.to_string().contains("second history"));
    assert!(!cold.to_string().contains("first secret"));
    reopened.close().await;
}

// T3's projection control reads track newer durable state while other readers remain open.
// A cold Atelier list caches summaries, but a later title event must invalidate that cache.
#[tokio::test]
async fn cold_list_refreshes_only_the_renamed_session_while_writer_remains_open() {
    use hoh_session_persistence::SessionPersistenceService;
    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    writer.initialize().await;
    for (id, message) in [("rename", "Original title"), ("untouched", "Other title")] {
        writer.prompt(id, message).await;
        writer.wait(id).await;
    }
    writer
        .ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .flush()
        .await
        .unwrap();
    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    let before = reader
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(before["sessions"].as_array().unwrap().len(), 2);
    let find = |list: &Value, id: &str| {
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()
            .clone()
    };
    let unchanged = find(&before, "untouched");
    assert_eq!(find(&before, "rename")["title"], "Original title");
    writer
        .server
        .handle_request(
            "session/chat-title/set",
            json!({"sessionId":"rename","chatTitle":{"kind":"manual","title":"Changed title"}}),
        )
        .await
        .unwrap();
    writer
        .ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .flush()
        .await
        .unwrap();
    let after = reader
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(find(&after, "rename")["title"], "Changed title");
    assert_eq!(find(&after, "untouched"), unchanged);
    assert!(
        reader
            .ctx
            .get::<hoh_agent::Agents>()
            .unwrap()
            .list()
            .is_empty()
    );
    reader.close().await;
    writer.close().await;
}
