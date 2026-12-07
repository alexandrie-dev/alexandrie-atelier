use super::{MemoryProviderInfoKey, MemoryProviderPlugin};
use hoh_agent::conversation_memory::{ConversationMemoryKey, recall_context};
use hoh_credentials::{Credentials, credential_ref};
use hoh_credentials_local::LocalCredentialProvider;
use hoh_kernel::{Context, Kernel};
use hoh_llm::{ContentBlock, MessageSource, UserMessage};
use hoh_loader::{ProfileContext, ProfileContextKey};
use hoh_session::{
    CreateSessionOptions, Session, SessionEventEmitted, SessionLogOffset, SessionStore,
    SurfaceIntent, build_fork_seed,
};
use hoh_timeout::AbortController;
use serde_json::{Value, json};
use std::{
    collections::HashMap, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
    sync::mpsc,
};

fn listen(home: &Path) -> UnixListener {
    let path = home.join("atelier-memory.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    listener
}

async fn provider_stub(listener: UnixListener) {
    let mut memories = HashMap::<Option<String>, Vec<String>>::new();
    loop {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        let route = line.split_whitespace().nth(1).unwrap().to_owned();
        let mut length = 0;
        let mut authenticated = false;
        let mut credential = false;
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
            if name.eq_ignore_ascii_case("authorization") {
                authenticated = value.trim() == format!("Bearer {}", "1".repeat(64));
            }
            if name.eq_ignore_ascii_case("x-atelier-memory-key") {
                credential = value.trim() == "test-mem0-credential";
            }
        }
        assert!(authenticated && credential);
        let mut body = vec![0; length];
        read.read_exact(&mut body).await.unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        let project_id = request["projectId"].as_str().map(str::to_owned);
        let (status, response) =
            match route.as_str() {
                "/v1/capture" => {
                    let content = match request["kind"].as_str().unwrap() {
                        "fact" => request["text"].as_str().unwrap(),
                        "exchange" => request["assistant"].as_str().unwrap(),
                        _ => panic!("Invalid memory capture"),
                    };
                    memories
                        .entry(project_id)
                        .or_default()
                        .push(content.to_owned());
                    ("204 No Content", String::new())
                }
                "/v1/context" => {
                    let query = request["query"].as_str().unwrap();
                    assert!(!query.contains("ghp_abcdefghijklmnopqrstuvwxyz"));
                    assert!(!query.contains("fixture-password"));
                    let rules = match project_id.as_deref() {
                        Some("atelier") => vec!["Run checks locally"],
                        Some("docs-tool") => vec!["Use the remote check host"],
                        _ => vec![],
                    };
                    let project_facts = if project_id.is_some() {
                        memories.get(&project_id)
                    } else {
                        None
                    };
                    ("200 OK", json!({
                    "responsePreferences": ["Give the conclusion first"], "projectRules": rules,
                    "personalFacts": memories.get(&None).cloned().unwrap_or_default(),
                    "projectFacts": project_facts.cloned().unwrap_or_default(),
                }).to_string())
                }
                _ => panic!("unexpected memory provider route {route}"),
            };
        write.write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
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
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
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
async fn the_installed_provider_receives_only_matching_scoped_turns_and_stops_when_removed() {
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let profile_root = tempfile::tempdir().unwrap();
    let home = profile_root.path().join("engine");
    let package = profile_root.path().join("external_plugins/mem0");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&package).unwrap();
    let manifest = package.join("hoh-package.json");
    let manifest_bytes = br#"{"id":"mem0","version":"0.1.0"}"#;
    std::fs::write(&manifest, manifest_bytes).unwrap();
    use sha2::{Digest, Sha256};
    let package_digest = hoh_protocol::approval::hex(&Sha256::digest(manifest_bytes));
    profile(&ctx, &home).await;
    let server = tokio::spawn(provider_stub(listen(&home)));

    let plugin = ctx.plugin::<MemoryProviderPlugin>(json!({})).unwrap();
    plugin.settled().await.unwrap();
    let inventory = ctx.get::<MemoryProviderInfoKey>().unwrap();
    assert!(inventory.installed().await.is_none());
    std::fs::write(home.join("atelier-memory-provider.json"), "{bad settings").unwrap();
    assert!(inventory.installed().await.is_none());
    let settings = json!({
        "protocolVersion":1, "id":"mem0", "name":"Mem0", "version":"0.1.0",
        "token": "1".repeat(64), "credentialRef":"ATELIER_MEM0_API_KEY", "autoCaptureProjects":["atelier"],
        "packageDigest": package_digest,
    }).to_string();
    std::fs::write(home.join("atelier-memory-provider.json"), &settings).unwrap();

    // Refresh attaches the newly installed provider within the original engine composition.
    assert_eq!(inventory.installed().await.unwrap().id, "mem0");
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
    // Holding the refresh lock must not make completed captures disappear.
    let refresh = inventory.refresh_lock.lock().await;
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
    drop(refresh);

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
    assert!(!same_project.contains("failed fact"));

    assert!(
        recall_context(
            &ctx,
            &session,
            &[message(query, Some("docs-tool"))],
            &signal
        )
        .await
        .is_none()
    );
    complete(
        &session,
        5,
        &message("Remember for this project: mixed scope", Some("docs-tool")),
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
        recall_context(&ctx, &fresh, &[message(query, Some("docs-tool"))], &signal)
            .await
            .unwrap();
    assert!(other_project.contains("I maintain our internal code guides"));
    assert!(other_project.contains("Use the remote check host"));
    for hidden in [
        "the integration stub speaks JSONL",
        "Run checks locally",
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

    let unused = store
        .create(&ctx, Some("fresh-scope".into()), Default::default())
        .unwrap();
    let socket = home.join("atelier-memory.sock");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o660)).unwrap();
    assert!(
        recall_context(&ctx, &unused, &[message(query, None)], &signal)
            .await
            .is_none()
    );
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        recall_context(&ctx, &unused, &[message(query, None)], &signal)
            .await
            .is_some()
    );
    let managed_marker = home.join(super::managed::MARKER);
    std::fs::write(&managed_marker, "{}").unwrap();
    complete(
        &unused,
        1,
        &message("Запомни обо мне: this must not reach the old server", None),
        None,
        "completed",
    );
    let rejected = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rejected["status"],
        "Could not save this fact to the memory provider"
    );
    std::fs::remove_file(managed_marker).unwrap();
    std::fs::remove_file(manifest).unwrap();
    assert!(
        recall_context(&ctx, &unused, &[message(query, None)], &signal)
            .await
            .is_none()
    );

    plugin.dispose().await;
    assert!(ctx.get::<ConversationMemoryKey>().is_none());
    kernel.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn reports_explicit_capture_saturation_and_shutdown() {
    let settings = json!({"protocolVersion":1, "id":"mem0", "name":"Mem0", "version":"0.1.0", "token":"1".repeat(64)});
    let kernel = Kernel::start();
    let ctx = kernel.root();
    let home = tempfile::tempdir().unwrap();
    profile(&ctx, home.path()).await;
    let listener = listen(home.path());
    std::fs::write(
        home.path().join("atelier-memory-provider.json"),
        settings.to_string(),
    )
    .unwrap();
    let plugin = ctx.plugin::<MemoryProviderPlugin>(json!({})).unwrap();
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
