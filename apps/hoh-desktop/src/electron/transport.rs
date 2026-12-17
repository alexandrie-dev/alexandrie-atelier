use super::*;
use futures_util::{SinkExt, StreamExt};
use std::io::{Read, Write};
use tokio::{net::TcpListener, sync::mpsc as async_queue, time::timeout};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::WebSocketConfig,
    },
};

type Error = Box<dyn std::error::Error>;

pub fn run() -> Result<(), Error> {
    let Some(_instance) = crate::desktop_lock::acquire()? else {
        println!("{}", json!({"error":"desktopBusy"}));
        std::io::stdout().flush()?;
        return Ok(());
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve())
}

async fn serve() -> Result<(), Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let token = hoh_protocol::approval::hex(&engine_approval_key()?);
    let addr = listener.local_addr()?;
    // Only the parent has the read side of stdout. Never put this in argv, the
    // renderer, a file or a log. The listener closes after the first valid upgrade.
    println!("{}", json!({"port":addr.port(),"token":token}));
    std::io::stdout().flush()?;
    let (parent, mut eof) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0u8]);
        let _ = parent.send(());
    });
    let connect = async {
        loop {
            let (stream, _) = listener.accept().await?;
            stream.set_nodelay(true)?;
            let verify = |req: &Request, res: Response| {
                if req.uri().path() == "/desktop"
                    && req
                        .headers()
                        .get("Host")
                        .is_some_and(|h| h == addr.to_string().as_str())
                    && !req.headers().contains_key("Origin")
                    && req
                        .headers()
                        .get("Sec-WebSocket-Protocol")
                        .is_some_and(|h| h == token.as_str())
                {
                    let mut res = res;
                    res.headers_mut()
                        .insert("Sec-WebSocket-Protocol", token.parse().unwrap());
                    Ok(res)
                } else {
                    Err(tokio_tungstenite::tungstenite::http::Response::builder()
                        .status(403)
                        .body(None)
                        .unwrap())
                }
            };
            let cfg = WebSocketConfig::default()
                .max_message_size(None)
                .max_frame_size(None);
            if let Ok(Ok(socket)) = timeout(
                Duration::from_secs(2),
                accept_hdr_async_with_config(stream, verify, Some(cfg)),
            )
            .await
            {
                return Ok::<_, std::io::Error>(socket);
            }
        }
    };
    let socket = tokio::select! {
        result=timeout(Duration::from_secs(30),connect)=>result??,
        _=&mut eof=>return Ok(()),
    };
    drop(listener);
    let (mut writer, mut reader) = socket.split();
    let (tx, mut rx) = async_queue::unbounded_channel();
    let host = Host::start(tx)?;
    let mut cleanup = tokio::time::interval(Duration::from_secs(60));
    loop {
        tokio::select! {
            _=&mut eof=>break,
            _=cleanup.tick()=>{host.chat_secrets.clean_expired();},
            Some(frame)=rx.recv()=>{
                if let Some(label)=frame["expire"].as_str(){
                    let delay=frame["at"].as_u64().unwrap_or_default().saturating_sub(now_ms());
                    let label=label.to_owned();
                    let weak=Arc::downgrade(&host);
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        if let Some(h)=weak.upgrade() && let Some(r)=h.approvals.expire(&label,now_ms()){h.resolve(r);}
                    });
                    continue;
                }
                if writer.send(Message::Text(frame.to_string().into())).await.is_err(){break;}
            }
            frame=reader.next()=>{
                let Some(Ok(message))=frame else {break};
                let Message::Text(body)=message else {
                    if message.is_close(){break;}
                    continue;
                };
                let Ok(input)=serde_json::from_str::<Value>(&body) else{break};
                if let Some(id)=input["dialog"].as_u64(){
                    if let Some(tx)=host.dialogs.lock().unwrap().remove(&id){let _=tx.send(input["value"].clone());}
                    continue;
                }
                let (Some(id),Some(_))=(input["id"].as_u64(),input["cmd"].as_str()) else{break};
                let h=host.clone();
                tokio::task::spawn_blocking(move || {
                    let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||h.call(input["cmd"].as_str().unwrap(),&input["args"])));
                    let reply=match result{
                        Ok(Ok(value))=>json!({"id":id,"value":value}),
                        Ok(Err(error))=>json!({"id":id,"error":error}),
                        Err(_)=>json!({"id":id,"error":"Command interrupted"}),
                    };
                    let _=h.out.send(reply);
                });
            }
        }
    }
    host.stop();
    Ok(())
}
