use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use hoh_external_harness::{
    AccessMode, AuthState, ExternalHarness, HarnessAction, HarnessEvent, HarnessPolicy,
    NetworkAccess, PromptImage, PromptParams, SandboxMode, StartParams, TitleRequest,
    VersionStatus, code,
};
use hoh_harness_pi::PiHarness;
use tempfile::TempDir;

const ID: &str = "30ef5cde-f3d8-4a0e-a933-1308bf671102";

fn params(cwd: &Path) -> StartParams {
    StartParams {
        session_id: "test".into(),
        cwd: cwd.to_str().unwrap().into(),
        cwd_identity: None,
        model: Some("mock/model".into()),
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

fn stub(dir: &Path) -> PiHarness {
    let path = dir.join("pi");
    std::fs::write(&path, r#"#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import time

def emit(record):
    print(json.dumps(record), flush=True)

root = pathlib.Path(__file__).parent
args = sys.argv[1:]
if (root / "trace-argv").exists():
    with (root / "argv.jsonl").open("a") as out:
        print(json.dumps({"args":args,"cwd":str(pathlib.Path.cwd())}), file=out)
if args == ["--version"]:
    if (root / "slow-version").exists():
        import time
        (root / "version-started").touch()
        time.sleep(27)
    fixture = root / "version-banner"
    print(fixture.read_text() if fixture.exists() else "1.6.1")
    sys.exit(0)
assert {"--no-approve", "--no-extensions", "--no-mcp", "--offline"} <= set(args)
session_id = "30ef5cde-f3d8-4a0e-a933-1308bf671102"
resume = "--session-id" in args
if "--no-session" in args:
    assert "--no-tools" in args
    saved = None
else:
    saved = pathlib.Path(args[args.index("--session-dir") + 1]) / "history"
    (pathlib.Path(__file__).parent / "native-session-started").touch()
    if resume:
        assert args[args.index("--session-id") + 1] == session_id
endpoint = root / "endpoint"
model = {"provider": "mock", "id": "model", "name": "Test Model", "api": "openai-completions",
         "baseUrl": endpoint.read_text() if endpoint.exists() else "https://original.example/v1"}
active_tool = False
pending_prompt = None
for line in sys.stdin:
    request = json.loads(line)
    method = request["type"]
    data = None
    if method == "get_state":
        data = {"sessionId": session_id, "messageCount": int(resume and saved.exists()), "model": model, "thinkingLevel": "high"}
        if (root / "invalid-state").exists():
            del data["sessionId"]
        if resume and (root / "invalid-resume-state").exists():
            del data["messageCount"]
        if (root / "unknown-active-model").exists():
            del data["model"]
        if not resume and saved is not None:
            saved.touch()
    elif method == "get_available_models":
        (root / "model-list-called").touch()
        models = [model]
        if (root / "offer-nested").exists():
            models.extend({"provider":provider,"id":"nested/model","name":"Nested Model"} for provider in ("mock", "another"))
        data = {"models": models}
        fixture = root / "machine-models"
        if fixture.exists():
            assert saved is None and "--no-skills" in args and "--no-prompt-templates" in args
            variant = fixture.read_text()
            if variant == "reject":
                emit({"id":request["id"], "type":"response", "command":method, "success":False, "error":"Unable to list models"})
                continue
            data = {"models": {
                "empty": [],
                "malformed": {},
                "missing": None,
                "invalid-entry": [{"provider": "mock"}],
                "mixed": [{"provider": "mock"}, model],
            }[variant]}
            if variant == "missing":
                del data["models"]

        if (root / "model-matrix").exists():
            data["models"].extend([
                dict(model, provider="other", reasoning=False),
                dict(model, id="second", reasoning=True, thinkingLevelMap={"off":None, "medium":None, "xhigh":"high"}),
            ])
    elif method == "get_available_thinking_levels":
        if (root / "reject-thinking").exists():
            emit({"id":request["id"], "type":"response", "command":method, "success":False, "error":"Unknown command"})
            continue
        data = {"levels": ["off", "low"] if model["id"] == "nested/model" else ["off", "high"]}
    elif method == "get_commands":
        assert saved is None and "--no-tools" in args
        assert pathlib.Path("workspace-marker").is_file()
        marker = pathlib.Path("workspace-marker").read_text()
        if marker == "held":
            import time
            pathlib.Path("probe-entered").touch()
            deadline = time.monotonic() + 5
            while not pathlib.Path("probe-release").exists() and time.monotonic() < deadline:
                time.sleep(0.005)
            assert pathlib.Path("probe-release").exists()

        if marker == "reject":
            emit({"id":request["id"], "type":"response", "command":method, "success":False, "error":"Unable to discover commands"})
            continue
        if marker == "malformed":
            emit({"id":request["id"], "type":"response", "command":method, "success":True, "data":{"commands":{}}})
            continue
        if marker in ("ordered-skills", "no-skills"):
            commands = [{"name": "summary", "source": "prompt"}]
            if marker == "ordered-skills":
                commands.extend([
                    {"name": "skill:zebra", "source": "skill"},
                    {"name": "skill:2review", "source": "skill"},
                    {"name": "skill:alpha", "source": "skill"},
                ])
            emit({"id":request["id"], "type":"response", "command":method, "success":True, "data":{"commands":commands}})
            continue
        data = {"commands": [
            {"name": "summary", "source": "extension"},
            {"name": "summary", "source": "prompt", "description": "Summarize the release", "sourceInfo": {"path": str(pathlib.Path.cwd() / "summary.md")}},
            {"name": "skill:ship", "source": "skill", "description": "Prepare release", "sourceInfo": {"path": str(pathlib.Path.cwd() / ".pi/skills/ship.md")}, "path": str(pathlib.Path.cwd() / "ignored.md")},
            {"name": "skill:ship", "source": "skill"},
            {"name": "run-extension", "source": "extension"},
        ]}
        if marker.startswith("catalog:"):
            name = marker.removeprefix("catalog:")
            data = {"commands": [{"name":name, "source":"prompt"}, {"name":"skill:" + name, "source":"skill"}]}
    elif method == "set_model":
        assert not (root / "reject-model-selection").exists()
        (root / "selected-model.json").write_text(json.dumps({"provider":request["provider"], "modelId":request["modelId"]}))
        assert request["provider"] in {"mock", "another"}
        assert request["modelId"] in {"model", "nested/model"}
        model.update(provider=request["provider"], id=request["modelId"])
        data = model
    elif method == "set_thinking_level":
        assert request["level"] == ("low" if model["id"] == "nested/model" else "high")
    elif method == "abort":
        if active_tool or pending_prompt is not None:
            emit({"id":request["id"], "type":"response", "command":method, "success":True})
            if active_tool:
                active_tool = False
                emit({"type":"tool_execution_end","toolCallId":"held-tool","result":{"content":[{"type":"text","text":"cancelled"}]},"isError":True})
            else:
                emit({"id":pending_prompt, "type":"response", "command":"prompt", "success":True, "data":{"disposition":"started"}})
                pending_prompt = None
            emit({"type":"agent_settled", "aborted":True})
            continue
        data = {}
    elif method == "prompt":
        assert not request["images"] or request["images"] == [{"type":"image", "mimeType":"image/png", "data":"aW1n"}]
        if (root / "exit-during-prompt").exists():
            sys.exit(0)
        if (root / "trace-prompt").exists():
            (root / "prompt.json").write_text(json.dumps(request))
        if request["message"] == "hold-prompt-ack":
            pending_prompt = request["id"]
            continue
        if request["message"] == "exit-before-ack":
            sys.exit(7)
        if request["message"] in ["reject", "reject-secret"]:
            detail = "Request rejected" if request["message"] == "reject" else "invalid key sk-ant-api03-SECRETSECRETSECRETSECRET1234567890"
            emit({"id":request["id"], "type":"response", "command":"prompt", "success":False, "error":detail})
            continue
        if request["message"] in ["bad-id", "bad-command", "bad-success"]:
            emit({"id":"unknown" if request["message"] == "bad-id" else request["id"],
                  "type":"response", "command":"other" if request["message"] == "bad-command" else method,
                  "success":"yes" if request["message"] == "bad-success" else True, "data":{}})
            continue
        data = {"disposition": "handled" if request["message"] == "/handled" else "started"}
    rejected = method == "prompt" and request["message"] == "rpc-fail"
    if method == "set_model" and (root / "reject-first-selection").exists() and not (root / "set-model-failed").exists():
        (root / "set-model-failed").touch()
        rejected = True
    emit({"id": request["id"], "type": "response", "command": method,
          "success": not rejected, "data": data,
          "error": ("synthetic prompt rejection" if method == "prompt" else "synthetic command rejection") if rejected else None})
    if method == "abort":
        if not (root / "never-settle-after-abort").exists():
            time.sleep(0.25)
            emit({"type":"agent_settled","aborted":True})
    if method == "set_thinking_level" and (root / "break-stdin").exists():
        os.close(0)
        (root / "stdin-closed").touch()
        time.sleep(20)
        sys.exit(0)
    if method == "prompt" and not rejected and data["disposition"] == "started":
        if request["message"] == "hold":
            emit({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"still working"}})
            continue
        saved.touch()
        if request["message"] == "hold-active-tool":
            active_tool = True
            emit({"type":"tool_execution_start", "toolCallId":"held-tool", "toolName":"bash", "args":{"command":"pwd"}})
            emit({"type":"tool_execution_update", "toolCallId":"held-tool", "partialResult":{"content":[{"type":"text","text":"running"}]}})
            continue
        if request["message"] == "mixed-file-outcomes":
            for item, name, path in [("failed", "write", "draft file.md"), ("done", "edit", "notes/kept.md")]:
                emit({"type":"tool_execution_start", "toolCallId":item, "toolName":name, "args":{"path":path}})
            for item, output, failure in [("failed", "write was refused", True), ("done", "updated", False)]:
                emit({"type":"tool_execution_end", "toolCallId":item, "result":{"content":[{"type":"text","text":output}]}, "isError":failure})
            emit({"type":"agent_settled", "aborted":False})
            continue
        if request["message"] in ["file-edit", "file-write", "file-non-string"]:
            tool = "write" if request["message"] == "file-write" else "edit"
            target = 42 if request["message"] == "file-non-string" else "docs/notes file.md"
            emit({"type":"tool_execution_start", "toolCallId":"file-1", "toolName":tool, "args":{"path":target}})
            emit({"type":"tool_execution_end", "toolCallId":"file-1", "result":{"content":[{"type":"text", "text":"updated"}]}, "isError":False})
            emit({"type":"agent_settled", "aborted":False})
            continue
        if request["message"] in ["exit-during-tool", "exit-during-tool-error"]:
            emit({"type":"tool_execution_start", "toolCallId":"active-tool", "toolName":"bash", "args":{"command":"pwd"}})
            emit({"type":"tool_execution_update", "toolCallId":"active-tool", "partialResult":{"content":[{"type":"text", "text":"working"}]}})
            sys.exit(0 if request["message"] == "exit-during-tool" else 7)
        if request["message"] == "nested-tool":
            emit({"type":"tool_execution_start", "toolCallId":"parent", "toolName":"parent", "args":{}})
            emit({"type":"tool_execution_start", "toolCallId":"child", "parentToolCallId":"parent", "toolName":"bash", "args":{"command":"pwd"}})
            for item, parent, output in [("child", "parent", "child"), ("parent", None, "parent"), ("child", "parent", "child more")]:
                emit({"type":"tool_execution_update", "toolCallId":item, "parentToolCallId":parent, "partialResult":{"content":[{"type":"text","text":output}]}})
            for item, parent, result in [("child", "parent", "child more"), ("parent", None, "parent")]:
                emit({"type":"tool_execution_end", "toolCallId":item, "parentToolCallId":parent, "result":{"content":[{"type":"text","text":result}]}, "isError":False})
            emit({"type":"agent_settled", "aborted":False})
            continue
        if request["message"] == "outcome-aborted":
            emit({"type":"agent_settled", "aborted":True})
            continue
        if request["message"] == "nonassistant-error":
            emit({"type":"message_end", "message":{"role":"user", "stopReason":"error", "errorMessage":"not a model failure"}})
            emit({"type":"agent_settled", "aborted":False})
            continue
        if request["message"] == "mixed-tool-output":
            for item in ["mixed", "other"]:
                emit({"type":"tool_execution_start", "toolCallId":item, "toolName":"bash", "args":{"command":"pwd"}})
            image = {"type":"image", "mimeType":"image/png", "data":"aW1n"}
            for item, text in [("mixed", "first"), ("other", "peer"), ("mixed", "first second")]:
                content = [{"type":"text","text":text}]
                if item == "mixed":
                    content.insert(0, image)
                emit({"type":"tool_execution_update","toolCallId":item,"partialResult":{"content":content}})
            for item, content in [("mixed", [image, {"type":"text","text":"first second"}]), ("other", [{"type":"text","text":"peer"}])]:
                emit({"type":"tool_execution_end","toolCallId":item,"result":{"content":content},"isError":False})
            emit({"type":"agent_settled", "aborted":False})
            continue
        if request["message"] == "tool-error":
            emit({"type":"tool_execution_start", "toolCallId":"failed-tool", "toolName":"bash", "args":{"command":"false"}})
            emit({"type":"tool_execution_end", "toolCallId":"failed-tool", "result":{"content":[{"type":"text", "text":"exit 1"}]}, "isError":True})
            emit({"type":"agent_settled", "aborted":False})
            continue
        message = {"role": "assistant", "content": [{"type": "text", "text": "Hello"}, {"type": "thinking", "thinking": "Plan"}]}
        for kind, delta in [("text_delta", "Hello"), ("thinking_delta", "Plan")]:
            emit({"type": "message_update", "assistantMessageEvent": {"type": kind, "delta": delta}})
        emit({"type": "message_end", "message": message})
        emit({"type": "tool_execution_start", "toolCallId": "tool-1", "toolName": "bash", "args": {"command": "pwd"}})
        for output in ["/pro", "/project"]:
            emit({"type": "tool_execution_update", "toolCallId": "tool-1", "partialResult": {"content": [{"type": "text", "text": output}]}})
        emit({"type": "tool_execution_end", "toolCallId": "tool-1", "result": {"content": [{"type": "text", "text": "/project"}]}, "isError": False})
        messages = [message]
        if request["message"] == "hello":
            # Pi can put images from both the user and a tool in this one record.
            for role, megabytes in [("user", 5), ("toolResult", 4)]:
                messages.append({"role": role, "content": [
                    {"type": "image", "mimeType": "image/png", "data": "A" * (megabytes * 1024 * 1024)}
                ]})
        emit({"type": "agent_end", "willRetry": True, "messages": messages})
        emit({"type": "message_end", "message": {"role": "assistant", "stopReason": "error", "errorMessage": "provider error"}})
        if request["message"] != "fail":
            emit({"type": "message_end", "message": message})
        emit({"type": "agent_settled", "aborted": False})
"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    PiHarness::new(path, dir.join("sessions"))
}

#[tokio::test]
async fn workspace_get_commands_uses_no_session_or_extensions() {
    let dir = TempDir::new().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    std::fs::write(cwd.join("workspace-marker"), "probe cwd").unwrap();
    let pi = stub(&cwd);

    let catalog = pi.commands(cwd.clone()).await.unwrap();
    assert_eq!(catalog.commands.len(), 1);
    assert_eq!(catalog.commands[0].name, "summary");
    assert_eq!(catalog.skills.len(), 1);
    assert_eq!(catalog.skills[0].name, "ship");
    assert_eq!(
        catalog.skills[0].description.as_deref(),
        Some("Prepare release")
    );
    assert_eq!(catalog.skills[0].source_file, Some(cwd.join(".pi/skills/ship.md")));
    assert!(catalog.commands[0].source_file.is_none());
    assert!(!cwd.join("sessions").exists());
}

#[tokio::test]
async fn a_failed_prompt_write_emits_failure_without_starting_a_turn() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("break-stdin"), "").unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !dir.path().join("stdin-closed").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake Pi must close stdin before the prompt is written");
    let result = started
        .session
        .prompt(PromptParams {
            turn_id: "write-failed".into(),
            text: "Synthetic prompt".into(),
            ..Default::default()
        })
        .await;
    assert!(result.is_err());
    let event = tokio::time::timeout(Duration::from_secs(3), started.events.recv())
        .await
        .unwrap();
    assert!(
        matches!(event, Some(HarnessEvent::TurnFailed { turn_id, .. }) if turn_id == "write-failed")
    );
}

#[tokio::test]
async fn title_generation_is_unavailable_on_a_native_pi_session() {
    let dir = TempDir::new().unwrap();
    let started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let failure = started
        .session
        .generate_title(TitleRequest {
            prompt: "Private chat excerpt".into(),
            model: Some("mock/model".into()),
            ..TitleRequest::default()
        })
        .await
        .unwrap_err();
    assert_eq!(failure.code, code::POLICY_UNAVAILABLE);
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn discovers_streams_and_resumes_only_an_existing_native_history() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let (found, version) = pi.discover_with_status().await.unwrap();
    assert_eq!(version, VersionStatus::Supported);
    assert!(found.installed);
    assert_eq!(found.models[0].id, "mock/model");
    assert_eq!(found.models[0].default_effort.as_deref(), Some("high"));
    assert_eq!(found.supported_access_modes, Some(vec![AccessMode::Full]));

    let mut params = params(dir.path());
    let mut started = pi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .unwrap();
    assert_eq!(started.result.native_session_id.as_str(), ID);
    let events_for = |text: &str| PromptParams {
        text: text.into(),
        turn_id: text.into(),
        images: vec![PromptImage {
            media_type: "image/png".into(),
            data: "aW1n".into(),
            name: None,
        }],
        ..Default::default()
    };
    for text in ["hello", "/handled", "fail", "rpc-fail", "after-rpc-fail"] {
        let result = started.session.prompt(events_for(text)).await;
        assert_eq!(result.is_err(), text == "rpc-fail");
        // Read until actual settlement, including any work after agent_end.
        let mut events = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
                .await
                .unwrap()
                .unwrap();
            let finished = matches!(
                event,
                HarnessEvent::TurnCompleted { .. } | HarnessEvent::TurnFailed { .. }
            );
            events.push(event);
            if finished {
                break;
            }
        }
        assert!(matches!(&events[0], HarnessEvent::TurnStarted { turn_id } if turn_id == text));
        if text == "hello" {
            let output: String = events
                .iter()
                .filter_map(|event| match event {
                    HarnessEvent::ItemOutput { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(output, "/project");
            assert!(events.iter().any(
                |event| matches!(event, HarnessEvent::TextDelta { text, .. } if text == "Hello")
            ));
            assert!(events.iter().any(
                |event| matches!(event, HarnessEvent::ReasoningDelta { text, .. } if text == "Plan")
            ));
            assert!(events.iter().any(|event| matches!(event, HarnessEvent::ItemStarted { action: HarnessAction::Command { command, .. }, .. } if command == "pwd")));
            assert!(events.iter().any(|event| matches!(event, HarnessEvent::ItemCompleted { output: Some(output), .. } if output == "/project")));
        }
        if text == "fail" {
            assert!(
                matches!(events.last(), Some(HarnessEvent::TurnFailed { error, .. }) if error.message == "provider error")
            );
        } else if text == "rpc-fail" {
            assert!(
                matches!(events.last(), Some(HarnessEvent::TurnFailed { turn_id, error }) if turn_id == text && error.message == "synthetic prompt rejection")
            );
        } else {
            assert!(
                matches!(events.last(), Some(HarnessEvent::TurnCompleted { turn_id }) if turn_id == text)
            );
        }
    }

    started.session.terminate(Duration::from_millis(200)).await;
    params.resume = Some(started.result.native_session_id);
    let resumed = pi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .unwrap();
    assert!(resumed.result.resumed);
    resumed.session.terminate(Duration::from_millis(200)).await;
    let invalid_state = dir.path().join("invalid-resume-state");
    std::fs::write(&invalid_state, "").unwrap();
    let error = pi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::PROTOCOL);
    std::fs::remove_file(invalid_state).unwrap();
    std::fs::remove_file(dir.path().join("sessions/history")).unwrap();
    let error = pi
        .start_with_access(params, AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::SESSION_NOT_FOUND);
}

#[tokio::test]
async fn reuses_a_partially_configured_session_and_drops_incompatible_effort() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("offer-nested"), "").unwrap();
    std::fs::write(dir.path().join("reject-first-selection"), "").unwrap();
    let pi = stub(dir.path());
    let mut params = params(dir.path());
    params.model = Some("another/nested/model".into());
    let error = pi
        .start_with_access(params.clone(), AccessMode::Full)
        .await
        .err()
        .expect("the first model selection is rejected after session creation");
    assert!(error.message.contains("synthetic command rejection"));
    assert!(dir.path().join("sessions/history").exists());

    let started = pi
        .start_with_access(params, AccessMode::Full)
        .await
        .expect("retry should reuse the native conversation");
    assert!(started.result.resumed);
    assert_eq!(started.result.native_session_id.as_str(), ID);
    started.session.terminate(Duration::from_millis(200)).await;
}

#[tokio::test]
async fn rejects_an_invalid_model_before_starting_a_native_pi_session() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut params = params(dir.path());
    params.model = Some("missing/model".into());
    let failure = pi
        .start_with_access(params, AccessMode::Full)
        .await
        .err()
        .expect("an unavailable model must fail in the catalog preflight");
    assert!(failure.message.contains("choose an available replacement"));
    assert!(!dir.path().join("native-session-started").exists());
}

#[tokio::test]
async fn a_second_pi_prompt_is_explicitly_rejected_while_the_first_turn_runs() {
    let dir = TempDir::new().unwrap();
    let started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let first = PromptParams {
        turn_id: "first".into(),
        text: "hold".into(),
        ..Default::default()
    };
    let second = PromptParams {
        turn_id: "second".into(),
        text: "keep this draft".into(),
        ..Default::default()
    };
    let (first_result, second_result) = tokio::join!(
        started.session.prompt(first),
        started.session.prompt(second),
    );
    first_result.expect("the first prompt is admitted");
    let failure = second_result.expect_err("the concurrent prompt must not start another Pi turn");
    assert!(failure.message.contains("This message was not sent"));
    assert!(failure.message.contains("retry the saved message"));
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn abort_rpc_ack_does_not_settle_pi_until_agent_settled_arrives() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            turn_id: "stopping".into(),
            text: "hold".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TurnStarted { .. })
    ));
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TextDelta { .. })
    ));
    started.session.interrupt().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), started.events.recv())
            .await
            .is_err(),
        "abort RPC success acknowledges only the request"
    );
    assert!(
        matches!(tokio::time::timeout(Duration::from_secs(2), started.events.recv()).await.unwrap(),
        Some(HarnessEvent::TurnAborted { turn_id }) if turn_id == "stopping")
    );
    started.session.terminate(Duration::from_millis(100)).await;
}

#[tokio::test(flavor = "current_thread")]
async fn pi_without_agent_settled_fails_and_ends_the_session_at_a_bound() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(PromptParams {
            turn_id: "stopping".into(),
            text: "hold".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TurnStarted { .. })
    ));
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TextDelta { .. })
    ));
    std::fs::write(dir.path().join("never-settle-after-abort"), "").unwrap();

    started.session.interrupt().await.unwrap();
    tokio::time::pause();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), started.events.recv())
            .await
            .is_err(),
        "abort RPC success is not an agent_settled event"
    );
    tokio::time::advance(Duration::from_secs(31)).await;

    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(1), started.events.recv())
            .await
            .unwrap(),
        Some(HarnessEvent::TurnFailed { turn_id, error })
            if turn_id == "stopping" && error.message.contains("did not confirm the Stop request")
                && error.message.contains("will not resend it automatically")
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(1), started.events.recv())
            .await
            .unwrap(),
        Some(HarnessEvent::SessionEnded { .. })
    ));
}

#[tokio::test]
async fn a_pi_process_exit_during_a_prompt_reports_uncertain_failure_not_success() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    std::fs::write(dir.path().join("exit-during-prompt"), "").unwrap();
    let result = started
        .session
        .prompt(PromptParams {
            turn_id: "crashed-run".into(),
            text: "preserve this request".into(),
            ..Default::default()
        })
        .await;
    assert!(result.is_err(), "Pi never confirmed prompt receipt");
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TurnStarted { turn_id }) if turn_id == "crashed-run"
    ));
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::TurnFailed { turn_id, error })
            if turn_id == "crashed-run"
                && error.message.contains("before the outcome of this message was confirmed")
                && error.message.contains("will not resend the message automatically")
    ));
    assert!(matches!(
        started.events.recv().await,
        Some(HarnessEvent::SessionEnded { .. })
    ));
}

#[tokio::test]
async fn discovery_distinguishes_a_missing_pi_from_an_unrunnable_executable() {
    let dir = TempDir::new().unwrap();
    let executable = dir.path().join("pi");
    let pi = PiHarness::new(executable.clone(), dir.path().join("sessions"));
    assert!(!pi.discover().await.unwrap().installed);

    std::fs::write(&executable, "").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o644)).unwrap();
    let found = pi.discover().await.unwrap();
    assert!(found.installed);
    assert!(found.detail.unwrap().contains("Permission denied"));
    let error = pi
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::PERMISSION_DENIED);
}

#[tokio::test]
async fn requires_full_access_before_starting_pi() {
    let dir = TempDir::new().unwrap();
    let pi = PiHarness::new(dir.path().join("missing"), dir.path().join("sessions"));
    let mut params = params(dir.path());
    for access in [
        AccessMode::Confirm,
        AccessMode::AutoAcceptEdits,
        AccessMode::Auto,
        AccessMode::AcceptEdits,
    ] {
        let error = pi
            .start_with_access(params.clone(), access)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, code::POLICY_UNAVAILABLE);
    }
    params.policy.sandbox = SandboxMode::ReadOnly;
    let error = pi
        .start_with_access(params, AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::POLICY_UNAVAILABLE);
    assert!(!dir.path().join("sessions").exists());
}

// T3 packages/provider-pi/src/server/adapter.test.ts selects a provider and a model id containing
// a slash separately. Atelier's public model id uses the first slash as the provider separator.
#[tokio::test]
async fn t3_model_selection_keeps_nested_model_ids_intact_on_the_native_wire() {
    for (model, expected) in [
        (
            "mock/nested/model",
            serde_json::json!({"provider":"mock","modelId":"nested/model"}),
        ),
        (
            "another/nested/model",
            serde_json::json!({"provider":"another","modelId":"nested/model"}),
        ),
    ] {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("offer-nested"), "").unwrap();
        let pi = stub(dir.path());
        let mut options = params(dir.path());
        options.model = Some(model.into());
        let started = pi
            .start_with_access(options, AccessMode::Full)
            .await
            .unwrap();
        let recorded: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("selected-model.json")).unwrap())
                .unwrap();
        assert_eq!(recorded, expected);
        started.session.terminate(Duration::from_secs(1)).await;
    }
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut options = params(dir.path());
    options.model = Some("default".into());
    let started = pi
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(!dir.path().join("selected-model.json").exists());
    started.session.terminate(Duration::from_secs(1)).await;
}

// T3 Pi adapter tests cover error settlement followed by later work. The native session should
// retain the same identity after a failed turn, a successful turn, and a cold resume.
#[tokio::test]
async fn t3_failed_pi_turn_does_not_poison_a_followup_or_saved_session() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut options = params(dir.path());
    let mut started = pi
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .unwrap();
    let native = started.result.native_session_id.clone();
    for (turn, expect_failure) in [("fail", true), ("retry", false)] {
        started
            .session
            .prompt(PromptParams {
                text: turn.into(),
                turn_id: turn.into(),
                images: vec![PromptImage {
                    media_type: "image/png".into(),
                    data: "aW1n".into(),
                    name: None,
                }],
                ..Default::default()
            })
            .await
            .unwrap();
        let mut events = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
                .await
                .unwrap()
                .unwrap();
            let terminal = matches!(
                event,
                HarnessEvent::TurnCompleted { .. } | HarnessEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
            assert!(events.len() < 30);
        }
        assert!(matches!(&events[0], HarnessEvent::TurnStarted { turn_id } if turn_id == turn));
        if expect_failure {
            assert!(
                matches!(events.last(), Some(HarnessEvent::TurnFailed {turn_id,error}) if turn_id == turn && error.message == "provider error")
            );
        } else {
            assert!(
                matches!(events.last(), Some(HarnessEvent::TurnCompleted {turn_id}) if turn_id == turn)
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, HarnessEvent::TextDelta {text,..} if text == "Hello"))
            );
        }
    }
    started.session.terminate(Duration::from_secs(1)).await;
    options.resume = Some(native.clone());
    let resumed = pi
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(resumed.result.resumed);
    assert_eq!(resumed.result.native_session_id, native);
    resumed.session.terminate(Duration::from_secs(1)).await;
}

// T3 provider-pi/adapter.test.ts creates usable fresh work after an unsuccessful native resume.
// This fake uses a fixed native ID, so the assertion concerns failed-resume cleanup and retry,
// not T3's distinct-ID allocation policy.
#[tokio::test]
async fn t3_missing_pi_history_does_not_prevent_a_later_fresh_start() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut options = params(dir.path());
    options.resume = Some(ID.into());
    let error = pi
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::SESSION_NOT_FOUND);
    options.resume = None;
    let mut started = pi
        .start_with_access(options.clone(), AccessMode::Full)
        .await
        .unwrap();
    assert!(!started.result.resumed);
    started
        .session
        .prompt(PromptParams {
            text: "retry".into(),
            turn_id: "retry".into(),
            images: vec![PromptImage {
                media_type: "image/png".into(),
                data: "aW1n".into(),
                name: None,
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    let mut completed = false;
    for _ in 0..30 {
        let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, HarnessEvent::TurnCompleted {turn_id} if turn_id == "retry") {
            completed = true;
            break;
        }
    }
    assert!(completed, "retry did not complete");
    started.session.terminate(Duration::from_secs(1)).await;
    options.resume = Some(ID.into());
    let resumed = pi
        .start_with_access(options, AccessMode::Full)
        .await
        .unwrap();
    assert!(resumed.result.resumed);
    resumed.session.terminate(Duration::from_secs(1)).await;
}

// T3 packages/provider-pi/src/server/adapter.test.ts keeps a runtime usable after a rejected
// prompt. Atelier returns the native RPC rejection to the caller and redacts its diagnostic.
#[tokio::test]
async fn t3_rejected_prompt_responses_do_not_poison_the_next_turn() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut started = pi
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let input = |text: &str| PromptParams {
        text: text.into(),
        turn_id: text.into(),
        images: vec![PromptImage {
            media_type: "image/png".into(),
            data: "aW1n".into(),
            name: None,
        }],
        ..Default::default()
    };
    for (turn, visible) in [
        ("reject", "Request rejected"),
        ("reject-secret", "invalid key"),
    ] {
        let error = started.session.prompt(input(turn)).await.unwrap_err();
        assert_eq!(error.code, code::HARNESS);
        assert!(error.message.contains(visible));
        assert!(!error.message.contains("SECRETSECRETSECRETSECRET1234567890"));
        let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, HarnessEvent::TurnStarted {turn_id} if turn_id == turn));
        assert!(matches!(
            pi_event(&mut started.events).await,
            HarnessEvent::TurnFailed { turn_id, error }
                if turn_id == turn && error.message.contains(visible)
                    && !error.message.contains("SECRETSECRETSECRETSECRET1234567890")
        ));
    }
    started.session.prompt(input("recovered")).await.unwrap();
    let mut events = Vec::new();
    for _ in 0..30 {
        let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap();
        let done = matches!(event, HarnessEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert!(matches!(&events[0], HarnessEvent::TurnStarted {turn_id} if turn_id == "recovered"));
    assert!(
        matches!(events.last(), Some(HarnessEvent::TurnCompleted {turn_id}) if turn_id == "recovered")
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HarnessEvent::TextDelta {text,..} if text == "Hello"))
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

// T3 provider-pi/adapter.test.ts retires work on transport death. Malformed RPC responses are
// fatal to Atelier's Pi connection, but must not prevent a later fresh process from running.
#[tokio::test]
async fn t3_invalid_pi_responses_retire_the_process_and_allow_a_fresh_start() {
    use hoh_external_harness::EndReason;
    for malformed in ["bad-id", "bad-command", "bad-success"] {
        let dir = TempDir::new().unwrap();
        let pi = stub(dir.path());
        let mut started = pi
            .start_with_access(params(dir.path()), AccessMode::Full)
            .await
            .unwrap();
        let make_prompt = |text: &str| PromptParams {
            text: text.into(),
            turn_id: text.into(),
            images: vec![PromptImage {
                media_type: "image/png".into(),
                data: "aW1n".into(),
                name: None,
            }],
            ..Default::default()
        };
        let failure = started
            .session
            .prompt(make_prompt(malformed))
            .await
            .unwrap_err();
        assert_eq!(failure.code, code::PROTOCOL, "{malformed}");
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(5), started.events.recv()).await.unwrap().unwrap(), HarnessEvent::TurnStarted {turn_id} if turn_id == malformed)
        );
        assert!(matches!(
            pi_event(&mut started.events).await,
            HarnessEvent::TurnFailed { turn_id, error }
                if turn_id == malformed && error.message.contains("outcome of this message")
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), started.events.recv())
                .await
                .unwrap()
                .unwrap(),
            HarnessEvent::SessionEnded {
                reason: EndReason::ProtocolError,
                ..
            }
        ));
        assert!(started.session.prompt(make_prompt("late")).await.is_err());
        started.session.terminate(Duration::from_secs(1)).await;
        let mut fresh = pi
            .start_with_access(params(dir.path()), AccessMode::Full)
            .await
            .unwrap();
        assert!(!fresh.result.resumed);
        fresh
            .session
            .prompt(make_prompt("recovered"))
            .await
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(5), fresh.events.recv()).await.unwrap().unwrap(), HarnessEvent::TurnStarted {turn_id} if turn_id == "recovered")
        );
        fresh.session.terminate(Duration::from_secs(1)).await;
    }
}

// T3 packages/provider-pi/src/server/adapter.test.ts distinguishes aborted
// settlement, tool failure, and model failure. Exercise native Pi event streams.
async fn t3_check_pi_settlement(input: &str, expected: &str) {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let mut started = pi
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let make_prompt = |text: &str| PromptParams {
        text: text.into(),
        turn_id: text.into(),
        images: vec![PromptImage {
            media_type: "image/png".into(),
            data: "aW1n".into(),
            name: None,
        }],
        ..Default::default()
    };
    for (text, outcome) in [(input, expected), ("after-settlement", "completed")] {
        started.session.prompt(make_prompt(text)).await.unwrap();
        let mut events = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
                .await
                .unwrap()
                .unwrap();
            let done = matches!(
                event,
                HarnessEvent::TurnCompleted { .. }
                    | HarnessEvent::TurnAborted { .. }
                    | HarnessEvent::TurnFailed { .. }
                    | HarnessEvent::SessionEnded { .. }
            );
            events.push(event);
            if done {
                break;
            }
            assert!(events.len() < 30);
        }
        assert!(matches!(&events[0], HarnessEvent::TurnStarted { turn_id } if turn_id == text));
        match (outcome, events.last().unwrap()) {
            ("aborted", HarnessEvent::TurnAborted { turn_id })
            | ("completed", HarnessEvent::TurnCompleted { turn_id }) => assert_eq!(turn_id, text),
            (_, other) => panic!("{text}: {other:?}"),
        }
        if text == "tool-error" {
            assert!(events.iter().any(|e| matches!(
                e,
                HarnessEvent::ItemCompleted {
                    outcome: hoh_external_harness::ItemOutcome::Failed,
                    ..
                }
            )));
        }
    }
    started.session.terminate(Duration::from_secs(1)).await;
}
#[tokio::test]
async fn t3_pi_aborted_settlement_allows_next_turn() {
    t3_check_pi_settlement("outcome-aborted", "aborted").await;
}
#[tokio::test]
async fn t3_pi_user_message_error_does_not_fail_assistant_turn() {
    t3_check_pi_settlement("nonassistant-error", "completed").await;
}
#[tokio::test]
async fn t3_pi_failed_tool_is_not_an_automatic_turn_failure() {
    t3_check_pi_settlement("tool-error", "completed").await;
}

fn workspace(root: &Path, dirname: &str, marker: &str) -> std::path::PathBuf {
    let path = root.join(dirname);
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("workspace-marker"), marker).unwrap();
    path.canonicalize().unwrap()
}

#[tokio::test]
async fn t3_workspace_discovery_keeps_parallel_catalogs_isolated() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let first = workspace(dir.path(), "first", "catalog:release");
    let second = workspace(dir.path(), "second", "catalog:review");
    let (release, review, machine) =
        tokio::join!(pi.commands(first), pi.commands(second), pi.discover());
    for (catalog, expected) in [(release, "release"), (review, "review")] {
        let catalog = catalog.unwrap();
        assert_eq!(catalog.commands.len(), 1);
        assert_eq!(catalog.commands[0].name, expected);
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.skills[0].name, expected);
    }
    assert_eq!(machine.unwrap().models[0].id, "mock/model");
    assert!(!dir.path().join("sessions").exists());
}

#[tokio::test]
async fn workspace_probe_preserves_native_skill_order_and_removes_stale_skills_on_refresh() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let cwd = workspace(dir.path(), "ordered", "ordered-skills");

    let before = pi.commands(cwd.clone()).await.unwrap();
    let names: Vec<_> = before
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect();
    assert_eq!(names, ["zebra", "2review", "alpha"]);
    assert_eq!(before.commands.len(), 1);
    assert_eq!(before.commands[0].name, "summary");

    std::fs::write(cwd.join("workspace-marker"), "no-skills").unwrap();
    let after = pi.commands(cwd).await.unwrap();
    assert!(after.skills.is_empty());
    assert_eq!(after.commands.len(), 1);
    assert_eq!(after.commands[0].name, "summary");
}

#[tokio::test]
async fn t3_workspace_discovery_errors_leave_the_next_probe_usable() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    for (marker, code) in [("reject", code::HARNESS), ("malformed", code::PROTOCOL)] {
        let broken = workspace(dir.path(), marker, marker);
        assert_eq!(pi.commands(broken).await.unwrap_err().code, code);
    }
    let fresh = workspace(dir.path(), "valid", "catalog:review");
    let catalog = pi.commands(fresh).await.unwrap();
    assert_eq!(catalog.commands[0].name, "review");
    assert_eq!(catalog.skills[0].name, "review");
}

#[tokio::test]
async fn t3_thinking_default_belongs_only_to_the_exact_active_model() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    std::fs::write(dir.path().join("model-matrix"), "").unwrap();
    for (known, thinking_rpc) in [(true, true), (true, false), (false, false)] {
        if !thinking_rpc {
            std::fs::write(dir.path().join("reject-thinking"), "").unwrap();
        }
        if !known {
            std::fs::write(dir.path().join("unknown-active-model"), "").unwrap();
        }
        let models = pi.discover().await.unwrap().models;
        assert_eq!(models.len(), 3);
        for (model, expected) in models
            .iter()
            .zip(["mock/model", "other/model", "mock/second"])
        {
            assert_eq!(model.id, expected);
            let active = known && expected == "mock/model";
            assert_eq!(model.is_default, active);
            assert_eq!(
                model.default_effort.as_deref(),
                (active && thinking_rpc).then_some("high")
            );
            let levels: Vec<_> = model
                .effort_levels
                .iter()
                .map(|effort| effort.id.as_str())
                .collect();
            let expected_levels: &[&str] = match expected {
                "mock/second" => &["minimal", "low", "high", "xhigh"],
                "other/model" => &["off"],
                _ if active && thinking_rpc => &["off", "high"],
                _ => &[],
            };
            assert_eq!(levels, expected_levels, "{expected}");
        }
    }
}

fn pi_prompt(text: &str) -> PromptParams {
    PromptParams {
        text: text.into(),
        turn_id: text.into(),
        images: vec![PromptImage {
            media_type: "image/png".into(),
            data: "aW1n".into(),
            name: None,
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn t3_nested_tools_keep_parent_identity_and_independent_incremental_output() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(pi_prompt("nested-tool"))
        .await
        .unwrap();
    let mut items = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            HarnessEvent::TurnStarted { .. } => {}
            HarnessEvent::ItemStarted {
                item_id,
                parent_item_id,
                ..
            } => {
                items.push((item_id, parent_item_id, "start", String::new()));
            }
            HarnessEvent::ItemOutput {
                item_id,
                parent_item_id,
                text,
            } => {
                items.push((item_id, parent_item_id, "delta", text));
            }
            HarnessEvent::ItemCompleted {
                item_id,
                parent_item_id,
                output,
                ..
            } => {
                items.push((item_id, parent_item_id, "end", output.unwrap()));
            }
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "nested-tool");
                break;
            }
            other => panic!("unexpected event {other:?}"),
        }
        assert!(items.len() <= 7);
    }
    let view: Vec<_> = items
        .iter()
        .map(|(id, parent, phase, text)| (id.as_str(), parent.as_deref(), *phase, text.as_str()))
        .collect();
    assert_eq!(
        view,
        [
            ("parent", None, "start", ""),
            ("child", Some("parent"), "start", ""),
            ("child", Some("parent"), "delta", "child"),
            ("parent", None, "delta", "parent"),
            ("child", Some("parent"), "delta", " more"),
            ("child", Some("parent"), "end", "child more"),
            ("parent", None, "end", "parent"),
        ]
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn t3_native_exit_before_prompt_ack_releases_the_waiter_and_retires_the_session() {
    use hoh_external_harness::EndReason;

    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        started.session.prompt(pi_prompt("exit-before-ack")),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.code, code::CLOSED);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await.unwrap().unwrap(),
        HarnessEvent::TurnStarted { turn_id } if turn_id == "exit-before-ack"
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == "exit-before-ack" && error.message.contains("outcome of this message")
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap(),
        HarnessEvent::SessionEnded {
            reason: EndReason::StreamClosed,
            ..
        }
    ));
    assert!(started.session.prompt(pi_prompt("too-late")).await.is_err());
    started.session.terminate(Duration::from_secs(1)).await;
}

async fn pi_event(events: &mut tokio::sync::mpsc::Receiver<HarnessEvent>) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("Pi event deadline")
        .expect("Pi event stream")
}

async fn assert_file_tool(prompt: &str, expected: HarnessAction) {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(pi_prompt(prompt)).await.unwrap();
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnStarted { turn_id } if turn_id == prompt
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::ItemStarted { item_id, action, parent_item_id: None }
            if item_id == "file-1" && action == expected
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::ItemCompleted { item_id, outcome: hoh_external_harness::ItemOutcome::Completed, output: Some(output), .. }
            if item_id == "file-1" && output == "updated"
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnCompleted { turn_id } if turn_id == prompt
    ));
    started.session.terminate(Duration::from_secs(1)).await;
}

fn notes_file_action() -> HarnessAction {
    use hoh_external_harness::{FileChange, FileChangeKind};
    HarnessAction::FileChange {
        changes: vec![FileChange {
            path: "docs/notes file.md".into(),
            kind: FileChangeKind::Update,
            move_path: None,
        }],
    }
}

#[tokio::test]
async fn t3_pi_edit_projects_its_path_as_a_file_change() {
    assert_file_tool("file-edit", notes_file_action()).await;
}

#[tokio::test]
async fn t3_pi_write_projects_its_path_as_a_file_change() {
    assert_file_tool("file-write", notes_file_action()).await;
}

#[tokio::test]
async fn t3_pi_edit_with_no_string_path_stays_a_generic_tool() {
    assert_file_tool(
        "file-non-string",
        HarnessAction::Tool {
            name: "edit".into(),
            input: serde_json::json!({"path":42}),
        },
    )
    .await;
}

async fn assert_process_exit_interrupts_active_tool(prompt: &str) {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(pi_prompt(prompt)).await.unwrap();
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnStarted { turn_id } if turn_id == prompt
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::ItemStarted { item_id, .. } if item_id == "active-tool"
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::ItemOutput { item_id, text, .. } if item_id == "active-tool" && text == "working"
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnFailed { turn_id, error }
            if turn_id == prompt && error.message.contains("outcome of this message")
    ));
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::SessionEnded {
            reason: hoh_external_harness::EndReason::StreamClosed,
            ..
        }
    ));
    assert_eq!(
        started
            .session
            .prompt(pi_prompt("too-late"))
            .await
            .unwrap_err()
            .code,
        code::CLOSED
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .is_none()
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn triggering_native_abort_during_a_pi_tool_leaves_both_sessions_usable() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let mut a = stub(a_dir.path())
        .start_with_access(params(a_dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let mut b = stub(b_dir.path())
        .start_with_access(params(b_dir.path()), AccessMode::Full)
        .await
        .unwrap();
    for session in [&mut a, &mut b] {
        session
            .session
            .prompt(pi_prompt("hold-active-tool"))
            .await
            .unwrap();
        assert!(matches!(
            pi_event(&mut session.events).await,
            HarnessEvent::TurnStarted { turn_id } if turn_id == "hold-active-tool"
        ));
        assert!(matches!(
            pi_event(&mut session.events).await,
            HarnessEvent::ItemStarted { item_id, .. } if item_id == "held-tool"
        ));
        assert!(matches!(
            pi_event(&mut session.events).await,
            HarnessEvent::ItemOutput { item_id, text, .. }
                if item_id == "held-tool" && text == "running"
        ));
    }
    for (session, followup) in [(&mut a, "a-after-abort"), (&mut b, "b-after-abort")] {
        tokio::time::timeout(Duration::from_secs(5), session.session.interrupt())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            pi_event(&mut session.events).await,
            HarnessEvent::ItemCompleted { item_id, .. } if item_id == "held-tool"
        ));
        assert!(matches!(
            pi_event(&mut session.events).await,
            HarnessEvent::TurnAborted { turn_id } if turn_id == "hold-active-tool"
        ));
        assert_pi_followup_completes(session, followup).await;
    }
    a.session.terminate(Duration::from_secs(1)).await;
    b.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn abort_crosses_an_unacknowledged_pi_prompt_and_allows_the_next_turn() {
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    let pending = started.session.prompt(pi_prompt("hold-prompt-ack"));
    let pending = tokio::spawn(pending);
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnStarted { turn_id } if turn_id == "hold-prompt-ack"
    ));
    assert!(!pending.is_finished());
    tokio::time::timeout(Duration::from_secs(5), started.session.interrupt())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        pi_event(&mut started.events).await,
        HarnessEvent::TurnAborted { turn_id } if turn_id == "hold-prompt-ack"
    ));
    assert_pi_followup_completes(&mut started, "after-early-abort").await;
    started.session.terminate(Duration::from_secs(1)).await;
}

async fn assert_pi_followup_completes(started: &mut hoh_external_harness::Started, text: &str) {
    started.session.prompt(pi_prompt(text)).await.unwrap();
    for _ in 0..15 {
        match pi_event(&mut started.events).await {
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, text);
                return;
            }
            HarnessEvent::TurnFailed { .. } | HarnessEvent::TurnAborted { .. } => {
                panic!("unexpected failure on next turn");
            }
            _ => {}
        }
    }
    panic!("Pi did not complete the next turn");
}

#[tokio::test]
async fn t3_pi_clean_process_exit_closes_an_unfinished_tool_session() {
    assert_process_exit_interrupts_active_tool("exit-during-tool").await;
}

#[tokio::test]
async fn t3_pi_failed_process_exit_closes_an_unfinished_tool_session() {
    assert_process_exit_interrupts_active_tool("exit-during-tool-error").await;
}

async fn verify_machine_model_discovery_recovery(variant: &str, detail: &str) {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let fixture = dir.path().join("machine-models");
    std::fs::write(&fixture, variant).unwrap();
    let unknown_model = dir.path().join("unknown-active-model");
    if variant != "empty" {
        std::fs::write(&unknown_model, "").unwrap();
    }

    let (found, status) = pi.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert!(found.installed);
    assert_eq!(found.version.as_deref(), Some("1.6.1"));
    assert_eq!(found.auth, AuthState::Unknown);
    assert!(found.models.is_empty());
    assert!(
        found
            .detail
            .as_deref()
            .is_some_and(|value| value.contains(detail)),
        "{found:?}"
    );

    std::fs::remove_file(&fixture).unwrap();
    if variant != "empty" {
        std::fs::remove_file(unknown_model).unwrap();
    }
    let (found, status) = pi.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert!(found.detail.is_none());
    assert_eq!(found.models.len(), 1);
    assert_eq!(found.models[0].id, "mock/model");
    assert!(found.models[0].is_default);
}

#[tokio::test]
async fn machine_discovery_recovers_from_an_empty_model_catalog() {
    verify_machine_model_discovery_recovery("empty", "no available models").await;
}

#[tokio::test]
async fn machine_discovery_recovers_from_a_malformed_model_catalog() {
    verify_machine_model_discovery_recovery("malformed", "did not return a model catalog").await;
}

#[tokio::test]
async fn machine_discovery_recovers_from_a_rejected_model_catalog() {
    verify_machine_model_discovery_recovery("reject", "Unable to list models").await;
}

#[tokio::test]
async fn catalog_failure_preserves_a_working_pi_default_model() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    std::fs::write(dir.path().join("reject-model-selection"), "").unwrap();
    for rejection in ["reject", "malformed", "invalid-entry"] {
        std::fs::write(dir.path().join("machine-models"), rejection).unwrap();
        let found = pi.discover().await.unwrap();
        assert!(found.detail.is_none(), "{found:?}");
        assert_eq!(found.models.len(), 1);
        assert_eq!(found.models[0].id, "default");
        assert!(found.models[0].is_default);
        let mut start = params(dir.path());
        start.model = Some(found.models[0].id.clone());
        let started = pi.start_with_access(start, AccessMode::Full).await.unwrap();
        started.session.terminate(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn discovery_requires_valid_rpc_state_even_when_the_version_is_current() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    std::fs::write(dir.path().join("version-banner"), "1.7.0").unwrap();
    std::fs::write(dir.path().join("invalid-state"), "").unwrap();
    let found = pi.discover().await.unwrap();
    assert!(found.installed);
    assert_eq!(found.version.as_deref(), Some("1.7.0"));
    assert!(found.models.is_empty());
    assert!(found.detail.unwrap().contains("valid session ID"));
    assert!(!dir.path().join("model-list-called").exists());
}

#[tokio::test]
async fn machine_discovery_keeps_auth_unknown_with_partial_model_entries() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let fixture = dir.path().join("machine-models");
    for (variant, valid_count) in [("missing", 0), ("invalid-entry", 0), ("mixed", 1)] {
        let unknown_model = dir.path().join("unknown-active-model");
        if variant != "mixed" {
            std::fs::write(&unknown_model, "").unwrap();
        } else if unknown_model.exists() {
            std::fs::remove_file(unknown_model).unwrap();
        }
        std::fs::write(&fixture, variant).unwrap();
        let (found, status) = pi.discover_with_status().await.unwrap();
        assert_eq!(status, VersionStatus::Supported);
        assert!(found.installed);
        assert_eq!(found.auth, AuthState::Unknown);
        assert_eq!(found.models.len(), valid_count, "{variant}");
        if let Some(model) = found.models.first() {
            assert_eq!(model.id, "mock/model");
            assert!(model.is_default);
            assert!(found.detail.is_none());
        } else {
            assert!(found.detail.is_some());
        }
    }
}

#[tokio::test]
async fn machine_discovery_only_gates_model_listing_below_the_minimum_version() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let fixture = dir.path().join("version-banner");
    let listed = dir.path().join("model-list-called");
    for (banner, version, expected) in [
        ("1.6.0", Some("1.6.0"), VersionStatus::Unsupported),
        ("1.6.1", Some("1.6.1"), VersionStatus::Supported),
        ("1.7.0", Some("1.7.0"), VersionStatus::Supported),
        (
            "v2.0.0-rc.1+local",
            Some("2.0.0-rc.1+local"),
            VersionStatus::Supported,
        ),
        ("unknown version", None, VersionStatus::Unknown),
    ] {
        std::fs::write(&fixture, banner).unwrap();
        let (found, status) = pi.discover_with_status().await.unwrap();
        assert_eq!(status, expected, "{banner}");
        assert_eq!(found.version.as_deref(), version);
        assert_eq!(
            found.models.len(),
            usize::from(expected == VersionStatus::Supported)
        );
        assert_eq!(listed.exists(), expected == VersionStatus::Supported);
        if listed.exists() {
            std::fs::remove_file(&listed).unwrap();
        }
    }
}

#[tokio::test]
async fn machine_discovery_times_out_a_slow_version_before_model_listing() {
    let dir = TempDir::new().unwrap();
    let pi = stub(dir.path());
    let slow = dir.path().join("slow-version");
    std::fs::write(&slow, "").unwrap();

    let (found, status) = tokio::time::timeout(Duration::from_secs(25), pi.discover_with_status())
        .await
        .expect("version probe exceeded its expected bound")
        .unwrap();
    assert!(dir.path().join("version-started").is_file());
    assert!(!dir.path().join("model-list-called").exists());
    assert_eq!(status, VersionStatus::Unknown);
    assert!(found.installed);
    assert_eq!(found.version, None);
    assert!(found.models.is_empty());
    assert_eq!(
        found.detail.as_deref(),
        Some("Pi CLI did not answer --version.")
    );

    std::fs::remove_file(slow).unwrap();
    let (found, status) = pi.discover_with_status().await.unwrap();
    assert_eq!(status, VersionStatus::Supported);
    assert_eq!(found.models[0].id, "mock/model");
    assert!(dir.path().join("model-list-called").is_file());
}

#[tokio::test]
async fn machine_workspace_and_chat_routes_keep_their_own_pi_arguments() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let pi = stub(&root);
    std::fs::write(root.join("version-banner"), "1.7.0").unwrap();
    std::fs::write(root.join("trace-argv"), "").unwrap();
    std::fs::write(root.join("workspace-marker"), "probe").unwrap();

    assert!(!pi.discover().await.unwrap().models.is_empty());
    assert!(!pi.commands(root.clone()).await.unwrap().skills.is_empty());
    let started = pi
        .start_with_access(params(&root), AccessMode::Full)
        .await
        .unwrap();
    started.session.terminate(Duration::from_secs(1)).await;

    let records: Vec<serde_json::Value> = std::fs::read_to_string(root.join("argv.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 7);
    // Launch preflight reuses the isolated machine catalog route.
    assert_eq!(records[1], records[5]);
    let common = [
        "--mode",
        "rpc",
        "--no-approve",
        "--no-extensions",
        "--no-mcp",
        "--offline",
    ];
    for (record, tail) in [
        (
            &records[1],
            &[
                "--no-session",
                "--no-tools",
                "--no-skills",
                "--no-prompt-templates",
            ][..],
        ),
        (&records[3], &["--no-session", "--no-tools"][..]),
        (
            &records[6],
            &["--session-dir", root.join("sessions").to_str().unwrap()][..],
        ),
    ] {
        let args: Vec<_> = record["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        assert_eq!(args, [common.as_slice(), tail].concat());
    }
    for index in [0, 2, 4] {
        assert_eq!(records[index]["args"], serde_json::json!(["--version"]));
    }
    assert_eq!(records[3]["cwd"], root.to_str().unwrap());
    assert_eq!(records[6]["cwd"], root.to_str().unwrap());
}

#[tokio::test]
async fn rejected_pi_policy_does_not_even_launch_the_version_probe() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let pi = stub(root);
    std::fs::write(root.join("trace-argv"), "").unwrap();
    let error = pi
        .start_with_access(params(root), AccessMode::Confirm)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, code::POLICY_UNAVAILABLE);
    assert!(!root.join("argv.jsonl").exists());
    assert!(!root.join("sessions").exists());
}

#[tokio::test]
async fn image_only_prompt_reaches_the_native_pi_wire_with_an_empty_text_field() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let pi = stub(root);
    std::fs::write(root.join("trace-prompt"), "").unwrap();
    let started = pi
        .start_with_access(params(root), AccessMode::Full)
        .await
        .unwrap();
    started.session.prompt(pi_prompt("")).await.unwrap();
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("prompt.json")).unwrap()).unwrap();
    assert_eq!(record["message"], "");
    assert_eq!(
        record["images"],
        serde_json::json!([{"type":"image","mimeType":"image/png","data":"aW1n"}])
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn mixed_pi_tool_content_preserves_independent_text_deltas_and_final_outputs() {
    use hoh_external_harness::ItemOutcome;
    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(pi_prompt("mixed-tool-output"))
        .await
        .unwrap();
    let mut updates = Vec::new();
    let mut finals = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), started.events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            HarnessEvent::ItemOutput { item_id, text, .. } => updates.push((item_id, text)),
            HarnessEvent::ItemCompleted {
                item_id,
                outcome,
                output,
                ..
            } => {
                assert_eq!(outcome, ItemOutcome::Completed);
                finals.push((item_id, output.unwrap()));
            }
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "mixed-tool-output");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    let pairs = |entries: &[(String, String)]| {
        entries
            .iter()
            .map(|(a, b)| format!("{a}:{b}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        pairs(&updates),
        ["mixed:first", "other:peer", "mixed: second"]
    );
    assert_eq!(pairs(&finals), ["mixed:first second", "other:peer"]);
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn native_file_changes_preserve_distinct_paths_and_failed_or_completed_results() {
    use hoh_external_harness::{FileChangeKind, ItemOutcome};

    let dir = TempDir::new().unwrap();
    let mut started = stub(dir.path())
        .start_with_access(params(dir.path()), AccessMode::Full)
        .await
        .unwrap();
    started
        .session
        .prompt(pi_prompt("mixed-file-outcomes"))
        .await
        .unwrap();
    let mut changes = Vec::new();
    let mut results = Vec::new();
    loop {
        match pi_event(&mut started.events).await {
            HarnessEvent::ItemStarted {
                item_id,
                action: HarnessAction::FileChange { changes: files },
                ..
            } => {
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].kind, FileChangeKind::Update);
                assert!(files[0].move_path.is_none());
                changes.push((item_id, files[0].path.clone()));
            }
            HarnessEvent::ItemCompleted {
                item_id,
                output,
                outcome,
                ..
            } => results.push((item_id, outcome, output.unwrap())),
            HarnessEvent::TurnCompleted { turn_id } => {
                assert_eq!(turn_id, "mixed-file-outcomes");
                break;
            }
            HarnessEvent::TurnFailed { error, .. } => panic!("{error:?}"),
            HarnessEvent::SessionEnded { .. } => panic!("unexpected session end"),
            _ => {}
        }
    }
    assert_eq!(
        changes,
        [
            ("failed".into(), "draft file.md".into()),
            ("done".into(), "notes/kept.md".into())
        ]
    );
    assert_eq!(
        results,
        [
            (
                "failed".into(),
                ItemOutcome::Failed,
                "write was refused".into()
            ),
            ("done".into(), ItemOutcome::Completed, "updated".into()),
        ]
    );
    started.session.terminate(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn cancelled_workspace_discovery_does_not_consume_a_sibling_or_a_later_probe() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let harness = stub(root);
    let held = workspace(root, "held-workspace", "held");
    let peer = workspace(root, "peer-workspace", "catalog:peer");
    let pending = tokio::spawn(harness.commands(held.clone()));
    tokio::time::timeout(Duration::from_secs(4), async {
        while !held.join("probe-entered").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!pending.is_finished());

    let other = tokio::time::timeout(Duration::from_secs(4), harness.commands(peer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.commands[0].name, "peer");
    assert!(!pending.is_finished());
    pending.abort();
    assert!(pending.await.err().unwrap().is_cancelled());

    std::fs::write(held.join("workspace-marker"), "catalog:retried").unwrap();
    let found = harness.commands(held).await.unwrap();
    assert_eq!(found.commands[0].name, "retried");
    assert_eq!(found.skills[0].name, "retried");
    assert!(!root.join("sessions").exists());
}
