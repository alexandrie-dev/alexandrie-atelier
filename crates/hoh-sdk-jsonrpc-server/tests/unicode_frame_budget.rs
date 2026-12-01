use hoh_kernel::Kernel;
use hoh_sdk_jsonrpc_server::transport::{
    JsonRpcLineTransport, JsonRpcTransportPeer, OUTPUT_QUEUE_MAX_BYTES,
};
use serde_json::json;

#[tokio::test]
async fn native_output_budget_counts_utf8_bytes_and_keeps_other_transports_writable() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let ascii = JsonRpcLineTransport::prepare(&ctx, tokio::io::sink()).unwrap();
    let unicode = JsonRpcLineTransport::prepare(&ctx, tokio::io::sink()).unwrap();
    let count = OUTPUT_QUEUE_MAX_BYTES / 2;

    ascii
        .notify("fixture", Some(json!({"text":"x".repeat(count)})))
        .unwrap();
    ascii.flush().await.unwrap();

    let error = unicode
        .notify("fixture", Some(json!({"text":"🪴".repeat(count)})))
        .unwrap_err();
    assert!(error.to_string().contains("output queue overflow"));
    assert!(unicode.flush().await.is_err());

    ascii
        .notify("fixture", Some(json!({"text":"small followup"})))
        .unwrap();
    ascii.flush().await.unwrap();
    ascii.close();
    unicode.close();
    kernel.shutdown().await;
}
