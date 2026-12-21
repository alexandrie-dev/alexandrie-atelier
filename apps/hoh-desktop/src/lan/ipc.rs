use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};
#[cfg(feature = "desktop")]
use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, ipc::Channel};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    task::JoinHandle,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

use super::{
    Result,
    host::{self, DeviceView, Sharing, browser},
    network::{self, Interface},
    relay::{Event, Relay},
    storage::{CLIENT_PROFILE, Store},
    tls,
    transport::{self, CONNECT_TIMEOUT, Frame, Invitation, MAX_CLIENT_FRAME},
};

#[cfg(feature = "electron")]
mod electron;

#[cfg(feature = "desktop")]
const CLIENT_WINDOW: &str = "lan-client";
const MAX_CLIENT_SOCKETS: usize = 6;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientProfile {
    address: Ipv4Addr,
    host_ca: Vec<u8>,
    identity: tls::Identity,
}

#[derive(Default)]
struct ClientState {
    profile: Option<Arc<ClientProfile>>,
    // Electron keeps this value in the main process. It distinguishes late
    // callbacks from a previous client window, even on the same host.
    window_key: Option<String>,
    sockets: HashMap<String, ClientSocket>,
}

struct ClientSocket {
    task: JoinHandle<()>,
    outgoing: mpsc::Sender<Frame>,
    processing: Arc<Mutex<Processing>>,
}

#[derive(Default)]
struct Processing {
    sequence: u32,
    ack: Option<oneshot::Sender<()>>,
}

impl Drop for ClientSocket {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Lan {
    store: Store,
    sharing: Mutex<Option<Sharing>>,
    relay: Arc<Relay>,
    client: Mutex<ClientState>,
    client_transition: tokio::sync::Mutex<()>,
    budget: Arc<Semaphore>,
}

impl Lan {
    pub fn new(app_data: &Path) -> Self {
        Self {
            store: Store::new(app_data),
            sharing: Mutex::default(),
            relay: Arc::new(Relay::default()),
            client: Mutex::default(),
            client_transition: tokio::sync::Mutex::default(),
            budget: Arc::new(Semaphore::new(4 * 1024 * 1024)),
        }
    }

    fn sharing(&self) -> MutexGuard<'_, Option<Sharing>> {
        self.sharing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn client(&self) -> MutexGuard<'_, ClientState> {
        self.client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn client_for(&self, key: Option<&str>) -> Result<MutexGuard<'_, ClientState>> {
        let client = self.client();
        if client.window_key.as_deref() != key {
            return Err("The connected Atelier window closed.".into());
        }
        Ok(client)
    }

    fn forget_window(&self) {
        *self.client() = ClientState::default();
    }

    pub fn shutdown(&self) {
        self.sharing().take();
        self.forget_window();
    }

    fn status(&self, invitation: Option<String>, browser_link: Option<String>) -> Result<Settings> {
        let mut sharing = self.sharing();
        if sharing
            .as_ref()
            .is_some_and(|host| host.interface().is_none())
        {
            sharing.take();
        }
        let interfaces = network::interfaces()?;
        let devices = match sharing.as_ref() {
            Some(host) => host.devices(),
            None => host::saved_devices(&self.store)?,
        };
        Ok(Settings {
            interfaces,
            sharing: sharing.as_ref().and_then(Sharing::interface).cloned(),
            invitation_open: sharing.as_ref().is_some_and(Sharing::invite_open),
            invitation,
            browser: sharing
                .as_ref()
                .and_then(|host| host.browser_status(browser_link)),
            devices,
            saved_host: self
                .store
                .read::<ClientProfile>(CLIENT_PROFILE)?
                .map(|profile| profile.address),
            client_open: self.client().profile.is_some(),
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum SettingsAction {
    Status,
    Start {
        interface: String,
        address: Ipv4Addr,
    },
    Stop,
    Invite,
    CancelInvite,
    InviteBrowser,
    CancelBrowserInvite,
    Revoke {
        id: String,
    },
    Pair {
        address: Ipv4Addr,
        token: String,
        name: String,
    },
    Connect,
    Forget,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    interfaces: Vec<Interface>,
    sharing: Option<Interface>,
    invitation_open: bool,
    invitation: Option<String>,
    browser: Option<browser::Status>,
    devices: Vec<DeviceView>,
    saved_host: Option<Ipv4Addr>,
    client_open: bool,
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn lan_settings(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
    action: SettingsAction,
) -> std::result::Result<Settings, String> {
    main_only(&window)?;
    settings_action(Windows::Tauri(window), &state, action)
        .await
        .map_err(|error| error.to_string())
}

enum Windows {
    #[cfg(feature = "desktop")]
    Tauri(WebviewWindow),
    #[cfg(feature = "electron")]
    Electron,
}

impl Windows {
    fn browser_assets(&self) -> browser::Assets {
        match self {
            #[cfg(feature = "desktop")]
            Self::Tauri(window) => {
                let resolver = window.app_handle().asset_resolver();
                Arc::new(move |name| {
                    let asset = resolver.get(name.to_owned())?;
                    // Tauri falls back to index.html for missing assets.
                    if name != "index.html" && asset.mime_type().starts_with("text/html") {
                        return None;
                    }
                    Some(asset.bytes().to_vec())
                })
            }
            #[cfg(feature = "electron")]
            Self::Electron => {
                let dist = std::env::var_os("HOH_BUILD_DIR")
                    .and_then(|root| Path::new(&root).join("ui/dist").canonicalize().ok());
                Arc::new(move |name| {
                    let root = dist.as_ref()?;
                    let file = root.join(name).canonicalize().ok()?;
                    if !file.starts_with(root) {
                        return None;
                    }
                    std::fs::read(file).ok()
                })
            }
        }
    }

    async fn open(&self, state: &Lan, profile: ClientProfile) -> Result<()> {
        match self {
            #[cfg(feature = "desktop")]
            Self::Tauri(window) => open_window(window, state, profile).await,
            #[cfg(feature = "electron")]
            Self::Electron => {
                let key = hoh_protocol::approval::hex(&super::random::<16>()?);
                *state.client() = ClientState {
                    profile: Some(Arc::new(profile)),
                    window_key: Some(key),
                    ..ClientState::default()
                };
                Ok(())
            }
        }
    }

    fn focus_existing(&self, _state: &Lan) -> Result<bool> {
        match self {
            #[cfg(feature = "desktop")]
            Self::Tauri(window) => {
                if let Some(remote) = window.get_webview_window(CLIENT_WINDOW) {
                    remote.set_focus()?;
                    return Ok(true);
                }
                Ok(false)
            }
            // Electron performs native window operations in its main process
            // after receiving a successful settings response.
            #[cfg(feature = "electron")]
            Self::Electron => Ok(_state.client().profile.is_some()),
        }
    }

    fn close(&self) -> Result<()> {
        match self {
            #[cfg(feature = "desktop")]
            Self::Tauri(window) => {
                if let Some(remote) = window.get_webview_window(CLIENT_WINDOW) {
                    remote.destroy()?;
                }
            }
            #[cfg(feature = "electron")]
            Self::Electron => (),
        }
        Ok(())
    }
}

async fn settings_action(
    windows: Windows,
    state: &Lan,
    action: SettingsAction,
) -> Result<Settings> {
    let mut invitation = None;
    let mut browser_link = None;
    match action {
        SettingsAction::Status => (),
        SettingsAction::Start { interface, address } => {
            let link = network::interfaces()?
                .into_iter()
                .find(|adapter| adapter.name == interface && adapter.address == address)
                .ok_or("Choose an active LAN interface.")?;
            let mut sharing = state.sharing();
            if sharing.as_ref().and_then(Sharing::interface) != Some(&link) {
                if sharing.is_some() {
                    return Err("Turn off LAN sharing before changing interfaces.".into());
                }
                *sharing = Some(Sharing::start(
                    state.store.clone(),
                    link,
                    state.relay.clone(),
                    windows.browser_assets(),
                )?);
            }
        }
        SettingsAction::Stop => {
            state.sharing().take();
        }
        SettingsAction::Invite => {
            invitation = Some(
                state
                    .sharing()
                    .as_mut()
                    .ok_or("Enable LAN sharing first.")?
                    .invite()?,
            );
        }
        SettingsAction::CancelInvite => {
            if let Some(sharing) = state.sharing().as_mut() {
                sharing.cancel_invite();
            }
        }
        SettingsAction::InviteBrowser => {
            browser_link = Some(
                state
                    .sharing()
                    .as_mut()
                    .ok_or("Enable LAN sharing first.")?
                    .invite_browser()?,
            );
        }
        SettingsAction::CancelBrowserInvite => {
            if let Some(sharing) = state.sharing().as_ref() {
                sharing.cancel_browser_invite();
            }
        }
        SettingsAction::Revoke { id } => {
            if let Some(sharing) = state.sharing().as_ref() {
                sharing.revoke(&id)?;
            } else {
                host::revoke_saved_device(&state.store, &id)?;
            }
        }
        SettingsAction::Pair {
            address,
            token,
            name,
        } => {
            let _transition = state.client_transition.lock().await;
            if state.client().profile.is_some() {
                return Err("Close the connected Atelier window before pairing.".into());
            }
            if name.trim().is_empty()
                || name.trim().len() > 80
                || name.chars().any(char::is_control)
            {
                return Err("Enter a device name of up to 80 bytes.".into());
            }
            let token = Zeroizing::new(token);
            let invitation = Invitation::parse(&token, address)?;
            let link = network::route(address)?;
            let (ca, identity) = tls::device_identity()?;
            transport::submit_enrollment(&link, &invitation, ca, &identity, name).await?;
            let profile = ClientProfile {
                address,
                host_ca: invitation.ca_der()?,
                identity,
            };
            probe_host(&profile).await?;
            state.store.write(CLIENT_PROFILE, &profile)?;
            windows.open(state, profile).await?;
        }
        SettingsAction::Connect => {
            let _transition = state.client_transition.lock().await;
            if windows.focus_existing(state)? {
                return state.status(None, None);
            }
            let profile = state
                .store
                .read::<ClientProfile>(CLIENT_PROFILE)?
                .ok_or("Pair with an Atelier host first.")?;
            probe_host(&profile).await?;
            windows.open(state, profile).await?;
        }
        SettingsAction::Forget => {
            let _transition = state.client_transition.lock().await;
            state.store.forget_client()?;
            state.forget_window();
            windows.close()?;
        }
    }
    state.status(invitation, browser_link)
}

async fn probe_host(profile: &ClientProfile) -> Result<()> {
    let link = network::route(profile.address)?;
    let config = tls::client_config(&profile.host_ca, Some(&profile.identity))?;
    let mut socket = transport::connect_control(&link, profile.address, config).await?;
    let _ = timeout(CONNECT_TIMEOUT, socket.close(None)).await;
    Ok(())
}

#[cfg(feature = "desktop")]
async fn open_window(window: &WebviewWindow, state: &Lan, profile: ClientProfile) -> Result<()> {
    let address = profile.address;
    let profile = Arc::new(profile);
    state.client().profile = Some(profile.clone());
    let app = window.app_handle().clone();
    let caller = app.clone();
    let (built, result) = oneshot::channel();
    let start = app.run_on_main_thread(move || {
        let assets = caller.asset_resolver();
        let remote =
            WebviewWindowBuilder::new(&caller, CLIENT_WINDOW, WebviewUrl::App("index.html".into()))
                .title(format!("Atelier — {address}"))
                .inner_size(1200.0, 800.0)
                .min_inner_size(400.0, 360.0)
                .disable_drag_drop_handler()
                .incognito(true)
                .on_navigation(move |url| {
                    crate::native::main_navigation_allowed(url, false, |path| {
                        assets.get(path.trim_start_matches('/').into()).is_some()
                    })
                })
                .on_new_window(|_, _| crate::native::deny_new_window())
                .build();
        let outcome = remote.map(|remote| {
            let app = remote.app_handle().clone();
            remote.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    let state = app.state::<Lan>();
                    let mut client = state.client();
                    if client
                        .profile
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &profile))
                    {
                        *client = ClientState::default();
                    }
                }
            });
        });
        let _ = built.send(outcome);
    });
    if let Err(error) = start {
        state.forget_window();
        return Err(error.into());
    }
    match result.await {
        Ok(Ok(())) => Ok(()),
        _ => {
            state.forget_window();
            Err("Could not open the connected Atelier window.".into())
        }
    }
}

#[cfg(feature = "desktop")]
fn main_only(window: &WebviewWindow) -> std::result::Result<(), String> {
    (window.label() == "main")
        .then_some(())
        .ok_or_else(|| "LAN sharing is managed on the host.".into())
}

#[cfg(feature = "desktop")]
fn client_only(window: &WebviewWindow) -> std::result::Result<(), String> {
    (window.label() == CLIENT_WINDOW)
        .then_some(())
        .ok_or_else(|| "This is not the connected Atelier window.".into())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lan_host_watch(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
    events: Channel<Event>,
) -> std::result::Result<(), String> {
    main_only(&window)?;
    state
        .relay
        .attach(Arc::new(move |event| Ok(events.send(event)?)));
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum PipeAction {
    Send { text: String },
    Processed { sequence: u32 },
    Close,
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lan_host_pipe(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
    connection: String,
    action: PipeAction,
) -> std::result::Result<(), String> {
    main_only(&window)?;
    host_pipe(&state, &connection, action)
}

fn host_pipe(state: &Lan, connection: &str, action: PipeAction) -> std::result::Result<(), String> {
    match action {
        PipeAction::Send { text } => state
            .relay
            .send(connection, text)
            .map_err(|error| error.to_string())?,
        PipeAction::Processed { sequence } => state.relay.processed(connection, sequence),
        PipeAction::Close => state.relay.drop_connection(connection),
    }
    Ok(())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lan_client_address(window: WebviewWindow, state: tauri::State<'_, Lan>) -> Option<Ipv4Addr> {
    client_only(&window).ok()?;
    state
        .client()
        .profile
        .as_ref()
        .map(|profile| profile.address)
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ClientEvent {
    Frame { sequence: u32, text: String },
    Close,
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn lan_client_watch(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
    events: Channel<ClientEvent>,
) -> std::result::Result<String, String> {
    client_only(&window)?;
    client_watch(&state, None, move |event| Ok(events.send(event)?))
        .await
        .map_err(|error| error.to_string())
}

async fn client_watch(
    state: &Lan,
    window_key: Option<&str>,
    send: impl Fn(ClientEvent) -> Result<()> + Send + 'static,
) -> Result<String> {
    let _transition = state.client_transition.lock().await;
    let profile = {
        let mut client = state.client_for(window_key)?;
        client
            .sockets
            .retain(|_, socket| !socket.task.is_finished());
        if client.sockets.len() >= MAX_CLIENT_SOCKETS {
            return Err("Too many connections to this Atelier host.".into());
        }
        client.profile.clone().ok_or("No paired Atelier profile.")?
    };
    let link = network::route(profile.address)?;
    let config = tls::client_config(&profile.host_ca, Some(&profile.identity))?;
    let mut socket = transport::connect_control(&link, profile.address, config).await?;
    let mut client = state.client();
    if !client
        .profile
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, &profile))
    {
        return Err("The connected Atelier window closed.".into());
    }
    let connection = hoh_protocol::approval::hex(&super::random::<16>()?);
    let (outgoing, mut incoming) = mpsc::channel::<Frame>(24);
    let processing = Arc::new(Mutex::new(Processing::default()));
    let event_processing = processing.clone();
    let task = tokio::spawn(async move {
        let mut network_check = tokio::time::interval(std::time::Duration::from_secs(3));
        let lifetime = sleep(transport::MAX_CONNECTION_TIME);
        tokio::pin!(lifetime);
        loop {
            tokio::select! {
                _ = &mut lifetime => break,
                _ = network_check.tick() => if !link.active() { break; },
                frame = incoming.recv() => {
                    let Some(frame) = frame else { break };
                    if transport::send_frame(&mut socket, frame).await.is_err() { break; }
                }
                text = transport::text_frame(&mut socket) => {
                    let Ok(text) = text else { break };
                    let (sequence, received) = {
                        let mut processing = event_processing.lock().unwrap_or_else(|error| error.into_inner());
                        let Some(sequence) = processing.sequence.checked_add(1) else { break };
                        let (ack, received) = oneshot::channel();
                        *processing = Processing { sequence, ack: Some(ack) };
                        (sequence, received)
                    };
                    if send(ClientEvent::Frame { sequence, text }).is_err()
                        || !matches!(timeout(CONNECT_TIMEOUT, received).await, Ok(Ok(()))) { break; }
                }
            }
        }
        let _ = send(ClientEvent::Close);
    });
    client.sockets.insert(
        connection.clone(),
        ClientSocket {
            task,
            outgoing,
            processing,
        },
    );
    Ok(connection)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lan_client_pipe(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
    connection: String,
    action: PipeAction,
) -> std::result::Result<(), String> {
    client_only(&window)?;
    client_pipe(&state, None, &connection, action)
}

fn client_pipe(
    state: &Lan,
    window_key: Option<&str>,
    connection: &str,
    action: PipeAction,
) -> std::result::Result<(), String> {
    let mut client = state
        .client_for(window_key)
        .map_err(|error| error.to_string())?;
    if matches!(action, PipeAction::Close) {
        client.sockets.remove(connection);
        return Ok(());
    }
    let socket = client
        .sockets
        .get(connection)
        .ok_or("Atelier LAN connection closed.")?;
    match action {
        PipeAction::Send { text } => {
            transport::queue(&socket.outgoing, &state.budget, text, MAX_CLIENT_FRAME)
                .map_err(|error| error.to_string())
        }
        PipeAction::Processed { sequence } => {
            let mut processing = socket
                .processing
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if processing.sequence == sequence
                && let Some(ack) = processing.ack.take()
            {
                let _ = ack.send(());
            }
            Ok(())
        }
        PipeAction::Close => unreachable!(),
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn lan_client_disconnect(
    window: WebviewWindow,
    state: tauri::State<'_, Lan>,
) -> std::result::Result<(), String> {
    client_only(&window)?;
    state.forget_window();
    window.destroy().map_err(|error| error.to_string())
}
