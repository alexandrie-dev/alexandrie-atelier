mod support;

use hoh_sdk_jsonrpc_server::command_helpers::BuiltinCommandName;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::{Env, commands::Registry, until};
use tokio::sync::{Notify, Semaphore};

#[tokio::test]
async fn late_query_result_stays_with_its_session_and_command_after_a_peer_finishes() {
    let env = Env::new().await;
    let registry = Registry::mount(&env).await;
    env.initialize().await;
    registry.register("plan", Some(BuiltinCommandName::Plan));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    registry.handler(Arc::new({
        let entered = entered.clone();
        let release = release.clone();
        move |agent, _, _, _| {
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                let (kind, text) = if agent.id().as_str() == "held" {
                    entered.notify_one();
                    release.acquire().await.unwrap().forget();
                    ("error", "first query failed later")
                } else {
                    ("success", "second query completed first")
                };
                Ok(Some(
                    serde_json::from_value(json!({"kind":kind,"text":text})).unwrap(),
                ))
            })
        }
    }));

    let server = env.server.clone();
    let pending = tokio::spawn(async move {
        server
            .handle_request(
                "session/query",
                json!({"sessionId":"held","contentBlocks":[{"type":"text","text":"/plan"}]}),
            )
            .await
    });
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, entered.notified())
        .await
        .unwrap();
    let peer = tokio::time::timeout(limit, env.query("peer", "/plan"))
        .await
        .unwrap()
        .unwrap();
    until(|| env.peer.events("session.query.completed").len() == 1).await;
    let current = env.peer.events("session.query.completed");
    assert_eq!(
        current,
        [json!({
            "sessionId":"peer",
            "commandId":peer["execution"]["commandId"],
            "finishReason":"completed",
            "finalResponse":"second query completed first"
        })]
    );
    assert!(!pending.is_finished());

    release.add_permits(1);
    let held = tokio::time::timeout(limit, pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    until(|| env.peer.events("session.query.completed").len() == 2).await;
    assert_eq!(
        env.peer.events("session.query.completed"),
        [
            current[0].clone(),
            json!({
                "sessionId":"held",
                "commandId":held["execution"]["commandId"],
                "finishReason":"error",
                "finalResponse":"first query failed later"
            })
        ]
    );
    assert_ne!(
        held["execution"]["commandId"],
        peer["execution"]["commandId"]
    );
    env.close().await;
}
