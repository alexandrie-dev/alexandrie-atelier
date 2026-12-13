use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    thread_id: String,
    name: String,
    command: String,
    project_root: String,
    cwd: String,
    identity: Option<crate::git_workspace::CheckoutIdentity>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionSnapshot {
    id: u64,
    name: String,
    cwd: String,
    status: &'static str,
    output: String,
    truncated: bool,
    exit_code: Option<i32>,
    error: Option<String>,
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        collections::{HashMap, VecDeque},
        fs::File,
        io::{self, PipeReader, Read},
        os::{fd::AsRawFd, unix::process::CommandExt},
        path::Path,
        process::{Child, Command, Stdio},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    const MAX_RUNS: usize = 32;
    const MAX_ACTIVE: usize = 8;
    const MAX_OUTPUT: usize = 128 * 1024;
    const MAX_COMMAND: usize = 8192;

    #[derive(Default)]
    struct RunState {
        output: VecDeque<u8>,
        truncated: bool,
        status: Option<&'static str>,
        exit_code: Option<i32>,
        error: Option<String>,
    }

    struct Run {
        id: u64,
        name: String,
        cwd: String,
        state: Mutex<RunState>,
        stopping: AtomicBool,
    }

    impl Run {
        fn snapshot(&self) -> ActionSnapshot {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let bytes: Vec<_> = state.output.iter().copied().collect();
            ActionSnapshot {
                id: self.id,
                name: self.name.clone(),
                cwd: self.cwd.clone(),
                status: state.status.unwrap_or_else(|| {
                    if self.stopping.load(Ordering::Acquire) {
                        "stopping"
                    } else {
                        "running"
                    }
                }),
                output: String::from_utf8_lossy(&bytes).into_owned(),
                truncated: state.truncated,
                exit_code: state.exit_code,
                error: state.error.clone(),
            }
        }

        fn active(&self) -> bool {
            self.state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .status
                .is_none()
        }

        fn drain(&self, reader: &mut PipeReader) -> io::Result<()> {
            let mut buffer = [0; 8192];
            for _ in 0..32 {
                let read = match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                };
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                let excess = (state.output.len() + read).saturating_sub(MAX_OUTPUT);
                state.truncated |= excess > 0;
                state.output.drain(..excess);
                state.output.extend(&buffer[..read]);
            }
            Ok(())
        }

        fn monitor(&self, mut process: OwnedProcess, mut reader: PipeReader) {
            loop {
                let read = self.drain(&mut reader);
                let stopping = self.stopping.load(Ordering::Acquire);
                if stopping || read.is_err() || crate::engine::process_exited(&mut process.0) {
                    // The unreaped shell still owns its process-group ID. Closing its group also
                    // closes subprocesses that stayed in that group when the shell exited.
                    let exit = process.close();
                    let read = read.and_then(|()| self.drain(&mut reader));
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    match exit.and_then(|exit| read.map(|()| exit)) {
                        Ok(exit) => {
                            state.exit_code = exit.code();
                            state.status = Some(if stopping { "stopped" } else { "exited" });
                        }
                        Err(error) => {
                            state.status = Some("failed");
                            state.error = Some(format!("Could not finish the action: {error}"));
                        }
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    struct OwnedProcess(Child, bool);

    impl OwnedProcess {
        fn close(&mut self) -> io::Result<std::process::ExitStatus> {
            self.1 = true;
            crate::engine::kill_and_wait_status(&mut self.0)
        }
    }

    impl Drop for OwnedProcess {
        fn drop(&mut self) {
            if !self.1 {
                let _ = self.close();
            }
        }
    }

    #[derive(Default)]
    struct Actions {
        closing: bool,
        sequence: u64,
        by_thread: HashMap<String, Arc<Run>>,
    }

    #[derive(Clone, Default)]
    pub(crate) struct ProjectActions {
        runs: Arc<Mutex<Actions>>,
        dialog_open: Arc<AtomicBool>,
    }

    impl ProjectActions {
        fn find(&self, thread_id: &str) -> Option<Arc<Run>> {
            self.runs.lock().ok()?.by_thread.get(thread_id).cloned()
        }

        fn start(&self, request: ActionRequest, directory: File) -> Result<ActionSnapshot, String> {
            let mut runs = self
                .runs
                .lock()
                .map_err(|_| "Project actions are unavailable.")?;
            if runs.closing {
                return Err("Atelier is closing.".into());
            }
            if runs
                .by_thread
                .get(&request.thread_id)
                .is_some_and(|run| run.active())
            {
                return Err("This chat already has a running action.".into());
            }
            if runs.by_thread.values().filter(|run| run.active()).count() >= MAX_ACTIVE {
                return Err("Stop a running project action before starting another.".into());
            }

            let (output, writer) = io::pipe().map_err(|error| error.to_string())?;
            let stderr = writer.try_clone().map_err(|error| error.to_string())?;
            let fd = output.as_raw_fd();
            // The parent owns this pipe and its reader never blocks shutdown or reads.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", &request.command])
                .env("T3CODE_PROJECT_ROOT", &request.project_root)
                .env_remove("T3CODE_WORKTREE_PATH")
                .stdin(Stdio::null())
                .stdout(writer)
                .stderr(stderr)
                .process_group(0);
            if request.cwd != request.project_root {
                command.env("T3CODE_WORKTREE_PATH", &request.cwd);
            }
            let fd = directory.as_raw_fd();
            // The checked descriptor outlives spawn. fchdir is async-signal-safe.
            unsafe {
                command.pre_exec(move || {
                    if libc::fchdir(fd) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let process = OwnedProcess(
                command
                    .spawn()
                    .map_err(|error| format!("Could not start the action: {error}"))?,
                false,
            );
            drop(command);

            runs.sequence += 1;
            let run = Arc::new(Run {
                id: runs.sequence,
                name: request.name,
                cwd: request.cwd,
                state: Mutex::new(RunState::default()),
                stopping: AtomicBool::new(false),
            });
            let watcher = run.clone();
            thread::Builder::new()
                .name("atelier-project-action".into())
                .spawn(move || watcher.monitor(process, output))
                .map_err(|error| format!("Could not follow the action output: {error}"))?;

            runs.by_thread.insert(request.thread_id, run.clone());
            if runs.by_thread.len() > MAX_RUNS
                && let Some(old) = runs
                    .by_thread
                    .iter()
                    .filter(|(_, entry)| entry.id != run.id && !entry.active())
                    .min_by_key(|(_, entry)| entry.id)
                    .map(|(key, _)| key.clone())
            {
                runs.by_thread.remove(&old);
            }
            Ok(run.snapshot())
        }

        pub(crate) fn close(&self) {
            let active: Vec<_> = {
                let Ok(mut runs) = self.runs.lock() else {
                    return;
                };
                runs.closing = true;
                runs.by_thread
                    .values()
                    .filter(|run| run.active())
                    .cloned()
                    .collect()
            };
            for run in &active {
                run.stopping.store(true, Ordering::Release);
            }
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until && active.iter().any(|run| run.active()) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    fn check_request(request: &ActionRequest) -> Result<(), String> {
        if request.thread_id.is_empty() || request.thread_id.len() > 512 {
            return Err("The chat identifier for this action is invalid.".into());
        }
        if request.name.trim().is_empty() || request.name.len() > 512 {
            return Err("Enter a project action name up to 512 bytes.".into());
        }
        if request.command.trim().is_empty()
            || request.command.len() > MAX_COMMAND
            || request.command.contains('\0')
        {
            return Err("Enter a shell command up to 8192 bytes.".into());
        }
        if (request.cwd != request.project_root) != request.identity.is_some() {
            return Err("Use the project's checkout or the chat's verified worktree.".into());
        }
        Ok(())
    }

    fn verify_directory(
        host: &crate::engine::Engine,
        private: &Path,
        request: &ActionRequest,
    ) -> Result<crate::image_asset::ProjectRootIdentity, String> {
        let private = crate::project_files::PrivateDirectory::new(private);
        let (root, identity) = crate::project_files::project_root(host, &request.cwd)?;
        if private.overlaps(&root) {
            return Err(
                "Project actions are unavailable in a folder containing Atelier data.".into(),
            );
        }
        if request.identity.is_some() {
            crate::project_files::project_root(host, &request.project_root)?;
        }
        Ok(identity)
    }

    impl ProjectActions {
        pub(crate) fn run_confirmed(
            &self,
            engine: &crate::engine::Engine,
            private: &Path,
            request: ActionRequest,
            confirm: impl FnOnce(String, String) -> Result<bool, String>,
        ) -> Result<Option<ActionSnapshot>, String> {
            check_request(&request)?;
            if self.dialog_open.swap(true, Ordering::AcqRel) {
                return Err("Finish the open action confirmation first.".into());
            }
            struct DialogSlot<'a>(&'a AtomicBool);
            impl Drop for DialogSlot<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _slot = DialogSlot(&self.dialog_open);
            let expected = verify_directory(engine, private, &request)?;
            if self
                .find(&request.thread_id)
                .is_some_and(|run| run.active())
            {
                return Err("This chat already has a running action.".into());
            }
            let title = format!("Run project action “{}”?", display_text(&request.name));
            let details = format!(
                "Working folder\n{}\n\nCommand (sh)\n{}",
                display_text(&request.cwd),
                display_text(&request.command)
            );
            if !confirm(title, details)? {
                return Ok(None);
            }

            let actual = verify_directory(engine, private, &request)?;
            if actual != expected {
                return Err(
                    "The working folder changed during confirmation. Select it again.".into(),
                );
            }
            let root = Path::new(&request.cwd);
            let directory = crate::project_files::open_project_directory(root, actual)?;
            if let Some(identity) = &request.identity {
                crate::git_workspace::require_checkout_identity(&directory, root, identity)?;
            }
            self.start(request, directory).map(Some)
        }

        pub(crate) fn status(&self, thread_id: &str, stop: Option<u64>) -> Option<ActionSnapshot> {
            let run = self.find(thread_id)?;
            if stop == Some(run.id) && run.active() {
                run.stopping.store(true, Ordering::Release);
            }
            Some(run.snapshot())
        }
    }

    #[cfg(feature = "desktop")]
    pub(super) async fn launch(
        window: tauri::WebviewWindow,
        host: tauri::State<'_, crate::native::Host>,
        request: ActionRequest,
    ) -> Result<Option<ActionSnapshot>, String> {
        use tauri::Manager;

        let actions = window.state::<ProjectActions>().inner().clone();
        let engine = host.engine.clone();
        let private = host.chat_secret_directory().to_owned();
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || {
            actions.run_confirmed(&engine, &private, request, move |title, details| {
                let (send, receive) = std::sync::mpsc::channel();
                app.run_on_main_thread(move || {
                    let reply = window.is_focused().unwrap_or(false)
                        && show_confirmation(&window, &title, &details).unwrap_or(false);
                    let _ = send.send(reply);
                })
                .map_err(|_| "Could not open the action confirmation.".to_owned())?;
                receive
                    .recv()
                    .map_err(|_| "Action confirmation was interrupted.".to_owned())
            })
        })
        .await
        .map_err(|_| "The project action was interrupted.".to_owned())?
    }

    fn display_text(value: &str) -> String {
        let mut shown = String::new();
        for ch in value.chars() {
            if matches!(ch, '\t' | '\n' | '\\' | '\'' | '"') {
                shown.push(ch);
            } else {
                shown.extend(ch.escape_debug());
            }
        }
        shown
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn action(root: &Path, command: &str) -> ActionRequest {
            let path = root.to_str().unwrap().to_owned();
            ActionRequest {
                thread_id: "fixture-chat".into(),
                name: "Fixture action".into(),
                command: command.into(),
                project_root: path.clone(),
                cwd: path,
                identity: None,
            }
        }

        fn wait_for(actions: &ProjectActions, status: &str) -> ActionSnapshot {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let snapshot = actions.find("fixture-chat").unwrap().snapshot();
                if snapshot.status == status {
                    return snapshot;
                }
                assert!(
                    Instant::now() < deadline,
                    "Expected {status}, found {}",
                    snapshot.status
                );
                thread::sleep(Duration::from_millis(20));
            }
        }

        #[test]
        fn confirmed_action_reports_its_cwd_output_and_exit() {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path().canonicalize().unwrap();
            let actions = ProjectActions::default();
            let request = action(
                &root,
                "pwd; printf 'stdout\n'; printf 'stderr\n' >&2; exit 7",
            );
            actions.start(request, File::open(&root).unwrap()).unwrap();
            let completed = wait_for(&actions, "exited");
            assert_eq!(completed.exit_code, Some(7));
            assert_eq!(completed.cwd, root.to_str().unwrap());
            assert_eq!(
                completed.output,
                format!("{}\nstdout\nstderr\n", root.display())
            );
        }

        #[test]
        fn stopping_does_not_leave_the_script_subprocess_running() {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path().canonicalize().unwrap();
            let actions = ProjectActions::default();
            let request = action(&root, "(sleep 1; touch late-marker) & echo ready; wait");
            actions.start(request, File::open(&root).unwrap()).unwrap();
            let run = actions.find("fixture-chat").unwrap();
            let deadline = Instant::now() + Duration::from_millis(750);
            while !run.snapshot().output.contains("ready") {
                assert!(
                    Instant::now() < deadline,
                    "The fixture subprocess did not start."
                );
                thread::sleep(Duration::from_millis(20));
            }
            run.stopping.store(true, Ordering::Release);
            wait_for(&actions, "stopped");
            thread::sleep(Duration::from_secs(1));
            assert!(!root.join("late-marker").exists());
        }
    }

    #[cfg(all(feature = "desktop", target_os = "linux"))]
    fn show_confirmation(
        window: &tauri::WebviewWindow,
        title: &str,
        details: &str,
    ) -> Result<bool, String> {
        use gtk::prelude::*;

        let parent = window
            .gtk_window()
            .map_err(|_| "The application window is unavailable.")?;
        let dialog = gtk::MessageDialog::new(
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            title,
        );
        let text = gtk::TextView::new();
        text.set_editable(false);
        text.set_cursor_visible(false);
        text.set_monospace(true);
        text.set_wrap_mode(gtk::WrapMode::WordChar);
        if let Some(buffer) = text.buffer() {
            buffer.set_text(details);
        }
        let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scroll.set_min_content_width(480);
        scroll.set_min_content_height(145);
        scroll.add(&text);
        dialog.content_area().pack_start(&scroll, true, true, 12);
        scroll.show_all();
        dialog.add_button("Cancel", gtk::ResponseType::Cancel);
        dialog.add_button("Run action", gtk::ResponseType::Accept);
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let accepted = dialog.run() == gtk::ResponseType::Accept;
        dialog.close();
        Ok(accepted)
    }

    #[cfg(all(feature = "desktop", target_os = "macos"))]
    fn show_confirmation(
        _window: &tauri::WebviewWindow,
        title: &str,
        details: &str,
    ) -> Result<bool, String> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn};
        use objc2_foundation::NSString;

        let main = MainThreadMarker::new().ok_or("Could not open the action confirmation.")?;
        let alert = NSAlert::new(main);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(details));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.addButtonWithTitle(&NSString::from_str("Run action"));
        Ok(alert.runModal() == NSAlertSecondButtonReturn)
    }
}

#[cfg(unix)]
pub(crate) use unix::ProjectActions;

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn project_action_run(
    window: tauri::WebviewWindow,
    host: tauri::State<'_, crate::native::Host>,
    request: ActionRequest,
) -> Result<Option<ActionSnapshot>, String> {
    if window.label() != "main" || !window.is_focused().unwrap_or(false) {
        return Err("Run a project action from the active Atelier window.".into());
    }
    #[cfg(unix)]
    return unix::launch(window, host, request).await;
    #[cfg(not(unix))]
    {
        let _ = (host, request);
        Err("Project actions are unavailable on this platform.".into())
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn project_action_status(
    window: tauri::WebviewWindow,
    thread_id: String,
    stop: Option<u64>,
) -> Result<Option<ActionSnapshot>, String> {
    if window.label() != "main" {
        return Err("Project actions are available in the main window only.".into());
    }
    #[cfg(unix)]
    {
        use tauri::Manager;
        Ok(window.state::<ProjectActions>().status(&thread_id, stop))
    }
    #[cfg(not(unix))]
    {
        let _ = (thread_id, stop);
        Ok(None)
    }
}
