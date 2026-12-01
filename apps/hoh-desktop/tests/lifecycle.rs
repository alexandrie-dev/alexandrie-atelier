//! A real child process that ignores `shutdown` is stopped within the grace period and leaves no
//! process behind (the engine's whole process group is killed and reaped).
use hoh_desktop::engine::{Engine, HostEvent, ProcessConfig};
use serde_json::json;
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

fn alive(pid: i32) -> bool {
    // Signal 0 only probes. A zombie that nobody reaped would still count as alive.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn an_engine_that_ignores_shutdown_is_killed_after_the_grace_period_without_orphans() {
    let dir = std::env::temp_dir().join(format!("hoh-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pids = dir.join("pids");
    // Answers `initialize`, then ignores TERM and stdin, and keeps a grandchild alive.
    let script = r#"
        read -r line
        id=$(printf '%s' "$line" | sed -E 's/.*"id":"([^"]*)".*/\1/')
        printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id"
        trap '' TERM HUP INT
        sleep 600 &
        echo "$$ $!" > "$PIDS"
        while true; do sleep 1; done
    "#;
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: "/bin/bash".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![("PIDS".into(), pids.to_str().unwrap().into())],
            stderr_file: None,
            cwd: dir.clone(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir,"provider":"mock","model":"mock","capabilities":{"approvals":"host"},
               "hoh":{"protocolVersion":1,"approvalKey":"42".repeat(32)}}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    loop {
        if matches!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), HostEvent::Status(v) if v["state"] == "ready")
        {
            break;
        }
    }
    let until = Instant::now() + Duration::from_secs(10);
    // The file is created before it is filled, and `echo` ends the line: one read decides. (Checking
    // `exists()` after a failed read let a file created in between, still empty, through.)
    let text = loop {
        match std::fs::read_to_string(&pids) {
            Ok(text) if text.ends_with('\n') => break text,
            _ => {
                assert!(Instant::now() < until, "the fake engine did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    let ids: Vec<i32> = text
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|pid| alive(*pid)));

    let started = Instant::now();
    engine.stop();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(400),
        "it did not wait for shutdown: {elapsed:?}"
    );
    assert!(
        elapsed < hoh_desktop::engine::SHUTDOWN_GRACE + Duration::from_secs(2),
        "stop took {elapsed:?}"
    );
    // The grandchild is adopted by init once its parent is gone; init reaps it a moment later.
    let until = Instant::now() + Duration::from_secs(5);
    for pid in ids {
        while alive(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(pid), "process {pid} outlived the engine");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_engine_that_cannot_be_started_ends_in_a_reported_failure_with_a_reason() {
    let dir = std::env::temp_dir().join(format!("hoh-nostart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: dir.join("no-such-engine"),
            args: vec![],
            env: vec![],
            stderr_file: None,
            cwd: dir.clone(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let message = loop {
        assert!(Instant::now() < deadline, "no failure was ever reported");
        if let Ok(HostEvent::Status(v)) = rx.recv_timeout(Duration::from_secs(1))
            && v["state"] == "failed"
        {
            break v["message"].as_str().unwrap().to_owned();
        }
    };
    assert!(message.contains("файл Помощника не найден"), "{message}");
    assert!(
        !message.contains("no-such-engine"),
        "the path must not reach the window"
    );
    engine.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

// T3 DesktopLifecycle.test.ts waits for child shutdown before application exit.
// This exercises the equivalent engine process boundary with a real child.
#[test]
fn a_cooperative_engine_finishes_shutdown_and_is_reaped_without_a_restart() {
    let dir = std::env::temp_dir().join(format!("hoh-graceful-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = r#"
        echo start >> "$TRACE"
        echo "$$" > "$PIDFILE"
        read -r line
        id=$(printf '%s' "$line" | sed -E 's/.*"id":"([^"]*)".*/\1/')
        printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id"
        while read -r line; do
            case "$line" in
                *'"method":"shutdown"'*) echo shutdown >> "$TRACE"; exit 0 ;;
            esac
        done
    "#;
    let trace = dir.join("trace");
    let pidfile = dir.join("pid");
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: "/bin/bash".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![
                ("TRACE".into(), trace.to_str().unwrap().into()),
                ("PIDFILE".into(), pidfile.to_str().unwrap().into()),
            ],
            stderr_file: None,
            cwd: dir.clone(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir,"provider":"mock","model":"mock","capabilities":{"approvals":"host"},"hoh":{"protocolVersion":1,"approvalKey":"42".repeat(32)}}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    loop {
        if matches!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), HostEvent::Status(v) if v["state"] == "ready")
        {
            break;
        }
    }
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    engine.stop();
    assert!(
        !alive(pid),
        "the engine child must be reaped before stop returns"
    );
    assert_eq!(
        std::fs::read_to_string(&trace).unwrap(),
        "start\nshutdown\n"
    );
    assert!(engine.request("hoh/settings/get", json!({})).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

fn exercise_exit_with_a_pending_request(restart: bool) {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace");
    let script = r#"
        echo "start $$" >> "$TRACE"
        read -r line
        id=$(printf '%s' "$line" | sed -E 's/.*"id":"([^"]*)".*/\1/')
        printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id"
        while read -r line; do
            case "$line" in
                *'"method":"session/wait"'*)
                    echo "held $$" >> "$TRACE"
                    printf '{"jsonrpc":"2.0","id":"held","method":"fixture/waiting","params":{"pid":%s}}\n' "$$"
                    ;;
                *'"method":"shutdown"'*) echo "stop $$" >> "$TRACE"; exit 0 ;;
            esac
        done
    "#;
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: "/bin/bash".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![("TRACE".into(), trace.to_str().unwrap().into())],
            stderr_file: None,
            cwd: dir.path().to_owned(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir.path(),"provider":"mock","model":"mock","capabilities":{"approvals":"host"},
               "hoh":{"protocolVersion":1,"approvalKey":"42".repeat(32)}}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let until = Instant::now() + Duration::from_secs(15);
    let event = || {
        rx.recv_timeout(until.saturating_duration_since(Instant::now()))
            .unwrap()
    };
    while !matches!(event(), HostEvent::Status(v) if v["state"] == "ready") {}

    let active = engine.clone();
    let (result, pending) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        result
            .send(active.request("session/wait", json!({"sessionId":"held"})))
            .unwrap();
    });
    let original_pid = loop {
        if let HostEvent::Request { method, params, .. } = event()
            && method == "fixture/waiting"
        {
            break i32::try_from(params["pid"].as_i64().unwrap()).unwrap();
        }
    };
    assert!(matches!(pending.try_recv(), Err(mpsc::TryRecvError::Empty)));
    if restart {
        engine.restart_in(dir.path()).unwrap();
        while !matches!(event(), HostEvent::Status(v) if v["state"] == "ready") {}
    } else {
        engine.stop();
    }

    assert_eq!(
        pending
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap_err(),
        hoh_desktop::errors::CONNECTION_INTERRUPTED
    );
    caller.join().unwrap();
    let contents = std::fs::read_to_string(&trace).unwrap();
    let events: Vec<_> = contents.lines().collect();
    assert_eq!(events[0], format!("start {original_pid}"));
    assert_eq!(events[1], format!("held {original_pid}"));
    assert_eq!(events[2], format!("stop {original_pid}"));
    assert!(!alive(original_pid));
    if restart {
        assert_eq!(events.len(), 4);
        let next: i32 = events[3].strip_prefix("start ").unwrap().parse().unwrap();
        assert_ne!(next, original_pid);
        assert!(alive(next));
        engine.stop();
        assert!(!alive(next));
        assert_eq!(
            std::fs::read_to_string(trace).unwrap(),
            format!("{contents}stop {next}\n")
        );
    } else {
        assert_eq!(events.len(), 3);
    }
}

#[test]
fn t3_stop_waits_for_the_engine_to_exit_with_a_pending_request() {
    exercise_exit_with_a_pending_request(false);
}

#[test]
fn t3_engine_restart_reaps_the_old_child_and_does_not_repeat_its_held_request() {
    exercise_exit_with_a_pending_request(true);
}

// T3 apps/desktop/src/backend/DesktopBackendManager.test.ts reports backend startup failures.
// A real process launch failure here must reach the window as a safe, actionable status.
#[test]
fn t3_unexecutable_engine_reports_failure_without_leaking_its_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("private-engine-name");
    std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: executable,
            args: vec![],
            env: vec![],
            stderr_file: None,
            cwd: dir.path().into(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir.path()}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let message = loop {
        assert!(Instant::now() < deadline, "no startup failure status");
        if let Ok(HostEvent::Status(value)) = rx.recv_timeout(Duration::from_secs(1))
            && value["state"] == "failed"
        {
            break value["message"].as_str().unwrap().to_owned();
        }
    };
    assert!(message.contains("нет прав на запуск"), "{message}");
    assert!(!message.contains("private-engine-name"));
    assert!(!message.contains(dir.path().to_str().unwrap()));
    engine.stop();
}

#[test]
fn engine_warnings_remain_on_stderr_while_protocol_calls_complete() {
    let dir = tempfile::tempdir().unwrap();
    let stderr = dir.path().join("engine-stderr");
    let script = r#"
        printf '%s\n' 'fixture startup warning' >&2
        while read -r line; do
            id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":"([^"]*)".*/\1/')
            case "$line" in
                *'"method":"initialize"'*)
                    printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id" ;;
                *'"method":"session/list"'*)
                    printf '%s\n' 'fixture request warning' >&2
                    printf '{"jsonrpc":"2.0","id":"%s","result":{"sessions":[]}}\n' "$id" ;;
                *'"method":"shutdown"'*) exit 0 ;;
            esac
        done
    "#;
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
            stderr_file: Some(stderr.clone()),
            cwd: dir.path().into(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir.path()}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let HostEvent::Status(value) = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            assert_ne!(value["state"], "failed");
            if value["state"] == "ready" {
                break;
            }
        }
    }
    assert_eq!(
        engine.request("session/list", json!({})).unwrap(),
        json!({"sessions":[]})
    );
    engine.stop();
    assert_eq!(
        std::fs::read_to_string(stderr).unwrap(),
        "fixture startup warning\nfixture request warning\n"
    );
}

#[test]
fn an_engine_launch_failure_can_recover_after_the_program_appears() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("engine");
    let trace = fixture.path().join("trace");
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: path.clone(),
            args: vec![],
            env: vec![("TRACE".into(), trace.to_str().unwrap().into())],
            stderr_file: None,
            cwd: fixture.path().into(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":fixture.path()}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let HostEvent::Status(value) = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            assert_ne!(value["state"], "ready");
            if value["state"] == "failed" {
                assert!(value["message"].as_str().unwrap().contains("не найден"));
                break;
            }
        }
    }
    assert!(!trace.exists());

    let staged = fixture.path().join("prepared-engine");
    fs::write(&staged, r#"#!/bin/sh
echo start >> "$TRACE"
read -r line
id=$(printf '%s' "$line" | /usr/bin/sed -E 's/.*"id":"([^"]*)".*/\1/')
printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id"
while read -r line; do
    case "$line" in
        *'"method":"shutdown"'*) echo shutdown >> "$TRACE"; exit 0 ;;
    esac
done
"#).unwrap();
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(staged, path).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap(),
            HostEvent::Status(value) if value["state"] == "ready")
        {
            break;
        }
    }
    engine.stop();
    assert_eq!(fs::read_to_string(trace).unwrap(), "start\nshutdown\n");
}

fn exercise_replacement_after_broken_initialization(first_response: &str) {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
        read -r line
        id=$(printf '%s' "$line" | sed -E 's/.*"id":"([^"]*)".*/\1/')
        if [ ! -f started ]; then
            printf '%s\n' "$$" > started
            if [ "$FIRST_RESPONSE" = incompatible ]; then
                printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":99,"approvals":"host"}}}\n' "$id"
                read -r ignored
            fi
            exit 0
        fi
        printf '%s\n' "$$" > replacement
        printf '{"jsonrpc":"2.0","id":"%s","result":{"serverInfo":{"name":"fake","version":"1"},"hoh":{"protocolVersion":1,"approvals":"host"}}}\n' "$id"
        while read -r line; do
            case "$line" in
                *'"method":"shutdown"'*) exit 0 ;;
            esac
        done
    "#;
    let (events, rx) = mpsc::channel();
    let engine = Engine::start(
        Arc::new(ProcessConfig {
            path: "/bin/bash".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![("FIRST_RESPONSE".into(), first_response.into())],
            stderr_file: None,
            cwd: dir.path().into(),
            provider: "mock".into(),
            model: "mock".into(),
        }),
        json!({"cwd":dir.path()}),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap(), HostEvent::Status(value) if value["state"] == "ready")
        {
            break;
        }
    }

    let read_pid = |file| -> i32 {
        std::fs::read_to_string(dir.path().join(file))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    let failed = read_pid("started");
    let ready = read_pid("replacement");
    assert_ne!(failed, ready);
    assert!(!alive(failed));
    assert!(alive(ready));
    engine.stop();
    assert!(!alive(ready));
}

#[test]
fn an_engine_exit_before_initialize_is_replaced_without_marking_it_ready() {
    exercise_replacement_after_broken_initialization("exit");
}

#[test]
fn an_incompatible_engine_handshake_is_replaced_without_marking_it_ready() {
    exercise_replacement_after_broken_initialization("incompatible");
}
