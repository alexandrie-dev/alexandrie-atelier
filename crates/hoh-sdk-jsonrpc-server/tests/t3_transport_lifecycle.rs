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

fn open_stdio(
    ctx: &hoh_kernel::Context,
) -> (
    JsonRpcLineTransport,
    tokio::io::DuplexStream,
    BufReader<tokio::io::DuplexStream>,
) {
    let (client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport =
        JsonRpcLineTransport::start(ctx, BufReader::new(server_input), server_output).unwrap();
    (transport, client_input, BufReader::new(client_output))
}

#[tokio::test]
async fn prepared_transport_delivers_prefilled_notifications_only_after_handlers_are_installed() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (mut client_input, server_input) = tokio::io::duplex(8192);
    let (server_output, client_output) = tokio::io::duplex(8192);
    let transport = JsonRpcLineTransport::prepare(&ctx, server_output).unwrap();

    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","method":"ready","params":{"profile":"synthetic"}}),
    )
    .await;
    send(
        &mut client_input,
        json!({"jsonrpc":"2.0","id":1,"method":"first","params":{"expected":true}}),
    )
    .await;
    let (notice, mut received) = tokio::sync::mpsc::unbounded_channel();
    transport.on_notification(Arc::new(move |method, params| {
        notice.send((method, params)).unwrap();
    }));
    transport.on_request(Arc::new(|method, params| {
        Box::pin(async move { Ok(json!({"method":method,"params":params})) })
    }));
    transport
        .start_reader(&ctx, BufReader::new(server_input))
        .unwrap();

    let mut output = BufReader::new(client_output);
    let reply = line(&mut output).await;
    assert_eq!(reply["id"], 1);
    assert_eq!(
        reply["result"],
        json!({"method":"first","params":{"expected":true}})
    );
    assert_eq!(
        received.try_recv().unwrap(),
        ("ready".into(), json!({"profile":"synthetic"}))
    );
    assert!(received.try_recv().is_err());
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn persistent_stdio_dispatch_preserves_utf8_split_across_reads_and_stops_cleanly_at_eof() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (transport, mut input, mut output) = open_stdio(&ctx);
    transport.on_request(Arc::new(|_, params| Box::pin(async move { Ok(params) })));
    let content = "  cue: Résumé_日本語_☃  ";
    let frame = json!({"jsonrpc":"2.0","id":"one","method":"echo","params":{"text":content}});
    for byte in frame.to_string().bytes() {
        input.write_all(&[byte]).await.unwrap();
        tokio::task::yield_now().await;
    }
    input.write_all(b"\r\n").await.unwrap();
    let first = line(&mut output).await;
    assert_eq!(first["result"], json!({"text":content}));
    send(
        &mut input,
        json!({"jsonrpc":"2.0","id":2,"method":"echo","params":{"text":""}}),
    )
    .await;
    let second = line(&mut output).await;
    assert_eq!(second["id"], 2);
    assert_eq!(second["result"], json!({"text":""}));
    let pending = transport.request("during-eof", json!({}), None);
    assert_eq!(line(&mut output).await["method"], "during-eof");
    drop(input);
    let error = tokio::time::timeout(Duration::from_secs(3), pending)
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("JSON-RPC input closed"));
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn fragmented_jsonl_dispatches_each_complete_notice_before_cleanly_rejecting_eof() {
    use std::sync::Arc;

    let kernel = Kernel::start();
    let ctx = kernel.root();
    for chunk_size in [1, 7, 1024] {
        let (transport, mut input, mut output) = open_stdio(&ctx);
        let (sent, mut notices) = tokio::sync::mpsc::unbounded_channel();
        transport.on_notification(Arc::new(move |method, params| {
            sent.send((method, params)).unwrap();
        }));
        let pending = transport.request("waiting-for-peer", json!({}), None);
        assert_eq!(line(&mut output).await["method"], "waiting-for-peer");
        let long = format!("{}最終🙂", " ".repeat(1007));
        let first = json!({"jsonrpc":"2.0","method":"first","params":{"text":"hé🙂"}});
        let second = json!({"jsonrpc":"2.0","method":"second","params":{"text":long}});
        let trailing = json!({"jsonrpc":"2.0","method":"unterminated","params":{"hidden":true}});
        let frames = format!("\n \t\r\n{first}\r\n\n{second}\n{trailing}");
        for bytes in frames.as_bytes().chunks(chunk_size) {
            input.write_all(bytes).await.unwrap();
            tokio::task::yield_now().await;
        }
        drop(input);

        let error = tokio::time::timeout(Duration::from_secs(3), pending)
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("JSON-RPC input closed"));
        let mut delivered = Vec::new();
        while let Ok(notice) = notices.try_recv() {
            delivered.push(notice);
        }
        assert_eq!(
            delivered,
            [
                ("first".into(), json!({"text":"hé🙂"})),
                ("second".into(), json!({"text":long})),
            ],
            "notification order changed with {chunk_size}-byte input chunks",
        );
        transport.close();
    }
    kernel.shutdown().await;
}

#[tokio::test]
async fn a_preaborted_host_call_never_reaches_stdio_or_poisons_later_dispatch() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (transport, mut input, mut output) = open_stdio(&ctx);
    let abort = AbortController::new();
    abort.abort_with("synthetic caller cancelled");
    let abandoned = transport
        .request("abandoned", json!({}), Some(abort.signal()))
        .await
        .unwrap_err();
    assert!(abandoned.to_string().contains("synthetic caller cancelled"));
    let live = transport.request("present", json!({"active":true}), None);
    let frame = line(&mut output).await;
    assert_eq!(frame["method"], "present");
    send(
        &mut input,
        json!({"jsonrpc":"2.0","id":frame["id"],"result":{"accepted":true}}),
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), live)
            .await
            .unwrap()
            .unwrap(),
        json!({"accepted":true})
    );
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn one_remote_failure_does_not_consume_a_live_sibling_or_close_stdio() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (transport, mut input, mut output) = open_stdio(&ctx);
    let first = transport.request("fails", json!({}), None);
    let later = transport.request("later", json!({}), None);
    let failed = line(&mut output).await;
    let sibling = line(&mut output).await;
    assert_eq!(failed["method"], "fails");
    assert_eq!(sibling["method"], "later");
    send(
        &mut input,
        json!({"jsonrpc":"2.0","id":failed["id"],"error":{"code":-32000,"message":"synthetic backend failure"}}),
    )
    .await;
    let failure = tokio::time::timeout(Duration::from_secs(3), first)
        .await
        .unwrap()
        .unwrap_err();
    assert!(failure.to_string().contains("synthetic backend failure"));

    let retry = transport.request("retry", json!({}), None);
    let fresh = line(&mut output).await;
    assert_eq!(fresh["method"], "retry");
    send(
        &mut input,
        json!({"jsonrpc":"2.0","id":fresh["id"],"result":{"accepted":"new"}}),
    )
    .await;
    send(
        &mut input,
        json!({"jsonrpc":"2.0","id":sibling["id"],"result":{"accepted":"already sent"}}),
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), retry)
            .await
            .unwrap()
            .unwrap(),
        json!({"accepted":"new"})
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), later)
            .await
            .unwrap()
            .unwrap(),
        json!({"accepted":"already sent"})
    );
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn identical_request_ids_on_separate_transports_cannot_cross_connect_replies() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (mut client_a, input_a) = tokio::io::duplex(8192);
    let (output_a, receive_a) = tokio::io::duplex(8192);
    let (mut client_b, input_b) = tokio::io::duplex(8192);
    let (output_b, receive_b) = tokio::io::duplex(8192);
    let a = JsonRpcLineTransport::start(&ctx, BufReader::new(input_a), output_a).unwrap();
    let b = JsonRpcLineTransport::start(&ctx, BufReader::new(input_b), output_b).unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (e, r) = (entered.clone(), release.clone());
    a.on_request(Arc::new(move |_, params| {
        let (e, r) = (e.clone(), r.clone());
        Box::pin(async move {
            e.notify_one();
            r.acquire().await.unwrap().forget();
            Ok(params)
        })
    }));
    b.on_request(Arc::new(|_, params| Box::pin(async move { Ok(params) })));
    let (mut a_output, mut b_output) = (BufReader::new(receive_a), BufReader::new(receive_b));
    send(
        &mut client_a,
        json!({"jsonrpc":"2.0","id":0,"method":"echo","params":{"owner":"held"}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    send(
        &mut client_b,
        json!({"jsonrpc":"2.0","id":0,"method":"echo","params":{"owner":"independent"}}),
    )
    .await;
    assert_eq!(
        line(&mut b_output).await,
        json!({"jsonrpc":"2.0","id":0,"result":{"owner":"independent"}})
    );
    release.add_permits(1);
    assert_eq!(
        line(&mut a_output).await,
        json!({"jsonrpc":"2.0","id":0,"result":{"owner":"held"}})
    );
    a.close();
    send(
        &mut client_b,
        json!({"jsonrpc":"2.0","id":0,"method":"echo","params":{"owner":"after-close"}}),
    )
    .await;
    assert_eq!(
        line(&mut b_output).await,
        json!({"jsonrpc":"2.0","id":0,"result":{"owner":"after-close"}})
    );
    b.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn split_crlf_terminates_each_native_json_rpc_record_once() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (transport, mut input, mut output) = open_stdio(&ctx);
    let (noticed, mut notices) = tokio::sync::mpsc::unbounded_channel();
    transport.on_notification(Arc::new(move |method, params| {
        noticed.send((method, params)).unwrap();
    }));
    transport.on_request(Arc::new(|_, params| Box::pin(async move { Ok(params) })));
    for (identifier, text) in [(0, "résumé"), (1, "second")] {
        let notice = json!({"jsonrpc":"2.0","method":"notice","params":{"text":text}});
        input
            .write_all(format!("{notice}\r").as_bytes())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let request =
            json!({"jsonrpc":"2.0","method":"echo","id":identifier,"params":{"text":text}});
        input
            .write_all(format!("\n{request}\r").as_bytes())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        input.write_all(b"\n").await.unwrap();
        assert_eq!(
            line(&mut output).await,
            json!({"jsonrpc":"2.0","id":identifier,"result":{"text":text}})
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), notices.recv())
                .await
                .unwrap()
                .unwrap(),
            ("notice".into(), json!({"text":text}))
        );
        assert!(notices.try_recv().is_err());
    }
    transport.close();
    kernel.shutdown().await;
}

#[tokio::test]
async fn eof_with_truncated_input_releases_its_pending_call_and_leaves_another_transport_live() {
    use std::sync::Arc;
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let (a, mut a_input, mut a_output) = open_stdio(&ctx);
    let (b, mut b_input, mut b_output) = open_stdio(&ctx);
    let unexpected = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = unexpected.clone();
    a.on_request(Arc::new(move |_, _| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok(json!(null)) })
    }));
    b.on_request(Arc::new(|_, params| Box::pin(async move { Ok(params) })));
    let pending = a.request("held", json!({}), None);
    assert_eq!(line(&mut a_output).await["method"], "held");
    a_input
        .write_all(br#"{"jsonrpc":"2.0","method":"partial","id":"#)
        .await
        .unwrap();
    drop(a_input);
    let error = tokio::time::timeout(Duration::from_secs(3), pending)
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("JSON-RPC input closed"));
    assert_eq!(unexpected.load(std::sync::atomic::Ordering::SeqCst), 0);
    send(
        &mut b_input,
        json!({"jsonrpc":"2.0","id":0,"method":"echo","params":{"peer":"still live"}}),
    )
    .await;
    assert_eq!(
        line(&mut b_output).await,
        json!({"jsonrpc":"2.0","id":0,"result":{"peer":"still live"}})
    );
    a.close();
    b.close();
    kernel.shutdown().await;
}
