//! T3 orchestration-v2/SteeringCompletion.integration.test.ts preserves queued user work while
//! a turn is running. Atelier's prompt RPC queues next-turn input rather than T3's native steer.
mod support;
use serde_json::json;
use std::sync::Arc;
use support::*;

#[tokio::test]
async fn t3_queued_prompts_are_recorded_once_in_order_and_isolated_across_reopen() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *lock(&h.model.gate) = Some(gate.clone());
    let first = h.prompt("queued", "first message").await;
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        h.model.entered.notified(),
    )
    .await
    .unwrap();
    let second = h.prompt("queued", "second message").await;
    let third = h.prompt("queued", "third message").await;
    let independent = h.prompt("other", "other message").await;
    tokio::time::timeout(std::time::Duration::from_secs(3), h.wait("other"))
        .await
        .expect("unrelated session blocked");
    assert!(independent["messageId"].is_string());
    let ids = [
        first["messageId"].clone(),
        second["messageId"].clone(),
        third["messageId"].clone(),
    ];
    assert!(ids.iter().all(|id| id.is_string()));
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_ne!(ids[0], ids[2]);
    gate.add_permits(1);
    tokio::time::timeout(std::time::Duration::from_secs(5), h.wait("queued"))
        .await
        .unwrap();
    let page = h
        .server
        .handle_request("session/events", json!({"sessionId":"queued","limit":1000}))
        .await
        .unwrap();
    let user: Vec<_> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "user/message" && e["data"]["source"]["kind"] == "user")
        .collect();
    assert_eq!(user.len(), 3);
    for (index, text) in ["first message", "second message", "third message"]
        .iter()
        .enumerate()
    {
        assert_eq!(user[index]["data"]["id"], ids[index]);
        assert_eq!(user[index]["data"]["content"][0]["text"], *text);
    }
    assert!(!page.to_string().contains("other message"));
    h.close().await;
    let cold = Env::persistent(root.path()).await;
    cold.initialize().await;
    let restored = cold
        .server
        .handle_request("session/events", json!({"sessionId":"queued","limit":1000}))
        .await
        .unwrap();
    assert!(
        restored["events"]
            .as_array()
            .unwrap()
            .starts_with(page["events"].as_array().unwrap())
    );
    assert!(!restored.to_string().contains("other message"));
    assert!(lock(&cold.model.requests).is_empty());
    cold.close().await;
}
