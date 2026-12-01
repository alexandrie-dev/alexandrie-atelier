mod common;
use common::*;
use hoh_subprocess::*;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncReadExt;

// T3 terminal/NodePtyAdapter.test.ts checks exits during PTY readiness and late observers.
// The native terminal exposes the same stable result through a repeatably awaitable future.
#[tokio::test]
async fn observes_immediate_terminal_exit_after_spawn_and_after_draining_output() {
    let (kernel, _, runtime) = setup();
    for (command, code, expected) in [
        ("exit 0", 0, ""),
        ("printf ready; exit 7", 7, "ready"),
        ("printf '%s' \"$TERM\"; exit 23", 23, "xterm-256color"),
    ] {
        let mut spec = terminal_spec();
        spec.argv = vec!["/bin/sh".into(), "-c".into(), command.into()];
        spec.shell_activity = None;
        let mut terminal = runtime.spawn_terminal(spec).await.unwrap();
        assert!(terminal.pid > 0);
        let (first, output) = tokio::time::timeout(Duration::from_secs(5), async {
            let mut output = String::new();
            let (exit, read) =
                tokio::join!(terminal.done.clone(), terminal.output.read_to_string(&mut output));
            read.unwrap();
            (exit.unwrap(), output)
        })
        .await
        .unwrap();
        assert_eq!(output, expected);
        assert_eq!(first.exit_code, Some(code));
        assert_eq!(first.signal, None);
        assert_eq!(terminal.done.clone().await.unwrap(), first);
        terminal.terminate().await.unwrap();
    }
    shutdown(kernel).await;
}

// T3 terminal/nodePtyFlushDataAndCleanUp.test.ts preserves buffered data after exit.
// Read the actual native PTY stream and verify multi-byte text across buffer boundaries.
#[tokio::test]
async fn drains_terminal_output_in_order_across_read_boundaries_when_child_exits() {
    let (kernel, _, runtime) = setup();
    for padding in [8_191, 8_192, 8_193, 65_535] {
        let prefix = "x".repeat(padding);
        let mut spec = terminal_spec();
        spec.argv = vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf '%s' \"$1\"; printf 'Привет🚀'; printf '%s' \"$1\"; printf 'end'; exit 11"
                .into(),
            "test-terminal".into(),
            prefix.clone(),
        ];
        spec.shell_activity = None;
        let mut terminal = runtime.spawn_terminal(spec).await.unwrap();
        let mut output = String::new();
        let (exit, read) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(terminal.done.clone(), terminal.output.read_to_string(&mut output))
        })
        .await
        .unwrap();
        assert_eq!(exit.unwrap().exit_code, Some(11));
        assert_eq!(read.unwrap(), output.len());
        assert_eq!(output, format!("{prefix}Привет🚀{prefix}end"), "padding {padding}");
        terminal.terminate().await.unwrap();
    }
    shutdown(kernel).await;
}

// T3 terminal/Manager.test.ts checks that a change in grid dimensions reaches the native PTY.
#[tokio::test]
async fn applies_terminal_resize_to_the_running_process() {
    let (kernel, _, runtime) = setup();
    let mut spec = terminal_spec();
    spec.argv = vec![
        "/bin/sh".into(),
        "-c".into(),
        "stty -echo && stty size && read -r acknowledgment && stty size".into(),
    ];
    spec.env = Some([("PATH".into(), "/usr/bin:/bin".into())].into());
    spec.shell_activity = None;
    let mut terminal = runtime.spawn_terminal(spec).await.unwrap();
    let observed = tokio::time::timeout(Duration::from_secs(5), async {
        let mut initial = [0; 7];
        terminal.output.read_exact(&mut initial).await?;
        terminal.resize(132, 45).await?;
        terminal.write("go\n").await?;
        let mut output = String::new();
        terminal.output.read_to_string(&mut output).await?;
        let exit = terminal.done.clone().await?;
        Ok::<_, hoh_error::BoxError>((initial, output, exit))
    })
    .await;
    let terminated = terminal.terminate().await;
    shutdown(kernel).await;
    terminated.unwrap();
    let (initial, output, exit) = observed.unwrap().unwrap();
    assert_eq!(&initial, b"24 80\r\n");
    assert_eq!(output, "45 132\r\n");
    assert_eq!(exit.exit_code, Some(0));
}

async fn until(output: &Arc<Mutex<String>>, expected: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !output.lock().unwrap().contains(expected) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing {expected:?} in {:?}", output.lock().unwrap()));
}
#[tokio::test]
async fn terminates_and_joins_an_owned_terminal_during_disposal() {
    let (kernel, _, runtime) = setup();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".bashrc"), "PS1='READY> '\n").unwrap();
    let mut spec = terminal_spec();
    spec.cwd = home.path().to_string_lossy().into_owned();
    spec.env = Some([("HOME".into(), spec.cwd.clone())].into());
    let mut terminal = runtime.spawn_terminal(spec).await.unwrap();
    let output = Arc::new(Mutex::new(String::new()));
    let recorded = output.clone();
    let reader = tokio::spawn(async move {
        let mut bytes = [0; 4096];
        loop {
            let count = terminal.output.read(&mut bytes).await.unwrap();
            if count == 0 {
                break;
            }
            recorded
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&bytes[..count]));
        }
    });
    until(&output, "READY>").await;
    shutdown(kernel).await;
    tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .unwrap()
        .unwrap();
}
#[tokio::test]
async fn preserves_scalar_prompt_hooks_and_reports_shell_activity() {
    let (kernel, _, runtime) = setup();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join(".bashrc"),
        "PS1='READY> '\nPROMPT_COMMAND='printf HOOK; # user comment'\nset -C\n",
    )
    .unwrap();
    let mut spec = terminal_spec();
    spec.cwd = home.path().to_string_lossy().into_owned();
    spec.env = Some([("HOME".into(), spec.cwd.clone())].into());
    let terminal = runtime.spawn_terminal(spec).await.unwrap();
    let output = Arc::new(Mutex::new(String::new()));
    let recorded = output.clone();
    let mut stream = terminal.output;
    let reader = tokio::spawn(async move {
        let mut bytes = [0; 4096];
        loop {
            let count = stream.read(&mut bytes).await.unwrap();
            if count == 0 {
                break;
            }
            recorded
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&bytes[..count]));
        }
    });
    until(&output, "READY>").await;
    assert!(output.lock().unwrap().contains("HOOK"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while terminal.lifecycle.inspect_activity().await.unwrap().state
            != SubprocessTerminalActivityState::Idle
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    terminal.lifecycle.write("sleep 60\r").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while terminal.lifecycle.inspect_activity().await.unwrap().state
            != SubprocessTerminalActivityState::Busy
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    terminal.lifecycle.write("\u{3}").await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while terminal.lifecycle.inspect_activity().await.unwrap().state
            != SubprocessTerminalActivityState::Idle
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    terminal.lifecycle.terminate().await.unwrap();
    assert_eq!(
        terminal.lifecycle.inspect_activity().await.unwrap().state,
        SubprocessTerminalActivityState::Idle
    );
    tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .unwrap()
        .unwrap();
    shutdown(kernel).await;
}

#[tokio::test]
async fn unloading_joins_and_cleans_an_abandoned_pty_allocation() {
    use futures_util::FutureExt;
    let (kernel, _, runtime) = setup();
    let home = tempfile::tempdir().unwrap();
    let pid_file = home.path().join("pid");
    let mut spec = terminal_spec();
    spec.cwd = home.path().to_string_lossy().into_owned();
    spec.env = Some([("HOME".into(), spec.cwd.clone())].into());
    spec.shell_activity = None;
    spec.argv = vec![
        "/bin/sh".into(),
        "-c".into(),
        "echo $$ > pid; exec sleep 60".into(),
    ];
    // Poll once to start the blocking allocation, then abandon the caller's future.
    if let Some(result) = runtime.spawn_terminal(spec).now_or_never() {
        result.unwrap().lifecycle.terminate().await.unwrap();
    }
    shutdown(kernel).await;
    if let Ok(pid) = std::fs::read_to_string(pid_file) {
        let pid: u32 = pid.trim().parse().unwrap();
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|text| hoh_subprocess_local::process_inspector::parse_proc_stat(&text));
        assert!(
            state.is_none_or(|state| hoh_subprocess_local::process_inspector::quiescent(
                &state.state
            ))
        );
    }
}
