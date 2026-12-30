use hoh_kernel::{FiberState, Kernel};
use hoh_plugin_voice_control::AuthorPlugin;
use hoh_sdk_jsonrpc_server::{HohRpcMethodRegistry, HohRpcMethods};
use std::sync::Arc;

#[tokio::test]
async fn plugin_mount_does_not_require_audio_or_microphone() {
    let kernel = Kernel::start();
    let root = kernel.root();
    root.provide::<HohRpcMethods>(Arc::new(HohRpcMethodRegistry::default()))
        .await
        .unwrap();
    let fiber = root.plugin::<AuthorPlugin>(Default::default()).unwrap();
    fiber.settled().await.unwrap();
    assert_eq!(fiber.state(), FiberState::Active);
    kernel.shutdown().await;
}
