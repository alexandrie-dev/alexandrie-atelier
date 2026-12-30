use hoh_desktop::{
    approval::{Broker, Resolution, now_ms},
    bridge,
    engine::{Connector, Engine, HostEvent, Message, ProcessConfig, Transport},
};
use hoh_protocol::{framing, transport::classify};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Frames = Arc<Mutex<Vec<Value>>>;
struct MemoryConnector {
    host: bool,
    frames: Frames,
    launches: Arc<AtomicUsize>,
    controls: mpsc::Sender<(u64, mpsc::Sender<Message>)>,
}
struct MemoryTransport {
    host: bool,
    frames: Frames,
    generation: u64,
    inbox: mpsc::Sender<Message>,
    closed: bool,
}

struct StalledEngineConnector {
    submitted: Arc<AtomicUsize>,
}

struct StalledEngineTransport {
    generation: u64,
    inbox: mpsc::Sender<Message>,
    submitted: Arc<AtomicUsize>,
    closed: bool,
}

impl Connector for StalledEngineConnector {
    fn connect(
        &self,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        Ok(Box::new(StalledEngineTransport {
            generation,
            inbox,
            submitted: self.submitted.clone(),
            closed: false,
        }))
    }
}

impl Transport for StalledEngineTransport {
    fn send(&mut self, frame: Value) -> Result<(), String> {
        match frame["method"].as_str() {
            Some("initialize") => {
                let result = json!({"serverInfo":{"name":"fixture-engine","version":"test"},"hoh":{"protocolVersion":1,"approvals":"host"}});
                let reply = classify(framing::success(frame["id"].clone(), result)).unwrap();
                self.inbox
                    .send(Message::Incoming(self.generation, reply))
                    .unwrap();
            }
            Some("shutdown") => self.closed = true,
            Some("hoh/settings/get") => {
                self.submitted.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
        Ok(())
    }

    fn exited(&mut self) -> bool {
        self.closed
    }
    fn close(&mut self) {
        self.closed = true;
    }
}

#[test]
#[ignore = "uses the production engine liveness interval"]
fn silent_engine_is_replaced_without_resubmitting_requests() {
    let (send_status, status) = mpsc::channel();
    let submitted = Arc::new(AtomicUsize::new(0));
    let engine = Engine::start(
        Arc::new(StalledEngineConnector {
            submitted: submitted.clone(),
        }),
        json!({}),
        Arc::new(move |event| {
            if let HostEvent::Status(value) = event {
                let _ = send_status.send(value);
            }
        }),
    );
    loop {
        let value = status.recv_timeout(Duration::from_secs(5)).unwrap();
        if value["state"] == "ready" {
            break;
        }
    }
    let requesting = engine.clone();
    let pending = thread::spawn(move || requesting.request("hoh/settings/get", json!({})));
    let deadline = Instant::now() + Duration::from_secs(42);
    let mut restarted = false;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(value) = status.recv_timeout(remaining) else {
            break;
        };
        if value["state"] == "restarting" && value["reason"] == "health-timeout" {
            assert_eq!(value["elapsedMs"], 10_000);
            restarted = true;
        }
        if restarted && value["state"] == "ready" {
            assert_eq!(
                pending.join().unwrap().unwrap_err(),
                hoh_desktop::errors::CONNECTION_INTERRUPTED
            );
            assert_eq!(submitted.load(Ordering::SeqCst), 1);
            return;
        }
    }
    engine.stop();
    panic!("the still-open transport was never replaced");
}

struct FailingInitializeConnector {
    launches: Arc<AtomicUsize>,
}

struct FailingInitializeTransport;

impl Connector for FailingInitializeConnector {
    fn connect(
        &self,
        _generation: u64,
        _inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FailingInitializeTransport))
    }
}

impl Transport for FailingInitializeTransport {
    fn send(&mut self, _frame: Value) -> Result<(), String> {
        Err("initialize send failed".into())
    }

    fn exited(&mut self) -> bool {
        false
    }

    fn close(&mut self) {}
}
impl Connector for MemoryConnector {
    fn connect(
        &self,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        self.controls.send((generation, inbox.clone())).unwrap();
        Ok(Box::new(MemoryTransport {
            host: self.host,
            frames: self.frames.clone(),
            generation,
            inbox,
            closed: false,
        }))
    }
}
impl Transport for MemoryTransport {
    fn send(&mut self, frame: Value) -> Result<(), String> {
        self.frames.lock().unwrap().push(frame.clone());
        if frame["method"] == "hoh/executor/title/generate" {
            if frame["params"]["sessionId"] == "cold" {
                let error = framing::error(
                    frame["id"].clone(),
                    -32000,
                    "CHAT_TITLE_ROUTE_UNAVAILABLE: private engine detail /secret",
                );
                self.inbox
                    .send(Message::Incoming(self.generation, classify(error).unwrap()))
                    .unwrap();
            }
            return Ok(());
        }
        if frame["method"] == "hoh/test/missing" {
            self.inbox
                .send(Message::Incoming(
                    self.generation,
                    classify(framing::error(
                        frame["id"].clone(),
                        -32601,
                        "method not found: /etc/secret",
                    ))
                    .unwrap(),
                ))
                .unwrap();
            return Ok(());
        }
        if frame["method"] == "session/prompt" && frame["params"]["sessionId"] == "test-write-lease"
        {
            let error = framing::error(
                frame["id"].clone(),
                hoh_protocol::SESSION_WRITE_LEASE_UNAVAILABLE_ERROR,
                "private engine detail /secret",
            );
            self.inbox
                .send(Message::Incoming(self.generation, classify(error).unwrap()))
                .unwrap();
            return Ok(());
        }
        if frame["method"] == "session/delete" {
            let error = framing::error(
                frame["id"].clone(),
                -32000,
                "CHAT_DELETE_BUSY: private engine detail /secret",
            );
            self.inbox
                .send(Message::Incoming(self.generation, classify(error).unwrap()))
                .unwrap();
            return Ok(());
        }
        if frame["method"] == "hoh/test/folder-fixed-prefix" {
            // Exactly what the engine sends: the code in front of the text, no `data`.
            let error = framing::error(
                frame["id"].clone(),
                -32000,
                "EXECUTOR_FOLDER_FIXED: Чат с Claude работает в одной папке. Чтобы работать в другой, начните новый чат",
            );
            self.inbox
                .send(Message::Incoming(self.generation, classify(error).unwrap()))
                .unwrap();
            return Ok(());
        }
        if frame["method"] == "hoh/test/folder-fixed" || frame["method"] == "hoh/test/refused" {
            let mut error = framing::error(
                frame["id"].clone(),
                -32000,
                "secret path /home/u/.ssh/id_rsa",
            );
            if frame["method"] == "hoh/test/folder-fixed" {
                error["error"]["data"] =
                    json!({"code": "EXECUTOR_FOLDER_FIXED", "cwd": "/home/u/secret"});
            }
            self.inbox
                .send(Message::Incoming(self.generation, classify(error).unwrap()))
                .unwrap();
            return Ok(());
        }
        let result = if frame["method"] == "initialize" && self.host {
            let mut result = json!({"serverInfo":{"name":"deepseek-harness-sdk-runtime","version":"test"},"hoh":{"protocolVersion":1,"approvals":"host"}});
            if frame["params"]["cwd"] == "/with-memory" {
                result["hoh"]["promptMemoryScope"] = json!(true);
            }
            result
        } else if frame["method"] == "initialize" {
            json!({"serverInfo":{"name":"deepseek-harness-sdk-runtime","version":"legacy"}})
        } else if frame["method"] == "hoh/executor/access/set" {
            frame["params"].clone()
        } else if frame["method"] == "hoh/executor/title/cancel" {
            json!({"cancelled": true})
        } else if frame["method"] == "session/prompt" {
            json!({"messageId": "test-message"})
        } else {
            json!({})
        };
        self.inbox
            .send(Message::Incoming(
                self.generation,
                classify(framing::success(frame["id"].clone(), result)).unwrap(),
            ))
            .unwrap();
        Ok(())
    }
    fn exited(&mut self) -> bool {
        self.closed
    }
    fn close(&mut self) {
        self.closed = true;
    }
}

fn wait_memory_ready(events: &mpsc::Receiver<HostEvent>) {
    loop {
        if matches!(events.recv_timeout(Duration::from_secs(3)).unwrap(), HostEvent::Status(value) if value["state"] == "ready")
        {
            return;
        }
    }
}

#[test]
fn title_cancellation_is_acknowledged_with_all_ordinary_request_slots_full() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let (_, inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    wait_memory_ready(&event_rx);
    let mut replies = Vec::new();
    for _ in 0..65 {
        let (reply, response) = mpsc::channel();
        inbox.send(Message::Request {
            method: "hoh/executor/title/generate".into(),
            params: json!({"executor":"pi","sessionId":"s","prompt":"Title this","cancellationId":"auto"}),
            reply,
            on_send: None,
            deadline: Instant::now() + Duration::from_secs(310),
        }).unwrap();
        replies.push(response);
    }
    assert!(
        replies
            .last()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .is_err()
    );
    assert_eq!(
        bridge::request(
            &engine,
            "main",
            "hoh/executor/title/cancel",
            json!({"cancellationId":"auto"})
        )
        .unwrap(),
        json!({"cancelled": true})
    );
    let wire = frames.lock().unwrap();
    assert_eq!(
        wire.iter()
            .filter(|frame| frame["method"] == "hoh/executor/title/generate")
            .count(),
        64
    );
    assert_eq!(wire.last().unwrap()["method"], "hoh/executor/title/cancel");
    drop(wire);
    assert_eq!(
        bridge::request(&engine, "main", "session/cancel", json!({"sessionId":"s"})).unwrap(),
        json!({})
    );
    assert_eq!(
        frames.lock().unwrap().last().unwrap()["method"],
        "session/cancel"
    );
    engine.stop();
}

#[test]
fn expired_queued_request_is_rejected_without_writing_to_engine() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let (_, inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    wait_memory_ready(&event_rx);
    let (reply, response) = mpsc::channel();
    inbox.send(Message::Request {
        method: "session/prompt".into(),
        params: json!({"sessionId":"s","contentBlocks":[{"type":"text","text":"must not run"}]}),
        reply,
        on_send: None,
        deadline: Instant::now() - Duration::from_millis(1),
    }).unwrap();
    assert_eq!(
        response.recv_timeout(Duration::from_secs(3)).unwrap(),
        Err(hoh_desktop::errors::ENGINE_DEADLINE.into())
    );
    assert!(
        !frames
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame["method"] == "session/prompt")
    );
    engine.stop();
}

#[test]
fn privileged_catalog_and_conditional_boundaries_are_fail_closed() {
    for method in hoh_protocol::PRIVILEGED_METHODS {
        assert!(bridge::WINDOW_METHODS.contains(method), "missing {method}");
    }
    let explicit_null = json!({"id":"employee-1","patch":{"permissions":null},"rev":1});
    assert!(bridge::needs_approval(
        "hoh/employee/update",
        &explicit_null
    ));
    assert!(bridge::check_main("main", "hoh/employee/update", &explicit_null).is_err());
    assert!(bridge::needs_approval(
        "hoh/settings/set",
        &json!({"security":{}})
    ));
    assert!(bridge::needs_approval(
        "hoh/settings/set",
        &json!({"model":{}})
    ));
    assert!(!bridge::needs_approval(
        "hoh/settings/set",
        &json!({"view":{"theme":"system","fontSize":16}})
    ));
}

#[test]
fn missing_engine_method_is_marked_without_leaking_error_text() {
    let (controls, _control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: Arc::default(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let error = engine.request("hoh/test/missing", json!({})).unwrap_err();
    assert_eq!(error, hoh_desktop::engine::METHOD_UNAVAILABLE);
    engine.stop();
}

/// What the window gets from `engine_request` is `host_error(<what the engine layer says>)`: the reasons are codes, and the
/// engine's own text and data never travel on.
#[test]
fn the_window_gets_codes_for_the_engine_and_host_refusals() {
    let (controls, _control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: Arc::default(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let sent =
        |error: String| serde_json::to_value(hoh_desktop::errors::host_error(error)).unwrap();
    let missing = sent(engine.request("hoh/test/missing", json!({})).unwrap_err());
    assert_eq!(
        missing,
        json!({"code": "unavailable", "message": "method-unavailable"})
    );
    let fixed = sent(
        engine
            .request("hoh/test/folder-fixed", json!({}))
            .unwrap_err(),
    );
    assert_eq!(fixed["code"], "folder-fixed");
    assert!(!fixed.to_string().contains("secret"), "{fixed}");
    let by_prefix = sent(
        engine
            .request("hoh/test/folder-fixed-prefix", json!({}))
            .unwrap_err(),
    );
    assert_eq!(
        by_prefix,
        json!({"code": "folder-fixed", "message": "Чат с Claude работает в одной папке. Чтобы работать в другой, начните новый чат"})
    );
    let refused = sent(engine.request("hoh/test/refused", json!({})).unwrap_err());
    assert_eq!(
        refused,
        json!({"code": "refused", "message": "Помощник отклонил запрос"})
    );
    assert!(!refused.to_string().contains("id_rsa"), "{refused}");
    let write_lease = sent(
        engine
            .request("session/prompt", json!({
                "sessionId":"test-write-lease","contentBlocks":[{"type":"text","text":"Follow up"}]
            }))
            .unwrap_err(),
    );
    assert_eq!(
        write_lease,
        json!({"code":"session-write-lease-unavailable","message":"session-write-lease-unavailable"})
    );
    let busy = sent(
        engine
            .request("session/delete", json!({"sessionId":"busy"}))
            .unwrap_err(),
    );
    assert_eq!(
        busy,
        json!({"code":"chat-delete-busy","message":"chat-delete-busy"})
    );
    assert!(!busy.to_string().contains("secret"));
    let title_route = sent(
        engine
            .request(
                "hoh/executor/title/generate",
                json!({"executor":"codex","sessionId":"cold","prompt":"Name the chat"}),
            )
            .unwrap_err(),
    );
    assert_eq!(
        title_route,
        json!({"code":"chat-title-route-unavailable","message":"chat-title-route-unavailable"})
    );
    // The bridge's own refusals of the confirmation (what `native.rs` returns for «Отклонить» and for a timeout).
    for (message, code) in [
        (hoh_desktop::errors::REJECTED, "rejected"),
        (hoh_desktop::errors::NOT_RECEIVED, "expired"),
    ] {
        assert_eq!(
            sent(message.to_owned()),
            json!({"code": code, "message": message})
        );
    }
    engine.stop();
}

#[test]
fn initialize_send_failure_observes_stop_without_restart_spin() {
    let launches = Arc::new(AtomicUsize::new(0));
    let engine = Engine::start(
        Arc::new(FailingInitializeConnector {
            launches: launches.clone(),
        }),
        json!({}),
        Arc::new(|_| {}),
    );
    let (done, stopped) = mpsc::channel();
    thread::spawn(move || {
        engine.stop();
        let _ = done.send(());
    });
    assert!(stopped.recv_timeout(Duration::from_secs(1)).is_ok());
    assert!(launches.load(Ordering::SeqCst) <= 2);
}

#[test]
fn second_parallel_privileged_call_never_reaches_the_engine() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let (controls, _control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches,
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let broker = Arc::new(Broker::new([0x42; 32]).unwrap());
    let (opened, open_rx) = mpsc::channel();
    let first_engine = engine.clone();
    let first_broker = broker.clone();
    let first = thread::spawn(move || {
        bridge::request_with_approval(
            &first_engine,
            "main",
            "hoh/model/probe",
            json!({"baseUrl":"https://first.example.test","model":"first"}),
            |params| {
                let (open, receiver) =
                    first_broker.begin_preflight("hoh/model/probe", params, now_ms())?;
                opened.send(open.label).unwrap();
                match receiver.recv_timeout(Duration::from_secs(3)) {
                    Ok(true) => Ok(()),
                    _ => Err("rejected".into()),
                }
            },
        )
    });
    let first_label = open_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let before = frames.lock().unwrap().len();
    let second = bridge::request_with_approval(
        &engine,
        "main",
        "hoh/model/probe",
        json!({"baseUrl":"https://second.example.test","model":"second"}),
        |params| {
            broker
                .begin_preflight("hoh/model/probe", params, now_ms())
                .map(|_| ())
        },
    );
    assert!(second.is_err());
    assert_eq!(frames.lock().unwrap().len(), before);
    match broker.reject(&first_label, now_ms()).unwrap() {
        Resolution::Preflight { reply, allowed } => {
            assert!(!allowed);
            reply.send(allowed).unwrap();
        }
        Resolution::Engine { .. } => panic!("expected preflight resolution"),
    }
    assert!(first.join().unwrap().is_err());
    assert_eq!(frames.lock().unwrap().len(), before);
    engine.stop();
}
#[test]
fn filtered_calls_notifications_restart_and_shutdown_use_replaceable_transport() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: launches.clone(),
            controls,
        }),
        json!({}),
        Arc::new(move |e| {
            let _ = events.send(e);
        }),
    );
    let ready = || loop {
        if matches!(event_rx.recv_timeout(Duration::from_secs(3)).unwrap(), HostEvent::Status(v) if v["state"] == "ready")
        {
            break;
        }
    };
    ready();
    let (generation, inbox) = control_rx.recv().unwrap();
    assert!(bridge::request(&engine, "main", "session/cancel", json!({"sessionId":"s"})).is_ok());
    for method in ["initialize", "shutdown", "approval/request", "not/a/method"] {
        assert!(bridge::request(&engine, "main", method, json!({})).is_err());
    }
    assert!(
        bridge::request(
            &engine,
            "approval",
            "session/cancel",
            json!({"sessionId":"s"})
        )
        .is_err()
    );
    let before = frames.lock().unwrap().len();
    assert!(
        bridge::request(
            &engine,
            "main",
            "hoh/model/probe",
            json!({"baseUrl":"https://example.invalid","model":"m"})
        )
        .is_err()
    );
    assert_eq!(
        frames.lock().unwrap().len(),
        before,
        "unconfirmed privileged method never reaches engine"
    );
    let gate_before = frames.lock().unwrap().len();
    for (method, params) in [
        (
            "hoh/model/probe",
            json!({"baseUrl":"https://example.invalid","model":"m"}),
        ),
        (
            "hoh/executor/feedback/upload",
            json!({"sessionId":"chat-a","nativeSessionId":"native-a","reason":"A test comment"}),
        ),
    ] {
        assert!(bridge::check_main("main", method, &params).is_ok());
        assert!(bridge::needs_approval(method, &params));
        assert!(
            bridge::request_with_approval(&engine, "main", method, params, |_| {
                Err("rejected by native preflight".into())
            })
            .is_err()
        );
    }
    assert_eq!(
        frames.lock().unwrap().len(),
        gate_before,
        "the helper used by the Tauri command does not send before consent"
    );
    inbox
        .send(Message::Incoming(
            generation,
            classify(framing::notification(
                "approval.resolved",
                json!({"approvalId":"a","outcome":"rejected"}),
            ))
            .unwrap(),
        ))
        .unwrap();
    loop {
        if matches!(event_rx.recv_timeout(Duration::from_secs(3)).unwrap(), HostEvent::Notification(v) if v["method"] == "approval.resolved")
        {
            break;
        }
    }
    inbox.send(Message::Disconnected(generation)).unwrap();
    ready();
    assert_eq!(launches.load(Ordering::SeqCst), 2);
    engine.stop();
    assert!(
        engine
            .request("session/cancel", json!({"sessionId":"s"}))
            .is_err()
    );
}

#[test]
fn legacy_handshake_cannot_enable_window_requests() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (controls, _controls) = mpsc::channel();
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: false,
            frames: frames.clone(),
            launches: Arc::new(AtomicUsize::new(0)),
            controls,
        }),
        json!({}),
        Arc::new(move |e| {
            let _ = events.send(e);
        }),
    );
    loop {
        if let HostEvent::Status(v) = rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            assert_ne!(v["state"], "ready");
            if v["state"] == "restarting" {
                break;
            }
        }
    }
    assert!(
        engine
            .request("session/cancel", json!({"sessionId":"s"}))
            .is_err()
    );
    engine.stop();
    assert!(
        frames
            .lock()
            .unwrap()
            .iter()
            .all(|f| f["method"] == "initialize" || f["method"] == "shutdown")
    );
}

#[test]
fn real_stub_child_accepts_host_handshake_serves_settings_and_stops() {
    let path = std::env::var_os("HOH_TEST_ENGINE")
        .expect("set HOH_TEST_ENGINE to the built hoh-window-stub");
    let (events, rx) = mpsc::channel();
    let cwd = std::env::current_dir().unwrap();
    let init = json!({"cwd":cwd,"provider":"mock","model":"mock","capabilities":{"approvals":"host"},"hoh":{"protocolVersion":1,"approvalKey":"42".repeat(32)}});
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: path.into(),
            args: vec![],
            env: vec![],
            stderr_file: None,
            cwd,
            provider: "mock".into(),
            model: "mock".into(),
        }),
        init,
        Arc::new(move |e| {
            let _ = events.send(e);
        }),
    );
    loop {
        if matches!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), HostEvent::Status(v) if v["state"] == "ready")
        {
            break;
        }
    }
    let settings = bridge::request(&engine, "main", "hoh/settings/get", json!({})).unwrap();
    hoh_protocol::validate_result("hoh/settings/get", &settings).unwrap();
    let opened = bridge::request(
        &engine,
        "main",
        "hoh/employee/open",
        json!({"id":"employee-1"}),
    )
    .unwrap();
    let session = opened["sessionId"].as_str().unwrap();
    bridge::request(
        &engine,
        "main",
        "session/resume",
        json!({"sessionId":session}),
    )
    .unwrap();
    let prompt = bridge::request(&engine, "main", "session/prompt", json!({"sessionId":session,"contentBlocks":[{"type":"text","text":"Reply with exactly: SDK snapshot OK"}]})).unwrap();
    assert!(!prompt["messageId"].as_str().unwrap().is_empty());
    bridge::request(
        &engine,
        "main",
        "session/wait",
        json!({"sessionId":session}),
    )
    .unwrap();
    loop {
        if let HostEvent::Notification(v) = rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            assert!(
                !serde_json::to_string(&v)
                    .unwrap()
                    .contains(&"42".repeat(32))
            );
            if v["method"] == "session.event" && v["params"]["event"]["type"] == "assistant/message"
            {
                let text: String = v["params"]["event"]["data"]["message"]["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect();
                assert_eq!(text, "SDK snapshot OK");
                break;
            }
        }
    }
    engine.stop();
    assert!(engine.request("hoh/settings/get", json!({})).is_err());
}

#[test]
fn window_may_call_only_the_listed_executor_methods() {
    let mut executor: Vec<&str> = bridge::WINDOW_METHODS
        .iter()
        .copied()
        .filter(|method| method.starts_with("hoh/executor/"))
        .collect();
    executor.sort_unstable();
    assert_eq!(
        executor,
        [
            "hoh/executor/access/get",
            "hoh/executor/access/set",
            "hoh/executor/command-output",
            "hoh/executor/commands",
            "hoh/executor/discover",
            "hoh/executor/feedback/upload",
            "hoh/executor/limits",
            "hoh/executor/limits/reset",
            "hoh/executor/prompt-suggestion",
            "hoh/executor/select",
            "hoh/executor/session/restart",
            "hoh/executor/skill/read",
            "hoh/executor/title/cancel",
            "hoh/executor/title/generate",
            "hoh/executor/trust/get",
            "hoh/executor/trust/set"
        ]
    );
    assert_eq!(bridge::WINDOW_METHODS.len(), 95);
    let scan = json!({"source":{"kind":"local","provider":"codex","cursor":""}});
    assert!(bridge::check_main("main", "session/import/scan", &scan).is_ok());
    assert!(bridge::check_main("approval-1", "session/import/scan", &scan).is_err());
    let reset = "hoh/executor/limits/reset";
    let params = json!({"executor":"codex","idempotencyKey":"reset-attempt"});
    assert!(bridge::check_main("main", reset, &params).is_ok());
    assert!(bridge::check_main("approval-1", reset, &params).is_err());
    assert!(bridge::check_main("main", reset, &json!({"executor":"codex"})).is_err());
    for (method, params) in [
        (
            "session/delegated-completion/wake",
            json!({"sessionId":"parent","childSessionId":"child","childTurnEndSeq":14}),
        ),
        (
            "session/question/attachments/status",
            json!({"sessionId":"chat","requestId":"ask"}),
        ),
        (
            "session/question/attachments/prepare",
            json!({"sessionId":"chat","requestId":"ask","attachmentsByQuestionId":{
                "q":[{"type":"file","name":"notes.txt","data":"aGVsbG8="}]
            }}),
        ),
        (
            "hoh/executor/prompt-suggestion",
            json!({"sessionId":"chat","turnEndSeq":14}),
        ),
    ] {
        assert!(bridge::check_main("main", method, &params).is_ok(), "{method}");
        assert!(bridge::check_main("secondary", method, &params).is_err(), "{method}");
        assert!(bridge::check_main("main", method, &json!({"sessionId":"chat"})).is_err(), "{method}");
    }
    let output = "hoh/executor/command-output";
    let command = json!({"sessionId": "chat", "turn": 1, "callId": "command-1"});
    assert!(bridge::check_main("main", output, &command).is_ok());
    assert!(bridge::check_main("secondary", output, &command).is_err());
    let force = "session/force-stop";
    assert!(
        bridge::check_main(
            "main",
            force,
            &json!({"sessionId":"chat","messageId":"prompt"})
        )
        .is_ok()
    );
    assert!(
        bridge::check_main(
            "secondary",
            force,
            &json!({"sessionId":"chat","messageId":"prompt"})
        )
        .is_err()
    );
    assert!(bridge::check_main("main", force, &json!({"sessionId":"chat","pid":1})).is_err());
    let resume = "session/queue/resume";
    assert!(bridge::check_main("main", resume, &json!({"sessionId": "chat"})).is_ok());
    let selected = json!({"sessionId": "chat", "messageId": "queued-prompt"});
    assert!(bridge::check_main("main", resume, &selected).is_ok());
    assert!(bridge::check_main("secondary", resume, &selected).is_err());
    let edit = "session/queue/edit";
    let edited = json!({"sessionId": "chat", "messageId": "queued-prompt", "commandId": "edit-1", "displayedText": "Edited", "contentBlocks": [{"type": "text", "text": "Edited"}]});
    assert!(bridge::check_main("main", edit, &edited).is_ok());
    assert!(bridge::check_main("secondary", edit, &edited).is_err());
    let steer = "session/queue/steer";
    let steer_request = json!({
        "sessionId":"chat", "messageId":"queued-prompt", "targetMessageId":"active-prompt", "commandId":"steer-1"
    });
    assert!(bridge::check_main("main", steer, &steer_request).is_ok());
    assert!(bridge::check_main("secondary", steer, &steer_request).is_err());
    assert!(bridge::check_main("main", steer, &selected).is_err());
    let restart = "hoh/executor/session/restart";
    let target = json!({"sessionId": "chat"});
    assert!(bridge::check_main("main", restart, &target).is_ok());
    assert!(bridge::check_main("secondary", restart, &target).is_err());
    assert!(bridge::check_main("main", restart, &json!({"sessionId": 1})).is_err());
    assert!(!bridge::needs_approval(restart, &target));
    let title_method = "session/chat-title/set";
    let title = json!({"sessionId":"chat","chatTitle":{"kind":"manual","title":"Notes"}});
    assert!(bridge::check_main("main", title_method, &title).is_ok());
    assert!(bridge::check_main("other", title_method, &title).is_err());
    assert!(bridge::check_main("main", title_method, &json!({"sessionId":"chat"})).is_err());
    let task_stop = json!({
        "sessionId":"session-1",
        "taskId":"task-1",
        "toolUseId":"toolu-1"
    });
    assert!(bridge::check_main("main", "hoh/subagent/stop", &task_stop).is_ok());
    assert!(bridge::check_main("secondary", "hoh/subagent/stop", &task_stop).is_err());
    assert!(
        bridge::check_main(
            "main",
            "hoh/subagent/stop",
            &json!({"sessionId":"session-1"})
        )
        .is_err()
    );
    assert!(bridge::WINDOW_METHODS.contains(&"session/fork-side-chat"));
    assert!(bridge::WINDOW_METHODS.contains(&"session/delegate-task"));
    assert!(bridge::WINDOW_METHODS.contains(&"session/merge-back"));
    for (method, invalid) in [
        ("session/recovery/restore", json!({"sessionId":"existing"})),
        ("session/trash/list", json!({"entries":[]})),
        ("session/trash/restore", json!({"sessionId":"existing"})),
        ("session/quarantine", json!({"entryId":"existing"})),
    ] {
        assert!(bridge::WINDOW_METHODS.contains(&method));
        assert!(bridge::check_main("secondary", method, &json!({})).is_err());
        assert!(bridge::check_main("main", method, &invalid).is_err());
    }
    assert!(bridge::WINDOW_METHODS.contains(&"session/working-directory/status"));
    assert!(bridge::WINDOW_METHODS.contains(&"session/working-directory/rebind"));
    assert!(bridge::needs_approval(
        "session/working-directory/rebind",
        &json!({})
    ));
    for method in [
        "hoh/executor/access/get",
        "hoh/executor/discover",
        "hoh/executor/limits",
        "hoh/executor/title/cancel",
        "hoh/executor/title/generate",
        "hoh/executor/trust/get",
    ] {
        assert!(!bridge::needs_approval(
            method,
            &json!({"executor":"claude"})
        ));
    }
    assert!(bridge::needs_approval(
        "hoh/executor/trust/set",
        &json!({"executor":"claude","cwd":"/work","trust":true})
    ));
}

#[test]
fn plugin_inventory_is_a_typed_read_for_the_main_window() {
    let method = "hoh/plugins/list";
    let params = json!({"sessionId": "chat"});
    assert!(bridge::check_main("main", method, &params).is_ok());
    assert!(bridge::check_main("other", method, &params).is_err());
    assert!(bridge::check_main("main", method, &json!({"sessionId": 1})).is_err());
    assert!(!bridge::needs_approval(method, &params));
}

#[test]
fn voice_control_requires_local_main_window_and_typed_payloads() {
    let method = "hoh/voice/control";
    let params = json!({"action":"speak", "text":"Готово"});
    assert!(bridge::check_main("main", method, &params).is_ok());
    assert!(bridge::check_main("other", method, &params).is_err());
    assert!(bridge::check_main("main", method, &json!({"action":"start","command":"sh"})).is_err());
}

#[test]
fn whisper_dictation_is_typed_and_main_window_only() {
    let method = "hoh/voice/whisper";
    let settings = json!({"action": "getSettings"});
    assert!(bridge::check_main("main", method, &settings).is_ok());
    assert!(bridge::check_main("other", method, &settings).is_err());
    assert!(bridge::check_main("main", method, &json!({"action": "setSettings"})).is_err());
    assert!(
        bridge::check_main(
            "main",
            method,
            &json!({"action": "getSettings", "url": "https://example.com"})
        )
        .is_err()
    );
}

/// The access mode goes from the main window straight to the engine (no confirmation window): the
/// main window's own action is journaled as the person's. Any other window is refused before
/// anything is confirmed or sent.
#[test]
fn access_mode_from_the_main_window_goes_without_a_window_and_from_others_is_refused() {
    let (controls, _control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let frames: Frames = Arc::default();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let broker = Arc::new(Broker::new([0x21; 32]).unwrap());
    let send = |label: &str, params: &Value| {
        let arm = {
            let (broker, params) = (broker.clone(), params.clone());
            Box::new(move |generation: u64, id: &str| {
                broker.arm_in_flight("hoh/executor/access/set", &params, generation, id, now_ms());
            })
        };
        bridge::request_with_approval_armed(
            &engine,
            label,
            "hoh/executor/access/set",
            params.clone(),
            |params| {
                broker.confirm_from_main_window("hoh/executor/access/set", params, None, now_ms())
            },
            Some(arm),
        )
    };
    let sent = |expected: &Value| {
        frames.lock().unwrap().iter().any(|frame| {
            frame["method"] == "hoh/executor/access/set" && frame["params"] == *expected
        })
    };
    // The four exact T3 modes take the same protected path. Intermediate modes are scoped to a
    // concrete conversation and retain the downgrade-safe `mode: confirm` projection.
    let cases = [
        json!({"executor":"claude","mode":"full","runtimeMode":"full"}),
        json!({"executor":"claude","sessionId":"chat-edits","mode":"confirm","runtimeMode":"auto-accept-edits"}),
        json!({"executor":"claude","sessionId":"chat-auto","mode":"confirm","runtimeMode":"auto"}),
        json!({"executor":"claude","mode":"confirm","runtimeMode":"confirm"}),
    ];
    let mut params = json!({});
    for (n, case) in cases.into_iter().enumerate() {
        params = case;
        let mode = params["runtimeMode"].as_str().unwrap();
        for label in ["approval-1", "executor", "claude"] {
            assert!(send(label, &params).is_err(), "{mode} from {label}");
        }
        assert_eq!(
            broker.audit_log().len(),
            n,
            "{mode}: nothing journaled for a refusal"
        );
        assert!(
            !sent(&params),
            "{mode} reached the engine from another window"
        );
        send("main", &params).unwrap();
        assert!(sent(&params), "{mode} from the main window");
        let log = broker.audit_log();
        assert_eq!(log.len(), n + 1, "{mode}");
        assert_eq!((log[n].who, log[n].via), ("human", "main-window"), "{mode}");
        assert_eq!(log[n].method, "hoh/executor/access/set", "{mode}");
    }
    // The plain path without the host's confirmation step stays closed.
    assert!(bridge::request(&engine, "main", "hoh/executor/access/set", params.clone()).is_err());
    // Lead 22.11 20:43: choosing Claude and the folder of its conversation — the same rule; from
    // any other window they are refused before the person's confirmation is even considered.
    for (method, params, session_executor) in [
        (
            "hoh/executor/select",
            json!({"executor":"claude","model":"default"}),
            None,
        ),
        (
            "session/working-directory/set",
            json!({"sessionId":"s-claude","path":"/home/u/work"}),
            Some("claude"),
        ),
        (
            "hoh/executor/select",
            json!({"executor":"codex","model":"gpt"}),
            None,
        ),
        (
            "session/working-directory/set",
            json!({"sessionId":"s-codex","path":"/home/u/work"}),
            Some("codex"),
        ),
        ("hoh/workspace/add", json!({"cwd":"/home/u/work"}), None),
    ] {
        for label in ["approval-1", "executor", "claude"] {
            let sent = bridge::request_with_approval_armed(
                &engine,
                label,
                method,
                params.clone(),
                |params| {
                    broker.confirm_from_main_window(method, params, session_executor, now_ms())
                },
                None,
            );
            assert!(sent.is_err(), "{label} {method}");
        }
        assert!(
            !frames
                .lock()
                .unwrap()
                .iter()
                .any(|frame| frame["method"] == method)
        );
    }
    assert_eq!(broker.audit_log().len(), 4, "the four modes, nothing more");
    // HOH-41: "Add project" in the main window is the person's confirmation of that folder.
    let add = json!({"cwd":"/home/u/work"});
    assert!(bridge::needs_approval("hoh/workspace/add", &add));
    assert!(bridge::request(&engine, "main", "hoh/workspace/add", add.clone()).is_err());
    let _ = bridge::request_with_approval_armed(
        &engine,
        "main",
        "hoh/workspace/add",
        add.clone(),
        |params| broker.confirm_from_main_window("hoh/workspace/add", params, None, now_ms()),
        None,
    );
    assert!(
        frames
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame["method"] == "hoh/workspace/add")
    );
    let log = broker.audit_log();
    assert_eq!(log.len(), 5);
    assert_eq!((log[4].who, log[4].via), ("human", "main-window"));
    assert_eq!(log[4].human_text, "Add folder «/home/u/work» as a project?");
    engine.stop();
}

/// HOH-41: the composer's `/`, `$` and `@` reach the engine only from the main window, with
/// parameters of the protocol, and without a confirmation (they only read); from any other window
/// nothing is sent.
#[test]
fn commands_and_folder_entries_go_only_from_the_main_window() {
    let (controls, _control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let frames: Frames = Arc::default();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let calls = [
        (
            "hoh/workspace/entries",
            json!({"cwd":"/home/u/work","query":"src","limit":80}),
        ),
        (
            "hoh/executor/commands",
            json!({"executor":"claude","cwd":"/home/u/work"}),
        ),
        (
            "hoh/executor/skill/read",
            json!({"executor":"codex","cwd":"/home/u/work","skillId":"f76eee97eaf815281cb6621df56417169cfccc968e8d0575b30052d3159a132f"}),
        ),
    ];
    let sent = |method: &str| {
        frames
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame["method"] == method)
            .count()
    };
    for (method, params) in &calls {
        assert!(!bridge::needs_approval(method, params), "{method}");
        for label in ["approval-1", "executor", "claude", "preview", ""] {
            assert!(
                bridge::request(&engine, label, method, params.clone()).is_err(),
                "{label} {method}"
            );
        }
        assert_eq!(
            sent(method),
            0,
            "{method} left a window that is not the main one"
        );
    }
    for (method, params) in [
        (
            "hoh/workspace/entries",
            json!({"cwd":"/home/u/work","query":"src"}),
        ),
        (
            "hoh/workspace/entries",
            json!({"cwd":1,"query":"src","limit":80}),
        ),
        (
            "hoh/workspace/entries",
            json!({"cwd":"/w","query":"src","limit":-1}),
        ),
        ("hoh/executor/commands", json!({"cwd":"/home/u/work"})),
        (
            "hoh/executor/skill/read",
            json!({"executor":"codex","cwd":"/home/u/work","skillId":"known","path":"/private/SKILL.md"}),
        ),
    ] {
        assert!(
            bridge::request(&engine, "main", method, params.clone()).is_err(),
            "{method} {params}"
        );
        assert_eq!(sent(method), 0, "{method} {params}");
    }
    for (method, params) in &calls {
        let _ = bridge::request(&engine, "main", method, params.clone());
        assert_eq!(sent(method), 1, "{method} from the main window");
    }
    engine.stop();
}

#[test]
fn session_delete_is_confined_to_main_and_requires_the_typed_session_id() {
    assert!(bridge::check_main("main", "session/delete", &json!({"sessionId":"chat"})).is_ok());
    assert!(bridge::check_main("other", "session/delete", &json!({"sessionId":"chat"})).is_err());
    assert!(bridge::check_main("main", "session/delete", &json!({"sessionId":null})).is_err());
}

#[test]
fn the_bridge_sends_memory_scope_only_to_a_generation_that_advertises_it() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (controls, _controls) = mpsc::channel();
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::new(AtomicUsize::new(0)),
            controls,
        }),
        json!({"cwd": "/with-memory"}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let ready = || loop {
        if matches!(rx.recv_timeout(hoh_desktop::engine::SHUTDOWN_GRACE + Duration::from_secs(3)).unwrap(), HostEvent::Status(value) if value["state"] == "ready")
        {
            break;
        }
    };
    let scope = json!({"projectId": "test-project"});
    let last_scope = || {
        bridge::request(&engine, "main", "session/prompt", json!({
            "sessionId": "chat", "contentBlocks": [{"type": "text", "text": "Hello"}], "memoryScope": scope,
        })).unwrap();
        frames
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|frame| frame["method"] == "session/prompt")
            .and_then(|frame| frame["params"].get("memoryScope"))
            .cloned()
    };
    ready();
    assert_eq!(last_scope(), Some(scope.clone()));
    engine
        .restart_in(std::path::Path::new("/without-memory"))
        .unwrap();
    ready();
    assert_eq!(last_scope(), None);
    engine.stop();
}

#[test]
fn prompt_executor_choices_pass_native_validation_without_admitting_other_fields() {
    let prompt = json!({"sessionId":"chat","contentBlocks":[{"type":"text","text":"Test"}],
        "interactionMode":"default","effort":"medium","executorModel":"kimi-code/k3.1-pro"});
    assert!(bridge::check_main("main", "session/prompt", &prompt).is_ok());
    assert!(bridge::check_main("other", "session/prompt", &prompt).is_err());

    for effort in [json!(42), json!(""), Value::Null] {
        let mut invalid = prompt.clone();
        invalid["effort"] = effort;
        assert!(bridge::check_main("main", "session/prompt", &invalid).is_err());
    }
    for model in [json!(42), json!(" "), Value::Null, json!("a".repeat(513))] {
        let mut invalid = prompt.clone();
        invalid["executorModel"] = model;
        assert!(bridge::check_main("main", "session/prompt", &invalid).is_err());
    }
    let mut model_only = prompt.clone();
    model_only.as_object_mut().unwrap().remove("effort");
    assert!(bridge::check_main("main", "session/prompt", &model_only).is_ok());

    let mut invalid = prompt;
    invalid["unexpected"] = json!(true);
    assert!(bridge::check_main("main", "session/prompt", &invalid).is_err());
}

#[test]
fn kimi_stop_generation_is_accepted_only_with_a_prompt_model_or_with_cancel() {
    let stamp = json!({"source":"window-a","generation":0});
    let mut prompt = json!({"sessionId":"chat","contentBlocks":[{"type":"text","text":"Test"}],
        "executorModel":"kimi-code/pro","kimiStopGeneration":stamp});
    assert!(bridge::check_main("main", "session/prompt", &prompt).is_ok());
    prompt.as_object_mut().unwrap().remove("executorModel");
    assert!(bridge::check_main("main", "session/prompt", &prompt).is_err());

    let mut cancel = json!({"sessionId":"chat","kimiStopGeneration":stamp});
    assert!(bridge::check_main("main", "session/cancel", &cancel).is_ok());
    assert!(bridge::check_main("other", "session/cancel", &cancel).is_err());
    for bad in [
        json!(null),
        json!({"source":"window-a","generation":-1}),
        json!({"source":"","generation":0}),
    ] {
        cancel["kimiStopGeneration"] = bad;
        assert!(bridge::check_main("main", "session/cancel", &cancel).is_err());
    }
}

// T3 apps/desktop/src/app/DesktopAppActivation.test.ts keeps a newer app's socket when an older
// one quits. Atelier replaces engine transports instead; late frames and disconnects from the old
// generation must not affect its successor.
#[test]
fn t3_old_engine_generation_cannot_deliver_or_disconnect_after_restart() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames,
            launches: launches.clone(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let (old_generation, old_inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    old_inbox
        .send(Message::Disconnected(old_generation))
        .unwrap();
    wait_memory_ready(&event_rx);
    let (generation, inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(generation > old_generation);
    old_inbox
        .send(Message::Incoming(
            old_generation,
            classify(framing::notification(
                "approval.resolved",
                json!({"approvalId":"stale","outcome":"rejected"}),
            ))
            .unwrap(),
        ))
        .unwrap();
    old_inbox
        .send(Message::Disconnected(old_generation))
        .unwrap();
    inbox
        .send(Message::Incoming(
            generation,
            classify(framing::notification(
                "approval.resolved",
                json!({"approvalId":"current","outcome":"rejected"}),
            ))
            .unwrap(),
        ))
        .unwrap();
    let mut notifications = Vec::new();
    loop {
        let event = event_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        if let HostEvent::Notification(value) = event {
            let current = value["params"]["approvalId"] == "current";
            notifications.push(value);
            if current {
                break;
            }
        }
    }
    assert_eq!(notifications.len(), 1, "{notifications:?}");
    assert_eq!(launches.load(Ordering::SeqCst), 2);
    assert!(
        bridge::request(
            &engine,
            "main",
            "session/cancel",
            json!({"sessionId":"current"})
        )
        .is_ok()
    );
    engine.stop();
}

// T3 DesktopAppActivation.test.ts cancels a queued request when its client disconnects.
// Atelier fails in-flight engine requests on transport loss and never replays their effects.
#[test]
fn t3_disconnect_fails_inflight_request_without_replaying_it_after_reconnect() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let launches = Arc::new(AtomicUsize::new(0));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: launches.clone(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let (generation, inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (reply, response) = mpsc::channel();
    let (sent, sent_rx) = mpsc::channel();
    inbox.send(Message::Request {
        method:"hoh/executor/title/generate".into(),
        params:json!({"executor":"pi","sessionId":"held","prompt":"Title","cancellationId":"once"}),
        reply,
        deadline: Instant::now() + Duration::from_secs(30),
        on_send:Some(Box::new(move |g, id| {let _ = sent.send((g, id.to_owned()));})),
    }).unwrap();
    assert_eq!(
        sent_rx.recv_timeout(Duration::from_secs(3)).unwrap().0,
        generation
    );
    inbox.send(Message::Disconnected(generation)).unwrap();
    let error = response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap_err();
    assert_eq!(error, hoh_desktop::errors::CONNECTION_INTERRUPTED);
    wait_memory_ready(&event_rx);
    assert_eq!(launches.load(Ordering::SeqCst), 2);
    assert_eq!(
        frames
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame["method"] == "hoh/executor/title/generate")
            .count(),
        1
    );
    assert!(
        bridge::request(
            &engine,
            "main",
            "session/cancel",
            json!({"sessionId":"still-live"})
        )
        .is_ok()
    );
    engine.stop();
}

#[test]
fn t3_host_answers_cannot_cross_the_engine_generation_boundary() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (controls, control_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(MemoryConnector {
            host: true,
            frames: frames.clone(),
            launches: Arc::default(),
            controls,
        }),
        json!({}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    wait_memory_ready(&event_rx);
    let (old, inbox) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    inbox.send(Message::Disconnected(old)).unwrap();
    wait_memory_ready(&event_rx);
    let (current, _) = control_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let old_answer = framing::success(json!("old-request"), json!({"value":"stale"}));
    let new_answer = framing::success(json!("new-request"), json!({"value":"current"}));
    engine.respond(old, old_answer.clone()).unwrap();
    engine.respond(current, new_answer.clone()).unwrap();
    // The following response is a barrier: earlier messages have been handled by the supervisor.
    bridge::request(
        &engine,
        "main",
        "session/cancel",
        json!({"sessionId":"current"}),
    )
    .unwrap();
    let sent = frames.lock().unwrap();
    assert!(!sent.contains(&old_answer));
    assert!(sent.contains(&new_answer));
    drop(sent);
    engine.stop();
}

struct ManualConnection {
    generation: u64,
    inbox: mpsc::Sender<Message>,
    outgoing: mpsc::Receiver<Value>,
}

struct ManualConnector(mpsc::Sender<ManualConnection>);

struct ManualTransport {
    output: mpsc::Sender<Value>,
    exited: bool,
}

impl Connector for ManualConnector {
    fn connect(
        &self,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        let (output, outgoing) = mpsc::channel();
        self.0
            .send(ManualConnection {
                generation,
                inbox,
                outgoing,
            })
            .map_err(|error| error.to_string())?;
        Ok(Box::new(ManualTransport {
            output,
            exited: false,
        }))
    }
}

impl Transport for ManualTransport {
    fn send(&mut self, frame: Value) -> Result<(), String> {
        let shutdown = frame["method"] == "shutdown";
        self.output.send(frame).map_err(|error| error.to_string())?;
        self.exited = shutdown;
        Ok(())
    }

    fn exited(&mut self) -> bool {
        self.exited
    }

    fn close(&mut self) {
        self.exited = true;
    }
}

impl ManualConnection {
    fn next(&self) -> Value {
        self.outgoing.recv_timeout(Duration::from_secs(3)).unwrap()
    }

    fn incoming(&self, frame: Value) {
        self.inbox
            .send(Message::Incoming(self.generation, classify(frame).unwrap()))
            .unwrap();
    }

    fn ready(&self, initialize: &Value) {
        assert_eq!(initialize["method"], "initialize");
        self.incoming(framing::success(
            initialize["id"].clone(),
            json!({"serverInfo":{"name":"synthetic-sdk","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}),
        ));
    }

    fn notice(&self, id: &str) {
        self.incoming(framing::notification(
            "approval.resolved",
            json!({"approvalId":id,"outcome":"rejected"}),
        ));
    }

    fn request(
        &self,
        method: &str,
        params: Value,
    ) -> (Value, mpsc::Receiver<Result<Value, String>>) {
        let (reply, result) = mpsc::channel();
        self.inbox
            .send(Message::Request {
                method: method.into(),
                params,
                reply,
                deadline: Instant::now() + Duration::from_secs(30),
                on_send: None,
            })
            .unwrap();
        let request = self.next();
        assert_eq!(request["method"], method);
        (request, result)
    }
}

fn manual_engine(
    initialize: Value,
) -> (
    Arc<Engine>,
    mpsc::Receiver<ManualConnection>,
    mpsc::Receiver<HostEvent>,
) {
    let (connections, connected) = mpsc::channel();
    let (events, received) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ManualConnector(connections)),
        initialize,
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    (engine, connected, received)
}

#[test]
fn t3_ready_handshake_refuses_early_actions_and_forwards_only_current_notices() {
    let (engine, connections, events) = manual_engine(json!({}));
    let connection = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    let initialize = connection.next();
    connection.notice("before-ready");
    let (reply, result) = mpsc::channel();
    connection
        .inbox
        .send(Message::Request {
            method: "session/cancel".into(),
            params: json!({"sessionId":"early"}),
            reply,
            deadline: Instant::now() + Duration::from_secs(30),
            on_send: None,
        })
        .unwrap();
    assert_eq!(
        result.recv_timeout(Duration::from_secs(3)).unwrap(),
        Err(hoh_desktop::errors::CONNECTING.into())
    );
    assert!(connection.outgoing.try_recv().is_err());

    connection.ready(&initialize);
    wait_memory_ready(&events);
    connection.notice("after-ready");
    assert!(
        matches!(events.recv_timeout(Duration::from_secs(3)).unwrap(),
            HostEvent::Notification(frame) if frame["params"]["approvalId"] == "after-ready")
    );
    let (request, result) = connection.request("session/cancel", json!({"sessionId":"available"}));
    assert_eq!(request["params"]["sessionId"], "available");
    connection.incoming(framing::success(request["id"].clone(), json!({})));
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap(),
        json!({})
    );
    engine.stop();
}

#[test]
fn repeated_stop_does_not_restart_the_host_before_or_after_initialization() {
    for initialized in [false, true] {
        let (engine, connections, events) = manual_engine(json!({}));
        let connection = connections.recv_timeout(Duration::from_secs(3)).unwrap();
        let initialize = connection.next();
        assert_eq!(initialize["method"], "initialize");
        if initialized {
            connection.ready(&initialize);
            wait_memory_ready(&events);
        }

        engine.stop();
        engine.stop();

        let sent: Vec<_> = connection.outgoing.try_iter().collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["method"], "shutdown");
        assert!(connections.try_recv().is_err());
        assert!(!events.try_iter().any(|event| matches!(event,
            HostEvent::Status(value) if value["state"] == "ready"
        )));
        assert!(connection.inbox.send(Message::Restart).is_err());
    }
}

#[test]
fn t3_invalid_initialize_result_does_not_make_an_engine_generation_ready() {
    let (engine, connections, events) = manual_engine(json!({}));
    let first = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    let initialize = first.next();
    first.incoming(framing::success(
        initialize["id"].clone(),
        json!({"serverInfo":{"name":false,"version":"1"}}),
    ));
    let next = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(next.generation > first.generation);
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, HostEvent::Status(value) if value["state"] == "ready"));
    }
    next.ready(&next.next());
    wait_memory_ready(&events);
    engine.stop();
}

#[test]
fn desktop_reassembles_fragmented_forward_and_tail_history_before_returning_a_page() {
    let (engine, connections, events) = manual_engine(json!({}));
    let connection = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    connection.ready(&connection.next());
    wait_memory_ready(&events);

    let event = json!({"seq":7,"time":15,"type":"tool/result","data":{"text":"весь вывод 🦀"}});
    let encoded = event.to_string();
    let split = encoded.find('🦀').unwrap();
    for tail in [true, false] {
        let reader = engine.clone();
        let request = thread::spawn(move || {
            let mut params = json!({"sessionId":"chat","limit":20});
            if tail {
                params["tail"] = json!(true);
            }
            bridge::request_with_approval(
                &reader,
                "main",
                "session/events",
                params,
                |_| unreachable!(),
            )
        });
        for offset in [0, split] {
            let frame = connection.next();
            assert_eq!(frame["method"], "session/events");
            assert_eq!(frame["params"]["fragmentOffset"], offset);
            let mut fragment = json!({"seq":7,"totalBytes":encoded.len(),"offset":offset});
            let mut page =
                json!({"events":[],"nextSeq":frame["params"]["afterSeq"].as_i64().unwrap_or(-1)});
            if offset == 0 {
                fragment["sha256"] = json!(hoh_protocol::SessionEventFragment::checksum(&encoded));
                fragment["text"] = json!(&encoded[..split]);
                if !tail {
                    page["hasMore"] = json!(true);
                }
            } else {
                assert_eq!(
                    frame["params"],
                    json!({"sessionId":"chat","limit":1,"afterSeq":6,"fragmentOffset":split})
                );
                fragment["text"] = json!(&encoded[split..]);
                page["hasMore"] = json!(false);
            }
            page["fragment"] = fragment;
            connection.incoming(framing::success(frame["id"].clone(), page));
        }
        let page = request.join().unwrap().unwrap();
        assert_eq!(page["events"], json!([event]));
        assert_eq!(page["nextSeq"], 7);
        assert_eq!(page.get("hasMore"), (!tail).then_some(&Value::Bool(true)));
        assert!(page.get("fragment").is_none());
    }
    engine.stop();
}

#[test]
fn t3_reversed_native_replies_keep_validation_scoped_to_the_matching_call() {
    let (engine, connections, events) = manual_engine(json!({}));
    let connection = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    connection.ready(&connection.next());
    wait_memory_ready(&events);
    let (first, failed) =
        connection.request("session/events", json!({"sessionId":"left","limit":1}));
    let (second, healthy) = connection.request("session/list", json!({}));
    assert_ne!(first["id"], second["id"]);
    connection.incoming(framing::success(
        second["id"].clone(),
        json!({"sessions":[]}),
    ));
    connection.incoming(framing::success(
        first["id"].clone(),
        json!({"events":false,"nextSeq":0}),
    ));
    assert_eq!(
        healthy
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap(),
        json!({"sessions":[]})
    );
    assert!(
        failed
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .is_err()
    );

    let (retry, result) =
        connection.request("session/events", json!({"sessionId":"left","limit":1}));
    connection.incoming(framing::success(
        retry["id"].clone(),
        json!({"events":[],"nextSeq":-1}),
    ));
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap()["nextSeq"],
        -1
    );
    engine.stop();
}

#[test]
fn t3_restart_in_new_directory_fails_each_old_waiter_and_initializes_only_the_new_config() {
    let (engine, connections, events) = manual_engine(json!({"cwd":"/synthetic/old"}));
    let old = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    let old_init = old.next();
    assert_eq!(old_init["params"]["cwd"], "/synthetic/old");
    old.ready(&old_init);
    wait_memory_ready(&events);
    let (_, a) = old.request("session/list", json!({}));
    let (_, b) = old.request("session/events", json!({"sessionId":"old","limit":1}));
    engine
        .restart_in(std::path::Path::new("/synthetic/new"))
        .unwrap();
    for waiting in [a, b] {
        assert_eq!(
            waiting.recv_timeout(Duration::from_secs(3)).unwrap(),
            Err(hoh_desktop::errors::CONNECTION_INTERRUPTED.into())
        );
    }

    let current = connections.recv_timeout(Duration::from_secs(3)).unwrap();
    let initialize = current.next();
    assert_eq!(initialize["params"]["cwd"], "/synthetic/new");
    assert!(current.generation > old.generation);
    current.ready(&initialize);
    wait_memory_ready(&events);
    let (request, result) = current.request("session/list", json!({}));
    current.incoming(framing::success(
        request["id"].clone(),
        json!({"sessions":[]}),
    ));
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap(),
        json!({"sessions":[]})
    );
    engine.stop();
}

#[test]
fn run_stop_identity_passes_only_for_valid_main_window_prompt_and_cancel() {
    let stamp = json!({"source":"window-a","generation":1,"runId":"run-message-id"});
    let prompt = json!({"sessionId":"chat","contentBlocks":[{"type":"text","text":"Test"}],
        "hohStopGeneration":stamp});
    let cancel = json!({"sessionId":"chat","hohStopGeneration":stamp});
    assert!(bridge::check_main("main", "session/prompt", &prompt).is_ok());
    assert!(bridge::check_main("main", "session/cancel", &cancel).is_ok());
    assert!(bridge::check_main("other", "session/cancel", &cancel).is_err());
    assert!(bridge::check_main("main", "session/wait", &cancel).is_err());
    for bad in [
        json!(null),
        json!({"source":"window-a","generation":1}),
        json!({"source":"window-a","generation":1,"runId":" "}),
        json!({"source":"window-a","generation":1,"runId":"run-a", "other": true}),
        json!({"source":"window-a","generation":9_007_199_254_740_992_u64,"runId":"run-a"}),
    ] {
        let mut invalid = cancel.clone();
        invalid["hohStopGeneration"] = bad;
        assert!(bridge::check_main("main", "session/cancel", &invalid).is_err());
    }
}
