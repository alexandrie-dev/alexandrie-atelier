use hoh_kernel::Kernel;
use hoh_launch_environment::{
    LaunchEnvironment, LaunchEnvironmentLayerInput, LaunchEnvironmentSource,
    create_launch_environment_snapshot,
};
use hoh_llm::{Llm, LlmCallConfig, LlmPlugin, ResolvedRetryPolicy};
use hoh_llm_deepseek_api_key::DeepSeekApiKey;
use indexmap::IndexMap;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, mpsc},
};

async fn host(key: Option<&str>) -> (Kernel, hoh_kernel::Context) {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let values = key
        .map(|key| IndexMap::from_iter([("DEEPSEEK_API_KEY".into(), key.into())]))
        .unwrap_or_default();
    ctx.provide::<LaunchEnvironment>(Arc::new(create_launch_environment_snapshot(&[
        LaunchEnvironmentLayerInput {
            source: LaunchEnvironmentSource::Process,
            path: None,
            values,
        },
    ])))
    .await
    .unwrap();
    let llm = ctx.plugin::<LlmPlugin>(json!({})).unwrap();
    llm.settled().await.unwrap();
    (kernel, ctx)
}

#[tokio::test]
async fn reports_missing_key_instead_of_an_empty_model_catalog() {
    for key in [None, Some("")] {
        for config in [json!({}), json!({"models":[{"id":"configured-model"}]})] {
            let (kernel, ctx) = host(key).await;
            let plugin = ctx.plugin::<DeepSeekApiKey>(config).unwrap();
            plugin.settled().await.unwrap();
            let llm = ctx.get::<Llm>().unwrap();
            let error = llm.list_models("deepseek-official").await.unwrap_err();
            assert_eq!(
                hoh_error::HarnessError::of(error.as_ref()).unwrap().code(),
                "AUTH"
            );
            assert!(error.to_string().contains("needs an API key"));
            let error = llm
                .resolve_model_info("deepseek-official", "deepseek-flash", None)
                .await
                .unwrap_err();
            assert_eq!(
                hoh_error::HarnessError::of(error.as_ref()).unwrap().code(),
                "AUTH"
            );
            kernel.shutdown().await;
        }
    }
}

#[tokio::test]
async fn advertises_configured_models_with_an_api_key() {
    let (kernel, ctx) = host(Some("fixture-api-key")).await;
    let plugin = ctx
        .plugin::<DeepSeekApiKey>(json!({"models":[{"id":"configured-model","name":"Configured"}]}))
        .unwrap();
    plugin.settled().await.unwrap();
    let llm = ctx.get::<Llm>().unwrap();
    let models = llm.list_models("deepseek-official").await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].provider, "deepseek-official");
    assert_eq!(models[0].id, "configured-model");
    assert_eq!(models[0].name, "Configured");
    kernel.shutdown().await;
}

#[tokio::test]
async fn reports_a_malformed_credential_during_discovery() {
    let (kernel, ctx) = host(Some("invalid\nheader")).await;
    let plugin = ctx
        .plugin::<DeepSeekApiKey>(json!({"models":[{"id":"configured-model"}]}))
        .unwrap();
    plugin.settled().await.unwrap();
    let error = ctx
        .get::<Llm>()
        .unwrap()
        .list_models("deepseek-official")
        .await
        .unwrap_err();
    assert_eq!(
        hoh_error::HarnessError::of(error.as_ref()).unwrap().code(),
        "INVALID_CREDENTIAL"
    );
    kernel.shutdown().await;
}

#[tokio::test]
async fn official_provider_streams_messages_over_its_native_loopback_transport() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (request_tx, request_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, peer) = listener.accept().unwrap();
        assert!(peer.ip().is_loopback());
        let mut request = Vec::new();
        let mut buffer = [0_u8; 2048];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let count = socket.read(&mut buffer).unwrap();
            assert_ne!(count, 0, "client closed before HTTP headers arrived");
            request.extend_from_slice(&buffer[..count]);
        }
        request_tx
            .send(String::from_utf8_lossy(&request).into_owned())
            .unwrap();
        let body = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"OK\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(response.as_bytes()).unwrap();
    });

    let (kernel, ctx) = host(Some("fixture-only-api-key")).await;
    let provider = ctx
        .plugin::<DeepSeekApiKey>(json!({
            "baseURL": format!("http://{address}/anthropic"),
            "models": [{"id":"fixture-model"}]
        }))
        .unwrap();
    provider.settled().await.unwrap();
    let llm = ctx.get::<Llm>().unwrap();
    let prepared = llm
        .prepare_call(
            &ctx,
            LlmCallConfig {
                provider: "deepseek-official".into(),
                model: "fixture-model".into(),
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();
    // A prepared call must keep the original endpoint even after the connection settings change.
    let replacement_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let replacement = replacement_listener.local_addr().unwrap();
    assert!(
        provider
            .commit_volatile(json!({ "baseURL": format!("http://{replacement}/different") }))
            .await
            .unwrap()
    );
    drop(replacement_listener);
    let request = hoh_llm::GenerateOptions::default().with_call_config(&prepared.config);
    let mut stream = prepared.stream(request).unwrap();
    let mut text = String::new();
    while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
        if let hoh_llm::StreamChunk::TextDelta { text: delta, .. } = chunk.unwrap() {
            text.push_str(&delta);
        }
    }
    assert_eq!(text, "OK");
    let request = request_rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap()
        .to_ascii_lowercase();
    assert!(request.starts_with("post /anthropic/v1/messages http/1.1"));
    let headers = request.split("\r\n\r\n").next().unwrap();
    assert!(
        headers
            .lines()
            .any(|line| line == "x-api-key: fixture-only-api-key")
    );
    assert!(
        !headers
            .lines()
            .any(|line| line.starts_with("authorization:"))
    );
    kernel.shutdown().await;
}

#[tokio::test]
async fn registers_directory_and_resolves_model_capabilities() {
    let (kernel, ctx) = host(Some("fixture-api-key")).await;
    let plugin = ctx
        .plugin::<DeepSeekApiKey>(json!({
            "models":[{
                "id":"configured-model",
                "contextWindow":12345,
                "maxTokens":321,
                "systemPromptUpdate":"in-history",
                "toolUpdate":"addition-only"
            }]
        }))
        .unwrap();
    plugin.settled().await.unwrap();
    let llm = ctx.get::<Llm>().unwrap();
    assert_eq!(
        llm.list_configurable_providers()[0].provider,
        "deepseek-official"
    );
    let info = llm
        .resolve_model_info("deepseek-official", "configured-model", None)
        .await
        .unwrap();
    assert_eq!(info.context.unwrap().context_window, 12_345);
    assert_eq!(info.default_max_tokens, Some(321));
    assert_eq!(info.system_prompt_update.as_deref(), Some("in-history"));
    assert_eq!(info.tool_update.as_deref(), Some("addition-only"));
    let call = llm
        .prepare_call(
            &ctx,
            LlmCallConfig {
                provider: "deepseek-official".into(),
                model: "uncatalogued-pass-through".into(),
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(call.config.model, "uncatalogued-pass-through");
    kernel.shutdown().await;
}

#[tokio::test]
async fn volatile_retry_policy_replaces_the_registered_adapter_policy() {
    let (kernel, ctx) = host(Some("fixture-api-key")).await;
    let plugin = ctx
        .plugin::<DeepSeekApiKey>(json!({"models":[{"id":"configured-model"}]}))
        .unwrap();
    plugin.settled().await.unwrap();
    let llm = ctx.get::<Llm>().unwrap();
    let ResolvedRetryPolicy::Normal { max_retries, .. } =
        llm.provider_retry_policy("deepseek-official").unwrap()
    else {
        panic!("normal retry policy")
    };
    assert_eq!(max_retries, 5);
    assert!(
        plugin
            .commit_volatile(json!({
                "models":[{"id":"configured-model"}],
                "retryPolicy":{"mode":"normal","maxRetries":1}
            }))
            .await
            .unwrap()
    );
    let ResolvedRetryPolicy::Normal { max_retries, .. } =
        llm.provider_retry_policy("deepseek-official").unwrap()
    else {
        panic!("normal retry policy")
    };
    assert_eq!(max_retries, 1);
    kernel.shutdown().await;
}
