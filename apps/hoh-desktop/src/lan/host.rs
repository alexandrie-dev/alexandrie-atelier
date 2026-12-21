use hyper::StatusCode;
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    net::{IpAddr, SocketAddrV4},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_rustls::TlsAcceptor;

pub(super) mod browser;

use super::{
    Result,
    network::Interface,
    relay::Relay,
    storage::{HOST_PROFILE, Store},
    tls::{self, Identity},
    transport::{self, CONNECT_TIMEOUT, CONTROL_PORT, Enrollment, Invitation, PAIR_TTL},
};

const MAX_DEVICES: usize = 12;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceView {
    id: String,
    name: String,
    paired_at: i64,
    expires_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    view: DeviceView,
    ca: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    authority: Identity,
    devices: Vec<Device>,
}

struct Registry {
    profile: Profile,
    browsers: Option<browser::Sessions>,
    control: Option<Arc<ServerConfig>>,
    browser_invite: Option<InvitationGate>,
}

impl Registry {
    fn views(&self) -> impl Iterator<Item = &DeviceView> {
        self.profile
            .devices
            .iter()
            .map(|d| &d.view)
            .chain(self.browsers.iter().flat_map(|b| &b.devices))
    }

    fn new_device(&self, id: String, name: &str) -> Option<DeviceView> {
        if self.views().count() >= MAX_DEVICES || self.views().any(|device| device.id == id) {
            return None;
        }
        let paired_at = OffsetDateTime::now_utc().unix_timestamp();
        Some(DeviceView {
            id,
            name: name.into(),
            paired_at,
            expires_at: paired_at + tls::DEVICE_DAYS * 86400,
        })
    }
}

struct Runtime {
    // Hold the profile lease until all listener tasks and their children are dropped.
    _lock: File,
    store: Store,
    registry: Mutex<Registry>,
    identity: Identity,
    changed: watch::Sender<()>,
    relay: Arc<Relay>,
    link: Interface,
    active: AtomicBool,
}

pub struct Sharing {
    runtime: Arc<Runtime>,
    control: JoinHandle<()>,
    pairing: Option<Pairing>,
    browser: Option<browser::Server>,
    assets: browser::Assets,
}

struct Pairing {
    gate: Arc<InvitationGate>,
    task: JoinHandle<()>,
}

impl Drop for Pairing {
    fn drop(&mut self) {
        self.gate.available.store(false, Ordering::Release);
        self.task.abort();
    }
}

struct InvitationGate {
    digest: [u8; 32],
    until: Instant,
    available: AtomicBool,
}

impl InvitationGate {
    fn open(&self) -> bool {
        self.available.load(Ordering::Acquire) && Instant::now() < self.until
    }

    fn accepts(&self, secret: &str) -> bool {
        self.open()
            && transport::secret_digest(secret)
                .is_some_and(|digest| bool::from(self.digest.ct_eq(&digest)))
    }
}

impl Sharing {
    pub fn start(
        store: Store,
        link: Interface,
        relay: Arc<Relay>,
        assets: browser::Assets,
    ) -> Result<Self> {
        if !relay.attached() {
            return Err("The Atelier host is still starting.".into());
        }
        if !link.active() {
            return Err("The selected network interface is unavailable.".into());
        }
        let listener = link
            .listen(CONTROL_PORT)
            .map_err(|_| "Could not listen on the selected LAN interface and port.")?;
        let runtime = Runtime::load(store, link, relay)?;
        let control = tokio::spawn(control_listener(runtime.clone(), listener));
        let mut sharing = Self {
            runtime,
            control,
            pairing: None,
            browser: None,
            assets,
        };
        if sharing.runtime.has_browser() {
            // A busy browser port must not prevent native devices from connecting.
            // The user can retry in LAN settings.
            let _ = sharing.start_browser();
        }
        Ok(sharing)
    }

    pub fn interface(&self) -> Option<&Interface> {
        (!self.control.is_finished() && self.runtime.active.load(Ordering::Acquire))
            .then_some(&self.runtime.link)
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        self.runtime.registry().views().cloned().collect()
    }

    pub fn invite(&mut self) -> Result<String> {
        let link = self.interface().ok_or("Enable LAN sharing first.")?;
        let listener = link
            .listen(0)
            .map_err(|_| "Could not open the local pairing endpoint.")?;
        let address = SocketAddrV4::new(link.address, listener.local_addr()?.port());
        let (token, digest) = Invitation::issue(
            link.address,
            address.port(),
            &self.runtime.registry().profile.authority.cert,
        )?;
        let config = tls::server_config(&self.runtime.identity, None)?;
        self.cancel_invite();
        let gate = Arc::new(InvitationGate {
            digest,
            until: Instant::now() + PAIR_TTL,
            available: AtomicBool::new(true),
        });
        let task = tokio::spawn(pair_listener(
            self.runtime.clone(),
            listener,
            config,
            address,
            gate.clone(),
        ));
        self.pairing = Some(Pairing { gate, task });
        Ok(token)
    }

    pub fn invite_open(&self) -> bool {
        self.pairing
            .as_ref()
            .is_some_and(|pair| !pair.task.is_finished() && pair.gate.open())
    }

    pub fn cancel_invite(&mut self) {
        self.pairing.take();
    }

    pub fn revoke(&self, id: &str) -> Result<()> {
        self.runtime.revoke(id)
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        self.runtime.active.store(false, Ordering::Release);
        self.cancel_invite();
        self.browser.take();
        self.control.abort();
    }
}

pub fn saved_devices(store: &Store) -> Result<Vec<DeviceView>> {
    let Some(profile) = store.read::<Profile>(HOST_PROFILE)? else {
        return Ok(Vec::new());
    };
    let browsers = browser::Sessions::load(store, &profile.authority).ok();
    Ok(profile
        .devices
        .into_iter()
        .map(|device| device.view)
        .chain(browsers.into_iter().flat_map(|b| b.devices))
        .collect())
}

pub fn revoke_saved_device(store: &Store, id: &str) -> Result<()> {
    let _lock = store.host_lock()?;
    if let Some(mut profile) = store.read::<Profile>(HOST_PROFILE)? {
        if id.starts_with("browser-") {
            return browser::Sessions::load(store, &profile.authority)?.revoke(store, id);
        }
        profile.devices.retain(|device| device.view.id != id);
        store.write(HOST_PROFILE, &profile)?;
    }
    Ok(())
}

impl Runtime {
    fn load(store: Store, link: Interface, relay: Arc<Relay>) -> Result<Arc<Self>> {
        let lock = store.host_lock()?;
        let profile: Profile = match store.read(HOST_PROFILE)? {
            Some(profile) => profile,
            None => {
                let profile = Profile {
                    authority: tls::host_authority()?,
                    devices: Vec::new(),
                };
                store.write(HOST_PROFILE, &profile)?;
                profile
            }
        };
        let identity = tls::server_identity(&profile.authority, link.address)?;
        let control =
            tls::control_config(&identity, profile.devices.iter().map(|device| &device.ca))?;
        // A broken browser store must not lock users out of their native devices.
        // Keep it unavailable until repaired, never replace it with an empty file.
        let browsers = browser::Sessions::load(&store, &profile.authority).ok();
        Ok(Arc::new(Self {
            _lock: lock,
            store,
            registry: Mutex::new(Registry {
                profile,
                browsers,
                control,
                browser_invite: None,
            }),
            identity,
            relay,
            link,
            changed: watch::channel(()).0,
            active: AtomicBool::new(true),
        }))
    }

    fn revoke(&self, id: &str) -> Result<()> {
        let mut registry = self.registry();
        if id.starts_with("browser-") {
            registry
                .browsers
                .as_mut()
                .ok_or(browser::STORE_ERROR)?
                .revoke(&self.store, id)?;
            self.changed.send_replace(());
            return Ok(());
        }
        let Some(index) = registry
            .profile
            .devices
            .iter()
            .position(|device| device.view.id == id)
        else {
            return Ok(());
        };
        let removed = registry.profile.devices.remove(index);
        if let Err(error) = self.save_registry(&mut registry) {
            registry.profile.devices.insert(index, removed);
            return Err(error);
        }
        Ok(())
    }
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn save_registry(&self, registry: &mut Registry) -> Result<()> {
        let control = tls::control_config(
            &self.identity,
            registry.profile.devices.iter().map(|device| &device.ca),
        )?;
        self.store.write(HOST_PROFILE, &registry.profile)?;
        registry.control = control;
        self.changed.send_replace(());
        Ok(())
    }

    fn enroll(&self, mut enrollment: Enrollment, gate: &InvitationGate) -> StatusCode {
        if !gate.accepts(&enrollment.secret) {
            return StatusCode::FORBIDDEN;
        }
        let name = enrollment.name.trim();
        if name.is_empty()
            || name.len() > 80
            || name.chars().any(|ch| {
                ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            || tls::verify_device(&enrollment.ca, &enrollment.cert).is_err()
        {
            return StatusCode::BAD_REQUEST;
        }
        let mut registry = self.registry();
        if !self.active.load(Ordering::Acquire) || !gate.open() {
            return StatusCode::FORBIDDEN;
        }
        let id = tls::fingerprint(&enrollment.cert);
        let Some(view) = registry.new_device(id, name) else {
            return StatusCode::CONFLICT;
        };
        registry.profile.devices.push(Device {
            view,
            ca: std::mem::take(&mut enrollment.ca),
        });
        if self.save_registry(&mut registry).is_err() {
            registry.profile.devices.pop();
            return StatusCode::CONFLICT;
        }
        gate.available.store(false, Ordering::Release);
        StatusCode::CREATED
    }

    fn allows(&self, fingerprint: &str) -> bool {
        self.active.load(Ordering::Acquire)
            && self.registry().views().any(|device| {
                device.id == fingerprint
                    && device.expires_at > OffsetDateTime::now_utc().unix_timestamp()
            })
    }
}

async fn control_listener(host: Arc<Runtime>, listener: TcpListener) {
    let mut connections = JoinSet::new();
    let mut network_check = tokio::time::interval(Duration::from_secs(3));
    loop {
        tokio::select! {
            _ = network_check.tick() => {
                if !host.link.active() { break; }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => (),
            incoming = listener.accept() => match incoming {
                Ok((socket, peer)) => {
                    if connections.len() < 12 && matches!(peer.ip(), IpAddr::V4(ip) if host.link.admits(ip)) {
                        connections.spawn(control_connection(host.clone(), socket));
                    }
                }
                Err(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    }
    host.active.store(false, Ordering::Release);
    host.changed.send_replace(());
}

async fn pair_listener(
    host: Arc<Runtime>,
    listener: TcpListener,
    config: Arc<ServerConfig>,
    address: SocketAddrV4,
    gate: Arc<InvitationGate>,
) {
    let mut requests = JoinSet::new();
    let mut registry_changes = host.changed.subscribe();
    loop {
        tokio::select! {
            _ = sleep_until(gate.until) => break,
            _ = registry_changes.changed() => {
                if !gate.open() || !host.active.load(Ordering::Acquire) { break; }
            }
            Some(_) = requests.join_next(), if !requests.is_empty() => {
                if !gate.open() { break; }
            }
            incoming = listener.accept() => {
                let Ok((socket, peer)) = incoming else { break };
                if !host.active.load(Ordering::Acquire) || !gate.open() { break; }
                if requests.len() < 4 && matches!(peer.ip(), IpAddr::V4(ip) if host.link.admits(ip)) && host.link.active() {
                    let (host, gate) = (host.clone(), gate.clone());
                    requests.spawn(transport::pair_exchange(socket, config.clone(), address, move |request| host.enroll(request, &gate)));
                }
            }
        }
    }
    drop(listener);
    // A successful enrollment flipped the gate before writing the 201 response.
    // Let that bounded HTTP exchange finish after taking the listening socket offline.
    let _ = timeout(CONNECT_TIMEOUT, async {
        while requests.join_next().await.is_some() {}
    })
    .await;
}

async fn control_connection(host: Arc<Runtime>, stream: TcpStream) {
    let config = host.registry().control.clone();
    let Some(config) = config.filter(|_| host.relay.attached()) else {
        return;
    };
    let Ok(Ok(stream)) = timeout(CONNECT_TIMEOUT, TlsAcceptor::from(config).accept(stream)).await
    else {
        return;
    };
    let Some(cert) = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
    else {
        return;
    };
    let id = tls::fingerprint(cert.as_ref());
    if !host.allows(&id) {
        return;
    }
    let address = SocketAddrV4::new(host.link.address, CONTROL_PORT);
    let Ok(socket) = transport::accept_control(stream, address).await else {
        return;
    };
    relay_connection(host, id, socket).await;
}

async fn relay_connection<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    host: Arc<Runtime>,
    id: String,
    mut socket: tokio_tungstenite::WebSocketStream<S>,
) {
    let mut changed = host.changed.subscribe();
    if !host.allows(&id) {
        return;
    }
    let Ok((connection, mut outgoing)) = host.relay.open() else {
        return;
    };
    let revoked = async { while host.allows(&id) && changed.changed().await.is_ok() {} };
    let relay = async {
        loop {
            tokio::select! {
                frame = outgoing.recv() => {
                    let Some(frame) = frame.filter(|_| host.allows(&id)) else { break };
                    if transport::send_frame(&mut socket, frame).await.is_err() { break; }
                }
                text = transport::text_frame(&mut socket) => {
                    let Ok(text) = text else { break };
                    if !host.allows(&id) { break; }
                    let Ok(waiting) = host.relay.receive(&connection.id, text) else { break };
                    if !matches!(timeout(CONNECT_TIMEOUT, waiting).await, Ok(Ok(()))) { break; }
                }
            }
        }
    };
    tokio::select! {
        biased;
        _ = revoked => (),
        _ = sleep(transport::MAX_CONNECTION_TIME) => (),
        _ = relay => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::relay::Event;
    use futures_util::{SinkExt, StreamExt};
    use rustls::{ClientConfig, pki_types::ServerName};
    use std::{net::Ipv4Addr, num::NonZeroU32};
    use tokio::sync::mpsc;
    use tokio_rustls::{TlsConnector, client::TlsStream};
    use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

    pub(super) const HOST_IP: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 21);

    pub(super) async fn loopback() -> TcpListener {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap()
    }

    pub(super) async fn connect_tls(
        listener: &TcpListener,
        name: Ipv4Addr,
        config: Arc<ClientConfig>,
    ) -> Result<TlsStream<TcpStream>> {
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).await?;
        Ok(TlsConnector::from(config)
            .connect(ServerName::IpAddress(IpAddr::V4(name).into()), tcp)
            .await?)
    }

    async fn control(
        host: &Arc<Runtime>,
        ca: &[u8],
        identity: Option<&Identity>,
    ) -> Result<WebSocketStream<TlsStream<TcpStream>>> {
        let listener = Arc::new(loopback().await);
        let server_listener = listener.clone();
        let runtime = host.clone();
        tokio::spawn(async move {
            let (socket, _) = server_listener.accept().await.unwrap();
            control_connection(runtime, socket).await;
        });
        let stream = connect_tls(&listener, HOST_IP, tls::client_config(ca, identity)?).await?;
        Ok(client_async(
            format!("wss://{HOST_IP}:{CONTROL_PORT}/atelier/v1/control"),
            stream,
        )
        .await?
        .0)
    }

    async fn enroll(
        host: &Arc<Runtime>,
        gate: &Arc<InvitationGate>,
        trusted_ca: &[u8],
        reference_ip: Ipv4Addr,
        request: &Enrollment,
    ) -> Result<StatusCode> {
        let listener = Arc::new(loopback().await);
        let address = SocketAddrV4::new(HOST_IP, listener.local_addr()?.port());
        let tls = tls::server_config(&host.identity, None)?;
        let (listener_task, host, gate) = (listener.clone(), host.clone(), gate.clone());
        tokio::spawn(async move {
            let (socket, _) = listener_task.accept().await.unwrap();
            transport::pair_exchange(socket, tls, address, move |request| {
                host.enroll(request, &gate)
            })
            .await;
        });
        let stream = connect_tls(
            &listener,
            reference_ip,
            tls::client_config(trusted_ca, None)?,
        )
        .await?;
        transport::post_enrollment(stream, address, request).await
    }

    #[tokio::test]
    async fn https_enrollment_pins_host_and_mtls_requires_an_active_device() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path());
        let link = Interface::from_address(
            "test".into(),
            HOST_IP,
            Ipv4Addr::new(255, 255, 255, 0),
            NonZeroU32::MIN,
        )
        .unwrap();
        let relay = Arc::new(Relay::default());
        let (events, mut observed) = mpsc::unbounded_channel();
        relay.attach(Arc::new(move |event| Ok(events.send(event)?)));
        let host = Runtime::load(store.clone(), link.clone(), relay.clone()).unwrap();
        let ca = host.registry().profile.authority.cert.clone();
        let untrusted = tls::host_authority().unwrap();
        let (token, digest) = Invitation::issue(HOST_IP, 50001, &ca).unwrap();
        assert!(Invitation::parse(&token, Ipv4Addr::new(192, 168, 1, 22)).is_err());
        let invitation = Invitation::parse(&token, HOST_IP).unwrap();
        let gate = Arc::new(InvitationGate {
            digest,
            until: Instant::now() + PAIR_TTL,
            available: AtomicBool::new(true),
        });
        let (device_ca, device) = tls::device_identity().unwrap();
        let enrollment = invitation.enrollment("Laptop".into(), device_ca.clone(), &device);
        assert!(
            enroll(&host, &gate, &untrusted.cert, HOST_IP, &enrollment)
                .await
                .is_err()
        );
        assert!(
            enroll(
                &host,
                &gate,
                &ca,
                Ipv4Addr::new(192, 168, 1, 22),
                &enrollment
            )
            .await
            .is_err()
        );
        let expired = Arc::new(InvitationGate {
            digest,
            until: Instant::now(),
            available: AtomicBool::new(true),
        });
        assert_eq!(
            enroll(&host, &expired, &ca, HOST_IP, &enrollment)
                .await
                .unwrap(),
            StatusCode::FORBIDDEN
        );
        assert!(control(&host, &ca, Some(&device)).await.is_err());
        let bad_token = Enrollment {
            name: "Laptop".into(),
            ca: device_ca,
            cert: device.cert.clone(),
            secret: "A".repeat(43),
        };
        assert_eq!(
            enroll(&host, &gate, &ca, HOST_IP, &bad_token)
                .await
                .unwrap(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            enroll(&host, &gate, &ca, HOST_IP, &enrollment)
                .await
                .unwrap(),
            StatusCode::CREATED
        );
        assert_eq!(
            enroll(&host, &gate, &ca, HOST_IP, &enrollment)
                .await
                .unwrap(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(saved_devices(&store).unwrap().len(), 1);
        assert!(control(&host, &ca, None).await.is_err());
        let (_, other_device) = tls::device_identity().unwrap();
        assert!(control(&host, &ca, Some(&other_device)).await.is_err());
        let mut socket = control(&host, &ca, Some(&device)).await.unwrap();
        let Some(Event::Open { connection }) = observed.recv().await else {
            panic!("no relay connection")
        };
        socket
            .send(Message::Text("chat frame".into()))
            .await
            .unwrap();
        let Some(Event::Frame {
            connection: received,
            sequence,
            text,
        }) = observed.recv().await
        else {
            panic!("no authenticated frame")
        };
        assert_eq!(received, connection);
        assert_eq!(text, "chat frame");
        // Revoke while an authenticated connection is waiting on the local renderer.
        host.revoke(&tls::fingerprint(&device.cert)).unwrap();
        let Some(Event::Close { connection: closed }) = observed.recv().await else {
            panic!("revocation did not close the relay")
        };
        assert_eq!(closed, connection);
        relay.processed(&connection, sequence);
        assert!(socket.next().await.is_none_or(|message| message.is_err()));
        assert!(control(&host, &ca, Some(&device)).await.is_err());
        assert!(saved_devices(&store).unwrap().is_empty());
        assert_eq!(host.registry().profile.authority.cert, ca);
    }
}
