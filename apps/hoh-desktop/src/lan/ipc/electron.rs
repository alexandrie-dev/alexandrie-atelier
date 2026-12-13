//! The authenticated desktop socket is owned by Electron's main process.
//! Only it sees the window key, and it checks the sender of each IPC call.
use super::*;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

fn channel<T: Serialize>(
    args: &Value,
    out: &UnboundedSender<Value>,
    client: Option<&str>,
) -> Result<impl Fn(T) -> Result<()> + Send + Sync + 'static + use<T>> {
    let id = args["events"]
        .as_str()
        .filter(|id| {
            id.strip_prefix("__CHANNEL__:")
                .is_some_and(|number| number.parse::<u64>().is_ok())
        })
        .ok_or("Invalid LAN event channel.")?
        .to_owned();
    let out = out.clone();
    let client = client.map(str::to_owned);
    Ok(move |event| {
        out.send(json!({"channel": id, "payload": event, "lanClient": client}))?;
        Ok(())
    })
}

impl Lan {
    pub async fn electron_call(
        &self,
        command: &str,
        args: &Value,
        out: &UnboundedSender<Value>,
    ) -> std::result::Result<Value, String> {
        self.dispatch(command, args, out)
            .await
            .map_err(|error| error.to_string())
    }

    async fn dispatch(
        &self,
        command: &str,
        args: &Value,
        out: &UnboundedSender<Value>,
    ) -> Result<Value> {
        let connection = || args["connection"].as_str().ok_or("Missing LAN connection.");
        let key = || args["windowKey"].as_str().ok_or("Missing LAN window.");
        match command {
            "lan_settings" => {
                let action = serde_json::from_value(args["action"].clone())
                    .map_err(|_| "Invalid LAN settings action.")?;
                let settings = settings_action(Windows::Electron, self, action).await?;
                let client = self.client();
                return Ok(json!({
                    "settings": settings,
                    "windowKey": client.window_key,
                    "address": client.profile.as_ref().map(|profile| profile.address),
                }));
            }
            "lan_host_watch" => {
                self.relay
                    .attach(Arc::new(channel::<Event>(args, out, None)?));
            }
            "lan_host_pipe" => {
                let action = serde_json::from_value(args["action"].clone())?;
                host_pipe(self, connection()?, action)?;
            }
            "lan_client_watch" => {
                let key = Some(key()?);
                let receive = channel::<ClientEvent>(args, out, key)?;
                return Ok(json!(client_watch(self, key, receive).await?));
            }
            "lan_client_pipe" => {
                let action = serde_json::from_value(args["action"].clone())?;
                client_pipe(self, Some(key()?), connection()?, action)?;
            }
            "lan_client_disconnect" => {
                *self.client_for(Some(key()?))? = ClientState::default();
            }
            _ => return Err("Unknown LAN command.".into()),
        }
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_events_are_routed_separately_even_for_identical_renderer_channel_ids() {
        let (out, mut queue) = tokio::sync::mpsc::unbounded_channel();
        let args = json!({"events": "__CHANNEL__:1"});
        let host = channel::<Event>(&args, &out, None).unwrap();
        let remote = channel::<ClientEvent>(&args, &out, Some("client")).unwrap();
        host(Event::Open {
            connection: "first".into(),
        })
        .unwrap();
        remote(ClientEvent::Close).unwrap();
        let first = queue.try_recv().unwrap();
        let second = queue.try_recv().unwrap();
        assert!(first["lanClient"].is_null());
        assert_eq!(first["payload"]["type"], "open");
        assert_eq!(second["lanClient"], "client");
        assert_eq!(second["payload"]["type"], "close");
        assert_eq!(first["channel"], second["channel"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stale_windows_cannot_start_a_watch_or_disconnect_the_new_client() {
        let dir = tempfile::tempdir().unwrap();
        let lan = Lan::new(dir.path());
        lan.client().window_key = Some("current".into());
        let (out, _queue) = tokio::sync::mpsc::unbounded_channel();
        let stale = json!({"windowKey": "closed", "events": "__CHANNEL__:7"});
        for cmd in ["lan_client_disconnect", "lan_client_watch"] {
            assert!(lan.electron_call(cmd, &stale, &out).await.is_err());
        }
        assert_eq!(lan.client().window_key.as_deref(), Some("current"));
        let args = json!({"windowKey":"current"});
        lan.electron_call("lan_client_disconnect", &args, &out)
            .await
            .unwrap();
        assert!(lan.client().window_key.is_none());
    }
}
