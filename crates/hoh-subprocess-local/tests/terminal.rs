mod common;
use common::*;
use hoh_error::BoxError;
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
            let (exit, read) = tokio::join!(
                terminal.done.clone(),
                terminal.output.read_to_string(&mut output)
            );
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
            tokio::join!(
                terminal.done.clone(),
                terminal.output.read_to_string(&mut output)
            )
        })
        .await
        .unwrap();
        assert_eq!(exit.unwrap().exit_code, Some(11));
        assert_eq!(read.unwrap(), output.len());
        assert_eq!(
            output,
            format!("{prefix}Привет🚀{prefix}end"),
            "padding {padding}"
        );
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

fn shell_terminal(command: &str) -> SubprocessTerminalSpawnSpec {
    let mut spec = terminal_spec();
    spec.argv = vec!["/bin/sh".into(), "-c".into(), command.into()];
    spec.env = Some([("PATH".into(), "/usr/bin:/bin".into())].into());
    spec.shell_activity = None;
    spec
}

#[tokio::test]
async fn parallel_terminal_workspaces_keep_explicit_environment_separate() {
    let (kernel, _, runtime) = setup();
    let workspace = tempfile::tempdir().unwrap();
    let left_dir = workspace.path().join("left");
    let right_dir = workspace.path().join("right");
    for path in [&left_dir, &right_dir] {
        std::fs::create_dir(path).unwrap();
    }
    let mut left = shell_terminal(
        "printf '%s|%s|%s' \"$PWD\" \"$HOH_TEST_TERMINAL_VALUE\" \"${HOH_TEST_TERMINAL_EXTRA-unset}\"",
    );
    left.cwd = left_dir.to_str().unwrap().into();
    let mut right = left.clone();
    right.cwd = right_dir.to_str().unwrap().into();
    left.env
        .as_mut()
        .unwrap()
        .insert("HOH_TEST_TERMINAL_VALUE".into(), "left value".into());
    left.env
        .as_mut()
        .unwrap()
        .insert("HOH_TEST_TERMINAL_EXTRA".into(), "left-only".into());
    right
        .env
        .as_mut()
        .unwrap()
        .insert("HOH_TEST_TERMINAL_VALUE".into(), "right value".into());
    let seen = tokio::time::timeout(Duration::from_secs(8), async {
        let (left_handle, right_handle) =
            tokio::join!(runtime.spawn_terminal(left), runtime.spawn_terminal(right));
        let (mut left_handle, mut right_handle) = (left_handle?, right_handle?);
        let (left, right) = tokio::join!(
            output_at_exit(&mut left_handle),
            output_at_exit(&mut right_handle)
        );
        Ok::<_, BoxError>((left?, right?))
    })
    .await;
    shutdown(kernel).await;
    let ((left_exit, left_text), (right_exit, right_text)) = seen.unwrap().unwrap();
    assert_eq!(left_exit.exit_code, Some(0));
    assert_eq!(right_exit.exit_code, Some(0));
    assert_eq!(
        left_text,
        format!("{}|left value|left-only", left_dir.display())
    );
    assert_eq!(
        right_text,
        format!("{}|right value|unset", right_dir.display())
    );
}

async fn read_prefix(
    terminal: &mut SubprocessTerminalHandle,
    prefix: &str,
) -> Result<(), BoxError> {
    let mut bytes = vec![0; prefix.len()];
    terminal.output.read_exact(&mut bytes).await?;
    assert_eq!(String::from_utf8_lossy(&bytes), prefix);
    Ok(())
}

async fn output_at_exit(
    terminal: &mut SubprocessTerminalHandle,
) -> Result<(SubprocessOutcome, String), BoxError> {
    let mut output = String::new();
    let (exit, read) = tokio::join!(
        terminal.done.clone(),
        terminal.output.read_to_string(&mut output)
    );
    read?;
    Ok((exit?, output))
}

// T3 Manager.test.ts: writes route to one terminal and resizing its grid does not resize a peer.
#[tokio::test]
async fn sends_distinct_commands_and_resizes_only_the_addressed_terminal() {
    let (kernel, _, runtime) = setup();
    // Disable kernel echo before accepting input. Each line in output must then come from the
    // script, so a shared echo or leaked input cannot satisfy the assertions.
    let spec = shell_terminal(
        "stty -echo && printf 'ready\\n' && IFS= read -r message && printf '%s\\n' \"$message\" && stty size",
    );
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let (left, right) = tokio::join!(
            runtime.spawn_terminal(spec.clone()),
            runtime.spawn_terminal(spec)
        );
        let (mut left, mut right) = (left?, right?);
        assert_ne!(left.pid, right.pid);
        read_prefix(&mut left, "ready\r\n").await?;
        read_prefix(&mut right, "ready\r\n").await?;

        left.resize(131, 43).await?;
        right.write("right λ\\path\n").await?;
        left.write("left привет\n").await?;

        let (left, right) = tokio::join!(output_at_exit(&mut left), output_at_exit(&mut right));
        let ((left_exit, left_output), (right_exit, right_output)) = (left?, right?);
        assert_eq!(left_output, "left привет\r\n43 131\r\n");
        assert_eq!(right_output, "right λ\\path\r\n24 80\r\n");
        assert_eq!(left_exit.exit_code, Some(0));
        assert_eq!(right_exit.exit_code, Some(0));
        Ok::<(), BoxError>(())
    })
    .await;
    shutdown(kernel).await;
    result.unwrap().unwrap();
}

// T3 Manager.test.ts: settling one terminal must leave another running.
#[tokio::test]
async fn closing_a_terminal_releases_only_its_foreground_process() {
    let (kernel, _, runtime) = setup();
    let spec = shell_terminal(
        "stty -echo && printf 'ready\\n' && IFS= read -r message && test -n \"$message\" && printf 'got: %s\\n' \"$message\"",
    );
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let mut closing = runtime.spawn_terminal(spec.clone()).await?;
        let mut keep = runtime.spawn_terminal(spec).await?;
        read_prefix(&mut closing, "ready\r\n").await?;
        read_prefix(&mut keep, "ready\r\n").await?;
        assert!(closing.inspect_foreground().await?.is_some());
        let sibling = keep.inspect_foreground().await?.unwrap();

        closing.terminate().await?;
        let (closed, tail) = output_at_exit(&mut closing).await?;
        assert!(closed.exit_code.is_some() || closed.signal.is_some());
        assert!(
            tail.is_empty(),
            "terminal emitted unexpected output on close: {tail:?}"
        );
        assert_eq!(closing.done.clone().await?, closed);
        assert!(closing.inspect_foreground().await?.is_none());
        assert_eq!(
            keep.inspect_foreground().await?.unwrap().process_group_id,
            sibling.process_group_id,
        );

        keep.write("still active\n").await?;
        let (survivor, output) = output_at_exit(&mut keep).await?;
        assert_eq!(survivor.exit_code, Some(0));
        assert_eq!(output, "got: still active\r\n");
        Ok::<(), BoxError>(())
    })
    .await;
    shutdown(kernel).await;
    result.unwrap().unwrap();
}

// T3 Manager.test.ts: observing a terminal after exit cannot bring a closed process back.
// The low-level API reopens with a new handle and keeps the previous handle's outcome.
#[tokio::test]
async fn reopens_with_empty_output_and_a_fresh_exit_after_a_previous_terminal_finishes() {
    let (kernel, _, runtime) = setup();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let mut first = runtime
            .spawn_terminal(shell_terminal("printf 'first terminal\\n'; exit 21"))
            .await?;
        let (prior, output) = output_at_exit(&mut first).await?;
        assert_eq!(output, "first terminal\r\n");
        assert_eq!(prior.exit_code, Some(21));
        first.terminate().await?;

        let mut reopened = runtime
            .spawn_terminal(shell_terminal("printf 'new terminal\\n'; exit 0"))
            .await?;
        assert_ne!(reopened.pid, first.pid);
        let (fresh, output) = output_at_exit(&mut reopened).await?;
        assert_eq!(output, "new terminal\r\n");
        assert_eq!(fresh.exit_code, Some(0));
        assert_eq!(first.done.clone().await?, prior);
        assert!(first.inspect_foreground().await?.is_none());
        Ok::<(), BoxError>(())
    })
    .await;
    shutdown(kernel).await;
    result.unwrap().unwrap();
}

// T3 Manager.test.ts: a failed shell startup is reported, and subsequent starts keep their
// requested workspace and environment.
#[tokio::test]
async fn retries_after_a_missing_executable_and_preserves_cwd_and_environment() {
    let (kernel, _, runtime) = setup();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace with spaces");
    std::fs::create_dir(&workspace).unwrap();
    let mut spec =
        shell_terminal("printf '%s\\n' \"$PWD\" \"$TERM\" \"$TERM_TEST_LABEL\"; printf done");
    spec.cwd = workspace.to_str().unwrap().to_owned();
    spec.terminal_type = "vt100".into();
    spec.env
        .as_mut()
        .unwrap()
        .insert("TERM_TEST_LABEL".into(), "fixture=λ".into());
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        let mut invalid = spec.clone();
        invalid.argv[0] = workspace.join("missing-shell").to_str().unwrap().into();
        let missing = runtime
            .spawn_terminal(invalid)
            .await
            .err()
            .expect("missing executable must prevent start");
        assert!(missing.to_string().contains("missing-shell"), "{missing}");
        let mut reopened = runtime.spawn_terminal(spec).await?;
        let (exit, output) = output_at_exit(&mut reopened).await?;
        assert_eq!(exit.exit_code, Some(0));
        assert_eq!(
            output,
            format!("{}\r\nvt100\r\nfixture=λ\r\ndone", workspace.display())
        );
        Ok::<(), BoxError>(())
    })
    .await;
    shutdown(kernel).await;
    result.unwrap().unwrap();
}

// T3 Manager.test.ts: a shell's tracked foreground work receives terminal-scoped signals.
#[tokio::test]
async fn sends_signals_to_the_foreground_group_and_preserves_signal_exit_results() {
    let (kernel, _, runtime) = setup();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        for (signal, expected) in [
            (SubprocessTerminalSignal::Sigint, "SIGINT"),
            (SubprocessTerminalSignal::Sigterm, "SIGTERM"),
            (SubprocessTerminalSignal::Sighup, "SIGHUP"),
        ] {
            let mut terminal = runtime
                .spawn_terminal(shell_terminal("printf 'waiting\\n'; exec /bin/sleep 60"))
                .await?;
            read_prefix(&mut terminal, "waiting\r\n").await?;
            let foreground = terminal.inspect_foreground().await?.unwrap();
            assert_eq!(
                terminal.signal_foreground(signal).await?,
                foreground.process_group_id
            );
            let (exit, output) = output_at_exit(&mut terminal).await?;
            assert!(output.is_empty());
            assert_eq!(exit.exit_code, None);
            assert_eq!(exit.signal.as_deref(), Some(expected));
            assert_eq!(terminal.done.clone().await?, exit);
        }
        Ok::<(), BoxError>(())
    })
    .await;
    shutdown(kernel).await;
    result.unwrap().unwrap();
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
