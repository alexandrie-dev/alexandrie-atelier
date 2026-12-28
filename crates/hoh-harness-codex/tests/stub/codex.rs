use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

fn send(value: Value) {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{value}").unwrap();
    stdout.flush().unwrap();
}

/// Publish `turn/started` and make interrupts acceptable atomically from the peer's view: the
/// flag changes while stdout is locked, before the notification is flushed to the client.
fn send_turn_started(value: Value, active: &AtomicBool) {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{value}").unwrap();
    active.store(true, Ordering::SeqCst);
    stdout.flush().unwrap();
}

fn log(value: &Value) {
    let Some(path) = std::env::var_os("CODEX_STUB_LOG") else {
        return;
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    // Managed parent and child processes can write to the same trace.
    file.write_all(format!("{value}\n").as_bytes()).unwrap();
}

fn history_turn(seconds: i64, prompt: &str, answer: &str) -> Value {
    json!({"id": format!("fixture-{seconds}"), "status":"completed", "startedAt":seconds,
    "completedAt":seconds, "items":[
        {"type":"userMessage","content":[{"type":"text","text":prompt}]},
        {"type":"agentMessage","text":answer},
    ]})
}

fn finish_turn(status: &str) {
    let scenario = std::env::var("CODEX_STUB_SCENARIO").unwrap_or_default();
    if status == "completed" && scenario == "malformed-agent-delta" {
        send(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"message-1"}}),
        );
        return;
    }
    if status == "completed" && scenario == "malformed-file-change" {
        send(
            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"fileChange","id":"file-change-1","changes":[{"path":"src/kept.rs","kind":"update"},{"kind":"delete"}]}}}),
        );
        return;
    }
    if status == "completed" {
        send(
            json!({"method":"item/reasoning/summaryTextDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"reasoning-1","delta":"checking "}}),
        );
        send(
            json!({"method":"item/reasoning/textDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"reasoning-1","delta":"the result"}}),
        );
        send(
            json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"reasoning","id":"reasoning-1","summary":[{"text":"checking the result"}],"content":[]}}}),
        );
        send(
            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"mcpToolCall","id":"tool-1","server":"stub","tool":"inspect","arguments":{"path":"src/lib.rs"},"status":"inProgress"}}}),
        );
        send(
            json!({"method":"item/mcpToolCall/outputDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"tool-1","delta":"inspected src/lib.rs"}}),
        );
        send(
            json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"mcpToolCall","id":"tool-1","server":"stub","tool":"inspect","arguments":{"path":"src/lib.rs"},"status":"completed","output":"inspected src/lib.rs"}}}),
        );
        send(
            json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","delta":"hello\n"}}),
        );
        send(
            json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"commandExecution","id":"cmd-1","command":"printf hello","cwd":"/work","status":"completed","aggregatedOutput":"hello\n","exitCode":0}}}),
        );
        send(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"message-1","delta":"part "}}),
        );
        send(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"message-1","delta":"done"}}),
        );
        send(
            json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"agentMessage","id":"message-1","text":"part done","phase":"final_answer"}}}),
        );
    }
    send(
        json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":status}}}),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args[1..]
        .iter()
        .map(String::as_str)
        .eq(["features", "list"])
    {
        if let Ok(delay) = std::env::var("CODEX_STUB_FEATURES_DELAY_MS")
            && let Ok(delay) = delay.parse::<u64>()
        {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        if std::env::var("CODEX_STUB_LEGACY").as_deref() != Ok("1") {
            println!("code_mode_host stable true");
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--version") {
        println!(
            "{}",
            std::env::var("CODEX_STUB_VERSION").unwrap_or_else(|_| "codex-cli 0.166.0".into())
        );
        return;
    }
    let scenario = std::env::var("CODEX_STUB_SCENARIO").unwrap_or_else(|_| "stream".into());
    let plan_modes = scenario == "plan-supported" || std::env::var("CODEX_STUB_PLAN").as_deref() == Ok("1");
    let title_home = || std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let shared_home =
        || std::path::PathBuf::from(std::env::var_os("CODEX_STUB_SHARED_HOME").unwrap());
    let switch_title_account = || {
        let home = shared_home();
        std::fs::rename(home.join("replacement-auth.json"), home.join("auth.json")).unwrap();
    };
    let read_title_account = || {
        let auth = std::fs::read(title_home().join("auth.json")).unwrap();
        serde_json::from_slice::<Value>(&auth).unwrap()["account"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    if args.get(1).map(String::as_str) == Some("exec") {
        use std::os::unix::fs::PermissionsExt;
        if scenario == "title-auth-switch" {
            switch_title_account();
        }
        assert_ne!(title_home(), shared_home());
        assert_eq!(
            std::fs::metadata(title_home())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(title_home().join("auth.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(read_title_account() == "original@example.test");
        let auth: Value =
            serde_json::from_slice(&std::fs::read(title_home().join("auth.json")).unwrap())
                .unwrap();
        assert!(auth["tokens"]["access_token"] == "fixture-access");
        assert!(auth["tokens"]["id_token"] == "fixture-id");
        assert!(auth["tokens"]["account_id"] == "fixture-account");
        assert!(auth["last_refresh"] == "2026-01-01T00:00:00Z");
        assert!(auth["tokens"]["refresh_token"] == "");
        let mut prompt = String::new();
        std::io::stdin().read_to_string(&mut prompt).unwrap();
        log(
            &json!({"stubEvent":"title-exec", "args":&args[1..], "cwd":std::env::current_dir().unwrap(), "prompt":prompt}),
        );
        assert!(scenario.starts_with("title-"));
        if scenario == "title-unauthorized" {
            send(json!({"type":"turn.failed","error":{"message":"Unauthorized"}}));
            return;
        }
        let output = match scenario.as_str() {
            "title-invalid-output" => json!({"title":"Valid-looking title", "extra":true}),
            "title-no-subject" => json!({"title":""}),
            _ => json!({"title":"Доступ к кабинету CEO"}),
        };
        send(
            json!({"type":"item.completed","item":{"type":"agent_message","text":output.to_string()}}),
        );
        send(json!({"type":"turn.completed"}));
        return;
    }
    assert_eq!(args.get(1).map(String::as_str), Some("app-server"));
    log(&json!({"stubEvent":"argv", "program":args[0], "args": &args[1..]}));
    let requirements = match scenario.as_str() {
        "managed-permissions" => json!({"allowedSandboxModes":["read-only","workspace-write"]}),
        "managed-read-only" => json!({"allowedSandboxModes":["read-only"]}),
        "managed-approval" | "mcp-managed" => {
            json!({"allowedApprovalPolicies":["untrusted","on-request"]})
        }
        "managed-incompatible" => json!({
            "allowedSandboxModes":["read-only","workspace-write"],
            "allowedApprovalPolicies":["never"]
        }),
        _ => Value::Null,
    };
    let stdin = std::io::stdin();
    let mut approval = 0_u8;
    let mut child: Option<Child> = None;
    let mut duplicate_after_answer: Option<Value> = None;
    let mut late_turn_start: Option<Value> = None;
    let mut late_interrupt: Option<Value> = None;
    let delayed_turn_active = Arc::new(AtomicBool::new(false));
    let mut turn_count = 0_u8;
    let mut isolated_thread = String::new();
    let mut active_delegate_mode = None::<String>;
    let mut deferred_suggestion = None;
    let persisted_pause = Path::new(&std::env::var("CODEX_STUB_LOG").unwrap_or_default())
        .with_extension("goal-paused");
    let goal_file = persisted_pause.with_extension("goal.json");
    let persist_goal = matches!(
        scenario.as_str(),
        "goal-controls" | "goal-stale-interrupt" | "goal-rejected-handoff" | "goal-late-admitted"
    );
    let mut goal = match scenario.as_str() {
        "goal-resume-active" => json!({
            "threadId":"thread-stub","objective":"persisted goal",
            "status":if persisted_pause.exists() { "paused" } else { "active" },
            "tokensUsed":1800,"timeUsedSeconds":62,"tokenBudget":null
        }),
        "goal-replace-budget-limited" | "goal-replace-budget-cap" => json!({
            "threadId":"thread-stub","objective":"exhausted goal","status":"budgetLimited",
            "tokensUsed":1800,"timeUsedSeconds":62,"tokenBudget":1800
        }),
        _ => Value::Null,
    };
    if persist_goal && let Ok(saved_goal) = std::fs::read(&goal_file) {
        goal = serde_json::from_slice(&saved_goal).unwrap();
    }
    let mut supervised_cwd = None;
    let mut scoped_command = None;
    let mut pending_scope_command = None;
    let mut scoped_files = HashSet::new();
    let mut pending_scope_files = None;
    let mut live_thread = false;
    let discovery = (scenario == "discovery-fixture").then(|| {
        let path =
            PathBuf::from(std::env::var_os("CODEX_STUB_LOG").unwrap()).with_extension("catalog");
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap()
    });
    for line in BufReader::new(stdin.lock()).lines() {
        let line = line.unwrap();
        let message: Value = serde_json::from_str(&line).unwrap();
        log(&message);
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match method {
            Some("initialize") => {
                if scenario == "initialize-stderr-pressure" {
                    let mut stderr = std::io::stderr().lock();
                    for _ in 0..128 {
                        stderr.write_all(&[b'd'; 4096]).unwrap();
                    }
                    stderr.flush().unwrap();
                }
                if scenario == "initialize-exit" {
                    eprintln!("synthetic startup dependency unavailable");
                    std::process::exit(17);
                }
                let banner = std::env::var("CODEX_STUB_VERSION")
                    .unwrap_or_else(|_| "codex-cli 0.166.0".into());
                let version = if scenario == "title-changing-version"
                    && Path::new("changed-version").exists()
                {
                    "0.172.0"
                } else {
                    banner.strip_prefix("codex-cli ").unwrap_or(&banner)
                };
                let result = if scenario == "bad-initialize" {
                    Value::Null
                } else {
                    let mut result = json!({"serverInfo":{"name":"codex-stub","version":version}});
                    if scenario == "title-no-version" {
                        result.as_object_mut().unwrap().remove("serverInfo");
                    }
                    if scenario == "discovery-no-version" {
                        result.as_object_mut().unwrap().remove("serverInfo");
                    }
                    if let Some(home) = std::env::var_os("CODEX_HOME") {
                        let home = if scenario == "title-wrong-private-home" {
                            shared_home()
                        } else {
                            PathBuf::from(home)
                        };
                        result["codexHome"] = json!(home);
                    }
                    result
                };
                send(json!({"id":id,"result":result}));
            }
            Some("initialized") => {}
            Some("model/list") if scenario == "probe-method-missing" => send(
                json!({"id":id,"error":{"code":-32601,"message":"Method not found: model/list"}}),
            ),
            Some("model/list") if scenario == "models-incomplete" => send(
                json!({"id":id,"result":{"data":[{"id":"gpt-stub","model":"gpt-stub","displayName":"GPT Stub","isDefault":true}],"nextCursor":"still-more"}}),
            ),
            Some("model/list") if let Some(discovery) = &discovery => {
                let cursor = message["params"]["cursor"].as_str().unwrap_or("");
                if let Some(delay) = discovery["firstPageDelayMs"]
                    .as_u64()
                    .filter(|_| cursor.is_empty())
                {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                send(json!({"id":id,"result":discovery["pages"][cursor]}));
            }
            Some("model/list") => send(json!({"id":id,"result":{"data":[
                {"id":"gpt-stub","model":"gpt-stub","displayName":"GPT Stub","hidden":false,"isDefault":true,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Fast"},{"reasoningEffort":"medium","description":"Balanced"},{"reasoningEffort":"high","description":"Deep"}]},
                {"id":"hidden","model":"hidden","displayName":"Hidden","hidden":true,"isDefault":false,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[]}
            ],"nextCursor":null}})),
            Some("account/read") if let Some(discovery) = &discovery => {
                if discovery["failAccount"] == true {
                    send(
                        json!({"id":id,"error":{"code":-32603,"message":"fixture account unavailable"}}),
                    );
                    continue;
                }
                send(json!({"id":id,"result":discovery["account"]}));
            }
            Some("account/read") => {
                if scenario.starts_with("title-") && !live_thread {
                    assert_ne!(title_home(), shared_home());
                    if scenario == "title-slow-account" {
                        std::thread::sleep(std::time::Duration::from_secs(6));
                    }
                    if scenario == "title-probe-unauthorized" {
                        let auth: Value = serde_json::from_slice(
                            &std::fs::read(title_home().join("auth.json")).unwrap(),
                        )
                        .unwrap();
                        assert!(auth["tokens"]["refresh_token"] == "");
                        log(&json!({"stubEvent":"private-probe-unauthorized"}));
                        send(json!({"id":id,"error":{"code":-32000,"message":"Unauthorized"}}));
                        continue;
                    }
                }
                let observed = scenario.starts_with("title-").then(read_title_account);
                let email = if live_thread && scenario == "title-auth-switch-before-snapshot" {
                    "original@example.test"
                } else if Path::new("changed-account").exists() {
                    if live_thread {
                        "previous@example.test"
                    } else {
                        "new@example.test"
                    }
                } else {
                    observed.as_deref().unwrap_or("founder@example.test")
                };
                send(
                    json!({"id":id,"result":{"account":{"type":"chatgpt","email":email,"planType":"pro"},"requiresOpenaiAuth":true,"workspaceRouting":null}}),
                );
            }
            Some("account/rateLimits/read") => {
                let fixture = Path::new(&std::env::var("CODEX_STUB_SHARED_HOME").unwrap())
                    .join("limits-response.json");
                if let Ok(bytes) = std::fs::read(fixture) {
                    let mut response: Value = serde_json::from_slice(&bytes).unwrap();
                    response["id"] = id.expect("account limits request ID");
                    send(response);
                    continue;
                }
                let main = json!({
                    "limitId": "codex",
                    "primary": {"usedPercent": 16, "windowDurationMins": 300, "resetsAt": 1795672800},
                    "secondary": {"usedPercent": 57, "windowDurationMins": 10080, "resetsAt": 1796176800},
                });
                send(json!({"id": id, "result": {
                    "rateLimits": main,
                    "rateLimitResetCredits": {
                        "availableCount": 3,
                        "credits": [
                            {"id": "used", "status": "redeemed", "expiresAt": 1796500000},
                            {"id": "later-credit", "status": "available", "expiresAt": 1798000000},
                            {"id": "next-credit", "status": "available", "expiresAt": 1797000000}
                        ]
                    },
                    "rateLimitsByLimitId": {
                        "codex": main,
                        "review": {
                            "limitId": "review",
                            "limitName": "Code review",
                            "primary": {"usedPercent": 100, "windowDurationMins": 10080},
                            "secondary": null,
                        },
                    },
                }}));
            }
            Some("account/rateLimitResetCredit/consume") => {
                let outcome = if message["params"]["creditId"].is_null() {
                    "reset"
                } else {
                    "alreadyRedeemed"
                };
                send(json!({"id": id, "result": {"outcome": outcome}}));
            }
            Some("skills/list") if scenario == "workspace-catalogs" => {
                let cwd = message["params"]["cwds"][0].as_str().unwrap();
                let skill = std::fs::read_to_string(Path::new(cwd).join("catalog-name")).unwrap();
                let skills = if skill.is_empty() {
                    json!([])
                } else {
                    json!([{"name":skill,"enabled":true}])
                };
                send(json!({"id":id,"result":{"data":[
                    {"cwd":"/unrequested","skills":[{"name":"unrequested","enabled":true}]},
                    {"cwd":cwd,"skills":skills}
                ]}}));
            }
            Some("skills/list") => {
                let cwd = message["params"]["cwds"][0].as_str().unwrap();
                assert_ne!(std::env::current_dir().unwrap().to_str(), Some(cwd));
                send(json!({"id":id,"result":{"data":[
                    {"cwd":"/other-workspace","skills":[{"name":"other","enabled":true}]},
                    {"cwd":cwd,"skills":[
                        {"name":"review","enabled":true,"description":"Review changes","path":Path::new(cwd).join(".agents/skills/review/SKILL.md")},
                        {"name":"review","enabled":true,"description":"Duplicate entry"},
                        {"name":"disabled","enabled":false},
                        {"name":"not a token","enabled":true}
                    ]}
                ]}}));
            }
            Some("config/read") => {
                let provider = if scenario == "title-custom-config" {
                    "custom"
                } else {
                    "openai"
                };
                let auth_store = match scenario.as_str() {
                    "title-keyring" => "keyring",
                    "title-auto-store" => "auto",
                    _ => "file",
                };
                let mut config =
                    json!({"model_provider":provider,"cli_auth_credentials_store":auth_store});
                if Path::new("custom-route").exists() {
                    config["openai_base_url"] = json!("https://gateway.example.invalid/v1");
                }
                send(json!({"id":id,"result":{"config":config}}));
            }
            Some("collaborationMode/list") => {
                if plan_modes {
                    send(json!({"id":id,"result":{"data":[{"name":"Default","mode":"default"},{"name":"Plan","mode":"plan"}]}}));
                } else {
                    send(json!({"id":id,"error":{"code":-32601,"message":"Method not found"}}));
                }
            }
            Some("configRequirements/read") if scenario == "unreported-policy" => {
                send(json!({"id":id,"error":{"code":-32601,"message":"Method not found"}}));
            }
            Some("configRequirements/read") => {
                if scenario == "title-probe-unauthorized"
                    && Path::new("require-refresh-guard").exists()
                {
                    assert_eq!(
                        std::env::var("CODEX_REFRESH_TOKEN_URL_OVERRIDE").as_deref(),
                        Ok("file:///dev/null"),
                    );
                }
                if scenario == "title-auth-switch-before-snapshot"
                    && !live_thread
                    && title_home() == shared_home()
                    && Path::new("switch-account").exists()
                {
                    switch_title_account();
                }
                let requirements = if scenario == "title-managed" {
                    json!({"featureRequirements":{"shell_tool":true}})
                } else {
                    requirements.clone()
                };
                send(json!({"id":id,"result":{"requirements":requirements}}));
            }
            Some("thread/start" | "thread/resume" | "turn/start")
                if scenario.starts_with("managed-") =>
            {
                let params = &message["params"];
                let sandbox = if method == Some("turn/start") {
                    match params["sandboxPolicy"]["type"].as_str() {
                        Some("workspaceWrite") => "workspace-write",
                        Some("readOnly") => "read-only",
                        _ => "danger-full-access",
                    }
                } else {
                    params["sandbox"].as_str().unwrap()
                };
                if requirements["allowedSandboxModes"]
                    .as_array()
                    .is_some_and(|modes| !modes.contains(&json!(sandbox)))
                {
                    send(json!({"id":id,"error":{"code":-32600,"message":
                        "invalid thread settings override: invalid value for `sandbox_mode`: `DangerFullAccess` is not in the allowed set [ReadOnly, WorkspaceWrite] (set by MDM com.openai.codex:requirements_toml_base64)"
                    }}));
                    continue;
                }
                if scenario == "managed-incompatible" {
                    panic!("incompatible approval mode reached Codex: {params}");
                }
                assert_eq!(params["approvalPolicy"], "untrusted");
                if method == Some("turn/start") {
                    send(
                        json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress"}}}),
                    );
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub",
                        "turn":{"id":"turn-stub","status":"inProgress"}}}),
                    );
                    finish_turn("completed");
                } else {
                    send(json!({"id":id,"result":{"thread":{"id":"thread-stub"}}}));
                }
            }
            Some("thread/start") => {
                live_thread = true;
                let thread = if scenario == "fresh-context" {
                    isolated_thread = std::fs::read_to_string("reuse-old-native-context")
                        .unwrap_or_else(|_| format!("thread-fresh-{}", std::process::id()));
                    isolated_thread.as_str()
                } else {
                    "thread-stub"
                };
                let provider = if scenario == "title-custom-thread" {
                    "custom"
                } else {
                    "openai"
                };
                send(json!({"id":id,"result":{"thread":{"id":thread},"modelProvider":provider}}));
            }
            Some("feedback/upload") => {
                if scenario == "feedback-unsupported" {
                    send(json!({"id":id,"error":{"code":-32601,"message":"Method not found"}}));
                } else {
                    send(json!({"id":id,"result":{"threadId":"fixture-feedback-id"}}));
                }
            }
            Some("thread/sample") if scenario.starts_with("prompt-suggestion") => {
                let expected = message["params"]["expectedTurnId"].as_str().unwrap();
                assert_eq!(expected, format!("sample-turn-{turn_count}"));
                assert_eq!(message["params"]["threadId"], "thread-stub");
                assert_eq!(message["params"]["effort"], "low");
                assert_eq!(
                    message["params"]["prompt"],
                    "Predict the next message the user will send in this conversation. Reply with only that message, written as the user would type it, in under 20 words. Do not use tools. If there is no clear next step, reply with nothing."
                );
                if scenario == "prompt-suggestion-unsupported" {
                    send(json!({"id":id,"error":{"code":-32601,"message":"Method not found"}}));
                } else if turn_count == 2 {
                    deferred_suggestion = Some(
                        json!({"id":id,"result":{"sourceTurnId":expected,"text":"An outdated prediction"}}),
                    );
                } else {
                    let text = if turn_count == 3 {
                        "Delegated task imitation"
                    } else {
                        " Add a regression test "
                    };
                    send(json!({"id":id,"result":{"sourceTurnId":expected,"text":text}}));
                }
            }
            Some("thread/turns/list") if scenario.starts_with("shared-history") => {
                let params = &message["params"];
                assert_eq!(params["threadId"], "thread-stub");
                assert_eq!(params["itemsView"], "summary");
                assert_eq!(params["sortDirection"], "desc");
                assert_eq!(params["limit"], 20);
                if scenario == "shared-history-legacy" {
                    send(json!({"id":id,"error":{"code":-32601,"message":"Method not found"}}));
                } else if params["cursor"].is_null() {
                    let pending = |id, status, seconds| json!({
                        "id": id, "status": status, "startedAt": seconds, "items": [
                            {"type":"userMessage","content":[{"type":"text","text":"already recorded prompt"}]}
                        ]
                    });
                    send(json!({"id":id,"result":{"data":[
                        pending("still-running", "inProgress", 1053),
                        pending("failed-native", "failed", 1052),
                        history_turn(1051, "external question two", "external answer two")
                    ],"nextCursor":"older"}}));
                } else {
                    assert_eq!(params["cursor"], "older");
                    send(json!({"id":id,"result":{"data":[
                        history_turn(1050, "external question one", "external answer one"),
                        history_turn(1049, "already in Atelier", "already shown")
                    ],"nextCursor":"stop-at-local-turn"}}));
                }
            }
            Some("thread/read") if scenario == "shared-history-legacy" => {
                assert_eq!(message["params"], json!({"threadId":"thread-stub","includeTurns":true}));
                send(json!({"id":id,"result":{"thread":{"id":"thread-stub","turns":[
                    history_turn(1049, "already in Atelier", "already shown"),
                    history_turn(1050, "external question one", "external answer one"),
                    history_turn(1051, "external question two", "external answer two"),
                ]}}}));
            }
            Some("thread/resume") => {
                if scenario == "shared-history-active-writer" && !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists() {
                    send(json!({"id":id,"error":{"code":-32600,"message":"thread thread-stub already has an active writer"}}));
                    continue;
                }
                if scenario == "resume-crash" {
                    eprintln!("dependency not found; credential sk-abcdefghijklmnopqrstuv");
                    std::process::exit(17);
                }
                if scenario == "resume-closed-stdout" {
                    use std::os::unix::process::CommandExt;
                    let error = Command::new("sh")
                        .args(["-c", "exec 1>&-; exec sleep 120"])
                        .exec();
                    panic!("could not close stub stdout: {error}");
                }
                if scenario == "resume-transient-bind"
                    && !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists()
                {
                    send(
                        json!({"id":id,"error":{"code":-32000,"message":"temporary thread bind failure"}}),
                    );
                    continue;
                }
                if scenario == "resume-missing" {
                    send(json!({"id":id,"error":{"code":-32602,"message":"No rollout found"}}));
                    continue;
                }
                live_thread = true;
                let thread = message
                    .pointer("/params/threadId")
                    .and_then(Value::as_str)
                    .unwrap();
                if scenario == "goal-resume-active"
                    && turn_count == 0
                    && !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists()
                {
                    send(
                        json!({"id":id,"error":{"code":-32600,"message":"test resume rejection"}}),
                    );
                    continue;
                }
                let returned = if scenario == "resume-mismatch" {
                    "different-thread"
                } else {
                    thread
                };
                if scenario == "fresh-context" {
                    isolated_thread = returned.to_owned();
                }
                let turns = if scenario == "resume-invalid-frame"
                    || (scenario == "resume-large-history"
                        && message["params"]["excludeTurns"] != true)
                {
                    json!([{"items":[{"type":"userMessage","content":[{"type":"text","text":"x".repeat(8 * 1024 * 1024)}]}]}])
                } else {
                    json!([])
                };
                send(
                    json!({"id":id,"result":{"thread":{"id":returned,"turns":turns},"modelProvider":"openai"}}),
                );
                if goal["status"] == "active" {
                    send(json!({"method":"turn/started","params":{"threadId":thread,
                        "turn":{"id":"resumed-orphan","status":"inProgress"}}}));
                }
            }
            Some("thread/settings/update" | "thread/inject_items")
                if scenario.starts_with("goal-") =>
            {
                send(json!({"id": id, "result": {}}));
            }
            Some("thread/goal/get")
                if matches!(
                    scenario.as_str(),
                    "goal-unsupported" | "resume-goal-api-unsupported"
                ) =>
            {
                send(json!({"id": id, "error": {"code": -32601, "message": "Method not found"}}))
            }
            Some("thread/goal/get") if scenario == "goal-unsupported-legacy" => send(
                json!({"id": id, "error": {"code": -32600, "message": "Invalid request: unknown variant `thread/goal/get`"}}),
            ),
            Some("thread/goal/get") => send(json!({"id": id, "result": {"goal": goal}})),
            Some("thread/goal/set") if scenario.starts_with("goal-") => {
                let params = &message["params"];
                let mut status = params["status"].as_str().unwrap();
                if let Some(objective) = params.get("objective") {
                    if status == "active" && objective == "refused objective" {
                        send(
                            json!({"id": id, "error": {"code": -32602, "message": "test refusal"}}),
                        );
                        continue;
                    }
                    if goal.is_null() {
                        goal = json!({"threadId":"thread-stub","tokensUsed":0,
                            "timeUsedSeconds":0,"tokenBudget":null});
                    }
                    goal["objective"] = objective.clone();
                }
                if let Some(budget) = params.get("tokenBudget") {
                    goal["tokenBudget"] = if scenario == "goal-replace-budget-cap" {
                        json!(1800)
                    } else {
                        budget.clone()
                    };
                }
                if (status == "paused" && goal["status"] == "budgetLimited")
                    || (status == "active"
                        && !goal["tokenBudget"].is_null()
                        && goal["tokensUsed"].as_u64() >= goal["tokenBudget"].as_u64())
                {
                    status = "budgetLimited";
                }
                if status == "paused" && goal["status"] == "active" && scenario == "goal-stop" {
                    goal["tokensUsed"] = json!(234);
                    send(
                        json!({"method":"thread/goal/updated","params":{"threadId":"thread-stub","goal":goal}}),
                    );
                    goal["status"] = json!(status);
                    send(json!({"id": id, "result": {"goal": goal}}));
                    continue;
                }
                if status == "paused" && !live_thread && scenario == "goal-resume-active" {
                    std::fs::write(&persisted_pause, "").unwrap();
                }
                if status == "active" && scenario == "goal-activation-timeout" {
                    while !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    log(&json!({"stubEvent":"activation-applied"}));
                }
                goal["status"] = json!(status);
                if persist_goal {
                    std::fs::write(&goal_file, goal.to_string()).unwrap();
                }
                send(
                    json!({"method":"thread/goal/updated","params":{"threadId":"thread-stub","goal":goal}}),
                );
                if status == "active"
                    && matches!(
                        scenario.as_str(),
                        "goal-continuation" | "goal-first-turn-fails"
                    )
                {
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub",
                        "turn":{"id":"goal-continuation","status":"inProgress"}}}),
                    );
                    if scenario == "goal-first-turn-fails" {
                        goal["status"] = json!("blocked");
                        send(
                            json!({"method":"thread/goal/updated","params":{"threadId":"thread-stub","goal":goal}}),
                        );
                        send(
                            json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                            "turn":{"id":"goal-continuation","status":"failed","error":{"message":"first goal turn failed"}}}}),
                        );
                        let mut active = goal.clone();
                        active["status"] = json!("active");
                        send(json!({"id": id, "result": {"goal": active}}));
                        continue;
                    }
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub",
                        "turnId":"goal-continuation","item":{"type":"commandExecution","id":"goal-cmd",
                        "command":"printf done","parentItemId":"parent","status":"inProgress"}}}),
                    );
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                        "turn":{"id":"goal-continuation","status":"completed"}}}),
                    );
                    send(
                        json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"thread-stub",
                        "turnId":"goal-continuation","itemId":"goal-cmd","delta":"done"}}),
                    );
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub",
                        "turn":{"id":"goal-next","status":"inProgress"}}}),
                    );
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub",
                        "turnId":"goal-continuation","item":{"id":"goal-cmd","type":"commandExecution",
                        "status":"completed","aggregatedOutput":"done","exitCode":0}}}),
                    );
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub",
                        "turnId":"goal-next","item":{"id":"goal-answer","type":"agentMessage","text":"goal verified"}}}),
                    );
                    goal["status"] = json!("complete");
                    goal["tokensUsed"] = json!(1800);
                    goal["timeUsedSeconds"] = json!(62);
                    send(
                        json!({"method":"thread/goal/updated","params":{"threadId":"thread-stub","goal":goal}}),
                    );
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                        "turn":{"id":"goal-next","status":"completed"}}}),
                    );
                    // An activation reply may describe an older state than the latest notification.
                    let mut stale = goal.clone();
                    stale["status"] = json!("active");
                    send(json!({"id": id, "result": {"goal": stale}}));
                } else {
                    send(json!({"id": id, "result": {"goal": goal}}));
                    if status == "paused" && scenario == "goal-late-admitted" {
                        while !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists() {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        log(&json!({"stubEvent":"late-goal-start"}));
                        send(
                            json!({"method":"turn/started","params":{"threadId":"thread-stub",
                            "turn":{"id":"late-goal-continuation","status":"inProgress"}}}),
                        );
                    }
                    if status == "active" && live_thread {
                        send(
                            json!({"method":"turn/started","params":{"threadId":"thread-stub",
                            "turn":{"id":"goal-continuation","status":"inProgress"}}}),
                        );
                        if matches!(
                            scenario.as_str(),
                            "goal-approval" | "goal-foreign-resolution"
                        ) {
                            send(
                                json!({"method":"item/permissions/requestApproval","id":"goal-permission",
                                "params":{"threadId":"thread-stub","turnId":"goal-continuation",
                                    "itemId":"permission-item","permissions":{"fileSystem":{"read":["/work"]}}}}),
                            );
                        }
                    }
                }
            }
            Some("thread/goal/clear") if scenario.starts_with("goal-") => {
                let cleared = !goal.is_null();
                goal = Value::Null;
                if persist_goal {
                    std::fs::write(&goal_file, goal.to_string()).unwrap();
                }
                send(json!({"method":"thread/goal/cleared","params":{"threadId":"thread-stub"}}));
                send(json!({"id": id, "result": {"cleared": cleared}}));
            }
            Some("turn/start") if scenario.starts_with("prompt-suggestion") => {
                turn_count += 1;
                let turn_id = format!("sample-turn-{turn_count}");
                let turn = json!({"id":turn_id,"status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(
                    json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}),
                );
                if let Some(reply) = deferred_suggestion.take() {
                    send(reply);
                }
                send(
                    json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":turn_id,"status":"completed"}}}),
                );
            }
            Some("turn/start") if scenario == "fresh-context" => {
                assert_eq!(message["params"]["threadId"], isolated_thread);
                turn_count += 1;
                let turn_id = format!("turn-fresh-{turn_count}");
                let turn = json!({"id":turn_id,"status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(
                    json!({"method":"turn/started","params":{"threadId":isolated_thread,"turn":turn}}),
                );
                send(
                    json!({"method":"item/completed","params":{"threadId":isolated_thread,"turnId":turn_id,"item":{"id":"fresh-answer","type":"agentMessage","phase":"final_answer","text":format!("Answer from {isolated_thread}")}}}),
                );
                send(
                    json!({"method":"turn/completed","params":{"threadId":isolated_thread,"turn":{"id":turn_id,"status":"completed"}}}),
                );
            }
            Some("turn/start") if scenario.starts_with("goal-") => {
                turn_count += 1;
                if scenario == "goal-stop-start-rejected" {
                    while !Path::new(&std::env::var("CODEX_STUB_RELEASE").unwrap()).exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    send(
                        json!({"id": id, "error": {"code": -32600, "message": "test turn rejection"}}),
                    );
                    continue;
                }
                if scenario == "goal-resume-active"
                    && message["params"]["input"][0]["text"] == "Reject this turn"
                {
                    send(
                        json!({"id": id, "error": {"code": -32600, "message": "test turn rejection"}}),
                    );
                    continue;
                }
                send(
                    json!({"method":"turn/started","params":{"threadId":"thread-stub",
                    "turn":{"id":"turn-stub","status":"inProgress"}}}),
                );
                if matches!(
                    scenario.as_str(),
                    "goal-stop-unobserved" | "goal-unsupported" | "goal-unsupported-legacy"
                ) {
                    if scenario == "goal-stop-unobserved" {
                        goal = json!({"threadId":"thread-stub","objective":"native goal","status":"active",
                            "tokensUsed":12,"timeUsedSeconds":1,"tokenBudget":null});
                    }
                    send(
                        json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress"}}}),
                    );
                    continue;
                }
                send(
                    json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                    "turn":{"id":"turn-stub","status":"completed"}}}),
                );
                send(json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress"}}}));
            }
            Some("turn/start") if plan_modes && message["params"]["collaborationMode"]["mode"] == "plan" => {
                let turn = json!({"id":"turn-stub","status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}));
                send(json!({"method":"turn/plan/updated","params":{"threadId":"thread-stub","turnId":"turn-stub","plan":[{"step":"Inspect the workspace","status":"inProgress"}]}}));
                send(json!({"method":"item/completed","params":{"threadId":"thread-child","turnId":"child-turn","item":{"type":"plan","id":"child-plan","text":"Child work stays separate."}}}));
                send(json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"plan","id":"plan-native","text":"# Proposed plan\n\n1. Inspect the workspace.\n2. Add the verification."}}}));
                send(json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"completed","items":[]}}}));
            }
            Some("turn/start") if scenario == "plan-supported" => {
                let turn = json!({"id":"turn-stub","status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}));
                send(json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"completed","items":[]}}}));
            }
            Some("turn/start") if scenario == "delegated-steering" => {
                turn_count += 1;
                let text = message["params"]["input"][0]["text"].as_str().unwrap();
                let mode = text.strip_prefix("Start active delegated report ");
                let turn_id = mode.map_or_else(
                    || format!("delegate-result-{turn_count}"),
                    |mode| format!("active-delegate-{mode}"),
                );
                let turn = json!({"id":turn_id,"status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(
                    json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}),
                );
                if let Some(mode) = mode {
                    active_delegate_mode = Some(mode.to_owned());
                    send(
                        json!({"id":"active-delegate","method":"item/tool/call","params":{
                            "threadId":"thread-stub","turnId":turn_id,"callId":"task-call-active","tool":"delegate_task",
                            "arguments":{"task":"Provide the scoped report","title":"Scoped active report","mode":"async"},
                        }}),
                    );
                } else {
                    let result = if text == "Provide the scoped report" {
                        "Only this delegated report"
                    } else {
                        text
                    };
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":turn_id,
                        "item":{"id":"delegate-report","type":"agentMessage","text":result,"phase":"final_answer"}}}),
                    );
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":turn_id,"status":"completed"}}}),
                    );
                }
            }
            Some("turn/steer") if scenario == "delegated-steering" => {
                let mode = active_delegate_mode
                    .as_deref()
                    .expect("an addressed parent turn");
                let target = format!("active-delegate-{mode}");
                assert_eq!(message["params"]["threadId"], "thread-stub");
                assert_eq!(message["params"]["expectedTurnId"], target);
                let text = message["params"]["input"][0]["text"].as_str().unwrap();
                if text == "Finish the active delegate turn" {
                    send(json!({"id":id,"result":{"turnId":target}}));
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":target,"status":"completed"}}}),
                    );
                    active_delegate_mode = None;
                } else {
                    assert!(text.contains("Only this delegated report"));
                    match mode {
                        "accept" => send(json!({"id":id,"result":{"turnId":target}})),
                        "reject" => send(
                            json!({"id":id,"error":{"code":-32600,"message":"Turn declined the report"}}),
                        ),
                        "uncertain" => send(
                            json!({"id":id,"error":{"code":-32603,"message":"Receipt unavailable"}}),
                        ),
                        _ => panic!("Unknown fixture mode {mode}"),
                    }
                }
            }
            Some("turn/start") if scenario == "steering" => {
                let turn = json!({"id":"turn-stub","status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}));
            }
            Some("turn/steer") if scenario == "steering" => {
                assert_eq!(message["params"]["threadId"], "thread-stub");
                assert_eq!(message["params"]["expectedTurnId"], "turn-stub");
                if message["params"]["input"][0]["text"] == "Refuse this steer" {
                    send(json!({"id":id,"error":{"code":-32600,"message":"Codex rejected the steering input"}}));
                    continue;
                }
                assert_eq!(message["params"]["input"], json!([{"type":"text","text":"Use the live turn"}]));
                send(json!({"id":id,"result":{"turnId":"turn-stub"}}));
                send(json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"completed","items":[]}}}));
            }
            Some("turn/start") if scenario == "recorded-turn" => {
                let turn = json!({"id":"turn-stub","status":"inProgress"});
                send(json!({"id":id,"result":{"turn":turn}}));
                send(
                    json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":turn}}),
                );
                let frames: Vec<Value> =
                    serde_json::from_slice(&std::fs::read("recorded-codex-turn.json").unwrap())
                        .unwrap();
                for frame in frames {
                    send(frame);
                }
            }
            Some("turn/start") => {
                if scenario == "unreported-policy" {
                    send(json!({"id":id,"error":{"code":-32600,"message":
                        "invalid thread settings override: invalid value for `sandbox_mode`: `DangerFullAccess` is not in the allowed set [ReadOnly, WorkspaceWrite] (set by MDM com.openai.codex:requirements_toml_base64)"
                    }}));
                    continue;
                }
                if scenario == "supervised-write" {
                    let cwd = message["params"]["cwd"].as_str().unwrap();
                    assert_eq!(message["params"]["approvalPolicy"], "untrusted");
                    assert_eq!(
                        message["params"]["sandboxPolicy"],
                        json!({"type":"workspaceWrite", "writableRoots":[cwd]})
                    );
                    supervised_cwd = Some(cwd.to_owned());
                }
                turn_count += 1;
                if scenario == "turn-start-no-start" {
                    send(
                        json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress"}}}),
                    );
                    continue;
                }
                if scenario == "result-before-turn-started" {
                    let spawned = Command::new("sh")
                        .args(["-c", "sleep 120"])
                        .spawn()
                        .unwrap();
                    log(&json!({"childPid":spawned.id()}));
                    child = Some(spawned);
                    delayed_turn_active.store(false, Ordering::SeqCst);
                    send(
                        json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                    );
                    let active = delayed_turn_active.clone();
                    let release = std::env::var("CODEX_STUB_RELEASE").unwrap();
                    std::thread::spawn(move || {
                        while !std::path::Path::new(&release).exists() {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        log(&json!({"stubEvent":"turn-started-sent"}));
                        send_turn_started(
                            json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                            &active,
                        );
                    });
                    continue;
                }
                if scenario == "late-start-error" || scenario == "late-interrupt-error" {
                    if turn_count == 1 {
                        late_turn_start = id;
                        if scenario == "late-interrupt-error" {
                            // The test calls Stop while neither source of the native id is visible.
                            std::thread::sleep(std::time::Duration::from_millis(250));
                        }
                        send(
                            json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                        );
                    } else {
                        send(
                            json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress","startedAt":2}}}),
                        );
                        send(
                            json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"inProgress","startedAt":2}}}),
                        );
                        if let Some(old) = late_turn_start.take() {
                            send(
                                json!({"id":old,"error":{"code":-32000,"message":"late old turn/start failure"}}),
                            );
                        }
                        if let Some(old) = late_interrupt.take() {
                            send(
                                json!({"id":old,"error":{"code":-32000,"message":"late old interrupt failure"}}),
                            );
                        }
                    }
                    continue;
                }
                if scenario == "early-interrupt" {
                    let spawned = Command::new("sh")
                        .args(["-c", "sleep 120"])
                        .spawn()
                        .unwrap();
                    log(&json!({"childPid":spawned.id()}));
                    child = Some(spawned);
                    // Keep turn/start in flight long enough for HoH to receive Stop before either
                    // source of the native turn id reaches it.
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    send(
                        json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                    );
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                    );
                    continue;
                }
                if scenario == "stale-resolved" || scenario == "cross-turn-request-id" {
                    let turn = if turn_count == 1 {
                        "resolved-first"
                    } else {
                        "resolved-second"
                    };
                    send(
                        json!({"id":id,"result":{"turn":{"id":turn,"status":"inProgress","startedAt":1}}}),
                    );
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":turn,"status":"inProgress","startedAt":1}}}),
                    );
                    if turn_count == 1 {
                        send(
                            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"resolved-first","item":{"type":"commandExecution","id":"cmd-resolved","command":"printf resolved","cwd":"/work","status":"inProgress","aggregatedOutput":""}}}),
                        );
                        send(
                            json!({"id":"resolved-old","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"resolved-first","itemId":"cmd-resolved","command":"printf resolved","cwd":"/work","reason":"old request"}}),
                        );
                        send(
                            json!({"method":"serverRequest/resolved","params":{"threadId":"thread-stub","requestId":"resolved-old"}}),
                        );
                        send(
                            json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"resolved-first","item":{"type":"commandExecution","id":"cmd-resolved","command":"printf resolved","cwd":"/work","status":"completed","aggregatedOutput":"resolved","exitCode":0}}}),
                        );
                        send(
                            json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"resolved-first","status":"completed"}}}),
                        );
                    } else if scenario == "stale-resolved" {
                        send(
                            json!({"method":"serverRequest/resolved","params":{"threadId":"thread-stub","requestId":"resolved-old"}}),
                        );
                    } else {
                        send(
                            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"resolved-second","item":{"type":"commandExecution","id":"cmd-current","command":"printf current","cwd":"/work","status":"inProgress","aggregatedOutput":""}}}),
                        );
                        send(
                            json!({"id":"resolved-old","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"resolved-second","itemId":"cmd-current","command":"printf current","cwd":"/work","reason":"reused native id"}}),
                        );
                    }
                    continue;
                }
                if matches!(scenario.as_str(), "stale-prior-turn" | "late-command") {
                    let turn = if turn_count == 1 {
                        "turn-first"
                    } else {
                        "turn-second"
                    };
                    send(
                        json!({"id":id,"result":{"turn":{"id":turn,"status":"inProgress","startedAt":1}}}),
                    );
                    send(
                        json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":turn,"status":"inProgress","startedAt":1}}}),
                    );
                    if turn_count == 1 {
                        send(
                            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-first","item":{"type":"commandExecution","id":"cmd-reused","command":"printf old","cwd":"/old","status":"inProgress","aggregatedOutput":""}}}),
                        );
                        if scenario == "stale-prior-turn" {
                            send(
                                json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-first","item":{"type":"commandExecution","id":"cmd-reused","command":"printf old","cwd":"/old","status":"completed","aggregatedOutput":"old","exitCode":0}}}),
                            );
                        }
                        send(
                            json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-first","status":"completed"}}}),
                        );
                    } else {
                        send(
                            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-second","item":{"type":"commandExecution","id":"cmd-reused","command":"printf current","cwd":"/current","status":"inProgress","aggregatedOutput":""}}}),
                        );
                        if scenario == "late-command" {
                            for (turn_id, output) in
                                [("turn-first", "old"), ("turn-second", "current")]
                            {
                                send(
                                    json!({"method":"item/commandExecution/outputDelta","params":{
                                        "threadId":"thread-stub","turnId":turn_id,"itemId":"cmd-reused","delta":output
                                    }}),
                                );
                                send(json!({"method":"item/completed","params":{
                                    "threadId":"thread-stub","turnId":turn_id,
                                    "item":{"type":"commandExecution","id":"cmd-reused","command":format!("printf {output}"),
                                        "status":"completed","aggregatedOutput":output,"exitCode":0}
                                }}));
                            }
                            send(json!({"method":"turn/completed","params":{
                                "threadId":"thread-stub","turn":{"id":turn,"status":"completed"}
                            }}));
                        } else {
                            send(
                                json!({"id":"stale-approval","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-first","itemId":"cmd-reused","command":"printf old","cwd":"/old","reason":"old turn action"}}),
                            );
                        }
                    }
                    continue;
                }
                send(
                    json!({"id":id,"result":{"turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                );
                send(
                    json!({"method":"turn/started","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"inProgress","startedAt":1}}}),
                );
                if scenario == "question-attachments" {
                    send(
                        json!({"id":"question-with-files","method":"item/tool/requestUserInput","params":{
                            "threadId":"thread-stub", "turnId":"turn-stub", "itemId":"question-with-files",
                            "questions":[
                                {"id":"file-question","header":"Evidence","question":"Which text file should I read?","options":[{"label":"Use this file"}]},
                                {"id":"image-question","header":"Screenshot","question":"Which screenshot should I inspect?","options":[]},
                            ]
                        }}),
                    );
                    continue;
                }
                if scenario == "scoped-approval" {
                    let input = message["params"]["input"][0]["text"]
                        .as_str()
                        .unwrap_or_default();
                    if input == "edit a file" {
                        send(
                            json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{
                                "type":"fileChange","id":"file-2","status":"inProgress","changes":[{"path":"other.txt","kind":"update","diff":"+new"}]
                            }}}),
                        );
                        send(
                            json!({"id":"file-after-command","method":"item/fileChange/requestApproval","params":{
                                "threadId":"thread-stub","turnId":"turn-stub","itemId":"file-2"
                            }}),
                        );
                        continue;
                    }
                    let command = if input.contains("different command") {
                        "printf different"
                    } else {
                        "printf same"
                    };
                    if scoped_command == Some(command) {
                        log(&json!({"stubEvent":"reused-exact-session-grant","command":command}));
                        finish_turn("completed");
                        continue;
                    }
                    let offered = if input.contains("different command") {
                        json!(["accept", "decline", "cancel"])
                    } else {
                        json!(["accept", "acceptForSession", "decline", "cancel"])
                    };
                    pending_scope_command = Some(command);
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{
                            "type":"commandExecution","id":"cmd-scope","command":command,"cwd":"/work","status":"inProgress","aggregatedOutput":"",
                        }}}),
                    );
                    send(
                        json!({"id":format!("scope-approval-{turn_count}"),"method":"item/commandExecution/requestApproval","params":{
                            "threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-scope","command":command,"cwd":"/work",
                            "startedAtMs":1,"availableDecisions":offered,
                        }}),
                    );
                    continue;
                }
                if scenario == "scoped-file-approval" {
                    let input = message["params"]["input"][0]["text"].as_str().unwrap();
                    let paths = match input {
                        "different" => vec!["/work/b.txt".to_owned()],
                        "mixed" => vec!["/work/a.txt".to_owned(), "/work/b.txt".to_owned()],
                        "long" => (0..30)
                            .map(|index| format!("/work/{}-{index}.txt", "x".repeat(150)))
                            .collect(),
                        _ => vec!["/work/a.txt".to_owned()],
                    };
                    let mut keys = paths.clone();
                    let move_path = (input == "move").then_some("/work/c.txt");
                    keys.extend(move_path.map(str::to_owned));
                    let retry = input == "retry";
                    let grant_root = input == "directory";
                    let one_shot = input == "unsupported";
                    if !retry
                        && !grant_root
                        && !one_shot
                        && keys.iter().all(|path| scoped_files.contains(path))
                    {
                        log(&json!({"stubEvent":"reused-file-session-grant","paths":keys}));
                        finish_turn("completed");
                        continue;
                    }
                    let changes = paths.iter().map(|path| {
                        json!({"path":path,"kind":{"type":"update","move_path":move_path},"diff":"+updated"})
                    }).collect::<Vec<_>>();
                    let item_id = format!("file-scope-{turn_count}");
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{
                            "type":"fileChange","id":item_id,"changes":changes,"status":"inProgress",
                        }}}),
                    );
                    let mut params = json!({"threadId":"thread-stub","turnId":"turn-stub","itemId":item_id,
                        "startedAtMs":1,"reason":retry.then_some("Sandbox retry"),"grantRoot":grant_root.then_some("/work")});
                    if one_shot {
                        params["availableDecisions"] = json!(["accept", "decline", "cancel"]);
                    }
                    pending_scope_files = Some((keys, !retry && !grant_root && !one_shot));
                    send(
                        json!({"id":format!("file-scope-approval-{turn_count}"),"method":"item/fileChange/requestApproval","params":params}),
                    );
                    continue;
                }
                if matches!(
                    scenario.as_str(),
                    "malformed-agent-delta"
                        | "malformed-file-change"
                        | "resume-goal-api-unsupported"
                ) {
                    finish_turn("completed");
                    continue;
                }
                if scenario == "unknown-terminal-status" {
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"budgetExceededV2"}}}),
                    );
                    continue;
                }
                if scenario == "delegation-tool" {
                    for (id, arguments) in [
                        (
                            "delegate-invalid",
                            json!({"task":"Independent native task","cwd":"/another-folder"}),
                        ),
                        (
                            "delegate-native",
                            json!({"task":"Independent native task","title":"Review","mode":"wait","timeoutMs":4_000}),
                        ),
                    ] {
                        send(json!({"id":id,"method":"item/tool/call","params":{
                            "threadId":"thread-stub", "turnId":"turn-stub", "callId":"task-call-1", "tool":"delegate_task", "arguments":arguments,
                        }}));
                    }
                    continue;
                }
                if scenario == "credential-card" {
                    send(
                        json!({"id":"native-secret","method":"item/tool/requestUserInput","params":{
                            "threadId":"thread-stub", "turnId":"turn-stub","itemId":"question-1",
                            "questions":[{"id":"raw","header":"Secret","question":"Enter a key","isSecret":true}]
                        }}),
                    );
                    send(
                        json!({"id":"file-secret","method":"item/tool/call","params":{
                            "threadId":"thread-stub","turnId":"turn-stub","callId":"call-secret","tool":"request_secret",
                            "arguments":{"label":"Test key","reason":"Run the test"}
                        }}),
                    );
                    continue;
                }
                if scenario == "subagent-approval" {
                    // After thread/resume, followup_task reports interacted without thread/started.
                    send(json!({"method":"item/started","params":{
                        "threadId":"thread-stub","turnId":"turn-stub","item":{
                            "type":"subAgentActivity","id":"followup","kind":"interacted",
                            "agentThreadId":"child","agentPath":"/root/worker"
                        }
                    }}));
                    send(json!({"method":"turn/started","params":{"threadId":"child",
                        "turn":{"id":"child-turn","rootTurnId":"turn-stub"}}}));
                    for (thread, turn, command) in [
                        ("thread-stub", "turn-stub", "printf hello"),
                        ("child", "child-turn", "printf child"),
                    ] {
                        send(json!({"method":"item/started","params":{
                            "threadId":thread,"turnId":turn,"item":{
                                "type":"commandExecution","id":"cmd-1","command":command,"cwd":"/work"
                            }
                        }}));
                    }
                    // A replayed lifecycle from a previous parent turn must not replace the
                    // active child or discard its command while approval is in flight.
                    send(json!({"method":"turn/started","params":{"threadId":"child",
                        "turn":{"id":"old-child-turn","rootTurnId":"old-parent-turn"}}}));
                    send(json!({"method":"turn/completed","params":{"threadId":"child",
                        "turn":{"id":"old-child-turn","rootTurnId":"old-parent-turn","status":"completed"}}}));
                    send(json!({"method":"thread/status/changed","params":{
                        "threadId":"child","status":{"type":"active","activeFlags":["waitingOnApproval"]}
                    }}));
                    send(
                        json!({"id":42,"method":"item/commandExecution/requestApproval","params":{
                            "threadId":"child","turnId":"child-turn","itemId":"cmd-1","command":"printf child","cwd":"/work"
                        }}),
                    );
                    continue;
                }
                if scenario == "subagent-notifications" {
                    let parent_item = |item: Value| {
                        send(json!({"method":"item/completed","params":{
                            "threadId":"thread-stub","turnId":"turn-stub","item":item
                        }}));
                    };
                    parent_item(json!({
                        "type":"collabAgentToolCall", "id":"spawn", "tool":"spawnAgent",
                        "senderThreadId":"thread-stub", "status":"completed",
                        "receiverThreadIds":["child-thread"], "prompt":"Check the protocol",
                        "agentsStates":{"child-thread":{"status":"running","message":null}}
                    }));
                    send(json!({"method":"thread/started","params":{"thread":{
                        "id":"child-thread", "parentThreadId":"thread-stub", "name":"Backend Protocol"
                    }}}));
                    send(json!({"method":"thread/started","params":{"thread":{
                        "id":"unrelated-thread", "parentThreadId":"other-parent", "name":"Unrelated"
                    }}}));
                    parent_item(json!({
                        "type":"subAgentActivity","id":"activity-start","kind":"started",
                        "agentThreadId":"modern-child","agentPath":"/root/frontend_chat",
                        "model":"gpt-fixture"
                    }));
                    for (thread, turn, input, cached) in [
                        ("child-thread", "child-turn", 900, 200),
                        ("thread-stub", "stale-turn", 900, 200),
                        ("thread-stub", "turn-stub", 10, 20),
                        ("thread-stub", "turn-stub", 320, 200),
                    ] {
                        send(json!({
                            "method": "thread/tokenUsage/updated",
                            "params": {
                                "threadId": thread, "turnId": turn,
                                "tokenUsage": {
                                    "last": { "inputTokens": input, "cachedInputTokens": cached, "outputTokens": 30 },
                                    "total": { "inputTokens": 3500, "cachedInputTokens": 2300, "outputTokens": 900 },
                                    "modelContextWindow": 200000
                                }
                            }
                        }));
                    }
                    send(
                        json!({"method":"turn/started","params":{"threadId":"child-thread","turn":{"id":"child-turn","status":"inProgress"}}}),
                    );
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":"child-thread","turnId":"child-turn","itemId":"message-1","delta":"child output"}}),
                    );
                    send(json!({"method":"item/completed","params":{
                        "threadId":"unrelated-thread","turnId":"child-turn",
                        "item":{"id":"message-1","type":"agentMessage","text":"unrelated output"}
                    }}));
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"child-thread","turn":{"id":"child-turn","status":"completed"}}}),
                    );
                    parent_item(json!({
                        "type":"collabAgentToolCall", "id":"wait", "tool":"wait", "status":"completed",
                        "senderThreadId":"thread-stub", "receiverThreadIds":["child-thread","unrelated-thread"],
                        "agentsStates":{
                            "child-thread":{"status":"completed","message":"Protocol checked"},
                            "unrelated-thread":{"status":"running","message":null}
                        }
                    }));
                    finish_turn("completed");
                    send(json!({"method":"item/completed","params":{
                        "threadId":"modern-child","turnId":"modern-turn",
                        "item":{"id":"message-1","type":"agentMessage","text":"late sibling output"}
                    }}));
                    parent_item(json!({
                        "type":"subAgentActivity","id":"activity-end","kind":"completed",
                        "agentThreadId":"modern-child","agentPath":"/root/frontend_chat"
                    }));
                    continue;
                }
                if scenario == "nested-parent" {
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","parentItemId":"collab-parent","item":{"type":"commandExecution","id":"cmd-1","command":"printf hello","cwd":"/work","status":"inProgress","aggregatedOutput":""}}}),
                    );
                } else {
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"commandExecution","id":"cmd-1","command":"printf hello","cwd":"/work","status":"inProgress","aggregatedOutput":""}}}),
                    );
                }
                if scenario == "interrupt" {
                    // A signal to the harness's group cannot reach this command.
                    let spawned = Command::new("/bin/sleep")
                        .arg("120")
                        .process_group(0)
                        .spawn()
                        .unwrap();
                    log(&json!({"childPid":spawned.id()}));
                    child = Some(spawned);
                } else if scenario == "duplicate-string" || scenario == "duplicate-number" {
                    let duplicate_id = if scenario == "duplicate-string" {
                        json!("duplicate-approval")
                    } else {
                        json!(404)
                    };
                    log(&json!({"stubEvent":"first-duplicate-action","id":duplicate_id.clone()}));
                    send(
                        json!({"id":duplicate_id.clone(),"method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","approvalId":"first","command":"printf hello","cwd":"/work","reason":"first action"}}),
                    );
                    duplicate_after_answer = Some(duplicate_id);
                } else if scenario == "foreign-thread-request" {
                    let spawned = Command::new("sh")
                        .args(["-c", "sleep 120"])
                        .spawn()
                        .unwrap();
                    log(&json!({"childPid":spawned.id()}));
                    child = Some(spawned);
                    let release = std::env::var_os("CODEX_STUB_RELEASE").unwrap();
                    while !std::path::Path::new(&release).exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    send(
                        json!({"id":"foreign-approval","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-foreign","turnId":"turn-stub","itemId":"cmd-1","command":"printf foreign","cwd":"/work","reason":"foreign thread"}}),
                    );
                } else if scenario == "foreign-resolved" {
                    send(
                        json!({"method":"serverRequest/resolved","params":{"threadId":"thread-foreign","requestId":"ghost"}}),
                    );
                } else if scenario == "unknown-resolved" {
                    send(
                        json!({"method":"serverRequest/resolved","params":{"threadId":"thread-stub","requestId":"ghost"}}),
                    );
                } else if scenario == "untyped-resolved" {
                    send(
                        json!({"method":"serverRequest/resolved","params":{"threadId":"thread-stub","requestId":{"not":"an id"}}}),
                    );
                } else if scenario == "canonical-resolved" {
                    send(
                        json!({"id":"canonical-resolved","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","command":"printf hello","cwd":"/work","reason":"canonical resolved"}}),
                    );
                    send(
                        json!({"method":"serverRequest/resolved","params":{"threadId":"thread-stub","requestId":"canonical-resolved"}}),
                    );
                } else if scenario == "mcp-no-active" {
                    finish_turn("completed");
                    send(
                        json!({"id":"mcp-no-active","method":"mcpServer/elicitation/request","params":{"serverName":"fixture","threadId":"thread-stub","message":"No active turn","mode":"form","requestedSchema":{"type":"object","properties":{}}}}),
                    );
                } else if scenario == "mcp-omitted" {
                    send(
                        json!({"id":"mcp-omitted","method":"mcpServer/elicitation/request","params":{"serverName":"fixture","threadId":"thread-stub","message":"Allow fixture?","mode":"form","requestedSchema":{"type":"object","properties":{}}}}),
                    );
                } else if matches!(scenario.as_str(), "mcp-null" | "mcp-managed") {
                    send(
                        json!({"id":909,"method":"mcpServer/elicitation/request","params":{"serverName":"fixture","threadId":"thread-stub","turnId":null,"message":"Allow fixture?","mode":"form","requestedSchema":{"type":"object","properties":{}}}}),
                    );
                } else if scenario == "mcp-foreign" {
                    send(
                        json!({"id":"mcp-foreign","method":"mcpServer/elicitation/request","params":{"serverName":"fixture","threadId":"thread-foreign","message":"Foreign fixture?","mode":"form","requestedSchema":{"type":"object","properties":{}}}}),
                    );
                } else if scenario == "mcp-stale-turn" {
                    send(
                        json!({"id":"mcp-stale","method":"mcpServer/elicitation/request","params":{"serverName":"fixture","threadId":"thread-stub","turnId":"turn-old","message":"Old fixture?","mode":"form","requestedSchema":{"type":"object","properties":{}}}}),
                    );
                } else if scenario == "reused-item" {
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"commandExecution","id":"cmd-1","command":"printf replacement","cwd":"/other","status":"inProgress","aggregatedOutput":""}}}),
                    );
                } else {
                    send(
                        json!({"id":"approval-command","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","approvalId":"approval-command","command":"printf hello","cwd":"/work","reason":"run it"}}),
                    );
                }
            }
            Some("turn/interrupt") => {
                if scenario.starts_with("goal-") {
                    let turn_id = message["params"]["turnId"].as_str().unwrap();
                    if matches!(
                        scenario.as_str(),
                        "goal-stop-unobserved" | "goal-unsupported" | "goal-unsupported-legacy"
                    ) {
                        assert_eq!(turn_id, "turn-stub");
                    } else {
                        assert_eq!(turn_id, "goal-continuation");
                    }
                    let status = match scenario.as_str() {
                        "goal-stale-interrupt" => {
                            goal["status"] = json!("complete");
                            std::fs::write(&goal_file, goal.to_string()).unwrap();
                            send(
                                json!({"id":id,"error":{"code":-32600,"message":"no active turn to interrupt"}}),
                            );
                            "completed"
                        }
                        "goal-finishing" | "goal-late-admitted" => "completed",
                        "goal-model-pauses" => {
                            goal["status"] = json!("paused");
                            "completed"
                        }
                        _ => {
                            send(json!({"id":id,"result":{}}));
                            "interrupted"
                        }
                    };
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                        "turn":{"id":turn_id,"status":status}}}),
                    );
                    if matches!(
                        scenario.as_str(),
                        "goal-approval" | "goal-foreign-resolution"
                    ) {
                        let thread_id = if scenario == "goal-approval" {
                            "thread-stub"
                        } else {
                            "foreign"
                        };
                        send(
                            json!({"method":"serverRequest/resolved","params":{"threadId":thread_id,
                            "requestId":"goal-permission"}}),
                        );
                    }
                    continue;
                }
                if scenario == "result-before-turn-started"
                    && !delayed_turn_active.load(Ordering::SeqCst)
                {
                    log(&json!({"stubEvent":"interrupt-before-turn-started"}));
                    send(
                        json!({"id":id,"error":{"code":-32000,"message":"no active turn to interrupt"}}),
                    );
                    continue;
                }
                if scenario == "late-interrupt-error" && turn_count == 1 {
                    late_interrupt = id;
                    finish_turn("interrupted");
                    continue;
                }
                send(json!({"id":id,"result":{}}));
                finish_turn("interrupted");
            }
            None if scenario == "subagent-approval" && id == Some(json!(42)) => {
                assert_eq!(message["result"]["decision"], "decline");
                send(
                    json!({"method":"serverRequest/resolved","params":{"threadId":"child","requestId":42}}),
                );
                send(
                    json!({"method":"turn/completed","params":{"threadId":"child","turn":{"id":"child-turn","status":"completed"}}}),
                );
                send(
                    json!({"id":"42","method":"item/commandExecution/requestApproval","params":{
                        "threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","command":"printf hello"
                    }}),
                );
            }
            None if scenario == "subagent-approval" && id == Some(json!("42")) => {
                assert_eq!(message["result"]["decision"], "accept");
                finish_turn("completed");
            }
            None if scenario == "scoped-approval" && id == Some(json!("file-after-command")) => {
                assert_eq!(message["result"]["decision"], "decline");
                finish_turn("completed");
            }
            None if scenario == "scoped-approval"
                && id
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("scope-approval-")) =>
            {
                let command = pending_scope_command.take().unwrap();
                if command == "printf different" {
                    assert_eq!(message["result"]["decision"], "accept");
                }
                match message["result"]["decision"].as_str() {
                    Some("acceptForSession") if command == "printf same" => {
                        scoped_command = Some(command)
                    }
                    Some("accept" | "decline") => {}
                    decision => panic!("unexpected approval scope {decision:?} for {command}"),
                }
                finish_turn("completed");
            }
            None if scenario == "scoped-file-approval"
                && id
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("file-scope-approval-")) =>
            {
                let (paths, eligible) = pending_scope_files.take().unwrap();
                match message["result"]["decision"].as_str() {
                    Some("acceptForSession") if eligible => scoped_files.extend(paths),
                    Some("accept" | "decline") => {}
                    decision => panic!("unexpected file approval scope {decision:?}"),
                }
                finish_turn("completed");
            }
            None if scenario == "delegation-tool" && id == Some(json!("delegate-native")) => {
                finish_turn("completed");
            }
            None if scenario == "question-attachments"
                && id == Some(json!("question-with-files")) =>
            {
                let path = |answer: &str, prefix: &str| {
                    let quoted = answer
                        .lines()
                        .find_map(|line| line.strip_prefix(prefix))
                        .unwrap();
                    serde_json::from_str::<String>(quoted).unwrap()
                };
                let files = message["result"]["answers"]["file-question"]["answers"]
                    .as_array()
                    .unwrap();
                assert_eq!(files.len(), 2);
                assert_eq!(files[0], "Use this file");
                let text = files[1].as_str().unwrap();
                assert!(!text.contains("screenshot.png"));
                assert_eq!(
                    std::fs::read(path(text, "Attached file \"evidence.txt\": ")).unwrap(),
                    b"local evidence"
                );
                let images = message["result"]["answers"]["image-question"]["answers"]
                    .as_array()
                    .unwrap();
                assert_eq!(images.len(), 1);
                let custom = images[0].as_str().unwrap();
                assert!(custom.starts_with("Look closely\n\n") && !custom.contains("evidence.txt"));
                let raster =
                    std::fs::read(path(custom, "Attached image \"screenshot.png\": ")).unwrap();
                assert!(raster.starts_with(b"\x89PNG\r\n\x1a\n"));
                finish_turn("completed");
            }
            None if scenario == "credential-card" && id == Some(json!("file-secret")) => {
                finish_turn("completed");
            }
            None if duplicate_after_answer
                .as_ref()
                .is_some_and(|duplicate| message.get("id") == Some(duplicate)) =>
            {
                let duplicate_id = duplicate_after_answer.take().unwrap();
                log(&json!({"stubEvent":"second-duplicate-action","id":duplicate_id.clone()}));
                send(
                    json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"fileChange","id":"file-duplicate","status":"inProgress","changes":[{"path":"second.txt","kind":"update","diff":"+second"}]}}}),
                );
                send(
                    json!({"id":duplicate_id,"method":"item/fileChange/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"file-duplicate","reason":"second action"}}),
                );
            }
            None if message.get("id") == Some(&json!("approval-command")) => {
                approval = 1;
                if scenario == "supervised-write" {
                    assert_eq!(message["result"]["decision"], "accept");
                    let cwd = supervised_cwd.as_deref().unwrap();
                    std::fs::write(std::path::Path::new(cwd).join("approved.txt"), "approved")
                        .unwrap();
                    finish_turn("completed");
                } else if scenario == "approvals" {
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"fileChange","id":"file-1","status":"inProgress","changes":[{"path":"src/lib.rs","kind":"update","diff":"+ok"}]}}}),
                    );
                    send(
                        json!({"id":71,"method":"item/fileChange/requestApproval","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"file-1","reason":"edit it"}}),
                    );
                } else if scenario == "nested-parent" {
                    send(
                        json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"cmd-1","delta":"nested output"}}),
                    );
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"commandExecution","id":"cmd-1","command":"printf hello","cwd":"/work","status":"completed","aggregatedOutput":"nested output","exitCode":0}}}),
                    );
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","parentItemId":"collab-parent","item":{"type":"agentMessage","id":"nested-message","text":"","phase":"final_answer"}}}),
                    );
                    send(
                        json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"nested-message","delta":"nested text"}}),
                    );
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"agentMessage","id":"nested-message","text":"nested text","phase":"final_answer"}}}),
                    );
                    send(
                        json!({"method":"item/started","params":{"threadId":"thread-stub","turnId":"turn-stub","parentItemId":"collab-parent","item":{"type":"reasoning","id":"nested-reasoning","summary":[],"content":[]}}}),
                    );
                    send(
                        json!({"method":"item/reasoning/summaryTextDelta","params":{"threadId":"thread-stub","turnId":"turn-stub","itemId":"nested-reasoning","delta":"nested thought"}}),
                    );
                    send(
                        json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"reasoning","id":"nested-reasoning","summary":["nested thought"],"content":[]}}}),
                    );
                    send(
                        json!({"method":"turn/completed","params":{"threadId":"thread-stub","turn":{"id":"turn-stub","status":"completed"}}}),
                    );
                } else {
                    finish_turn("completed");
                }
            }
            None if scenario == "recorded-turn" && id == Some(json!(100)) => {
                send(
                    json!({"method":"turn/completed","params":{"threadId":"thread-stub",
                    "turn":{"id":"turn-stub","status":"completed"}}}),
                );
            }
            None if message.get("id") == Some(&json!(71)) => {
                approval = 2;
                send(
                    json!({"method":"item/completed","params":{"threadId":"thread-stub","turnId":"turn-stub","item":{"type":"fileChange","id":"file-1","status":"declined","changes":[{"path":"src/lib.rs","kind":"update","diff":"+ok"}]}}}),
                );
                finish_turn("completed");
            }
            None if message.get("id") == Some(&json!("mcp-omitted"))
                || message.get("id") == Some(&json!(909)) =>
            {
                finish_turn("completed");
            }
            _ => {}
        }
    }
    let _ = approval;
    // Deliberately do not kill the child: the harness supervisor must remove the whole tree.
    if let Some(mut child) = child.take() {
        let _ = child.wait();
    }
}
