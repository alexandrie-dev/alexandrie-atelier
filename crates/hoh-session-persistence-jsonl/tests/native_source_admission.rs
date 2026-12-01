mod common;
use common::*;
use hoh_session_persistence::{
    SessionAccess, SessionPersistence, SessionPersistenceCorruptionError,
};
use hoh_session_persistence_jsonl::JsonlCompression;
use serde_json::{Value, json};
async fn run(source: Value, kind: &str, ignorable: bool, valid: bool) {
    for compression in [JsonlCompression::None, JsonlCompression::Zstd] {
        for access in [SessionAccess::Read, SessionAccess::Write] {
            let f = Fixture::new(compression).await;
            let mut row = event(
                kind,
                0,
                json!({"target":"next-turn","start":0,"inserted":[{"id":"input","role":"user","source":source,"content":[{"type":"text","text":"queued"}]}]}),
            );
            if ignorable {
                row["ignorable"] = true.into();
            }
            let (path, bytes) = f
                .store(&meta("native-source"), std::slice::from_ref(&row))
                .await;
            if valid {
                let h = f
                    .backend
                    .open(&"native-source".into(), access, None)
                    .await
                    .unwrap();
                assert_eq!(read(h.as_ref()).await, vec![row.clone()]);
                h.close().await.unwrap();
            } else {
                let e = fail(
                    f.backend.open(&"native-source".into(), access, None).await,
                    "producer-owned source kind",
                );
                assert!(has_class::<SessionPersistenceCorruptionError>(e.as_ref()));
            }
            assert_eq!(tokio::fs::read(&path).await.unwrap(), bytes);
            let mut names = tokio::fs::read_dir(std::path::Path::new(&path).parent().unwrap())
                .await
                .unwrap();
            let mut count = 0;
            while let Some(entry) = names.next_entry().await.unwrap() {
                if entry.file_name() != "session.lock" {
                    count += 1;
                }
            }
            assert_eq!(count, 1);
            f.finish().await;
        }
    }
}
#[tokio::test]
async fn refuses_malformed_queued_source_null() {
    run(Value::Null, "agent/inbox/spliced", false, false).await;
}
#[tokio::test]
async fn refuses_malformed_queued_source_object() {
    run(json!({}), "agent/inbox/spliced", false, false).await;
}
#[tokio::test]
async fn refuses_malformed_queued_source_array() {
    run(json!([]), "agent/inbox/spliced", false, false).await;
}
#[tokio::test]
async fn refuses_malformed_queued_source_empty_kind() {
    run(json!({"kind":""}), "agent/inbox/spliced", false, false).await;
}
#[tokio::test]
async fn refuses_malformed_queued_source_numeric_kind() {
    run(json!({"kind":1}), "agent/inbox/spliced", false, false).await;
}
#[tokio::test]
async fn still_validates_known_queued_events_marked_ignorable() {
    run(json!({}), "agent/inbox/spliced", true, false).await;
}
#[tokio::test]
async fn preserves_external_attribution_and_own_json_metadata_without_a_producer_installed() {
    run(hoh_util_values::js_json_parse("{\"kind\":\"external-producer\",\"__proto__\":{\"retain\":true},\"metadata\":{\"count\":1}}").unwrap(),"agent/inbox/spliced",false,true).await;
}
#[tokio::test]
async fn leaves_unknown_ignorable_queued_payloads_opaque() {
    run(Value::Null, "external/inbox", true, true).await;
}

async fn exercise_failed_queue_batch(compression: JsonlCompression) {
    let f = Fixture::new(compression).await;
    let prefix = log();
    let (path, durable_before) = f.store(&meta("queue-batch"), &prefix).await;
    let (sibling_path, sibling_bytes) = f.store(&meta("queue-sibling"), &prefix).await;
    let id = "queue-batch".into();
    let writer = f
        .backend
        .open(&id, SessionAccess::Write, None)
        .await
        .unwrap();
    let item = |seq, id| {
        event(
            "agent/inbox/spliced",
            seq,
            json!({
                "target":"next-turn","start":0,"inserted":[
                    {"id":id,"role":"user","source":{"kind":"user"},"content":[{"type":"text","text":id}]}
                ]
            }),
        )
    };
    let next = prefix.len() as u64;
    let valid = item(next, "valid queued input");
    let gapped = item(next + 2, "wrong journal sequence");
    fail(
        writer.append(&arcs(&[valid.clone(), gapped]), None).await,
        "append seq mismatch",
    );
    assert_eq!(read(writer.as_ref()).await, prefix);
    assert_eq!(tokio::fs::read(&path).await.unwrap(), durable_before);
    writer
        .append(&arcs(std::slice::from_ref(&valid)), None)
        .await
        .unwrap();
    writer.flush(None).await.unwrap();
    writer.close().await.unwrap();

    let readback = f
        .backend
        .open(&id, SessionAccess::Read, None)
        .await
        .unwrap();
    assert_eq!(
        read(readback.as_ref()).await,
        [prefix, vec![valid]].concat()
    );
    assert_eq!(tokio::fs::read(&sibling_path).await.unwrap(), sibling_bytes);
    readback.close().await.unwrap();
    f.finish().await;
}

#[tokio::test]
async fn rejected_plain_queue_batch_leaves_the_writer_at_the_same_durable_boundary() {
    exercise_failed_queue_batch(JsonlCompression::None).await;
}

#[tokio::test]
async fn rejected_compressed_queue_batch_leaves_the_writer_at_the_same_durable_boundary() {
    exercise_failed_queue_batch(JsonlCompression::Zstd).await;
}
