//! Process configuration and model route persistence shared by the two desktop hosts.
use crate::engine::{Engine, ProcessConfig};
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    io::Write,
    path::PathBuf,
};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ModelRouteUndo {
    pub(crate) profile: String,
    pub(crate) route: Option<Vec<u8>>,
    pub(crate) model: Option<Vec<u8>>,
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
pub(crate) fn remove_atomic(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {
            std::fs::File::open(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?.sync_all()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
pub(crate) fn remove_atomic(path: &std::path::Path) -> std::io::Result<()> {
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

pub(crate) fn restore_file(path: &std::path::Path, previous: Option<&[u8]>) -> std::io::Result<()> {
    match previous {
        Some(bytes) => write_atomic(path, bytes),
        None => remove_atomic(path),
    }
}

pub(crate) fn lock_model_route(path: &std::path::Path) -> std::io::Result<std::fs::File> {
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

pub(crate) fn recover_model_route_pair(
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

pub(crate) fn persist_model_route_pair(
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

pub(crate) fn persist_model_route_pair_with(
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

pub(crate) fn read_optional_file(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// How the native host starts the engine. The real `hoh` needs a window profile and its own
/// data folder; the replay stub (tests only) takes no arguments.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EngineLaunch {
    pub(crate) path: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    /// Provider and model announced in `initialize`; the real engine registers its OpenAI-compatible
    /// provider under this id and takes the model name from its settings afterwards.
    pub(crate) provider: &'static str,
    pub(crate) model: &'static str,
}

#[cfg(any(target_os = "macos", all(test, unix)))]
pub(crate) fn macos_engine_path(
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

pub(crate) fn default_engine_profile() -> &'static str {
    if cfg!(any(target_os = "macos", windows)) {
        "window-external"
    } else {
        "window"
    }
}

pub(crate) fn select_engine_launch(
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
pub(crate) fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

pub(crate) fn bundled_engine_path(executable: &std::path::Path) -> PathBuf {
    executable.with_file_name(format!("hoh{}", std::env::consts::EXE_SUFFIX))
}

pub(crate) fn engine_launch(engine_home: &std::path::Path) -> Result<EngineLaunch, String> {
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

pub(crate) const CONFIG_READ_WARNING: &str = "Atelier could not read engine.json. The file was preserved and the default settings are active.";
pub(crate) const CONFIG_FORMAT_WARNING: &str = "Atelier could not parse engine.json. The file was preserved and the default settings are active.";

pub(crate) fn default_process_config(
    launch: &EngineLaunch,
    engine_home: &std::path::Path,
) -> ProcessConfig {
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
pub(crate) fn load_process_config(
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

pub(crate) fn pin_process_config_to_launcher(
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

pub(crate) fn valid_model_route_address(provider: &str, base_url: &str) -> bool {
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

/// The executor that runs a conversation, as the engine reports it (`hoh/executor/access/get`):
/// `None` for the built-in agent loop, or when the engine cannot tell — then the window asks.
pub(crate) fn session_executor(engine: &Engine, params: &Value) -> Option<String> {
    let session_id = params["sessionId"].as_str()?;
    let answer = engine
        .request(
            "hoh/executor/access/get",
            json!({ "executor": crate::approval::MAIN_WINDOW_EXECUTOR, "sessionId": session_id }),
        )
        .ok()?;
    answer["session"]["executor"].as_str().map(str::to_owned)
}

pub(crate) fn checked_session_storage(path: &std::path::Path) -> Result<PathBuf, String> {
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

pub(crate) fn load_window_config(
    launch: &EngineLaunch,
    engine_home: &std::path::Path,
    path: &std::path::Path,
) -> (ProcessConfig, Option<&'static str>, PathBuf) {
    let profile_name = launch
        .args
        .windows(2)
        .find(|pair| pair[0] == "--profile")
        .map_or("window", |pair| pair[1].as_str());
    let model_settings_path = engine_home
        .join("profiles")
        .join(profile_name)
        .join("model-settings.json");
    let defaults = default_process_config(launch, engine_home);
    let recovery = lock_model_route(path)
        .and_then(|_guard| recover_model_route_pair(path, &model_settings_path));
    let (config, config_notice) = match recovery {
        Ok(recovered) => {
            let (config, notice) = load_process_config(path, defaults);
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
    (config, config_notice, model_settings_path)
}
