//! Media commands for the authenticated Electron main process. The renderer
//! supplies a conversation id and a path. Only the engine supplies a read root.
use super::Host;
use crate::{image_asset, opener, project_files::PrivateDirectory};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hoh_protocol::SessionWorkingDirectoryResult;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Mutex};

fn working_directory(host: &Host, session: &str) -> Result<SessionWorkingDirectoryResult, String> {
    let answer = host.engine.request(
        "session/working-directory/get",
        json!({ "sessionId": session }),
    )?;
    serde_json::from_value(answer)
        .map_err(|_| "The conversation project folder is unknown.".to_owned())
}

fn preview_root(
    folder: SessionWorkingDirectoryResult,
) -> Result<(PathBuf, image_asset::ProjectRootIdentity), String> {
    let root = PathBuf::from(folder.cwd);
    if !root.is_absolute() {
        return Err("Image unavailable: the conversation project folder is unknown.".into());
    }
    let identity = folder
        .root_identity
        .ok_or("Image unavailable: the conversation project folder identity is unknown.")?;
    // The protocol sends device and inode as canonical decimal strings, so
    // large inode numbers never pass through JavaScript's floating point type.
    let number = |raw: &str| {
        raw.parse::<u64>()
            .ok()
            .filter(|value| value.to_string() == raw)
            .ok_or("Image unavailable: the conversation project folder identity is invalid.")
    };
    Ok((
        root,
        image_asset::ProjectRootIdentity {
            device: number(&identity.device)?,
            inode: number(&identity.inode)?,
        },
    ))
}

fn open_link(host: &Host, kind: &str, target: &str, session: &str) -> Result<Value, String> {
    let kind = opener::Kind::parse(kind)?;
    let folder = if kind == opener::Kind::Url {
        PathBuf::new()
    } else {
        let cwd = PathBuf::from(working_directory(host, session)?.cwd);
        if !cwd.is_absolute() {
            return Err("Рабочая папка неизвестна".into());
        }
        cwd
    };
    opener::open(&opener::resolve(kind, target, &folder)?)?;
    Ok(Value::Null)
}

pub(super) fn call(host: &Host, cmd: &str, a: &Value) -> Result<Value, Value> {
    let string = |key: &str| a[key].as_str().ok_or("Missing or invalid media argument.");
    match cmd {
        // Reserved for the main process' sandboxed hoh-preview: protocol handler.
        "preview_document" => {
            return host
                .previews
                .document(string("url")?)
                .map(Value::String)
                .ok_or_else(|| json!("Preview unavailable."));
        }
        "read_remote_image" => {
            let load = crate::remote_image::image_loader(string("url")?)?;
            return serde_json::to_value(load()?).map_err(|e| Value::String(e.to_string()));
        }
        "open_link" => {
            return open_link(
                host,
                string("kind")?,
                string("target")?,
                string("sessionId")?,
            )
            .map_err(Value::String);
        }
        "read_image_asset" | "confirm_external_image" | "read_video_asset" | "preview_html" => {}
        _ => return Err(json!("Unknown command")),
    }

    let session = string("sessionId")?;
    let path = string("path")?;
    if cmd == "preview_html"
        && let Some(id) = a.get("attachmentId")
    {
        return Ok(Value::String(host.previews.visual(
            &host.data_dir.join("engine"),
            session,
            id.as_str().ok_or("Invalid visual.")?,
        )?));
    }
    let (root, identity) = preview_root(working_directory(host, session)?)?;
    let private = PrivateDirectory::new(host.chat_secrets.directory());
    let home = &host.home;
    match cmd {
        "read_image_asset" => {
            let snapshot_only = match &a["snapshotOnly"] {
                Value::Null => false,
                Value::Bool(value) => *value,
                _ => return Err(json!("Invalid snapshotOnly value.")),
            };
            let asset = image_asset::read_chat_raster(
                &root,
                identity,
                path,
                home,
                &private,
                Some((&host.image_snapshots, session)),
                snapshot_only,
            )?;
            serde_json::to_value(asset).map_err(|e| Value::String(e.to_string()))
        }
        "confirm_external_image" => {
            image_asset::external_image_path(path)?;
            static CONFIRMING: Mutex<()> = Mutex::new(());
            let _slot = CONFIRMING
                .try_lock()
                .map_err(|_| "An image confirmation is already open.")?;
            if !host.confirm(path)? {
                return Ok(Value::Null);
            }
            let image = image_asset::read_external_image(path, home, &private)?;
            serde_json::to_value(image).map_err(|e| Value::String(e.to_string()))
        }
        "read_video_asset" => {
            let bytes = image_asset::read_chat_video(&root, identity, path, home, &private)
                .map_err(|e| e.replacen("Image unavailable", "Video unavailable", 1))?;
            // A JSON number array would allocate one Value for each byte of a video.
            let mut response = serde_json::Map::new();
            response.insert("dataBase64".into(), Value::String(STANDARD.encode(bytes)));
            Ok(Value::Object(response))
        }
        "preview_html" => {
            let document = image_asset::read_project_html(&root, identity, path, home, &private)
                .map_err(|e| e.replacen("Image unavailable", "HTML preview unavailable", 1))?;
            Ok(Value::String(host.previews.store(document)?))
        }
        _ => Err(json!("Unknown command")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_requires_an_authoritative_absolute_root_and_canonical_identity() {
        let folder = |cwd: &str, device: &str| {
            serde_json::from_value(json!({
                "cwd": cwd,
                "rootIdentity": { "device": device, "inode": "18446744073709551615" },
            }))
            .unwrap()
        };
        let (_, identity) = preview_root(folder("/work", "1")).unwrap();
        assert_eq!(identity.inode, u64::MAX);
        assert!(preview_root(folder("relative", "1")).is_err());
        assert!(
            preview_root(SessionWorkingDirectoryResult {
                cwd: "/work".into(),
                root_identity: None,
            })
            .is_err()
        );
        for invalid in ["", "+1", "01", " 1", "18446744073709551616"] {
            assert!(preview_root(folder("/work", invalid)).is_err());
        }
    }
}
