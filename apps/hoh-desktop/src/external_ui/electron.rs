//! Linux plugin commands shared with the Tauri catalog and installer. Only
//! the shell receives rendered documents and can route isolated view events.
use super::*;
use crate::engine::Engine;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    serde_json::from_value(args[key].clone())
        .map_err(|_| format!("Invalid plugin argument: {key}."))
}

pub(crate) fn dispatch(
    profile: &Path,
    engine: &Engine,
    cmd: &str,
    a: &Value,
    pick: impl FnOnce() -> Result<Option<String>, String>,
    close: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Value, String> {
    let installed = |package| -> Result<Value, String> {
        let catalog = linux::catalog_with_prepared(profile)?;
        Ok(json!(InstalledPlugin { package, catalog }))
    };
    let permissions = || arg::<Vec<String>>(a, "approvedPermissions");
    match cmd {
        "list_external_ui_plugins" => Ok(json!(linux::catalog_with_prepared(profile)?)),
        "preview_external_ui_plugin" => {
            let Some(folder) = pick()? else {
                return Ok(Value::Null);
            };
            Ok(json!(linux::preview_replacement(
                profile,
                Path::new(&folder)
            )?))
        }
        "install_external_ui_plugin" => {
            let prepared: Option<PagePlugin> = arg(a, "prepared")?;
            let replace: Option<PagePlugin> = arg(a, "replace")?;
            let permissions = permissions()?;
            let source = if prepared.is_some() {
                linux::prepared_path().ok_or("The prepared plugin folder is unavailable.")?
            } else {
                let Some(folder) = pick()? else {
                    return Ok(Value::Null);
                };
                PathBuf::from(folder)
            };
            let package = if let Some(expected) = replace {
                linux::install_replacing(
                    profile,
                    &source,
                    prepared
                        .as_ref()
                        .ok_or("Refresh Plugins before replacing an installed package.")?,
                    &expected,
                    &permissions,
                )?
            } else {
                linux::install(profile, &source, prepared.as_ref())?
            };
            installed(package)
        }
        "confirm_external_ui_replacement" => installed(linux::confirm_replacement(
            profile,
            &arg::<String>(a, "token")?,
            arg::<Option<PagePlugin>>(a, "installed")?.as_ref(),
            &permissions()?,
        )?),
        "rollback_external_ui_plugin" => installed(linux::rollback(profile, &arg(a, "current")?)?),
        "remove_external_ui_plugin" => {
            Ok(json!(linux::remove(profile, &arg(a, "package")?, close)?))
        }
        "remove_rejected_external_ui_plugin" => Ok(json!(linux::remove_rejected(
            profile,
            &arg::<String>(a, "id")?,
            close
        )?)),
        "list_marketplace_plugins" => Ok(json!(marketplace::list()?)),
        "read_marketplace_cover" => Ok(json!(marketplace::cover(&arg(a, "release")?)?)),
        "install_marketplace_plugin" => installed(marketplace::install(
            profile,
            &arg(a, "release")?,
            arg::<Option<String>>(a, "installedDigest")?.as_deref(),
            arg(a, "repairRejected")?,
            &permissions()?,
        )?),
        "open_external_ui_plugin" => open(profile, a),
        "layout_external_ui_workspace" => {
            let id: String = arg(a, "id")?;
            if !linux::valid_id(&id) {
                return Err("Invalid workspace ID.".into());
            }
            validate_layout(&arg(a, "bounds")?, &arg(a, "backdrop")?)?;
            Ok(a.clone())
        }
        "update_external_ui_panel" => {
            let panel_id: u32 = arg(a, "panelId")?;
            let revision: u32 = arg(a, "revision")?;
            let queue: Vec<QueueItem> = arg(a, "queue")?;
            validate_panel(&queue)?;
            Ok(json!({"panelId":panel_id, "revision":revision, "queue":queue}))
        }
        "reply_external_ui_secretary" => {
            validate_reply(
                arg(a, "workspaceId")?,
                arg(a, "requestId")?,
                &arg(a, "value")?,
                &arg(a, "error")?,
            )?;
            Ok(a.clone())
        }
        "plugin_workspace_request" => workspace_request(profile, engine, a),
        _ => Err("Unknown command".into()),
    }
}

fn open(profile: &Path, args: &Value) -> Result<Value, String> {
    let plugin: PagePlugin = arg(args, "package")?;
    let panel: Option<u32> = arg(args, "panelId")?;
    let workspace: Option<u32> = arg(args, "workspaceId")?;
    let channel: Option<String> = arg(args, "onEvent")?;
    if let Some(channel) = &channel
        && !channel
            .strip_prefix("__CHANNEL__:")
            .is_some_and(|id| id.parse::<u32>().is_ok())
    {
        return Err("Invalid plugin event channel.".into());
    }
    let snapshot = linux::open(profile, &plugin)?;
    if plugin.home_review_carousel.is_some() {
        return Err("This plugin is displayed on Home.".into());
    }
    let placement = match (
        plugin.chat_panel.is_some(),
        snapshot.is_workspace_page(),
        panel,
        workspace,
        channel.is_some(),
    ) {
        (true, false, Some(_), None, true) => "panel",
        (false, true, None, Some(1..), true) => "workspace",
        (false, true, None, None, false) if !plugin.secretary_chat.unwrap_or(false) => "workspace",
        (false, false, None, None, false) => "page",
        _ => return Err("The requested placement does not match the plugin.".into()),
    };
    let secretary = if snapshot.secretary_model {
        Some("model")
    } else if plugin.secretary_chat == Some(true) {
        Some("chat")
    } else {
        None
    };
    let (html, csp) = linux::plugin_document(
        &snapshot.script,
        placement == "workspace",
        placement == "panel",
    );
    Ok(json!({
        "id":plugin.id, "name":plugin.name, "html":html, "csp":csp, "placement":placement,
        "secretary":secretary, "tracker":snapshot.tracker,
    }))
}

// The shell pins the reviewed package to the sending WebContents, and checks
// real user activation before forwarding proposal, chat and report actions.
fn workspace_request(profile: &Path, engine: &Engine, args: &Value) -> Result<Value, String> {
    let plugin: PagePlugin = arg(args, "package")?;
    let snapshot = linux::open(profile, &plugin)?;
    let wire = args["wire"].as_str().ok_or("Invalid plugin request.")?;
    match args["handler"].as_str() {
        Some("hohSecretaryChat") if plugin.secretary_chat == Some(true) => {
            let event =
                secretary_chat::Request::parse(wire).ok_or("Invalid Cabinet chat input.")?;
            Ok(json!(event))
        }
        Some("hohSecretaryPropose") if snapshot.secretary_model => secretary::propose(engine, wire),
        Some("hohWorkspaceTracker")
            if snapshot.tracker && wire.len() <= tracker::MAX_WIRE_BYTES =>
        {
            tracker_request(profile, &plugin.id, wire)
        }
        _ => Err("The plugin has no access to this command.".into()),
    }
}

fn tracker_request(profile: &Path, id: &str, wire: &str) -> Result<Value, String> {
    use tracker::Request::*;
    let reply = |request_id, value: Result<Value, String>| match value {
        Ok(value) => json!({"requestId":request_id, "value":value}),
        Err(error) => json!({"requestId":request_id, "error":error,
            "code":if error == storage::CONFLICT {"conflict"} else {"storage_error"}}),
    };
    match serde_json::from_str(wire).map_err(|_| "Invalid tracker request.")? {
        StorageLoad { request_id } if request_id != 0 => Ok(reply(
            request_id,
            storage::load(profile, id).map(|v| json!(v)),
        )),
        StorageSave {
            request_id,
            revision,
            data,
        } if request_id != 0 => Ok(reply(
            request_id,
            storage::save(profile, id, revision.as_deref(), &data).map(|v| json!(v)),
        )),
        UseHostBackground { request_id } if request_id != 0 => {
            Ok(json!({"requestId":request_id,"value":null}))
        }
        ReportOpen {
            request_id,
            html,
            bounds,
        } if request_id != 0
            && !html.trim().is_empty()
            && html.len() <= tracker::MAX_HTML_BYTES
            && tracker::valid_bounds(&bounds) =>
        {
            Ok(json!({"requestId":request_id,"value":null,"csp":crate::html_preview::CSP}))
        }
        ReportResize { bounds } if bounds.as_ref().is_none_or(tracker::valid_bounds) => {
            Ok(Value::Null)
        }
        ReportClose => Ok(Value::Null),
        _ => Err("Invalid tracker request.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn opening_rechecks_the_reviewed_package_and_workspace_channel() {
        let profile = tempfile::tempdir().unwrap();
        let package = profile.path().join("external_plugins/hello-workspace");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("ui.js"),
            include_bytes!("../../../../docs/examples/hello-workspace/ui.js"),
        )
        .unwrap();
        let mut manifest: Value = serde_json::from_str(include_str!(
            "../../../../docs/examples/hello-workspace/hoh-package.json"
        ))
        .unwrap();
        manifest["requires"]["services"]["ui"]["protocolVersions"] = json!([6]);
        manifest["requestedPermissions"]["ui"] =
            json!(["page", "storage", "reportPreview", "secretaryChat"]);
        fs::write(package.join("hoh-package.json"), manifest.to_string()).unwrap();
        let item = linux::catalog(profile.path())
            .unwrap()
            .packages
            .pop()
            .unwrap();
        let mut args = json!({ "package": item, "workspaceId": 7, "onEvent": "__CHANNEL__:42" });
        let page = open(profile.path(), &args).unwrap();
        assert_eq!(page["placement"], "workspace");
        assert_eq!(page["secretary"], "chat");
        assert_eq!(page["tracker"], true);
        let csp = page["csp"].as_str().unwrap();
        assert!(csp.contains("script-src 'sha256-"));
        assert!(csp.contains("sandbox allow-scripts"));
        assert!(csp.contains("connect-src 'none'"));
        args["onEvent"] = json!(null);
        assert!(open(profile.path(), &args).is_err());
        args["onEvent"] = json!("__CHANNEL__:42");
        args["panelId"] = json!(1);
        assert!(open(profile.path(), &args).is_err());
        args["panelId"] = json!(null);
        fs::write(package.join("ui.js"), b"export function mount() {}").unwrap();
        assert!(open(profile.path(), &args).is_err());
    }

    #[test]
    fn tracker_storage_is_per_package_and_rejects_stale_revisions() {
        let profile = tempfile::tempdir().unwrap();
        let load = r#"{"action":"storageLoad","requestId":1}"#;
        let save = r#"{"action":"storageSave","requestId":2,"revision":null,"data":"{}"}"#;
        let request = |id, wire| tracker_request(profile.path(), id, wire).unwrap();
        assert_eq!(request("first", save)["requestId"], 2);
        assert_eq!(request("first", save)["code"], "conflict");
        assert_eq!(request("first", load)["value"]["data"], "{}");
        assert_eq!(request("second", load)["value"]["data"], Value::Null);
        let forged = r#"{"action":"storageLoad","requestId":3,"package":"first"}"#;
        assert!(tracker_request(profile.path(), "second", forged).is_err());
    }

    #[test]
    fn report_requires_valid_bounds_and_the_sandbox_policy() {
        let mut report = json!({
            "action":"reportOpen", "requestId":1, "html":"<main>Report</main>",
            "bounds": {"x":-4, "y":24, "width":90, "height":160}
        });
        let run = |value: &Value| tracker_request(Path::new("."), "tracker", &value.to_string());
        assert_eq!(run(&report).unwrap()["csp"], crate::html_preview::CSP);
        report["bounds"]["width"] = json!(0);
        assert!(run(&report).is_err());
    }
}
