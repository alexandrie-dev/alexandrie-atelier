mod support;
use hoh_agent::{
    AgentCreated, AgentSessionMeta, Agents, CreateAgentOptions, ModelSelection, SessionStartSource,
};
use hoh_protocol::SessionResumeParams;
use hoh_sdk_jsonrpc_server::{
    HohRpcMethodRegistry, HohRpcMethods, integration::ScheduleResolveAgent,
};
use hoh_session::{SessionEvent, SessionId};
use hoh_session_persistence::{SessionAccess, SessionPersistenceService};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use support::*;
async fn seeded(root: &std::path::Path, id: &str) -> Vec<Arc<SessionEvent>> {
    let h = Env::persistent(root).await;
    let mut p = h.params();
    p.cwd = root.to_str().unwrap().into();
    h.server.initialize(p).await.unwrap();
    h.prompt(id, "remember kiwi").await;
    h.wait(id).await;
    let original = h.agent(id).session().snapshot_events(None, None).to_vec();
    h.close().await;
    original
}
async fn resume(h: &Env, id: &str) -> Result<Value, hoh_error::BoxError> {
    h.server
        .resume(SessionResumeParams {
            session_id: id.into(),
            preserve_model: None,
        })
        .await
}

#[tokio::test]
async fn resume_can_keep_the_stored_model_for_the_next_turn() {
    let root = tempfile::tempdir().unwrap();
    let id = "saved-title-route";
    seeded(root.path(), id).await;
    let h = Env::persistent(root.path()).await;
    let mut params = h.params();
    params.model = "another-model".into();
    h.server.initialize(params).await.unwrap();

    h.server
        .handle_request(
            "session/resume",
            json!({"sessionId": id, "preserveModel": true}),
        )
        .await
        .unwrap();
    let model = h.agent(id).model().current().unwrap();
    assert_eq!(model.provider, "mock");
    assert_eq!(model.model, "mock");
    h.prompt(id, "what did I say?").await;
    h.wait(id).await;
    assert_eq!(lock(&h.model.requests)[0].model, "mock");
    h.close().await;
}

#[tokio::test]
async fn cold_manual_rename_appends_only_title_with_a_different_global_model() {
    let root = tempfile::tempdir().unwrap();
    let id = "cold-title";
    let original = seeded(root.path(), id).await;
    let h = Env::persistent(root.path()).await;
    let mut params = h.params();
    params.model = "other".into();
    h.server.initialize(params).await.unwrap();
    let registry = Arc::new(HohRpcMethodRegistry::default());
    h.ctx
        .provide::<HohRpcMethods>(registry.clone())
        .await
        .unwrap();
    registry.cancel_title("cancelled".into());
    let cancelled = h.server.handle_request("session/chat-title/set", json!({
        "sessionId": id, "chatTitle": {"kind": "manual", "title": "Cancelled title"}, "cancellationId": "cancelled",
    })).await.unwrap_err();
    assert!(cancelled.to_string().contains("cancelled"));
    let rename = json!({"sessionId": id, "chatTitle": {"kind": "manual", "title": "Kiwi notes"}});
    let (saved, retry) = tokio::join!(
        h.server
            .handle_request("session/chat-title/set", rename.clone()),
        h.server
            .handle_request("session/chat-title/set", rename.clone()),
    );
    let saved = saved.unwrap();
    assert_eq!(retry.unwrap(), saved);
    assert!(h.ctx.get::<Agents>().unwrap().get(&id.into()).is_none());
    let page = h
        .server
        .handle_request("session/events", json!({"sessionId": id, "limit": 1000}))
        .await
        .unwrap();
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), original.len() + 1);
    assert_eq!(json!(&events[..original.len()]), json!(original));
    let title = events.last().unwrap();
    assert_eq!(title["type"], "plugin:hoh-window/chat-title");
    assert_eq!(title["data"]["title"], "Kiwi notes");
    assert_eq!(title["seq"], saved["seq"]);
    h.server
        .handle_request("session/delete", json!({"sessionId": id}))
        .await
        .unwrap();
    assert!(
        h.server
            .handle_request("session/chat-title/set", rename)
            .await
            .is_err()
    );
    h.close().await;
}

#[tokio::test]
async fn rejects_independent_subagent_restoration_before_opening_or_repairing_its_log() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let child = h
        .ctx
        .get::<Agents>()
        .unwrap()
        .create(
            &h.ctx,
            CreateAgentOptions {
                session_id: Some("saved-child".into()),
                meta: Some(AgentSessionMeta {
                    origin: Some("subagent".into()),
                    parent_session: Some("creator".into()),
                    cwd: Some(root.path().to_str().unwrap().into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    child
        .agent
        .session()
        .append("turn/start", json!({"turn":1}), None)
        .unwrap();
    child.dispose().await.unwrap();
    for _ in 0..2 {
        assert!(
            resume(&h, "saved-child")
                .await
                .unwrap_err()
                .to_string()
                .contains("resume its root session instead")
        );
    }
    assert!(
        h.ctx
            .get::<Agents>()
            .unwrap()
            .get(&"saved-child".into())
            .is_none()
    );
    let handle = h
        .ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .open(&"saved-child".into(), SessionAccess::Read, None)
        .await
        .unwrap();
    assert_eq!(
        handle
            .read(None, None, None)
            .await
            .unwrap()
            .events
            .last()
            .unwrap()
            .event_type(),
        "turn/start"
    );
    handle.close().await.unwrap();
    h.close().await;
}
#[tokio::test]
async fn applies_the_initialized_route_and_effort_on_resume() {
    for (model, effort, expected) in [
        ("mock", None, Some("high")),
        ("other", None, None),
        ("mock", Some("low"), Some("low")),
    ] {
        let root = tempfile::tempdir().unwrap();
        let h = Env::persistent(root.path()).await;
        h.initialize().await;
        h.prompt("saved-effort", "remember").await;
        h.wait("saved-effort").await;
        h.agent("saved-effort")
            .model()
            .select(&ModelSelection {
                provider: "mock".into(),
                model: "mock".into(),
                reasoning_effort: Some("high".into()),
            })
            .unwrap();
        h.close().await;
        let h = Env::persistent(root.path()).await;
        *lock(&h.model.reasoning) = Some(
            serde_json::from_value(
                json!({"efforts":[{"id":"high","name":"High"},{"id":"low","name":"Low"}]}),
            )
            .unwrap(),
        );
        let mut p = h.params();
        p.model = model.into();
        p.reasoning_effort = effort.map(str::to_owned);
        h.server.initialize(p).await.unwrap();
        resume(&h, "saved-effort").await.unwrap();
        assert_eq!(
            h.agent("saved-effort").model().current(),
            Some(ModelSelection {
                provider: "mock".into(),
                model: model.into(),
                reasoning_effort: expected.map(Into::into)
            })
        );
        assert!(lock(&h.model.requests).is_empty());
        h.close().await;
    }
}
#[tokio::test]
async fn restores_a_non_main_identity_preserves_history_and_origin_and_appends_a_new_turn() {
    let root = tempfile::tempdir().unwrap();
    let original = seeded(root.path(), "saved-session").await;
    let h = Env::persistent(root.path()).await;
    let mut p = h.params();
    p.model = "resumed-model".into();
    p.max_tokens = Some(serde_json::from_value(json!(123)).unwrap());
    h.server.initialize(p).await.unwrap();
    assert_eq!(resume(&h, "saved-session").await.unwrap(), json!({}));
    let restored = h.agent("saved-session");
    assert_eq!(
        restored.session().header()["cwd"],
        root.path().to_str().unwrap()
    );
    let events = restored.session().snapshot_events(None, None);
    assert_eq!(&events[..original.len()], original);
    assert_eq!(events[original.len()].event_type(), "session/end-seed");
    assert_eq!(events.last().unwrap().event_type(), "model/selection");
    assert!(lock(&h.model.requests).is_empty());
    assert_eq!(h.peer.events("session.event").len(), 1);
    assert_eq!(
        h.peer.events("session.event")[0]["event"]["type"],
        "model/selection"
    );
    h.prompt("saved-session", "what did I say?").await;
    h.wait("saved-session").await;
    let request = serde_json::to_value(&lock(&h.model.requests)[0]).unwrap();
    let text = hoh_util_values::js_json_stringify(&request);
    for part in ["remember kiwi", "answer", "what did I say?"] {
        assert!(text.contains(part));
    }
    assert_eq!(request["model"], "resumed-model");
    assert_eq!(request["maxTokens"], 123);
    assert!(
        resume(&h, "saved-session")
            .await
            .unwrap_err()
            .to_string()
            .contains("already open")
    );
    h.close().await;
}
#[tokio::test]
async fn repairs_an_interrupted_final_turn_before_accepting_new_input() {
    let root = tempfile::tempdir().unwrap();
    seeded(root.path(), "interrupted").await;
    let h = Env::persistent(root.path()).await;
    let persistence = h.ctx.get::<SessionPersistenceService>().unwrap();
    let id = SessionId::from("interrupted");
    let handle = persistence
        .open(&id, SessionAccess::Write, None)
        .await
        .unwrap();
    let events = handle.read(None, None, None).await.unwrap().events;
    let last = events.last().unwrap();
    let mut new = Vec::new();
    for (i, tag, data) in [
        (1, "turn/start", json!({"turn":2})),
        (2, "step/start", json!({"turn":2,"step":1})),
    ] {
        new.push(Arc::new(SessionEvent::from_value(
            json!({"type":tag,"seq":last.seq().get()+i,"time":last.time()+i as i64,"data":data}),
        )));
    }
    handle.append(&new, None).await.unwrap();
    handle.flush(None).await.unwrap();
    handle.close().await.unwrap();
    h.initialize().await;
    resume(&h, "interrupted").await.unwrap();
    let a = h.agent("interrupted");
    assert_eq!(
        a.session()
            .snapshot_events(None, None)
            .iter()
            .rfind(|e| e.event_type() == "turn/end")
            .unwrap()
            .data()["reason"]["kind"],
        "interrupted"
    );
    h.prompt("interrupted", "continue").await;
    h.wait("interrupted").await;
    let events = a.session().snapshot_events(None, None);
    let end = events
        .iter()
        .rfind(|e| e.event_type() == "turn/end")
        .unwrap();
    assert_eq!(end.data()["turn"], 3);
    assert_eq!(end.data()["reason"]["kind"], "completed");
    h.close().await;
}
#[tokio::test]
async fn rejects_missing_history_and_releases_a_failed_resume_for_retry() {
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    for _ in 0..2 {
        assert!(resume(&h, "missing").await.is_err());
        assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    }
    h.close().await;
}
fn gate(
    h: &Env,
) -> (
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Semaphore>,
    Arc<AtomicUsize>,
) {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let count = Arc::new(AtomicUsize::new(0));
    let (e, r, c) = (entered.clone(), release.clone(), count.clone());
    h.ctx
        .on_serial::<AgentCreated, (), _>(move |event| {
            let (e, r, c) = (e.clone(), r.clone(), c.clone());
            async move {
                if event.source == SessionStartSource::Resume {
                    c.fetch_add(1, Ordering::SeqCst);
                    e.notify_one();
                    r.acquire().await.unwrap().forget();
                }
                Ok(None)
            }
        })
        .unwrap();
    (entered, release, count)
}
#[tokio::test]
async fn shares_pending_restoration_with_a_prompt_and_rejects_duplicate_resume() {
    let root = tempfile::tempdir().unwrap();
    seeded(root.path(), "saved").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let (entered, release, count) = gate(&h);
    let server = h.server.clone();
    let restoring = tokio::spawn(async move {
        server
            .resume(SessionResumeParams {
                session_id: "saved".into(),
                preserve_model: None,
            })
            .await
    });
    entered.notified().await;
    assert!(
        resume(&h, "saved")
            .await
            .unwrap_err()
            .to_string()
            .contains("already open or opening")
    );
    let server = h.server.clone();
    let prompt = tokio::spawn(async move {
        server
            .handle_request(
                "session/prompt",
                json!({"sessionId":"saved","contentBlocks":[{"type":"text","text":"followup"}]}),
            )
            .await
    });
    release.add_permits(1);
    restoring.await.unwrap().unwrap();
    prompt.await.unwrap().unwrap();
    h.wait("saved").await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(h.ctx.get::<Agents>().unwrap().list().len(), 1);
    h.close().await;
}
#[tokio::test]
async fn waits_for_pending_restoration_during_shutdown_and_releases_the_restored_agent() {
    let root = tempfile::tempdir().unwrap();
    seeded(root.path(), "saved").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let (entered, release, _) = gate(&h);
    let server = h.server.clone();
    let restoring = tokio::spawn(async move {
        server
            .resume(SessionResumeParams {
                session_id: "saved".into(),
                preserve_model: None,
            })
            .await
    });
    entered.notified().await;
    let shutdown = h.server.shutdown();
    assert!(
        resume(&h, "another")
            .await
            .unwrap_err()
            .to_string()
            .contains("shutting down")
    );
    release.add_permits(1);
    restoring.await.unwrap().unwrap();
    shutdown.await.unwrap();
    assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    h.close().await;
}
#[tokio::test]
async fn rejects_restoration_when_profile_has_no_persistence_backend() {
    let h = Env::new().await;
    h.initialize().await;
    assert!(
        resume(&h, "saved")
            .await
            .unwrap_err()
            .to_string()
            .contains("session persistence is not configured")
    );
    assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    h.close().await;
}
#[tokio::test]
async fn validates_the_wire_identity_and_requires_initialization() {
    let h = Env::new().await;
    for session_id in [Value::Null, json!(""), json!(17)] {
        assert!(
            h.server
                .handle_request("session/resume", json!({"sessionId":session_id}))
                .await
                .unwrap_err()
                .to_string()
                .contains("non-empty sessionId")
        );
    }
    assert!(
        resume(&h, "saved")
            .await
            .unwrap_err()
            .to_string()
            .contains("not initialized")
    );
    h.close().await;
}
#[tokio::test]
async fn restores_due_reminders_after_initialization_and_shares_client_resume() {
    let root = tempfile::tempdir().unwrap();
    seeded(root.path(), "saved").await;
    let h = Env::persistent(root.path()).await;
    let (entered, release, count) = gate(&h);
    let ctx = h.ctx.clone();
    let restoring = tokio::spawn(async move {
        ctx.waterfall(
            ScheduleResolveAgent {
                session_id: "saved".into(),
            },
            |_| async { Err("must not fallback".into()) },
        )
        .await
    });
    tokio::task::yield_now().await;
    assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    let mut p = h.params();
    p.model = "reminder-model".into();
    p.max_tokens = Some(serde_json::from_value(json!(1234)).unwrap());
    h.server.initialize(p).await.unwrap();
    entered.notified().await;
    let server = h.server.clone();
    let resuming = tokio::spawn(async move {
        server
            .resume(SessionResumeParams {
                session_id: "saved".into(),
                preserve_model: None,
            })
            .await
    });
    let ctx = h.ctx.clone();
    let another = tokio::spawn(async move {
        ctx.waterfall(
            ScheduleResolveAgent {
                session_id: "saved".into(),
            },
            |_| async { Err("must not fallback".into()) },
        )
        .await
    });
    release.add_permits(1);
    let a = restoring.await.unwrap().unwrap();
    let b = another.await.unwrap().unwrap();
    resuming.await.unwrap().unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(a.session().header()["cwd"], root.path().to_str().unwrap());
    h.prompt("saved", "scheduled reminder").await;
    h.wait("saved").await;
    assert_eq!(lock(&h.model.requests)[0].model, "reminder-model");
    assert_eq!(lock(&h.model.requests)[0].max_tokens, Some(1234));
    assert!(
        resume(&h, "saved")
            .await
            .unwrap_err()
            .to_string()
            .contains("already open")
    );
    h.close().await;
}
#[tokio::test]
async fn reuses_sdk_owned_session_for_reminders_and_releases_failed_reminder_restoration_for_retry()
{
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    assert!(
        h.ctx
            .waterfall(
                ScheduleResolveAgent {
                    session_id: "saved".into()
                },
                |_| async { Err("fallback".into()) }
            )
            .await
            .is_err()
    );
    h.prompt("saved", "create after failed reminder").await;
    h.wait("saved").await;
    let restored = h
        .ctx
        .waterfall(
            ScheduleResolveAgent {
                session_id: "saved".into(),
            },
            |_| async { Err("fallback".into()) },
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&restored, &h.agent("saved")));
    assert!(
        resume(&h, "saved")
            .await
            .unwrap_err()
            .to_string()
            .contains("already open")
    );
    h.close().await;
}
#[tokio::test]
async fn releases_reminder_waiting_for_initialization_when_sdk_shuts_down() {
    let h = Env::new().await;
    let (started, pending) = h.ctx.waterfall_with_start(
        ScheduleResolveAgent {
            session_id: "saved".into(),
        },
        |_| async { Err("fallback".into()) },
    );
    started.await;
    h.server.shutdown().await.unwrap();
    let error = match pending.await {
        Err(error) => error,
        Ok(_) => panic!("scheduled resolution unexpectedly succeeded"),
    };
    assert!(error.to_string().contains("shutting down"));
    assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    h.close().await;
}

// T3 RestartContinuation.test.ts covers repeated recovery and avoids reviving settled work.
// Atelier closes an interrupted turn instead of automatically continuing a provider run.
// A second restart must preserve the admitted message and the single repair, without replaying it.
#[tokio::test]
async fn t3_interrupted_turn_repair_and_admitted_message_survive_a_second_restart() {
    let root = tempfile::tempdir().unwrap();
    let id = "twice-reopened";
    seeded(root.path(), id).await;
    let h = Env::persistent(root.path()).await;
    let persistence = h.ctx.get::<SessionPersistenceService>().unwrap();
    let handle = persistence
        .open(&id.into(), SessionAccess::Write, None)
        .await
        .unwrap();
    let events = handle.read(None, None, None).await.unwrap().events;
    let last = events.last().unwrap();
    let mut admitted = serde_json::to_value(
        events
            .iter()
            .find(|e| e.event_type() == "user/message")
            .unwrap(),
    )
    .unwrap();
    admitted["seq"] = json!(last.seq().get() + 1);
    admitted["time"] = json!(last.time() + 1);
    admitted["data"]["id"] = json!("pending-user");
    admitted["data"]["content"][0]["text"] = json!("admitted before crash");
    let mut appended = vec![Arc::new(SessionEvent::from_value(admitted))];
    for (index, (tag, data)) in [
        ("turn/start", json!({"turn":2})),
        ("step/start", json!({"turn":2,"step":1})),
    ]
    .into_iter()
    .enumerate()
    {
        appended.push(Arc::new(SessionEvent::from_value(json!({
            "type":tag,"seq":last.seq().get()+index as u64+2,"time":last.time()+index as i64+2,"data":data
        }))));
    }
    handle.append(&appended, None).await.unwrap();
    handle.flush(None).await.unwrap();
    handle.close().await.unwrap();
    h.initialize().await;
    resume(&h, id).await.unwrap();
    let first = h.agent(id).session().snapshot_events(None, None).to_vec();
    assert!(
        first
            .iter()
            .any(|e| e.event_type() == "user/message" && e.data()["id"] == "pending-user")
    );
    assert_eq!(
        first
            .iter()
            .filter(|e| e.event_type() == "turn/end" && e.data()["reason"]["kind"] == "interrupted")
            .count(),
        1
    );
    assert!(lock(&h.model.requests).is_empty());
    h.close().await;

    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    resume(&reopened, id).await.unwrap();
    let second = reopened
        .agent(id)
        .session()
        .snapshot_events(None, None)
        .to_vec();
    assert!(second.starts_with(&first));
    assert_eq!(
        second
            .iter()
            .filter(|e| e.event_type() == "turn/end" && e.data()["reason"]["kind"] == "interrupted")
            .count(),
        1
    );
    assert!(lock(&reopened.model.requests).is_empty());
    reopened.prompt(id, "continue after recovery").await;
    reopened.wait(id).await;
    let events = reopened.agent(id).session().snapshot_events(None, None);
    let last = events
        .iter()
        .rev()
        .find(|e| e.event_type() == "turn/end")
        .unwrap();
    assert_eq!(last.data()["turn"], 3);
    assert_eq!(last.data()["reason"]["kind"], "completed");
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type() == "user/message" && e.data()["id"] == "pending-user")
            .count(),
        1
    );
    reopened.close().await;
}

// T3 ThreadLaunchService.test.ts provisions independent threads concurrently. Atelier restores
// existing sessions rather than replaying T3 launch commands: an attaching session must not
// block a different restoration, and input queued against it must enter exactly its own history.
#[tokio::test]
async fn t3_slow_restoration_keeps_queued_input_isolated_from_another_reopened_session() {
    let root = tempfile::tempdir().unwrap();
    seeded(root.path(), "slow").await;
    seeded(root.path(), "fast").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (e, r) = (entered.clone(), release.clone());
    h.ctx
        .on_serial::<AgentCreated, (), _>(move |event| {
            let (e, r) = (e.clone(), r.clone());
            async move {
                if event.source == SessionStartSource::Resume
                    && event.agent.session().id().as_str() == "slow"
                {
                    e.notify_one();
                    r.acquire().await.unwrap().forget();
                }
                Ok(None)
            }
        })
        .unwrap();
    let server = h.server.clone();
    let slow = tokio::spawn(async move {
        server
            .resume(SessionResumeParams {
                session_id: "slow".into(),
                preserve_model: None,
            })
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    let server = h.server.clone();
    let queued = tokio::spawn(async move {
        server.handle_request("session/prompt", json!({"sessionId":"slow","contentBlocks":[{"type":"text","text":"slow followup"}]})).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), resume(&h, "fast"))
        .await
        .expect("other restore blocked")
        .unwrap();
    h.prompt("fast", "fast followup").await;
    h.wait("fast").await;
    assert!(!slow.is_finished());
    release.add_permits(1);
    slow.await.unwrap().unwrap();
    let receipt = queued.await.unwrap().unwrap();
    assert!(receipt["messageId"].is_string());
    h.wait("slow").await;
    for (id, own, other) in [
        ("slow", "slow followup", "fast followup"),
        ("fast", "fast followup", "slow followup"),
    ] {
        let page = h
            .server
            .handle_request("session/events", json!({"sessionId":id,"limit":1000}))
            .await
            .unwrap();
        let messages: Vec<_> = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "user/message" && e["data"]["content"][0]["text"] == own)
            .collect();
        assert_eq!(messages.len(), 1, "{id}");
        assert!(!page.to_string().contains(other), "{id}");
    }
    h.close().await;
}

// T3 ThreadSearch.test.ts scopes results to the selected project/thread. Atelier's session/list
// exposes exact session and employee filters rather than T3's projection search API.
#[tokio::test]
async fn t3_session_listing_filters_intersect_for_live_and_cold_sessions_without_opening_them() {
    async fn check(h: &Env) {
        for (params, expected) in [
            (json!({"sessionId":"list-a"}), vec!["list-a"]),
            (
                json!({"sessionId":"list-b","employeeId":"default"}),
                vec!["list-b"],
            ),
            (json!({"sessionId":"list-a","employeeId":"other"}), vec![]),
            (json!({"sessionId":"missing"}), vec![]),
            (json!({"employeeId":"other"}), vec![]),
        ] {
            let page = h
                .server
                .handle_request("session/list", params.clone())
                .await
                .unwrap();
            let ids: Vec<_> = page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected, "{params}");
        }
    }
    let root = tempfile::tempdir().unwrap();
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    for id in ["list-a", "list-b"] {
        h.prompt(id, "session content").await;
        h.wait(id).await;
    }
    check(&h).await;
    h.close().await;
    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    check(&reopened).await;
    assert!(reopened.ctx.get::<Agents>().unwrap().list().is_empty());
    assert!(lock(&reopened.model.requests).is_empty());
    reopened.close().await;
}

// T3 ProviderContinuationService.test.ts retries recovery after a failed continuation. Atelier
// retries restoration itself; a failed AgentCreated hook must not strand the write lease or
// silently replace the stored history with a fresh session.
#[tokio::test]
async fn t3_failed_restore_hook_releases_the_session_for_a_history_preserving_retry() {
    let root = tempfile::tempdir().unwrap();
    let original = seeded(root.path(), "retry-restore").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    h.ctx
        .on_serial::<AgentCreated, (), _>(move |event| {
            let count = count.clone();
            async move {
                if event.source == SessionStartSource::Resume
                    && count.fetch_add(1, Ordering::SeqCst) == 0
                {
                    return Err("temporary restore hook failure".into());
                }
                Ok(None)
            }
        })
        .unwrap();
    let failure = resume(&h, "retry-restore").await.unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("temporary restore hook failure"),
        "{failure}"
    );
    assert!(h.ctx.get::<Agents>().unwrap().list().is_empty());
    assert!(lock(&h.model.requests).is_empty());
    resume(&h, "retry-restore").await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let restored = h.agent("retry-restore");
    let events = restored.session().snapshot_events(None, None);
    assert!(events.starts_with(&original));
    assert!(
        events.iter().any(|e| e.event_type() == "user/message"
            && e.data()["content"][0]["text"] == "remember kiwi")
    );
    h.prompt("retry-restore", "continue after failed restore")
        .await;
    h.wait("retry-restore").await;
    assert_eq!(lock(&h.model.requests).len(), 1);
    h.close().await;
}

#[tokio::test]
async fn two_prompts_share_one_gated_restore_and_each_enters_its_history_once() {
    let root = tempfile::tempdir().unwrap();
    let initial = seeded(root.path(), "shared").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let (entered, release, count) = gate(&h);
    let server = h.server.clone();
    let restored = tokio::spawn(async move {
        server
            .resume(SessionResumeParams {
                session_id: "shared".into(),
                preserve_model: None,
            })
            .await
    });
    let deadline = std::time::Duration::from_secs(3);
    tokio::time::timeout(deadline, entered.notified())
        .await
        .unwrap();
    let (a, b) = {
        use std::{future::poll_fn, task::Poll};
        let one = h.prompt("shared", "joined one");
        let two = h.prompt("shared", "joined two");
        tokio::pin!(one, two);
        poll_fn(|cx| {
            assert!(one.as_mut().poll(cx).is_pending());
            assert!(two.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(lock(&h.model.requests).is_empty());
        release.add_permits(1);
        tokio::time::timeout(deadline, async { tokio::join!(one, two) })
            .await
            .unwrap()
    };
    tokio::time::timeout(deadline, restored)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(deadline, h.wait("shared"))
        .await
        .unwrap();

    let events = h.agent("shared").session().snapshot_events(None, None);
    assert!(events.starts_with(&initial));
    for (receipt, text) in [(a, "joined one"), (b, "joined two")] {
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    event.event_type() == "user/message"
                        && event.data()["id"] == receipt["messageId"]
                        && event.data()["content"][0]["text"] == text
                })
                .count(),
            1
        );
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(lock(&h.model.requests).len(), 2);
    drop(events);
    h.close().await;
}

#[tokio::test]
async fn one_failed_restore_does_not_hold_an_independent_session_or_lose_the_failed_history() {
    let root = tempfile::tempdir().unwrap();
    let retry_seed = seeded(root.path(), "retry").await;
    let healthy_seed = seeded(root.path(), "healthy").await;
    let h = Env::persistent(root.path()).await;
    h.initialize().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let failures = attempts.clone();
    h.ctx
        .on_serial::<AgentCreated, (), _>(move |event| {
            let failures = failures.clone();
            async move {
                if event.source == SessionStartSource::Resume
                    && event.agent.session().id().as_str() == "retry"
                    && failures.fetch_add(1, Ordering::SeqCst) == 0
                {
                    return Err("synthetic retryable restore failure".into());
                }
                Ok(None)
            }
        })
        .unwrap();
    let (failed, healthy) = tokio::join!(resume(&h, "retry"), resume(&h, "healthy"));
    assert!(
        failed
            .unwrap_err()
            .to_string()
            .contains("synthetic retryable restore failure")
    );
    healthy.unwrap();
    assert!(
        h.agent("healthy")
            .session()
            .snapshot_events(None, None)
            .starts_with(&healthy_seed)
    );
    h.prompt("healthy", "healthy followup").await;
    h.wait("healthy").await;

    resume(&h, "retry").await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let agent = h.agent("retry");
    assert!(
        agent
            .session()
            .snapshot_events(None, None)
            .starts_with(&retry_seed)
    );
    h.prompt("retry", "retry followup").await;
    h.wait("retry").await;
    assert!(
        !agent.session().snapshot_events(None, None).iter().any(|e| {
            e.event_type() == "user/message" && e.data()["content"][0]["text"] == "healthy followup"
        })
    );
    assert_eq!(lock(&h.model.requests).len(), 2);
    h.close().await;
}

#[tokio::test]
async fn restart_repairs_only_the_unfinished_session_and_preserves_a_user_stop() {
    let root = tempfile::tempdir().unwrap();
    let completed = seeded(root.path(), "recovery-complete").await;
    seeded(root.path(), "recovery-stopped").await;
    seeded(root.path(), "recovery-unfinished").await;

    let env = Env::persistent(root.path()).await;
    let persistence = env.ctx.get::<SessionPersistenceService>().unwrap();
    for (id, stop_reason) in [
        (
            "recovery-stopped",
            Some(json!({"kind":"aborted","reason":{"kind":"user"}})),
        ),
        ("recovery-unfinished", None),
    ] {
        let handle = persistence
            .open(&id.into(), SessionAccess::Write, None)
            .await
            .unwrap();
        let log = handle.read(None, None, None).await.unwrap();
        let last = log.events.last().unwrap();
        let event = |offset, kind: &str, data: Value| {
            Arc::new(SessionEvent::from_value(json!({
                "type":kind,"seq":last.seq().get()+offset,"time":last.time()+offset as i64,"data":data
            })))
        };
        let mut tail = vec![event(1, "turn/start", json!({"turn":2}))];
        if let Some(reason) = stop_reason {
            tail.push(event(2, "turn/end", json!({"turn":2,"reason":reason})));
        }
        handle.append(&tail, None).await.unwrap();
        handle.flush(None).await.unwrap();
        handle.close().await.unwrap();
    }
    env.close().await;

    let mut previous: Vec<Vec<Arc<SessionEvent>>> = Vec::new();
    for _ in 0..2 {
        let env = Env::persistent(root.path()).await;
        env.initialize().await;
        let mut snapshots = Vec::new();
        for (index, (id, last_reason)) in [
            ("recovery-complete", json!({"kind":"completed"})),
            (
                "recovery-stopped",
                json!({"kind":"aborted","reason":{"kind":"user"}}),
            ),
            ("recovery-unfinished", json!({"kind":"interrupted"})),
        ]
        .into_iter()
        .enumerate()
        {
            resume(&env, id).await.unwrap();
            let snapshot = env.agent(id).session().snapshot_events(None, None).to_vec();
            let ends: Vec<_> = snapshot
                .iter()
                .filter(|event| event.event_type() == "turn/end")
                .collect();
            assert_eq!(ends.len(), if index == 0 { 1 } else { 2 }, "{id}");
            assert_eq!(ends.last().unwrap().data()["reason"], last_reason, "{id}");
            if index == 0 {
                assert!(snapshot.starts_with(&completed));
            }
            if let Some(prior) = previous.get(index) {
                assert!(snapshot.starts_with(prior), "{id}");
            }
            snapshots.push(snapshot);
        }
        assert!(lock(&env.model.requests).is_empty());
        previous = snapshots;
        env.close().await;
    }
}

#[tokio::test]
async fn long_cold_pages_keep_their_prefix_when_resume_repairs_one_abandoned_turn() {
    async fn journal(h: &Env, id: &str) -> Vec<Value> {
        let mut after = -1;
        let mut events = Vec::new();
        for _ in 0..64 {
            let page = h
                .server
                .handle_request(
                    "session/events",
                    json!({"sessionId":id,"limit":37,"afterSeq":after}),
                )
                .await
                .unwrap();
            let rows = page["events"].as_array().unwrap();
            let next = page["nextSeq"].as_i64().unwrap();
            if rows.is_empty() {
                assert_eq!(next, after);
                return events;
            }
            assert!(rows.len() <= 37);
            for row in rows {
                after += 1;
                assert_eq!(row["seq"], after);
                events.push(row.clone());
            }
            assert_eq!(next, after);
        }
        panic!("journal paging did not terminate for {id}");
    }

    let root = tempfile::tempdir().unwrap();
    let id = "long-abandoned";
    seeded(root.path(), id).await;
    let h = Env::persistent(root.path()).await;
    let store = h.ctx.get::<SessionPersistenceService>().unwrap();
    let handle = store
        .open(&id.into(), SessionAccess::Write, None)
        .await
        .unwrap();
    let saved = handle.read(None, None, None).await.unwrap().events;
    let last = saved.last().unwrap();
    let mut appended = Vec::new();
    let user_template = serde_json::to_value(
        saved
            .iter()
            .find(|row| row.event_type() == "user/message")
            .unwrap(),
    )
    .unwrap();
    let mut push = |mut row: Value| {
        let offset = appended.len() + 1;
        row["seq"] = json!(last.seq().get() + offset as u64);
        row["time"] = json!(last.time() + offset as i64);
        appended.push(Arc::new(SessionEvent::from_value(row)));
    };
    for turn in 2..=260 {
        push(json!({"type":"turn/start","data":{"turn":turn}}));
        let mut user = user_template.clone();
        user["data"]["id"] = json!(format!("u-{turn}"));
        user["data"]["content"][0]["text"] = json!(format!("Prompt {turn}"));
        push(user);
        push(json!({"type":"turn/end","data":{"turn":turn,"reason":{"kind":"completed"}}}));
    }
    push(json!({"type":"turn/start","data":{"turn":261}}));
    push(json!({"type":"step/start","data":{"turn":261,"step":1}}));
    handle.append(&appended, None).await.unwrap();
    handle.close().await.unwrap();

    h.initialize().await;
    let before = journal(&h, id).await;
    assert_eq!(before.len(), saved.len() + appended.len());
    assert_eq!(before.last().unwrap()["type"], "step/start");
    resume(&h, id).await.unwrap();
    let repaired = journal(&h, id).await;
    assert!(repaired.starts_with(&before));
    let interrupted = repaired[before.len()..]
        .iter()
        .filter(|event| event["type"] == "turn/end")
        .map(|event| {
            (
                event["data"]["turn"].clone(),
                event["data"]["reason"]["kind"].clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(interrupted, [(json!(261), json!("interrupted"))]);
    h.close().await;

    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    assert_eq!(journal(&reopened, id).await, repaired);
    resume(&reopened, id).await.unwrap();
    reopened.prompt(id, "continue after page repair").await;
    reopened.wait(id).await;
    let continued = journal(&reopened, id).await;
    assert!(continued.starts_with(&repaired));
    let last_end = continued
        .iter()
        .rfind(|row| row["type"] == "turn/end")
        .unwrap();
    assert_eq!(last_end["data"]["turn"], 262);
    assert_eq!(last_end["data"]["reason"]["kind"], "completed");
    reopened.close().await;
}
