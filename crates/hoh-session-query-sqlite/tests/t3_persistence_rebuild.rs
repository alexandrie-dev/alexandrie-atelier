//! T3 FoundationPersistence.test.ts checks independent thread writes and equivalent rebuilds;
//! OrchestrationEventStore.sequence.test.ts separates sequence scopes. Atelier's authoritative
//! history is per-session JSONL and SQLite search is derived, rather than a global event store.
use hoh_kernel::Kernel;
use hoh_session::{SessionEvent, SessionHeader, SessionId, SessionPlugin};
use hoh_session_persistence::{SessionAccess, SessionPersistenceService};
use hoh_session_persistence_jsonl::JsonlSessionPersistencePlugin;
use hoh_session_query::{
    SessionEventSearchRequest, SessionQuery, SessionQueryEngine, SessionSearchExecContext,
    SessionSearchRequest,
};
use hoh_session_query_sqlite::SessionQuerySqlite;
use serde_json::json;
use std::{path::Path, sync::Arc};

async fn open(root_path: &Path, index: &Path, compression: &str) -> (Kernel, hoh_kernel::Context) {
    let kernel = Kernel::start();
    let root = kernel.root();
    root.plugin::<SessionPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    root.plugin::<JsonlSessionPersistencePlugin>(
        json!({"root":root_path,"compression":compression}),
    )
    .unwrap()
    .settled()
    .await
    .unwrap();
    root.plugin::<SessionQuerySqlite>(json!({"path":index}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    (kernel, root)
}
fn event(seq: u64, id: &str, text: &str) -> Arc<SessionEvent> {
    Arc::new(SessionEvent::from_value(json!({
        "type":"user/message","seq":seq,"time":100+seq,
        "data":{"id":id,"role":"user","content":[{"type":"text","text":text}],"source":{"kind":"user"}},
        "surfaceOp":"append"
    })))
}
fn request(query: &str) -> SessionSearchRequest {
    SessionSearchRequest {
        query: query.into(),
        session_filters: vec![],
        event_filters: vec![],
        limit: None,
        cursor: None,
    }
}
async fn sessions(query: &SessionQueryEngine, text: &str) -> Vec<String> {
    let mut ids: Vec<_> = query
        .search_sessions(request(text), SessionSearchExecContext::default())
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|hit| hit.session.header.id.to_string())
        .collect();
    ids.sort();
    ids
}
async fn events(query: &SessionQueryEngine, id: &str, text: &str) -> Vec<(u64, String)> {
    let mut hits: Vec<_> = query
        .search_events(
            SessionEventSearchRequest {
                session_id: id.into(),
                query: text.into(),
                filters: vec![],
                limit: None,
                cursor: None,
            },
            SessionSearchExecContext::default(),
        )
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|hit| (hit.record.seq.get(), hit.snippet))
        .collect();
    hits.sort();
    hits
}

#[tokio::test]
async fn independent_jsonl_sequences_catch_up_and_rebuild_the_same_search_index() {
    for compression in ["none", "zstd"] {
        let history = tempfile::tempdir().unwrap();
        let derived = tempfile::tempdir().unwrap();
        let original_index = derived.path().join("first.db");
        let rebuilt_index = derived.path().join("rebuilt.db");
        let (kernel, ctx) = open(history.path(), &original_index, compression).await;
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        let a = store
            .create(&SessionHeader::new(SessionId::from("thread-a"), 10), None)
            .await
            .unwrap();
        let b = store
            .create(&SessionHeader::new(SessionId::from("thread-b"), 20), None)
            .await
            .unwrap();
        a.append(&[event(0, "a0", "shared first alpha")], None)
            .await
            .unwrap();
        b.append(&[event(0, "b0", "shared first beta")], None)
            .await
            .unwrap();
        a.flush(None).await.unwrap();
        b.flush(None).await.unwrap();
        let search = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&search, "shared").await, ["thread-a", "thread-b"]);
        assert_eq!(
            events(&search, "thread-a", "shared").await,
            [(0, "shared first alpha".into())]
        );
        assert_eq!(
            events(&search, "thread-b", "shared").await,
            [(0, "shared first beta".into())]
        );

        // A bad write on one scope cannot advance either cursor or block the other scope.
        assert!(
            a.append(&[event(3, "bad", "uncommitted sentinel")], None)
                .await
                .is_err()
        );
        b.append(&[event(1, "b1", "shared second beta")], None)
            .await
            .unwrap();
        b.flush(None).await.unwrap();
        assert_eq!(
            events(&search, "thread-b", "shared").await,
            [
                (0, "shared first beta".into()),
                (1, "shared second beta".into())
            ]
        );
        assert_eq!(
            events(&search, "thread-a", "shared").await,
            [(0, "shared first alpha".into())]
        );
        assert!(sessions(&search, "uncommitted").await.is_empty());
        a.append(&[event(1, "a1", "shared second alpha")], None)
            .await
            .unwrap();
        a.flush(None).await.unwrap();
        let expected_a = events(&search, "thread-a", "shared").await;
        let expected_b = events(&search, "thread-b", "shared").await;
        assert_eq!(
            expected_a,
            [
                (0, "shared first alpha".into()),
                (1, "shared second alpha".into())
            ]
        );
        assert_eq!(
            expected_b,
            [
                (0, "shared first beta".into()),
                (1, "shared second beta".into())
            ]
        );
        a.close().await.unwrap();
        b.close().await.unwrap();
        kernel.shutdown().await;

        // A brand new derived index must reconstruct the same hits from the durable journals.
        let (kernel, ctx) = open(history.path(), &rebuilt_index, compression).await;
        let search = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&search, "shared").await, ["thread-a", "thread-b"]);
        assert_eq!(events(&search, "thread-a", "shared").await, expected_a);
        assert_eq!(events(&search, "thread-b", "shared").await, expected_b);
        assert!(sessions(&search, "uncommitted").await.is_empty());
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        for id in ["thread-a", "thread-b"] {
            let reader = store
                .open(&id.into(), SessionAccess::Read, None)
                .await
                .unwrap();
            let saved = reader.read(None, None, None).await.unwrap().events;
            assert_eq!(
                saved.iter().map(|e| e.seq().get()).collect::<Vec<_>>(),
                [0, 1]
            );
            reader.close().await.unwrap();
        }
        kernel.shutdown().await;
    }
}

async fn paged_hits(query: &SessionQueryEngine, id: &str) -> Vec<(u64, String)> {
    let mut cursor = None;
    let mut hits = Vec::new();
    // 120 entries at 17 per page need eight pages; bound the loop so a broken cursor fails.
    for _ in 0..10 {
        let page = query
            .search_events(
                SessionEventSearchRequest {
                    session_id: id.into(),
                    query: "needle".into(),
                    filters: vec![],
                    limit: Some(17),
                    cursor: cursor.clone(),
                },
                SessionSearchExecContext::default(),
            )
            .await
            .unwrap();
        hits.extend(
            page.items
                .into_iter()
                .map(|hit| (hit.record.seq.get(), hit.snippet)),
        );
        assert!(hits.len() <= 120);
        match page.next_cursor {
            Some(next) => {
                assert_ne!(cursor.as_ref(), Some(&next));
                cursor = Some(next);
            }
            None => {
                hits.sort();
                return hits;
            }
        }
    }
    panic!("paging did not terminate for {id}");
}

// T3 FoundationPersistence.test.ts allocates collision-free positions beyond 100 and rebuilds
// equivalently. Atelier's per-session sequence is the comparable durable position.
#[tokio::test]
async fn interleaved_journals_over_one_hundred_records_page_and_rebuild_without_gaps() {
    for compression in ["none", "zstd"] {
        let history = tempfile::tempdir().unwrap();
        let derived = tempfile::tempdir().unwrap();
        let (kernel, ctx) =
            open(history.path(), &derived.path().join("live.db"), compression).await;
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        let a = store
            .create(&SessionHeader::new("wide-a".into(), 1), None)
            .await
            .unwrap();
        let b = store
            .create(&SessionHeader::new("wide-b".into(), 2), None)
            .await
            .unwrap();
        let write = |writer: Arc<dyn hoh_session_persistence::SessionHandle>,
                     label: &'static str| async move {
            for batch in 0..6 {
                let batch: Vec<_> = (batch * 20..(batch + 1) * 20)
                    .map(|seq| {
                        event(
                            seq,
                            &format!("{label}-{seq}"),
                            &format!("needle {label} {seq:03}"),
                        )
                    })
                    .collect();
                writer.append(&batch, None).await.unwrap();
            }
            writer.flush(None).await.unwrap();
        };
        tokio::join!(write(a.clone(), "alpha"), write(b.clone(), "beta"));
        let query = ctx.get::<SessionQuery>().unwrap();
        let expected_a = paged_hits(&query, "wide-a").await;
        let expected_b = paged_hits(&query, "wide-b").await;
        for (hits, label) in [(&expected_a, "alpha"), (&expected_b, "beta")] {
            assert_eq!(hits.len(), 120);
            for (index, (seq, snippet)) in hits.iter().enumerate() {
                assert_eq!(*seq, index as u64);
                assert_eq!(snippet, &format!("needle {label} {index:03}"));
            }
        }
        a.close().await.unwrap();
        b.close().await.unwrap();
        kernel.shutdown().await;
        let (kernel, ctx) = open(
            history.path(),
            &derived.path().join("rebuilt.db"),
            compression,
        )
        .await;
        let query = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(paged_hits(&query, "wide-a").await, expected_a);
        assert_eq!(paged_hits(&query, "wide-b").await, expected_b);
        kernel.shutdown().await;
    }
}

// T3 FoundationPersistence.test.ts tracks filtered catch-up across other-thread writes. Atelier's
// event cursor is scoped to one journal; its global session-search cursor covers all journals.
#[tokio::test]
async fn persisted_event_cursor_survives_other_writer_but_rejects_its_own_new_revision() {
    for compression in ["none", "zstd"] {
        let history = tempfile::tempdir().unwrap();
        let derived = tempfile::tempdir().unwrap();
        let (kernel, ctx) = open(
            history.path(),
            &derived.path().join("index.db"),
            compression,
        )
        .await;
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        let a = store
            .create(&SessionHeader::new("cursor-a".into(), 1), None)
            .await
            .unwrap();
        let b = store
            .create(&SessionHeader::new("cursor-b".into(), 2), None)
            .await
            .unwrap();
        for (writer, label) in [(&a, "alpha"), (&b, "beta")] {
            let records: Vec<_> = (0..3)
                .map(|seq| {
                    event(
                        seq,
                        &format!("{label}-{seq}"),
                        &format!("needle {label} {seq}"),
                    )
                })
                .collect();
            writer.append(&records, None).await.unwrap();
            writer.flush(None).await.unwrap();
        }
        let query = ctx.get::<SessionQuery>().unwrap();
        let event_request = || SessionEventSearchRequest {
            session_id: "cursor-a".into(),
            query: "needle".into(),
            filters: vec![],
            limit: Some(1),
            cursor: None,
        };
        let page = query
            .search_events(event_request(), SessionSearchExecContext::default())
            .await
            .unwrap();
        let cursor = page.next_cursor.unwrap();
        let global = query
            .search_sessions(
                SessionSearchRequest {
                    limit: Some(1),
                    ..request("needle")
                },
                SessionSearchExecContext::default(),
            )
            .await
            .unwrap()
            .next_cursor
            .unwrap();
        b.append(&[event(3, "beta-3", "needle beta 3")], None)
            .await
            .unwrap();
        b.flush(None).await.unwrap();
        let next = query
            .search_events(
                SessionEventSearchRequest {
                    cursor: Some(cursor.clone()),
                    ..event_request()
                },
                SessionSearchExecContext::default(),
            )
            .await
            .unwrap();
        assert_eq!(next.items.len(), 1);
        assert_ne!(next.items[0].record.seq, page.items[0].record.seq);
        let err = query
            .search_sessions(
                SessionSearchRequest {
                    limit: Some(1),
                    cursor: Some(global),
                    ..request("needle")
                },
                SessionSearchExecContext::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            hoh_error::HarnessError::of(err.as_ref()).unwrap().code(),
            "SESSION_QUERY_STALE_CURSOR"
        );
        a.append(&[event(3, "alpha-3", "needle alpha 3")], None)
            .await
            .unwrap();
        a.flush(None).await.unwrap();
        let err = query
            .search_events(
                SessionEventSearchRequest {
                    cursor: Some(cursor),
                    ..event_request()
                },
                SessionSearchExecContext::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            hoh_error::HarnessError::of(err.as_ref()).unwrap().code(),
            "SESSION_QUERY_STALE_CURSOR"
        );
        a.close().await.unwrap();
        b.close().await.unwrap();
        kernel.shutdown().await;
    }
}

#[tokio::test]
async fn trash_removes_a_previously_indexed_session_without_removing_sibling_hits() {
    let history = tempfile::tempdir().unwrap();
    let derived = tempfile::tempdir().unwrap();
    let index = derived.path().join("trash.db");
    let (kernel, ctx) = open(history.path(), &index, "none").await;
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    for (id, text) in [("deleted", "needle discarded"), ("kept", "needle retained")] {
        let handle = store
            .create(&SessionHeader::new(SessionId::from(id), 10), None)
            .await
            .unwrap();
        handle.append(&[event(0, id, text)], None).await.unwrap();
        handle.close().await.unwrap();
    }
    let search = ctx.get::<SessionQuery>().unwrap();
    assert_eq!(sessions(&search, "needle").await, ["deleted", "kept"]);
    let kept_hits = events(&search, "kept", "needle").await;
    assert_eq!(kept_hits, [(0, "needle retained".to_owned())]);
    store.trash(&SessionId::from("deleted")).await.unwrap();
    assert_eq!(sessions(&search, "needle").await, ["kept"]);
    assert_eq!(events(&search, "kept", "needle").await, kept_hits);
    let error = search
        .search_events(
            SessionEventSearchRequest {
                session_id: "deleted".into(),
                query: "needle".into(),
                filters: vec![],
                limit: None,
                cursor: None,
            },
            SessionSearchExecContext::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        hoh_error::HarnessError::of(error.as_ref()).unwrap().code(),
        "SESSION_QUERY_SESSION_NOT_FOUND"
    );
    kernel.shutdown().await;

    let (kernel, ctx) = open(history.path(), &index, "none").await;
    let search = ctx.get::<SessionQuery>().unwrap();
    assert_eq!(sessions(&search, "needle").await, ["kept"]);
    assert_eq!(events(&search, "kept", "needle").await, kept_hits);
    kernel.shutdown().await;
}

#[tokio::test]
async fn search_hit_sequence_addresses_its_saved_event_and_adjacent_records() {
    let history = tempfile::tempdir().unwrap();
    let derived = tempfile::tempdir().unwrap();
    let (kernel, ctx) = open(history.path(), &derived.path().join("window.db"), "zstd").await;
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    let id = SessionId::from("history-window");
    let writer = store
        .create(&SessionHeader::new(id.clone(), 10), None)
        .await
        .unwrap();
    let records = [
        event(0, "first", "first"),
        event(1, "before", "before"),
        event(2, "match", "résumé needle"),
        event(3, "after", "after"),
        event(4, "last", "last"),
    ];
    writer.append(&records, None).await.unwrap();
    writer.close().await.unwrap();

    let search = ctx.get::<SessionQuery>().unwrap();
    let hits = events(&search, id.as_str(), "RESUME").await;
    assert_eq!(hits, [(2, "résumé needle".to_owned())]);
    let offset = hits[0].0;
    let handle = store.open(&id, SessionAccess::Read, None).await.unwrap();
    let before = handle.read(Some(offset - 1), Some(1), None).await.unwrap();
    let from_match = handle.read(Some(offset), Some(2), None).await.unwrap();
    let reconstructed = before.events.iter().chain(from_match.events.iter());
    for (actual, expected) in reconstructed.zip(&records[1..4]) {
        assert_eq!(actual.seq(), expected.seq());
        assert_eq!(actual.data(), expected.data());
    }
    assert_eq!(before.events.len() + from_match.events.len(), 3);
    handle.close().await.unwrap();
    kernel.shutdown().await;
}

async fn exercise_attachment_search_rebuild(compression: &str) {
    let history = tempfile::tempdir().unwrap();
    let derived = tempfile::tempdir().unwrap();
    let index = derived.path().join("original.db");
    let (kernel, ctx) = open(history.path(), &index, compression).await;
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    let doomed = store
        .create(&SessionHeader::new("discarded".into(), 10), None)
        .await
        .unwrap();
    doomed
        .append(&[event(0, "discarded-user", "matchword discarded")], None)
        .await
        .unwrap();
    doomed.close().await.unwrap();

    let kept = store
        .create(&SessionHeader::new("retained".into(), 20), None)
        .await
        .unwrap();
    let plain = |seq: u64, kind: &str, data: serde_json::Value| {
        Arc::new(SessionEvent::from_value(
            json!({"type":kind,"seq":seq,"time":100+seq,"data":data}),
        ))
    };
    let mut image = event(2, "image-only", "placeholder").as_value().clone();
    image["data"]["content"] = json!([{
        "type":"image",
        "attachment":{"attachmentId":"attachmentmarker","mediaType":"image/png","bytes":1,"width":1,"height":1,"name":"attachmentmarker.png"}
    }]);
    let assistant = Arc::new(SessionEvent::from_value(json!({
        "type":"assistant/message","seq":4,"time":104,"surfaceOp":"append",
        "data":{"turn":1,"step":1,"message":{"id":"answer","role":"assistant",
            "source":{"kind":"model","provider":"mock","model":"mock"},
            "content":[{"type":"text","text":"matchword assistant"}]},
            "stream":[]}
    })));
    kept.append(
        &[
            plain(0, "turn/start", json!({"turn":1})),
            event(1, "kept-user", "matchword user"),
            Arc::new(SessionEvent::from_value(image)),
            plain(3, "step/start", json!({"turn":1,"step":1})),
            assistant,
            plain(5, "step/end", json!({"turn":1,"step":1})),
            plain(
                6,
                "turn/end",
                json!({"turn":1,"reason":{"kind":"completed"}}),
            ),
        ],
        None,
    )
    .await
    .unwrap();
    kept.close().await.unwrap();

    let search = ctx.get::<SessionQuery>().unwrap();
    let expected = vec![
        (1, "matchword user".to_owned()),
        (4, "matchword assistant".to_owned()),
    ];
    assert_eq!(
        sessions(&search, "matchword").await,
        ["discarded", "retained"]
    );
    assert_eq!(events(&search, "retained", "matchword").await, expected);
    assert!(
        events(&search, "retained", "attachmentmarker")
            .await
            .is_empty()
    );
    store.trash(&SessionId::from("discarded")).await.unwrap();
    assert_eq!(sessions(&search, "matchword").await, ["retained"]);
    kernel.shutdown().await;

    for db in [&index, &derived.path().join("rebuilt.db")] {
        let (kernel, ctx) = open(history.path(), db, compression).await;
        let search = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&search, "matchword").await, ["retained"]);
        assert_eq!(events(&search, "retained", "matchword").await, expected);
        assert!(
            events(&search, "retained", "attachmentmarker")
                .await
                .is_empty()
        );
        kernel.shutdown().await;
    }
}

#[tokio::test]
async fn plain_rebuild_indexes_user_and_assistant_text_after_trash_without_attachment_labels() {
    exercise_attachment_search_rebuild("none").await;
}

#[tokio::test]
async fn compressed_rebuild_indexes_user_and_assistant_text_after_trash_without_attachment_labels()
{
    exercise_attachment_search_rebuild("zstd").await;
}

async fn exercise_exact_accented_search_after_rebuild(compression: &str) {
    let history = tempfile::tempdir().unwrap();
    let derived = tempfile::tempdir().unwrap();
    let (kernel, ctx) = open(
        history.path(),
        &derived.path().join("before.db"),
        compression,
    )
    .await;
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    let writer = store
        .create(&SessionHeader::new("source".into(), 10), None)
        .await
        .unwrap();
    let visible = "Renée's résumé is ready.";
    let mut image = event(1, "image", "ignored").as_value().clone();
    image["data"]["content"] = json!([{
        "type":"image",
        "attachment":{"attachmentId":"hiddennote","mediaType":"image/png","bytes":1,"width":1,"height":1,"name":"hiddennote.png"}
    }]);
    writer
        .append(
            &[
                event(0, "decoy", "Another person's résumé."),
                Arc::new(SessionEvent::from_value(image)),
                event(2, "visible", visible),
            ],
            None,
        )
        .await
        .unwrap();
    writer.close().await.unwrap();

    let search = ctx.get::<SessionQuery>().unwrap();
    let expected = vec![(2, visible.to_owned())];
    assert_eq!(events(&search, "source", "Renee's resume").await, expected);
    assert!(events(&search, "source", "hiddennote").await.is_empty());
    kernel.shutdown().await;

    let (kernel, ctx) = open(
        history.path(),
        &derived.path().join("after.db"),
        compression,
    )
    .await;
    let search = ctx.get::<SessionQuery>().unwrap();
    assert_eq!(events(&search, "source", "Renee's resume").await, expected);
    assert!(events(&search, "source", "hiddennote").await.is_empty());
    kernel.shutdown().await;
}

#[tokio::test]
async fn plain_rebuild_finds_the_exact_accented_message_with_an_apostrophe() {
    exercise_exact_accented_search_after_rebuild("none").await;
}

#[tokio::test]
async fn compressed_rebuild_finds_the_exact_accented_message_with_an_apostrophe() {
    exercise_exact_accented_search_after_rebuild("zstd").await;
}

async fn exercise_message_position_after_refused_append(compression: &str) {
    let history = tempfile::tempdir().unwrap();
    let derived = tempfile::tempdir().unwrap();
    let id = SessionId::from("message-ordinal");
    let (kernel, ctx) = open(history.path(), &derived.path().join("live.db"), compression).await;
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    let writer = store
        .create(&SessionHeader::new(id.clone(), 10), None)
        .await
        .unwrap();
    let initial = [
        event(0, "earlier", "Early message"),
        event(1, "selected", "Visible lookup phrase"),
    ];
    writer.append(&initial, None).await.unwrap();
    writer.flush(None).await.unwrap();
    let scan = ctx.get::<SessionQuery>().unwrap();
    let hit = events(&scan, id.as_str(), "lookup").await;
    assert_eq!(hit, [(1, "Visible lookup phrase".into())]);

    let valid = event(2, "next", "Next message");
    let invalid = event(4, "skipped", "Impossible lookup match");
    let error = writer
        .append(&[valid.clone(), invalid], None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("append seq mismatch"));
    assert_eq!(events(&scan, id.as_str(), "lookup").await, hit);
    let unchanged = writer.read(Some(hit[0].0), Some(2), None).await.unwrap();
    assert_eq!(unchanged.events.len(), 1);
    assert_eq!(unchanged.events[0].data()["id"], "selected");
    writer.append(&[valid], None).await.unwrap();
    writer.close().await.unwrap();
    kernel.shutdown().await;

    let (kernel, ctx) = open(
        history.path(),
        &derived.path().join("fresh.db"),
        compression,
    )
    .await;
    let scan = ctx.get::<SessionQuery>().unwrap();
    assert_eq!(events(&scan, id.as_str(), "lookup").await, hit);
    let store = ctx.get::<SessionPersistenceService>().unwrap();
    let reader = store.open(&id, SessionAccess::Read, None).await.unwrap();
    let from_hit = reader.read(Some(hit[0].0), Some(2), None).await.unwrap();
    assert_eq!(
        from_hit
            .events
            .iter()
            .map(|event| (event.seq().get(), event.data()["id"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [(1, "selected"), (2, "next")]
    );
    reader.close().await.unwrap();
    kernel.shutdown().await;
}

#[tokio::test]
async fn plain_message_hit_keeps_its_saved_position_after_a_refused_append_and_rebuild() {
    exercise_message_position_after_refused_append("none").await;
}

#[tokio::test]
async fn compressed_message_hit_keeps_its_saved_position_after_a_refused_append_and_rebuild() {
    exercise_message_position_after_refused_append("zstd").await;
}

#[tokio::test]
async fn replacing_the_derived_index_keeps_source_journals_byte_identical_and_writable() {
    use hoh_session_persistence_jsonl::{JsonlCompression, format::log_path};

    for (codec, compression) in [
        ("none", JsonlCompression::None),
        ("zstd", JsonlCompression::Zstd),
    ] {
        let history = tempfile::tempdir().unwrap();
        let derived = tempfile::tempdir().unwrap();
        let index = derived.path().join("search.db");
        let ids = [SessionId::from("first"), SessionId::from("second")];
        let (kernel, ctx) = open(history.path(), &index, codec).await;
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        let mut saved = Vec::new();
        for id in &ids {
            let writer = store
                .create(&SessionHeader::new(id.clone(), 10), None)
                .await
                .unwrap();
            writer
                .append(&[event(0, id.as_str(), "original transcript")], None)
                .await
                .unwrap();
            writer.close().await.unwrap();
            let path = log_path(history.path().to_str().unwrap(), None, id, compression).unwrap();
            let bytes = tokio::fs::read(&path).await.unwrap();
            saved.push((path, bytes));
        }
        let query = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&query, "original").await, ["first", "second"]);
        kernel.shutdown().await;
        tokio::fs::remove_file(&index).await.unwrap();

        let (kernel, ctx) = open(history.path(), &index, codec).await;
        let query = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&query, "original").await, ["first", "second"]);
        for (path, bytes) in &saved {
            assert_eq!(tokio::fs::read(path).await.unwrap(), *bytes);
        }
        let store = ctx.get::<SessionPersistenceService>().unwrap();
        let writer = store
            .open(&ids[0], SessionAccess::Write, None)
            .await
            .unwrap();
        writer
            .append(&[event(1, "later", "continuation after rebuild")], None)
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert_eq!(sessions(&query, "continuation").await, ["first"]);
        kernel.shutdown().await;

        let (kernel, ctx) = open(history.path(), &index, codec).await;
        let query = ctx.get::<SessionQuery>().unwrap();
        assert_eq!(sessions(&query, "original").await, ["first", "second"]);
        assert_eq!(
            events(&query, "first", "continuation").await,
            [(1, "continuation after rebuild".into())]
        );
        assert_eq!(tokio::fs::read(&saved[1].0).await.unwrap(), saved[1].1);
        kernel.shutdown().await;
    }
}
