use super::super::tests::{HOST_IP, connect_tls, loopback};
use super::*;
use crate::lan::relay::Event;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use std::num::NonZeroU32;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message, client::IntoClientRequest},
};

const PEER: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 42);
const ADDRESS: SocketAddrV4 = SocketAddrV4::new(HOST_IP, PORT);

fn fixture(store: Store) -> (Sharing, mpsc::UnboundedReceiver<Event>) {
    let interface = Interface::from_address(
        "test".into(),
        HOST_IP,
        Ipv4Addr::new(255, 255, 255, 0),
        NonZeroU32::MIN,
    )
    .unwrap();
    let relay = Arc::new(Relay::default());
    let (events, observed) = mpsc::unbounded_channel();
    relay.attach(Arc::new(move |event| Ok(events.send(event)?)));
    let runtime = Runtime::load(store, interface, relay).unwrap();
    // Supply loopback streams to the real HTTPS handler instead of binding a LAN adapter.
    let fingerprint = tls::fingerprint(&runtime.browser_identity().unwrap().cert);
    let sharing = Sharing {
        runtime,
        control: tokio::spawn(std::future::pending()),
        browser: Some(Server {
            task: tokio::spawn(std::future::pending()),
            fingerprint,
        }),
        pairing: None,
        assets: Arc::new(|name| match name {
            "index.html" => Some(b"<html lang=\"en\">Atelier</html>".to_vec()),
            "t3-assets/app.js" => Some(b"boot()".to_vec()),
            _ => panic!("unexpected asset {name}"),
        }),
    };
    (sharing, observed)
}

fn invite(host: &mut Sharing) -> String {
    host.invite_browser()
        .unwrap()
        .strip_prefix(&format!("https://{ADDRESS}/pair#"))
        .unwrap()
        .to_owned()
}

async fn connect(host: &Sharing) -> (TlsStream<TcpStream>, JoinHandle<Result<()>>) {
    let listener = Arc::new(loopback().await);
    let server = listener.clone();
    let runtime = host.runtime.clone();
    let assets = host.assets.clone();
    let config = tls::server_config(&runtime.browser_identity().unwrap(), None).unwrap();
    let client = tls::client_config(&runtime.registry().profile.authority.cert, None).unwrap();
    let serving = tokio::spawn(async move {
        let (stream, _) = server.accept().await.unwrap();
        serve(runtime, stream, config, assets, ADDRESS, PEER).await
    });
    (
        connect_tls(&listener, HOST_IP, client).await.unwrap(),
        serving,
    )
}

async fn http(host: &Sharing, builder: hyper::http::request::Builder) -> Response<Bytes> {
    let (stream, serving) = connect(host).await;
    let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = builder
        .header(header::CONNECTION, "close")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let response = client.send_request(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let response = Response::from_parts(parts, body.collect().await.unwrap().to_bytes());
    serving.await.unwrap().unwrap();
    response
}

fn post(path: &str) -> hyper::http::request::Builder {
    Request::post(path)
        .header(header::HOST, ADDRESS.to_string())
        .header(header::ORIGIN, format!("https://{ADDRESS}"))
}

async fn pair(host: &Sharing, token: &str) -> Response<Bytes> {
    http(
        host,
        post(PAIR).header(header::AUTHORIZATION, format!("Bearer {token}")),
    )
    .await
}

async fn socket(
    host: &Sharing,
    cookie: &str,
    origin: &str,
) -> Result<WebSocketStream<TlsStream<TcpStream>>> {
    let mut request = format!("wss://{ADDRESS}{CONTROL}").into_client_request()?;
    request
        .headers_mut()
        .insert(header::COOKIE, cookie.parse()?);
    request
        .headers_mut()
        .insert(header::ORIGIN, origin.parse()?);
    Ok(client_async(request, connect(host).await.0).await?.0)
}

#[tokio::test]
async fn invitation_is_one_time_origin_bound_and_separate_from_native_tls() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path());
    let (mut host, mut events) = fixture(store.clone());
    let old = invite(&mut host);
    let cancelled = invite(&mut host);
    assert_eq!(pair(&host, &old).await.status(), StatusCode::FORBIDDEN);
    host.cancel_browser_invite();
    assert_eq!(
        pair(&host, &cancelled).await.status(),
        StatusCode::FORBIDDEN
    );
    let expired = invite(&mut host);
    host.runtime
        .registry()
        .browser_invite
        .as_mut()
        .unwrap()
        .until = Instant::now();
    assert_eq!(pair(&host, &expired).await.status(), StatusCode::FORBIDDEN);
    let token = invite(&mut host);
    for request in [
        Request::post(PAIR).header(header::HOST, ADDRESS.to_string()),
        Request::post(PAIR)
            .header(header::HOST, ADDRESS.to_string())
            .header(header::ORIGIN, "https://other.invalid"),
        Request::post(PAIR)
            .header(header::HOST, "other.invalid")
            .header(header::ORIGIN, format!("https://{ADDRESS}")),
        post(PAIR).header("x-forwarded-for", PEER.to_string()),
    ] {
        let response = http(
            &host,
            request.header(header::AUTHORIZATION, format!("Bearer {token}")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let (first, second) = tokio::join!(pair(&host, &token), pair(&host, &token));
    let (paired, rejected) = if first.status() == StatusCode::CREATED {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(paired.status(), StatusCode::CREATED);
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(paired.headers()["clear-site-data"], "\"storage\"");
    let proof = paired.headers()[PROOF].to_str().unwrap();
    let session = paired.headers()[header::SET_COOKIE].to_str().unwrap();
    for flag in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/"] {
        assert!(session.contains(flag));
    }
    let cookie = session.split(';').next().unwrap();
    let secret = cookie.split_once('=').unwrap().1;
    let saved =
        std::fs::read_to_string(directory.path().join("lan-access").join(SESSIONS)).unwrap();
    assert!(!saved.contains(&token) && !saved.contains(secret) && !saved.contains(proof));
    assert_eq!(host.devices().len(), 1);
    assert!(host.runtime.registry().control.is_none());
    let origin = format!("https://{ADDRESS}");
    assert!(
        socket(&host, cookie, "https://other.invalid")
            .await
            .is_err()
    );
    assert!(
        socket(&host, &format!("{COOKIE}={token}"), &origin)
            .await
            .is_err()
    );
    assert!(events.try_recv().is_err());

    let mut unverified = socket(&host, cookie, &origin).await.unwrap();
    unverified
        .send(Message::Text("read chat".into()))
        .await
        .unwrap();
    assert!(!matches!(
        unverified.next().await,
        Some(Ok(Message::Text(_)))
    ));
    assert!(events.try_recv().is_err());
    let mut socket = socket(&host, cookie, &origin).await.unwrap();
    socket.send(Message::Text(proof.into())).await.unwrap();
    let Some(Event::Open { connection }) = events.recv().await else {
        panic!("no connection")
    };
    socket
        .send(Message::Text("read chat".into()))
        .await
        .unwrap();
    let Some(Event::Frame { sequence, text, .. }) = events.recv().await else {
        panic!("no frame")
    };
    assert_eq!(text, "read chat");
    host.runtime.relay.processed(&connection, sequence);
    host.runtime
        .relay
        .send(&connection, "history".into())
        .unwrap();
    assert_eq!(
        socket.next().await.unwrap().unwrap().into_text().unwrap(),
        "history"
    );
    host.revoke(&host.devices()[0].id).unwrap();
    assert!(matches!(events.recv().await, Some(Event::Close { .. })));
    assert_eq!(
        http(
            &host,
            post(SESSION)
                .header(header::COOKIE, cookie)
                .header(PROOF, proof)
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(saved_devices(&store).unwrap().is_empty());
}

#[tokio::test]
async fn browser_pairing_and_offline_revocation_preserve_native_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path());
    let (mut host, _events) = fixture(store.clone());
    let ca = host.runtime.registry().profile.authority.cert.clone();
    let (token, digest) = Invitation::issue(HOST_IP, 50001, &ca).unwrap();
    let native = Invitation::parse(&token, HOST_IP).unwrap();
    let (device_ca, device) = tls::device_identity().unwrap();
    let gate = InvitationGate {
        digest,
        until: Instant::now() + PAIR_TTL,
        available: AtomicBool::new(true),
    };
    assert_eq!(
        host.runtime.enroll(
            native.enrollment("Laptop".into(), device_ca, &device),
            &gate
        ),
        StatusCode::CREATED
    );
    let native_file =
        || std::fs::read(directory.path().join("lan-access").join(HOST_PROFILE)).unwrap();
    let before = native_file();
    let token = invite(&mut host);
    assert_eq!(pair(&host, &token).await.status(), StatusCode::CREATED);
    assert_eq!(host.devices().len(), 2);
    assert_eq!(before, native_file());
    drop(host);
    let devices = saved_devices(&store).unwrap();
    assert_eq!(devices.len(), 2);
    let browser = devices
        .iter()
        .find(|d| d.id.starts_with("browser-"))
        .unwrap();
    revoke_saved_device(&store, &browser.id).unwrap();
    assert_eq!(before, native_file());
    let (host, _) = fixture(store);
    assert!(!host.runtime.has_browser());
    assert_eq!(host.devices().len(), 1);
    assert!(host.runtime.allows(&tls::fingerprint(&device.cert)));
    assert!(host.runtime.registry().control.is_some());
    drop(host);
    let store = Store::new(directory.path());
    let file = directory.path().join("lan-access").join(SESSIONS);
    std::fs::write(&file, b"broken").unwrap();
    assert_eq!(saved_devices(&store).unwrap().len(), 1);
    let (mut host, _) = fixture(store);
    assert!(host.runtime.registry().control.is_some());
    assert!(host.invite_browser().is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"broken");
}

#[tokio::test]
async fn only_paired_browsers_can_load_the_bundle_and_logout_revokes_persistent_access() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path());
    let (mut host, _) = fixture(store.clone());
    let get = |path: &str| Request::get(path).header(header::HOST, ADDRESS.to_string());
    let page = http(&host, get("/pair")).await;
    assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        page.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    assert_eq!(
        http(&host, get("/t3-assets/app.js")).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let token = invite(&mut host);
    let paired = pair(&host, &token).await;
    let cookie = paired.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let fingerprint = host.browser_status(None).unwrap().fingerprint;
    drop(host);
    let (host, _) = fixture(store);
    assert_eq!(host.browser_status(None).unwrap().fingerprint, fingerprint);
    assert!(host.runtime.has_browser());
    let read = |path: &str| get(path).header(header::COOKIE, cookie);
    let chat = http(&host, read("/hoh-local/abc-123")).await;
    assert!(
        std::str::from_utf8(chat.body())
            .unwrap()
            .contains("data-atelier-browser")
    );
    assert_eq!(
        http(&host, read("/t3-assets/app.js")).await.body(),
        "boot()"
    );
    for path in [
        "/approval.html",
        "/atelier-adapter.js",
        "/t3-assets/../private.js",
        "/t3-assets/%2fapp.js",
        "/t3-assets/test.js.map",
    ] {
        assert_eq!(
            http(&host, read(path)).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    let proof = paired.headers()[PROOF].to_str().unwrap();
    let missing = http(&host, post(SESSION).header(header::COOKIE, cookie)).await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(missing.headers()["clear-site-data"], "\"storage\"");
    assert_eq!(
        http(&host, post(LOGOUT).header(header::COOKIE, cookie))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let authenticated = |path| {
        post(path)
            .header(header::COOKIE, cookie)
            .header(PROOF, proof)
    };
    assert_eq!(
        http(&host, authenticated(SESSION)).await.status(),
        StatusCode::NO_CONTENT
    );
    let response = http(&host, authenticated(LOGOUT)).await;
    assert!(
        response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert!(!host.runtime.has_browser());
    assert_eq!(
        http(&host, read("/t3-assets/app.js")).await.status(),
        StatusCode::UNAUTHORIZED
    );
}
