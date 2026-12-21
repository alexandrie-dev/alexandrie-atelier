use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::{ClientConfig, ServerConfig, pki_types::ServerName};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    convert::Infallible,
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async_with_config, client_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request as Upgrade, Response as Upgraded},
        protocol::WebSocketConfig,
    },
};
use zeroize::Zeroizing;

use super::{Result, network::Interface, random, tls};

pub const CONTROL_PORT: u16 = 47773;
pub const PAIR_TTL: Duration = Duration::from_secs(300);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CONNECTION_TIME: Duration = Duration::from_secs(3600);
pub const MAX_CLIENT_FRAME: usize = 1024 * 1024;
pub const MAX_HOST_FRAME: usize = 8 * 1024 * 1024;
const MAX_PAIR_BODY: usize = 40 * 1024;
const MAX_INVITE: usize = 8192;
const INVITE_PREFIX: &str = "atelier-lan1.";
const PAIR_PATH: &str = "/atelier/v1/pair";
const CONTROL_PATH: &str = "/atelier/v1/control";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub address: Ipv4Addr,
    pub port: u16,
    pub host_ca: String,
    secret: String,
}

impl Drop for Invitation {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

impl Invitation {
    pub fn issue(address: Ipv4Addr, port: u16, ca: &[u8]) -> Result<(String, [u8; 32])> {
        let secret = Zeroizing::new(random::<32>()?);
        let digest = Sha256::digest(*secret).into();
        let invitation = Self {
            address,
            port,
            host_ca: URL_SAFE_NO_PAD.encode(ca),
            secret: URL_SAFE_NO_PAD.encode(*secret),
        };
        let payload = Zeroizing::new(serde_json::to_vec(&invitation)?);
        Ok((
            format!("{INVITE_PREFIX}{}", URL_SAFE_NO_PAD.encode(&*payload)),
            digest,
        ))
    }

    pub fn parse(token: &str, address: Ipv4Addr) -> Result<Self> {
        let token = token.trim();
        if token.len() > MAX_INVITE {
            return Err("Invalid Atelier LAN invitation.".into());
        }
        let data = token
            .strip_prefix(INVITE_PREFIX)
            .ok_or("Invalid Atelier LAN invitation.")?;
        let payload = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(data)
                .map_err(|_| "Invalid Atelier LAN invitation.")?,
        );
        let invitation: Self =
            serde_json::from_slice(&payload).map_err(|_| "Invalid Atelier LAN invitation.")?;
        if invitation.address != address || !address.is_private() {
            return Err("The IP does not match the Atelier invitation.".into());
        }
        if invitation.port < 1024
            || invitation.port == CONTROL_PORT
            || secret_digest(&invitation.secret).is_none()
        {
            return Err("Invalid Atelier LAN invitation.".into());
        }
        Ok(invitation)
    }

    pub fn ca_der(&self) -> Result<Vec<u8>> {
        Ok(URL_SAFE_NO_PAD
            .decode(&self.host_ca)
            .map_err(|_| "Invalid host certificate in invitation.")?)
    }

    pub fn enrollment(&self, name: String, ca: Vec<u8>, identity: &tls::Identity) -> Enrollment {
        Enrollment {
            secret: self.secret.clone(),
            name,
            ca,
            cert: identity.cert.clone(),
        }
    }
}

pub fn secret_digest(secret: &str) -> Option<[u8; 32]> {
    if secret.len() != 43 {
        return None;
    }
    let mut bytes = Zeroizing::new([0_u8; 32]);
    (URL_SAFE_NO_PAD.decode_slice(secret, &mut *bytes).ok()? == bytes.len())
        .then(|| Sha256::digest(*bytes).into())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub name: String,
    pub ca: Vec<u8>,
    pub cert: Vec<u8>,
    pub secret: String,
}

impl Drop for Enrollment {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

fn private_native_request(headers: &header::HeaderMap, address: SocketAddrV4) -> bool {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        == Some(address.to_string().as_str())
        && !headers.contains_key(header::ORIGIN)
        && !headers.contains_key(header::COOKIE)
        && !headers.contains_key(header::FORWARDED)
}

pub async fn pair_exchange(
    stream: TcpStream,
    config: Arc<ServerConfig>,
    address: SocketAddrV4,
    enroll: impl Fn(Enrollment) -> StatusCode + Clone + Send + Sync + 'static,
) {
    let Ok(stream) = timeout(CONNECT_TIMEOUT, TlsAcceptor::from(config).accept(stream)).await
    else {
        return;
    };
    let Ok(stream) = stream else { return };
    let connection = hyper::server::conn::http1::Builder::new()
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(CONNECT_TIMEOUT)
        .max_buf_size(8192)
        .max_headers(16)
        .serve_connection(
            TokioIo::new(stream),
            service_fn(move |request| {
                let enroll = enroll.clone();
                async move {
                    let status = enroll_request(request, address, enroll).await;
                    let mut response = Response::new(Full::new(Bytes::new()));
                    *response.status_mut() = status;
                    response.headers_mut().insert(
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("no-store"),
                    );
                    Ok::<_, Infallible>(response)
                }
            }),
        );
    let _ = timeout(CONNECT_TIMEOUT * 2, connection).await;
}

async fn enroll_request(
    request: Request<Incoming>,
    address: SocketAddrV4,
    enroll: impl FnOnce(Enrollment) -> StatusCode,
) -> StatusCode {
    if request.method() != Method::POST
        || request.uri().path_and_query().map(|path| path.as_str()) != Some(PAIR_PATH)
        || request.uri().authority().is_some()
        || !private_native_request(request.headers(), address)
    {
        return StatusCode::NOT_FOUND;
    }
    if request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        != Some("application/json")
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE;
    }
    let Ok(Ok(bytes)) = timeout(
        CONNECT_TIMEOUT,
        Limited::new(request.into_body(), MAX_PAIR_BODY).collect(),
    )
    .await
    else {
        return StatusCode::BAD_REQUEST;
    };
    let Ok(enrollment) = serde_json::from_slice(&bytes.to_bytes()) else {
        return StatusCode::BAD_REQUEST;
    };
    enroll(enrollment)
}

async fn connect_tls(
    link: &Interface,
    address: SocketAddrV4,
    config: Arc<ClientConfig>,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let socket = link.connect(address).await?;
    let name = ServerName::IpAddress(std::net::IpAddr::V4(*address.ip()).into());
    Ok(TlsConnector::from(config).connect(name, socket).await?)
}

pub async fn submit_enrollment(
    link: &Interface,
    invitation: &Invitation,
    ca: Vec<u8>,
    identity: &tls::Identity,
    name: String,
) -> Result<()> {
    let address = SocketAddrV4::new(invitation.address, invitation.port);
    let config = tls::client_config(&invitation.ca_der()?, None)?;
    let enrollment = invitation.enrollment(name, ca, identity);
    let result = timeout(CONNECT_TIMEOUT * 3, async {
        let stream = connect_tls(link, address, config).await?;
        post_enrollment(stream, address, &enrollment).await
    })
    .await;
    match result {
        Ok(Ok(StatusCode::CREATED)) => Ok(()),
        Ok(Ok(StatusCode::FORBIDDEN)) => {
            Err("The invitation has expired or was already used.".into())
        }
        Ok(Ok(StatusCode::CONFLICT)) => {
            Err("Atelier could not add this device. Check the host's LAN settings.".into())
        }
        _ => Err("Could not verify or reach the Atelier pairing endpoint.".into()),
    }
}

pub async fn post_enrollment<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    address: SocketAddrV4,
    enrollment: &Enrollment,
) -> Result<StatusCode> {
    let body = Zeroizing::new(serde_json::to_vec(enrollment)?);
    let (mut client, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let response = client.send_request(
        Request::post(PAIR_PATH)
            .header(header::HOST, address.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::copy_from_slice(&body)))?,
    );
    tokio::pin!(response);
    tokio::select! {
        biased;
        response = &mut response => Ok(response?.status()),
        // The driver can deliver the response and finish in the same poll.
        _ = connection => Ok(response.await?.status()),
    }
}

pub(super) fn websocket_config(incoming: usize, outgoing: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(outgoing + 16 * 1024)
        .max_message_size(Some(incoming))
        .max_frame_size(Some(incoming))
}

pub async fn accept_control<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    address: SocketAddrV4,
) -> Result<WebSocketStream<S>> {
    let callback = |request: &Upgrade, response: Upgraded| {
        if request.uri().path_and_query().map(|path| path.as_str()) == Some(CONTROL_PATH)
            && request.uri().authority().is_none()
            && private_native_request(request.headers(), address)
        {
            return Ok(response);
        }
        let mut response = ErrorResponse::new(None);
        *response.status_mut() = StatusCode::NOT_FOUND;
        Err(response)
    };
    Ok(timeout(
        CONNECT_TIMEOUT,
        accept_hdr_async_with_config(
            stream,
            callback,
            Some(websocket_config(MAX_CLIENT_FRAME, MAX_HOST_FRAME)),
        ),
    )
    .await??)
}

pub async fn connect_control(
    link: &Interface,
    address: Ipv4Addr,
    config: Arc<ClientConfig>,
) -> Result<WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>> {
    let address = SocketAddrV4::new(address, CONTROL_PORT);
    let socket = timeout(CONNECT_TIMEOUT * 2, async {
        let stream = connect_tls(link, address, config).await?;
        let (socket, _) = client_async_with_config(
            format!("wss://{address}{CONTROL_PATH}"),
            stream,
            Some(websocket_config(MAX_HOST_FRAME, MAX_CLIENT_FRAME)),
        )
        .await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(socket)
    })
    .await;
    socket
        .map_err(|_| "The Atelier host did not respond on this network.")?
        .map_err(|_| {
            "Could not authenticate with the Atelier host. Check pairing on the host.".into()
        })
}

pub struct Frame {
    text: String,
    _permit: OwnedSemaphorePermit,
}

pub fn queue(
    sender: &mpsc::Sender<Frame>,
    budget: &Arc<Semaphore>,
    text: String,
    max: usize,
) -> Result<()> {
    if text.is_empty() || text.len() > max {
        return Err("The LAN message exceeds the frame limit.".into());
    }
    let permit = budget.clone().try_acquire_many_owned(text.len() as u32)?;
    sender
        .try_send(Frame {
            text,
            _permit: permit,
        })
        .map_err(|_| "The LAN connection is busy.")?;
    Ok(())
}

pub async fn send_frame<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    frame: Frame,
) -> Result<()> {
    timeout(
        CONNECT_TIMEOUT,
        socket.send(Message::Text(frame.text.into())),
    )
    .await??;
    Ok(())
}

pub async fn text_frame<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
) -> Result<String> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
            Some(Ok(Message::Pong(_))) => (),
            Some(Ok(Message::Ping(_))) => {
                timeout(CONNECT_TIMEOUT, socket.flush()).await??;
            }
            _ => return Err("Atelier LAN connection closed.".into()),
        }
    }
}
