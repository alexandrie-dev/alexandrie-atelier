//! Window inventory of linked plugins and their current loader state.
use crate::memory_provider::MemoryProviderInfoKey;
use hoh_kernel::{Cfg, Context, FiberState, Inject, NoConfig, Plugin, Service};
use hoh_loader::{EntryStatus, LoaderKey};
use hoh_protocol::{PluginInventoryItem, PluginListParams};
use hoh_sdk_jsonrpc_server::HohRpcMethods;
use hoh_session::Session;
use hoh_session::{SessionId, Sessions};
use serde_json::Value;
use serde_json::json;

#[derive(Inject)]
pub struct Deps {
    loader: Service<LoaderKey>,
    methods: Service<HohRpcMethods>,
    sessions: Service<Sessions>,
}
pub struct PluginInventory;

fn memory_panel(session: &Session, record: &str) -> Option<Value> {
    let events = session.own_events();
    let entries = events.iter().filter(|event| event.event_type() == record);
    let latest = entries
        .clone()
        .max_by_key(|event| event.data()["turn"].as_u64())?;
    // A readiness message can arrive while a save is still running. Keep the latest
    // action for the current scope visible, even if its completion arrived later.
    let action = entries
        .filter(|event| {
            event.data()["projectId"] == latest.data()["projectId"] && event.data()["ready"] != true
        })
        .max_by_key(|event| event.data()["turn"].as_u64());
    Some(action.unwrap_or(latest).data().clone())
}

impl Plugin for PluginInventory {
    const NAME: &'static str = "hoh:plugin-inventory";
    type Config = NoConfig;
    type Deps = Deps;
    async fn apply(ctx: Context, deps: Deps, _: Cfg<NoConfig>) -> Result<(), hoh_kernel::Error> {
        let services = ctx.root();
        deps.methods
            .register(&ctx, "hoh/plugins/list", move |params| {
                let loader = deps.loader.clone();
                let sessions = deps.sessions.clone();
                let services = services.clone();
                async move {
                    let params: PluginListParams = serde_json::from_value(params)?;
                    let session = params
                        .session_id
                        .as_ref()
                        .and_then(|id| sessions.get(&SessionId::from(id.clone())));
                    let mut plugins = Vec::new();
                    for (id, text) in hoh_authored_plugins::PLUGINS {
                        let manifest: Value = serde_json::from_str(text)?;
                        let address = format!("include:author-{id}");
                        let entry = loader.resolve(&address);
                        let (status, diagnostic) = match (loader.diagnostic_kind(&address), entry) {
                            (Some("configuration-error"), _) => (
                                "configuration-error",
                                Some("Plugin configuration or resolution failed".into()),
                            ),
                            (Some(_), _) => {
                                ("apply-error", Some("Plugin failed to activate".into()))
                            }
                            (None, None) => {
                                ("unmounted", Some("Not present in this composition".into()))
                            }
                            (None, Some(entry)) if entry.disabled => ("disabled", None),
                            (None, Some(entry)) if entry.status == EntryStatus::Unresolved => (
                                "configuration-error",
                                Some("Plugin configuration or resolution failed".into()),
                            ),
                            (None, Some(entry)) => match entry.fiber {
                                Some(fiber) if fiber.state() == FiberState::Active => {
                                    ("mounted", None)
                                }
                                Some(fiber) if fiber.state() == FiberState::Failed => {
                                    ("apply-error", Some("Plugin failed to activate".into()))
                                }
                                _ => ("pending", Some("Plugin is waiting for its services".into())),
                            },
                        };
                        let record = manifest
                            .get("panel")
                            .and_then(|v| v.get("record"))
                            .and_then(Value::as_str)
                            .map(|record| format!("plugin:{id}/{record}"));
                        let data = session.as_ref().and_then(|session| {
                            record.as_ref().and_then(|record| {
                                session
                                    .snapshot_events(None, None)
                                    .iter()
                                    .rev()
                                    .find(|event| event.event_type() == record)
                                    .map(|event| event.data().clone())
                            })
                        });
                        let diagnostic = diagnostic.or_else(|| {
                            (record.is_some() && params.session_id.is_some() && session.is_none())
                                .then(|| "Conversation is not loaded".into())
                        });
                        plugins.push(PluginInventoryItem {
                            id: (*id).into(),
                            manifest,
                            status: status.into(),
                            diagnostic,
                            data,
                        });
                    }
                    if let Some(memory) = services.get::<MemoryProviderInfoKey>()
                        && let Some(provider) = memory.installed().await
                    {
                        let record = format!("plugin:{}/capture", provider.id);
                        let mut manifest = json!({
                            "id": provider.id,
                            "name": provider.name,
                            "version": provider.version,
                            "runtime": "external-memory-provider",
                            "managed": provider.managed,
                            "description": "Shared personal and project memory for Atelier conversations.",
                            "permissions": { "observe": ["Scoped conversation text"], "network": ["Private connection to Mem0 Memory"] },
                            "panel": {"title": "Conversation memory", "record": "capture", "fields": [
                                {"key": "projectId", "label": "Project ID"},
                                {"key": "status", "label": "Last memory action"},
                            ]},
                        });
                        if let Some(repository) = &provider.repository {
                            manifest["repository"] = json!(repository);
                        }
                        plugins.push(PluginInventoryItem {
                            id: provider.id.clone(),
                            manifest,
                            status: "configured".into(),
                            diagnostic: None,
                            data: session.as_ref().and_then(|session| memory_panel(&session, &record)),
                        });
                    }
                    Ok(serde_json::to_value(plugins)?)
                }
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoh_kernel::Kernel;
    use hoh_session::{SessionStore, append_plugin_record};
    use serde_json::json;

    #[tokio::test]
    async fn a_ready_record_does_not_hide_the_result_of_a_save() {
        let kernel = Kernel::start();
        let store = SessionStore::new();
        let session = store
            .create(
                &kernel.root(),
                Some("memory-panel".into()),
                Default::default(),
            )
            .unwrap();
        let record = "plugin:mem0/capture";
        let write = |turn, project, ready, status| {
            append_plugin_record(
                &session,
                record,
                json!({"turn": turn, "projectId": project, "ready": ready, "status": status}),
            )
            .unwrap();
        };
        write(2, "project", true, "Ready for explicit memory requests");
        write(1, "project", false, "Saved a project fact");
        assert_eq!(
            memory_panel(&session, record).unwrap()["status"],
            "Saved a project fact"
        );
        write(3, "project", false, "Memory writes are busy");
        write(0, "project", false, "Older result");
        assert_eq!(
            memory_panel(&session, record).unwrap()["status"],
            "Memory writes are busy"
        );
        write(4, "new project", true, "Ready for explicit memory requests");
        assert_eq!(
            memory_panel(&session, record).unwrap()["projectId"],
            "new project"
        );
        kernel.shutdown().await;
    }
}
