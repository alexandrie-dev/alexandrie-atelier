//! One local, authenticated connection per shell. The page never receives the
//! socket address, engine key, engine stdin, or the replies to native dialogs.
mod media;
mod plugins;
mod projects;
mod transport;
pub use transport::run;

use crate::{
    approval::{Begun, Broker, Resolution, now_ms},
    bridge,
    chat_secrets::ChatSecrets,
    engine::{Engine, HostEvent, ProcessConfig},
    errors,
    host_config::*,
    questions::QuestionBroker,
    workspace,
};
use hoh_protocol::{ApprovalOutcome, SecretString, framing};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;

type Reply = Result<Value, Value>;

struct Host {
    engine: Arc<Engine>,
    lan: crate::lan::ipc::Lan,
    approvals: Arc<Broker>,
    questions: QuestionBroker,
    chat_secrets: Arc<ChatSecrets>,
    actions: crate::project_actions::ProjectActions,
    previews: crate::html_preview::HtmlPreviews,
    image_snapshots: Arc<crate::image_asset::ImageSnapshots>,
    config_dir: PathBuf,
    data_dir: PathBuf,
    home: PathBuf,
    default_folder: PathBuf,
    config: Mutex<ProcessConfig>,
    notice: Option<&'static str>,
    model_settings: PathBuf,
    status: Mutex<Value>,
    import: Mutex<Option<PathBuf>>,
    dialogs: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
    sequence: AtomicU64,
    out: UnboundedSender<Value>,
}

impl Host {
    fn start(out: UnboundedSender<Value>) -> Result<Arc<Self>, Box<dyn std::error::Error>> {
        let path = |name| -> Result<PathBuf, String> {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or_else(|| format!("Missing absolute {name}"))
        };
        let home = std::env::var_os("HOH_WINDOW_HOME")
            .map(PathBuf::from)
            .unwrap_or(path("HOME")?);
        if !home.is_absolute() || !home.is_dir() {
            return Err("Invalid home".into());
        }
        let data_dir = path("XDG_DATA_HOME")?.join("local.hoh.desktop");
        let config_dir = path("XDG_CONFIG_HOME")?.join("local.hoh.desktop");
        let engine_home = data_dir.join("engine");
        create_private_dir(&engine_home)?;
        crate::memory_setup::recover_from_interrupted_setup(&engine_home);
        create_private_dir(&config_dir)?;
        let default_folder = workspace::usable_default(&home.join("Documents"), &config_dir)?;
        let cwd = workspace::startup_folder(&config_dir, &default_folder)?;
        let key = engine_approval_key()?;
        let approvals = Broker::new(key)?.with_audit_file(data_dir.join("approvals.log"));
        let launch = engine_launch(&engine_home)?;
        let (mut config, notice, model_settings) =
            load_window_config(&launch, &engine_home, &config_dir.join("engine.json"));
        pin_process_config_to_launcher(&mut config, &launch, &engine_home);
        config
            .env
            .push(("HOH_CHAT_HTML_PREVIEW".into(), "1".into()));
        let init = engine_initialize(&cwd, &config, &key);
        let (tx, rx) = mpsc::channel();
        let engine = Engine::start(
            Arc::new(config.clone()),
            init,
            Arc::new(move |event| {
                let _ = tx.send(event);
            }),
        );
        let secret_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .map_or_else(
                || data_dir.join("chat-secrets"),
                |path| path.join("atelier-electron-chat-secrets"),
            );
        let host = Arc::new(Self {
            engine,
            approvals: Arc::new(approvals),
            questions: QuestionBroker::default(),
            actions: Default::default(),
            chat_secrets: Arc::new(ChatSecrets::new(secret_dir)),
            previews: Default::default(),
            image_snapshots: Arc::new(crate::image_asset::ImageSnapshots::new(&data_dir)),
            lan: crate::lan::ipc::Lan::new(&data_dir),
            home,
            config_dir,
            data_dir,
            default_folder,
            config: Mutex::new(config),
            notice,
            model_settings,
            import: Mutex::new(None),
            dialogs: Default::default(),
            sequence: AtomicU64::new(1),
            status: Mutex::new(json!({"state":"starting"})),
            out,
        });
        let weak = Arc::downgrade(&host);
        std::thread::spawn(move || {
            for event in rx {
                let Some(host) = weak.upgrade() else { break };
                host.event(event);
            }
        });
        Ok(host)
    }

    fn emit(&self, name: &str, payload: impl serde::Serialize) {
        let _ = self.out.send(json!({"event": name, "payload": payload}));
    }

    fn dialog(&self, kind: &str, data: Value) -> Result<Value, String> {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.dialogs.lock().unwrap().insert(id, tx);
        let result = self
            .out
            .send(json!({"dialog":id,"kind":kind,"data":data}))
            .ok()
            .and_then(|_| rx.recv_timeout(Duration::from_secs(305)).ok());
        self.dialogs.lock().unwrap().remove(&id);
        result.ok_or_else(|| errors::NOT_RECEIVED.to_owned())
    }
    fn confirm(&self, text: &str) -> Result<bool, String> {
        Ok(self.dialog("confirm", json!(text))? == true)
    }
    fn pick_folder(&self) -> Result<Option<String>, String> {
        Ok(self
            .dialog("folder", Value::Null)?
            .as_str()
            .map(str::to_owned))
    }

    fn resolve(&self, decision: Resolution) {
        match decision {
            Resolution::Preflight { reply, allowed } => {
                let _ = reply.send(allowed);
            }
            Resolution::Engine {
                generation,
                id,
                decision,
            } => {
                let frame = match decision {
                    Ok(value) => framing::success(id, json!(value)),
                    Err(_) => framing::error(id, -32000, "Approval unavailable"),
                };
                let _ = self.engine.respond(generation, frame);
            }
        }
    }

    fn event(&self, event: HostEvent) {
        match event {
            HostEvent::Status(status) => {
                *self.status.lock().unwrap() = status.clone();
                if status["state"] != "ready" {
                    self.questions.clear();
                    self.chat_secrets.close_turns();
                    for (_, res) in self.approvals.cancel_all() {
                        self.resolve(res);
                    }
                }
                self.emit("engine-status", status);
            }
            HostEvent::Notification(frame) => {
                let p = &frame["params"];
                match frame["method"].as_str() {
                    Some("approval.resolved") => {
                        if let Some(id) = p["approvalId"].as_str() {
                            self.approvals.withdraw_chat(id);
                        }
                    }
                    Some("user-question.cancelled") => {
                        if let Some(id) = p["requestId"].as_str() {
                            self.questions.cancel(id);
                        }
                    }
                    Some("session.status") if p["status"] == "idle" => {
                        if let Some(id) = p["sessionId"].as_str() {
                            self.questions.close_session_secrets(id);
                            self.chat_secrets.close_session(id);
                        }
                    }
                    _ => {}
                }
                self.emit("engine-notification", frame);
            }
            HostEvent::Request {
                generation,
                id,
                method,
                params,
            } => {
                if method == "user-question/ask" {
                    if let Ok(q) = self.questions.begin(generation, id.clone(), params) {
                        self.emit("engine-question", q);
                        return;
                    }
                } else {
                    match self.approvals.begin_engine_in_chat(
                        generation,
                        id.clone(),
                        &method,
                        params,
                        now_ms(),
                        Instant::now(),
                    ) {
                        Ok(Begun::Signed(res)) => return self.resolve(res),
                        Ok(Begun::Window(open)) => {
                            if !open.wait_for_user {
                                let _ = self
                                    .out
                                    .send(json!({"expire":open.label,"at":open.view.expires_at}));
                            }
                            return;
                        }
                        Err(_) => {}
                    }
                }
                let _ = self.engine.respond(
                    generation,
                    framing::error(id, -32000, "Request unavailable"),
                );
            }
        }
    }

    fn preflight(&self, method: &str, params: &Value) -> Result<(), String> {
        if self.status.lock().unwrap()["state"] != "ready" {
            return Err(errors::CONNECTING.into());
        }
        let executor = (method == "session/working-directory/set")
            .then(|| session_executor(&self.engine, params))
            .flatten();
        if crate::approval::main_window_confirms(method, params, executor.as_deref()) {
            return self.approvals.confirm_from_main_window(
                method,
                params,
                executor.as_deref(),
                now_ms(),
            );
        }
        let (open, rx) = self.approvals.begin_preflight(method, params, now_ms())?;
        let label = &open.label;
        let result = (|| {
            let view = self.approvals.current(label, now_ms(), Instant::now())?;
            let allowed = self.dialog("approval", json!(&view))? == true;
            let outcome = if allowed {
                ApprovalOutcome::AllowedOnce
            } else {
                ApprovalOutcome::Rejected
            };
            let decision = self.approvals.decide(
                label,
                &view.approval_id,
                outcome,
                now_ms(),
                Instant::now(),
            )?;
            self.resolve(decision.resolution);
            decision.command_result?;
            if rx.try_recv() == Ok(true) {
                Ok(())
            } else {
                Err(errors::REJECTED.into())
            }
        })();
        if let Some(res) = self.approvals.reject(label, now_ms()) {
            self.resolve(res);
        }
        result
    }

    fn request(&self, method: &str, mut params: Value) -> Result<Value, String> {
        match method {
            "app/pending-approvals" => return Ok(json!(self.approvals.pending_chat_approvals())),
            "app/engine-status" => return Ok(self.status.lock().unwrap().clone()),
            "app/restart-engine" => return self.engine.restart().map(|_| Value::Null),
            "app/engine-config-warning" => return Ok(json!(self.notice)),
            "app/reveal-engine-config" if self.notice.is_none() => return Ok(Value::Null),
            "app/reveal-engine-config" | "app/reveal-chat-storage" => {
                let path = if method == "app/reveal-chat-storage" {
                    checked_session_storage(&self.data_dir.join("engine/sessions"))?
                } else {
                    self.config_dir.clone()
                };
                crate::opener::open(path.as_os_str())?;
                return Ok(json!(self.notice));
            }
            "app/model-route/get" | "app/model-route/save" => {
                let mut config = self.config.lock().unwrap();
                if method.ends_with("/get") {
                    return Ok(json!({"model":config.model,"provider":config.provider}));
                }
                let provider = params["provider"].as_str().unwrap_or_default();
                let model = params["model"].as_str().unwrap_or_default().trim();
                let url = params["baseUrl"].as_str().unwrap_or_default().trim();
                if !valid_model_route_address(provider, url)
                    || model.is_empty()
                    || model.len() > 512
                    || model.chars().any(char::is_control)
                {
                    return Err("Invalid model configuration".into());
                }
                let mut next = config.clone();
                next.provider = provider.into();
                next.model = model.into();
                let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
                let settings = serde_json::to_vec_pretty(&json!({"model":model,"baseUrl":url}))
                    .map_err(|e| e.to_string())?;
                persist_model_route_pair(
                    &self.config_dir.join("engine.json"),
                    &self.model_settings,
                    &bytes,
                    &settings,
                )?;
                *config = next;
                self.engine.set_model_route(provider, model);
                self.engine.restart()?;
                return Ok(json!({"model":model,"provider":provider,"restarting":true}));
            }
            _ => {}
        }
        let chosen = if method == "hoh/settings/rules/set" {
            let folder = workspace::resolve_choice(
                params["folder"].as_str().unwrap_or_default(),
                &self.default_folder,
            )?;
            if folder == self.default_folder {
                std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            }
            if !folder.is_dir() {
                return Err("Folder not found".into());
            }
            params["folder"] = json!(folder);
            Some(folder)
        } else {
            None
        };
        let sent = Arc::new(Mutex::new(None));
        let slot = sent.clone();
        let broker = self.approvals.clone();
        let (name, original) = (method.to_owned(), params.clone());
        let arm = Box::new(move |generation, id: &str| {
            broker.arm_in_flight(&name, &original, generation, id, now_ms());
            *slot.lock().unwrap() = Some((generation, id.to_owned()));
        });
        let result = bridge::request_with_approval_armed(
            &self.engine,
            "main",
            method,
            params,
            |p| self.preflight(method, p),
            Some(arm),
        );
        if let Some((generation, id)) = sent.lock().unwrap().take() {
            self.approvals.disarm(generation, &id);
        }
        let reply = result?;
        if let Some(path) = chosen {
            workspace::save(&self.config_dir, &path).map_err(|e| e.to_string())?;
            self.engine.restart_in(&path)?;
        }
        Ok(reply)
    }

    fn channel(&self, id: &Value, message: Value) {
        let _ = self.out.send(json!({"channel":id,"payload":message}));
    }

    fn close_plugin(&self, id: &str) -> Result<(), String> {
        if self.dialog("closePlugin", json!(id))? == true {
            Ok(())
        } else {
            Err("Could not close the plugin.".into())
        }
    }

    fn call(&self, cmd: &str, a: &Value) -> Reply {
        let text = |key: &str| {
            a[key]
                .as_str()
                .ok_or_else(|| json!(format!("Missing {key}")))
        };
        match cmd {
            "engine_request" => {
                let method = text("method")?;
                self.request(method, a["params"].clone()).map_err(|why| {
                    json!(errors::engine_request_error(
                        why,
                        method == "session/prompt"
                    ))
                })
            }
            "approval_history" => Ok(json!(self.approvals.history(200))),
            "approval_decide" => {
                let id = text("approvalId")?;
                let outcome: ApprovalOutcome = serde_json::from_value(a["outcome"].clone())
                    .map_err(|_| json!("Invalid outcome"))?;
                let session = a["sessionId"].as_str();
                let decision = match a["feedback"].as_str() {
                    Some(feedback) if outcome == ApprovalOutcome::Rejected => {
                        self.approvals.decline_in_chat_with_feedback(
                            id,
                            session.ok_or("Missing session")?,
                            feedback,
                            now_ms(),
                            Instant::now(),
                        )
                    }
                    Some(_) => return Err(json!("Invalid feedback")),
                    None => self.approvals.decide_in_chat_for_session(
                        id,
                        session,
                        outcome,
                        now_ms(),
                        Instant::now(),
                    ),
                }?;
                self.resolve(decision.resolution);
                decision.command_result?;
                Ok(Value::Null)
            }
            "pending_engine_questions" => Ok(json!(self.questions.pending())),
            "question_answer" => {
                let id = text("requestId")?;
                let expected = serde_json::from_value(a["expectedGeneration"].clone())
                    .map_err(|_| json!("Invalid generation"))?;
                let (generation, frame) =
                    self.questions
                        .answer_at_generation(id, expected, &a["answer"])?;
                if self.engine.respond(generation, frame).is_err() {
                    self.questions.release_answer(id);
                    return Err(json!(errors::RECONNECTING));
                }
                self.questions.finish_answer(id);
                Ok(Value::Null)
            }
            "store_chat_secret" => {
                let secret: SecretString = serde_json::from_value(a["secret"].clone())
                    .map_err(|_| json!("Invalid secret"))?;
                Ok(json!(self.chat_secrets.store(&secret)?))
            }
            "question_secret_answer" => {
                let secret: Option<SecretString> = serde_json::from_value(a["secret"].clone())
                    .map_err(|_| json!("Invalid secret"))?;
                let id = text("requestId")?;
                let (generation, frame, path) = self.questions.answer_secret(
                    &self.chat_secrets,
                    text("sessionId")?,
                    id,
                    secret.as_ref(),
                )?;
                if self.engine.respond(generation, frame).is_err() {
                    if let Some(path) = path {
                        self.chat_secrets.discard(std::path::Path::new(&path));
                    }
                    self.emit(
                        "engine-notification",
                        json!({"method":"user-question.cancelled","params":{"requestId":id}}),
                    );
                    return Err(json!(errors::RECONNECTING));
                }
                Ok(Value::Null)
            }
            "harness_setup" => {
                let request = serde_json::from_value(a["request"].clone())
                    .map_err(|_| json!("Invalid harness request."))?;
                Ok(json!(crate::harness_setup::setup(
                    &self.data_dir.join("engine"),
                    request,
                )?))
            }
            "pi_setup_read" => Ok(json!(
                crate::pi_setup::read(&crate::pi_setup::agent_dir()?)?
            )),
            "pi_setup_save" => {
                let change = serde_json::from_value(a["change"].clone())
                    .map_err(|_| json!("Invalid Pi settings"))?;
                crate::pi_setup::save(&crate::pi_setup::agent_dir()?, change)?;
                Ok(Value::Null)
            }
            "select_cli_profile" => {
                let Some(path) = self.pick_folder()? else {
                    return Ok(json!(false));
                };
                *self.import.lock().unwrap() = Some(
                    PathBuf::from(path)
                        .canonicalize()
                        .map_err(|e| json!(e.to_string()))?,
                );
                Ok(json!(true))
            }
            "scan_cli_profile" | "import_cli_sessions" => {
                let path = self
                    .import
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or("Choose a profile first")?;
                let dest = checked_session_storage(&self.data_dir.join("engine/sessions"))?;
                if cmd == "scan_cli_profile" {
                    return Ok(json!(crate::session_import::scan(&path, &dest)?));
                }
                let ids: Vec<String> = serde_json::from_value(a["ids"].clone())
                    .map_err(|_| json!("Invalid selection"))?;
                if ids.is_empty()
                    || ids.len() > 500
                    || ids.iter().any(|id| {
                        id.is_empty() || id.len() > 512 || id.chars().any(char::is_control)
                    })
                {
                    return Err(json!("Invalid selection"));
                }
                Ok(json!(crate::session_import::import(&path, &dest, &ids)))
            }
            "read_image_asset"
            | "read_video_asset"
            | "read_remote_image"
            | "preview_html"
            | "preview_document"
            | "open_link"
            | "confirm_external_image" => media::call(self, cmd, a),
            name if name.contains("plugin")
                || name == "confirm_external_ui_replacement"
                || name.starts_with("memory_setup")
                || name == "read_marketplace_cover"
                || name == "layout_external_ui_workspace"
                || name == "reply_external_ui_secretary"
                || name == "update_external_ui_panel" =>
            {
                plugins::call(self, cmd, a)
            }
            name if name.starts_with("lan_") => tokio::runtime::Handle::current()
                .block_on(self.lan.electron_call(name, a, &self.out))
                .map_err(|why| json!(why)),
            _ => projects::call(self, cmd, a),
        }
    }

    fn stop(&self) {
        self.dialogs.lock().unwrap().clear();
        self.questions.clear();
        for (_, res) in self.approvals.cancel_all() {
            self.resolve(res);
        }
        self.lan.shutdown();
        self.actions.close();
        self.engine.stop();
        self.chat_secrets.close();
    }
}
