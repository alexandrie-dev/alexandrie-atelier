use hoh_agent::conversation_memory::{ConversationMemoryKey, recall_context};
use hoh_credentials::{Credentials, credential_ref};
use hoh_credentials_local::LocalCredentialProvider;
use hoh_kernel::{Context, Kernel};
use hoh_llm::{ContentBlock, MessageSource, UserMessage};
use hoh_loader::{ProfileContext, ProfileContextKey};
use hoh_plugin_mem0::AuthorPlugin;
use hoh_session::{
    CreateSessionOptions, Session, SessionEventEmitted, SessionLogOffset, SessionStore,
    SurfaceIntent, build_fork_seed,
};
use hoh_timeout::AbortController;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};

async fn mem0_stub(listener: TcpListener) {
    let mut memories = HashMap::<String, Vec<String>>::new();
    loop {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        let route = line.split_whitespace().nth(1).unwrap().to_owned();
        let mut length = 0;
        let mut authenticated = false;
        loop {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.trim_end().split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
            if name.eq_ignore_ascii_case("x-api-key") {
                authenticated = value.trim() == "test-mem0-credential";
            }
        }
        assert!(authenticated);
        let mut body = vec![0; length];
        read.read_exact(&mut body).await.unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        let response = match route.as_str() {
            "/memories" => {
                let automatic = request["infer"].as_bool().unwrap();
                let messages = request["messages"].as_array().unwrap();
                assert_eq!(messages.len(), if automatic { 2 } else { 1 });
                let id = request["user_id"].as_str().unwrap();
                let content = messages.last().unwrap()["content"].as_str().unwrap();
                memories
                    .entry(id.to_owned())
                    .or_default()
                    .push(content.to_owned());
                json!({"results":[]})
            }
            "/search" => {
                let id = request["filters"]["user_id"].as_str().unwrap();
                let query = request["query"].as_str().unwrap();
                assert!(!query.contains("ghp_abcdefghijklmnopqrstuvwxyz"));
                assert!(!query.contains("fixture-password"));
                let mut results = memories
                    .get(id)
                    .into_iter()
                    .flatten()
                    .map(|fact| json!({"user_id": id, "memory": fact}))
                    .collect::<Vec<_>>();
                // A faulty or older backend can return an unrelated entity. The adapter must
                // enforce the scope before returning any result to a model.
                results.push(json!({"user_id":"unrelated-scope","memory":"foreign fact"}));
                json!({"results": results})
            }
            _ => panic!("unexpected Mem0 route {route}"),
        }
        .to_string();
        write.write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
            response.len(),
        ).as_bytes()).await.unwrap();
    }
}

fn message(text: &str, project_id: Option<&str>) -> UserMessage {
    let mut source = MessageSource::new("user");
    let scope = project_id.map_or_else(|| json!({}), |id| json!({"projectId": id}));
    source.data.insert("memoryScope".into(), scope);
    UserMessage {
        content: vec![ContentBlock::text(text)],
        source,
        id: "fixture-message".into(),
    }
}

fn complete(
    session: &Session,
    turn: u64,
    message: &UserMessage,
    answer: Option<&str>,
    reason: &str,
) {
    session
        .append("turn/start", json!({"turn": turn}), None)
        .unwrap();
    session
        .append("step/start", json!({"turn": turn, "step": 1}), None)
        .unwrap();
    let mut user = serde_json::to_value(message).unwrap();
    user["id"] = json!(format!("fixture-message-{turn}"));
    session
        .append("user/message", user, Some(SurfaceIntent::append()))
        .unwrap();
    if let Some(answer) = answer {
        session
            .append(
                "assistant/message",
                json!({
                    "turn": turn, "step": 1, "stream": [],
                    "message": {
                        "id": format!("answer-{turn}"), "role": "assistant",
                        "source": {"kind": "model", "provider": "fixture", "model": "fixture"},
                        "content": [{"type": "text", "text": answer}],
                    },
                }),
                Some(SurfaceIntent::append()),
            )
            .unwrap();
    }
    session
        .append("step/end", json!({"turn": turn, "step": 1}), None)
        .unwrap();
    let reason = if reason == "completed" {
        json!({"kind": "completed"})
    } else {
        json!({"kind": "error", "error": {"code": "TEST", "message": "fixture"}})
    };
    session
        .append("turn/end", json!({"turn": turn, "reason": reason}), None)
        .unwrap();
}

async fn profile(ctx: &Context, home: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    ctx.provide::<ProfileContextKey>(Arc::new(ProfileContext {
        name: "window".into(),
        dir: home.to_owned(),
        home: home.to_owned(),
    }))
    .await
    .unwrap();
    ctx.plugin::<LocalCredentialProvider>(json!({"dshHome": home, "watch": false}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    ctx.get::<Credentials>()
        .unwrap()
        .set(
            &credential_ref("ATELIER_MEM0_API_KEY").unwrap(),
            "test-mem0-credential",
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn captures_and_recalls_across_chats_without_crossing_project_or_profile_scope() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(mem0_stub(listener));
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let home = tempfile::tempdir().unwrap();
    profile(&ctx, home.path()).await;

    let disabled = ctx.plugin::<AuthorPlugin>(json!({})).unwrap();
    disabled.settled().await.unwrap();
    assert!(ctx.get::<ConversationMemoryKey>().is_none());
    disabled.dispose().await;
    std::fs::write(home.path().join("atelier-memory.json"), "{bad settings").unwrap();
    let malformed = ctx.plugin::<AuthorPlugin>(json!({})).unwrap();
    assert!(malformed.settled().await.is_err());
    assert!(ctx.get::<ConversationMemoryKey>().is_none());
    malformed.dispose().await;
    let settings = json!({
            "enabled": true,
            "endpoint": endpoint,
            "credentialRef": "ATELIER_MEM0_API_KEY",
            "responsePreferences": ["Give the conclusion first"],
            "projects": {
                "atelier": {"rules": ["Run checks locally"], "autoCapture": true},
                "ai-sexter": {"rules": ["Use the remote check host"]},
            },
    })
    .to_string();
    std::fs::write(home.path().join("atelier-memory.json"), &settings).unwrap();

    let plugin = ctx.plugin::<AuthorPlugin>(json!({})).unwrap();
    plugin.settled().await.unwrap();
    let (sender, mut received) = mpsc::unbounded_channel();
    ctx.on_contained::<SessionEventEmitted>(move |event| {
        if event.event.event_type() == "plugin:mem0/capture" {
            let _ = sender.send(event.event.data().clone());
        }
        Ok(())
    })
    .unwrap();
    let store = SessionStore::new();
    let session = store
        .create(&ctx, Some("source-chat".into()), Default::default())
        .unwrap();
    complete(
        &session,
        1,
        &message(
            "Запомни обо мне: I maintain our internal code guides",
            Some("atelier"),
        ),
        None,
        "completed",
    );
    complete(
        &session,
        2,
        &message(
            "Запомни для проекта: the integration stub speaks JSONL",
            Some("atelier"),
        ),
        None,
        "completed",
    );
    complete(
        &session,
        3,
        &message("Запомни для проекта: failed fact", Some("atelier")),
        None,
        "error",
    );
    complete(
        &session,
        4,
        &message("Let's record a decision", Some("atelier")),
        Some("The project uses window fixtures"),
        "completed",
    );
    let first = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    let second = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first["status"], "Saved a personal fact");
    assert_eq!(second["status"], "Saved a project fact");
    let automatic = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        automatic["status"],
        "Sent the turn for project fact extraction"
    );

    let signal = AbortController::new().signal();
    let query = "What do I need to know? ghp_abcdefghijklmnopqrstuvwxyz";
    let (_, same_project) =
        recall_context(&ctx, &session, &[message(query, Some("atelier"))], &signal)
            .await
            .unwrap();
    assert!(same_project.contains("the integration stub speaks JSONL"));
    assert!(same_project.contains("The project uses window fixtures"));
    assert!(same_project.contains("Run checks locally"));
    assert!(same_project.contains("I maintain our internal code guides"));
    assert!(same_project.contains("Give the conclusion first"));
    assert!(!same_project.contains("foreign fact"));
    assert!(!same_project.contains("failed fact"));

    assert!(
        recall_context(
            &ctx,
            &session,
            &[message(query, Some("ai-sexter"))],
            &signal
        )
        .await
        .is_none()
    );
    complete(
        &session,
        5,
        &message("Remember for this project: mixed scope", Some("ai-sexter")),
        None,
        "completed",
    );
    let paused = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        paused["status"],
        "Memory is paused for this conversation's history"
    );
    assert!(
        recall_context(&ctx, &session, &[message(query, Some("atelier"))], &signal)
            .await
            .is_none()
    );

    let fresh = store
        .create(&ctx, Some("fresh-chat".into()), Default::default())
        .unwrap();
    let (_, other_project) =
        recall_context(&ctx, &fresh, &[message(query, Some("ai-sexter"))], &signal)
            .await
            .unwrap();
    assert!(other_project.contains("I maintain our internal code guides"));
    assert!(other_project.contains("Use the remote check host"));
    for hidden in [
        "the integration stub speaks JSONL",
        "Run checks locally",
        "foreign fact",
        "mixed scope",
    ] {
        assert!(!other_project.contains(hidden));
    }
    let quoted = " password=\"fixture-password\"";
    let boundary_query = "x".repeat(2049 - quoted.len()) + quoted;
    let (_, scratch) = recall_context(&ctx, &fresh, &[message(&boundary_query, None)], &signal)
        .await
        .unwrap();
    assert!(scratch.contains("Give the conclusion first"));
    assert!(!scratch.contains("Run checks locally"));
    let mut private = message("private plugin prompt", None);
    private.source.data.clear();
    assert!(
        recall_context(&ctx, &fresh, std::slice::from_ref(&private), &signal)
            .await
            .is_none()
    );
    complete(
        &fresh,
        1,
        &private,
        Some("Private plugin reply"),
        "completed",
    );
    let history = fresh.own_events();
    assert!(
        recall_context(&ctx, &fresh, &[message(query, Some("atelier"))], &signal)
            .await
            .is_none()
    );
    let boundary = history.last().unwrap().seq();
    let fork = store
        .create(
            &ctx,
            Some("private-fork".into()),
            CreateSessionOptions {
                seed: Some(build_fork_seed(&history, boundary).unwrap()),
                inherited_event_count: Some(
                    SessionLogOffset::new(u64::from(boundary) + 1).unwrap(),
                ),
                meta: Some(json!({"parentSession": fresh.id().as_ref(), "isSeeded": true})),
            },
        )
        .unwrap();
    assert!(
        recall_context(&ctx, &fork, &[message(query, Some("atelier"))], &signal)
            .await
            .is_none()
    );
    let recovered = store
        .create(&ctx, Some("recovered-cabinet".into()), Default::default())
        .unwrap();
    complete(&recovered, 1, &private, None, "completed");
    assert!(
        recall_context(&ctx, &recovered, &[message(query, None)], &signal)
            .await
            .is_none()
    );

    let other_kernel = Kernel::start();
    let other_ctx = other_kernel.root();
    let other_home = tempfile::tempdir().unwrap();
    profile(&other_ctx, other_home.path()).await;
    std::fs::write(other_home.path().join("atelier-memory.json"), settings).unwrap();
    other_ctx
        .plugin::<AuthorPlugin>(json!({}))
        .unwrap()
        .settled()
        .await
        .unwrap();
    let other = SessionStore::new()
        .create(&other_ctx, Some("other-chat".into()), Default::default())
        .unwrap();
    let (_, other_profile) = recall_context(
        &other_ctx,
        &other,
        &[message(query, Some("atelier"))],
        &signal,
    )
    .await
    .unwrap();
    assert!(other_profile.contains("Run checks locally"));
    assert!(!other_profile.contains("I maintain our internal code guides"));
    assert!(!other_profile.contains("the integration stub speaks JSONL"));
    other_kernel.shutdown().await;

    plugin.dispose().await;
    assert!(ctx.get::<ConversationMemoryKey>().is_none());
    kernel.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn reports_explicit_capture_saturation_and_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings =
        json!({"enabled": true, "endpoint": format!("http://{}", listener.local_addr().unwrap())});
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let home = tempfile::tempdir().unwrap();
    profile(&ctx, home.path()).await;
    std::fs::write(
        home.path().join("atelier-memory.json"),
        settings.to_string(),
    )
    .unwrap();
    let plugin = ctx.plugin::<AuthorPlugin>(json!({})).unwrap();
    plugin.settled().await.unwrap();
    let (sender, mut received) = mpsc::unbounded_channel();
    ctx.on_contained::<SessionEventEmitted>(move |event| {
        if event.event.event_type() == "plugin:mem0/capture" {
            let _ = sender.send(event.event.data().clone());
        }
        Ok(())
    })
    .unwrap();
    let store = SessionStore::new();
    let session = store
        .create(&ctx, Some("busy-chat".into()), Default::default())
        .unwrap();
    let remember = message("Remember about me: a personal fact", None);
    complete(&session, 1, &remember, None, "completed");
    let (_stalled, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    for turn in 2..=40 {
        complete(
            &session,
            turn,
            &message("Just chatting", None),
            None,
            "completed",
        );
    }
    for turn in 41..=80 {
        complete(&session, turn, &remember, None, "completed");
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = received.recv().await.unwrap();
            if event["turn"] == 80 {
                assert_eq!(event["status"], "Memory writes are busy. Try again shortly");
                break;
            }
        }
    })
    .await
    .unwrap();
    let memory = ctx.get::<ConversationMemoryKey>().unwrap();
    tokio::time::timeout(Duration::from_secs(3), memory.shutdown())
        .await
        .unwrap();
    let events = session.own_events();
    for (turn, status) in [
        (1, "Could not confirm the memory write before shutdown"),
        (41, "Memory write stopped before sending"),
    ] {
        assert!(
            events
                .iter()
                .any(|event| event.event_type() == "plugin:mem0/capture"
                    && event.data()["turn"] == turn
                    && event.data()["status"] == status)
        );
    }
    plugin.dispose().await;
    kernel.shutdown().await;
}
