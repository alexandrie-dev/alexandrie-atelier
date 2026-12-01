//! T3 orchestration-v2/ThreadLaunchService.test.ts: a rejected initial message must not leave
//! a thread or consume the ability to submit a later valid message. Atelier's query RPC is the
//! comparable synchronous admission boundary.
mod support;
use hoh_agent::Agents;
use serde_json::json;
use support::*;

#[tokio::test]
async fn rejected_initial_queries_create_no_session_and_valid_retry_runs() {
    let h = Env::new().await;
    h.initialize().await;
    let cases = [
        json!({}),
        json!({"sessionId":"", "contentBlocks":[{"type":"text","text":"hello"}]}),
        json!({"sessionId":42, "contentBlocks":[{"type":"text","text":"hello"}]}),
        json!({"sessionId":"admission"}),
        json!({"sessionId":"admission", "contentBlocks":[]}),
        json!({"sessionId":"admission", "contentBlocks":{}}),
        json!({"sessionId":"admission", "contentBlocks":[null]}),
        json!({"sessionId":"admission", "contentBlocks":[{}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":42}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":"text"}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":"text","text":4}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":"text","text":"hello","extra":true}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":"text","text":"  \n\t"}]}),
        json!({"sessionId":"admission", "contentBlocks":[{"type":"text","text":"hello"}],"unexpected":true}),
    ];
    for params in cases {
        assert!(
            h.server
                .handle_request("session/query", params.clone())
                .await
                .is_err(),
            "{params}"
        );
        assert!(h.ctx.get::<Agents>().unwrap().list().is_empty(), "{params}");
        assert!(lock(&h.model.requests).is_empty(), "{params}");
        assert!(h.peer.events("session.event").is_empty(), "{params}");
    }
    let response = h
        .query("admission", "accepted after invalid input")
        .await
        .unwrap();
    assert!(response["messageId"].is_string());
    h.wait("admission").await;
    assert_eq!(lock(&h.model.requests).len(), 1);
    assert_eq!(h.ctx.get::<Agents>().unwrap().list().len(), 1);
    h.close().await;
}

#[tokio::test]
async fn rejected_prompt_choices_do_not_create_a_session_or_block_a_valid_retry() {
    let h = Env::new().await;
    h.initialize().await;
    let content = json!([{"type":"text","text":"valid content"}]);
    let cases = [
        json!({"sessionId":"prompt-admission"}),
        json!({"sessionId":"prompt-admission","contentBlocks":null}),
        json!({"sessionId":"prompt-admission","contentBlocks":[{"type":"text"}]}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"executorModel":""}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"executorModel":"   "}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"executorModel":42}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"executorModel":"x".repeat(513)}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"interactionMode":"invalid"}),
        json!({"sessionId":"prompt-admission","contentBlocks":content,"kimiStopGeneration":{"source":"window","generation":1}}),
    ];
    for params in cases {
        assert!(
            h.server
                .handle_request("session/prompt", params.clone())
                .await
                .is_err(),
            "{params}"
        );
        assert!(h.ctx.get::<Agents>().unwrap().list().is_empty(), "{params}");
        assert!(lock(&h.model.requests).is_empty(), "{params}");
        assert!(h.peer.events("session.event").is_empty(), "{params}");
    }
    let response = h
        .prompt("prompt-admission", "accepted after invalid choices")
        .await;
    assert!(response["messageId"].is_string());
    h.wait("prompt-admission").await;
    assert_eq!(lock(&h.model.requests).len(), 1);
    h.close().await;
}
