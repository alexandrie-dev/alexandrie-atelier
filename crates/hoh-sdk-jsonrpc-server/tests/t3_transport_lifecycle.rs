//! T3 packages/effect-codex-app-server/src/client.test.ts keeps dispatching after a malformed
//! notification. Atelier's stdio server ignores undecodable lines and correlates host responses.
use hoh_kernel::Kernel;
use hoh_sdk_jsonrpc_server::transport::{JsonRpcLineTransport, JsonRpcTransportPeer};
use hoh_timeout::AbortController;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn line(reader: &mut BufReader<tokio::io::DuplexStream>) -> Value {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}
async fn send(writer: &mut tokio::io::DuplexStream, value: Value) {
    writer
        .write_all(format!("{value}\n").as_bytes())
        .await
        .unwrap();
    writer.flush().await.unwrap();
}

#[tokio::test]
async fn malformed_lines_and_out_of_order_responses_preserve_request_correlation() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (mut client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport =
        JsonRpcLineTransport::start(&ctx, BufReader::new(server_input), server_output).unwrap();
    let mut output = BufReader::new(client_output);
    let first = tokio::spawn({
        let transport = transport.clone();
        async move {
            transport
                .request("first", json!({"sessionId":"one"}), None)
                .await
        }
    });
    let second = tokio::spawn({
        let transport = transport.clone();
        async move {
            transport
                .request("second", json!({"sessionId":"two"}), None)
                .await
        }
    });
    let a = line(&mut output).await;
    let b = line(&mut output).await;
    let (first_id, second_id) = if a["method"] == "first" {
        (a["id"].clone(), b["id"].clone())
    } else {
        (b["id"].clone(), a["id"].clone())
    };
    assert_ne!(first_id, second_id);
    client_input
        .write_all(b"not json\n{\"jsonrpc\":\"2.0\",\"method\":42}\n")
        .await
        .unwrap();
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":"unrelated","result":{"wrong":true}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":second_id,"result":{"owner":"two"}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":first_id,"result":{"owner":"one"}}),
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), first)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        json!({"owner":"one"})
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), second)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        json!({"owner":"two"})
    );
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn cancelled_request_ignores_its_late_reply_and_keeps_other_request_live() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (mut client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport =
        JsonRpcLineTransport::start(&ctx, BufReader::new(server_input), server_output).unwrap();
    let mut output = BufReader::new(client_output);
    let abort = AbortController::new();
    let signal = abort.signal();
    let cancelled = tokio::spawn({
        let transport = transport.clone();
        async move {
            transport
                .request("cancelled", json!({}), Some(signal))
                .await
        }
    });
    let pending = tokio::spawn({
        let transport = transport.clone();
        async move { transport.request("pending", json!({}), None).await }
    });
    let a = line(&mut output).await;
    let b = line(&mut output).await;
    let (cancelled_id, pending_id) = if a["method"] == "cancelled" {
        (a["id"].clone(), b["id"].clone())
    } else {
        (b["id"].clone(), a["id"].clone())
    };
    abort.abort();
    assert!(
        tokio::time::timeout(Duration::from_secs(3), cancelled)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":cancelled_id,"result":{"wrong":true}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":pending_id,"result":{"owner":"pending"}}),
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        json!({"owner":"pending"})
    );
    transport.close();
    kernel.shutdown().await;
}

// T3 effect-codex-app-server/src/client.test.ts handles requests and notifications on the same
// channel. A delayed request must not block unrelated replies or notifications on Atelier stdio.
#[tokio::test]
async fn delayed_inbound_request_does_not_block_other_requests_or_notifications() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (mut client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport =
        JsonRpcLineTransport::start(&ctx, BufReader::new(server_input), server_output).unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (e, g) = (entered.clone(), gate.clone());
    transport.on_request(Arc::new(move |method, params| {
        let (e, g) = (e.clone(), g.clone());
        Box::pin(async move {
            match method.as_str() {
                "slow" => {
                    e.notify_one();
                    g.acquire().await.unwrap().forget();
                    Ok(json!({"value":params["value"]}))
                }
                "fast" => Ok(json!({"value":params["value"]})),
                _ => Err("handler refused".into()),
            }
        })
    }));
    let (notify, mut received) = tokio::sync::mpsc::unbounded_channel();
    transport.on_notification(Arc::new(move |method, params| {
        let _ = notify.send((method, params));
    }));
    let mut output = BufReader::new(client_output);
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":"slow-id","method":"slow","params":{"value":"one"}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":2,"method":"fast","params":{"value":"two"}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":3,"method":"fail","params":{}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","method":"notice","params":{"session":"two"}}),
    )
    .await;
    let a = line(&mut output).await;
    let b = line(&mut output).await;
    let responses = [a, b];
    let fast = responses.iter().find(|frame| frame["id"] == 2).unwrap();
    let failed = responses.iter().find(|frame| frame["id"] == 3).unwrap();
    assert_eq!(fast["result"], json!({"value":"two"}));
    assert_eq!(failed["error"]["code"], -32603);
    assert_eq!(failed["error"]["message"], "handler refused");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap(),
        ("notice".into(), json!({"session":"two"}))
    );
    gate.add_permits(1);
    let slow = line(&mut output).await;
    assert_eq!(slow["id"], "slow-id");
    assert_eq!(slow["result"], json!({"value":"one"}));
    transport.close();
    kernel.shutdown().await;
}

// T3 apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts fails pending work when the
// native connection ends. The SDK's host-facing stdio bridge must likewise release all waiters.
#[tokio::test]
async fn input_disconnect_releases_all_pending_requests_and_rejects_later_work() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport =
        JsonRpcLineTransport::start(&ctx, BufReader::new(server_input), server_output).unwrap();
    let mut output = BufReader::new(client_output);
    let mut requests = Vec::new();
    for id in 0..3 {
        let peer = transport.clone();
        requests.push(tokio::spawn(async move {
            peer.request("pending", json!({"index":id}), None).await
        }));
    }
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(line(&mut output).await["id"].clone());
    }
    ids.sort_by_key(Value::to_string);
    ids.dedup();
    assert_eq!(ids.len(), 3);
    drop(client_input);
    for request in requests {
        let error = tokio::time::timeout(Duration::from_secs(3), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("closed"), "{error}");
    }
    let error = tokio::time::timeout(
        Duration::from_secs(3),
        transport.request("after-close", json!({}), None),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.to_string().contains("closed"), "{error}");
    transport.close();
    kernel.shutdown().await;
}
