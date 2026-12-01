//! T3 orchestration-v2/ThreadTitleRegenerationService.test.ts keeps a user title ahead of
//! asynchronous generated titles. Atelier exposes pending, automatic and manual title records
//! through its own RPC, so this matrix checks its complete precedence and persistence contract.
mod support;
use hoh_agent::Agents;
use serde_json::{Value, json};
use support::*;

async fn set(h: &Env, id: &str, kind: &str, title: &str) -> Value {
    h.server
        .handle_request(
            "session/chat-title/set",
            json!({
                "sessionId":id,"chatTitle":{"kind":kind,"title":title}
            }),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn t3_title_precedence_matrix_is_idempotent_and_survives_reopen() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let mut expected = Vec::new();
    for (index, (old_kind, new_kind, applies)) in [
        ("pending", "pending", false),
        ("pending", "automatic", true),
        ("pending", "manual", true),
        ("automatic", "pending", false),
        ("automatic", "automatic", false),
        ("automatic", "manual", true),
        ("manual", "pending", false),
        ("manual", "automatic", false),
        ("manual", "manual", true),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("title-matrix-{index}");
        h.open(&id).await;
        let first = set(&h, &id, old_kind, "Initial title").await;
        assert_eq!(first["applied"], true);
        let retry = set(&h, &id, old_kind, "Initial title").await;
        assert_eq!(retry, first, "identical retry {old_kind}");
        let update = set(&h, &id, new_kind, "New title").await;
        assert_eq!(update["applied"], applies, "{old_kind} -> {new_kind}");
        let (kind, title) = if applies {
            (new_kind, "New title")
        } else {
            (old_kind, "Initial title")
        };
        assert_eq!(update["chatTitle"], json!({"kind":kind,"title":title}));
        if !applies {
            assert_eq!(update["seq"], first["seq"]);
        }
        let events = h
            .server
            .handle_request("session/events", json!({"sessionId":id,"limit":1000}))
            .await
            .unwrap();
        let records = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "plugin:hoh-window/chat-title")
            .count();
        assert_eq!(
            records,
            if applies { 2 } else { 1 },
            "{old_kind} -> {new_kind}"
        );
        expected.push((id, kind, title, update["seq"].clone()));
    }
    h.close().await;
    let cold = Env::persistent(root.path()).await;
    cold.initialize().await;
    let list = cold
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    for (id, kind, title, seq) in expected {
        let row = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!(row["chatTitle"], json!({"kind":kind,"title":title}), "{id}");
        assert_eq!(row["chatTitleSeq"], seq, "{id}");
    }
    assert!(cold.ctx.get::<Agents>().unwrap().list().is_empty());
    cold.close().await;
}

// T3 ThreadTitleRegenerationService.test.ts skips a superseded generation. Both live and cold
// Atelier title commits use the saved sequence to prevent two results from replacing one another.
#[tokio::test]
async fn t3_competing_regenerations_commit_once_for_live_and_cold_sessions() {
    use hoh_sdk_jsonrpc_server::{HohRpcMethodRegistry, HohRpcMethods};
    use std::sync::Arc;
    for cold in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let first = Env::persistent(root.path()).await;
        first.initialize().await;
        first.open("contended").await;
        let initial = set(&first, "contended", "manual", "Human title").await;
        let h = if cold {
            first.close().await;
            let reopened = Env::persistent(root.path()).await;
            reopened.initialize().await;
            reopened
        } else {
            first
        };
        let registry = Arc::new(HohRpcMethodRegistry::default());
        h.ctx.provide::<HohRpcMethods>(registry).await.unwrap();
        let request = |title: &str, id: &str| {
            json!({
                "sessionId":"contended", "chatTitle":{"kind":"manual","title":title},
                "cancellationId":id, "expectedSeq":initial["seq"]
            })
        };
        let (a, b) = tokio::join!(
            h.server.handle_request(
                "session/chat-title/set",
                request("Generated A", "generation-a")
            ),
            h.server.handle_request(
                "session/chat-title/set",
                request("Generated B", "generation-b")
            )
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_ne!(a["applied"], b["applied"], "cold={cold}: {a} {b}");
        assert_eq!(a["chatTitle"], b["chatTitle"]);
        assert_eq!(a["seq"], b["seq"]);
        let events = h
            .server
            .handle_request(
                "session/events",
                json!({"sessionId":"contended","limit":1000}),
            )
            .await
            .unwrap();
        let titles: Vec<_> = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "plugin:hoh-window/chat-title")
            .collect();
        assert_eq!(titles.len(), 2);
        assert_eq!(titles.last().unwrap()["seq"], a["seq"]);
        if cold {
            assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
        }
        h.close().await;
    }
}

// A stale generation must not create the first title after its expected predecessor vanished.
// This complements T3 ThreadTitleRegenerationService.test.ts's superseded marker cases.
#[tokio::test]
async fn t3_regeneration_with_a_nonexistent_predecessor_cannot_create_a_title() {
    use hoh_sdk_jsonrpc_server::{HohRpcMethodRegistry, HohRpcMethods};
    use std::sync::Arc;
    let h = Env::new().await;
    h.ctx
        .provide::<HohRpcMethods>(Arc::new(HohRpcMethodRegistry::default()))
        .await
        .unwrap();
    h.initialize().await;
    h.open("no-title").await;
    let request = |expected: Value, id: &str| {
        let mut params = json!({
            "sessionId":"no-title", "chatTitle":{"kind":"manual","title":"Generated"},
            "cancellationId":id
        });
        if !expected.is_null() {
            params["expectedSeq"] = expected;
        }
        params
    };
    let error = h
        .server
        .handle_request("session/chat-title/set", request(json!(0), "stale"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("title changed"), "{error}");
    let before = h
        .server
        .handle_request(
            "session/events",
            json!({"sessionId":"no-title","limit":1000}),
        )
        .await
        .unwrap();
    assert!(
        !before["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "plugin:hoh-window/chat-title")
    );
    let accepted = h
        .server
        .handle_request("session/chat-title/set", request(Value::Null, "fresh"))
        .await
        .unwrap();
    assert_eq!(accepted["applied"], true);
    assert_eq!(accepted["chatTitle"]["title"], "Generated");
    h.close().await;
}
