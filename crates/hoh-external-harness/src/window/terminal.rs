use base64::{Engine as _, engine::general_purpose};
use hoh_agent::Agent;
use hoh_error::BoxError;
use hoh_kernel::Context;
use hoh_protocol::{
    SecretString, WindowTerminalExit, WindowTerminalParams, WindowTerminalRequest,
    WindowTerminalResult,
};
use hoh_subprocess::{Subprocess, SubprocessTerminalControl, SubprocessTerminalSpawnSpec};
use hoh_util_workspace_path::identity::DirectoryIdentity;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

const MAX_ACTIVE_TERMINALS: usize = 8;
const OUTPUT_HISTORY_BYTES: usize = 128 * 1024;
const OUTPUT_PAGE_BYTES: usize = 32 * 1024;
const INPUT_BASE64_BYTES: usize = 256 * 1024;

type Address = (String, String);
type Reply = Result<WindowTerminalResult, BoxError>;

pub(super) struct WorkingFolder {
    pub(super) cwd: String,
    pub(super) identity: DirectoryIdentity,
}

pub(super) struct TerminalRegistry {
    calls: mpsc::Sender<Call>,
}

struct Call {
    params: WindowTerminalParams,
    owner: Option<Arc<dyn Agent>>,
    folder: Option<WorkingFolder>,
    reply: oneshot::Sender<Reply>,
}

#[derive(Default)]
struct Output {
    bytes: VecDeque<u8>,
    end: u64,
    exit: Option<WindowTerminalExit>,
}

impl Output {
    fn append(&mut self, data: &[u8]) {
        let discard = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(OUTPUT_HISTORY_BYTES);
        self.bytes.drain(..discard);
        self.bytes.extend(data);
        self.end += data.len() as u64;
    }

    fn read(&self, after: u64) -> Reply {
        if after > self.end {
            return Err("terminal output cursor is past the end".into());
        }
        let start = self.end - self.bytes.len() as u64;
        let from_byte = after.max(start);
        let count = (self.end - from_byte).min(OUTPUT_PAGE_BYTES as u64) as usize;
        let data: Vec<u8> = self
            .bytes
            .iter()
            .skip((from_byte - start) as usize)
            .take(count)
            .copied()
            .collect();
        let next_byte = from_byte + count as u64;
        Ok(WindowTerminalResult::Output {
            output_base64: general_purpose::STANDARD.encode(data).into(),
            from_byte,
            next_byte,
            exit: if next_byte == self.end {
                self.exit.clone()
            } else {
                None
            },
        })
    }
}

struct Terminal {
    cwd: String,
    identity: DirectoryIdentity,
    lease: SecretString,
    owner: Weak<dyn Agent>,
    control: Arc<dyn SubprocessTerminalControl>,
    output: Arc<Mutex<Output>>,
    collector: JoinHandle<()>,
}

impl TerminalRegistry {
    pub(super) fn start(ctx: &Context) -> Result<Self, BoxError> {
        let (calls, mut receive) = mpsc::channel::<Call>(32);
        let runtime = ctx.clone();
        ctx.spawn("interactive terminals", move |cancel| async move {
            let mut active = BTreeMap::<Address, Terminal>::new();
            let mut sweep = tokio::time::interval(Duration::from_secs(2));
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = sweep.tick() => {
                        let detached = active.iter()
                            .filter(|(_, terminal)| terminal.owner.strong_count() == 0)
                            .map(|(address, _)| address.clone())
                            .collect::<Vec<_>>();
                        for address in detached {
                            if let Err(error) = close(&mut active, &address).await {
                                runtime.logger().warn(format_args!("cannot close a detached terminal: {error}"));
                            }
                        }
                    }
                    call = receive.recv() => {
                        let Some(Call { params, owner, folder, reply }) = call else { break };
                        if !reply.is_closed() {
                            let result = call_terminal(&runtime, &mut active, params, owner, folder).await;
                            let _ = reply.send(result);
                        }
                    }
                }
            }
            futures_util::future::join_all(active.into_values().map(|terminal| {
                let logger = runtime.logger();
                async move {
                    if let Err(error) = terminal.control.terminate().await {
                        logger.warn(format_args!("cannot finish terminal shutdown: {error}"));
                        terminal.collector.abort();
                    }
                    let _ = terminal.collector.await;
                }
            }))
            .await;
            Ok(())
        })?;
        Ok(Self { calls })
    }

    pub(super) async fn call(
        &self,
        params: WindowTerminalParams,
        owner: Option<Arc<dyn Agent>>,
        folder: Option<WorkingFolder>,
    ) -> Reply {
        use WindowTerminalRequest as Request;

        match &params.request {
            Request::Open { cols, rows, .. } | Request::Resize { cols, rows, .. } => {
                grid(*cols, *rows)?
            }
            Request::Write { input_base64, .. }
                if input_base64.expose().len() > INPUT_BASE64_BYTES =>
            {
                return Err("terminal input is out of range".into());
            }
            _ => {}
        }
        let (reply, result) = oneshot::channel();
        self.calls
            .try_send(Call {
                params,
                owner,
                folder,
                reply,
            })
            .map_err(|_| "terminal requests are unavailable or busy")?;
        result.await?
    }
}

fn grid(cols: u16, rows: u16) -> Result<(), BoxError> {
    if !(1..=1000).contains(&cols) || !(1..=500).contains(&rows) {
        return Err("terminal grid is out of range".into());
    }
    Ok(())
}

async fn call_terminal(
    ctx: &Context,
    active: &mut BTreeMap<Address, Terminal>,
    params: WindowTerminalParams,
    owner: Option<Arc<dyn Agent>>,
    folder: Option<WorkingFolder>,
) -> Reply {
    use WindowTerminalRequest as Request;

    let address = (params.session_id, params.terminal_id);
    if let Request::Open { cols, rows, .. } = params.request {
        let owner = owner.ok_or("terminal chat is unavailable")?;
        let folder = folder.ok_or("terminal folder is unavailable")?;
        if let Some(known) = active.get(&address) {
            if known.owner.ptr_eq(&Arc::downgrade(&owner))
                && known.identity == folder.identity
                && known.cwd == folder.cwd
            {
                return Ok(known.opened());
            }
            close(active, &address).await?;
        }
        if active.len() >= MAX_ACTIVE_TERMINALS {
            return Err("too many open terminals".into());
        }
        let terminal = Terminal::open(ctx, owner, folder, cols, rows).await?;
        let result = terminal.opened();
        active.insert(address, terminal);
        return Ok(result);
    }
    let lease = match &params.request {
        Request::Read { lease, .. }
        | Request::Write { lease, .. }
        | Request::Resize { lease, .. }
        | Request::Close { lease } => lease,
        Request::Open { .. } => unreachable!(),
    };
    let terminal = match active.get(&address) {
        Some(terminal) if &terminal.lease == lease => terminal,
        None if matches!(params.request, Request::Close { .. }) => {
            return Ok(WindowTerminalResult::Applied);
        }
        _ => return Err("terminal address or lease is unavailable".into()),
    };
    if matches!(params.request, Request::Close { .. }) {
        close(active, &address).await?;
        return Ok(WindowTerminalResult::Applied);
    }
    if !owner
        .as_ref()
        .is_some_and(|agent| terminal.owner.ptr_eq(&Arc::downgrade(agent)))
    {
        return Err("terminal chat is unavailable".into());
    }
    match params.request {
        Request::Read { after, .. } => crate::lock(&terminal.output).read(after),
        Request::Write { input_base64, .. } => {
            let bytes = general_purpose::STANDARD
                .decode(input_base64.expose())
                .map_err(|_| "invalid terminal input encoding")?;
            terminal.control.write_bytes(&bytes).await?;
            Ok(WindowTerminalResult::Applied)
        }
        Request::Resize { cols, rows, .. } => {
            terminal.control.resize(cols.into(), rows.into()).await?;
            Ok(WindowTerminalResult::Applied)
        }
        Request::Open { .. } | Request::Close { .. } => unreachable!(),
    }
}

async fn close(
    active: &mut BTreeMap<Address, Terminal>,
    address: &Address,
) -> Result<(), BoxError> {
    if let Some(terminal) = active.get(address) {
        terminal.control.terminate().await?;
        if let Some(terminal) = active.remove(address) {
            terminal.collector.await?;
        }
    }
    Ok(())
}

impl Terminal {
    async fn open(
        ctx: &Context,
        owner: Arc<dyn Agent>,
        folder: WorkingFolder,
        cols: u16,
        rows: u16,
    ) -> Result<Self, BoxError> {
        let runtime = ctx
            .get::<Subprocess>()
            .ok_or("terminal service is unavailable")?;
        let shell = runtime
            .terminal_environment(None)
            .await?
            .default_shell
            .filter(|path| std::path::Path::new(path).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut token = [0; 24];
        getrandom::fill(&mut token).map_err(|_| "cannot allocate terminal lease")?;
        let lease = general_purpose::URL_SAFE_NO_PAD.encode(token).into();
        let mut process = runtime
            .spawn_bound_terminal(
                SubprocessTerminalSpawnSpec {
                    argv: vec![shell, "-i".into()],
                    cwd: folder.cwd.clone(),
                    env: None,
                    rows: rows.into(),
                    cols: cols.into(),
                    terminal_type: "xterm-256color".into(),
                    shell_activity: None,
                    grace_ms: 500.0,
                    signal: None,
                },
                folder.identity,
            )
            .await?;
        let control = process.lifecycle.clone();
        let output = Arc::new(Mutex::new(Output::default()));
        let capture = output.clone();
        let collector = tokio::spawn(async move {
            let exit = async {
                let mut chunk = [0; 8192];
                loop {
                    let count = process.output.read(&mut chunk).await?;
                    if count == 0 {
                        break;
                    }
                    crate::lock(&capture).append(&chunk[..count]);
                }
                let outcome = process.done.await?;
                Ok::<_, BoxError>(WindowTerminalExit {
                    code: outcome.exit_code,
                    signal: outcome.signal,
                    error: None,
                })
            }
            .await
            .unwrap_or_else(|error| WindowTerminalExit {
                code: None,
                signal: None,
                error: Some(error.to_string()),
            });
            crate::lock(&capture).exit = Some(exit);
        });
        Ok(Self {
            cwd: folder.cwd,
            identity: folder.identity,
            lease,
            owner: Arc::downgrade(&owner),
            control,
            output,
            collector,
        })
    }

    fn opened(&self) -> WindowTerminalResult {
        WindowTerminalResult::Opened {
            cwd: self.cwd.clone(),
            lease: self.lease.clone(),
        }
    }
}
