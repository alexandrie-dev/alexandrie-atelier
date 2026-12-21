//! Same-origin HTTPS entry for browsers. The native mTLS socket never accepts cookies.
use super::*;
use crate::lan::random;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::StreamExt;
use http_body_util::Full;
use hyper::{
    Method, Request, Response,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    service::service_fn,
    upgrade::OnUpgrade,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    net::Ipv4Addr,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::mpsc,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{handshake::server::create_response_with_body, protocol::Role},
};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const PORT: u16 = 47774;
const COOKIE: &str = "__Host-AtelierLAN";
const PROOF: &str = "x-atelier-browser";
pub(super) const STORE_ERROR: &str =
    "Cannot read browser sessions. Check the LAN browser file and restart sharing.";
const CERTIFICATE: &str = "browser-tls.json";
const SESSIONS: &str = "browsers.json";
const PAIR: &str = "/atelier/v1/browser/pair";
const SESSION: &str = "/atelier/v1/browser/session";
const CONTROL: &str = "/atelier/v1/browser/control";
const LOGOUT: &str = "/atelier/v1/browser/logout";

pub(crate) type Assets = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;
type Reply = Response<Full<Bytes>>;

pub(super) struct Server {
    task: JoinHandle<()>,
    fingerprint: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserIdentity {
    address: Ipv4Addr,
    issuer: String,
    renew_at: i64,
    identity: Identity,
}

// Keep host.json readable by desktop-only versions and invalidate cookies if
// the host identity is reset. Both files are protected by the same host lock.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sessions {
    issuer: String,
    pub(super) devices: Vec<DeviceView>,
    // HTTPS cookies are scoped to a host, not a port. Require a second random
    // credential held by the paired browser's exact origin before granting control.
    #[serde(default)]
    proofs: HashMap<String, [u8; 32]>,
}

impl Sessions {
    pub(super) fn load(store: &Store, authority: &Identity) -> Result<Self> {
        let issuer = tls::fingerprint(&authority.cert);
        Ok(store
            .read::<Self>(SESSIONS)?
            .filter(|saved| saved.issuer == issuer)
            .unwrap_or_else(|| Self {
                issuer,
                devices: Vec::new(),
                proofs: HashMap::new(),
            }))
    }

    pub(super) fn revoke(&mut self, store: &Store, id: &str) -> Result<()> {
        let Some(index) = self.devices.iter().position(|device| device.id == id) else {
            return Ok(());
        };
        let removed = self.devices.remove(index);
        let proof = self.proofs.remove(id);
        if let Err(error) = store.write(SESSIONS, self) {
            self.devices.insert(index, removed);
            if let Some(proof) = proof {
                self.proofs.insert(id.to_owned(), proof);
            }
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    address: String,
    fingerprint: String,
    invitation_open: bool,
    link: Option<String>,
}

impl Sharing {
    pub fn browser_status(&self, link: Option<String>) -> Option<Status> {
        let interface = self.interface()?;
        let server = self.browser.as_ref()?;
        if server.task.is_finished() {
            return None;
        }
        Some(Status {
            address: format!("https://{}:{PORT}/", interface.address),
            fingerprint: server.fingerprint.clone(),
            invitation_open: self
                .runtime
                .registry()
                .browser_invite
                .as_ref()
                .is_some_and(InvitationGate::open),
            link,
        })
    }

    pub(super) fn start_browser(&mut self) -> Result<()> {
        if self.runtime.registry().browsers.is_none() {
            return Err(STORE_ERROR.into());
        }
        if self
            .browser
            .as_ref()
            .is_some_and(|server| !server.task.is_finished())
        {
            return Ok(());
        }
        let link = self.interface().ok_or("Enable LAN sharing first.")?;
        let listener = link
            .listen(PORT)
            .map_err(|_| "Could not open HTTPS port 47774 on this LAN interface.")?;
        let identity = self.runtime.browser_identity()?;
        let config = tls::server_config(&identity, None)?;
        self.browser = Some(Server {
            fingerprint: tls::fingerprint(&identity.cert),
            task: tokio::spawn(listen(
                self.runtime.clone(),
                listener,
                config,
                self.assets.clone(),
            )),
        });
        Ok(())
    }

    pub fn invite_browser(&mut self) -> Result<String> {
        self.start_browser()?;
        let address = self.interface().ok_or("Enable LAN sharing first.")?.address;
        let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(random::<32>()?));
        self.runtime.registry().browser_invite = Some(InvitationGate {
            digest: transport::secret_digest(&secret).ok_or("Could not create a browser link.")?,
            until: Instant::now() + PAIR_TTL,
            available: AtomicBool::new(true),
        });
        Ok(format!("https://{address}:{PORT}/pair#{}", secret.as_str()))
    }

    pub fn cancel_browser_invite(&self) {
        self.runtime.registry().browser_invite = None;
    }
}

impl Runtime {
    // Browsers verify the leaf fingerprint, unlike native clients that already pin the CA.
    // Reuse it across restarts at the same address, until the day before expiry.
    fn browser_identity(&self) -> Result<Identity> {
        let address = self.link.address;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let issuer = tls::fingerprint(&self.registry().profile.authority.cert);
        if let Some(saved) = self.store.read::<BrowserIdentity>(CERTIFICATE)?
            && saved.address == address
            && saved.issuer == issuer
            && now < saved.renew_at
        {
            return Ok(saved.identity);
        }
        let saved = BrowserIdentity {
            address,
            issuer,
            renew_at: now + (tls::DEVICE_DAYS - 1) * 86400,
            identity: tls::server_identity(&self.registry().profile.authority, address)?,
        };
        self.store.write(CERTIFICATE, &saved)?;
        Ok(saved.identity)
    }

    pub(super) fn has_browser(&self) -> bool {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        self.registry()
            .browsers
            .as_ref()
            .is_some_and(|s| s.devices.iter().any(|device| device.expires_at > now))
    }

    fn verifies_browser(&self, id: &str, proof: &str) -> bool {
        let Some(digest) = transport::secret_digest(proof) else {
            return false;
        };
        self.registry()
            .browsers
            .as_ref()
            .and_then(|sessions| sessions.proofs.get(id))
            .is_some_and(|saved| bool::from(saved.ct_eq(&digest)))
    }

    fn pair_browser(&self, token: &str, peer: Ipv4Addr, current: Option<&str>) -> Reply {
        // Check and consume under the same lock, including concurrent requests and cancellation.
        let mut registry = self.registry();
        if !self.active.load(Ordering::Acquire)
            || !registry
                .browser_invite
                .as_ref()
                .is_some_and(|gate| gate.accepts(token))
        {
            return empty(StatusCode::FORBIDDEN);
        }
        if current.is_some_and(|id| {
            registry.browsers.as_ref().is_some_and(|s| {
                s.devices.iter().any(|d| {
                    d.id == id && d.expires_at > OffsetDateTime::now_utc().unix_timestamp()
                })
            })
        }) {
            registry.browser_invite = None;
            return empty(StatusCode::NO_CONTENT);
        }
        let (Ok(cookie_bytes), Ok(proof_bytes)) = (random::<32>(), random::<32>()) else {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let cookie = Zeroizing::new(URL_SAFE_NO_PAD.encode(cookie_bytes));
        let proof = Zeroizing::new(URL_SAFE_NO_PAD.encode(proof_bytes));
        let (Some(id), Some(digest)) = (session_id(&cookie), transport::secret_digest(&proof))
        else {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let Some(view) = registry.new_device(id.clone(), &format!("Browser · {peer}")) else {
            return empty(StatusCode::CONFLICT);
        };
        let Some(sessions) = registry.browsers.as_mut() else {
            return empty(StatusCode::SERVICE_UNAVAILABLE);
        };
        sessions.devices.push(view);
        sessions.proofs.insert(id.clone(), digest);
        if self.store.write(SESSIONS, sessions).is_err() {
            sessions.devices.pop();
            sessions.proofs.remove(&id);
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
        registry.browser_invite = None;
        let mut reply = empty(StatusCode::CREATED);
        clear_storage(&mut reply);
        let mut header = HeaderValue::from_str(&proof).expect("base64url browser credential");
        header.set_sensitive(true);
        reply.headers_mut().insert(PROOF, header);
        set_cookie(&mut reply, &cookie, tls::DEVICE_DAYS * 86400);
        reply
    }
}

fn session_id(secret: &str) -> Option<String> {
    let digest = transport::secret_digest(secret)?;
    Some(format!("browser-{}", hoh_protocol::approval::hex(&digest)))
}

fn set_cookie(reply: &mut Reply, value: &str, seconds: i64) {
    let value =
        format!("{COOKIE}={value}; Path=/; Max-Age={seconds}; Secure; HttpOnly; SameSite=Strict");
    let mut header = HeaderValue::from_str(&value).expect("base64url session cookie");
    header.set_sensitive(true);
    reply.headers_mut().insert(header::SET_COOKIE, header);
}

fn clear_storage(reply: &mut Reply) {
    // Includes IndexedDB snapshots and drafts from a previous pairing on this IP.
    reply
        .headers_mut()
        .insert("clear-site-data", HeaderValue::from_static("\"storage\""));
}

fn cookie_id(headers: &header::HeaderMap) -> Option<String> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|field| field.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE);
    let (_, value) = values.next()?;
    if values.next().is_some() {
        return None;
    }
    session_id(value)
}

async fn listen(
    host: Arc<Runtime>,
    listener: TcpListener,
    config: Arc<ServerConfig>,
    assets: Assets,
) {
    let mut connections = JoinSet::new();
    let mut changed = host.changed.subscribe();
    let address = SocketAddrV4::new(host.link.address, PORT);
    while host.active.load(Ordering::Acquire) {
        tokio::select! {
            _ = changed.changed() => (),
            Some(_) = connections.join_next(), if !connections.is_empty() => (),
            incoming = listener.accept() => match incoming {
                Ok((stream, std::net::SocketAddr::V4(peer))) => {
                    // Browsers load bundles in parallel over HTTP/1.1 in addition to the control channel.
                    if connections.len() < MAX_DEVICES * 8 && host.link.admits(*peer.ip()) && host.link.active() {
                        connections.spawn(serve(host.clone(), stream, config.clone(), assets.clone(), address, *peer.ip()));
                    }
                }
                Ok(_) => (),
                Err(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

// Limit a stalled write, not the total lifetime of a keep-alive connection.
// In particular, a slow but progressing bundle download must be allowed to finish.
struct BrowserStream {
    tcp: TcpStream,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl AsyncRead for BrowserStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_read(cx, buf)
    }
}

impl AsyncWrite for BrowserStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.tcp).poll_write(cx, buf) {
            Poll::Ready(result) => {
                self.stalled = None;
                Poll::Ready(result)
            }
            Poll::Pending => {
                let timer = self
                    .stalled
                    .get_or_insert_with(|| Box::pin(sleep(CONNECT_TIMEOUT * 6)));
                if timer.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
                }
                Poll::Pending
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

async fn serve(
    host: Arc<Runtime>,
    stream: TcpStream,
    config: Arc<ServerConfig>,
    assets: Assets,
    address: SocketAddrV4,
    peer: Ipv4Addr,
) -> Result<()> {
    let stream = BrowserStream {
        tcp: stream,
        stalled: None,
    };
    let stream = timeout(CONNECT_TIMEOUT, TlsAcceptor::from(config).accept(stream)).await??;
    // Keep an upgraded socket in this same JoinSet task so stopping sharing cancels it too.
    let (upgrade, mut upgraded) = mpsc::channel(1);
    let handler = host.clone();
    let service = service_fn(move |request| {
        let handler = handler.clone();
        let assets = assets.clone();
        let upgrade = upgrade.clone();
        async move {
            let mut reply = respond(&handler, &assets, address, peer, request, &upgrade).await;
            let headers = reply.headers_mut();
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            headers.insert(
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            );
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            headers.insert(
                "cross-origin-resource-policy",
                HeaderValue::from_static("same-origin"),
            );
            let csp = format!(
                "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:; worker-src 'self' blob:; connect-src 'self' blob: wss://{address}; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
            );
            headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_str(&csp).unwrap(),
            );
            Ok::<_, Infallible>(reply)
        }
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(CONNECT_TIMEOUT)
        .max_buf_size(16384)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    connection.await?;
    if let Ok((id, pending)) = upgraded.try_recv() {
        let stream = TokioIo::new(pending.await?);
        let config =
            transport::websocket_config(transport::MAX_CLIENT_FRAME, transport::MAX_HOST_FRAME);
        let mut socket = WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await;
        // Check the origin-bound credential before the native relay sees a connection.
        // Keep it out of the URL and WebSocket subprotocol list.
        let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(proof))) =
            timeout(CONNECT_TIMEOUT, socket.next()).await?
        else {
            return Ok(());
        };
        if !host.verifies_browser(&id, proof.as_str()) {
            return Ok(());
        }
        relay_connection(host, id, socket).await;
    }
    Ok(())
}

fn empty(status: StatusCode) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = status;
    reply
}

fn content(mime: &'static str, bytes: impl Into<Bytes>) -> Reply {
    let mut reply = Response::new(Full::new(bytes.into()));
    reply
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    reply
}

async fn load_asset(assets: &Assets, name: &str) -> Option<Vec<u8>> {
    let assets = assets.clone();
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || assets(&name))
        .await
        .ok()
        .flatten()
}

async fn respond(
    host: &Runtime,
    assets: &Assets,
    address: SocketAddrV4,
    peer: Ipv4Addr,
    mut request: Request<Incoming>,
    upgrade: &mpsc::Sender<(String, OnUpgrade)>,
) -> Reply {
    let headers = request.headers();
    let path = request.uri().path();
    let same_origin = headers.get_all(header::ORIGIN).iter().count() == 1
        && headers[header::ORIGIN] == format!("https://{address}");
    if !host.active.load(Ordering::Acquire)
        || request.uri().authority().is_some()
        || headers.get_all(header::HOST).iter().count() != 1
        || headers[header::HOST] != address.to_string()
        || headers.contains_key(header::FORWARDED)
        || headers
            .keys()
            .any(|key| key.as_str().starts_with("x-forwarded-"))
        || (headers.contains_key(header::ORIGIN) && !same_origin)
    {
        return empty(StatusCode::FORBIDDEN);
    }
    let id = cookie_id(headers).filter(|id| host.allows(id));
    if path.starts_with("/atelier/") && (!same_origin || request.uri().query().is_some()) {
        return empty(StatusCode::FORBIDDEN);
    }
    let verified = || {
        id.as_deref().filter(|id| {
            headers
                .get(PROOF)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|proof| host.verifies_browser(id, proof))
        })
    };
    if request.method() == Method::POST && path == PAIR {
        let Some(token) = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
        else {
            return empty(StatusCode::FORBIDDEN);
        };
        return host.pair_browser(token, peer, verified());
    }
    if request.method() == Method::POST && matches!(path, SESSION | LOGOUT) {
        let verified = verified();
        if path == SESSION && verified.is_some() {
            return empty(StatusCode::NO_CONTENT);
        }
        if path == LOGOUT && id.is_some() && verified.is_none() {
            return empty(StatusCode::FORBIDDEN);
        }
        if path == LOGOUT && verified.is_some_and(|id| host.revoke(id).is_err()) {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
        let mut reply = empty(if path == LOGOUT {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::UNAUTHORIZED
        });
        set_cookie(&mut reply, "", 0);
        clear_storage(&mut reply);
        return reply;
    }
    if request.method() != Method::GET {
        return empty(StatusCode::NOT_FOUND);
    }
    if path == "/pair.js" {
        return content("text/javascript", include_str!("pair.js"));
    }
    if path == "/pair" || (id.is_none() && page(path)) {
        return content("text/html; charset=utf-8", include_str!("pair.html"));
    }
    let Some(id) = id else {
        return empty(StatusCode::UNAUTHORIZED);
    };
    if path == CONTROL && host.relay.attached() {
        let Ok(reply) = create_response_with_body(&request, || Full::new(Bytes::new())) else {
            return empty(StatusCode::BAD_REQUEST);
        };
        if upgrade
            .try_send((id, hyper::upgrade::on(&mut request)))
            .is_err()
        {
            return empty(StatusCode::BAD_REQUEST);
        }
        return reply;
    }
    if page(path) {
        let Some(html) = load_asset(assets, "index.html")
            .await
            .and_then(|html| String::from_utf8(html).ok())
        else {
            return empty(StatusCode::SERVICE_UNAVAILABLE);
        };
        return content(
            "text/html; charset=utf-8",
            html.replacen("<html ", "<html data-atelier-browser ", 1),
        );
    }
    let Some(name) = path.strip_prefix('/') else {
        return empty(StatusCode::NOT_FOUND);
    };
    let Some(mime) = asset_type(name) else {
        return empty(StatusCode::NOT_FOUND);
    };
    match load_asset(assets, name).await {
        Some(bytes) => content(mime, bytes),
        None => empty(StatusCode::NOT_FOUND),
    }
}

fn page(path: &str) -> bool {
    path == "/"
        || path == "/index.html"
        || (!path.starts_with("/atelier/")
            && !path.starts_with("/t3-assets/")
            && path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'-' | b'_')))
}

fn asset_type(name: &str) -> Option<&'static str> {
    if matches!(name, "hoh-defaults.js" | "boot-theme.js") {
        return Some("text/javascript");
    }
    let file = name.strip_prefix("t3-assets/")?;
    if !file
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(match file.rsplit_once('.')?.1 {
        "mjs" | "js" => "text/javascript",
        "css" => "text/css",
        "png" => "image/png",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp3" => "audio/mpeg",
        "wasm" => "application/wasm",
        "pfb" | "bcmap" => "application/octet-stream",
        _ => return None,
    })
}
