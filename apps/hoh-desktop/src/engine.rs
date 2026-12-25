//! Process supervision and replaceable, frame-level transport. No window has raw transport access.
mod history;

use hoh_protocol::{
    framing,
    transport::{FrameReader, FrameWriter, Incoming},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, BufReader},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Marker the window checks to tell "engine has no such method" from other failures.
pub const METHOD_UNAVAILABLE: &str = "method-unavailable";
const MAX_PENDING_REQUESTS: usize = 64;
const MAX_PENDING_TITLE_CANCELLATIONS: usize = MAX_PENDING_REQUESTS;
const TITLE_CANCEL: &str = "hoh/executor/title/cancel";
const MAX_PENDING_STOP_CANCELLATIONS: usize = 8;
const STOP_CANCEL: &str = "session/cancel";
const REQUEST_DEADLINE: Duration = Duration::from_secs(310);
const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(20);
const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// The machine-readable code an engine error names, when it is a plain upper-case word. The engine puts it in front of
/// its text (`CODE: words`, the JSON-RPC error carries nothing else); `data.code` is the fallback. The error's own text
/// never leaves the host.
fn error_code(error: &hoh_protocol::framing::RpcError) -> Option<&str> {
    let plain = |code: &&str| {
        !code.is_empty()
            && code.len() <= 40
            && code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
    };
    error
        .message
        .split_once(": ")
        .map(|(code, _)| code)
        .filter(plain)
        .or_else(|| {
            error
                .data
                .as_ref()
                .and_then(|data| data["code"].as_str())
                .filter(plain)
        })
}

/// Runs on the engine thread as an outgoing request gets its id, before its frame is written.
pub type OnSend = Box<dyn FnOnce(u64, &str) + Send>;
pub type Reply = mpsc::Sender<Result<Value, String>>;
pub type Sink = Arc<dyn Fn(HostEvent) + Send + Sync>;
pub(crate) type ReadyHandler =
    Box<dyn FnMut(Option<(u64, Instant)>, &mut dyn Transport) -> bool + Send>;
pub(crate) type GuardReadiness = Box<dyn FnMut() -> bool + Send>;
#[derive(Clone)]
pub enum HostEvent {
    Notification(Value),
    Status(Value),
    Request {
        generation: u64,
        id: Value,
        method: String,
        params: Value,
    },
}
pub enum Message {
    Request {
        method: String,
        params: Value,
        reply: Reply,
        on_send: Option<OnSend>,
        deadline: Instant,
    },
    Respond {
        generation: u64,
        frame: Value,
    },
    Incoming(u64, Incoming),
    Disconnected(u64),
    Restart,
    Stop,
}
/// Future transports supply frames and lifecycle, without changing bridge/approval code.
pub trait Transport: Send {
    fn send(&mut self, frame: Value) -> Result<(), String>;
    fn exited(&mut self) -> bool;
    fn disconnected(&self) -> bool {
        false
    }
    fn confirm_running(&mut self) -> bool {
        !self.exited() && !self.disconnected()
    }
    fn close(&mut self);
    fn close_confirmed(&mut self) -> bool {
        self.close();
        true
    }
}
pub trait Connector: Send + Sync + 'static {
    fn connect(
        &self,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String>;
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessConfig {
    pub path: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra child environment (e.g. the engine's private data folder).
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Where the engine's stderr goes (tests only; production discards it, it can hold secrets).
    #[serde(default)]
    pub stderr_file: Option<PathBuf>,
    pub cwd: PathBuf,
    pub provider: String,
    pub model: String,
}
impl Connector for ProcessConfig {
    fn connect(
        &self,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        let mut command = Command::new(&self.path);
        command.args(&self.args);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(all(windows, feature = "desktop"))]
        {
            use std::os::windows::process::CommandExt;

            command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        }
        self.connect_process(command, None, generation, inbox)
    }
}

impl ProcessConfig {
    pub(crate) fn connect_process(
        &self,
        mut command: Command,
        guard: Option<GuardReadiness>,
        generation: u64,
        inbox: mpsc::Sender<Message>,
    ) -> Result<Box<dyn Transport>, String> {
        configure_inherited_environment(&mut command, std::env::vars_os());
        command
            .envs(
                self.env
                    .iter()
                    .filter(|(k, _)| !k.starts_with("TELEGRAM_"))
                    .map(|(k, v)| (k, v)),
            )
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(match &self.stderr_file {
                Some(path) => std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map(Stdio::from)
                    .map_err(|_| "Не удалось открыть журнал ошибок Помощника".to_owned())?,
                None => Stdio::null(),
            });
        #[cfg(any(feature = "desktop", feature = "electron"))]
        if let Some((_, home)) = self.env.iter().find(|(key, _)| key == "DSH_HOME") {
            crate::harness_setup::add_to_path(&mut command, std::path::Path::new(home));
        }
        let mut child = command
            .spawn()
            .map_err(|error| spawn_problem(error.kind()))?;
        let stdout = child.stdout.take().ok_or("Нет связи с Помощником")?;
        let stdin = child.stdin.take().ok_or("Нет связи с Помощником")?;
        let (tx, rx) = mpsc::sync_channel::<Value>(
            MAX_PENDING_REQUESTS + MAX_PENDING_TITLE_CANCELLATIONS + MAX_PENDING_STOP_CANCELLATIONS,
        );
        let errors = inbox.clone();
        let disconnected = Arc::new(AtomicBool::new(false));
        let writer_disconnected = disconnected.clone();
        let writer = thread::spawn(move || {
            let mut writer = FrameWriter::new(stdin);
            while let Ok(frame) = rx.recv() {
                if writer.write(&frame).is_err() {
                    break;
                }
            }
            writer_disconnected.store(true, Ordering::Release);
            let _ = errors.send(Message::Disconnected(generation));
        });
        let reader_disconnected = disconnected.clone();
        let reader = thread::spawn(move || {
            let mut reader =
                FrameReader::with_line_limit(BufReader::new(stdout), Some(16 * 1024 * 1024));
            while let Ok(Some(frame)) = reader.read() {
                if inbox.send(Message::Incoming(generation, frame)).is_err() {
                    return;
                }
            }
            reader_disconnected.store(true, Ordering::Release);
            let _ = inbox.send(Message::Disconnected(generation));
        });
        Ok(Box::new(StdioTransport {
            child,
            guard,
            tx: Some(tx),
            threads: vec![reader, writer],
            disconnected,
            closed: None,
        }))
    }
}

fn configure_inherited_environment(
    command: &mut Command,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
) {
    for (name, value) in inherited {
        if name.to_string_lossy().starts_with("TELEGRAM_") {
            command.env_remove(name);
        } else if cfg!(target_os = "linux")
            && (name.to_str().is_none() || value.to_str().is_none())
            && !command.get_envs().any(|(key, _)| key == name)
        {
            // A shell can export the desktop's raw launch path in `_` or `PATH`.
            // Codex uses Rust's UTF-8-only environment iterator when preparing tools.
            if name == "PATH" {
                let paths: Vec<_> = std::env::split_paths(&value)
                    .filter(|path| path.to_str().is_some())
                    .collect();
                if !paths.is_empty()
                    && let Ok(path) = std::env::join_paths(paths)
                {
                    command.env(name, path);
                    continue;
                }
            }
            command.env_remove(name);
        }
    }
}
struct StdioTransport {
    child: Child,
    guard: Option<GuardReadiness>,
    tx: Option<mpsc::SyncSender<Value>>,
    threads: Vec<thread::JoinHandle<()>>,
    disconnected: Arc<AtomicBool>,
    closed: Option<bool>,
}
impl Transport for StdioTransport {
    fn send(&mut self, frame: Value) -> Result<(), String> {
        self.tx
            .as_ref()
            .ok_or("Помощник остановлен")?
            .try_send(frame)
            .map_err(|_| "Связь с Помощником недоступна".into())
    }
    fn exited(&mut self) -> bool {
        process_exited(&mut self.child)
    }
    fn disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Acquire)
    }
    fn confirm_running(&mut self) -> bool {
        self.guard.as_mut().is_none_or(|confirm| confirm())
            && !self.exited()
            && !self.disconnected()
    }
    fn close(&mut self) {
        self.close_confirmed();
    }
    fn close_confirmed(&mut self) -> bool {
        if let Some(confirmed) = self.closed {
            return confirmed;
        }
        self.tx.take();
        let confirmed = if let Some(control) = self.guard.take() {
            drop(control);
            wait_for_exit(&mut self.child, Instant::now() + SHUTDOWN_GRACE)
                .is_ok_and(|status| status.success())
        } else {
            kill_and_wait(&mut self.child).is_ok()
        };
        self.closed = Some(confirmed);
        for handle in self.threads.drain(..) {
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        confirmed
    }
}

fn wait_for_exit(child: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn process_exited(child: &mut Child) -> bool {
    #[cfg(unix)]
    {
        // Observe without reaping: reserve the PID until close kills its process group.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        result < 0 || unsafe { info.si_pid() } != 0
    }
    #[cfg(not(unix))]
    {
        !matches!(child.try_wait(), Ok(None))
    }
}

pub(crate) fn kill_and_wait(child: &mut Child) -> io::Result<()> {
    kill_and_wait_status(child).map(drop)
}

pub(crate) fn kill_and_wait_status(child: &mut Child) -> io::Result<ExitStatus> {
    // The child is not reaped yet, so its process-group id cannot have been reused.
    #[cfg(unix)]
    let group = -(child.id() as libc::pid_t);
    #[cfg(unix)]
    let group_error = if unsafe { libc::kill(group, libc::SIGKILL) } < 0 {
        Some(io::Error::last_os_error()).filter(|error| error.raw_os_error() != Some(libc::ESRCH))
    } else {
        None
    };
    let _ = child.kill();
    let status = wait_for_exit(child, Instant::now() + SHUTDOWN_GRACE)?;
    #[cfg(unix)]
    if let Some(error) = group_error {
        // Darwin can return EPERM when the unreaped child is the only member left.
        // After reaping, use signal 0 to check for group absence without signalling a reused ID.
        #[cfg(target_os = "macos")]
        if error.raw_os_error() == Some(libc::EPERM)
            && unsafe { libc::kill(group, 0) } < 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Ok(status);
        }
        return Err(error);
    }
    Ok(status)
}
impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct Engine {
    tx: mpsc::Sender<Message>,
    stop_tx: mpsc::Sender<Message>,
    initialize: Arc<std::sync::Mutex<Value>>,
    supervisor: std::sync::Mutex<Supervisor>,
}

enum Supervisor {
    Running(thread::JoinHandle<bool>),
    Stopped(bool),
}
impl Engine {
    pub fn start(connector: Arc<dyn Connector>, initialize: Value, sink: Sink) -> Arc<Self> {
        Self::start_with_ready_handler(connector, initialize, sink, None)
    }

    pub(crate) fn start_with_ready_handler(
        connector: Arc<dyn Connector>,
        initialize: Value,
        sink: Sink,
        ready_handler: Option<ReadyHandler>,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let inbox = tx.clone();
        let initialize = Arc::new(std::sync::Mutex::new(initialize));
        let shared = initialize.clone();
        let join = thread::spawn(move || {
            supervise(connector, shared, sink, inbox, rx, stop_rx, ready_handler)
        });
        Arc::new(Self {
            tx,
            stop_tx,
            initialize,
            supervisor: std::sync::Mutex::new(Supervisor::Running(join)),
        })
    }
    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with(method, params, None)
    }
    /// Like `request`; `on_send` learns the generation and JSON-RPC id of this very request.
    pub fn request_with(
        &self,
        method: &str,
        params: Value,
        on_send: Option<OnSend>,
    ) -> Result<Value, String> {
        if method == "session/events" && params.get("fragmentOffset").is_none() {
            let mut on_send = on_send;
            return history::read(params, |page| {
                self.request_frame(method, page, on_send.take())
            });
        }
        self.request_frame(method, params, on_send)
    }

    fn request_frame(
        &self,
        method: &str,
        params: Value,
        on_send: Option<OnSend>,
    ) -> Result<Value, String> {
        let (reply, rx) = mpsc::channel();
        let deadline = Instant::now() + REQUEST_DEADLINE;
        let request = Message::Request {
            method: method.into(),
            params,
            reply,
            on_send,
            deadline,
        };
        let stop = matches!(&request, Message::Request { method, .. } if method == STOP_CANCEL);
        (if stop { &self.stop_tx } else { &self.tx })
            .send(request)
            .map_err(|_| "Помощник остановлен")?;
        rx.recv_timeout(REQUEST_DEADLINE)
            .map_err(|_| crate::errors::NO_ENGINE_REPLY.to_owned())?
    }
    pub fn respond(&self, generation: u64, frame: Value) -> Result<(), String> {
        self.tx
            .send(Message::Respond { generation, frame })
            .map_err(|_| "Помощник остановлен".into())
    }
    /// Starts the engine again; the session folder of the new run is `cwd`. Calls in flight end
    /// with an error and are not repeated.
    pub fn restart_in(&self, cwd: &std::path::Path) -> Result<(), String> {
        self.initialize.lock().unwrap_or_else(|p| p.into_inner())["cwd"] = json!(cwd);
        self.restart()
    }

    /// Change the provider announced to the next normal initialize/restart.
    pub(crate) fn set_model_route(&self, provider: &str, model: &str) {
        let mut initialize = self.initialize.lock().unwrap_or_else(|p| p.into_inner());
        initialize["provider"] = json!(provider);
        initialize["model"] = json!(model);
    }

    pub(crate) fn restart(&self) -> Result<(), String> {
        self.tx
            .send(Message::Restart)
            .map_err(|_| "Помощник остановлен".into())
    }
    pub fn stop(&self) {
        self.stop_confirmed();
    }

    pub(crate) fn stop_confirmed(&self) -> bool {
        let _ = self.tx.send(Message::Stop);
        let mut supervisor = self.supervisor.lock().unwrap_or_else(|p| p.into_inner());
        let confirmed = match std::mem::replace(&mut *supervisor, Supervisor::Stopped(false)) {
            Supervisor::Running(join) => join.join().unwrap_or(false),
            Supervisor::Stopped(confirmed) => confirmed,
        };
        *supervisor = Supervisor::Stopped(confirmed);
        confirmed
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}
struct Pending {
    method: String,
    reply: Reply,
    deadline: Instant,
}
/// Why the engine could not be started, in plain words (no paths: the text reaches the window and stderr).
pub fn spawn_problem(kind: std::io::ErrorKind) -> String {
    match kind {
        std::io::ErrorKind::NotFound => {
            "файл Помощника не найден: программа повреждена или установлена не полностью".to_owned()
        }
        std::io::ErrorKind::PermissionDenied => "нет прав на запуск Помощника".to_owned(),
        _ => "Помощник не запускается".to_owned(),
    }
}
/// How long the engine gets, after `shutdown`, to write what it keeps (the session log is written
/// in batches up to 200 ms behind) and exit; the wait ends as soon as it has exited. Killing it
/// earlier loses the end of the conversation: a restart under load found no session to resume. An
/// engine that ignores `shutdown` is still killed once this has passed.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

pub(crate) fn request_shutdown(
    transport: &mut dyn Transport,
    id: &str,
    cancelled: impl Fn() -> bool,
) {
    let _ = transport.send(framing::request(json!(id), "shutdown", json!({})));
    let deadline = Instant::now() + SHUTDOWN_GRACE;
    while !cancelled() && !transport.exited() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

/// After this many failed starts in a row the window is told the assistant is not starting, with the reason.
pub const START_FAILURES_BEFORE_REPORT: u32 = 4;

pub(crate) fn valid_initialize_result(result: &Value) -> bool {
    hoh_protocol::validate_result("initialize", result).is_ok()
        && result["hoh"]["protocolVersion"] == 1
        && result["hoh"]["approvals"] == "host"
}

fn supervise(
    connector: Arc<dyn Connector>,
    initialize: Arc<std::sync::Mutex<Value>>,
    sink: Sink,
    inbox: mpsc::Sender<Message>,
    rx: mpsc::Receiver<Message>,
    stop_rx: mpsc::Receiver<Message>,
    mut ready_handler: Option<ReadyHandler>,
) -> bool {
    let mut generation = 0;
    let mut next = 0_u64;
    let mut pending = HashMap::<String, Pending>::new();
    let mut stopping = false;
    let mut failures = 0_u32;
    while !stopping {
        generation += 1;
        let mut transport = match connector.connect(generation, inbox.clone()) {
            Ok(t) => t,
            Err(reason) => {
                failures += 1;
                if failures <= START_FAILURES_BEFORE_REPORT || failures.is_multiple_of(20) {
                    eprintln!(
                        "hoh-desktop: the engine did not start (attempt {failures}): {reason}"
                    );
                }
                let status = if failures >= START_FAILURES_BEFORE_REPORT {
                    let specific_reason =
                        [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied]
                            .into_iter()
                            .any(|kind| spawn_problem(kind) == reason);
                    let retry = "Проверьте конфигурацию движка или попробуйте перезапустить его.";
                    let message = if specific_reason {
                        format!("Atelier не удалось запустить движок: {reason}. {retry}")
                    } else {
                        format!("Atelier не удалось запустить движок. {retry}")
                    };
                    json!({"state":"failed","reason":"start","message":message})
                } else {
                    json!({"state":"unavailable","message":"Помощник пока недоступен. Подключаюсь снова…"})
                };
                sink(HostEvent::Status(status));
                if drain_backoff(&rx, &mut failures) {
                    break;
                }
                continue;
            }
        };
        let initialize_id = format!("native-init-{generation}");
        if transport
            .send(framing::request(
                json!(initialize_id),
                "initialize",
                initialize.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            ))
            .is_err()
        {
            failures += 1;
            if failures >= START_FAILURES_BEFORE_REPORT {
                sink(HostEvent::Status(
                    json!({"state":"failed","reason":"initialize","message":"Atelier не удалось запустить движок. Проверьте конфигурацию движка или попробуйте перезапустить его."}),
                ));
            }
            if !transport.close_confirmed() {
                return false;
            }
            if failures < START_FAILURES_BEFORE_REPORT {
                sink(HostEvent::Status(
                    json!({"state":"unavailable","message":"Помощник пока недоступен. Подключаюсь снова…"}),
                ));
            }
            if drain_backoff(&rx, &mut failures) {
                break;
            }
            continue;
        }
        let mut ready = false;
        let mut prompt_memory_scope = false;
        let mut restart_requested = false;
        let mut ready_at = None;
        let started = Instant::now();
        let mut last_activity = started;
        let mut health_probe: Option<(String, Instant)> = None;
        if failures < START_FAILURES_BEFORE_REPORT {
            sink(HostEvent::Status(
                json!({"state":"starting","message":"Подключаю Помощника…"}),
            ));
        }
        loop {
            let event = match stop_rx.try_recv() {
                Ok(message) => Ok(message),
                Err(mpsc::TryRecvError::Disconnected | mpsc::TryRecvError::Empty) => {
                    rx.recv_timeout(Duration::from_millis(50))
                }
            };
            match event {
                Ok(Message::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    request_shutdown(&mut *transport, "native-shutdown", || false);
                    stopping = true;
                    break;
                }
                Ok(Message::Request {
                    method,
                    mut params,
                    reply,
                    on_send,
                    deadline,
                }) => {
                    if Instant::now() >= deadline {
                        let _ = reply.send(Err(crate::errors::ENGINE_DEADLINE.into()));
                        continue;
                    }
                    if !ready {
                        let _ = reply.send(Err(crate::errors::CONNECTING.into()));
                        continue;
                    }
                    let cancellations = pending
                        .values()
                        .filter(|p| p.method == TITLE_CANCEL)
                        .count();
                    let stop_cancellations =
                        pending.values().filter(|p| p.method == STOP_CANCEL).count();
                    let at_capacity = if method == STOP_CANCEL {
                        stop_cancellations >= MAX_PENDING_STOP_CANCELLATIONS
                    } else if method == TITLE_CANCEL {
                        cancellations >= MAX_PENDING_TITLE_CANCELLATIONS
                    } else {
                        pending.len() - cancellations - stop_cancellations >= MAX_PENDING_REQUESTS
                    };
                    if at_capacity {
                        let _ = reply.send(Err("Помощник занят. Повторите запрос позже".into()));
                        continue;
                    }
                    next += 1;
                    let id = format!("native-{generation}-{next}");
                    if let Some(on_send) = on_send {
                        on_send(generation, &id);
                    }
                    if method == "session/prompt"
                        && !prompt_memory_scope
                        && let Some(params) = params.as_object_mut()
                    {
                        // Older engines accept the same handshake but reject unknown prompt fields.
                        params.remove("memoryScope");
                    }
                    if transport
                        .send(framing::request(json!(id), &method, params))
                        .is_err()
                    {
                        let _ = reply.send(Err("Помощник недоступен".into()));
                        break;
                    }
                    pending.insert(
                        format!("s:{id}"),
                        Pending {
                            method,
                            reply,
                            deadline,
                        },
                    );
                }
                Ok(Message::Respond {
                    generation: g,
                    frame,
                }) if g == generation && ready => {
                    if transport.send(frame).is_err() {
                        break;
                    }
                }
                Ok(Message::Incoming(g, incoming)) if g == generation => match incoming {
                    Incoming::Response { id, result, error } => {
                        if id.key() == format!("s:{initialize_id}") && !ready {
                            if error.is_some() || !valid_initialize_result(&result) {
                                break;
                            }
                            prompt_memory_scope = result["hoh"]["promptMemoryScope"] == true;
                            ready = true;
                            failures = 0;
                            last_activity = Instant::now();
                            ready_at = Some(last_activity);
                            sink(HostEvent::Status(
                                json!({"state":"ready","message":"Помощник готов"}),
                            ));
                        } else if health_probe
                            .as_ref()
                            .is_some_and(|(key, _)| id.key() == *key)
                        {
                            last_activity = Instant::now();
                            health_probe = None;
                        } else if let Some(p) = pending.remove(&id.key()) {
                            last_activity = Instant::now();
                            // Error text and arbitrary error data can contain secrets; never expose them.
                            let answer = if let Some(error) = error {
                                // Only the "no such method" code is told apart, so the window can
                                // pick its fallback; error text and data can hold secrets.
                                Err(if error.code == Some(-32601) {
                                    METHOD_UNAVAILABLE.into()
                                } else if error.code
                                    == Some(hoh_protocol::SESSION_FORMAT_UNSUPPORTED_ERROR.into())
                                {
                                    crate::errors::SESSION_FORMAT_UNSUPPORTED.into()
                                } else if error.code
                                    == Some(hoh_protocol::SESSION_DATA_CORRUPT_ERROR.into())
                                {
                                    crate::errors::SESSION_DATA_CORRUPT.into()
                                } else if error.code
                                    == Some(
                                        hoh_protocol::SESSION_COMPRESSION_UNSUPPORTED_ERROR.into(),
                                    )
                                {
                                    crate::errors::SESSION_COMPRESSION_UNSUPPORTED.into()
                                } else if error.code
                                    == Some(hoh_protocol::SESSION_TEMPORARY_ERROR.into())
                                {
                                    crate::errors::SESSION_TEMPORARY.into()
                                } else if error.code == Some(-32021) {
                                    crate::errors::FOLDER_CHANGED.into()
                                } else if p.method == "session/wait"
                                    && error.code
                                        == Some(hoh_protocol::SESSION_NOT_DURABLE_ERROR.into())
                                {
                                    crate::errors::session_durability_error(error.data.as_ref())
                                } else if error_code(&error) == Some("TRUST_REVOKE_BUSY") {
                                    crate::errors::TRUST_REVOKE_BUSY.into()
                                } else if p.method == "session/delete"
                                    && error_code(&error) == Some("CHAT_DELETE_BUSY")
                                {
                                    crate::errors::CHAT_DELETE_BUSY.into()
                                } else if error.code
                                    == Some(
                                        hoh_protocol::SESSION_WRITE_LEASE_UNAVAILABLE_ERROR.into(),
                                    )
                                    || error_code(&error) == Some("SESSION_WRITE_LEASE_UNAVAILABLE")
                                {
                                    crate::errors::SESSION_WRITE_LEASE_UNAVAILABLE.into()
                                } else if p.method == "hoh/executor/title/generate"
                                    && error_code(&error) == Some("CHAT_TITLE_ROUTE_UNAVAILABLE")
                                {
                                    crate::errors::CHAT_TITLE_ROUTE_UNAVAILABLE.into()
                                } else if error_code(&error) == Some("EXECUTOR_FOLDER_FIXED") {
                                    // A closed list of codes may pass on (no text): the window explains this one.
                                    crate::errors::FOLDER_FIXED.into()
                                } else {
                                    crate::errors::REFUSED.into()
                                })
                            } else {
                                hoh_protocol::validate_result(&p.method, &result)
                                    .map(|()| result)
                                    .map_err(|_| "Не удалось прочитать ответ Помощника".into())
                            };
                            let _ = p.reply.send(answer);
                        }
                    }
                    Incoming::Notification { method, params } if ready => {
                        let frame = json!({"method":method,"params":params});
                        if let Ok(typed) =
                            serde_json::from_value::<hoh_protocol::Notification>(frame)
                            && let Ok(frame) = serde_json::to_value(typed)
                        {
                            last_activity = Instant::now();
                            sink(HostEvent::Notification(frame));
                        }
                    }
                    Incoming::Request { id, method, params } if ready => {
                        last_activity = Instant::now();
                        sink(HostEvent::Request {
                            generation,
                            id: serde_json::to_value(id).expect("RPC id"),
                            method,
                            params,
                        });
                    }
                    _ => {}
                },
                Ok(Message::Disconnected(g)) if g == generation => break,
                Ok(Message::Restart) => {
                    // Let the engine flush what it keeps (settings) before it is replaced.
                    request_shutdown(&mut *transport, "native-restart", || false);
                    restart_requested = true;
                    break;
                }
                _ => {}
            }
            if transport.exited() || (!ready && started.elapsed() > Duration::from_secs(10)) {
                break;
            }
            if let Some(handler) = &mut ready_handler
                && handler(ready_at.map(|at| (generation, at)), &mut *transport)
            {
                ready_handler = None;
            }
            pending.retain(|_, p| {
                if Instant::now() < p.deadline {
                    return true;
                }
                let _ = p.reply.send(Err(crate::errors::ENGINE_DEADLINE.into()));
                false
            });
            if let Some((_, sent_at)) = &health_probe {
                if last_activity > *sent_at {
                    health_probe = None;
                } else if sent_at.elapsed() >= HEALTH_CHECK_TIMEOUT {
                    sink(HostEvent::Status(json!({
                        "state":"restarting",
                        "reason":"health-timeout",
                        "elapsedMs": HEALTH_CHECK_TIMEOUT.as_millis(),
                        "message":"Помощник не ответил на проверку связи. Переподключаюсь; запросы не будут повторены."
                    })));
                    request_shutdown(&mut *transport, "native-health-recovery", || false);
                    restart_requested = true;
                    break;
                }
            } else if ready && last_activity.elapsed() >= HEALTH_CHECK_INTERVAL {
                next += 1;
                let id = format!("native-health-{generation}-{next}");
                // A reply from the real engine proves transport health even if an older engine
                // does not support this read. Ordinary responses and events also prove liveness.
                let probe = framing::request(
                    json!(id),
                    "hoh/executor/access/get",
                    json!({"executor":"codex"}),
                );
                if transport.send(probe).is_err() {
                    break;
                }
                health_probe = Some((format!("s:{id}"), Instant::now()));
            }
        }
        if let Some(handler) = &mut ready_handler
            && handler(None, &mut *transport)
        {
            ready_handler = None;
        }
        // Do not replay requests after a crash: their effects may already have happened.
        for (_, p) in pending.drain() {
            let _ = p
                .reply
                .send(Err(crate::errors::CONNECTION_INTERRUPTED.into()));
        }
        if !transport.close_confirmed() {
            sink(HostEvent::Status(
                json!({"state":"failed","reason":"stop","message":"Не удалось остановить Помощника."}),
            ));
            return false;
        }
        if restart_requested {
            failures = 0;
        } else if !stopping && !ready {
            failures += 1;
            if failures >= START_FAILURES_BEFORE_REPORT {
                sink(HostEvent::Status(
                    json!({"state":"failed","reason":"initialize","message":"Движок Atelier несколько раз завершился до инициализации. Попробуйте перезапустить его."}),
                ));
            }
        }
        if stopping {
            sink(HostEvent::Status(
                json!({"state":"stopped","message":"Помощник остановлен"}),
            ));
        } else if failures < START_FAILURES_BEFORE_REPORT || ready {
            sink(HostEvent::Status(
                json!({"state":"restarting","message":"Связь с Помощником прервалась. Подключаюсь снова…"}),
            ));
        }
        if !stopping {
            stopping = drain_backoff(&rx, &mut failures);
        }
    }
    true
}
fn drain_backoff(rx: &mpsc::Receiver<Message>, failures: &mut u32) -> bool {
    let until = Instant::now() + Duration::from_millis(500);
    while let Some(wait) = until.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(wait) {
            Ok(Message::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return true,
            Ok(Message::Restart) => {
                *failures = 0;
                return false;
            }
            Ok(Message::Request { reply, .. }) => {
                let _ = reply.send(Err(crate::errors::RECONNECTING.into()));
            }
            _ => {}
        }
    }
    false
}

#[cfg(all(test, unix))]
mod process_shutdown_tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn confirms_shutdown_after_the_engine_exits_on_its_own() {
        let mut child = Command::new("/usr/bin/true")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id(),
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            },
            0
        );
        kill_and_wait(&mut child).unwrap();
    }
}

#[cfg(all(test, unix))]
mod telegram_environment_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn engine_drops_non_utf8_launcher_environment_and_keeps_valid_path_entries() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let legacy_dir = OsStr::from_bytes(b"/tmp/\xc7\xe0\xe3\xf0\xf3\xe7\xea\xe8");
        let launcher = PathBuf::from(legacy_dir).join("hoh-desktop");
        let valid_path = PathBuf::from("/tmp/Загрузки/Codex");
        let path = std::env::join_paths([PathBuf::from(legacy_dir), valid_path.clone()]).unwrap();
        let invalid_name = OsStr::from_bytes(b"HOH_PATH_\xff");
        let mut command = Command::new(&launcher);

        configure_inherited_environment(
            &mut command,
            [
                ("_".into(), launcher.clone().into_os_string()),
                (invalid_name.into(), "example".into()),
                ("PATH".into(), path),
                ("HOME".into(), "/tmp/Загрузки".into()),
            ],
        );

        let edits: HashMap<_, _> = command.get_envs().collect();
        assert_eq!(edits.get(OsStr::new("_")), Some(&None));
        assert_eq!(edits.get(invalid_name), Some(&None));
        assert_eq!(
            edits.get(OsStr::new("PATH")),
            Some(&Some(valid_path.as_os_str()))
        );
        assert!(!edits.contains_key(OsStr::new("HOME")));
        assert_eq!(command.get_program(), launcher.as_os_str());
    }

    #[test]
    fn repeated_early_exit_keeps_terminal_failure_visible() {
        let directory =
            std::env::temp_dir().join(format!("hoh-engine-early-exit-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let config = ProcessConfig {
            path: "/bin/sh".into(),
            args: vec!["-c".into(), "exit 0".into()],
            env: Vec::new(),
            stderr_file: None,
            cwd: directory.clone(),
            provider: "mock".into(),
            model: "mock".into(),
        };
        let (sender, receiver) = mpsc::channel();
        let engine = Engine::start(
            Arc::new(config),
            json!({}),
            Arc::new(move |event| {
                let _ = sender.send(event);
            }),
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut failure_seen = false;
        while Instant::now() < deadline {
            if let Ok(HostEvent::Status(status)) = receiver.recv_timeout(Duration::from_millis(100))
                && status["state"] == "failed"
                && status["reason"] == "initialize"
            {
                failure_seen = true;
                break;
            }
        }
        assert!(
            failure_seen,
            "repeated early exits should report a terminal failure"
        );
        engine.restart().unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut startup_seen = false;
        while Instant::now() < deadline {
            if let Ok(HostEvent::Status(status)) = receiver.recv_timeout(Duration::from_millis(100))
                && status["state"] == "starting"
            {
                startup_seen = true;
                break;
            }
        }
        engine.stop();
        std::fs::remove_dir_all(directory).unwrap();
        assert!(
            startup_seen,
            "a manual restart should start a fresh attempt"
        );
    }

    #[test]
    fn engine_process_does_not_receive_telegram_environment() {
        let directory = std::env::temp_dir().join(format!("hoh-engine-env-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let output = directory.join("env");
        let config = ProcessConfig {
            path: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "env > \"$1\"".into(),
                "sh".into(),
                output.display().to_string(),
            ],
            env: vec![
                ("TELEGRAM_U4_EXPLICIT".into(), "fixture".into()),
                ("HOH_U4_ALLOWED".into(), "yes".into()),
            ],
            stderr_file: None,
            cwd: directory.clone(),
            provider: "mock".into(),
            model: "mock".into(),
        };
        let (sender, _receiver) = mpsc::channel();
        let mut process = config.connect(0, sender).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !process.exited() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        process.close();
        let environment = std::fs::read_to_string(output).unwrap();
        assert!(environment.lines().any(|line| line == "HOH_U4_ALLOWED=yes"));
        assert!(
            !environment
                .lines()
                .any(|line| line.starts_with("TELEGRAM_"))
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
