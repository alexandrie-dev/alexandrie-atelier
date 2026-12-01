mod support;

use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use support::{Env, lock};
use tokio::sync::Semaphore;

fn turn_outcomes(env: &Env, session_id: &str) -> Vec<Value> {
    env.agent(session_id)
        .session()
        .snapshot_events(None, None)
        .iter()
        .filter(|event| event.event_type() == "turn/end")
        .map(|event| event.data()["reason"].clone())
        .collect()
}

#[tokio::test]
async fn cancelling_one_live_sdk_session_keeps_peer_pending_until_its_own_release() {
    let env = Env::new().await;
    env.initialize().await;
    let limit = Duration::from_secs(5);
    let stopped = Arc::new(Semaphore::new(0));
    let peer = Arc::new(Semaphore::new(0));
    for (id, gate) in [("stopped", stopped), ("peer", peer.clone())] {
        *lock(&env.model.gate) = Some(gate);
        env.prompt(id, "ordinary active turn").await;
        tokio::time::timeout(limit, env.model.entered.notified())
            .await
            .expect("model must enter its held call");
    }

    assert_eq!(
        env.server
            .handle_request("session/cancel", json!({"sessionId":"stopped"}))
            .await
            .unwrap(),
        json!({})
    );
    tokio::time::timeout(limit, env.wait("stopped"))
        .await
        .expect("SDK cancellation must settle");
    assert_eq!(
        turn_outcomes(&env, "stopped"),
        [json!({"kind":"aborted","reason":{"kind":"user"}})]
    );
    assert!(turn_outcomes(&env, "peer").is_empty());

    peer.add_permits(1);
    tokio::time::timeout(limit, env.wait("peer"))
        .await
        .expect("peer must settle after its own release");
    assert_eq!(turn_outcomes(&env, "peer"), [json!({"kind":"completed"})]);

    env.prompt("stopped", "continue after cancellation").await;
    tokio::time::timeout(limit, env.wait("stopped"))
        .await
        .expect("cancelled session must accept new work");
    assert_eq!(
        turn_outcomes(&env, "stopped"),
        [
            json!({"kind":"aborted","reason":{"kind":"user"}}),
            json!({"kind":"completed"})
        ]
    );
    env.close().await;
}
