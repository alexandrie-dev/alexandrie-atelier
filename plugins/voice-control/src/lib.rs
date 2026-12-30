//! Local desktop voice inference. Only the main window captures or plays audio.
//! A single private worker owns model state for the lifetime of the voice session.
use hoh_kernel::{Cfg, Context, Error, Inject, NoConfig, Plugin, Service};
use hoh_protocol::{VoiceControlParams as Request, VoiceControlResult as Response};
use hoh_sdk_jsonrpc_server::HohRpcMethods;
use std::{io, path::PathBuf, process::Stdio, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

#[derive(Inject)]
pub struct Deps {
    methods: Service<HohRpcMethods>,
}
pub struct AuthorPlugin;

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn launch() -> io::Result<Self> {
        let home = std::env::var_os("HOH_WINDOW_HOME")
            .or_else(|| std::env::var_os("HOME"))
            .ok_or(io::ErrorKind::NotFound)?;
        let dir = PathBuf::from(home).join(".local/share/atelier-voice");
        if !dir.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut child = Command::new(dir.join("tera-venv/bin/python"))
            .args(["-I", "-u", "-c", include_str!("worker.py")])
            .current_dir(dir)
            .env("OPENBLAS_NUM_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            input: child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?,
            output: BufReader::new(child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?),
            _child: child,
        })
    }

    async fn exchange(&mut self, request: &Request) -> io::Result<Response> {
        let mut bytes = serde_json::to_vec(request)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        let mut line = String::new();
        self.output.read_line(&mut line).await?;
        Ok(serde_json::from_str(&line)?)
    }
}

async fn process(slot: &mut Option<Worker>, request: Request) -> io::Result<Response> {
    // Drop the worker on cancellation or protocol failure. A later request cannot
    // accidentally consume a response containing audio from an earlier session.
    let mut worker = match request {
        Request::Stop {} => {
            *slot = None;
            return Ok(Response::Stopped {});
        }
        Request::Start {} => {
            *slot = None;
            Worker::launch()?
        }
        _ => slot.take().ok_or(io::ErrorKind::NotConnected)?,
    };
    let response = worker.exchange(&request).await?;
    *slot = Some(worker);
    Ok(response)
}

impl Plugin for AuthorPlugin {
    const NAME: &'static str = "hoh:plugin-voice-control";
    type Config = NoConfig;
    type Deps = Deps;

    async fn apply(ctx: Context, deps: Deps, _: Cfg<NoConfig>) -> Result<(), Error> {
        let worker = Arc::new(Mutex::new(None));
        deps.methods
            .register(&ctx, "hoh/voice/control", move |value| {
                let worker = worker.clone();
                async move {
                    let request = serde_json::from_value(value)?;
                    let response = process(&mut *worker.lock().await, request)
                        .await
                        .unwrap_or(Response::Unavailable {});
                    Ok(serde_json::to_value(response)?)
                }
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn closed_session_cannot_process_audio_or_launch_by_speaking() {
        let mut worker = None;
        for request in [
            Request::Detect { pcm: "AA==".into() },
            Request::Speak {
                text: "test".into(),
            },
        ] {
            assert!(process(&mut worker, request).await.is_err());
        }
        assert_eq!(
            process(&mut worker, Request::Stop {}).await.unwrap(),
            Response::Stopped {}
        );
    }
}
