//! Only the authenticated Electron process calls this adapter. Plugin views
//! never get the catalog, a local path, the engine or a generic command port.
use super::{Host, Reply};
use crate::{external_ui, memory_setup};
use serde_json::{Value, json};

pub(super) fn call(host: &Host, cmd: &str, a: &Value) -> Reply {
    let home = host.data_dir.join("engine");
    match cmd {
        "memory_setup_plan" => Ok(json!(memory_setup::plan(&home)?)),
        "memory_setup" => {
            let connection = serde_json::from_value(a["connection"].clone())
                .map_err(|_| "Invalid Mem0 connection.")?;
            memory_setup::setup(&host.engine, &home, connection, |update| {
                host.channel(&a["onProgress"], json!(update));
            })?;
            Ok(Value::Null)
        }
        _ => external_ui::electron::dispatch(
            &host.data_dir,
            &host.engine,
            cmd,
            a,
            || host.pick_folder(),
            |id| host.close_plugin(id),
        )
        .map_err(Value::String),
    }
}
