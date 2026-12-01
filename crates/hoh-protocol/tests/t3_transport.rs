//! T3 `apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts` exercises
//! concurrent requests, cancellation and closed connections. Atelier's
//! newline transport exposes framing and correlation independently of the
//! async host, so these exercise those public boundaries directly.
use std::io::{BufReader, Cursor, ErrorKind, Write};

use hoh_protocol::{
    framing::JsonRpcId,
    transport::{FrameReader, FrameWriter, Incoming, PendingRequests, classify},
};
use serde_json::json;

fn id(value: &str) -> JsonRpcId {
    JsonRpcId::String(value.into())
}
fn response(value: serde_json::Value) -> Incoming {
    classify(value).unwrap()
}

#[test]
fn out_of_order_replies_are_delivered_to_the_matching_request_once() {
    let mut pending = PendingRequests::default();
    for (id, method) in [("a", "initialize"), ("b", "read"), ("c", "list")] {
        pending.register(&self::id(id), method).unwrap();
    }
    for (id, method) in [("c", "list"), ("a", "initialize"), ("b", "read")] {
        let frame = response(json!({"id":id,"result":{"for":id}}));
        let (actual, result) = pending.receive(frame.clone()).unwrap();
        assert_eq!(actual, method);
        assert_eq!(result.unwrap(), json!({"for":id}));
        assert!(pending.receive(frame).is_none());
    }
}

#[test]
fn abandoning_one_request_does_not_consume_or_close_its_siblings() {
    let mut pending = PendingRequests::default();
    pending.register(&id("cancel"), "prompt").unwrap();
    pending.register(&id("live"), "read").unwrap();
    pending.abandon(&id("cancel"));
    assert!(
        pending
            .receive(response(json!({"id":"cancel","result":"late"})))
            .is_none()
    );
    let (method, result) = pending
        .receive(response(json!({"id":"live","result":"ok"})))
        .unwrap();
    assert_eq!(method, "read");
    assert_eq!(result.unwrap(), json!("ok"));
    pending.register(&id("next"), "next").unwrap();
}

#[test]
fn duplicate_registration_keeps_original_method_and_other_pending_requests() {
    let mut pending = PendingRequests::default();
    pending.register(&id("same"), "first").unwrap();
    pending.register(&id("other"), "other").unwrap();
    assert!(pending.register(&id("same"), "replacement").is_err());
    assert_eq!(
        pending
            .receive(response(json!({"id":"same","result":1})))
            .unwrap()
            .0,
        "first"
    );
    assert_eq!(
        pending
            .receive(response(json!({"id":"other","result":2})))
            .unwrap()
            .0,
        "other"
    );
}

#[test]
fn string_and_numeric_request_ids_are_distinct_even_with_same_spelling() {
    let mut pending = PendingRequests::default();
    pending.register(&id("7"), "string").unwrap();
    pending
        .register(&JsonRpcId::Number(7.into()), "number")
        .unwrap();
    assert_eq!(
        pending
            .receive(response(json!({"id":7,"result":true})))
            .unwrap()
            .0,
        "number"
    );
    assert_eq!(
        pending
            .receive(response(json!({"id":"7","result":true})))
            .unwrap()
            .0,
        "string"
    );
}

#[test]
fn closing_one_connection_drains_its_requests_without_touching_another() {
    let mut first = PendingRequests::default();
    let mut second = PendingRequests::default();
    first.register(&id("1"), "first-a").unwrap();
    first.register(&id("2"), "first-b").unwrap();
    second.register(&id("1"), "second-a").unwrap();
    let mut closed = first.close("connection closed");
    closed.sort();
    assert_eq!(closed, ["first-a", "first-b"]);
    assert_eq!(
        first.register(&id("3"), "later").unwrap_err(),
        "connection closed"
    );
    assert!(
        first
            .receive(response(json!({"id":"1","result":"late"})))
            .is_none()
    );
    assert_eq!(
        second
            .receive(response(json!({"id":"1","result":"live"})))
            .unwrap()
            .1
            .unwrap(),
        json!("live")
    );
}

#[test]
fn notifications_and_provider_errors_preserve_pending_correlations_and_error_data() {
    let mut pending = PendingRequests::default();
    pending.register(&id("1"), "read").unwrap();
    let notification = response(json!({"method":"progress","params":{"value":2}}));
    assert!(pending.receive(notification).is_none());
    let (method, result) = pending
        .receive(response(
            json!({"id":"1","error":{"code":-32001,"message":"unavailable","data":{"retry":true}}}),
        ))
        .unwrap();
    let error = result.unwrap_err();
    assert_eq!(method, "read");
    assert_eq!(error.code, Some(-32001));
    assert_eq!(error.message, "unavailable");
    assert_eq!(error.data, Some(json!({"retry":true})));
}

// T3 `packages/client-runtime/src/rpc/session.test.ts` checks that unrelated
// inbound frames do not stop the reader. Here stdio explicitly skips malformed
// lines; this is not the ACP runtime's fatal malformed-frame policy.
#[test]
fn fragmented_input_skips_invalid_lines_and_preserves_later_frame_order() {
    let input = b"not json\n[]\n{\"method\":\"notice\",\"params\":{\"text\":\"\xd1\x8f\"}}\n{\"id\":42,\"result\":{\"ok\":true}}\n{\"method\":\"unfinished\"}";
    for capacity in [1, 2, 7, 64] {
        let mut reader = FrameReader::new(BufReader::with_capacity(capacity, Cursor::new(input)));
        assert!(
            matches!(reader.read().unwrap(), Some(Incoming::Notification { method, params }) if method == "notice" && params == json!({"text":"я"}))
        );
        assert!(
            matches!(reader.read().unwrap(), Some(Incoming::Response { result, .. }) if result == json!({"ok":true}))
        );
        assert_eq!(reader.read().unwrap(), None);
    }
}

#[test]
fn oversized_frame_is_drained_before_the_next_response_for_every_buffer_size() {
    let payload = format!(
        "{{\"method\":\"{}\"}}\n{{\"id\":1,\"result\":true}}\n",
        "x".repeat(128)
    );
    for capacity in [1, 3, 32, 256] {
        let mut reader = FrameReader::with_line_limit(
            BufReader::with_capacity(capacity, Cursor::new(&payload)),
            Some(32),
        );
        assert_eq!(reader.read().unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(
            matches!(reader.read().unwrap(), Some(Incoming::Response { result, .. }) if result == json!(true))
        );
        assert_eq!(reader.read().unwrap(), None);
    }
}

#[test]
fn writer_preserves_each_frame_boundary_and_flushes_each_message() {
    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        flushes: usize,
    }
    impl Write for Output {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.bytes.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }
    let mut writer = FrameWriter::new(Output::default());
    writer
        .write(&json!({"method":"progress","params":{"text":"line\nnext"}}))
        .unwrap();
    writer.write(&json!({"id":1,"result":true})).unwrap();
    let output = writer.into_inner();
    assert_eq!(output.flushes, 2);
    let mut reader = FrameReader::new(Cursor::new(output.bytes));
    assert!(
        matches!(reader.read().unwrap(), Some(Incoming::Notification { params, .. }) if params["text"] == "line\nnext")
    );
    assert!(
        matches!(reader.read().unwrap(), Some(Incoming::Response { result, .. }) if result == json!(true))
    );
    assert_eq!(reader.read().unwrap(), None);
}
