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
    assert_eq!(full["hasMore"], false);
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
            assert_eq!(
                page["hasMore"],
                collected.len() + events.len() < expected.len()
            );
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
        assert!(tail.get("hasMore").is_none());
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
        assert_eq!(page["hasMore"], false);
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
        json!({"events":[],"nextSeq":beyond,"hasMore":false})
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

#[tokio::test]
async fn trashed_session_cannot_be_resumed_after_reopening_the_server() {
    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    let mut params = writer.params();
    params.cwd = root.path().to_str().unwrap().into();
    writer.server.initialize(params).await.unwrap();
    for id in ["removed", "kept"] {
        writer.prompt(id, "seed").await;
        writer.wait(id).await;
    }
    writer
        .server
        .handle_request("session/delete", json!({"sessionId":"removed"}))
        .await
        .unwrap();
    writer.close().await;

    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    assert!(
        reader
            .server
            .handle_request("session/resume", json!({"sessionId":"removed"}))
            .await
            .is_err()
    );
    reader
        .server
        .handle_request("session/resume", json!({"sessionId":"kept"}))
        .await
        .unwrap();
    let duplicate = reader
        .server
        .handle_request("session/resume", json!({"sessionId":"kept"}))
        .await
        .unwrap_err();
    assert!(
        duplicate
            .to_string()
            .contains("SDK session is already open or opening: kept")
    );
    let list = reader
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], "kept");
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}

#[tokio::test]
async fn side_chat_keeps_its_copied_history_after_source_trash_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    writer
        .ctx
        .get::<hoh_llm::Llm>()
        .unwrap()
        .register_adapter(&writer.ctx, vec!["codex".into()], writer.model.clone())
        .unwrap();
    let mut params = writer.params();
    params.provider = "codex".into();
    writer.server.initialize(params).await.unwrap();
    writer.prompt("source", "copied source text").await;
    writer.wait("source").await;
    writer.open("source").await;
    let fork = writer
        .server
        .handle_request(
            "session/fork-side-chat",
            json!({"sessionId":"source","targetSessionId":"side"}),
        )
        .await
        .unwrap();
    assert_eq!(fork["sessionId"], "side");
    writer.prompt("source", "later source text").await;
    writer.wait("source").await;
    writer.prompt("side", "own side text").await;
    writer.wait("side").await;
    let before = writer
        .server
        .handle_request("session/events", json!({"sessionId":"side","limit":1000}))
        .await
        .unwrap();
    assert!(before.to_string().contains("copied source text"));
    assert!(before.to_string().contains("own side text"));
    assert!(!before.to_string().contains("later source text"));
    writer
        .server
        .handle_request("session/delete", json!({"sessionId":"source"}))
        .await
        .unwrap();
    writer.close().await;

    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    let after = reader
        .server
        .handle_request("session/events", json!({"sessionId":"side","limit":1000}))
        .await
        .unwrap();
    assert!(
        after["events"]
            .as_array()
            .unwrap()
            .starts_with(before["events"].as_array().unwrap())
    );
    let list = reader
        .server
        .handle_request("session/list", json!({"sessionId":"side"}))
        .await
        .unwrap();
    assert_eq!(list["sessions"][0]["sideChat"]["parentSessionId"], "source");
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}

#[tokio::test]
async fn cancelling_a_completed_turn_preserves_its_history_and_accepts_new_input() {
    let h = Env::new().await;
    h.initialize().await;
    h.prompt("finished", "first completed turn").await;
    h.wait("finished").await;
    let history = || {
        h.server.handle_request(
            "session/events",
            json!({"sessionId":"finished","limit":1000}),
        )
    };
    let before = history().await.unwrap();
    let end = before["events"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap();
    assert_eq!(end["data"]["reason"]["kind"], "completed");
    for _ in 0..2 {
        assert_eq!(
            h.server
                .handle_request("session/cancel", json!({"sessionId":"finished"}))
                .await
                .unwrap(),
            json!({})
        );
        assert_eq!(history().await.unwrap(), before);
    }
    h.prompt("finished", "subsequent input").await;
    h.wait("finished").await;
    let after = history().await.unwrap();
    assert!(
        after["events"]
            .as_array()
            .unwrap()
            .starts_with(before["events"].as_array().unwrap())
    );
    assert!(after.to_string().contains("subsequent input"));
    assert_eq!(lock(&h.model.requests).len(), 2);
    h.close().await;
}

#[tokio::test]
async fn cancelling_one_active_session_leaves_the_other_turn_and_its_history_intact() {
    use std::{sync::Arc, time::Duration};

    let h = Env::new().await;
    h.initialize().await;
    let standby = Arc::new(tokio::sync::Semaphore::new(0));
    let active = Arc::new(tokio::sync::Semaphore::new(0));
    let start = async |id: &str, gate| {
        *lock(&h.model.gate) = Some(gate);
        h.prompt(id, id).await;
        tokio::time::timeout(Duration::from_secs(3), h.model.entered.notified())
            .await
            .unwrap();
    };
    start("cancelled", active).await;
    start("retained", standby.clone()).await;
    h.server
        .handle_request("session/cancel", json!({"sessionId":"cancelled"}))
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        h.server
            .handle_request("session/wait", json!({"sessionId":"cancelled"})),
    )
    .await
    .unwrap()
    .unwrap();
    let read = async |id: &str| {
        h.server
            .handle_request("session/events", json!({"sessionId":id,"limit":1000}))
            .await
            .unwrap()
    };
    let ends = |history: &Value| {
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .map(|event| event["data"]["reason"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ends(&read("cancelled").await),
        [json!({"kind":"aborted","reason":{"kind":"user"}})]
    );
    assert!(ends(&read("retained").await).is_empty());

    standby.add_permits(1);
    tokio::time::timeout(Duration::from_secs(3), h.wait("retained"))
        .await
        .unwrap();
    assert_eq!(ends(&read("retained").await), [json!({"kind":"completed"})]);
    assert_eq!(lock(&h.model.requests).len(), 2);
    h.close().await;
}

#[tokio::test]
async fn a_full_journal_page_can_continue_after_both_sessions_append() {
    use hoh_session_persistence::SessionPersistenceService;

    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    writer.initialize().await;
    for (id, text) in [("focus", "Initial focus"), ("neighbor", "Initial neighbor")] {
        writer.prompt(id, text).await;
        writer.wait(id).await;
    }
    let store = writer.ctx.get::<SessionPersistenceService>().unwrap();
    store.flush().await.unwrap();
    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    let prefix = reader
        .server
        .handle_request("session/events", json!({"sessionId":"focus","limit":3}))
        .await
        .unwrap();
    let mut collected = prefix["events"].as_array().unwrap().clone();
    assert_eq!(collected.len(), 3);
    let mut cursor = prefix["nextSeq"].as_i64().unwrap();
    assert_eq!(collected[2]["seq"], cursor);

    for (id, text) in [("neighbor", "New neighbor"), ("focus", "New focus")] {
        writer.prompt(id, text).await;
        writer.wait(id).await;
    }
    store.flush().await.unwrap();
    for _ in 0..64 {
        let page = reader
            .server
            .handle_request(
                "session/events",
                json!({"sessionId":"focus","limit":3,"afterSeq":cursor}),
            )
            .await
            .unwrap();
        let events = page["events"].as_array().unwrap();
        if events.is_empty() {
            assert_eq!(page["nextSeq"], cursor);
            break;
        }
        let next = page["nextSeq"].as_i64().unwrap();
        assert_eq!(events[0]["seq"], cursor + 1);
        assert!(next > cursor);
        cursor = next;
        collected.extend(events.iter().cloned());
    }
    let complete = writer
        .server
        .handle_request("session/events", json!({"sessionId":"focus","limit":1000}))
        .await
        .unwrap();
    assert_eq!(json!(collected), complete["events"]);
    assert_eq!(json!(cursor), complete["nextSeq"]);
    let user_text: Vec<_> = collected
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .map(|event| event["data"]["content"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(user_text, ["Initial focus", "New focus"]);
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
    writer.close().await;
}

#[tokio::test]
async fn listing_equal_timestamps_breaks_ties_by_id_without_opening_saved_sessions() {
    use hoh_session::{SessionEvent, SessionHeader, SessionId};
    use hoh_session_persistence::SessionPersistenceService;
    use std::sync::Arc;

    let root = tempfile::tempdir().unwrap();
    let writer = Env::persistent(root.path()).await;
    writer.initialize().await;
    let store = writer.ctx.get::<SessionPersistenceService>().unwrap();
    for (id, time) in [("zeta", 10), ("solo", 20), ("alpha", 10), ("middle", 10)] {
        let handle = store
            .create(&SessionHeader::new(SessionId::from(id), time), None)
            .await
            .unwrap();
        handle.append(&[Arc::new(SessionEvent::from_value(json!({
            "type":"user/message","seq":0,"time":time,"surfaceOp":"append",
            "data":{"id":id,"role":"user","content":[{"type":"text","text":id}],"source":{"kind":"user"}}
        })))], None).await.unwrap();
        handle.close().await.unwrap();
    }
    writer.close().await;

    let reader = Env::persistent(root.path()).await;
    reader.initialize().await;
    for _ in 0..2 {
        let result = reader
            .server
            .handle_request("session/list", json!({}))
            .await
            .unwrap();
        let listing: Vec<_> = result["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap(),
                    row["updatedAt"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            listing,
            [("solo", 20), ("alpha", 10), ("middle", 10), ("zeta", 10)]
        );
    }
    let scoped = reader
        .server
        .handle_request("session/list", json!({"sessionId":"middle"}))
        .await
        .unwrap();
    assert_eq!(scoped["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["sessions"][0]["id"], "middle");
    assert!(
        reader
            .ctx
            .get::<hoh_agent::Agents>()
            .unwrap()
            .list()
            .is_empty()
    );
    assert!(lock(&reader.model.requests).is_empty());
    reader.close().await;
}
