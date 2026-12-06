use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use hoh_external_harness::{
    AccessMode, AuthState, EndReason, ExternalHarness, HarnessAction, HarnessEvent, HarnessPolicy,
    ItemOutcome, NetworkAccess, PromptImage, PromptParams, SandboxMode, StartParams, Started,
    VersionStatus, code,
};
use hoh_harness_kimi::KimiHarness;
use tempfile::TempDir;

const ID: &str = "kimi-test-session";

fn stub(dir: &Path, executable: &str) -> KimiHarness {
    let path = dir.join(executable);
    std::fs::write(&path, r#"#!/usr/bin/env python3
import json
from pathlib import Path
import sys

def send(record_completion=True, **kwargs):
    if (record_completion and kwargs.get("result", {}).get("stopReason") == "end_turn"
            and not (root / "omit-journal-outcome").exists()):
        import time
        with journal_path.open("a") as journal:
            journal.write(json.dumps({"type":"turn.ended","agentId":"main",
                "time":time.time_ns() // 1_000_000,"durationMs":0,"reason":"completed"},
                separators=(",", ":")) + "\n")
    print(json.dumps(dict(jsonrpc="2.0", **kwargs)), flush=True)

def update(event, **kwargs):
    send(method="session/update", params={"sessionId": session, "update": dict(sessionUpdate=event, **kwargs)})

root = Path(sys.argv[0]).parent
executable = Path(sys.argv[0]).name

def hold_reply(ready, release):
    import time
    (root / ready).touch()
    deadline = time.monotonic() + 5
    while not (root / release).is_file() and time.monotonic() < deadline:
        time.sleep(0.005)
    assert (root / release).is_file()
if sys.argv[1:] == ["web", "--json", "--host", "127.0.0.1", "--port", "0"]:
    if not executable.startswith("with-api"):
        sys.exit(1)
    import time
    (root / "account-helper-launched").touch()
    if executable == "with-api-slow-bootstrap" and (root / "model-catalog-checked").exists():
        (root / "usage-started").touch()
        time.sleep(30)
        sys.exit(1)
    from http.server import HTTPServer, BaseHTTPRequestHandler
    class API(BaseHTTPRequestHandler):
        def do_GET(self):
            assert self.headers["Authorization"] == "Bearer fixture-token"
            if self.path == "/api/v1/config" and (root / "fail-model-config").exists():
                self.send_error(503)
                return
            if self.path == "/api/v1/models" and (root / "fail-models").exists():
                self.send_error(503)
                return
            if self.path == "/api/v1/oauth/usage" and executable == "with-api-slow-shutdown":
                time.sleep(1.8)
            data = {
                "/api/v1/models": {"items": [
                    {"model":"kimi-code/compact","display_name":"Kimi Compact","capabilities":["thinking"],"support_efforts":["low","high"]},
                    {"model":"kimi-code/pro","display_name":"Kimi Pro","capabilities":["always_thinking"],"support_efforts":["high","max"],"default_effort":"max"},
                ]},
                "/api/v1/config": {"default_model":"kimi-code/pro"},
                "/api/v1/providers": {"items":[{"id":"managed:kimi-code","status":"connected"}]},
                "/api/v1/oauth/usage": {"kind":"ok","quota":{"usages":{
                    "limit5h":{"usedRatio":1,"resetAt":"2030-01-01T05:00:00Z"},
                    "limit7d":{"usedRatio":0.25},
                    "monthTotal":{"usedRatio":0.06},
                }}},
            }
            if self.path == "/api/v1/oauth/usage" and (root / "usage-fixture.json").exists():
                data[self.path]["quota"]["usages"] = json.loads((root / "usage-fixture.json").read_text())
            if self.path == "/api/v1/config" and (root / "account-default-model").exists():
                data[self.path]["default_model"] = (root / "account-default-model").read_text()
            if self.path == "/api/v1/providers" and (root / "no-managed-account").exists():
                data[self.path] = {"items":[]}
            if self.path == "/api/v1/oauth/usage" and (root / "fail-account-usage").exists():
                data[self.path] = {"kind":"unavailable"}
            if self.path == "/api/v1/models" and (root / "model-list.json").exists():
                data[self.path] = {"items":json.loads((root / "model-list.json").read_text())}
            if self.path == "/api/v1/models":
                (root / "model-catalog-checked").touch()
                if executable == "with-api-custom":
                    data[self.path]["items"].append({"model":"model-2","display_name":"Kimi Test 2"})
            self.send_json(data[self.path])
        def do_POST(self):
            assert self.path == "/api/v1/shutdown"
            assert self.headers["Authorization"] == "Bearer fixture-token"
            if executable == "with-api-slow-shutdown":
                time.sleep(5)
            self.send_json({"ok": True})
            self.server.closed = True
        def send_json(self, data):
            payload = json.dumps({"code":0,"data":data}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
    with HTTPServer(("127.0.0.1", 0), API) as server:
        print(json.dumps({"origin":f"http://127.0.0.1:{server.server_port}","token":"fixture-token"}), flush=True)
        server.closed = False
        while not server.closed:
            server.handle_request()
    sys.exit(0)

assert sys.argv[1:] == ["acp"]
(root / "started").touch()
session = "kimi-test-session"
journal_path = root / "journal-home" / "sessions" / "wd_fixture" / session / "agents" / "main" / "wire.jsonl"
journal_path.parent.mkdir(parents=True, exist_ok=True)
catalog = {"configOptions": [
    {"id":"model","currentValue":"model-1","options":[{"value":"model-1","name":"Kimi Test"},{"value":"model-2","name":"Kimi Test 2"}]},
    {"id":"thinking","currentValue":"off","options":[{"value":"off"},{"value":"high"}]},
]}
slow_account_api = executable in ["with-api-slow-bootstrap", "with-api-slow-shutdown"]
if slow_account_api or executable in ["legacy-managed", "legacy-managed-default"]:
    catalog["configOptions"][0]["options"][1]["value"] = "kimi-code/pro"
if executable == "legacy-managed-default":
    catalog["configOptions"][0]["currentValue"] = "kimi-code/pro"
if (root / "opaque-model").exists():
    catalog["configOptions"][0]["options"][1]["value"] = " Model/2:preview "
if executable == "with-api-custom":
    catalog["configOptions"][0]["options"][0]["value"] = "kimi-code/pro"
    catalog["configOptions"][0]["currentValue"] = "kimi-code/pro"
mode = None
pending = None
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    with (root / "acp-methods.jsonl").open("a") as log:
        log.write(json.dumps({"method": method, "params": params}) + "\n")
    result = {}
    if method in ["session/new", "session/resume"] and (root / "reject-setup.json").exists():
        send(id=request["id"], error=json.loads((root / "reject-setup.json").read_text()))
        continue
    if method == "initialize":
        failure = root / "exit-during-initialize"
        if failure.exists():
            if failure.read_text() == "signal":
                import os
                import signal
                os.kill(os.getpid(), signal.SIGTERM)
            sys.exit(7)
        assert params["protocolVersion"] == 1
        assert params["clientCapabilities"] == {}
        result = {"protocolVersion":1,"agentInfo":{"version":"2.7.2" if executable.startswith("with-api") or executable == "api-crash" else "2.5.3"}, "agentCapabilities":{
            "sessionCapabilities":{"resume":{}}, "promptCapabilities":{"image":True}
        }}
        handshake = root / "handshake-variant"
        if handshake.exists():
            if handshake.read_text() == "version":
                result["protocolVersion"] = 2
            else:
                del result["agentCapabilities"]["sessionCapabilities"]["resume"]
        if (root / "string-response-id").exists():
            send(id=str(request["id"]), result=result)
            continue
    elif method == "authenticate":
        assert params["methodId"] == "login"
        if (root / "reject-auth.json").exists():
            send(id=request["id"], error=json.loads((root / "reject-auth.json").read_text()))
            continue
        if Path(sys.argv[0]).name == "signed-out":
            send(id=request["id"], error={"code": -32000, "message": "Authentication required"})
            continue
    elif method == "session/new":
        if (root / "require-login").exists():
            send(id=request["id"], error={"code":-32000, "message":"Authentication required"})
            continue
        (root / "created").touch()
        if executable == "fail-config-once":
            (root / "history").touch()
        assert Path(params["cwd"]).is_absolute()
        assert params["mcpServers"] == []
        result = {"sessionId": session, **catalog}
    elif method == "session/resume":
        if params["sessionId"] != session or not (root / "history").exists():
            send(id=request["id"], error={"code":-32602, "message":"Unknown sessionId: " + params["sessionId"]})
            continue
        update("agent_message_chunk", content={"type":"text", "text":"history replay"})
        if (root / "delay-resume").exists():
            send(method="test/replay-barrier", id="replay-barrier")
            barrier = json.loads(sys.stdin.readline())
            assert barrier["id"] == "replay-barrier" and barrier["error"]["code"] == -32601
            hold_reply("replay-seen", "release-resume")
        result = catalog
    elif method == "session/set_config_option":
        assert params["sessionId"] == session
        rejection = root / "reject-config.json"
        if rejection.exists():
            fixture = json.loads(rejection.read_text())
            if fixture["configId"] == params["configId"]:
                send(id=request["id"], error=fixture["error"])
                continue
        if executable == "fail-config-once" and params["configId"] == "model" and not (root / "failed-once").exists():
            (root / "failed-once").touch()
            send(id=request["id"], error={"code":-32603, "message":"synthetic model configuration failure"})
            continue
        selected = next(item for item in catalog["configOptions"] if item["id"] == params["configId"])
        selected["currentValue"] = params["value"]
        fixture = root / "model-dependent-effort"
        if params["configId"] == "model" and fixture.exists():
            catalog["configOptions"][1]["options"] = [{"value":"off"}, {"value":fixture.read_text()}]
        result = catalog
    elif method == "session/set_mode":
        mode = params["modeId"]
    elif method == "session/prompt":
        assert mode == "auto"
        assert params["prompt"][1:] == [{"type":"image","mimeType":"image/png","data":"aW1n"}]
        if not (root / "relax-config-check").exists():
            assert catalog["configOptions"][0]["currentValue"] == catalog["configOptions"][0]["options"][1]["value"]
            assert catalog["configOptions"][1]["currentValue"] == "high"
        text = params["prompt"][0]["text"]
        if Path(sys.argv[0]).name == "exit-during-prompt":
            sys.exit(0)
        if text in ["journal-complete", "journal-fail", "journal-recover"]:
            import time
            failed = text == "journal-fail"
            record = json.dumps({
                "type": "turn.ended", "agentId": "main",
                "time": time.time_ns() // 1_000_000, "durationMs": 0,
                "reason": "failed" if failed else "completed",
                "error": {"code": "provider.overloaded", "message": "upstream overloaded", "retryable": True}
            }, separators=(",", ":")) + "\n"
            if failed:
                split = len(record) // 2
                with journal_path.open("a") as journal:
                    journal.write(record[:split])
                    journal.flush()
                    send(id=request["id"], result={"stopReason":"end_turn"}, record_completion=False)
                    journal.write(record[split:])
            else:
                with journal_path.open("a") as journal:
                    journal.write(record)
                send(id=request["id"], result={"stopReason":"end_turn"}, record_completion=False)
            continue
        if text.startswith("stop:"):
            (root / "history").touch()
            send(id=request["id"], result={"stopReason":text.removeprefix("stop:")})
            continue
        if text in ["quota", "quota-close", "balance", "balance-reset"]:
            balance = text in ["balance", "balance-reset"]
            send(id=request["id"], error={"code":-32603, "message":"request failed", "data":{
                "name":"APIProviderQuotaExhaustedError",
                "message":"Your credit balance is insufficient." if balance else "You've reached your 5-hour usage limit.",
                **({"resetAt":"2030-01-01T05:00:00Z"} if text == "balance-reset" or not slow_account_api else {}),
            }})
            if text == "quota-close":
                import time
                deadline = time.monotonic() + 2
                while not (root / "usage-started").exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                sys.exit(0)
            continue
        if params["prompt"][0]["text"] == "rate":
            send(id=request["id"], error={"code":429, "message":"Too many concurrent requests"})
            continue
        if params["prompt"][0]["text"] == "wait":
            pending = request["id"]
            update("agent_message_chunk", content={"type":"text","text":"waiting"})
            continue
        if text == "fragmented":
            import time
            frame = json.dumps({
                "jsonrpc":"2.0", "method":"session/update", "params":{
                    "sessionId":session, "update":{
                        "sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"café 🌿"}
                    }
                }
            }, ensure_ascii=False).encode("utf-8") + b"\n"
            boundary = frame.index("🌿".encode("utf-8")) + 1
            sys.stdout.buffer.write(frame[:boundary])
            sys.stdout.buffer.flush()
            time.sleep(0.03)
            sys.stdout.buffer.write(frame[boundary:])
            sys.stdout.buffer.flush()
        if text in ["agent-id-zero", "agent-id-string", "agent-permission"]:
            opaque_id = "provider:opaque request" if text == "agent-id-string" else 0
            rpc_method = "session/request_permission" if text == "agent-permission" else "test/unknown"
            send(method=rpc_method, id=opaque_id, params={})
            reply = json.loads(sys.stdin.readline())
            expected = {"jsonrpc":"2.0", "id":opaque_id}
            if text == "agent-permission":
                expected["result"] = {"outcome":{"outcome":"cancelled"}}
            else:
                expected["error"] = {"code":-32601, "message":"Method not supported by HoH"}
            assert reply == expected and type(reply["id"]) is type(opaque_id)
        if text == "malformed-known-text":
            update("agent_message_chunk", content={"type":"text","text":17})
            update("agent_message_chunk", content={"type":"text"})
            update("agent_message_chunk", content={"type":"text","nested":{"text":"wrong location"}})
        if text == "unknown-update":
            update("future_message_chunk", content={"type":"text","text":"future event"})
            update("agent_message_chunk", content={"type":"future-content","text":"future payload"})
        if text == "blank-line":
            print("  ", flush=True)
        if text == "literal-escaped-unicode":
            update("agent_message_chunk", content={"type":"text","text":r"literal \u03bb"})
            update("agent_message_chunk", content={"type":"text","text":"decoded λ"})
        if text == "literal-replacement":
            update("agent_message_chunk", content={"type":"text","text":"literal �"})
        if text == "invalid-utf8":
            frame = json.dumps({
                "jsonrpc":"2.0", "method":"session/update", "params":{
                    "sessionId":session, "update":{
                        "sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"INVALID_BYTE"}
                    }
                }
            }).encode("utf-8").replace(b"INVALID_BYTE", bytes([255]))
            sys.stdout.buffer.write(frame + b"\n")
            sys.stdout.buffer.flush()
            continue
        if text == "malformed-turn":
            print("not-json", flush=True)
            continue
        if text == "foreign":
            send(method="session/update", params={"sessionId":"other-session", "update":{
                "sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"foreign secret"}}})
        if text == "close-after":
            (root / "history").touch()
            send(id=request["id"], result={"stopReason":"end_turn"})
            sys.exit(0)
        (root / "history").touch()
        update("agent_thought_chunk", content={"type":"text","text":"thinking"})
        update("agent_message_chunk", content={"type":"text","text":"hello"})
        if params["prompt"][0]["text"] == "max-tokens":
            send(id=request["id"], result={"stopReason":"max_tokens"})
            continue
        update("tool_call", toolCallId="tool-1", title="Shell", kind="execute",
               status="pending", rawInput={"command":"pwd"})
        if text in ["status-completed", "status-failed"]:
            update("tool_call_update", toolCallId="tool-1", status=text.removeprefix("status-"))
        else:
            update("tool_call_update", toolCallId="tool-1", status="completed",
                   content=[{"type":"content","content":{"type":"text","text":"project"}}])
        if text == "late-tool-update":
            update("tool_call_update", toolCallId="tool-1", status="failed",
                   content=[{"type":"content","content":{"type":"text","text":"late output"}}])
        result = {"stopReason":"end_turn"}
    elif method == "session/cancel":
        assert "id" not in request and params["sessionId"] == session
        assert pending is not None
        if (root / "delay-cancel").exists():
            update("agent_message_chunk", content={"type":"text","text":"late cancelled output"})
            if (root / "overflow-cancel").exists():
                for index in range(32):
                    update("agent_message_chunk", content={"type":"text","text":f"late text {index}"})
                    update("tool_call", toolCallId=f"late-tool-{index}", title="Shell",
                           kind="execute", status="pending", rawInput={"command":"pwd"})
            hold_reply("cancel-seen", "release-cancel")
        if Path(sys.argv[0]).name == "cancel-without-outcome":
            continue
        if Path(sys.argv[0]).name == "cancel-races-completion":
            import time
            time.sleep(0.25)
            update("agent_message_chunk", content={"type":"text","text":"late partial"})
            send(id=pending, result={"stopReason":"end_turn"})
        elif Path(sys.argv[0]).name == "cancel-rpc-error":
            send(id=pending, error={"code":-32603, "message":"prompt interrupted"})
        else:
            send(id=pending, result={"stopReason":"cancelled"})
        pending = None
        continue
    else:
        raise AssertionError(method)
    send(id=request["id"], result=result)
"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    KimiHarness::new(path).with_journal_home(dir.join("journal-home"))
}

fn params(cwd: &Path) -> StartParams {
    StartParams {
        session_id: "hoh-test".into(),
        cwd: cwd.to_str().unwrap().into(),
        cwd_identity: None,
        model: Some("model-2".into()),
        effort: Some("high".into()),
        service_tier: None,
        interaction_mode: Default::default(),
        policy: HarnessPolicy {
            sandbox: SandboxMode::FullAccess,
            network: NetworkAccess::Allowed,
            ..Default::default()
        },
        managed_delegation: false,
        resume: None,
    }
}

fn prompt(text: &str) -> PromptParams {
    PromptParams {
        turn_id: text.into(),
        text: text.into(),
        images: vec![PromptImage {
            media_type: "image/png".into(),
            data: "aW1n".into(),
            name: None,
        }],
        ..Default::default()
    }
}

async fn next(started: &mut Started) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(5), started.events.recv())
        .await
        .expect("Kimi event timeout")
        .expect("Kimi stream closed")
}

#[tokio::test]
async fn retries_kimi_configuration_in_the_partially_created_native_session() {
    let dir = TempDir::new().unwrap();
    let kimi = stub(dir.path(), "fail-config-once");
    let params = params(dir.path());

    let error = kimi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .err()
        .expect("the first model configuration is rejected");
    assert!(
        error.message.contains("rejected session/set_config_option"),
        "{error:?}"
    );
    assert!(dir.path().join("created").exists());
    assert!(
        dir.path().join("history").exists(),
        "native history is retained"
    );

    let started = kimi
        .start_with_access(params, AccessMode::Full)
        .await
        .expect("retry should resume the saved native session");
    assert!(started.result.resumed);
    assert_eq!(started.result.native_session_id.as_str(), ID);
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn discovers_installation_and_login_without_opening_a_native_session() {
    let dir = TempDir::new().unwrap();
    let missing = KimiHarness::new(dir.path().join("missing"));
    let found = missing.discover().await.unwrap();
    assert!(!found.installed);
    let blocked = dir.path().join("missing");
    std::fs::write(&blocked, "").unwrap();
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o644)).unwrap();
    let found = missing.discover().await.unwrap();
    assert!(found.installed);
    assert!(found.detail.unwrap().contains("Permission denied"));
    let error = missing
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::PERMISSION_DENIED);

    let signed_out = stub(dir.path(), "signed-out");
    let (found, version) = signed_out.discover_with_status().await.unwrap();
    assert_eq!(version, VersionStatus::Supported, "{found:?}");
    assert!(found.installed);
    assert_eq!(found.auth, AuthState::Unauthenticated);
    assert_eq!(found.supported_access_modes, Some(vec![AccessMode::Full]));
    assert!(found.detail.unwrap().contains("kimi login"));

    let kimi = stub(dir.path(), "kimi");
    let (found, version) = kimi.discover_with_status().await.unwrap();
    assert_eq!(version, VersionStatus::Supported, "{found:?}");
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.version.as_deref(), Some("2.5.3"));
    assert_eq!(found.supported_access_modes, Some(vec![AccessMode::Full]));
    assert!(found.models.is_empty());
    assert!(!dir.path().join("created").exists());
}

#[tokio::test]
async fn requires_full_and_rejects_restricted_policy_before_starting_kimi() {
    let dir = TempDir::new().unwrap();
    let kimi = stub(dir.path(), "kimi");
    let mut params = params(dir.path());
    assert_eq!(
        kimi.start_or_resume(params.clone())
            .await
            .err()
            .unwrap()
            .code,
        code::POLICY_UNAVAILABLE
    );
    params.policy.sandbox = SandboxMode::ReadOnly;
    assert_eq!(
        kimi.start_with_access(params, AccessMode::Full)
            .await
            .err()
            .unwrap()
            .code,
        code::POLICY_UNAVAILABLE
    );
    assert!(!dir.path().join("started").exists());
}

#[tokio::test]
async fn streams_cancels_and_resumes_a_native_conversation() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("omit-journal-outcome"), "").unwrap();
    let kimi = stub(dir.path(), "kimi");
    let mut params = params(dir.path());
    let mut started = kimi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .unwrap();
    assert_eq!(started.result.native_session_id.as_str(), ID);
    assert!(!started.result.resumed);
    let found = kimi.discover().await.unwrap();
    assert!(found.warning.is_none());
    assert!(found.detail.is_none());
    assert_eq!(found.models[0].id, "default");
    assert!(found.models[0].is_default);
    assert_eq!(found.models[0].default_effort.as_deref(), Some("off"));
    assert_eq!(found.models[0].effort_levels[1].id, "high");
    assert_eq!(found.models[1].id, "model-1");
    assert!(!found.models[1].is_default);
    assert_eq!(found.models[1].default_effort.as_deref(), Some("off"));
    assert_eq!(found.models[1].effort_levels[1].id, "high");
    assert!(found.models[2].effort_levels.is_empty());
    started.session.prompt(prompt("first")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "first")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::ReasoningDelta { text, .. } if text == "thinking")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "hello")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::ItemStarted { action: HarnessAction::Command { command, .. }, .. } if command == "pwd")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::ItemCompleted { outcome: ItemOutcome::Completed, output: Some(text), .. } if text == "project")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, error } if turn_id == "first" && error.message.contains("tool log is unavailable"))
    );

    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "waiting")
    );
    started.session.interrupt().await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnAborted { turn_id } if turn_id == "wait")
    );
    started.session.terminate(Duration::from_millis(100)).await;

    params.resume = Some(ID.to_owned().into());
    let mut resumed = kimi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .unwrap();
    assert!(resumed.result.resumed);
    assert_eq!(resumed.result.native_session_id.as_str(), ID);
    resumed.session.prompt(prompt("again")).await.unwrap();
    assert!(
        matches!(next(&mut resumed).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "again")
    );
    resumed.session.terminate(Duration::from_millis(100)).await;

    params.resume = Some("missing-native-id".to_owned().into());
    assert_eq!(
        kimi.start_with_access(params, AccessMode::Full)
            .await
            .err()
            .unwrap()
            .code,
        code::SESSION_NOT_FOUND
    );
}

#[tokio::test]
async fn cancel_write_does_not_settle_the_turn_until_kimi_reports_its_outcome() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "cancel-races-completion")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TextDelta { .. }
    ));
    started.session.interrupt().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), started.events.recv())
            .await
            .is_err(),
        "writing session/cancel must not report a final outcome"
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "late partial")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnCompleted { turn_id } if turn_id == "wait")
    );
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_cancel_without_a_kimi_turn_outcome_fails_and_ends_the_session_at_a_bound() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "cancel-without-outcome")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { turn_id } if turn_id == "wait"
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TextDelta { .. }
    ));

    tokio::time::pause();
    started.session.interrupt().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), started.events.recv())
            .await
            .is_err(),
        "the cancel write receipt is not a turn outcome"
    );
    tokio::time::advance(Duration::from_secs(31)).await;

    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "wait" && error.message.contains("did not confirm the Stop request")
                && error.message.contains("will not resend it automatically")
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded { .. }
    ));
}

#[tokio::test]
async fn a_kimi_process_exit_during_a_prompt_reports_uncertain_failure_not_success() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "exit-during-prompt")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(prompt("preserve this request"))
        .await
        .unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { turn_id } if turn_id == "preserve this request"
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "preserve this request"
                && error.message.contains("before the outcome of this message was confirmed")
                && error.message.contains("will not resend the message automatically")
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded { .. }
    ));
}

#[tokio::test]
async fn preserves_partial_kimi_output_when_the_model_token_limit_is_reached() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "kimi")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("max-tokens")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::ReasoningDelta { .. }
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TextDelta { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnFailed { error, .. }
        if error.message.contains("token limit") && error.message.contains("partial response was preserved"))
    );
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn offers_configured_models_and_account_windows_before_the_first_chat() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    let found = harness.discover().await.unwrap();
    assert_eq!(
        found
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["kimi-code/compact", "kimi-code/pro", "default"]
    );
    assert_eq!(
        found.models[0].display_name.as_deref(),
        Some("Kimi Compact")
    );
    assert!(!found.models[0].is_default);
    assert!(found.models[1].is_default);
    assert_eq!(found.models[1].default_effort.as_deref(), Some("max"));
    assert!(!found.models[2].is_default);
    assert_eq!(found.models[2].default_effort.as_deref(), Some("max"));
    assert_eq!(
        found.models[2]
            .effort_levels
            .iter()
            .map(|level| level.id.as_str())
            .collect::<Vec<_>>(),
        ["high", "max"]
    );
    assert_eq!(
        found.models[1]
            .effort_levels
            .iter()
            .map(|level| level.id.as_str())
            .collect::<Vec<_>>(),
        ["high", "max"]
    );
    assert!(
        !dir.path().join("created").exists(),
        "discovery opened a native session"
    );

    let limits = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(limits.len(), 3);
    assert_eq!(limits[0].window_minutes, Some(300));
    assert_eq!(limits[0].remaining_percent, 0);
    assert_eq!(limits[0].resets_at, Some(1_893_474_000));
    assert_eq!(limits[1].remaining_percent, 75);
    assert_eq!(limits[2].remaining_percent, 94);

    std::fs::write(dir.path().join("fail-models"), "").unwrap();
    let cached = harness.discover().await.unwrap().models;
    assert_eq!(
        cached
            .iter()
            .map(|model| (model.id.as_str(), model.is_default))
            .collect::<Vec<_>>(),
        [
            ("default", true),
            ("kimi-code/compact", false),
            ("kimi-code/pro", false)
        ]
    );
    assert!(cached[0].effort_levels.is_empty());
    assert!(cached[0].default_effort.is_none());
    assert_eq!(cached[2].default_effort.as_deref(), Some("max"));
    let stale = harness.discover().await.unwrap();
    assert!(stale.detail.is_none());
    assert!(
        stale
            .warning
            .as_deref()
            .is_some_and(|detail| detail.contains("stale"))
    );

    std::fs::remove_file(dir.path().join("fail-models")).unwrap();
    assert!(harness.discover().await.unwrap().models[1].is_default);
}

#[tokio::test]
async fn refuses_unavailable_kimi_models_before_creating_a_native_session() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    let mut params = params(dir.path());
    params.model = Some("kimi-code/removed-model".into());
    let failure = match harness.start_with_access(params, AccessMode::Full).await {
        Err(failure) => failure,
        Ok(_) => panic!("removed model must be rejected during preflight"),
    };
    assert!(
        failure.message.contains("choose an available replacement"),
        "{failure:?}"
    );
    assert!(!dir.path().join("created").exists());
}

#[tokio::test]
async fn reports_a_catalog_refresh_failure_before_creating_a_native_session() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "api-crash");
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert!(found.detail.is_none());
    assert!(
        found
            .warning
            .as_deref()
            .is_some_and(|message| message.contains("Kimi Code default"))
    );
    let mut params = params(dir.path());
    params.model = Some("kimi-code/pro".into());
    let failure = match harness.start_with_access(params, AccessMode::Full).await {
        Err(failure) => failure,
        Ok(_) => panic!("unverified catalog must block session creation"),
    };
    assert!(failure.message.contains("no native session was created"));
    assert!(!dir.path().join("created").exists());
}

#[tokio::test]
async fn distinguishes_an_older_cli_from_a_failed_account_service() {
    let dir = TempDir::new().unwrap();
    assert!(
        stub(dir.path(), "kimi")
            .rate_limits()
            .await
            .unwrap()
            .is_none()
    );
    let failure = stub(dir.path(), "api-crash")
        .rate_limits()
        .await
        .unwrap_err();
    assert_eq!(failure.code, code::CLOSED);
}

#[tokio::test]
async fn keeps_the_quota_reset_when_the_account_service_is_slow_to_close() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api-slow-shutdown");
    let mut params = params(dir.path());
    params.model = Some("kimi-code/pro".into());
    let mut started = harness
        .start_with_access(params, AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("quota")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnFailed { error, .. }
        if error.code == "kimi-usage-limit" && error.resets_at == Some(1_893_474_000))
    );
    started.session.terminate(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn stop_cancels_quota_enrichment_after_acp_has_answered() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api-slow-bootstrap");
    let mut params = params(dir.path());
    params.model = Some("kimi-code/pro".into());
    let mut started = harness
        .start_with_access(params, AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("quota")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !dir.path().join("usage-started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_millis(750), async {
        started.session.interrupt().await.unwrap();
        assert!(matches!(next(&mut started).await, HarnessEvent::TurnAborted { turn_id } if turn_id == "quota"));
    }).await.unwrap();
    started.session.prompt(prompt("rate")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, .. } if turn_id == "rate")
    );
    started.session.terminate(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn reports_quota_failure_before_acp_closure_during_reset_lookup() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api-slow-bootstrap");
    let mut params = params(dir.path());
    params.model = Some("kimi-code/pro".into());
    let mut started = harness
        .start_with_access(params, AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("quota-close")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, error }
        if turn_id == "quota-close" && error.code == "kimi-usage-limit" && error.resets_at.is_none())
    );
    assert!(dir.path().join("usage-started").exists());
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded {
            reason: EndReason::StreamClosed,
            ..
        }
    ));
    started.session.terminate(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn reports_balance_exhaustion_without_starting_a_reset_lookup() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api-slow-bootstrap");
    let mut params = params(dir.path());
    params.model = Some("kimi-code/pro".into());
    let mut started = harness
        .start_with_access(params, AccessMode::Full)
        .await
        .unwrap();
    for (text, reset) in [("balance", None), ("balance-reset", Some(1_893_474_000))] {
        started.session.prompt(prompt(text)).await.unwrap();
        assert!(matches!(
            next(&mut started).await,
            HarnessEvent::TurnStarted { .. }
        ));
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == text && error.code == "kimi-usage-limit"
                && error.message == "The Kimi Code usage balance has run out." && error.resets_at == reset)
        );
        assert!(!dir.path().join("usage-started").exists());
    }
    started.session.terminate(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn scopes_subscription_quota_to_the_effective_model() {
    for (executable, model, managed) in [
        ("legacy-managed", "kimi-code/pro", true),
        ("legacy-managed-default", "default", true),
        ("with-api-custom", "model-2", false),
    ] {
        let dir = TempDir::new().unwrap();
        let harness = stub(dir.path(), executable);
        let mut params = params(dir.path());
        params.model = Some(model.into());
        let mut started = harness
            .start_with_access(params, AccessMode::Full)
            .await
            .unwrap();
        let quota = if managed {
            (
                "kimi-usage-limit",
                "Kimi Code’s 5-hour usage limit has been reached.",
                Some(1_893_474_000),
            )
        } else {
            (
                code::HARNESS,
                "The model provider’s usage quota has been reached.",
                None,
            )
        };
        for (prompt_text, (expected_code, message, resets_at)) in [
            ("quota", quota),
            (
                "rate",
                (
                    code::HARNESS,
                    "Kimi Code is receiving too many requests. Try again shortly.",
                    None,
                ),
            ),
        ] {
            started.session.prompt(prompt(prompt_text)).await.unwrap();
            assert!(matches!(
                next(&mut started).await,
                HarnessEvent::TurnStarted { .. }
            ));
            assert!(
                matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, error }
                if turn_id == prompt_text && error.code == expected_code && error.message == message && error.resets_at == resets_at)
            );
        }
        started.session.terminate(Duration::from_secs(2)).await;
    }
}

// T3 apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts: foreign session updates are
// dropped, and the next owned session's events still describe the right turn and tool result.
#[tokio::test]
async fn t3_foreign_session_update_does_not_enter_the_owned_turn_or_poison_the_next() {
    let dir = TempDir::new().unwrap();
    let kimi = stub(dir.path(), "kimi");
    let mut started = kimi
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    for turn in ["foreign", "next"] {
        started.session.prompt(prompt(turn)).await.unwrap();
        let mut events = Vec::new();
        loop {
            let event = next(&mut started).await;
            let done = matches!(event, HarnessEvent::TurnCompleted { .. });
            events.push(event);
            if done {
                break;
            }
            assert!(events.len() < 12, "unexpected event sequence {events:?}");
        }
        assert!(matches!(&events[0], HarnessEvent::TurnStarted { turn_id } if turn_id == turn));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HarnessEvent::TextDelta { text, .. } if text == "hello"))
        );
        assert!(events.iter().any(|e| matches!(e, HarnessEvent::ItemCompleted { outcome: ItemOutcome::Completed, output: Some(text), .. } if text == "project")));
        assert!(!format!("{events:?}").contains("foreign secret"));
    }
    started.session.terminate(Duration::from_secs(1)).await;
}

// T3 AcpJsonRpcConnection.test.ts reports idle child exit and rejects later prompts. A fresh
// process may still resume the history the exited process durably created.
#[tokio::test]
async fn t3_child_exit_after_settlement_rejects_new_work_but_history_can_resume() {
    let dir = TempDir::new().unwrap();
    let kimi = stub(dir.path(), "kimi");
    let mut options = params(dir.path());
    let mut started = kimi
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("close-after")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "close-after")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnCompleted { turn_id } if turn_id == "close-after")
    );
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded { .. }
    ));
    assert!(started.session.prompt(prompt("too-late")).await.is_err());
    started.session.terminate(Duration::from_secs(1)).await;
    options.resume = Some(ID.into());
    let mut reopened = kimi
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(reopened.result.resumed);
    assert_eq!(reopened.result.native_session_id.as_str(), ID);
    reopened
        .session
        .prompt(prompt("after-reopen"))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut reopened).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "after-reopen")
    );
    reopened.session.terminate(Duration::from_secs(1)).await;
}

// T3 provider ACP runtime scenarios distinguish quota/rate failures from loss of session state.
#[tokio::test]
async fn t3_rate_and_quota_failures_leave_the_native_session_usable_and_resumable() {
    let dir = TempDir::new().unwrap();
    let kimi = stub(dir.path(), "legacy-managed");
    let mut options = params(dir.path());
    options.model = Some("kimi-code/pro".into());
    let mut started = kimi
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .unwrap();
    for (turn, expected) in [("rate", code::HARNESS), ("quota", "kimi-usage-limit")] {
        started.session.prompt(prompt(turn)).await.unwrap();
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == turn)
        );
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnFailed { turn_id, error } if turn_id == turn && error.code == expected)
        );
    }
    started.session.prompt(prompt("recovery")).await.unwrap();
    let mut events = Vec::new();
    loop {
        let event = next(&mut started).await;
        let done = matches!(event, HarnessEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
        assert!(events.len() < 12);
    }
    assert!(matches!(&events[0], HarnessEvent::TurnStarted { turn_id } if turn_id == "recovery"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HarnessEvent::TextDelta { text, .. } if text == "hello"))
    );
    started.session.terminate(Duration::from_secs(1)).await;
    options.resume = Some(ID.into());
    let resumed = kimi
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(resumed.result.resumed);
    assert_eq!(resumed.result.native_session_id.as_str(), ID);
    resumed.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_journal_failure_applies_only_to_the_turn_that_wrote_it() {
    const FIXTURE_ROOT: &str = "HOH_T3_TEST_KIMI_JOURNAL_ROOT";
    let Some(root) = std::env::var_os(FIXTURE_ROOT) else {
        let sandbox = TempDir::new().unwrap();
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "t3_journal_failure_applies_only_to_the_turn_that_wrote_it",
                "--nocapture",
            ])
            .env(FIXTURE_ROOT, sandbox.path())
            .env("KIMI_CODE_HOME", sandbox.path().join("journal-home"))
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(15), child)
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "isolated journal fixture: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    };

    let root = std::path::PathBuf::from(root);
    let agent = root.join(format!("journal-home/sessions/wd_fixture/{ID}/agents/main"));
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("wire.jsonl"),
        r#"{"type":"turn.ended","agentId":"main","time":100,"durationMs":10,"reason":"failed","error":{"code":"provider.overloaded"}}"#.to_owned() + "\n",
    )
    .unwrap();
    let kimi = stub(&root, "kimi");
    let mut started = kimi
        .start_with_access(params(&root), AccessMode::Full)
        .await
        .unwrap();
    for (turn, should_fail) in [
        ("journal-complete", false),
        ("journal-fail", true),
        ("journal-recover", false),
    ] {
        started.session.prompt(prompt(turn)).await.unwrap();
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == turn)
        );
        match (should_fail, next(&mut started).await) {
            (true, HarnessEvent::TurnFailed { turn_id, error }) => {
                assert_eq!(turn_id, turn);
                assert_eq!(error.code, code::HARNESS);
                assert_eq!(error.message, "Kimi Code could not complete the turn.");
            }
            (false, HarnessEvent::TurnCompleted { turn_id }) => assert_eq!(turn_id, turn),
            (_, event) => panic!("unexpected outcome for {turn}: {event:?}"),
        }
    }
    started.session.terminate(Duration::from_secs(1)).await;
}

// T3 AcpJsonRpcConnection.test.ts refuses unauthenticated lifecycle requests and allows a later
// session creation after authentication. Here the fake changes readiness between native processes.
#[tokio::test]
async fn t3_auth_required_session_creation_can_retry_after_login() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    let flag = dir.path().join("require-login");
    std::fs::write(&flag, "").unwrap();
    let error = harness
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, "kimi-auth-required");
    assert!(error.message.contains("kimi login"));
    assert!(!dir.path().join("created").exists());
    std::fs::remove_file(flag).unwrap();
    let mut started = harness
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    assert!(dir.path().join("created").exists());
    started.session.prompt(prompt("after-login")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted {turn_id} if turn_id == "after-login")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

// T3 apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts covers setup errors for both
// new and resumed sessions. Check the real adapter's error mapping and that retry does not
// silently fall back from resume to a fresh native session.
#[tokio::test]
async fn t3_setup_error_matrix_retries_new_and_resume_without_crossing_lifecycle_routes() {
    for (resume, native_error, expected) in [
        (
            false,
            serde_json::json!({"code":-32000,"message":"Authentication required"}),
            "kimi-auth-required",
        ),
        (
            false,
            serde_json::json!({"code":-32603,"message":"provider failure"}),
            code::HARNESS,
        ),
        (
            true,
            serde_json::json!({"code":-32000,"message":"Authentication required"}),
            "kimi-auth-required",
        ),
        (
            true,
            serde_json::json!({"code":-32603,"message":"provider failure"}),
            code::HARNESS,
        ),
        (
            true,
            serde_json::json!({"code":-32602,"message":"Unknown sessionId: kimi-test-session"}),
            code::SESSION_NOT_FOUND,
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let harness = stub(dir.path(), "kimi");
        let mut options = params(dir.path());
        if resume {
            std::fs::write(dir.path().join("history"), "existing native history").unwrap();
            options.resume = Some(ID.into());
        }
        let flag = dir.path().join("reject-setup.json");
        std::fs::write(&flag, native_error.to_string()).unwrap();
        let failure = harness
            .start_with_access(options.clone(), AccessMode::Full)
            .await
            .err()
            .unwrap();
        assert_eq!(
            failure.code, expected,
            "resume={resume} error={native_error}"
        );
        assert!(!failure.message.contains("provider failure"));
        std::fs::remove_file(flag).unwrap();
        let started = harness
            .start_with_access(options, AccessMode::Full)
            .await
            .unwrap();
        assert_eq!(started.result.resumed, resume);
        assert_eq!(started.result.native_session_id.as_str(), ID);
        let calls: Vec<serde_json::Value> =
            std::fs::read_to_string(dir.path().join("acp-methods.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        let selected = if resume {
            "session/resume"
        } else {
            "session/new"
        };
        let other = if resume {
            "session/new"
        } else {
            "session/resume"
        };
        assert_eq!(calls.iter().filter(|v| v["method"] == selected).count(), 2);
        assert!(!calls.iter().any(|v| v["method"] == other));
        let configs: Vec<_> = calls
            .iter()
            .filter(|v| v["method"] == "session/set_config_option")
            .collect();
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0]["params"]["value"], "model-2");
        assert_eq!(configs[1]["params"]["value"], "high");
        assert_eq!(
            calls
                .iter()
                .filter(|v| v["method"] == "session/set_mode")
                .count(),
            1
        );
        started.session.terminate(Duration::from_secs(1)).await;
    }
}

// T3 ACP connection tests retire a runtime after invalid protocol output. A later fresh adapter
// process can still resume the existing native history; a broken stream cannot admit new work.
#[tokio::test]
async fn t3_malformed_turn_frame_retires_only_that_process_and_history_can_reopen() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    let mut options = params(dir.path());
    std::fs::write(dir.path().join("history"), "previous session").unwrap();
    options.resume = Some(ID.into());
    let mut started = harness
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(prompt("malformed-turn"))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted {turn_id} if turn_id == "malformed-turn")
    );
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "malformed-turn" && error.message.contains("outcome of this message")
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded {
            reason: EndReason::ProtocolError,
            ..
        }
    ));
    assert!(started.session.prompt(prompt("cannot-send")).await.is_err());
    started.session.terminate(Duration::from_secs(1)).await;
    let mut reopened = harness
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(reopened.result.resumed);
    reopened.session.prompt(prompt("recovered")).await.unwrap();
    assert!(
        matches!(next(&mut reopened).await, HarnessEvent::TurnStarted {turn_id} if turn_id == "recovered")
    );
    assert!(
        matches!(next(&mut reopened).await, HarnessEvent::ReasoningDelta {text,..} if text == "thinking")
    );
    assert!(
        matches!(next(&mut reopened).await, HarnessEvent::TextDelta {text,..} if text == "hello")
    );
    reopened.session.terminate(Duration::from_secs(1)).await;
}

// T3 apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts covers cancellation and later
// prompts; concurrent native processes must scope even identical provider session IDs locally.
#[tokio::test]
async fn t3_interrupting_one_native_process_leaves_another_session_usable() {
    async fn completed(started: &mut Started, turn: &str) {
        let mut events = Vec::new();
        for _ in 0..12 {
            let event = next(started).await;
            let done = matches!(event, HarnessEvent::TurnCompleted { .. });
            events.push(event);
            if done {
                break;
            }
        }
        assert!(
            matches!(events.first(), Some(HarnessEvent::TurnStarted {turn_id}) if turn_id == turn)
        );
        assert!(
            matches!(events.last(), Some(HarnessEvent::TurnCompleted {turn_id}) if turn_id == turn)
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HarnessEvent::TextDelta {text,..} if text == "hello"))
        );
    }
    let one = TempDir::new().unwrap();
    let two = TempDir::new().unwrap();
    let first = stub(one.path(), "kimi");
    let second = stub(two.path(), "kimi");
    let (a, b) = tokio::join!(
        first.start_with_access(params(one.path()), AccessMode::Full),
        second.start_with_access(params(two.path()), AccessMode::Full)
    );
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.result.native_session_id, b.result.native_session_id);
    a.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(next(&mut a).await, HarnessEvent::TurnStarted {turn_id} if turn_id == "wait"));
    assert!(matches!(next(&mut a).await, HarnessEvent::TextDelta {text,..} if text == "waiting"));
    b.session.prompt(prompt("other-before")).await.unwrap();
    completed(&mut b, "other-before").await;
    a.session.interrupt().await.unwrap();
    assert!(matches!(next(&mut a).await, HarnessEvent::TurnAborted {turn_id} if turn_id == "wait"));
    a.session.terminate(Duration::from_secs(1)).await;
    b.session.prompt(prompt("other-after")).await.unwrap();
    completed(&mut b, "other-after").await;
    b.session.terminate(Duration::from_secs(1)).await;
}

// T3 apps/server/src/provider/acp/AcpJsonRpcConnection.test.ts rejects unsupported config
// values before they reach session/set_config_option. Check both model and effort boundaries.
#[tokio::test]
async fn t3_unadvertised_model_or_effort_is_rejected_before_native_config_write() {
    for (field, invalid) in [("model", "unknown-model"), ("thinking", "unknown-effort")] {
        let dir = TempDir::new().unwrap();
        let harness = stub(dir.path(), "kimi");
        let mut options = params(dir.path());
        if field == "model" {
            options.model = Some(invalid.into());
        } else {
            options.effort = Some(invalid.into());
        }
        let failure = harness
            .start_with_access(options, AccessMode::Full)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.code, code::HARNESS);
        assert!(failure.message.contains(field), "{failure:?}");
        let calls: Vec<serde_json::Value> =
            std::fs::read_to_string(dir.path().join("acp-methods.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert!(
            !calls
                .iter()
                .any(|call| call["method"] == "session/set_config_option"
                    && call["params"]["value"] == invalid)
        );
        assert!(
            !calls
                .iter()
                .any(|call| call["method"] == "session/set_mode"
                    || call["method"] == "session/prompt")
        );
        let started = harness
            .start_with_access(params(dir.path()), AccessMode::Full)
            .await
            .unwrap();
        assert!(!started.result.resumed);
        started.session.terminate(Duration::from_secs(1)).await;
    }
}

// T3 packages/provider-acp/src/server/sessionConfig.test.ts covers selection
// options. Kimi exposes its native model/thinking settings via ACP, retaining
// defaults when omitted or already selected.
async fn t3_check_kimi_config(
    model: Option<&str>,
    effort: Option<&str>,
    expected: &[(&str, &str)],
) {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    std::fs::write(dir.path().join("relax-config-check"), "").unwrap();
    let mut options = params(dir.path());
    options.model = model.map(Into::into);
    options.effort = effort.map(Into::into);
    let mut started = harness
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(prompt("config-check"))
        .await
        .unwrap();
    loop {
        match next(&mut started).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "config-check");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    let calls: Vec<serde_json::Value> =
        std::fs::read_to_string(dir.path().join("acp-methods.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let actual: Vec<_> = calls
        .iter()
        .filter(|v| v["method"] == "session/set_config_option")
        .map(|v| {
            (
                v["params"]["configId"].as_str().unwrap(),
                v["params"]["value"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(
        calls
            .iter()
            .filter(|v| v["method"] == "session/set_mode")
            .count(),
        1
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

macro_rules! kimi_config_case {
    ($name:ident, $model:expr, $effort:expr, $expected:expr) => {
        #[tokio::test]
        async fn $name() {
            t3_check_kimi_config($model, $effort, $expected).await;
        }
    };
}
kimi_config_case!(t3_kimi_config_omitted_uses_native_defaults, None, None, &[]);
kimi_config_case!(
    t3_kimi_config_explicit_defaults_do_not_write,
    Some("model-1"),
    Some("off"),
    &[]
);
kimi_config_case!(
    t3_kimi_config_only_model_changes,
    Some("model-2"),
    None,
    &[("model", "model-2")]
);
kimi_config_case!(
    t3_kimi_config_only_effort_changes,
    None,
    Some("high"),
    &[("thinking", "high")]
);
kimi_config_case!(
    t3_kimi_config_both_options_change_in_order,
    Some("model-2"),
    Some("high"),
    &[("model", "model-2"), ("thinking", "high")]
);

// T3 provider-acp runtimeModel.test.ts maps terminal ACP events. Verify each
// native stop result against the public turn outcome and a later successful turn.
async fn t3_check_kimi_stop(reason: &str, outcome: &str) {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    let mut started = harness
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let turn = format!("stop:{reason}");
    started.session.prompt(prompt(&turn)).await.unwrap();
    let terminal = loop {
        let event = next(&mut started).await;
        if matches!(
            event,
            HarnessEvent::TurnCompleted { .. }
                | HarnessEvent::TurnAborted { .. }
                | HarnessEvent::TurnFailed { .. }
                | HarnessEvent::SessionEnded { .. }
        ) {
            break event;
        }
    };
    match (outcome, terminal) {
        ("completed", HarnessEvent::TurnCompleted { turn_id })
        | ("aborted", HarnessEvent::TurnAborted { turn_id }) => assert_eq!(turn_id, turn),
        ("failed", HarnessEvent::TurnFailed { turn_id, error }) => {
            assert_eq!(turn_id, turn);
            assert_eq!(error.code, code::HARNESS);
        }
        ("protocol", HarnessEvent::TurnFailed { turn_id, error }) => {
            assert_eq!(turn_id, turn);
            assert_eq!(error.code, code::PROTOCOL);
        }
        (_, other) => panic!("{reason}: {other:?}"),
    }
    started.session.prompt(prompt("after-stop")).await.unwrap();
    loop {
        match next(&mut started).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "after-stop");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    started.session.terminate(Duration::from_secs(1)).await;
}
macro_rules! kimi_stop_case {
    ($name:ident, $reason:expr, $outcome:expr) => {
        #[tokio::test]
        async fn $name() {
            t3_check_kimi_stop($reason, $outcome).await;
        }
    };
}
kimi_stop_case!(t3_kimi_stop_end_turn_completes, "end_turn", "completed");
kimi_stop_case!(t3_kimi_stop_cancelled_aborts, "cancelled", "aborted");
kimi_stop_case!(t3_kimi_stop_max_tokens_fails, "max_tokens", "failed");
kimi_stop_case!(
    t3_kimi_stop_max_requests_fails,
    "max_turn_requests",
    "failed"
);
kimi_stop_case!(t3_kimi_stop_refusal_fails, "refusal", "failed");
kimi_stop_case!(
    t3_kimi_stop_unknown_is_a_turn_protocol_error,
    "unknown",
    "protocol"
);

async fn wait_for_fixture_marker(path: &Path) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !path.is_file() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn overflow_pending_stop(root: &Path, executable: &str) -> Started {
    std::fs::write(root.join("delay-cancel"), "").unwrap();
    std::fs::write(root.join("overflow-cancel"), "").unwrap();
    let mut started = stub(root, executable)
        .start_with_access(params(root), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "waiting")
    );
    started.session.interrupt().await.unwrap();
    wait_for_fixture_marker(&root.join("cancel-seen")).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), started.events.recv())
            .await
            .is_err(),
        "the overflowing provider stream must stay hidden until Stop settles"
    );
    std::fs::write(root.join("release-cancel"), "").unwrap();
    started
}

#[tokio::test]
async fn overflowing_post_stop_updates_never_escape_a_confirmed_kimi_cancellation() {
    let dir = TempDir::new().unwrap();
    let mut started = overflow_pending_stop(dir.path(), "kimi").await;
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnAborted { turn_id } if turn_id == "wait"
    ));
    assert!(started.events.try_recv().is_err());
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_kimi_rpc_error_after_stop_discards_deferred_output() {
    let dir = TempDir::new().unwrap();
    let mut started = overflow_pending_stop(dir.path(), "cancel-rpc-error").await;
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "wait"
                && error.code == code::HARNESS
                && error.message == "Kimi Code could not complete the turn."
    ));
    assert!(started.events.try_recv().is_err());
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_kimi_completion_winning_an_overflowed_stop_reports_incomplete_output() {
    let dir = TempDir::new().unwrap();
    let mut started = overflow_pending_stop(dir.path(), "cancel-races-completion").await;
    let mut shown = 0;
    loop {
        match next(&mut started).await {
            HarnessEvent::TextDelta { .. } | HarnessEvent::ItemStarted { .. } => shown += 1,
            HarnessEvent::TurnFailed { turn_id, error } => {
                assert_eq!(turn_id, "wait");
                assert!(error.message.contains("output shown may be incomplete"));
                break;
            }
            event => panic!("unexpected event: {event:?}"),
        }
    }
    assert!(
        shown > 0 && shown < 32,
        "only the bounded output prefix is disclosed"
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_cancelled_prompt_filters_late_updates_and_blocks_new_work_until_settled() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(root.join("delay-cancel"), "").unwrap();
    let mut started = stub(root, "kimi")
        .start_with_access(params(root), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "waiting")
    );
    started.session.interrupt().await.unwrap();
    wait_for_fixture_marker(&root.join("cancel-seen")).await;
    assert!(started.session.prompt(prompt("premature")).await.is_err());
    std::fs::write(root.join("release-cancel"), "").unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnAborted { turn_id } if turn_id == "wait")
    );
    started.session.prompt(prompt("next")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "next")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::ReasoningDelta { text, .. } if text == "thinking")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "hello")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_resumed_session_waits_for_the_reply_and_excludes_replayed_text() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for marker in ["delay-resume", "history"] {
        std::fs::write(root.join(marker), "").unwrap();
    }
    let kimi = stub(root, "kimi");
    let mut options = params(root);
    options.resume = Some(ID.into());
    let startup = tokio::spawn(kimi.start_with_access(options, AccessMode::Full));
    wait_for_fixture_marker(&root.join("replay-seen")).await;
    assert!(!startup.is_finished());
    std::fs::write(root.join("release-resume"), "").unwrap();
    let mut started = startup.await.unwrap().unwrap();
    assert!(started.result.resumed);
    started.session.prompt(prompt("next")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "next")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::ReasoningDelta { text, .. } if text == "thinking")
    );
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "hello")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_status_only_tool_update_completes_the_existing_item() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "kimi")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    for (input, expected) in [
        ("status-completed", ItemOutcome::Completed),
        ("status-failed", ItemOutcome::Failed),
    ] {
        started.session.prompt(prompt(input)).await.unwrap();
        assert!(matches!(
            next(&mut started).await,
            HarnessEvent::TurnStarted { .. }
        ));
        assert!(matches!(
            next(&mut started).await,
            HarnessEvent::ReasoningDelta { .. }
        ));
        assert!(matches!(
            next(&mut started).await,
            HarnessEvent::TextDelta { .. }
        ));
        assert!(
            matches!(next(&mut started).await, HarnessEvent::ItemStarted { item_id, .. } if item_id == "tool-1")
        );
        assert!(
            matches!(next(&mut started).await, HarnessEvent::ItemCompleted { item_id, outcome, output: None, .. } if item_id == "tool-1" && outcome == expected)
        );
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnCompleted { turn_id } if turn_id == input)
        );
    }
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_advertised_opaque_config_value_is_sent_verbatim() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let id = " Model/2:preview ";
    std::fs::write(root.join("opaque-model"), "").unwrap();
    let mut options = params(root);
    options.model = Some(id.into());
    let mut started = stub(root, "kimi")
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    let frames = std::fs::read_to_string(root.join("acp-methods.jsonl")).unwrap();
    assert!(frames.lines().any(|line| {
        let frame: serde_json::Value = serde_json::from_str(line).unwrap();
        frame["method"] == "session/set_config_option"
            && frame["params"]["configId"] == "model"
            && frame["params"]["value"] == id
    }));
    started.session.prompt(prompt("configured")).await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "configured")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_exit_during_initialize_fails_startup_and_allows_a_fresh_attempt() {
    for termination in ["exit-code", "signal"] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let failure = root.join("exit-during-initialize");
        std::fs::write(&failure, termination).unwrap();
        let kimi = stub(root, "kimi");
        let error = kimi
            .start_with_access(params(root), AccessMode::Full)
            .await
            .err()
            .expect("initialize should fail after process exit");
        assert_eq!(error.code, code::CLOSED, "{termination}");
        assert!(!root.join("created").exists());

        std::fs::remove_file(failure).unwrap();
        let mut started = kimi
            .start_with_access(params(root), AccessMode::Full)
            .await
            .unwrap();
        started.session.prompt(prompt("recovered")).await.unwrap();
        assert!(
            matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "recovered")
        );
        started.session.terminate(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn discovery_distinguishes_authentication_failures_and_recovers_without_a_session() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    let reject = dir.path().join("reject-auth.json");

    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert!(!found.models.is_empty());

    std::fs::write(
        &reject,
        r#"{"code":-32603,"message":"temporary probe failure"}"#,
    )
    .unwrap();
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert_eq!(found.auth, AuthState::Unknown);
    assert!(found.models.is_empty());
    assert!(found.detail.is_some());

    std::fs::write(
        &reject,
        r#"{"code":-32000,"message":"Authentication required"}"#,
    )
    .unwrap();
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert_eq!(found.auth, AuthState::Unauthenticated);
    assert!(
        found
            .models
            .iter()
            .any(|model| model.id == "kimi-code/compact")
    );
    assert!(found.detail.unwrap().contains("kimi login"));

    std::fs::remove_file(&reject).unwrap();
    std::fs::write(dir.path().join("fail-models"), "").unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert!(
        found
            .models
            .iter()
            .any(|model| model.id == "kimi-code/compact")
    );
    assert!(found.detail.is_none());
    assert!(
        found
            .warning
            .as_deref()
            .is_some_and(|detail| detail.contains("stale"))
    );

    std::fs::remove_file(dir.path().join("fail-models")).unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(found.models[0].id, "kimi-code/compact");

    let log = std::fs::read_to_string(dir.path().join("acp-methods.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let methods: Vec<_> = records
        .iter()
        .map(|record| record["method"].as_str().unwrap())
        .collect();
    assert_eq!(methods, ["initialize", "authenticate"].repeat(5));
}

#[tokio::test]
async fn account_limits_omit_missing_ratios_and_keep_independent_resets() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    std::fs::write(
        dir.path().join("usage-fixture.json"),
        r#"{
            "limit5h":{"usedRatio":0.125,"resetAt":1893474000},
            "limit7d":{"resetAt":"2030-01-01T05:00:00Z"},
            "monthTotal":{"usedRatio":"0.25"},
            "monthCode":{"usedRatio":0,"resetAt":"tomorrow"},
            "unknown":{"usedRatio":1}
        }"#,
    )
    .unwrap();

    let windows = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].remaining_percent, 88);
    assert_eq!(windows[0].window_minutes, Some(300));
    assert_eq!(windows[0].resets_at, Some(1893474000));
    assert_eq!(windows[1].name.as_deref(), Some("Monthly Kimi Code"));
    assert_eq!(windows[1].remaining_percent, 100);
    assert_eq!(windows[1].resets_at, None);
}

#[tokio::test]
async fn account_limits_clamp_out_of_range_ratios() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    std::fs::write(
        dir.path().join("usage-fixture.json"),
        r#"{"limit5h":{"usedRatio":-0.2},"limit7d":{"usedRatio":1.1}}"#,
    )
    .unwrap();

    let windows = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].remaining_percent, 100);
    assert_eq!(windows[1].remaining_percent, 0);
}

fn acp_calls(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("acp-methods.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn check_native_config_retry(rejected: &str, rpc_code: i64, resumed: bool) {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "kimi");
    let mut options = params(root);
    let route = if resumed {
        std::fs::write(root.join("history"), "").unwrap();
        options.resume = Some(ID.into());
        "session/resume"
    } else {
        "session/new"
    };
    let rejection = root.join("reject-config.json");
    std::fs::write(
        &rejection,
        serde_json::to_vec(&serde_json::json!({
            "configId":rejected,
            "error":{"code":rpc_code,"message":"provider diagnostic fixture","data":{"detail":"internal metadata"}}
        })).unwrap(),
    ).unwrap();
    let error = harness
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .err()
        .expect("native selection should fail");
    if rpc_code == -32000 {
        assert_eq!(error.code, "kimi-auth-required");
        assert!(error.message.contains("kimi login"));
    } else {
        assert_eq!(error.code, code::HARNESS);
        assert_eq!(
            error.message,
            "Kimi Code rejected session/set_config_option."
        );
    }
    let before = acp_calls(root);
    let failed_writes = if rejected == "thinking" {
        vec!["model", "thinking"]
    } else {
        vec!["model"]
    };
    assert_eq!(
        before
            .iter()
            .filter(|call| call["method"] == "session/set_config_option")
            .map(|call| call["params"]["configId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        failed_writes
    );
    assert!(
        !before
            .iter()
            .any(|call| call["method"] == "session/set_mode" || call["method"] == "session/prompt")
    );
    assert_eq!(before[1]["method"], route);

    std::fs::remove_file(rejection).unwrap();
    let mut started = harness
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert_eq!(started.result.resumed, resumed);
    assert_eq!(String::from(started.result.native_session_id.clone()), ID);
    let retry = acp_calls(root);
    let methods: Vec<_> = retry[before.len()..]
        .iter()
        .map(|call| call["method"].as_str().unwrap())
        .collect();
    let mut expected = vec!["initialize", "session/resume"];
    if !resumed {
        // This older fixture forgot the unconfigured session. The explicit retry first
        // attempts its saved ID, then allocates again only after that ID is missing.
        expected.push("session/new");
    }
    expected.extend([
        "session/set_config_option",
        "session/set_config_option",
        "session/set_mode",
    ]);
    assert_eq!(methods, expected);
    let writes: Vec<_> = retry[before.len()..]
        .iter()
        .filter(|call| call["method"] == "session/set_config_option")
        .map(|call| call["params"]["value"].as_str().unwrap())
        .collect();
    assert_eq!(writes, ["model-2", "high"]);

    started
        .session
        .prompt(prompt("recovered-config"))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "recovered-config")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn rejected_initial_model_write_allows_fresh_native_setup() {
    check_native_config_retry("model", -32602, false).await;
}

#[tokio::test]
async fn rejected_thinking_write_reapplies_the_complete_selection_on_resume() {
    check_native_config_retry("thinking", -32602, true).await;
}

#[tokio::test]
async fn authentication_failure_on_a_model_write_keeps_the_native_login_hint() {
    check_native_config_retry("model", -32000, true).await;
}

async fn read_native_turn_text(input: &str) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "kimi")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt(input)).await.unwrap();
    let mut seen = Vec::new();
    loop {
        match next(&mut started).await {
            HarnessEvent::TextDelta { text, .. } => seen.push(text),
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, input);
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    started.session.terminate(Duration::from_secs(1)).await;
    seen
}

#[tokio::test]
async fn fragmented_utf8_update_is_assembled_before_json_decoding() {
    assert_eq!(
        read_native_turn_text("fragmented").await,
        ["café 🌿", "hello"]
    );
}

#[tokio::test]
async fn unknown_update_and_content_variants_do_not_suppress_known_messages() {
    assert_eq!(read_native_turn_text("unknown-update").await, ["hello"]);
}

#[tokio::test]
async fn a_string_response_id_cannot_complete_a_numeric_handshake() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    let fixture = dir.path().join("string-response-id");
    std::fs::write(&fixture, "").unwrap();
    let err = harness
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(err.code, code::PROTOCOL);
    assert_eq!(err.message, "Kimi Code sent an unexpected response ID.");
    assert_eq!(acp_calls(dir.path()).len(), 1);
    std::fs::remove_file(&fixture).unwrap();
    let started = harness
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn incompatible_acp_handshakes_never_open_a_native_session() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "kimi");
    let fixture = dir.path().join("handshake-variant");
    for variant in ["version", "no-resume"] {
        std::fs::write(&fixture, variant).unwrap();
        let err = harness
            .start_with_access(params(dir.path()), AccessMode::Full)
            .await
            .err()
            .unwrap();
        assert_eq!(err.code, code::UNSUPPORTED_VERSION, "{variant}");
        let (found, status) = harness.discover_with_status().await.unwrap();
        assert_eq!(status, VersionStatus::Unsupported);
        assert_eq!(found.auth, AuthState::Unknown);
        assert!(found.models.is_empty());
    }
    assert!(
        acp_calls(dir.path())
            .iter()
            .all(|call| call["method"] == "initialize")
    );
}

#[tokio::test]
async fn advertised_account_default_moves_model_metadata_to_the_native_alias() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    std::fs::write(
        dir.path().join("account-default-model"),
        "kimi-code/compact",
    )
    .unwrap();
    let models = harness.discover().await.unwrap().models;
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "kimi-code/compact");
    assert!(models[0].is_default);
    assert!(!models[1].is_default);
    assert_eq!(models[2].id, "default");
    assert!(!models[2].is_default);
    assert_eq!(
        models[2]
            .effort_levels
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["off", "low", "high"]
    );
}

#[tokio::test]
async fn unavailable_account_default_leaves_explicit_model_ids_intact() {
    let dir = TempDir::new().unwrap();
    let harness = stub(dir.path(), "with-api");
    std::fs::write(
        dir.path().join("account-default-model"),
        "kimi-code/retired",
    )
    .unwrap();
    let models = harness.discover().await.unwrap().models;
    assert_eq!(
        models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("default", true),
            ("kimi-code/compact", false),
            ("kimi-code/pro", false)
        ]
    );
    assert!(models[0].effort_levels.is_empty());
}

#[tokio::test]
async fn whitespace_frames_between_acp_messages_are_ignored() {
    assert_eq!(read_native_turn_text("blank-line").await, ["hello"]);
}

#[tokio::test]
async fn late_update_cannot_reopen_or_replace_a_completed_native_tool() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "kimi")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(prompt("late-tool-update"))
        .await
        .unwrap();
    let mut lifecycle = Vec::new();
    loop {
        match next(&mut started).await {
            HarnessEvent::ItemStarted { item_id, .. } => {
                assert_eq!(item_id, "tool-1");
                lifecycle.push("started");
            }
            HarnessEvent::ItemCompleted {
                item_id,
                outcome,
                output,
                ..
            } => {
                assert_eq!(item_id, "tool-1");
                assert_eq!(outcome, ItemOutcome::Completed);
                assert_eq!(output.as_deref(), Some("project"));
                lifecycle.push("completed");
            }
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "late-tool-update");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    assert_eq!(lifecycle, ["started", "completed"]);
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn model_write_can_advertise_the_selected_effort() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(root.join("model-dependent-effort"), "max").unwrap();
    let harness = stub(root, "kimi");
    let mut options = params(root);
    options.effort = Some("max".into());
    let started = harness
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    let calls = acp_calls(root);
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["method"] == "session/set_config_option")
            .map(|call| (
                call["params"]["configId"].as_str().unwrap(),
                call["params"]["value"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        [("model", "model-2"), ("thinking", "max")]
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn model_write_can_remove_a_previously_advertised_effort() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    std::fs::write(root.join("model-dependent-effort"), "max").unwrap();
    let error = stub(root, "kimi")
        .start_with_access(params(root), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::HARNESS);
    assert_eq!(
        error.message,
        "Kimi Code does not offer the selected thinking option."
    );
    let calls = acp_calls(root);
    assert_eq!(
        calls
            .iter()
            .map(|call| call["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["initialize", "session/new", "session/set_config_option"]
    );
    assert_eq!(calls[2]["params"]["configId"], "model");
    assert_eq!(calls[2]["params"]["value"], "model-2");
}

#[tokio::test]
async fn literal_replacement_character_in_a_valid_acp_update_is_preserved() {
    assert_eq!(
        read_native_turn_text("literal-replacement").await,
        ["literal �", "hello"]
    );
}

#[tokio::test]
async fn invalid_utf8_in_an_acp_update_fails_instead_of_emitting_replacement_text() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path(), "kimi")
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(prompt("invalid-utf8"))
        .await
        .unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "invalid-utf8" && error.message.contains("outcome of this message")
    ));
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::SessionEnded {
            reason: EndReason::ProtocolError,
            ..
        }
    ));
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn degraded_discovery_keeps_models_and_replaces_the_default_after_recovery() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    let found = harness.discover().await.unwrap();
    assert!(found.models[1].is_default);
    assert_eq!(found.models[1].id, "kimi-code/pro");

    std::fs::write(root.join("fail-models"), "").unwrap();
    std::fs::write(root.join("account-default-model"), "kimi-code/compact").unwrap();
    let (found, status) = harness.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("default", true),
            ("kimi-code/compact", false),
            ("kimi-code/pro", false)
        ]
    );

    std::fs::remove_file(root.join("fail-models")).unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("kimi-code/compact", true),
            ("kimi-code/pro", false),
            ("default", false)
        ]
    );
    assert!(!root.join("created").exists());
}

#[tokio::test]
async fn zero_valued_agent_request_id_is_returned_without_changing_type() {
    assert_eq!(read_native_turn_text("agent-id-zero").await, ["hello"]);
}

#[tokio::test]
async fn opaque_agent_request_id_is_returned_verbatim() {
    assert_eq!(read_native_turn_text("agent-id-string").await, ["hello"]);
}

#[tokio::test]
async fn unattended_agent_permission_cancels_the_exact_request_and_keeps_streaming() {
    assert_eq!(read_native_turn_text("agent-permission").await, ["hello"]);
}

#[tokio::test]
async fn malformed_known_acp_text_does_not_replace_a_later_valid_delta() {
    assert_eq!(
        read_native_turn_text("malformed-known-text").await,
        ["hello"]
    );
}

#[tokio::test]
async fn literal_unicode_spelling_and_actual_unicode_stay_distinct_on_the_native_wire() {
    assert_eq!(
        read_native_turn_text("literal-escaped-unicode").await,
        [r"literal \u03bb", "decoded λ", "hello"]
    );
}

#[tokio::test]
async fn missing_native_resume_on_one_route_does_not_close_another_running_conversation() {
    let absent = TempDir::new().unwrap();
    let live = TempDir::new().unwrap();
    let a = stub(absent.path(), "kimi");
    let mut started = stub(live.path(), "kimi")
        .start_with_access(params(live.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(prompt("wait")).await.unwrap();
    assert!(matches!(
        next(&mut started).await,
        HarnessEvent::TurnStarted { .. }
    ));
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TextDelta { text, .. } if text == "waiting")
    );
    let mut options = params(absent.path());
    options.resume = Some(ID.into());
    let failure = a
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.code, code::SESSION_NOT_FOUND);
    assert!(!absent.path().join("created").exists());

    started.session.interrupt().await.unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnAborted { turn_id } if turn_id == "wait")
    );
    started
        .session
        .prompt(prompt("sibling-still-runs"))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "sibling-still-runs")
    );
    assert!(
        acp_calls(live.path())
            .iter()
            .any(|e| e["method"] == "session/prompt")
    );
    started.session.terminate(Duration::from_secs(1)).await;

    std::fs::write(absent.path().join("history"), "seeded").unwrap();
    let reopened = a
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(reopened.result.resumed);
    assert_eq!(reopened.result.native_session_id.as_str(), ID);
    assert!(
        !acp_calls(absent.path())
            .iter()
            .any(|e| e["method"] == "session/new")
    );
    reopened.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn non_authenticated_discovery_never_starts_the_kimi_catalog_helper() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    let reject = root.join("reject-auth.json");
    let account = root.join("account-helper-launched");
    for (error, expected) in [
        (-32000, AuthState::Unauthenticated),
        (-32603, AuthState::Unknown),
    ] {
        std::fs::write(
            &reject,
            serde_json::json!({"code":error,"message":"fixture refused"}).to_string(),
        )
        .unwrap();
        let found = harness.discover().await.unwrap();
        assert_eq!(found.auth, expected);
        assert!(found.models.is_empty());
        assert!(!account.exists());
    }
    std::fs::remove_file(reject).unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert!(!found.models.is_empty());
    assert!(account.exists());
    assert!(!root.join("created").exists());
}

#[tokio::test]
async fn kimi_preserves_distinct_unsupported_empty_failed_and_recovered_quota_reads() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    let disabled = root.join("no-managed-account");
    let rejected = root.join("fail-account-usage");
    let quota = root.join("usage-fixture.json");
    std::fs::write(&disabled, "").unwrap();
    assert!(harness.rate_limits().await.unwrap().is_none());
    std::fs::remove_file(disabled).unwrap();
    std::fs::write(&quota, "{}").unwrap();
    assert!(harness.rate_limits().await.unwrap().unwrap().is_empty());

    std::fs::write(&rejected, "").unwrap();
    assert!(harness.rate_limits().await.is_err());
    std::fs::remove_file(rejected).unwrap();
    std::fs::write(
        quota,
        r#"{"limit5h":{"usedRatio":0.25,"resetAt":1893474000}}"#,
    )
    .unwrap();
    let windows = harness.rate_limits().await.unwrap().unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].remaining_percent, 75);
    assert_eq!(windows[0].resets_at, Some(1893474000));
}

#[tokio::test]
async fn malformed_kimi_catalog_entries_do_not_change_valid_ids_or_efforts() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    std::fs::write(root.join("model-list.json"), serde_json::json!([
        null, {"model":""}, {"model":42},
        {"model":"provider/opaque model","display_name":"Exact display","support_efforts":[false,"high",1]},
        {"model":"kimi-code/pro","display_name":"Exact display","capabilities":["always_thinking"],"support_efforts":["max"],"default_effort":"max"}
    ]).to_string()).unwrap();
    let models = harness.discover().await.unwrap().models;
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["provider/opaque model", "kimi-code/pro", "default"]
    );
    assert_eq!(models[0].display_name.as_deref(), Some("Exact display"));
    assert_eq!(
        models[0]
            .effort_levels
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["off", "high"]
    );
    assert_eq!(models[1].display_name.as_deref(), Some("Exact display"));
    assert_eq!(
        models[1]
            .effort_levels
            .iter()
            .map(|effort| effort.id.as_str())
            .collect::<Vec<_>>(),
        ["max"]
    );
    assert_eq!(models[1].default_effort.as_deref(), Some("max"));
    assert!(models[1].is_default);
}

#[tokio::test]
async fn resumed_kimi_default_model_keeps_the_native_model_and_applies_only_explicit_effort() {
    for effort in [None, Some("high")] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        std::fs::write(root.join("history"), "fixture").unwrap();
        let mut options = params(root);
        options.resume = Some(ID.into());
        options.model = Some("default".into());
        options.effort = effort.map(str::to_owned);
        let started = stub(root, "kimi")
            .start_with_access(options, AccessMode::Full)
            .await
            .unwrap();
        assert!(started.result.resumed);
        assert_eq!(started.result.native_session_id.as_str(), ID);
        let calls = acp_calls(root);
        let config: Vec<_> = calls
            .iter()
            .filter(|e| e["method"] == "session/set_config_option")
            .collect();
        if let Some(effort) = effort {
            assert_eq!(config.len(), 1);
            assert_eq!(
                config[0]["params"],
                serde_json::json!({"sessionId":ID,"configId":"thinking","value":effort})
            );
        } else {
            assert!(config.is_empty());
        }
        assert!(!root.join("created").exists());
        started.session.terminate(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn optional_account_config_failure_keeps_exact_kimi_catalog_and_recovers_default() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    let unavailable = root.join("fail-model-config");
    std::fs::write(&unavailable, "").unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(found.auth, AuthState::Authenticated);
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("default", true),
            ("kimi-code/compact", false),
            ("kimi-code/pro", false)
        ]
    );
    assert_eq!(
        found.models[1].display_name.as_deref(),
        Some("Kimi Compact")
    );
    assert_eq!(found.models[2].default_effort.as_deref(), Some("max"));

    std::fs::remove_file(unavailable).unwrap();
    let found = harness.discover().await.unwrap();
    assert_eq!(
        found
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect::<Vec<_>>(),
        [
            ("kimi-code/compact", false),
            ("kimi-code/pro", true),
            ("default", false)
        ]
    );
    assert!(!root.join("created").exists());
}

#[tokio::test]
async fn resumed_kimi_sends_exact_nondefault_model_id_before_the_effort_write() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let id = " Model/2:preview ";
    std::fs::write(root.join("opaque-model"), "").unwrap();
    std::fs::write(root.join("history"), "fixture").unwrap();
    let mut selected = params(root);
    selected.resume = Some(ID.into());
    selected.model = Some(id.into());
    let mut started = stub(root, "kimi")
        .start_with_access(selected, AccessMode::Full)
        .await
        .unwrap();
    assert!(started.result.resumed);
    assert_eq!(started.result.native_session_id.as_str(), ID);
    let calls = acp_calls(root);
    let methods: Vec<_> = calls
        .iter()
        .map(|e| e["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "session/resume",
            "session/set_config_option",
            "session/set_config_option",
            "session/set_mode"
        ]
    );
    assert_eq!(
        calls[2]["params"],
        serde_json::json!({"configId":"model","sessionId":ID,"value":id})
    );
    assert_eq!(
        calls[3]["params"],
        serde_json::json!({"configId":"thinking","sessionId":ID,"value":"high"})
    );
    started
        .session
        .prompt(prompt("resumed-opaque"))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut started).await, HarnessEvent::TurnStarted { turn_id } if turn_id == "resumed-opaque")
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn native_quota_returns_only_explicit_valid_resets_for_each_window() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root, "with-api");
    std::fs::write(
        root.join("usage-fixture.json"),
        r#"{
        "limit5h":{"usedRatio":1,"resetAt":"2030-01-01T05:00:00Z"},
        "limit7d":{"usedRatio":1},
        "monthTotal":{"usedRatio":0,"resetAt":1893474000},
        "monthCode":{"usedRatio":1,"resetAt":0}
    }"#,
    )
    .unwrap();
    let limits = harness.rate_limits().await.unwrap().unwrap();
    let values: Vec<_> = limits
        .iter()
        .map(|w| (w.name.as_deref(), w.remaining_percent, w.resets_at))
        .collect();
    assert_eq!(
        values,
        [
            (None, 0, Some(1893474000)),
            (None, 0, None),
            (Some("Monthly"), 100, Some(1893474000)),
            (Some("Monthly Kimi Code"), 0, None),
        ]
    );
}

#[tokio::test]
async fn incomplete_kimi_quota_preserves_valid_windows_and_independent_routes() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let a = stub(first.path(), "with-api");
    let b = stub(second.path(), "with-api");
    let bad = first.path().join("fail-account-usage");
    std::fs::write(&bad, "").unwrap();
    std::fs::write(
        second.path().join("usage-fixture.json"),
        r#"{"limit5h":{"usedRatio":0.5,"resetAt":1893474000}}"#,
    )
    .unwrap();

    let (failed, healthy) = tokio::join!(a.rate_limits(), b.rate_limits());
    assert!(failed.is_err());
    let healthy = healthy.unwrap().unwrap();
    assert_eq!(healthy.len(), 1);
    assert_eq!(healthy[0].remaining_percent, 50);
    assert_eq!(healthy[0].resets_at, Some(1893474000));

    std::fs::remove_file(bad).unwrap();
    std::fs::write(
        first.path().join("usage-fixture.json"),
        r#"{
            "limit5h":{"usedRatio":"bad","resetAt":1893474000},
            "limit7d":{"usedRatio":0.25,"resetAt":"unknown"},
            "monthTotal":{"usedRatio":0.75,"resetAt":1893475000}
        }"#,
    )
    .unwrap();
    let recovered = a.rate_limits().await.unwrap().unwrap();
    let windows: Vec<_> = recovered
        .iter()
        .map(|w| (w.name.as_deref(), w.remaining_percent, w.resets_at))
        .collect();
    assert_eq!(
        windows,
        [(None, 75, None), (Some("Monthly"), 25, Some(1893475000))]
    );
    assert_eq!(b.rate_limits().await.unwrap().unwrap(), healthy);
}
