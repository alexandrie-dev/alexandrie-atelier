//! Window protocol: host handshake, session list/events/cancel, `hoh/*` method table.
mod support;
use futures_util::{FutureExt, future::BoxFuture};
use hoh_error::BoxError;
use hoh_protocol::InitializeParams;
use hoh_sdk_jsonrpc_server::{
    HohPrivilegedApprover, HohRpcMethodRegistry, HohRpcMethods, PrivilegedApprover,
};
use hoh_session::{SessionHeader, SessionId};
use hoh_session_persistence::SessionPersistenceService;
use hoh_session_persistence_jsonl::{JsonlCompression, format::generation_log_path};
use hoh_user_approval::{Approval, ApprovalService};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use support::*;

const KEY: &str = "4242424242424242424242424242424242424242424242424242424242424242";

fn host_params(env: &Env, hoh: Value) -> InitializeParams {
    serde_json::from_value(json!({
        "cwd": env.dir.path(), "provider": "mock", "model": "mock",
        "capabilities": {"approvals": "host"}, "hoh": hoh,
    }))
    .unwrap()
}
async fn host_env() -> Env {
    let env = Env::new().await;
    mount::<ApprovalService>(&env.ctx, json!({})).await;
    env
}
async fn registry(env: &Env) -> Arc<HohRpcMethodRegistry> {
    let registry = Arc::new(HohRpcMethodRegistry::default());
    env.ctx
        .provide::<HohRpcMethods>(registry.clone())
        .await
        .unwrap();
    registry
}
fn message(error: BoxError) -> String {
    error.to_string()
}

#[tokio::test]
async fn host_initialize_confirms_host_approvals_and_installs_the_key_once() {
    let env = host_env().await;
    let result = env
        .server
        .initialize(host_params(
            &env,
            json!({"protocolVersion": 1, "approvalKey": KEY}),
        ))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        json!({
            "serverInfo": {"name": "deepseek-harness-sdk-runtime", "version": "0.0.1"},
            "hoh": {"protocolVersion": 1, "approvals": "host", "promptMemoryScope": true},
        })
    );
    assert!(env.ctx.get::<Approval>().unwrap().host_mode_enabled());
    env.close().await;
}

#[tokio::test]
async fn plain_initialize_keeps_the_sdk_result_and_host_mode_off() {
    let env = host_env().await;
    let result = env.server.initialize(env.params()).await.unwrap();
    assert!(result.hoh.is_none());
    assert!(!env.ctx.get::<Approval>().unwrap().host_mode_enabled());
    env.close().await;
}

#[tokio::test]
async fn repeated_initialize_is_an_error_and_keeps_the_first_key() {
    let env = host_env().await;
    let hoh = json!({"protocolVersion": 1, "approvalKey": KEY});
    env.server
        .initialize(host_params(&env, hoh.clone()))
        .await
        .unwrap();
    let other = json!({"protocolVersion": 1, "approvalKey": "43".repeat(32)});
    for params in [
        host_params(&env, hoh),
        host_params(&env, other),
        env.params(),
    ] {
        let error = message(env.server.initialize(params).await.unwrap_err());
        assert!(error.contains("already initialized"), "{error}");
    }
    env.close().await;
}

#[tokio::test]
async fn concurrent_initialize_lets_exactly_one_win() {
    let env = Env::new().await;
    let (a, b) = tokio::join!(
        env.server.initialize(env.params()),
        env.server.initialize(env.params())
    );
    assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1);
    env.close().await;
}

#[tokio::test]
async fn rejected_host_handshakes_change_nothing_and_never_echo_the_key() {
    let env = host_env().await;
    let bad_keys = [
        "".to_string(),
        "42".repeat(31),
        "00".repeat(32),
        "AB".repeat(32),
    ];
    for key in &bad_keys {
        let params = host_params(&env, json!({"protocolVersion": 1, "approvalKey": key}));
        let error = message(env.server.initialize(params).await.unwrap_err());
        assert!(key.is_empty() || !error.contains(key.as_str()), "{error}");
    }
    let rejected = [
        json!({"protocolVersion": 1}),
        json!({"protocolVersion": 2, "approvalKey": KEY}),
    ];
    for hoh in rejected {
        assert!(env.server.initialize(host_params(&env, hoh)).await.is_err());
    }
    // approvals:"host" without any hoh block
    let no_hoh: InitializeParams = serde_json::from_value(json!({
        "cwd": env.dir.path(), "provider": "mock", "model": "mock",
        "capabilities": {"approvals": "host"},
    }))
    .unwrap();
    assert!(env.server.initialize(no_hoh).await.is_err());
    // a key without host approvals
    let key_only: InitializeParams = serde_json::from_value(json!({
        "cwd": env.dir.path(), "provider": "mock", "model": "mock",
        "hoh": {"protocolVersion": 1, "approvalKey": KEY},
    }))
    .unwrap();
    assert!(env.server.initialize(key_only).await.is_err());
    assert!(!env.ctx.get::<Approval>().unwrap().host_mode_enabled());
    // every failure above left the server ready for a proper handshake
    env.server
        .initialize(host_params(
            &env,
            json!({"protocolVersion": 1, "approvalKey": KEY}),
        ))
        .await
        .unwrap();
    env.close().await;
}

#[tokio::test]
async fn host_initialize_without_the_approval_service_fails_closed() {
    let env = Env::new().await;
    let params = host_params(&env, json!({"protocolVersion": 1, "approvalKey": KEY}));
    let error = message(env.server.initialize(params).await.unwrap_err());
    assert!(error.contains("approval service"), "{error}");
    assert!(
        env.server
            .handle_request("session/list", json!({}))
            .await
            .is_err()
    );
    env.close().await;
}

#[tokio::test]
async fn host_mode_routes_tool_approvals_through_the_window_transport() {
    let env = host_env().await;
    env.server
        .initialize(host_params(
            &env,
            json!({"protocolVersion": 1, "approvalKey": KEY}),
        ))
        .await
        .unwrap();
    let agent = env.open("main").await;
    agent
        .session()
        .append("turn/start", json!({"turn": 1}), None)
        .unwrap();
    env.peer
        .answer(json!({"approvalId": "x", "outcome": "rejected", "mac": "0".repeat(64)}));
    let outcome = env
        .ctx
        .get::<Approval>()
        .unwrap()
        .request(hoh_user_approval::ApprovalRequest::new(agent, "bash"))
        .await
        .unwrap();
    assert_ne!(outcome, hoh_user_approval::ApprovalOutcome::AllowedOnce);
    assert_eq!(lock(&env.peer.requests)[0].0, "approval/request");
    assert_eq!(env.peer.events("approval.pending").len(), 1);
    env.close().await;
}

async fn chat(env: &Env, id: &str, text: &str) {
    env.prompt(id, text).await;
    env.wait(id).await;
}

#[tokio::test]
async fn session_events_pages_by_seq_and_matches_the_live_notifications() {
    let env = Env::new().await;
    env.initialize().await;
    chat(&env, "s1", "hello window").await;
    let streamed: Vec<Value> = env
        .peer
        .events("session.event")
        .iter()
        .map(|n| n["event"].clone())
        .collect();
    let mut all = Vec::new();
    let mut after = Value::Null;
    loop {
        let mut params = json!({"sessionId": "s1", "limit": 2});
        if !after.is_null() {
            params["afterSeq"] = after.clone();
        }
        let page = env
            .server
            .handle_request("session/events", params)
            .await
            .unwrap();
        let events = page["events"].as_array().unwrap().clone();
        assert!(page["hasMore"].is_boolean());
        if events.is_empty() {
            assert_eq!(page["nextSeq"], after.as_i64().unwrap_or(-1));
            assert_eq!(page["hasMore"], json!(false));
            break;
        }
        if page["hasMore"] == true {
            assert!(
                !events.is_empty(),
                "a continuing page must advance its cursor"
            );
        }
        assert!(events.len() <= 2);
        assert_eq!(page["nextSeq"], events.last().unwrap()["seq"]);
        after = page["nextSeq"].clone();
        all.extend(events);
        if page["hasMore"] == false {
            break;
        }
    }
    assert_eq!(all, streamed);
    assert_eq!(all[0]["seq"], 0);
    let tail = env
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "s1", "tail": true, "limit": 2}),
        )
        .await
        .unwrap();
    assert_eq!(tail["events"], json!(&all[all.len() - 2..]));
    assert_eq!(tail["nextSeq"], all.last().unwrap()["seq"]);

    env.close().await;
}

// T3 threadHistoryPaging.test.ts: a cursor must remain stable when newer items append.
// Atelier exposes an exclusive sequence cursor rather than T3's timeline identity cursor.
#[tokio::test]
async fn session_events_cursor_survives_new_turn_and_store_reopen() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "history", "first turn").await;
    let first = env
        .server
        .handle_request(
            "session/events",
            json!({
                "sessionId": "history", "limit": 2
            }),
        )
        .await
        .unwrap();
    let prefix = first["events"].as_array().unwrap().clone();
    assert_eq!(prefix.len(), 2);
    let cursor = first["nextSeq"].clone();
    chat(&env, "history", "newer turn").await;
    let full = env
        .server
        .handle_request(
            "session/events",
            json!({
                "sessionId": "history", "limit": 1000
            }),
        )
        .await
        .unwrap();
    let expected = full["events"].as_array().unwrap().clone();
    assert!(expected.len() > prefix.len());
    env.close().await;

    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    let mut actual = prefix;
    let mut after = cursor;
    loop {
        let page = reopened
            .server
            .handle_request(
                "session/events",
                json!({
                    "sessionId": "history", "limit": 2, "afterSeq": after
                }),
            )
            .await
            .unwrap();
        let events = page["events"].as_array().unwrap();
        if events.is_empty() {
            assert_eq!(page["nextSeq"], after);
            break;
        }
        assert_eq!(page["nextSeq"], events.last().unwrap()["seq"]);
        assert!(page["nextSeq"].as_i64().unwrap() > after.as_i64().unwrap());
        after = page["nextSeq"].clone();
        actual.extend(events.iter().cloned());
        assert!(
            actual.len() <= expected.len(),
            "paging exceeded the stored event count"
        );
    }
    assert_eq!(actual, expected);
    reopened.close().await;
}

// T3 ThreadStream.test.ts handles a client cursor ahead of the stored history.
// Atelier's pull API returns an empty page retaining that cursor instead of a snapshot.
#[tokio::test]
async fn session_events_boundary_cursors_match_live_and_cold_history() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "boundary", "first reply").await;
    let full = env
        .server
        .handle_request(
            "session/events",
            json!({
                "sessionId": "boundary", "limit": 1000
            }),
        )
        .await
        .unwrap();
    let events = full["events"].as_array().unwrap();
    assert!(events.len() > 2);
    let last = full["nextSeq"].as_i64().unwrap();
    env.ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .flush()
        .await
        .unwrap();
    for cold in [false, true] {
        let h = if cold {
            let reopened = Env::persistent(root.path()).await;
            reopened.initialize().await;
            Some(reopened)
        } else {
            None
        };
        let server = h.as_ref().map_or(&env.server, |h| &h.server);
        let initial = server
            .handle_request(
                "session/events",
                json!({
                    "sessionId": "boundary", "limit": 1000, "afterSeq": -1
                }),
            )
            .await
            .unwrap();
        assert_eq!(initial, full);
        assert_eq!(initial["hasMore"], false);
        let tail = server
            .handle_request(
                "session/events",
                json!({
                    "sessionId": "boundary", "limit": 1000, "tail": true
                }),
            )
            .await
            .unwrap();
        assert_eq!(tail, json!({"events":events,"nextSeq":last}));
        for cursor in [last, last + 100] {
            let page = server
                .handle_request(
                    "session/events",
                    json!({
                        "sessionId": "boundary", "limit": 2, "afterSeq": cursor
                    }),
                )
                .await
                .unwrap();
            assert_eq!(
                page,
                json!({"events": [], "nextSeq": cursor, "hasMore": false})
            );
        }
        if let Some(h) = h {
            h.close().await;
        }
    }
    env.close().await;
}

// T3 ThreadLaunchService.test.ts checks durable initial messages and launch replay.
// A cold reader must keep the first exchange and later turns scoped to their session.
#[tokio::test]
async fn stored_histories_keep_first_exchange_and_do_not_mix_sessions() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "one", "one first").await;
    chat(&env, "two", "two first").await;
    chat(&env, "one", "one second").await;
    let mut saved = Vec::new();
    for id in ["one", "two"] {
        saved.push(
            env.server
                .handle_request(
                    "session/events",
                    json!({
                        "sessionId": id, "limit": 1000
                    }),
                )
                .await
                .unwrap(),
        );
    }
    env.close().await;
    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    for (id, expected, present, absent) in [
        ("one", &saved[0], "one first", "two first"),
        ("two", &saved[1], "two first", "one first"),
    ] {
        let page = reopened
            .server
            .handle_request(
                "session/events",
                json!({
                    "sessionId": id, "limit": 1000
                }),
            )
            .await
            .unwrap();
        assert_eq!(&page, expected);
        let text = page.to_string();
        assert!(text.contains(present));
        assert!(text.contains("answer"));
        assert!(!text.contains(absent));
    }
    reopened.close().await;
}

#[tokio::test]
async fn session_events_rejects_bad_arguments_and_unknown_sessions() {
    let env = Env::new().await;
    assert!(
        env.server
            .handle_request("session/events", json!({"sessionId": "s", "limit": 1}))
            .await
            .unwrap_err()
            .to_string()
            .contains("not initialized")
    );
    env.initialize().await;
    chat(&env, "s1", "x").await;
    for params in [
        json!({"sessionId": "s1", "limit": 0}),
        json!({"sessionId": "s1", "limit": 1001}),
        json!({"sessionId": "s1", "limit": 1.5}),
        json!({"sessionId": "s1", "limit": "2"}),
        json!({"sessionId": "s1", "limit": 5, "afterSeq": 1.5}),
        json!({"sessionId": "s1", "limit": 5, "afterSeq": "1"}),
        json!({"sessionId": "s1", "limit": 5, "tail": "true"}),
        json!({"sessionId": "s1", "limit": 5, "afterSeq": -2}),
        json!({"sessionId": "s1", "limit": 5, "afterSeq": 0, "tail": true}),
        json!({"sessionId": "s1"}),
        json!({"limit": 5}),
    ] {
        let error = env.server.handle_request("session/events", params).await;
        assert!(error.is_err());
    }
    let error = env
        .server
        .handle_request("session/events", json!({"sessionId": "nope", "limit": 5}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown SDK session"), "{error}");
    env.close().await;
}

#[tokio::test]
async fn session_list_covers_live_and_stored_sessions_with_titles_and_filter() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "older", "first question\nsecond line").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    chat(&env, "newer", "another topic").await;
    let list = env
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["id"], "newer");
    assert_eq!(sessions[0]["title"], "another topic");
    assert_eq!(sessions[1]["id"], "older");
    assert_eq!(sessions[1]["title"], "first question");
    assert!(
        sessions[0]["updatedAt"].as_u64().unwrap() >= sessions[1]["updatedAt"].as_u64().unwrap()
    );
    assert_eq!(sessions[0]["employeeId"], "default");
    env.server
        .handle_request(
            "session/chat-title/set",
            json!({"sessionId":"older","chatTitle":{"kind":"manual","title":"Renamed chat"}}),
        )
        .await
        .unwrap();
    let older = env.open("older").await;
    hoh_session::append_plugin_record(
        older.session(),
        "plugin:external-harness/title-route",
        json!({"sessionId": "older"}),
    )
    .unwrap();
    let renamed = env
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(renamed["sessions"][0], sessions[0]);
    assert_eq!(renamed["sessions"][1]["id"], "older");
    assert_eq!(renamed["sessions"][1]["title"], "Renamed chat");
    assert_eq!(
        renamed["sessions"][1]["updatedAt"],
        sessions[1]["updatedAt"]
    );
    let none = env
        .server
        .handle_request("session/list", json!({"employeeId": "someone"}))
        .await
        .unwrap();
    assert_eq!(none, json!({"sessions": [], "inventoryComplete": false}));
    let some = env
        .server
        .handle_request("session/list", json!({"employeeId": "default"}))
        .await
        .unwrap();
    assert_eq!(some["sessions"].as_array().unwrap().len(), 2);
    assert!(
        env.server
            .handle_request("session/list", json!({"employeeId": null}))
            .await
            .is_err()
    );
    env.close().await;

    // A fresh process over the same store lists and replays sessions it has not opened.
    let again = Env::persistent(root.path()).await;
    again.initialize().await;
    let list = again
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(list["sessions"], renamed["sessions"]);
    assert_eq!(list["inventoryComplete"], true);
    assert!(list["inventoryGeneration"].as_u64().is_some());
    let page = again
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "older", "limit": 1000}),
        )
        .await
        .unwrap();
    assert!(
        page["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "user/message")
    );
    let tail = again
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "older", "limit": 2, "tail": true}),
        )
        .await
        .unwrap();
    let events = page["events"].as_array().unwrap();
    assert_eq!(tail["events"], json!(&events[events.len() - 2..]));
    let cached_list = again
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(cached_list["sessions"], list["sessions"]);
    assert_eq!(cached_list["inventoryComplete"], true);
    assert!(cached_list["inventoryGeneration"].as_u64() > list["inventoryGeneration"].as_u64());
    let fast = again
        .server
        .handle_request("session/list", json!({"headersOnly": true}))
        .await
        .unwrap();
    assert_eq!(fast["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(fast["inventoryComplete"], true);
    again.close().await;
}

#[tokio::test]
async fn session_list_and_readable_neighbor_survive_an_unsupported_stored_header() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "healthy", "A saved conversation").await;
    env.ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .flush()
        .await
        .unwrap();

    let mut broken = SessionHeader::new(SessionId::from("future-format"), 1000);
    broken.cwd = Some(env.dir.path().to_string_lossy().into_owned());
    let mut header = serde_json::to_value(broken).unwrap();
    header["version"] = 99.into();
    let path = generation_log_path(
        &root.path().to_string_lossy(),
        Some(env.dir.path().to_string_lossy().as_ref()),
        &SessionId::from("future-format"),
        99,
        JsonlCompression::None,
    )
    .unwrap();
    tokio::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&header).unwrap()),
    )
    .await
    .unwrap();

    let listed = env
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(listed["sessions"][0]["id"], "healthy");
    assert!(
        listed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["id"] == "future-format" && issue["state"] == "unsupported-format"
            })
    );
    let serialized = listed.to_string();
    assert!(!serialized.contains(root.path().to_string_lossy().as_ref()));
    let events = env
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "healthy", "limit": 100}),
        )
        .await
        .unwrap();
    assert!(
        events["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
    );
    env.close().await;
}

#[tokio::test]
async fn session_list_preserves_window_titles_across_restart() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    for id in ["pending", "named", "legacy", "legacy-named"] {
        chat(&env, id, "Original prompt excerpt").await;
    }
    let legacy = env.open("legacy-named").await;
    let legacy_seq = hoh_session::append_plugin_record(
        legacy.session(),
        "plugin:hoh-window/chat-title",
        json!({"kind": "manual", "title": "Legacy title"}),
    )
    .unwrap()
    .get();
    hoh_session::append_plugin_record(
        legacy.session(),
        "plugin:hoh-window/chat-title",
        json!({"sessionId": "other", "kind": "manual", "title": "Foreign title"}),
    )
    .unwrap();
    let mut saved_seqs = std::collections::HashMap::from([("legacy-named", legacy_seq)]);
    for (id, kind, title, applied) in [
        ("pending", "pending", "New chat", true),
        ("pending", "pending", "Different placeholder", false),
        ("named", "pending", "New chat", true),
        ("named", "automatic", "Generated title", true),
        ("named", "manual", "Manual title", true),
        ("named", "automatic", "Late title", false),
    ] {
        let result = env
            .server
            .handle_request(
                "session/chat-title/set",
                json!({
                    "sessionId": id, "chatTitle": {"kind": kind, "title": title}
                }),
            )
            .await
            .unwrap();
        assert_eq!(result["applied"], applied);
        if applied {
            assert_eq!(result["chatTitle"], json!({"kind": kind, "title": title}));
            saved_seqs.insert(id, result["seq"].as_u64().unwrap());
        }
    }
    env.close().await;

    let again = Env::persistent(root.path()).await;
    again.initialize().await;
    let list = again
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    for (id, title, kind) in [
        ("pending", "New chat", Some("pending")),
        ("named", "Manual title", Some("manual")),
        ("legacy", "Original prompt excerpt", None),
        ("legacy-named", "Legacy title", Some("manual")),
    ] {
        let summary = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|summary| summary["id"] == id)
            .unwrap();
        assert_eq!(summary["title"], title);
        assert_eq!(summary["chatTitleRead"], true);
        assert_eq!(summary["chatTitle"]["kind"].as_str(), kind);
        assert_eq!(
            summary["chatTitleSeq"].as_u64(),
            saved_seqs.get(id).copied()
        );
    }
    again.close().await;
}

#[tokio::test]
async fn title_cancellation_guards_the_journal_commit() {
    let env = Env::new().await;
    let registry = registry(&env).await;
    env.initialize().await;
    chat(&env, "title-cancel", "Original prompt excerpt").await;
    let set = |title, cancellation_id| {
        env.server.handle_request(
            "session/chat-title/set",
            json!({
                "sessionId": "title-cancel",
                "chatTitle": {"kind": "manual", "title": title},
                "cancellationId": cancellation_id,
            }),
        )
    };
    let token = registry.title_token("cancelled");
    registry.cancel_title("cancelled".into());
    assert!(token.is_cancelled());
    assert!(message(set("Cancelled result", "cancelled").await.unwrap_err()).contains("cancelled"));
    let saved = set("Committed title", "committed").await.unwrap();
    registry.cancel_title("committed".into());
    let events = env
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "title-cancel", "limit": 100}),
        )
        .await
        .unwrap();
    let titles = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "plugin:hoh-window/chat-title")
        .collect::<Vec<_>>();
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0]["seq"], saved["seq"]);
    assert_eq!(titles[0]["data"]["sessionId"], "title-cancel");
    assert_eq!(titles[0]["data"]["title"], "Committed title");
    let edited = env.server.handle_request(
        "session/chat-title/set",
        json!({"sessionId":"title-cancel","chatTitle":{"kind":"manual","title":"Edited title"}}),
    ).await.unwrap();
    let stale = env
        .server
        .handle_request(
            "session/chat-title/set",
            json!({
                "sessionId":"title-cancel",
                "chatTitle":{"kind":"manual","title":"Stale regeneration"},
                "cancellationId":"stale",
                "expectedSeq":saved["seq"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(stale["applied"], false);
    assert_eq!(stale["chatTitle"], edited["chatTitle"]);
    assert_eq!(stale["seq"], edited["seq"]);
    env.close().await;
}

#[tokio::test]
async fn session_list_and_events_read_the_saved_log_while_another_process_holds_its_write_lease() {
    let root = tempfile::tempdir().unwrap();
    let holder = Env::persistent(root.path()).await;
    holder.initialize().await;
    chat(&holder, "stopped", "Count from 1 to 500").await;
    chat(&holder, "unrelated", "Discuss a different topic").await;
    let title = holder.server.handle_request(
        "session/chat-title/set",
        json!({"sessionId": "stopped", "chatTitle": {"kind": "manual", "title": "Saved counting notes"}}),
    ).await.unwrap();
    holder
        .ctx
        .get::<SessionPersistenceService>()
        .unwrap()
        .flush()
        .await
        .unwrap();

    let observer = Env::persistent(root.path()).await;
    observer.initialize().await;
    let resume = observer
        .server
        .handle_request("session/resume", json!({"sessionId": "stopped"}))
        .await
        .unwrap_err();
    assert!(
        resume
            .to_string()
            .starts_with("SESSION_WRITE_LEASE_UNAVAILABLE: "),
        "{resume}"
    );
    let rename = observer.server.handle_request(
        "session/chat-title/set",
        json!({"sessionId": "stopped", "chatTitle": {"kind": "manual", "title": "Counting notes"}}),
    ).await.unwrap_err();
    assert!(
        rename
            .to_string()
            .starts_with("SESSION_WRITE_LEASE_UNAVAILABLE: "),
        "{rename}"
    );

    let list = observer
        .server
        .handle_request("session/list", json!({"sessionId": "stopped"}))
        .await
        .unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["sessions"][0]["id"], "stopped");
    assert_eq!(list["sessions"][0]["title"], "Saved counting notes");
    assert_eq!(list["sessions"][0]["chatTitleRead"], true);
    assert_eq!(list["sessions"][0]["chatTitleSeq"], title["seq"]);
    let page = observer
        .server
        .handle_request(
            "session/events",
            json!({"sessionId": "stopped", "limit": 1000}),
        )
        .await
        .unwrap();
    assert!(
        page["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "user/message")
    );

    holder.close().await;
    observer
        .server
        .handle_request("session/resume", json!({"sessionId": "stopped"}))
        .await
        .unwrap();
    observer.close().await;
}

#[tokio::test]
async fn session_cancel_ends_the_running_turn_and_reports_unknown_sessions() {
    let env = Env::new().await;
    env.initialize().await;
    *lock(&env.model.gate) = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    env.prompt("busy", "long task").await;
    env.model.entered.notified().await;
    let result = env
        .server
        .handle_request("session/cancel", json!({"sessionId": "busy"}))
        .await
        .unwrap();
    assert_eq!(result, json!({}));
    let _ = env
        .server
        .handle_request("session/wait", json!({"sessionId": "busy"}))
        .await;
    let agent = env.agent("busy");
    let end = agent
        .session()
        .snapshot_events(None, None)
        .iter()
        .rev()
        .find(|e| e.event_type() == "turn/end")
        .cloned()
        .expect("turn/end");
    assert_eq!(
        end.data()["reason"],
        json!({"kind": "aborted", "reason": {"kind": "user"}})
    );
    for params in [json!({"sessionId": "nope"}), json!({})] {
        assert!(
            env.server
                .handle_request("session/cancel", params)
                .await
                .is_err()
        );
    }
    env.close().await;
}

#[tokio::test]
async fn hoh_methods_dispatch_to_registered_handlers_only() {
    let env = Env::new().await;
    let registry = registry(&env).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let _guard = registry
        .register(&env.ctx, "hoh/employee/list", move |params| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(params);
                Ok(json!({"ok": true}))
            }
        })
        .unwrap();
    assert!(
        env.server
            .handle_request("hoh/employee/list", json!({}))
            .await
            .unwrap_err()
            .to_string()
            .contains("not initialized")
    );
    env.initialize().await;
    assert_eq!(
        env.server
            .handle_request("hoh/employee/list", json!({"x": 1}))
            .await
            .unwrap(),
        json!({"ok": true})
    );
    assert_eq!(*seen.lock().unwrap(), vec![json!({"x": 1})]);
    let unknown = env
        .server
        .handle_request("hoh/task/list", json!({}))
        .await
        .unwrap_err();
    assert!(unknown.to_string().contains("unknown HoH method"));
    env.close().await;
}

#[tokio::test]
async fn registry_refuses_undeclared_and_duplicate_methods_and_unregisters_on_dispose() {
    let env = Env::new().await;
    let registry = registry(&env).await;
    let ok = |_: Value| async { Ok::<_, BoxError>(json!({})) };
    assert!(registry.register(&env.ctx, "hoh/not/declared", ok).is_err());
    assert!(registry.register(&env.ctx, "session/list", ok).is_err());
    let guard = registry.register(&env.ctx, "hoh/task/list", ok).unwrap();
    assert!(registry.register(&env.ctx, "hoh/task/list", ok).is_err());
    env.initialize().await;
    env.server
        .handle_request("hoh/task/list", json!({}))
        .await
        .unwrap();
    guard.dispose().await;
    assert!(
        env.server
            .handle_request("hoh/task/list", json!({}))
            .await
            .is_err()
    );
    env.close().await;
}

/// HOH-40: the one `session/prompt` listener hears each prompt's session, the id of the message
/// it queued and the whole params (the window's `effort`, which the server itself does not read),
/// until it is disposed; text queries also notify it before the prompt is queued.
#[tokio::test]
async fn a_prompt_listener_hears_the_params_of_every_prompt() {
    let env = Env::new().await;
    let registry = registry(&env).await;
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = heard.clone();
    let guard = registry
        .on_prompt(&env.ctx, move |session, message, params| {
            log.lock().unwrap().push((
                session.to_owned(),
                message.to_owned(),
                params["effort"].clone(),
            ));
        })
        .unwrap();
    assert!(registry.on_prompt(&env.ctx, |_, _, _| {}).is_err());
    env.initialize().await;
    let prompt = |effort: &str| {
        json!({
            "sessionId": "s1",
            "contentBlocks": [{"type": "text", "text": "hi"}],
            "effort": effort,
        })
    };
    let receipt = env
        .server
        .handle_request("session/prompt", prompt("high"))
        .await
        .unwrap();
    env.wait("s1").await;
    let message = receipt["messageId"].as_str().unwrap().to_owned();
    assert_eq!(
        *heard.lock().unwrap(),
        vec![("s1".to_owned(), message, json!("high"))]
    );
    env.server
        .handle_request(
            "session/query",
            json!({"sessionId": "s1", "contentBlocks": [{"type": "text", "text": "hi"}]}),
        )
        .await
        .unwrap();
    env.wait("s1").await;
    assert_eq!(heard.lock().unwrap().len(), 2);
    guard.dispose().await;
    env.server
        .handle_request("session/prompt", prompt("max"))
        .await
        .unwrap();
    env.wait("s1").await;
    assert_eq!(heard.lock().unwrap().len(), 2);
    env.close().await;
}

#[tokio::test]
async fn invalid_interaction_mode_is_rejected_before_session_message_and_listener() {
    let env = Env::new().await;
    let registry = registry(&env).await;
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = heard.clone();
    let _guard = registry
        .on_prompt(&env.ctx, move |session, message, _| {
            log.lock()
                .unwrap()
                .push((session.to_owned(), message.to_owned()));
        })
        .unwrap();
    env.initialize().await;
    for interaction_mode in [json!("future-mode"), Value::Null] {
        let result = env
            .server
            .handle_request(
                "session/prompt",
                json!({
                    "sessionId":"invalid-mode-session",
                    "contentBlocks":[{"type":"text","text":"must not be stored"}],
                    "interactionMode":interaction_mode,
                }),
            )
            .await;
        assert!(result.is_err());
    }
    assert!(heard.lock().unwrap().is_empty());
    let listed = env
        .server
        .handle_request("session/list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"], json!([]));
    env.close().await;
}

struct Approver(Mutex<Vec<String>>, bool);
impl PrivilegedApprover for Approver {
    fn approve(&self, method: &str, _: &Value) -> BoxFuture<'static, Result<(), BoxError>> {
        self.0.lock().unwrap().push(method.into());
        let allow = self.1;
        async move {
            if allow {
                Ok(())
            } else {
                Err("rejected by the user".into())
            }
        }
        .boxed()
    }
}

#[tokio::test]
async fn privileged_methods_fail_closed_without_host_and_wait_for_the_approver_with_it() {
    // Without host approvals the new hoh/* surface refuses privileged calls outright.
    let plain = Env::new().await;
    let table = registry(&plain).await;
    let calls = Arc::new(Mutex::new(0));
    let counter = calls.clone();
    let _guard = table
        .register(&plain.ctx, "hoh/model/key/set", move |_| {
            let counter = counter.clone();
            async move {
                *counter.lock().unwrap() += 1;
                Ok(json!({}))
            }
        })
        .unwrap();
    plain.initialize().await;
    let refused = plain
        .server
        .handle_request("hoh/model/key/set", json!({"apiKey": "k", "baseUrl": "u"}))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("host approvals"), "{refused}");
    assert_eq!(*calls.lock().unwrap(), 0);
    plain.close().await;

    // Host mode: no approver mounted -> refused; approver says no -> refused; yes -> runs.
    let env = host_env().await;
    let table = registry(&env).await;
    let counter = calls.clone();
    let _guard = table
        .register(&env.ctx, "hoh/model/key/set", move |_| {
            let counter = counter.clone();
            async move {
                *counter.lock().unwrap() += 1;
                Ok(json!({}))
            }
        })
        .unwrap();
    env.server
        .initialize(host_params(
            &env,
            json!({"protocolVersion": 1, "approvalKey": KEY}),
        ))
        .await
        .unwrap();
    let args = json!({"apiKey": "k", "baseUrl": "u"});
    assert!(
        env.server
            .handle_request("hoh/model/key/set", args.clone())
            .await
            .is_err()
    );
    let no = Arc::new(Approver(Mutex::default(), false));
    let denied = env
        .ctx
        .provide::<HohPrivilegedApprover>(no.clone())
        .await
        .unwrap();
    assert!(
        env.server
            .handle_request("hoh/model/key/set", args.clone())
            .await
            .is_err()
    );
    assert_eq!(*calls.lock().unwrap(), 0);
    drop(denied);
    env.close().await;

    let env = host_env().await;
    let table = registry(&env).await;
    let counter = calls.clone();
    let _guard = table
        .register(&env.ctx, "hoh/model/key/set", move |_| {
            let counter = counter.clone();
            async move {
                *counter.lock().unwrap() += 1;
                Ok(json!({}))
            }
        })
        .unwrap();
    let yes = Arc::new(Approver(Mutex::default(), true));
    env.ctx
        .provide::<HohPrivilegedApprover>(yes.clone())
        .await
        .unwrap();
    env.server
        .initialize(host_params(
            &env,
            json!({"protocolVersion": 1, "approvalKey": KEY}),
        ))
        .await
        .unwrap();
    env.server
        .handle_request("hoh/model/key/set", args)
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), 1);
    // The legacy SDK method is gated the same way in host mode.
    env.server
        .handle_request(
            "session/working-directory/set",
            json!({"sessionId": "w", "path": "."}),
        )
        .await
        .unwrap();
    assert_eq!(
        *yes.0.lock().unwrap(),
        vec!["hoh/model/key/set", "session/working-directory/set"]
    );
    env.close().await;
}

/// `session/cancel` abandons the model request in flight; the next prompt is a turn of its own
/// with its own request and answer (the first request's late text is never delivered).
#[tokio::test]
async fn the_prompt_after_a_cancel_makes_its_own_model_request() {
    let env = Env::new().await;
    env.initialize().await;
    lock(&env.model.texts).extend(["late text".to_owned(), "fresh text".to_owned()]);
    *lock(&env.model.gate) = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    env.prompt("c", "slow").await;
    env.model.entered.notified().await;
    env.server
        .handle_request("session/cancel", json!({"sessionId": "c"}))
        .await
        .unwrap();
    let _ = env
        .server
        .handle_request("session/wait", json!({"sessionId": "c"}))
        .await;
    chat(&env, "c", "again").await;
    assert_eq!(lock(&env.model.requests).len(), 2);
    let texts: Vec<String> = env
        .agent("c")
        .session()
        .snapshot_events(None, None)
        .iter()
        .filter(|e| e.event_type() == "assistant/message")
        .map(|e| {
            e.data()["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(texts, ["fresh text"]);
    env.close().await;
}

#[tokio::test]
async fn session_delete_moves_history_to_trash_and_is_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "delete-me", "keep the whole history").await;
    let store = env.ctx.get::<SessionPersistenceService>().unwrap();
    store.flush().await.unwrap();
    let snap = store
        .stat(&"delete-me".into(), None)
        .await
        .unwrap()
        .unwrap();
    let log = std::path::PathBuf::from(&snap.location.unwrap().path);
    let dir = log.parent().unwrap();
    tokio::fs::write(dir.join("attachment.dat"), b"keep")
        .await
        .unwrap();
    env.server
        .handle_request("session/delete", json!({"sessionId":"delete-me"}))
        .await
        .unwrap();
    assert!(
        env.server
            .handle_request("session/list", json!({}))
            .await
            .unwrap()["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mut trash = tokio::fs::read_dir(root.path().join("trash"))
        .await
        .unwrap();
    let entry = trash.next_entry().await.unwrap().unwrap();
    assert_eq!(
        tokio::fs::read(entry.path().join("attachment.dat"))
            .await
            .unwrap(),
        b"keep"
    );
    assert!(entry.path().join(log.file_name().unwrap()).is_file());
    env.server
        .handle_request("session/delete", json!({"sessionId":"delete-me"}))
        .await
        .unwrap();
    assert!(trash.next_entry().await.unwrap().is_none());
    env.close().await;
    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    assert!(
        reopened
            .server
            .handle_request("session/list", json!({}))
            .await
            .unwrap()["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    reopened
        .server
        .handle_request("session/delete", json!({"sessionId":"delete-me"}))
        .await
        .unwrap();
    let deleted = reopened
        .server
        .handle_request("session/trash/list", json!({}))
        .await
        .unwrap();
    let trash_id = deleted["entries"][0]["entryId"].as_str().unwrap();
    assert_eq!(deleted["entries"][0]["id"], "delete-me");
    let restore = || {
        reopened
            .server
            .handle_request("session/trash/restore", json!({"entryId":trash_id}))
    };

    tokio::fs::create_dir(dir).await.unwrap();
    let destination_marker = dir.join("do-not-overwrite");
    tokio::fs::write(&destination_marker, b"existing")
        .await
        .unwrap();
    assert!(restore().await.is_err());
    assert_eq!(
        tokio::fs::read(&destination_marker).await.unwrap(),
        b"existing"
    );
    assert_eq!(
        tokio::fs::read(entry.path().join("attachment.dat"))
            .await
            .unwrap(),
        b"keep"
    );

    tokio::fs::remove_file(destination_marker).await.unwrap();
    tokio::fs::remove_dir(dir).await.unwrap();
    assert_eq!(restore().await.unwrap()["sessionId"], "delete-me");
    let history = reopened
        .server
        .handle_request(
            "session/events",
            json!({"sessionId":"delete-me","limit":1000}),
        )
        .await
        .unwrap();
    assert!(history["events"].as_array().unwrap().iter().any(|entry| {
        entry["type"] == "user/message"
            && entry["data"]["content"][0]["text"] == "keep the whole history"
    }));
    assert_eq!(
        tokio::fs::read(dir.join("attachment.dat")).await.unwrap(),
        b"keep"
    );
    assert!(!entry.path().exists());
    reopened.close().await;
}

#[tokio::test]
async fn session_delete_rejects_running_turn() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *lock(&env.model.gate) = Some(gate.clone());
    env.prompt("busy-delete", "working").await;
    env.model.entered.notified().await;
    let error = env
        .server
        .handle_request("session/delete", json!({"sessionId":"busy-delete"}))
        .await
        .unwrap_err();
    assert!(
        error.to_string().starts_with("CHAT_DELETE_BUSY: "),
        "{error}"
    );
    gate.add_permits(1);
    env.wait("busy-delete").await;
    env.close().await;
}

#[tokio::test]
async fn session_delete_rejects_an_undecided_approval() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    let agent = env.open("approval-delete").await;
    agent
        .session()
        .append("turn/start", json!({"turn":1}), None)
        .unwrap();
    agent
        .session()
        .append(
            "approval/asked",
            json!({"id":"approval-1", "toolName":"Bash"}),
            None,
        )
        .unwrap();
    let failure = env
        .server
        .handle_request("session/delete", json!({"sessionId":"approval-delete"}))
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("waiting"), "{failure}");
    assert_eq!(
        env.server
            .handle_request("session/list", json!({}))
            .await
            .unwrap()["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    agent
        .session()
        .append(
            "approval/decided",
            json!({"id":"approval-1", "outcome":"rejected"}),
            None,
        )
        .unwrap();
    agent
        .session()
        .append(
            "turn/end",
            json!({"turn":1,"reason":{"kind":"completed"}}),
            None,
        )
        .unwrap();
    env.close().await;
}

#[tokio::test]
async fn del2_deleted_id_cannot_be_recreated_by_a_late_prompt() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "gone-del2", "the original conversation").await;
    env.server
        .handle_request("session/delete", json!({"sessionId":"gone-del2"}))
        .await
        .unwrap();
    let result = env
        .server
        .handle_request(
            "session/prompt",
            json!({"sessionId":"gone-del2", "contentBlocks":[{"type":"text","text":"late"}]}),
        )
        .await;
    assert!(result.is_err(), "late prompt recreated the deleted chat");
    env.close().await;
    let reopened = Env::persistent(root.path()).await;
    reopened.initialize().await;
    let after_restart = reopened.server.handle_request("session/prompt", json!({"sessionId":"gone-del2", "contentBlocks":[{"type":"text","text":"late after restart"}]})).await;
    assert!(
        after_restart.is_err(),
        "deleted ID must remain reserved after restart"
    );
    reopened.close().await;
}

#[tokio::test]
async fn del2_failed_trash_keeps_the_session_usable() {
    let root = tempfile::tempdir().unwrap();
    let env = Env::persistent(root.path()).await;
    env.initialize().await;
    chat(&env, "rollback-del2", "first").await;
    tokio::fs::write(root.path().join("trash"), b"not a directory")
        .await
        .unwrap();
    assert!(
        env.server
            .handle_request("session/delete", json!({"sessionId":"rollback-del2"}))
            .await
            .is_err()
    );
    let result = env
        .server
        .handle_request(
            "session/prompt",
            json!({"sessionId":"rollback-del2", "contentBlocks":[{"type":"text","text":"second"}]}),
        )
        .await;
    assert!(
        result.is_ok(),
        "chat must remain usable after the failed move: {result:?}"
    );
    env.wait("rollback-del2").await;
    env.close().await;
}

#[tokio::test]
async fn del2_deletion_reservation_blocks_direct_followup_and_releases_on_rollback() {
    let env = Env::new().await;
    env.initialize().await;
    let agent = env.open("reservation-del2").await;
    agent
        .reserve_deletion()
        .expect("idle session can be reserved");
    let message = || {
        hoh_llm::create_user_message(hoh_llm::NewUserMessage {
            content: vec![hoh_llm::ContentBlock::text("scheduler message")],
            source: hoh_llm::MessageSource::new("user"),
        })
    };
    assert!(
        agent.followup(message()).is_err(),
        "direct scheduler delivery must be refused while deleting"
    );
    agent.release_deletion();
    agent.followup(message()).unwrap();
    env.wait("reservation-del2").await;
    env.close().await;
}
