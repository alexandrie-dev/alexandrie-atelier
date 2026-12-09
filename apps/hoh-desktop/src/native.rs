//! Tauri command adapters. Security decisions live in Rust, never in the page.
use crate::{
    approval::{ApprovalView, Begun, Broker, OpenApproval, Resolution, now_ms},
    bridge,
    chat_secrets::ChatSecrets,
    engine::{Connector, Engine, HostEvent, ProcessConfig},
    questions::QuestionBroker,
    workspace,
};
use hoh_protocol::{ApprovalOutcome, SecretString};
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(serde::Serialize, serde::Deserialize)]
struct ModelRouteUndo {
    profile: String,
    route: Option<Vec<u8>>,
    model: Option<Vec<u8>>,
}

pub(super) fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    #[cfg(windows)]
    {
        let staged = temporary.into_temp_path();
        crate::platform::windows::move_write_through(&staged, path, true)
    }
    #[cfg(not(windows))]
    {
        temporary.persist(path)?;
        std::fs::File::open(parent)?.sync_all()
    }
}

#[cfg(not(windows))]
fn remove_atomic(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {
            std::fs::File::open(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?.sync_all()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn remove_atomic(path: &std::path::Path) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    if !parent.try_exists()? {
        return Ok(());
    }
    // Remove the durable name before cleaning up its temporary replacement.
    let removed = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    match crate::platform::windows::move_write_through(path, &removed, true) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn restore_file(path: &std::path::Path, previous: Option<&[u8]>) -> std::io::Result<()> {
    match previous {
        Some(bytes) => write_atomic(path, bytes),
        None => remove_atomic(path),
    }
}

fn lock_model_route(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let path = path.with_extension("route.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(not(windows))]
    let lock = {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?
    };
    #[cfg(windows)]
    let lock = crate::platform::windows::open_regular_file(&mut options, &path)?;
    lock.try_lock().map_err(std::io::Error::other)?;
    Ok(lock)
}

fn recover_model_route_pair(
    route_path: &std::path::Path,
    model_path: &std::path::Path,
) -> std::io::Result<bool> {
    let marker = route_path.with_extension("route-undo.json");
    let Some(bytes) = read_optional_file(&marker)? else {
        return Ok(false);
    };
    let undo: ModelRouteUndo = serde_json::from_slice(&bytes)?;
    if !matches!(undo.profile.as_str(), "window" | "window-external") {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let profiles = model_path
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let saved_model = profiles.join(undo.profile).join("model-settings.json");
    restore_file(&saved_model, undo.model.as_deref())?;
    restore_file(route_path, undo.route.as_deref())?;
    restore_file(&marker, None)?;
    Ok(true)
}

fn persist_model_route_pair(
    route_path: &std::path::Path,
    model_path: &std::path::Path,
    route_bytes: &[u8],
    model_bytes: &[u8],
) -> Result<(), String> {
    persist_model_route_pair_with(
        route_path,
        model_path,
        route_bytes,
        model_bytes,
        write_atomic,
    )
}

fn persist_model_route_pair_with(
    route_path: &std::path::Path,
    model_path: &std::path::Path,
    route_bytes: &[u8],
    model_bytes: &[u8],
    write_route: impl FnOnce(&std::path::Path, &[u8]) -> std::io::Result<()>,
) -> Result<(), String> {
    let _guard =
        lock_model_route(route_path).map_err(|_| "Could not lock model connection settings.")?;
    recover_model_route_pair(route_path, model_path)
        .map_err(|_| "Could not finish recovering the previous connection.")?;
    let profile = model_path
        .parent()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| matches!(*name, "window" | "window-external"))
        .ok_or("This app profile cannot save model connections.")?;
    let undo = ModelRouteUndo {
        profile: profile.to_owned(),
        route: read_optional_file(route_path)
            .map_err(|_| "Could not read the previous model route.")?,
        model: read_optional_file(model_path)
            .map_err(|_| "Could not read the previous model connection.")?,
    };
    let marker = route_path.with_extension("route-undo.json");
    let saved =
        serde_json::to_vec(&undo).map_err(|_| "Could not stage model connection settings.")?;
    write_atomic(&marker, &saved).map_err(|_| "Could not stage model connection settings.")?;
    if write_atomic(model_path, model_bytes)
        .and_then(|()| write_route(route_path, route_bytes))
        .is_err()
    {
        return Err(if recover_model_route_pair(route_path, model_path).is_ok() {
            "Could not save model connection. The previous model configuration was restored."
        } else {
            "Could not save model connection. Restart Atelier to recover the previous configuration."
        }.into());
    }
    restore_file(&marker, None).map_err(|_| {
        "Could not confirm the change. Restart Atelier to check model connection settings.".into()
    })
}

fn read_optional_file(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

use tauri::{Emitter, Manager, ipc::Channel};

type EngineNotifications = Arc<Mutex<Option<Channel<Value>>>>;
#[cfg(target_os = "linux")]
use webkit2gtk::{URIRequestExt, WebViewExt};

/// Where the session's folder comes from and is remembered.
#[derive(Clone)]
struct Workspace {
    default: PathBuf,
    config_dir: PathBuf,
}

pub struct Host {
    pub engine: Arc<Engine>,
    pub approvals: Arc<Broker>,
    pub questions: Arc<QuestionBroker>,
    chat_secrets: Arc<ChatSecrets>,
    #[cfg(target_os = "linux")]
    image_snapshots: Arc<crate::image_asset::ImageSnapshots>,
    workspace: Workspace,
    session_storage: PathBuf,
    cli_import_source: Mutex<Option<PathBuf>>,
    engine_config: Mutex<ProcessConfig>,
    model_settings_path: PathBuf,
    config_notice: Option<&'static str>,
    ready: Arc<AtomicBool>,
    notifications: EngineNotifications,
    engine_status: Arc<Mutex<Value>>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Host {
    pub(crate) fn chat_secret_directory(&self) -> &std::path::Path {
        self.chat_secrets.directory()
    }
}

/// How the native host starts the engine. The real `hoh` needs a window profile and its own
/// data folder; the replay stub (tests only) takes no arguments.
#[derive(Debug, PartialEq, Eq)]
struct EngineLaunch {
    path: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Provider and model announced in `initialize`; the real engine registers its OpenAI-compatible
    /// provider under this id and takes the model name from its settings afterwards.
    provider: &'static str,
    model: &'static str,
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn macos_engine_path(
    inherited: &OsStr,
    home: &std::path::Path,
    nvm_dir: Option<&std::path::Path>,
) -> Result<OsString, std::env::JoinPathsError> {
    let default_nvm = home.join(".nvm");
    let nvm_dir = nvm_dir
        .filter(|path| path.is_absolute())
        .unwrap_or(&default_nvm);
    let node = hoh_util_workspace_path::nvm::bin(nvm_dir, [0; 3], |_| true);
    std::env::join_paths(
        std::env::split_paths(inherited)
            .filter(|dir| dir.is_absolute())
            .chain(node)
            .chain([
                home.join(".local/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/usr/sbin"),
                PathBuf::from("/sbin"),
            ]),
    )
}

fn default_engine_profile() -> &'static str {
    if cfg!(any(target_os = "macos", windows)) {
        "window-external"
    } else {
        "window"
    }
}

fn select_engine_launch(
    test_engine: Option<OsString>,
    configured_engine: Option<OsString>,
    configured_profile: Option<&OsStr>,
    engine_home: &std::path::Path,
) -> Result<EngineLaunch, String> {
    let is_test = test_engine.is_some();
    let value = test_engine
        .or(configured_engine)
        .ok_or_else(|| "Движок HoH не найден. Переустановите приложение".to_owned())?;
    if value.is_empty() {
        return Err("Путь к Помощнику пуст. Переустановите приложение".into());
    }
    if is_test {
        return Ok(EngineLaunch {
            path: PathBuf::from(value),
            args: Vec::new(),
            env: Vec::new(),
            provider: "mock",
            model: "mock",
        });
    }
    let profile = match configured_profile {
        None => default_engine_profile(),
        Some(value) => match value.to_str() {
            Some("window") => "window",
            Some("window-external") => "window-external",
            _ => return Err("HOH_WINDOW_PROFILE принимает window или window-external".into()),
        },
    };
    Ok(EngineLaunch {
        path: PathBuf::from(value),
        args: vec!["--profile".into(), profile.into()],
        env: vec![(
            "DSH_HOME".into(),
            engine_home
                .to_str()
                .ok_or("Папка данных должна быть в UTF-8")?
                .to_owned(),
        )],
        provider: "openai-compatible",
        model: "local",
    })
}

/// The engine's data folder (DSH_HOME) must be owner-only: the engine refuses to store the model
/// key in a folder others can read, so the launcher creates it.
#[cfg(not(windows))]
fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

fn bundled_engine_path(executable: &std::path::Path) -> PathBuf {
    executable.with_file_name(format!("hoh{}", std::env::consts::EXE_SUFFIX))
}

fn engine_launch(engine_home: &std::path::Path) -> Result<EngineLaunch, String> {
    let configured = std::env::var_os("HOH_ENGINE_PATH")
        .or_else(|| {
            let sibling = bundled_engine_path(&std::env::current_exe().ok()?);
            sibling.is_file().then(|| sibling.into_os_string())
        })
        .or_else(|| option_env!("HOH_ENGINE_PATH").map(OsString::from));
    select_engine_launch(
        std::env::var_os("HOH_TEST_ENGINE"),
        configured,
        std::env::var_os("HOH_WINDOW_PROFILE").as_deref(),
        engine_home,
    )
}

const CONFIG_READ_WARNING: &str = "Atelier could not read engine.json. The file was preserved and the default settings are active.";
const CONFIG_FORMAT_WARNING: &str = "Atelier could not parse engine.json. The file was preserved and the default settings are active.";

fn default_process_config(launch: &EngineLaunch, engine_home: &std::path::Path) -> ProcessConfig {
    ProcessConfig {
        path: launch.path.clone(),
        args: Vec::new(),
        env: Vec::new(),
        stderr_file: None,
        cwd: engine_home.to_path_buf(),
        provider: launch.provider.into(),
        model: launch.model.into(),
    }
}

/// Load user settings without allowing a damaged local file to prevent the window from opening.
/// The returned notice contains only a fixed explanation, never data from the file or OS error.
fn load_process_config(
    path: &std::path::Path,
    defaults: ProcessConfig,
) -> (ProcessConfig, Option<&'static str>) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (defaults, None);
        }
        Err(_) => return (defaults, Some(CONFIG_READ_WARNING)),
    };
    match serde_json::from_slice::<ProcessConfig>(&bytes) {
        Ok(config) => (config, None),
        Err(_) => (defaults, Some(CONFIG_FORMAT_WARNING)),
    }
}

fn pin_process_config_to_launcher(
    config: &mut ProcessConfig,
    launch: &EngineLaunch,
    engine_home: &std::path::Path,
) {
    config.path = launch.path.clone();
    config.args = launch.args.clone();
    config.env = launch.env.clone();
    if launch.provider == "mock"
        || !matches!(
            config.provider.as_str(),
            "openai-compatible" | "deepseek-official"
        )
        || config.model.trim().is_empty()
        || config.model.len() > 512
        || config.model.chars().any(char::is_control)
    {
        config.provider = launch.provider.into();
        config.model = launch.model.into();
    }
    config.cwd = engine_home.to_path_buf();
    config.stderr_file = None;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn staged_engine_config(
    executable: PathBuf,
    home: &std::path::Path,
) -> Result<ProcessConfig, String> {
    let launch = select_engine_launch(
        None,
        Some(executable.into_os_string()),
        std::env::var_os("HOH_WINDOW_PROFILE").as_deref(),
        home,
    )?;
    Ok(ProcessConfig {
        path: launch.path,
        args: launch.args,
        env: launch.env,
        stderr_file: None,
        cwd: home.to_path_buf(),
        provider: launch.provider.into(),
        model: launch.model.into(),
    })
}

pub(crate) fn engine_approval_key() -> std::io::Result<[u8; 32]> {
    let mut key = [0_u8; 32];
    getrandom::fill(&mut key).map_err(std::io::Error::other)?;
    Ok(key)
}

pub(crate) fn engine_initialize(
    cwd: &std::path::Path,
    config: &ProcessConfig,
    key: &[u8; 32],
) -> Value {
    json!({
        "cwd": cwd,
        "provider": config.provider,
        "model": config.model,
        "capabilities": {"approvals": "host", "userQuestions": true},
        "hoh": {"protocolVersion": 1, "approvalKey": hoh_protocol::approval::hex(key)}
    })
}

#[tauri::command]
pub fn environment_platform(window: tauri::WebviewWindow) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("Сведения о платформе доступны главному окну".into());
    }
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        arch => arch,
    };
    Ok(json!({ "os": os, "arch": arch }))
}

/// The window icon in several sizes (`_NET_WM_ICON`): the task bar and the window switcher pick the one that fits.
#[cfg(target_os = "linux")]
fn set_window_icons(window: &tauri::WebviewWindow) {
    use gtk::gdk_pixbuf::PixbufLoader;
    use gtk::prelude::*;
    const ICONS: [&[u8]; 6] = [
        include_bytes!("../icons/32x32.png"),
        include_bytes!("../icons/48x48.png"),
        include_bytes!("../icons/64x64.png"),
        include_bytes!("../icons/128x128.png"),
        include_bytes!("../icons/256x256.png"),
        include_bytes!("../icons/512x512.png"),
    ];
    let pixbufs: Vec<_> = ICONS
        .iter()
        .filter_map(|bytes| {
            let loader = PixbufLoader::new();
            loader.write(bytes).ok()?;
            loader.close().ok()?;
            loader.pixbuf()
        })
        .collect();
    if let Ok(gtk_window) = window.gtk_window() {
        gtk_window.set_icon_list(&pixbufs);
    }
}

pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace("native:setup:start");
    #[cfg(target_os = "linux")]
    if let Some(window) = app.get_webview_window("main") {
        set_window_icons(&window);
    }
    let legacy = legacy_shell_requested(std::env::var_os("HOH_WINDOW_SHELL").as_deref());
    #[cfg(target_os = "linux")]
    if !legacy && let Some(window) = app.get_webview_window("main") {
        crate::project_folder_drop::install(&window)?;
    }
    if legacy && let Some(window) = app.get_webview_window("main") {
        let page = window.url()?.join("legacy.html")?;
        window.navigate(page)?;
    }
    // The T3 client answers the engine's permission requests in its conversation; the previous
    // shell keeps the separate approval window.
    let in_chat = !legacy;
    #[cfg(unix)]
    app.manage(crate::project_actions::ProjectActions::default());
    #[cfg(windows)]
    let data_dir = app.path().app_local_data_dir()?;
    #[cfg(not(windows))]
    let data_dir = app.path().app_data_dir()?;
    let key = engine_approval_key()?;
    let approvals = Broker::new(key)?;
    #[cfg(not(windows))]
    let approvals = approvals.with_audit_file(data_dir.join("approvals.log"));
    let approvals = Arc::new(approvals);
    let questions = Arc::new(QuestionBroker::default());
    let ready = Arc::new(AtomicBool::new(false));
    let engine_home = data_dir.join("engine");
    #[cfg(windows)]
    {
        crate::platform::windows::create_app_data_directory(&data_dir)?;
        crate::platform::windows::create_app_data_directory(&engine_home)?;
    }
    #[cfg(not(windows))]
    create_private_dir(&engine_home)?;
    crate::memory_setup::recover_from_interrupted_setup(&engine_home);
    let secret_directory = app.path().runtime_dir().map_or_else(
        |_| data_dir.join("chat-secrets"),
        |runtime| runtime.join(format!("{}-chat-secrets", app.config().identifier)),
    );
    let chat_secrets = Arc::new(ChatSecrets::new(secret_directory));
    let launch = engine_launch(&engine_home)?;
    let config_dir = app.path().app_config_dir()?;
    // Without XDG user dirs (a fresh account, a container) there is no Documents entry: use ~/Documents.
    let documents = match app.path().document_dir() {
        Ok(path) => path,
        Err(_) => app.path().home_dir()?.join("Documents"),
    };
    #[cfg(target_os = "macos")]
    let (default_folder, session_folder) =
        workspace::startup_folders_on_macos(&config_dir, &documents, &app.path().home_dir()?)?;
    #[cfg(not(target_os = "macos"))]
    let default_folder = workspace::usable_default(&documents, &config_dir)?;
    // The sandbox of the session is rooted in this folder: the one chosen on the first run, else
    // the app's own folder in Documents. Never the home folder.
    #[cfg(not(target_os = "macos"))]
    let session_folder = workspace::startup_folder(&config_dir, &default_folder)?;
    let path = config_dir.join("engine.json");
    let profile_name = launch
        .args
        .windows(2)
        .find(|pair| pair[0] == "--profile")
        .map_or("window", |pair| pair[1].as_str());
    let model_settings_path = engine_home
        .join("profiles")
        .join(profile_name)
        .join("model-settings.json");
    let defaults = default_process_config(&launch, &engine_home);
    let recovery = lock_model_route(&path)
        .and_then(|_guard| recover_model_route_pair(&path, &model_settings_path));
    let (mut config, config_notice) = match recovery {
        Ok(recovered) => {
            let (config, notice) = load_process_config(&path, defaults);
            let notice = notice.or(recovered.then_some(
                "Atelier restored the previous model connection after setup was interrupted.",
            ));
            (config, notice)
        }
        Err(_) => (
            defaults,
            Some(
                "Atelier could not recover the previous model connection. The saved files were preserved and default engine settings are active.",
            ),
        ),
    };
    // Pin the executable and its arguments to the trusted launcher before starting the engine.
    pin_process_config_to_launcher(&mut config, &launch, &engine_home);
    #[cfg(target_os = "macos")]
    if launch.provider != "mock" {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let home = app.path().home_dir()?;
        let nvm_dir = std::env::var_os("NVM_DIR").map(PathBuf::from);
        let path = macos_engine_path(&inherited, &home, nvm_dir.as_deref())?;
        if let Ok(path) = path.into_string() {
            config.env.push(("PATH".into(), path));
        }
    }
    if cfg!(any(target_os = "linux", target_os = "macos")) && in_chat {
        config
            .env
            .push(("HOH_CHAT_HTML_PREVIEW".into(), "1".into()));
    }
    // The engine process lives in its private folder; only the session is rooted in the work folder.
    let handle = app.handle().clone();
    let event_approvals = approvals.clone();
    let event_questions = questions.clone();
    let event_ready = ready.clone();
    let notifications = EngineNotifications::default();
    let event_notifications = notifications.clone();
    let engine_status = Arc::new(Mutex::new(json!({"state": "starting"})));
    let event_engine_status = engine_status.clone();
    let init = engine_initialize(&session_folder, &config, &key);
    let saved_engine_config = config.clone();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (connector, ready_handler): (Arc<dyn Connector>, _) =
        if let Some(installation) = handle.try_state::<crate::auto_update::Installation>() {
            let connector = installation.engine_connector(config)?;
            (connector, installation.engine_ready_handler())
        } else {
            (Arc::new(config), None)
        };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let (connector, ready_handler): (Arc<dyn Connector>, _) = (Arc::new(config), None);
    let engine = Engine::start_with_ready_handler(
        connector,
        init,
        Arc::new(move |event| {
            if let HostEvent::Status(status) = &event {
                *event_engine_status
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = status.clone();
            }
            handle_event(
                &handle,
                &event_approvals,
                &event_questions,
                &event_ready,
                in_chat,
                &event_notifications,
                event,
            )
        }),
        ready_handler,
    );
    app.manage(Host {
        engine,
        approvals,
        questions,
        chat_secrets: chat_secrets.clone(),
        #[cfg(target_os = "linux")]
        image_snapshots: Arc::new(crate::image_asset::ImageSnapshots::new(&data_dir)),
        workspace: Workspace {
            default: default_folder,
            config_dir,
        },
        session_storage: engine_home.join("sessions"),
        cli_import_source: Mutex::new(None),
        engine_config: Mutex::new(saved_engine_config),
        model_settings_path,
        config_notice,
        ready,
        notifications,
        engine_status,
    });
    #[cfg(not(windows))]
    if in_chat {
        let secrets = Arc::downgrade(&chat_secrets);
        thread::spawn(move || {
            while let Some(store) = secrets.upgrade() {
                store.clean_expired();
                drop(store);
                thread::sleep(Duration::from_secs(60));
            }
        });
    }
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace("native:setup:complete");
    Ok(())
}

/// What the page gets of an engine notification. The text of an `approval.pending` request
/// (`humanText`, `reason`, `details`) goes through as the engine wrote it: a mask over the engine's
/// own text could hide a nested command from the person who is asked. The mask stays in the shell's
/// own settings text (`approval::begin_preflight`) and in the journal.
fn window_frame(frame: Value) -> Value {
    frame
}

fn handle_event(
    handle: &tauri::AppHandle,
    approvals: &Arc<Broker>,
    questions: &Arc<QuestionBroker>,
    ready: &Arc<AtomicBool>,
    in_chat: bool,
    notifications: &EngineNotifications,
    event: HostEvent,
) {
    match event {
        HostEvent::Notification(frame) => {
            if frame["method"] == "approval.resolved"
                && let Some(id) = frame["params"]["approvalId"].as_str()
            {
                approvals.withdraw_chat(id);
            }
            if frame["method"] == "user-question.cancelled"
                && let Some(id) = frame["params"]["requestId"].as_str()
            {
                questions.cancel(id);
            }
            if frame["method"] == "session.status"
                && frame["params"]["status"] == "idle"
                && let Some(id) = frame["params"]["sessionId"].as_str()
            {
                questions.close_session_secrets(id);
                if let Some(host) = handle.try_state::<Host>() {
                    host.chat_secrets.close_session(id);
                }
            }
            let frame = window_frame(frame);
            let channel = notifications
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(channel) = channel {
                let _ = channel.send(frame);
            } else {
                let _ = handle.emit_to("main", "engine-notification", frame);
            }
        }
        HostEvent::Status(status) => {
            let is_ready = status["state"] == "ready";
            #[cfg(all(feature = "probe", target_os = "linux"))]
            crate::probe::trace(if is_ready {
                "engine:status:ready"
            } else {
                "engine:status:not-ready"
            });
            ready.store(is_ready, Ordering::Release);
            if !is_ready {
                questions.clear();
                if let Some(host) = handle.try_state::<Host>() {
                    host.chat_secrets.close_turns();
                }
            }
            for (label, resolution) in cancel_for_status(approvals, is_ready) {
                dispatch_resolution(handle, resolution);
                destroy_window(handle, &label);
            }
            if let Some(window) = handle.get_webview_window("main") {
                let name = &handle.package_info().name;
                let title = if is_ready {
                    name.clone()
                } else {
                    format!(
                        "{name} — {}",
                        status["message"].as_str().unwrap_or("Подключаю Помощника…")
                    )
                };
                let _ = window.set_title(&title);
            }
            let _ = handle.emit_to("main", "engine-status", status);
        }
        HostEvent::Request {
            generation,
            id,
            method,
            params,
        } if method == "user-question/ask" => {
            match questions.begin(generation, id.clone(), params) {
                Ok(question)
                    if !in_chat
                        && question
                            .request
                            .questions
                            .iter()
                            .any(crate::questions::is_secret) =>
                {
                    questions.cancel(&question.request.request_id);
                    respond_error(
                        handle,
                        generation,
                        id,
                        "Private credential requests require the main chat interface.",
                    );
                }
                Ok(question) => {
                    let _ = handle.emit_to("main", "engine-question", question);
                }
                Err(_) => respond_error(handle, generation, id, "Вопрос недоступен"),
            }
        }
        HostEvent::Request {
            generation,
            id,
            method,
            params,
        } => {
            let now = now_ms();
            let begun = if in_chat {
                approvals.begin_engine_in_chat(
                    generation,
                    id.clone(),
                    &method,
                    params,
                    now,
                    Instant::now(),
                )
            } else {
                approvals.begin_engine_or_grant(generation, id.clone(), &method, params, now)
            };
            match begun {
                Ok(Begun::Window(open)) if in_chat => {
                    schedule_expiry(handle, approvals, open.label, open.view.expires_at);
                }
                Ok(Begun::Window(open)) => schedule_window(handle, approvals, open),
                // Confirmed by the person a moment ago in the settings window: no second window.
                Ok(Begun::Signed(resolution)) => dispatch_resolution(handle, resolution),
                Err(_) => respond_error(handle, generation, id, "Подтверждение недоступно"),
            }
        }
    }
}

fn schedule_window(handle: &tauri::AppHandle, approvals: &Arc<Broker>, open: OpenApproval) {
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace(format!("approval:{}:schedule", open.label));
    let app = handle.clone();
    let failure_app = handle.clone();
    let broker = approvals.clone();
    let failure_broker = approvals.clone();
    let failure_label = open.label.clone();
    let run_label = failure_label.clone();
    if handle
        .run_on_main_thread(move || {
            #[cfg(all(feature = "probe", target_os = "linux"))]
            crate::probe::trace(format!("approval:{run_label}:main-thread:start"));
            if let Err(_error) = open_window(&app, &broker, open) {
                #[cfg(all(feature = "probe", target_os = "linux"))]
                crate::probe::trace(format!("approval:{run_label}:create:error:{_error}"));
                if let Some(resolution) = broker.reject(&run_label, now_ms()) {
                    dispatch_resolution(&app, resolution);
                }
            }
        })
        .is_err()
        && let Some(resolution) = failure_broker.reject(&failure_label, now_ms())
    {
        #[cfg(all(feature = "probe", target_os = "linux"))]
        crate::probe::trace(format!("approval:{failure_label}:schedule:error"));
        dispatch_resolution(&failure_app, resolution);
    }
}

fn open_window(
    handle: &tauri::AppHandle,
    approvals: &Arc<Broker>,
    open: OpenApproval,
) -> tauri::Result<()> {
    let parent = handle
        .get_webview_window("main")
        .ok_or_else(|| tauri::Error::WindowNotFound)?;
    let label = open.label.clone();
    let builder = tauri::WebviewWindowBuilder::new(
        handle,
        &label,
        tauri::WebviewUrl::App("approval.html".into()),
    )
    .title(format!("{} — Confirmation", handle.package_info().name))
    .center()
    .inner_size(640.0, 620.0)
    .min_inner_size(520.0, 520.0)
    .resizable(true)
    .focused(true)
    // The protection window stays above the main window while a decision is waiting for the person.
    .always_on_top(true)
    .parent(&parent)?
    .on_navigation(|url| {
        let allowed = approval_navigation_allowed(url);
        #[cfg(all(feature = "probe", target_os = "linux"))]
        trace_navigation("approval", url, allowed);
        allowed
    })
    .on_new_window(|_, _| deny_new_window());
    #[cfg(all(feature = "probe", target_os = "linux"))]
    let builder = builder
        .on_page_load(move |window, payload| {
            crate::probe::trace(format!(
                "approval:{}:page-load:{:?}",
                window.label(),
                payload.event()
            ));
            if is_approval_probe()
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
            {
                let _ = window.eval(
                    r#"(() => {
                        const ready = () => {
                            const page = document.querySelector('[data-screen="approval"][data-phase="pending"]');
                            const reject = document.querySelector('button.ap-safe');
                            if (page && reject) {
                                setTimeout(() => { document.title = 'HOH_APPROVAL_READY'; }, 100);
                            } else {
                                setTimeout(ready, 25);
                            }
                        };
                        ready();
                    })();"#,
                );
            }
        })
        .on_document_title_changed(|window, title| {
            crate::probe::trace(format!("approval:{}:title:changed", window.label()));
            if is_approval_probe() && title == "HOH_APPROVAL_READY" {
                crate::probe::trace(format!("approval:{}:auto-close", window.label()));
                crate::probe::mark_approval_window_closed();
                let _ = window.close();
            }
        });
    let window = builder.build()?;
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace(format!("approval:{label}:created"));

    let close_app = handle.clone();
    let close_broker = approvals.clone();
    let close_label = label.clone();
    window.on_window_event(move |event| {
        #[cfg(all(feature = "probe", target_os = "linux"))]
        if matches!(
            event,
            tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
        ) {
            crate::probe::trace(format!(
                "approval:{close_label}:window-event:{}",
                if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                    "CloseRequested"
                } else {
                    "Destroyed"
                }
            ));
        }
        if let Some(resolution) =
            approval_window_resolution(&close_broker, &close_label, event, now_ms())
        {
            dispatch_resolution(&close_app, resolution);
        }
    });

    schedule_expiry(handle, approvals, label, open.view.expires_at);
    Ok(())
}

/// The request not answered in time is cancelled with a valid signature just before its deadline.
fn schedule_expiry(
    handle: &tauri::AppHandle,
    approvals: &Arc<Broker>,
    label: String,
    expires_at: u64,
) {
    let expiry_app = handle.clone();
    let expiry_broker = approvals.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(
            expires_at
                .saturating_sub(now_ms())
                .saturating_sub(crate::approval::EXPIRY_MARGIN_MS)
                .min(300_000),
        ));
        if let Some(resolution) = expire_approval(&expiry_broker, &label, now_ms()) {
            dispatch_resolution(&expiry_app, resolution);
            destroy_window(&expiry_app, &label);
        }
    });
}

fn trusted_app_origin(url: &tauri::Url) -> bool {
    let trusted = url.scheme() == "tauri" && url.host_str() == Some("localhost");
    #[cfg(any(windows, target_os = "android"))]
    let trusted = trusted || (url.scheme() == "http" && url.host_str() == Some("tauri.localhost"));
    url.port().is_none() && trusted
}

#[cfg(target_os = "linux")]
#[tauri::command]
pub fn copy_file_path(webview: tauri::Webview, path: String) -> Result<(), String> {
    use gtk::{gdk, glib::translate::ToGlibPtr, prelude::*};

    if webview.label() != "main" || !webview.url().is_ok_and(|url| trusted_app_origin(&url)) {
        return Err("Copying a file path is available only in the main HoH window.".into());
    }
    if path.is_empty() || path.contains('\0') {
        return Err("Invalid file path.".into());
    }

    // This synchronous command runs on the GTK thread.
    let window = webview
        .window()
        .gtk_window()
        .map_err(|_| "Could not open the clipboard.".to_owned())?;
    let clipboard = window.clipboard(&gdk::SELECTION_CLIPBOARD);
    let is_x11 = window.display().type_().name() == "GdkX11Display";
    let target_names: &[&str] = if is_x11 {
        &[
            "UTF8_STRING",
            "COMPOUND_TEXT",
            "TEXT",
            "STRING",
            "text/plain;charset=utf-8",
            "text/plain",
        ]
    } else {
        &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
    };
    let mut targets: Vec<_> = target_names
        .iter()
        .map(|target| gtk::TargetEntry::new(target, gtk::TargetFlags::empty(), 0))
        .collect();
    if is_x11 && let (false, Some(charset)) = gtk::glib::charset() {
        targets.insert(
            targets.len() - 1,
            gtk::TargetEntry::new(
                &format!("text/plain;charset={charset}"),
                gtk::TargetFlags::empty(),
                0,
            ),
        );
    }
    if !window.is_active() {
        return Err("Focus the HoH window and try copying the file path again.".into());
    }
    if !clipboard.set_with_data(&targets, move |_, selection, _| {
        if is_x11 {
            selection.set_text(&path);
        } else {
            selection.set(&selection.target(), 8, path.as_bytes());
        }
    }) {
        return Err("Could not write to the clipboard.".into());
    }
    if is_x11 {
        // SAFETY: The clipboard is live on the GTK thread, and GTK accepts null for all targets.
        unsafe {
            gtk::ffi::gtk_clipboard_set_can_store(clipboard.to_glib_none().0, std::ptr::null(), 0);
        }
    }
    Ok(())
}

/// The chat composer captures audio in the trusted application view. Preview documents
/// have their own origin and a sandboxed frame. Camera and screen permissions use defaults.
pub fn webview_permission(
    webview: tauri::Webview,
    kind: tauri::webview::PermissionKind,
) -> tauri::webview::PermissionResponse {
    use tauri::webview::{PermissionKind, PermissionResponse};
    match kind {
        PermissionKind::Microphone
            if webview.label() == "main"
                && webview.url().is_ok_and(|url| trusted_app_origin(&url)) =>
        {
            PermissionResponse::Allow
        }
        PermissionKind::Microphone => PermissionResponse::Deny,
        _ => PermissionResponse::Default,
    }
}

pub fn approval_navigation_allowed(url: &tauri::Url) -> bool {
    trusted_app_origin(url) && url.path() == "/approval.html"
}

/// What the main window may load: the T3 client and nothing else of the app (review 222000, CEO
/// 22.11 22:40). `legacy_shell`: the previous shell was asked for (HOH_WINDOW_SHELL=legacy), only
/// then `/legacy.html`. `is_app_file`: the app has this file (`/approval.html`).
pub fn main_navigation_allowed(
    url: &tauri::Url,
    legacy_shell: bool,
    is_app_file: impl Fn(&str) -> bool,
) -> bool {
    if !trusted_app_origin(url) {
        return false;
    }
    match url.path() {
        // Tauri canonicalizes `WebviewUrl::App("index.html")` to its bare
        // application origin before invoking navigation hooks.
        "" | "/" | "/index.html" => true,
        "/legacy.html" => legacy_shell,
        #[cfg(all(feature = "probe", target_os = "linux"))]
        "/probe.html" => true,
        // A page of the T3 client's own router (/settings/general, /<env>/<thread>) when the window
        // reloads there. Tauri (`manager::get_asset`) decodes `%XX`, then serves the first file of
        // `{p}`, `{p}.html`, `{p}/index.html`, and only then index.html: the route is allowed only
        // when none of the three is a file, so `/approval` never opens approval.html.
        path => {
            is_app_route(path)
                && [
                    path.to_owned(),
                    format!("{path}.html"),
                    format!("{path}/index.html"),
                ]
                .iter()
                .all(|file| !is_app_file(file))
        }
    }
}

/// A route path of the window's router, not a file of the app: `/a/b-c/$d`, no dots, no empty
/// segments, no `%` (Tauri would decode it; no route of T3 needs it, so nothing is left to decode).
fn is_app_route(path: &str) -> bool {
    path.len() <= 512
        && path.strip_prefix('/').is_some_and(|rest| {
            !rest.is_empty()
                && rest.split('/').all(|segment| {
                    !segment.is_empty()
                        && segment
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'$'))
                })
        })
}

/// The window opens the T3 client (dist/index.html); `HOH_WINDOW_SHELL=legacy` opens the previous shell
/// (dist/legacy.html) instead, until that shell is removed.
pub fn legacy_shell_requested(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "legacy")
}

pub fn main_security_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let legacy = legacy_shell_requested(std::env::var_os("HOH_WINDOW_SHELL").as_deref());
    let builder =
        tauri::plugin::Builder::new("main-security").on_navigation(move |webview, url| {
            let allowed = webview.label() != "main" || {
                // The files built into the app, as Tauri looks them up (key `/approval.html`).
                let assets = webview.app_handle().asset_resolver();
                crate::html_preview::navigation_allowed(url)
                    || main_navigation_allowed(url, legacy, |file| {
                        assets.iter().any(|(key, _)| key == file)
                    })
            };
            #[cfg(all(feature = "probe", target_os = "linux"))]
            if webview.label() == "main" {
                trace_navigation("main", url, allowed);
            }
            allowed
        });
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let builder = builder.on_page_load(|webview, payload| {
        if webview.label() != "main" {
            return;
        }
        if matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            && let Some(installation) = webview.try_state::<crate::auto_update::Installation>()
        {
            installation.ui_loading();
        }
        #[cfg(all(feature = "probe", target_os = "linux"))]
        crate::probe::trace(format!(
            "main:page-load:{:?}:{}",
            payload.event(),
            payload.url().path()
        ));
    });
    #[cfg(all(feature = "probe", target_os = "linux"))]
    let builder = builder.on_window_ready(|window| {
        if window.label() == "main" {
            crate::probe::trace("main:window-ready");
        }
    });
    #[cfg(target_os = "linux")]
    let builder = builder.on_webview_ready(|webview| {
        if webview.label() == "main" {
            let dir = webview.app_handle().path().app_data_dir().ok();
            let previews = webview
                .state::<crate::html_preview::HtmlPreviews>()
                .inner()
                .clone();
            let paste = webview
                .state::<crate::clipboard_image::ImagePasteGesture>()
                .inner()
                .clone();
            let _ = webview.with_webview(move |platform| {
                paste.install(&platform.inner());
                crate::html_preview::install(&platform.inner(), previews);
                install_zoom(&platform.inner(), dir);
                // No second page ever opens in the window; a link the person clicked goes to the system browser.
                platform.inner().connect_create(|_, action| {
                    let url = action.request().and_then(|request| request.uri());
                    if let Some(link) = url
                        .and_then(|url| crate::opener::clicked_link(&url, action.is_user_gesture()))
                    {
                        let _ = crate::opener::open(&link);
                    }
                    None
                });
            });
        }
    });
    builder.build()
}

/// Ctrl+`+`/`=`, Ctrl+`-`, Ctrl+0 and Ctrl+wheel zoom the page as in desktop T3 (`zoom.rs`); the level is
/// restored at start and saved on every change.
#[cfg(target_os = "linux")]
fn install_zoom(view: &webkit2gtk::WebView, dir: Option<PathBuf>) {
    use gtk::gdk::{self, keys::constants as key};
    use gtk::glib::Propagation;
    use gtk::prelude::*;
    use std::{cell::Cell, rc::Rc};
    let level = Rc::new(Cell::new(dir.as_deref().map_or(0.0, crate::zoom::load)));
    view.set_zoom_level(crate::zoom::factor(level.get()));
    let apply = {
        let (view, level) = (view.clone(), level.clone());
        move |direction: crate::zoom::Zoom| {
            level.set(crate::zoom::next_level(level.get(), direction));
            view.set_zoom_level(crate::zoom::factor(level.get()));
            if let Some(dir) = &dir {
                crate::zoom::save(dir, level.get());
            }
        }
    };
    let on_key = apply.clone();
    view.connect_key_press_event(move |_, event| {
        if !event.state().contains(gdk::ModifierType::CONTROL_MASK) {
            return Propagation::Proceed;
        }
        let pressed = event.keyval();
        let direction = if pressed == key::plus || pressed == key::equal || pressed == key::KP_Add {
            crate::zoom::Zoom::In
        } else if pressed == key::minus || pressed == key::KP_Subtract || pressed == key::underscore
        {
            crate::zoom::Zoom::Out
        } else if pressed == key::_0 || pressed == key::KP_0 {
            crate::zoom::Zoom::Reset
        } else {
            return Propagation::Proceed;
        };
        on_key(direction);
        Propagation::Stop
    });
    view.connect_scroll_event(move |_, event| {
        if !event.state().contains(gdk::ModifierType::CONTROL_MASK) {
            return Propagation::Proceed;
        }
        let direction = match event.direction() {
            gdk::ScrollDirection::Up => crate::zoom::Zoom::In,
            gdk::ScrollDirection::Down => crate::zoom::Zoom::Out,
            gdk::ScrollDirection::Smooth => {
                let dy = event.delta().1;
                if dy < 0.0 {
                    crate::zoom::Zoom::In
                } else if dy > 0.0 {
                    crate::zoom::Zoom::Out
                } else {
                    return Propagation::Stop;
                }
            }
            _ => return Propagation::Proceed,
        };
        apply(direction);
        Propagation::Stop
    });
}

#[cfg(all(feature = "probe", target_os = "linux"))]
fn trace_navigation(kind: &str, url: &tauri::Url, allowed: bool) {
    crate::probe::trace(format!(
        "{kind}:navigation:{}:{}://{}{}",
        if allowed { "allowed" } else { "denied" },
        url.scheme(),
        url.host_str().unwrap_or(""),
        url.path()
    ));
}

pub fn deny_new_window<R: tauri::Runtime>() -> tauri::webview::NewWindowResponse<R> {
    tauri::webview::NewWindowResponse::Deny
}

fn approval_window_resolution(
    approvals: &Broker,
    label: &str,
    event: &tauri::WindowEvent,
    now: u64,
) -> Option<Resolution> {
    if matches!(
        event,
        tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
    ) {
        approvals.reject(label, now)
    } else {
        None
    }
}

fn cancel_for_status(approvals: &Broker, is_ready: bool) -> Vec<(String, Resolution)> {
    if is_ready {
        Vec::new()
    } else {
        approvals.cancel_all()
    }
}

fn expire_approval(approvals: &Broker, label: &str, now: u64) -> Option<Resolution> {
    approvals.expire(label, now)
}

#[cfg(all(feature = "probe", target_os = "linux"))]
fn is_approval_probe() -> bool {
    crate::probe::approval_requested()
}

fn dispatch_resolution(handle: &tauri::AppHandle, resolution: Resolution) {
    match resolution {
        Resolution::Preflight { reply, allowed } => {
            let _ = reply.send(allowed);
        }
        Resolution::Engine {
            generation,
            id,
            decision,
        } => {
            if let Some(state) = handle.try_state::<Host>() {
                let frame = match decision {
                    Ok(decision) => hoh_protocol::framing::success(
                        id,
                        serde_json::to_value(decision).expect("approval decision serializes"),
                    ),
                    Err(_) => {
                        hoh_protocol::framing::error(id, -32000, "Native approval unavailable")
                    }
                };
                let _ = state.engine.respond(generation, frame);
            }
        }
    }
}

fn respond_error(handle: &tauri::AppHandle, generation: u64, id: Value, message: &str) {
    if let Some(state) = handle.try_state::<Host>() {
        let _ = state.engine.respond(
            generation,
            hoh_protocol::framing::error(id, -32000, message),
        );
    }
}

fn destroy_window(handle: &tauri::AppHandle, label: &str) {
    if let Some(window) = handle.get_webview_window(label) {
        let _ = window.destroy();
    }
}

#[tauri::command]
pub fn subscribe_engine_notifications(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    on_message: Channel<Value>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Подписка доступна только в главном окне".into());
    }
    *state
        .notifications
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(on_message);
    Ok(())
}

#[tauri::command]
pub async fn engine_request(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    method: String,
    params: Value,
) -> Result<Value, crate::errors::HostError> {
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace(format!("invoke:engine_request:received:{method}"));
    let label = window.label().to_owned();
    if matches!(
        method.as_str(),
        "app/model-route/get" | "app/model-route/save"
    ) {
        if label != "main" {
            return Err(crate::errors::engine_request_error(
                "Model route settings are available in the main window.".into(),
                false,
            ));
        }
        if method == "app/model-route/get" {
            let config = state
                .engine_config
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            return Ok(json!({"provider": config.provider, "model": config.model}));
        }
        let provider = params["provider"].as_str().unwrap_or_default();
        let model = params["model"].as_str().unwrap_or_default().trim();
        let base_url = params["baseUrl"].as_str().unwrap_or_default().trim();
        let valid_address = valid_model_route_address(provider, base_url);
        if !matches!(provider, "openai-compatible" | "deepseek-official")
            || model.is_empty()
            || model.len() > 512
            || model.chars().any(char::is_control)
            || !valid_address
        {
            return Err(crate::errors::engine_request_error(
                "Choose a supported provider and enter a model name.".into(),
                false,
            ));
        }
        let mut current_config = state
            .engine_config
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut config = current_config.clone();
        config.provider = provider.to_owned();
        config.model = model.to_owned();
        let config_path = state.workspace.config_dir.join("engine.json");
        let encoded = serde_json::to_vec_pretty(&config)
            .map_err(|error| crate::errors::engine_request_error(error.to_string(), false))?;
        let model_path = &state.model_settings_path;
        let model_json =
            serde_json::to_vec_pretty(&json!({"baseUrl": base_url, "model": model}))
                .map_err(|error| crate::errors::engine_request_error(error.to_string(), false))?;
        persist_model_route_pair(&config_path, model_path, &encoded, &model_json)
            .map_err(|error| crate::errors::engine_request_error(error, false))?;
        *current_config = config;
        state.engine.set_model_route(provider, model);
        state
            .engine
            .restart()
            .map_err(|message| crate::errors::engine_request_error(message, false))?;
        return Ok(json!({"provider": provider, "model": model, "restarting": true}));
    }
    if matches!(method.as_str(), "app/engine-status" | "app/restart-engine") {
        if label != "main" {
            return Err(crate::errors::engine_request_error(
                "The engine status is only available to the main window.".into(),
                false,
            ));
        }
        if method == "app/restart-engine" {
            return state
                .engine
                .restart()
                .map(|()| Value::Null)
                .map_err(|message| crate::errors::engine_request_error(message, false));
        }
        return Ok(state
            .engine_status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone());
    }
    if matches!(
        method.as_str(),
        "app/engine-config-warning" | "app/reveal-engine-config" | "app/reveal-chat-storage"
    ) {
        if label != "main" {
            return Err(crate::errors::engine_request_error(
                "The settings are available in the main window.".into(),
                false,
            ));
        }
        if method == "app/reveal-engine-config" && state.config_notice.is_some() {
            crate::opener::open(state.workspace.config_dir.as_os_str())
                .map_err(|message| crate::errors::engine_request_error(message, false))?;
        }
        if method == "app/reveal-chat-storage" {
            let data_dir =
                window.app_handle().path().app_data_dir().map_err(|error| {
                    crate::errors::engine_request_error(error.to_string(), false)
                })?;
            let canonical_data = data_dir.canonicalize().map_err(|error| {
                crate::errors::engine_request_error(
                    format!("Could not resolve Atelier's data folder: {error}"),
                    false,
                )
            })?;
            let engine_home = data_dir.join("engine");
            let canonical_home = engine_home.canonicalize().map_err(|error| {
                crate::errors::engine_request_error(
                    format!("Could not resolve the chat storage folder: {error}"),
                    false,
                )
            })?;
            if !canonical_home.starts_with(&canonical_data) {
                return Err(crate::errors::engine_request_error(
                    "The engine folder points outside Atelier's data folder.".into(),
                    false,
                ));
            }
            let sessions = engine_home.join("sessions");
            match std::fs::symlink_metadata(&sessions) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(crate::errors::engine_request_error(
                        "The chat storage folder cannot be a symbolic link.".into(),
                        false,
                    ));
                }
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(crate::errors::engine_request_error(
                        "The chat storage path is not a folder.".into(),
                        false,
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&sessions).map_err(|error| {
                        crate::errors::engine_request_error(
                            format!("Could not open the chat storage folder: {error}"),
                            false,
                        )
                    })?;
                }
                Err(error) => {
                    return Err(crate::errors::engine_request_error(
                        format!("Could not inspect the chat storage folder: {error}"),
                        false,
                    ));
                }
            }
            let canonical_sessions = sessions.canonicalize().map_err(|error| {
                crate::errors::engine_request_error(
                    format!("Could not resolve the chat storage folder: {error}"),
                    false,
                )
            })?;
            if !canonical_sessions.starts_with(&canonical_home) {
                return Err(crate::errors::engine_request_error(
                    "The chat storage folder points outside Atelier's data folder.".into(),
                    false,
                ));
            }
            crate::opener::open(canonical_sessions.as_os_str())
                .map_err(|message| crate::errors::engine_request_error(message, false))?;
        }
        return Ok(json!(state.config_notice));
    }
    let engine = state.engine.clone();
    let approvals = state.approvals.clone();
    let ready = state.ready.clone();
    let workspace = state.workspace.clone();
    let handle = window.app_handle().clone();
    let prompt = method == "session/prompt";
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let mut params = params;
        let chosen_folder = if method == "hoh/settings/rules/set" && label == "main" {
            Some(normalize_rules_folder(&mut params, &workspace)?)
        } else {
            None
        };
        // The confirmation is bound to this outgoing request: armed as it leaves, dropped as soon as
        // it is answered, fails or times out.
        let sent = Arc::new(std::sync::Mutex::new(None::<(u64, String)>));
        let arm = {
            let (approvals, sent, method, params) = (
                approvals.clone(),
                sent.clone(),
                method.clone(),
                params.clone(),
            );
            Box::new(move |generation: u64, id: &str| {
                approvals.arm_in_flight(&method, &params, generation, id, now_ms());
                *sent.lock().unwrap_or_else(|p| p.into_inner()) = Some((generation, id.to_owned()));
            })
        };
        let answer = bridge::request_with_approval_armed(
            &engine,
            &label,
            &method,
            params,
            |params| {
                #[cfg(all(feature = "probe", target_os = "linux"))]
                crate::probe::trace(format!("preflight:{method}:start"));
                if !ready.load(Ordering::Acquire) {
                    #[cfg(all(feature = "probe", target_os = "linux"))]
                    crate::probe::trace(format!("preflight:{method}:engine-not-ready"));
                    return Err(crate::errors::CONNECTING.into());
                }
                // `check_main` has passed: the person's own action in the main window confirms it.
                let session_executor = (method == "session/working-directory/set")
                    .then(|| session_executor(&engine, params))
                    .flatten();
                if crate::approval::main_window_confirms(
                    &method,
                    params,
                    session_executor.as_deref(),
                ) {
                    return approvals.confirm_from_main_window(
                        &method,
                        params,
                        session_executor.as_deref(),
                        now_ms(),
                    );
                }
                let (open, receiver) = approvals.begin_preflight(&method, params, now_ms())?;
                let approval_label = open.label.clone();
                #[cfg(all(feature = "probe", target_os = "linux"))]
                crate::probe::trace(format!("preflight:{method}:begun:{approval_label}"));
                schedule_window(&handle, &approvals, open);
                match receiver.recv_timeout(Duration::from_secs(305)) {
                    Ok(true) => {
                        #[cfg(all(feature = "probe", target_os = "linux"))]
                        crate::probe::trace(format!("preflight:{method}:complete:allowed"));
                        Ok(())
                    }
                    Ok(false) => {
                        #[cfg(all(feature = "probe", target_os = "linux"))]
                        crate::probe::trace(format!("preflight:{method}:complete:rejected"));
                        Err(crate::errors::REJECTED.into())
                    }
                    Err(_) => {
                        #[cfg(all(feature = "probe", target_os = "linux"))]
                        crate::probe::trace(format!("preflight:{method}:complete:timeout"));
                        if let Some(resolution) = approvals.reject(&approval_label, now_ms()) {
                            dispatch_resolution(&handle, resolution);
                            destroy_window(&handle, &approval_label);
                        }
                        Err(crate::errors::NOT_RECEIVED.into())
                    }
                }
            },
            Some(arm),
        );
        if let Some((generation, id)) = sent.lock().unwrap_or_else(|p| p.into_inner()).take() {
            approvals.disarm(generation, &id);
        }
        let answer = answer?;
        if let Some(folder) = chosen_folder {
            // The rules were allowed: remember the folder and reopen the session in it, so the
            // sandbox is rooted there and only leaving it needs a question.
            workspace::save(&workspace.config_dir, &folder)
                .map_err(|_| "Не удалось запомнить папку".to_owned())?;
            engine.restart_in(&folder)?;
        }
        Ok(answer)
    })
    .await
    .map_err(|_| "Запрос прерван".to_owned())
    .and_then(|answer| answer);
    // The window gets the reason as a code (`errors::HostError`), not only as words.
    outcome.map_err(|message| crate::errors::engine_request_error(message, prompt))
}

fn valid_model_route_address(provider: &str, base_url: &str) -> bool {
    if provider == "deepseek-official" {
        return base_url == "https://api.deepseek.com/anthropic";
    }
    provider == "openai-compatible"
        && url::Url::parse(base_url).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
}

/// The window sends a display name or a picked path; the engine and the person's confirmation
/// must see the real, existing folder.
fn normalize_rules_folder(params: &mut Value, workspace: &Workspace) -> Result<PathBuf, String> {
    let choice = params["folder"].as_str().unwrap_or_default();
    let folder = workspace::resolve_choice(choice, &workspace.default)?;
    if folder == workspace.default {
        std::fs::create_dir_all(&folder).map_err(|_| "Не удалось создать папку HoH".to_owned())?;
    } else if !folder.is_dir() {
        return Err("Папка не найдена".into());
    }
    params["folder"] = json!(folder);
    Ok(folder)
}

/// The person answered (or dismissed) a question of the assistant. Only the main window may.
#[tauri::command]
pub fn question_answer(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    request_id: String,
    expected_generation: Option<u64>,
    answer: Value,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Ответ доступен только главному окну".into());
    }
    let (generation, frame) =
        state
            .questions
            .answer_at_generation(&request_id, expected_generation, &answer)?;
    match state.engine.respond(generation, frame) {
        Ok(()) => {
            state.questions.finish_answer(&request_id);
            Ok(())
        }
        Err(_) => {
            state.questions.release_answer(&request_id);
            Err("Помощник недоступен".to_owned())
        }
    }
}

/// Snapshot open questions after the main window registers its event listener.
#[tauri::command]
pub fn pending_engine_questions(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
) -> Result<Vec<crate::questions::QuestionView>, String> {
    if window.label() != "main" {
        return Err("Вопросы доступны только главному окну".into());
    }
    Ok(state.questions.pending())
}

/// Handle the trusted window's protected answer. The engine receives only the path or a decline.
#[tauri::command]
pub async fn question_secret_answer(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    session_id: String,
    request_id: String,
    secret: Option<SecretString>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window may answer a credential request.".into());
    }
    let questions = state.questions.clone();
    let store = state.chat_secrets.clone();
    let engine = state.engine.clone();
    let main_window = window.clone();
    let notifications = state.notifications.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (generation, frame, path) =
            questions.answer_secret(&store, &session_id, &request_id, secret.as_ref())?;
        engine.respond(generation, frame).map_err(|_| {
            if let Some(path) = path {
                store.discard(std::path::Path::new(&path));
            }
            let frame =
                json!({"method":"user-question.cancelled","params":{"requestId":request_id}});
            let channel = notifications
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(channel) = channel {
                let _ = channel.send(frame);
            } else {
                let _ = main_window.emit_to("main", "engine-notification", frame);
            }
            "The harness is unavailable.".to_owned()
        })
    })
    .await
    .map_err(|_| "Could not answer the credential request.".to_owned())?
}

/// Save a value entered in the composer's private dialog. Only the path is returned to the page.
#[tauri::command]
pub async fn store_chat_secret(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    secret: SecretString,
) -> Result<String, String> {
    if window.label() != "main" {
        return Err("This command is only available in the main window.".into());
    }
    let store = state.chat_secrets.clone();
    tauri::async_runtime::spawn_blocking(move || store.store(&secret))
        .await
        .map_err(|_| "Could not save the temporary secret.".to_owned())?
}

/// The decisions of the person, for the «Подтверждения» section. Only the main window may read them.
#[tauri::command]
pub fn approval_history(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
) -> Result<Vec<Value>, String> {
    if window.label() != "main" {
        return Err("История доступна только главному окну".into());
    }
    Ok(state.approvals.history(200))
}

#[tauri::command]
pub fn approval_current(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
) -> Result<ApprovalView, String> {
    #[cfg(all(feature = "probe", target_os = "linux"))]
    crate::probe::trace(format!("approval:{}:current", window.label()));
    state
        .approvals
        .current(window.label(), now_ms(), Instant::now())
}

#[tauri::command]
pub fn approval_decide(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    approval_id: String,
    outcome: ApprovalOutcome,
    session_id: Option<String>,
    feedback: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_owned();
    // The main window answers only the request shown in its conversation (`Broker::show_in_chat`).
    if label == "main" {
        let decision = match feedback.as_deref() {
            Some(feedback) if outcome == ApprovalOutcome::Rejected => {
                let session_id = session_id
                    .as_deref()
                    .ok_or("Choose the chat with the pending approval.")?;
                state.approvals.decline_in_chat_with_feedback(
                    &approval_id,
                    session_id,
                    feedback,
                    now_ms(),
                    Instant::now(),
                )?
            }
            Some(_) => return Err("Feedback belongs to a declined tool request.".into()),
            None => state.approvals.decide_in_chat_for_session(
                &approval_id,
                session_id.as_deref(),
                outcome,
                now_ms(),
                Instant::now(),
            )?,
        };
        dispatch_resolution(window.app_handle(), decision.resolution);
        return decision.command_result;
    }
    if feedback.is_some() {
        return Err("Use the conversation to decline with feedback.".into());
    }
    let decision =
        state
            .approvals
            .decide(&label, &approval_id, outcome, now_ms(), Instant::now())?;
    dispatch_resolution(window.app_handle(), decision.resolution);
    destroy_window(window.app_handle(), &label);
    decision.command_result
}

pub fn shutdown(handle: &tauri::AppHandle, host: &Host) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(lan) = handle.try_state::<crate::lan::ipc::Lan>() {
        lan.shutdown();
    }
    host.questions.clear();
    for (label, resolution) in host.approvals.cancel_all() {
        dispatch_resolution(handle, resolution);
        destroy_window(handle, &label);
    }
    #[cfg(unix)]
    if let Some(actions) = handle.try_state::<crate::project_actions::ProjectActions>() {
        actions.close();
    }
    let stopped = host.engine.stop_confirmed();
    host.chat_secrets.close();
    stopped
}

/// The executor that runs a conversation, as the engine reports it (`hoh/executor/access/get`):
/// `None` for the built-in agent loop, or when the engine cannot tell — then the window asks.
fn session_executor(engine: &Engine, params: &Value) -> Option<String> {
    let session_id = params["sessionId"].as_str()?;
    let answer = engine
        .request(
            "hoh/executor/access/get",
            json!({ "executor": crate::approval::MAIN_WINDOW_EXECUTOR, "sessionId": session_id }),
        )
        .ok()?;
    answer["session"]["executor"].as_str().map(str::to_owned)
}

/// The Windows package is replaced manually from GitHub Releases.
#[cfg(windows)]
#[tauri::command]
pub fn check_for_update(window: tauri::WebviewWindow) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("Update information is available to the main window only.".into());
    }
    Ok(json!({"kind": "unsupportedInstall"}))
}

#[cfg(windows)]
#[tauri::command]
pub async fn open_update_releases(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Release links are available to the main window only.".into());
    }
    tauri::async_runtime::spawn_blocking(|| {
        crate::opener::open(OsStr::new(
            "https://github.com/alexandrie-dev/alexandrie-atelier/releases",
        ))
    })
    .await
    .map_err(|_| "The release page could not be opened.".to_owned())?
}

/// Open a link of an answer. Only the main window; the session's folder is asked from the engine,
/// never taken from the window.
#[tauri::command]
pub async fn open_link(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    kind: String,
    target: String,
    session_id: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Команда доступна только главному окну".into());
    }
    let kind = crate::opener::Kind::parse(&kind)?;
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let folder = if kind == crate::opener::Kind::Url {
            PathBuf::new()
        } else {
            let answer = engine.request(
                "session/working-directory/get",
                json!({ "sessionId": session_id }),
            )?;
            PathBuf::from(answer["cwd"].as_str().ok_or("Рабочая папка неизвестна")?)
        };
        crate::opener::open(&crate::opener::resolve(kind, &target, &folder)?)
    })
    .await
    .map_err(|_| "Запрос прерван".to_owned())?
}

/// Subfolders for the T3 client's «Add project → Local folder» (lead 22.11 20:43): names of folders
/// only, never files, and only to the main window (`folders::list_folders`).
#[tauri::command]
pub async fn browse_folders(
    window: tauri::WebviewWindow,
    partial_path: String,
    cwd: Option<String>,
) -> Result<crate::folders::FolderListing, String> {
    browse_folders_for(window.label(), partial_path, cwd).await
}

/// The window check of `browse_folders`, apart from Tauri's window type so it is tested.
pub async fn browse_folders_for(
    label: &str,
    partial_path: String,
    cwd: Option<String>,
) -> Result<crate::folders::FolderListing, String> {
    if label != "main" {
        return Err("Folder browsing is available to the main window only.".into());
    }
    let home = window_home()?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::folders::list_folders(&partial_path, cwd.as_deref(), &home)
    })
    .await
    .map_err(|_| "Request interrupted.".to_owned())?
}

/// The path as shown in the New Project form, before any files have been created.
#[tauri::command]
pub async fn new_projects_root(window: tauri::WebviewWindow) -> Result<PathBuf, String> {
    if window.label() != "main" {
        return Err("New Project is available in the main window only.".into());
    }
    tauri::async_runtime::spawn_blocking(|| crate::managed_projects::root(&window_home()?))
        .await
        .map_err(|_| "Could not find the projects folder.".to_owned())?
}

#[tauri::command]
pub async fn create_named_project(
    window: tauri::WebviewWindow,
    name: String,
    slug: String,
) -> Result<crate::managed_projects::CreatedProject, String> {
    if window.label() != "main" {
        return Err("New Project is available in the main window only.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        crate::managed_projects::create(&window_home()?, &name, &slug)
    })
    .await
    .map_err(|_| "Project creation was interrupted.".to_owned())?
}

#[tauri::command]
pub async fn project_worktree(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    request: crate::git_workspace::WorktreeRequest,
) -> Result<crate::git_workspace::WorktreeCheckout, String> {
    if window.label() != "main" {
        return Err("Worktrees are available in the main window only.".into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, request);
        Err("Worktree launch is unavailable on this platform.".into())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) = crate::project_files::project_root(&engine, &cwd)?;
            if private.overlaps(&root) {
                return Err(
                    "Worktrees are unavailable in a folder containing Atelier data.".into(),
                );
            }
            let directory = crate::project_files::open_project_directory(&root, identity)?;
            crate::git_workspace::checkout_worktree(
                directory,
                &root,
                &window_home()?,
                request,
                &private,
            )
        })
        .await
        .map_err(|_| "The worktree operation was interrupted.".to_owned())?
    }
}

#[tauri::command]
pub async fn project_git_write(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    mutation: crate::git_workspace::GitMutation,
    identity: Option<crate::git_workspace::CheckoutIdentity>,
) -> Result<Value, crate::git_workspace::GitMutationError> {
    if window.label() != "main" {
        return Err("Git actions are available in the main window only.".into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, mutation, identity);
        Err("Git actions are unavailable on this platform.".into())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let (root, root_identity) = crate::project_files::project_root(&engine, &cwd)?;
            if crate::project_files::PrivateDirectory::new(&private).overlaps(&root) {
                return Err(
                    "Git actions are unavailable in a folder containing Atelier data.".into(),
                );
            }
            let directory = crate::project_files::open_project_directory(&root, root_identity)?;
            crate::git_workspace::mutate(directory, &root, &window_home()?, mutation, identity)
        })
        .await
        .map_err(|_| {
            crate::git_workspace::GitMutationError::from("The Git action was interrupted.")
        })?
    }
}

/// Bounded, metadata-only scan for project folders named in Claude Code and Codex session logs.
#[tauri::command]
pub async fn scan_agent_session_projects(window: tauri::WebviewWindow) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("Project discovery is available to the main window only.".into());
    }
    let home = window_home()?;
    tauri::async_runtime::spawn_blocking(move || crate::agent_sessions::scan(&home))
        .await
        .map_err(|_| "Project discovery was interrupted.".to_owned())?
}

#[tauri::command]
pub async fn project_list_entries(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    directory_path: String,
) -> Result<crate::project_files::ProjectEntries, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation(
            "Project files are available to the main window only.",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) =
                crate::project_files::project_root(&engine, &cwd).map_err(FileError::operation)?;
            crate::project_files::list(&root, identity, &directory_path, &private)
        })
        .await
        .map_err(|_| FileError::operation("Project folder listing was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, directory_path);
        Err(FileError::operation(
            "Project files are unavailable on this platform.",
        ))
    }
}

#[tauri::command]
pub async fn project_search_contents(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    input: crate::project_files::ProjectContentSearch,
) -> Result<crate::project_files::ProjectContentHits, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation(
            "Project files are available to the main window only.",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEARCH_REQUEST: AtomicU64 = AtomicU64::new(0);
        let request = SEARCH_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) = crate::project_files::project_root(&engine, &input.cwd)
                .map_err(FileError::operation)?;
            crate::project_files::search_contents(&root, identity, &private, &input, || {
                SEARCH_REQUEST.load(Ordering::Relaxed) != request
            })
        })
        .await
        .map_err(|_| FileError::operation("Project search was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, input);
        Err(FileError::operation(
            "Project files are unavailable on this platform.",
        ))
    }
}

#[tauri::command]
pub async fn project_read_file(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    path: String,
    allow_missing: bool,
) -> Result<crate::project_files::ProjectText, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation(
            "Project files are available to the main window only.",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) =
                crate::project_files::project_root(&engine, &cwd).map_err(FileError::operation)?;
            crate::project_files::read_text(&root, identity, &path, allow_missing, &private)
        })
        .await
        .map_err(|_| FileError::operation("Project file preview was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, path, allow_missing);
        Err(FileError::operation(
            "Project files are unavailable on this platform.",
        ))
    }
}

#[tauri::command]
pub async fn project_read_icon(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    path: Option<String>,
) -> Result<Option<crate::image_asset::ImageAsset>, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation(
            "Project icons are available to the main window only.",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) =
                crate::project_files::project_root(&engine, &cwd).map_err(FileError::operation)?;
            crate::project_files::read_icon(&root, identity, path.as_deref(), &private)
        })
        .await
        .map_err(|_| FileError::operation("Reading the project icon was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, path);
        Ok(None)
    }
}

#[tauri::command]
pub async fn project_write_file(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    input: crate::project_files::ProjectWriteText,
) -> Result<crate::project_files::ProjectWriteResult, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation("Project files can only be edited from the main window."));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) = crate::project_files::project_root(&engine, &input.cwd)
                .map_err(FileError::operation)?;
            crate::project_files::write_text(&root, identity, input, &private)
        })
        .await
        .map_err(|_| FileError::operation("Saving the project file was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, input);
        Err(FileError::operation("Editing project files is unavailable on this platform."))
    }
}

#[tauri::command]
pub async fn project_save_plan(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    path: String,
    contents: String,
) -> Result<crate::project_files::SavedProjectPlan, crate::project_files::FileError> {
    use crate::project_files::FileError;

    if window.label() != "main" {
        return Err(FileError::operation("Workspace plans can only be saved from the main window."));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) =
                crate::project_files::project_root(&engine, &cwd).map_err(FileError::operation)?;
            crate::project_files::save_plan(&root, identity, &path, &contents, &private)
        })
        .await
        .map_err(|_| FileError::operation("Saving the workspace plan was interrupted."))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, path, contents);
        Err(FileError::operation("Saving plans to the workspace is unavailable on this platform."))
    }
}

#[tauri::command]
pub async fn project_available_editors(
    window: tauri::WebviewWindow,
) -> Result<Vec<&'static str>, String> {
    if window.label() != "main" {
        return Err("Editor actions are available to the main window only.".into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        tauri::async_runtime::spawn_blocking(crate::project_files::available_editors)
            .await
            .map_err(|_| "Editor discovery was interrupted.".to_owned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Ok(Vec::new())
    }
}

#[tauri::command]
pub async fn project_open_in_editor(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    cwd: String,
    path: String,
    editor: String,
    position: Option<crate::project_files::EditorPosition>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Editor actions are available to the main window only.".into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        tauri::async_runtime::spawn_blocking(move || {
            let private = crate::project_files::PrivateDirectory::new(&private);
            let (root, identity) = crate::project_files::project_root(&engine, &cwd)?;
            crate::project_files::open_editor(&root, identity, &path, &editor, position, &private)
        })
        .await
        .map_err(|_| "Editor launch was interrupted.".to_owned())?
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, cwd, path, editor, position);
        Err("Editor actions are unavailable on this platform.".into())
    }
}

fn window_home() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let ambient = std::env::home_dir().map(PathBuf::into_os_string);
    #[cfg(not(windows))]
    let ambient = std::env::var_os("HOME");
    folder_browser_home(std::env::var_os("HOH_WINDOW_HOME"), ambient)
}

/// Resolve `~` for the folder browser. Isolated window launches can give Claude the person's real
/// HOME while pinning browser discovery to the demo root. An explicit root is a security boundary:
/// malformed or missing roots fail closed instead of silently falling back to ambient HOME.
pub fn folder_browser_home(
    explicit: Option<OsString>,
    ambient: Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(value) = explicit {
        if value.is_empty() {
            return Err("The window home folder is empty.".into());
        }
        let root = PathBuf::from(value);
        if !root.is_absolute() {
            return Err("The window home folder must be an absolute path.".into());
        }
        let root = root
            .canonicalize()
            .map_err(|_| "The window home folder does not exist or cannot be read.".to_owned())?;
        if !root.is_dir() {
            return Err("The window home folder is not a directory.".into());
        }
        return Ok(root);
    }
    ambient
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "The home folder is unknown.".to_owned())
}

/// Read one raster referenced by a conversation. The page supplies only the session id and path;
/// the engine supplies that session's authoritative project root, and `image_asset` owns every
/// filesystem/type/size decision.
#[tauri::command]
pub async fn read_image_asset(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    session_id: String,
    path: String,
    snapshot_only: Option<bool>,
) -> Result<Option<crate::image_asset::ImageAsset>, String> {
    if window.label() != "main" {
        return Err("Image unavailable: images are available to the main window only.".into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, session_id, path, snapshot_only);
        Err("Image preview is unavailable on this platform.".into())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        #[cfg(target_os = "macos")]
        let private = state.chat_secret_directory().to_owned();
        #[cfg(target_os = "linux")]
        let snapshots = state.image_snapshots.clone();
        let snapshot_only = snapshot_only.unwrap_or_default();
        tauri::async_runtime::spawn_blocking(move || {
            #[cfg(not(target_os = "linux"))]
            if snapshot_only {
                return Ok(None);
            }
            let (root, identity, home) = preview_root(&engine, session_id.clone())?;
            #[cfg(target_os = "linux")]
            return crate::image_asset::read_chat_raster_with_snapshots(
                &root,
                identity,
                &path,
                &home,
                (&snapshots, &session_id),
                snapshot_only,
            );
            #[cfg(target_os = "macos")]
            return crate::image_asset::read_project_image_with_private(
                &root,
                identity,
                &path,
                &home,
                &crate::project_files::PrivateDirectory::new(&private),
            )
            .map(Some);
        })
        .await
        .map_err(|_| "Image unavailable: the read was interrupted.".to_owned())?
    }
}

/// The OS dialog names the one file whose bytes will be copied into this chat's window cache.
#[tauri::command]
pub async fn confirm_external_image(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    session_id: String,
    path: String,
) -> Result<Option<crate::image_asset::ImageAsset>, String> {
    if window.label() != "main" || !window.is_focused().unwrap_or(false) {
        return Ok(None);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, session_id, path);
        Ok(None)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        crate::image_asset::external_image_path(&path)?;
        static CONFIRMING: AtomicBool = AtomicBool::new(false);
        if CONFIRMING.swap(true, Ordering::AcqRel) {
            return Err("An image confirmation is already open.".into());
        }
        struct DialogSlot;
        impl Drop for DialogSlot {
            fn drop(&mut self) {
                CONFIRMING.store(false, Ordering::Release);
            }
        }
        let _slot = DialogSlot;
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        let (_, _, home) =
            tauri::async_runtime::spawn_blocking(move || preview_root(&engine, session_id))
                .await
                .map_err(|_| "Could not verify the conversation folder.".to_owned())??;
        let app = window.app_handle().clone();
        let shown_path = path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        app.run_on_main_thread(move || {
            let result = confirm_image_dialog(&window, &shown_path);
            let _ = tx.send(result);
        })
        .map_err(|_| "Could not open the image confirmation.".to_owned())?;
        tauri::async_runtime::spawn_blocking(move || {
            if !rx
                .recv()
                .map_err(|_| "The image confirmation was interrupted.".to_owned())??
            {
                return Ok(None);
            }
            let private = crate::project_files::PrivateDirectory::new(&private);
            crate::image_asset::read_external_image(&path, &home, &private).map(Some)
        })
        .await
        .map_err(|_| "The image read was interrupted.".to_owned())?
    }
}

#[cfg(target_os = "linux")]
fn confirm_image_dialog(window: &tauri::WebviewWindow, shown_path: &str) -> Result<bool, String> {
    use gtk::prelude::*;
    window
        .gtk_window()
        .map_err(|_| "Could not open the image confirmation.".to_owned())
        .map(|parent| {
            let dialog = gtk::MessageDialog::new(
                Some(&parent),
                gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
                gtk::MessageType::Question,
                gtk::ButtonsType::None,
                "Show image from outside the project?",
            );
            dialog.set_secondary_text(Some(shown_path));
            dialog.add_button("Cancel", gtk::ResponseType::Cancel);
            dialog.add_button("Show image", gtk::ResponseType::Accept);
            dialog.set_default_response(gtk::ResponseType::Cancel);
            let accepted = dialog.run() == gtk::ResponseType::Accept;
            dialog.close();
            accepted
        })
}

#[cfg(target_os = "macos")]
fn confirm_image_dialog(_window: &tauri::WebviewWindow, shown_path: &str) -> Result<bool, String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn};
    use objc2_foundation::NSString;

    let main = MainThreadMarker::new().ok_or("Could not open the image confirmation.")?;
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str("Show image from outside the project?"));
    alert.setInformativeText(&NSString::from_str(shown_path));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    alert.addButtonWithTitle(&NSString::from_str("Show image"));
    Ok(alert.runModal() == NSAlertSecondButtonReturn)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn preview_root(
    engine: &Engine,
    session_id: String,
) -> Result<(PathBuf, crate::image_asset::ProjectRootIdentity, PathBuf), String> {
    let answer = engine.request(
        "session/working-directory/get",
        json!({ "sessionId": session_id }),
    )?;
    let root = answer["cwd"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            "Image unavailable: the conversation project folder is unknown.".to_owned()
        })?;
    let identity = answer
        .get("rootIdentity")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            "Image unavailable: the conversation project folder identity is unknown.".to_owned()
        })?;
    let parse_identity = |field: &str| -> Result<u64, String> {
        let value = identity
            .get(field)
            .and_then(serde_json::Value::as_str)
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 20
                    && value.bytes().all(|byte| byte.is_ascii_digit())
            })
            .ok_or_else(|| {
                "Image unavailable: the conversation project folder identity is invalid.".to_owned()
            })?;
        let parsed = value.parse::<u64>().map_err(|_| {
            "Image unavailable: the conversation project folder identity is invalid.".to_owned()
        })?;
        if parsed.to_string() != value {
            return Err(
                "Image unavailable: the conversation project folder identity is invalid."
                    .to_owned(),
            );
        }
        Ok(parsed)
    };
    let expected_root = crate::image_asset::ProjectRootIdentity {
        device: parse_identity("device")?,
        inode: parse_identity("inode")?,
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "Image unavailable: the home folder is unknown.".to_owned())?;
    Ok((PathBuf::from(root), expected_root, home))
}

#[tauri::command]
pub async fn read_video_asset(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    session_id: String,
    path: String,
) -> Result<tauri::ipc::Response, String> {
    if window.label() != "main" {
        return Err("Video preview is available to the main window only.".into());
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, session_id, path);
        Err("Video preview is unavailable on this platform.".into())
    }
    #[cfg(target_os = "linux")]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        let bytes = tauri::async_runtime::spawn_blocking(move || {
            let (root, identity, home) = preview_root(&engine, session_id)?;
            let private = crate::project_files::PrivateDirectory::new(&private);
            crate::image_asset::read_chat_video(&root, identity, &path, &home, &private)
        })
        .await
        .map_err(|_| "The video read was interrupted.".to_owned())?
        .map_err(|error| error.replacen("Image unavailable", "Video unavailable", 1))?;
        Ok(tauri::ipc::Response::new(bytes))
    }
}

#[tauri::command]
pub async fn preview_html(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    previews: tauri::State<'_, crate::html_preview::HtmlPreviews>,
    session_id: String,
    path: String,
) -> Result<String, String> {
    if window.label() != "main" {
        return Err("HTML preview is available to the main window only.".into());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (state, previews, session_id, path);
        Err("HTML preview is unavailable on this platform.".into())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let engine = state.engine.clone();
        let private = state.chat_secret_directory().to_owned();
        let document = tauri::async_runtime::spawn_blocking(move || {
            let (root, identity, home) = preview_root(&engine, session_id)?;
            let private = crate::project_files::PrivateDirectory::new(&private);
            crate::image_asset::read_project_html(&root, identity, &path, &home, &private)
        })
        .await
        .map_err(|_| "The HTML read was interrupted.".to_owned())?
        .map_err(|error| error.replacen("Image unavailable", "HTML preview unavailable", 1))?;
        previews.store(document)
    }
}

#[tauri::command]
pub async fn pick_folder(
    window: tauri::WebviewWindow,
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    if window.label() != "main" {
        return Err("Выбор папки доступен главному окну".into());
    }
    let app = window.app_handle().clone();
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let initial_path = initial_path
            .as_deref()
            .map(std::path::Path::new)
            .filter(|path| path.is_absolute());
        let _ = tx.send(crate::platform::pick_folder(&window, initial_path));
    })
    .map_err(|_| "Не удалось открыть выбор папки".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || {
        rx.recv().map_err(|_| "Выбор папки прерван".to_owned())?
    })
    .await
    .map_err(|_| "Выбор папки прерван".to_owned())?
}

fn require_main_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" || !window.url().is_ok_and(|url| trusted_app_origin(&url)) {
        return Err("This local chat action is available to the main Atelier window only.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn pi_setup_read(
    window: tauri::WebviewWindow,
) -> Result<crate::pi_setup::Profile, String> {
    require_main_window(&window)?;
    tauri::async_runtime::spawn_blocking(|| crate::pi_setup::read(&crate::pi_setup::agent_dir()?))
        .await
        .map_err(|_| "Could not read the Pi profile.".to_owned())?
}

#[tauri::command]
pub async fn pi_setup_save(
    window: tauri::WebviewWindow,
    change: crate::pi_setup::Change,
) -> Result<(), String> {
    require_main_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::pi_setup::save(&crate::pi_setup::agent_dir()?, change)
    })
    .await
    .map_err(|_| "Could not save the Pi profile.".to_owned())?
}

#[tauri::command]
pub async fn select_cli_profile(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
) -> Result<bool, String> {
    require_main_window(&window)?;
    let app = window.app_handle().clone();
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(crate::platform::pick_cli_profile(&window));
    })
    .map_err(|_| "Could not open the profile folder picker.".to_owned())?;
    let selected = tauri::async_runtime::spawn_blocking(move || {
        rx.recv()
            .map_err(|_| "Folder selection was interrupted.".to_owned())?
    })
    .await
    .map_err(|_| "Folder selection was interrupted.".to_owned())??;
    let Some(path) = selected else {
        return Ok(false);
    };
    let path = PathBuf::from(path)
        .canonicalize()
        .map_err(|_| "The selected profile folder could not be resolved.".to_owned())?;
    let mut source = state
        .cli_import_source
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    *source = Some(path);
    Ok(true)
}

#[tauri::command]
pub async fn scan_cli_profile(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
) -> Result<Vec<crate::session_import::ImportCandidate>, String> {
    require_main_window(&window)?;
    let source = state
        .cli_import_source
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or("Choose a CLI profile folder first.")?;
    let destination = checked_session_storage(&state.session_storage)?;
    tauri::async_runtime::spawn_blocking(move || crate::session_import::scan(&source, &destination))
        .await
        .map_err(|_| "Could not read the selected profile.".to_owned())?
}

#[tauri::command]
pub async fn import_cli_sessions(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Host>,
    ids: Vec<String>,
) -> Result<Vec<crate::session_import::ImportResult>, String> {
    require_main_window(&window)?;
    if ids.is_empty() || ids.len() > 500 {
        return Err("Choose between 1 and 500 chats to import.".into());
    }
    if ids
        .iter()
        .any(|id| id.is_empty() || id.len() > 512 || id.chars().any(char::is_control))
    {
        return Err("The selected chat list is invalid.".into());
    }
    let source = state
        .cli_import_source
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or("Choose a CLI profile folder first.")?;
    let destination = checked_session_storage(&state.session_storage)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::session_import::import(&source, &destination, &ids)
    })
    .await
    .map_err(|_| "The selected chats could not be imported.".to_owned())
}

fn checked_session_storage(path: &std::path::Path) -> Result<PathBuf, String> {
    let home = path
        .parent()
        .ok_or("Atelier chat storage path is invalid.")?;
    let canonical_home = home
        .canonicalize()
        .map_err(|_| "Atelier engine storage could not be resolved.".to_owned())?;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if crate::session_import::is_regular_directory(&metadata) => {}
        Ok(_) => return Err("Atelier chat storage must be a regular folder.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(path)
            .map_err(|_| "Atelier chat storage could not be prepared.".to_owned())?,
        Err(_) => return Err("Atelier chat storage could not be inspected.".into()),
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "Atelier chat storage could not be resolved.".to_owned())?;
    if !canonical.starts_with(canonical_home) {
        return Err("Atelier chat storage points outside its engine folder.".into());
    }
    Ok(canonical)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_chat_export(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;

    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JsonExportPurpose {
    WindowData,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tauri::command]
pub async fn save_chat_export(
    window: tauri::WebviewWindow,
    filename: String,
    contents: String,
    purpose: Option<JsonExportPurpose>,
) -> Result<bool, String> {
    use std::sync::atomic::{AtomicBool, Ordering};

    if window.label() != "main" || !window.url().is_ok_and(|url| trusted_app_origin(&url)) {
        return Err("Export is available to the main window only.".into());
    }
    let (title, maximum_bytes) = match purpose {
        Some(JsonExportPurpose::WindowData) => ("Save Window Data", 8 * 1024 * 1024),
        None => ("Save Chat", 128 * 1024 * 1024),
    };
    if filename.len() > 350
        || !filename.ends_with(".json")
        || filename
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err("Could not use the suggested export filename.".into());
    }
    if contents.len() > maximum_bytes {
        return Err("The selected data is too large to export.".into());
    }

    static SAVING: AtomicBool = AtomicBool::new(false);
    if SAVING.swap(true, Ordering::AcqRel) {
        return Err("An export dialog is already open.".into());
    }
    struct SaveGuard;
    impl Drop for SaveGuard {
        fn drop(&mut self) {
            SAVING.store(false, Ordering::Release);
        }
    }
    let guard = SaveGuard;
    let (tx, rx) = std::sync::mpsc::channel();
    let app = window.app_handle().clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(crate::platform::pick_json_export(&window, &filename, title));
    })
    .map_err(|_| "Could not open the export dialog.".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let Some(path) = rx
            .recv()
            .map_err(|_| "The export was interrupted.".to_owned())??
        else {
            return Ok(false);
        };
        write_chat_export(&path, &contents)
            .map_err(|_| "Could not save the export. Try another location.".to_owned())?;
        Ok(true)
    })
    .await
    .map_err(|_| "The export was interrupted.".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn finder_and_terminal_launch_installed_clis_with_their_selected_node() {
        use std::{os::unix::fs::PermissionsExt, path::Path};

        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let nvm = home.join(".nvm");
        let alias = nvm.join("alias");
        std::fs::create_dir_all(alias.join("lts")).unwrap();
        std::fs::write(alias.join("default"), "lts/*\n").unwrap();
        std::fs::write(alias.join("lts/*"), "lts/active\n").unwrap();
        std::fs::write(alias.join("lts/active"), "v22.19\n").unwrap();
        let node22 = nvm.join("versions/node/v22.19.1/bin");
        let node24 = nvm.join("versions/node/v24.0.0/bin");
        for (dir, version) in [(&node22, "22"), (&node24, "24")] {
            std::fs::create_dir_all(dir).unwrap();
            for name in ["node", "codex", "claude", "pi"] {
                let script = dir.join(name);
                std::fs::write(&script, format!("#!/bin/sh\necho {version}\n")).unwrap();
                std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let inherited =
            std::env::join_paths([PathBuf::from("relative"), home.join("system/bin")]).unwrap();
        let finder = macos_engine_path(&inherited, home, None).unwrap();
        let terminal = macos_engine_path(node24.as_os_str(), home, None).unwrap();
        let first = |path: &OsStr, name: &str| {
            std::env::split_paths(path)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .unwrap()
        };
        for name in ["codex", "claude", "pi", "node"] {
            assert_eq!(first(&finder, name), node22.join(name));
            assert_eq!(first(&terminal, name), node24.join(name));
        }
        assert!(!std::env::split_paths(&finder).any(|p| !p.is_absolute()));

        // A launcher installed outside nvm can still need nvm's Node through its shebang.
        std::fs::remove_file(node22.join("pi")).unwrap();
        let local = home.join(".local/bin/pi");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "#!/usr/bin/env node\n").unwrap();
        std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(first(&finder, "pi"), local);
        let output = std::process::Command::new(&local)
            .env("PATH", &finder)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"22\n");
        assert_eq!(
            macos_engine_path(&inherited, home, Some(Path::new("relative"))).unwrap(),
            finder
        );
    }

    #[test]
    fn official_deepseek_route_is_pinned_to_its_messages_endpoint() {
        assert!(valid_model_route_address(
            "deepseek-official",
            "https://api.deepseek.com/anthropic"
        ));
        for address in [
            "https://api.deepseek.com/v1",
            "https://api.deepseek.com.evil.example/anthropic",
            "https://deepseek.com/anthropic",
            "https://api.deepseek.com/anthropic?api_key=secret",
            "http://api.deepseek.com/anthropic",
        ] {
            assert!(!valid_model_route_address("deepseek-official", address));
        }
    }

    #[test]
    fn failed_pair_save_restores_the_previous_route_and_model_address() {
        let dir = tempfile::tempdir().unwrap();
        let route = dir.path().join("engine.json");
        let model = dir.path().join("profiles/window/model-settings.json");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&route, br#"{"provider":"old","model":"old-model"}"#).unwrap();
        std::fs::write(
            &model,
            br#"{"baseUrl":"http://127.0.0.1:8080/v1","model":"old-model"}"#,
        )
        .unwrap();
        let result = persist_model_route_pair_with(
            &route,
            &model,
            br#"{"provider":"new","model":"new-model"}"#,
            br#"{"baseUrl":"https://new.example/v1","model":"new-model"}"#,
            |path, bytes| {
                write_atomic(path, bytes)?;
                Err(std::io::Error::other("injected route commit failure"))
            },
        );
        assert!(
            result
                .unwrap_err()
                .contains("previous model configuration was restored")
        );
        assert_eq!(
            std::fs::read(route).unwrap(),
            br#"{"provider":"old","model":"old-model"}"#
        );
        assert_eq!(
            std::fs::read(model).unwrap(),
            br#"{"baseUrl":"http://127.0.0.1:8080/v1","model":"old-model"}"#
        );
    }
    #[test]
    fn startup_recovers_an_interrupted_pair_across_profile_switches() {
        let dir = tempfile::tempdir().unwrap();
        let route = dir.path().join("engine.json");
        let model = dir.path().join("profiles/window/model-settings.json");
        let other_profile = dir
            .path()
            .join("profiles/window-external/model-settings.json");
        write_atomic(&route, b"old route").unwrap();
        write_atomic(&model, b"new settings").unwrap();
        let undo = ModelRouteUndo {
            profile: "window".into(),
            route: Some(b"old route".to_vec()),
            model: Some(b"old settings".to_vec()),
        };
        let marker = route.with_extension("route-undo.json");
        write_atomic(&marker, &serde_json::to_vec(&undo).unwrap()).unwrap();
        let _guard = lock_model_route(&route).unwrap();
        assert!(recover_model_route_pair(&route, &other_profile).unwrap());
        assert_eq!(std::fs::read(&model).unwrap(), b"old settings");
        assert_eq!(std::fs::read(&route).unwrap(), b"old route");
        assert!(!other_profile.exists());
        assert!(!marker.exists());
    }

    use std::{ffi::OsString, sync::mpsc, time::SystemTime};

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn chat_export_preserves_the_previous_file_until_a_complete_replacement() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("transcript.json");
        std::fs::write(&path, "old").unwrap();
        write_chat_export(&path, "{\"version\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"version\":1}");
        assert!(write_chat_export(&root.path().join("missing/new.json"), "retry").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"version\":1}");
    }

    fn config_test_file(label: &str) -> (PathBuf, PathBuf) {
        let unique = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("hoh-engine-config-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        (dir.join(label), dir)
    }

    fn test_launch() -> EngineLaunch {
        EngineLaunch {
            path: PathBuf::from("/approved/hoh"),
            args: vec!["--profile".into(), "window".into()],
            env: vec![("DSH_HOME".into(), "/private/engine".into())],
            provider: "openai-compatible",
            model: "local",
        }
    }

    #[test]
    fn missing_engine_config_uses_defaults_without_warning() {
        let (path, dir) = config_test_file("missing.json");
        let defaults =
            default_process_config(&test_launch(), std::path::Path::new("/private/engine"));
        let (config, notice) = load_process_config(&path, defaults.clone());
        assert_eq!(notice, None);
        assert_eq!(config.path, defaults.path);
        assert_eq!(config.cwd, defaults.cwd);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_engine_config_falls_back_without_changing_original() {
        let (path, dir) = config_test_file("engine.json");
        let original = b"{\"path\": \"secret-marker\", \"cwd\":";
        std::fs::write(&path, original).unwrap();
        let defaults =
            default_process_config(&test_launch(), std::path::Path::new("/private/engine"));
        let (config, notice) = load_process_config(&path, defaults.clone());
        assert_eq!(notice, Some(CONFIG_FORMAT_WARNING));
        assert_eq!(config.path, defaults.path);
        assert_eq!(config.args, defaults.args);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!notice.unwrap().contains("secret-marker"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_engine_config_uses_defaults_with_a_safe_notice() {
        let (path, dir) = config_test_file("engine.json");
        std::fs::create_dir(&path).unwrap();
        let defaults =
            default_process_config(&test_launch(), std::path::Path::new("/private/engine"));
        let (config, notice) = load_process_config(&path, defaults.clone());
        assert_eq!(notice, Some(CONFIG_READ_WARNING));
        assert_eq!(config.path, defaults.path);
        assert!(!notice.unwrap().contains(&path.display().to_string()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn valid_engine_config_is_read_but_cannot_redirect_the_launcher() {
        let (path, dir) = config_test_file("engine.json");
        let untrusted = ProcessConfig {
            path: PathBuf::from("/untrusted/engine"),
            args: vec!["--untrusted".into()],
            env: vec![("SECRET".into(), "value-from-file".into())],
            stderr_file: Some(PathBuf::from("/tmp/untrusted.log")),
            cwd: PathBuf::from("/untrusted/work"),
            provider: "untrusted-provider".into(),
            model: "untrusted-model".into(),
        };
        std::fs::write(&path, serde_json::to_vec(&untrusted).unwrap()).unwrap();
        let (mut config, notice) = load_process_config(
            &path,
            default_process_config(&test_launch(), std::path::Path::new("/private/engine")),
        );
        assert!(notice.is_none());
        assert_eq!(config.args, untrusted.args);
        assert_eq!(config.env, untrusted.env);
        let launch = test_launch();
        pin_process_config_to_launcher(
            &mut config,
            &launch,
            std::path::Path::new("/private/engine"),
        );
        assert_eq!(config.path, launch.path);
        assert_eq!(config.args, launch.args);
        assert_eq!(config.env, launch.env);
        assert_eq!(config.cwd, PathBuf::from("/private/engine"));
        assert!(config.stderr_file.is_none());
        assert_eq!(config.provider, "openai-compatible");
        assert_eq!(config.model, "local");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn begin(broker: &Broker, now: u64) -> (OpenApproval, mpsc::Receiver<bool>) {
        broker
            .begin_preflight(
                "hoh/model/probe",
                &json!({"baseUrl":"https://example.test","model":"m"}),
                now,
            )
            .unwrap()
    }

    fn deliver_preflight(resolution: Resolution) {
        match resolution {
            Resolution::Preflight { reply, allowed } => {
                assert!(!allowed);
                reply.send(allowed).unwrap();
            }
            Resolution::Engine { .. } => panic!("expected preflight resolution"),
        }
    }

    #[test]
    fn the_engines_approval_text_reaches_the_window_without_a_mask() {
        let url = "https://h.example/p?token=$(touch /x)&n=1#`id`";
        let frame = json!({"method":"approval.pending","params":{
            "humanText": format!("Запустить curl «{url}»?"),
            "reason": format!("Адрес {url}"),
            "details": format!("curl {url}")}});
        assert_eq!(window_frame(frame.clone()), frame);
        // the journal still closes the same text, and says so
        let (journal, nested) = crate::approval::redact_text_checked(&format!("curl {url}"));
        assert!(nested && !journal.contains("touch"), "{journal}");
    }

    #[test]
    fn destroyed_window_rejects_waiter_and_frees_slot() {
        let broker = Broker::new([0x42; 32]).unwrap();
        let (open, receiver) = begin(&broker, 10_000);
        deliver_preflight(
            approval_window_resolution(
                &broker,
                &open.label,
                &tauri::WindowEvent::Destroyed,
                10_000,
            )
            .unwrap(),
        );
        assert!(!receiver.recv_timeout(Duration::from_millis(50)).unwrap());
        let _next = begin(&broker, 10_000);
    }

    #[test]
    fn non_ready_status_cancels_waiter_and_frees_slot() {
        let broker = Broker::new([0x42; 32]).unwrap();
        let (_open, receiver) = begin(&broker, 10_000);
        let (_label, resolution) = cancel_for_status(&broker, false).pop().unwrap();
        deliver_preflight(resolution);
        assert!(!receiver.recv_timeout(Duration::from_millis(50)).unwrap());
        let _next = begin(&broker, 10_000);
    }

    #[test]
    fn expiry_rejects_waiter_and_frees_slot() {
        let broker = Broker::new([0x42; 32]).unwrap();
        let (open, receiver) = begin(&broker, 10_000);
        deliver_preflight(expire_approval(&broker, &open.label, 310_000).unwrap());
        assert!(!receiver.recv_timeout(Duration::from_millis(50)).unwrap());
        let _next = begin(&broker, 310_000);
    }

    #[cfg(unix)]
    #[test]
    fn engine_data_folder_is_owner_only_even_when_it_already_exists() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("hoh-desktop-private-{}", std::process::id()));
        let folder = base.join("engine");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&folder).unwrap();
        assert_eq!(
            std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&base).unwrap();
        create_private_dir(&folder).unwrap();
        assert_eq!(
            std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn making_one_engine_profile_private_does_not_change_its_sibling() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let selected = fixture.path().join("selected");
        let sibling = fixture.path().join("sibling");
        for (profile, marker) in [(&selected, "selected"), (&sibling, "sibling")] {
            std::fs::create_dir(profile).unwrap();
            std::fs::set_permissions(profile, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(profile.join("marker"), marker).unwrap();
        }

        create_private_dir(&selected).unwrap();
        let mode = |path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&selected), 0o700);
        assert_eq!(mode(&sibling), 0o755);
        assert_eq!(
            std::fs::read_to_string(selected.join("marker")).unwrap(),
            "selected"
        );
        assert_eq!(
            std::fs::read_to_string(sibling.join("marker")).unwrap(),
            "sibling"
        );
    }

    #[cfg(unix)]
    #[test]
    fn engine_private_directory_rejects_file_collisions_without_replacing_them() {
        let fixture = tempfile::tempdir().unwrap();
        let blocker = fixture.path().join("blocked");
        std::fs::write(&blocker, "keep existing bytes").unwrap();
        for path in [blocker.clone(), blocker.join("engine")] {
            assert!(create_private_dir(&path).is_err(), "{path:?}");
            assert_eq!(
                std::fs::read_to_string(&blocker).unwrap(),
                "keep existing bytes"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_the_bundled_executable_and_external_profile() {
        let desktop = std::path::Path::new(r"C:\Program Files\Atelier\hoh-desktop.exe");
        assert_eq!(
            bundled_engine_path(desktop),
            std::path::Path::new(r"C:\Program Files\Atelier\hoh.exe"),
        );
        assert_eq!(default_engine_profile(), "window-external");
    }

    #[test]
    fn rules_folder_is_made_real_before_the_engine_and_the_person_see_it() {
        let base = std::env::temp_dir().join(format!("hoh-desktop-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let workspace = Workspace {
            default: base.join("Documents/HoH"),
            config_dir: base.join("config"),
        };
        let mut params = json!({"internet":"ask","folder":workspace::DEFAULT_LABEL});
        let folder = normalize_rules_folder(&mut params, &workspace).unwrap();
        assert_eq!(folder, workspace.default);
        assert!(folder.is_dir());
        assert_eq!(params["folder"], json!(folder));
        let picked = base.join("project");
        std::fs::create_dir_all(&picked).unwrap();
        let mut params = json!({"internet":"public","folder":picked});
        assert_eq!(
            normalize_rules_folder(&mut params, &workspace).unwrap(),
            picked
        );
        for refused in [
            json!("Документы/Другая"),
            json!("/нет/такой/папки"),
            json!(null),
        ] {
            let mut params = json!({"internet":"ask","folder":refused});
            assert!(normalize_rules_folder(&mut params, &workspace).is_err());
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn engine_path_requires_the_real_build_variable() {
        let home = std::path::Path::new("/data/engine");
        assert!(select_engine_launch(None, None, None, home).is_err());
        assert_eq!(
            select_engine_launch(None, Some(OsString::from("/opt/hoh/bin/hoh")), None, home)
                .unwrap(),
            EngineLaunch {
                path: PathBuf::from("/opt/hoh/bin/hoh"),
                args: vec!["--profile".into(), default_engine_profile().into()],
                env: vec![("DSH_HOME".into(), "/data/engine".into())],
                provider: "openai-compatible",
                model: "local",
            }
        );
    }

    #[test]
    fn engine_profile_must_be_one_of_the_window_profiles() {
        let home = std::path::Path::new("/data/engine");
        let launch = |profile| {
            select_engine_launch(
                None,
                Some(OsString::from("/opt/hoh/bin/hoh")),
                profile,
                home,
            )
        };
        for name in ["window", "window-external"] {
            let engine = launch(Some(OsStr::new(name))).expect("allowed window profile");
            assert_eq!(engine.args, ["--profile", name]);
            assert_eq!(engine.provider, "openai-compatible");
        }
        for rejected in ["", "headless", "window --patch file.yml"] {
            let error = launch(Some(OsStr::new(rejected))).expect_err("unsupported profile");
            assert!(error.contains("HOH_WINDOW_PROFILE"), "{error}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(launch(Some(OsStr::from_bytes(&[255]))).is_err());
        }
    }

    #[test]
    fn launch_configuration_keeps_literal_engine_paths_and_profile_data_roots_separate() {
        let fixture = tempfile::tempdir().unwrap();
        let launch = |name, profile: &str| {
            let root = fixture.path().join(name);
            let path = root.join("Engine & Tools").join("hoh");
            let home = root.join("Engine data");
            let launch = select_engine_launch(
                None,
                Some(path.clone().into_os_string()),
                Some(OsStr::new(profile)),
                &home,
            )
            .unwrap();
            assert_eq!(launch.path, path);
            assert_eq!(launch.args, ["--profile", profile]);
            assert_eq!(
                launch.env,
                [("DSH_HOME".into(), home.to_str().unwrap().into())]
            );
            launch
        };
        let local = launch("local profile", "window");
        let external = launch("external profile", "window-external");
        assert_ne!(local.path, external.path);
        assert_ne!(local.env, external.env);
        assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 0);
    }

    #[test]
    fn engine_bundle_is_resolved_beside_the_desktop_binary() {
        let executable = PathBuf::from("bundle").join("hoh-desktop");
        assert_eq!(
            bundled_engine_path(&executable),
            PathBuf::from("bundle").join("hoh")
        );
    }

    #[test]
    fn engine_replay_stub_ignores_the_configured_profile() {
        let home = std::path::Path::new("/data/engine");
        assert_eq!(
            select_engine_launch(
                Some(OsString::from("/tmp/hoh-window-stub")),
                Some(OsString::from("/opt/hoh/bin/hoh")),
                Some(OsStr::new("invalid")),
                home,
            )
            .unwrap(),
            EngineLaunch {
                path: PathBuf::from("/tmp/hoh-window-stub"),
                args: Vec::new(),
                env: Vec::new(),
                provider: "mock",
                model: "mock",
            }
        );
        assert!(select_engine_launch(Some(OsString::new()), None, None, home).is_err());
    }
}
