//! Native capabilities for a Workspace page that declares UI SDK v6.
#[cfg(feature = "desktop")]
use super::linux;
use super::{WorkspaceBounds, storage};
#[cfg(feature = "desktop")]
use gtk::{glib, prelude::*};
#[cfg(feature = "desktop")]
use javascriptcore::ValueExt;
use serde::Deserialize;
#[cfg(feature = "desktop")]
use serde_json::{Value, json};
#[cfg(feature = "desktop")]
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
#[cfg(feature = "desktop")]
use webkit2gtk::{LoadEvent, UserContentManager, UserContentManagerExt, WebView, WebViewExt};

#[cfg(feature = "desktop")]
const HANDLER: &str = "hohWorkspaceTracker";
// A valid JSON document can contain quotes, backslashes and whitespace; reserve space
// for their escaping when that document is sent as the bridge's data string.
pub(super) const MAX_WIRE_BYTES: usize = 2 * storage::MAX_DATA_BYTES + 4096;
pub(super) const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
#[cfg(feature = "desktop")]
const ACTIVATION_WINDOW: Duration = Duration::from_millis(750);

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Request {
    UseHostBackground {
        request_id: u32,
    },
    StorageLoad {
        request_id: u32,
    },
    StorageSave {
        request_id: u32,
        revision: Option<String>,
        data: String,
    },
    ReportOpen {
        request_id: u32,
        html: String,
        bounds: WorkspaceBounds,
    },
    ReportResize {
        bounds: Option<WorkspaceBounds>,
    },
    ReportClose,
}

#[cfg(feature = "desktop")]
enum StorageRequest {
    Load,
    Save {
        revision: Option<String>,
        data: String,
    },
}

#[cfg(feature = "desktop")]
pub(super) struct Bridge {
    profile: PathBuf,
    package_id: String,
    document: Cell<u64>,
    activation: Cell<Option<Instant>>,
    storage_busy: Cell<bool>,
}

#[cfg(feature = "desktop")]
impl Bridge {
    pub(super) fn new(profile: PathBuf, package_id: String) -> Rc<Self> {
        Rc::new(Self {
            profile,
            package_id,
            document: Cell::new(0),
            activation: Cell::new(None),
            storage_busy: Cell::new(false),
        })
    }

    fn reset_document(&self, view: &WebView) {
        self.activation.set(None);
        self.document.set(self.document.get().wrapping_add(1));
        linux::close_report(view);
    }

    fn request(self: &Rc<Self>, view: &WebView, wire: &str) {
        if wire.len() > MAX_WIRE_BYTES || !linux::owns_workspace_view(view) {
            return;
        }
        match serde_json::from_str(wire) {
            Ok(Request::UseHostBackground { request_id }) if request_id != 0 => {
                linux::use_host_background(view);
                publish(view, json!({ "requestId": request_id, "value": null }));
            }
            Ok(Request::StorageLoad { request_id }) if request_id != 0 => {
                self.storage(view, request_id, StorageRequest::Load);
            }
            Ok(Request::StorageSave {
                request_id,
                revision,
                data,
            }) if request_id != 0 => {
                self.storage(view, request_id, StorageRequest::Save { revision, data });
            }
            Ok(Request::ReportOpen {
                request_id,
                html,
                bounds,
            }) if request_id != 0 => {
                self.open_report(view, request_id, html, bounds);
            }
            Ok(Request::ReportResize { bounds }) if bounds.as_ref().is_none_or(valid_bounds) => {
                linux::resize_report(view, bounds);
            }
            Ok(Request::ReportClose) => linux::close_report(view),
            _ => {}
        }
    }

    fn open_report(&self, view: &WebView, request_id: u32, html: String, bounds: WorkspaceBounds) {
        if !view.is_mapped()
            || !self
                .activation
                .take()
                .is_some_and(|at| at.elapsed() < ACTIVATION_WINDOW)
        {
            return publish_error(
                view,
                request_id,
                "activation_required",
                "Open the report from the Workspace page.",
            );
        }
        if html.len() > MAX_HTML_BYTES || html.trim().is_empty() || !valid_bounds(&bounds) {
            return publish_error(
                view,
                request_id,
                "invalid_report",
                "A report needs HTML within 2 MiB and a valid viewport.",
            );
        }
        match linux::open_report(view, html, bounds) {
            Ok(()) => publish(view, json!({ "requestId": request_id, "value": null })),
            Err(error) => publish_error(view, request_id, "report_error", &error),
        }
    }

    fn storage(self: &Rc<Self>, view: &WebView, request_id: u32, request: StorageRequest) {
        if self.storage_busy.replace(true) {
            return publish_error(
                view,
                request_id,
                "busy",
                "A Workspace storage operation is already in progress.",
            );
        }
        let owner = view.downgrade();
        let bridge = Rc::clone(self);
        let profile = self.profile.clone();
        let package_id = self.package_id.clone();
        let document = self.document.get();
        glib::MainContext::default().spawn_local(async move {
            let result = tauri::async_runtime::spawn_blocking(move || {
                let value =
                    match request {
                        StorageRequest::Load => {
                            serde_json::to_value(storage::load(&profile, &package_id)?)
                        }
                        StorageRequest::Save { revision, data } => serde_json::to_value(
                            storage::save(&profile, &package_id, revision.as_deref(), &data)?,
                        ),
                    };
                value.map_err(|_| "The Workspace storage response is unavailable.".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("The Workspace storage operation was interrupted.".into()));
            bridge.storage_busy.set(false);
            let Some(view) = owner.upgrade().filter(linux::owns_workspace_view) else {
                return;
            };
            if bridge.document.get() != document {
                return;
            }
            match result {
                Ok(value) => publish(&view, json!({ "requestId": request_id, "value": value })),
                Err(error) => {
                    let code = if error == storage::CONFLICT {
                        "conflict"
                    } else {
                        "storage_error"
                    };
                    publish_error(&view, request_id, code, &error);
                }
            }
        });
    }
}

pub(super) fn valid_bounds(rect: &WorkspaceBounds) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && [rect.width, rect.height]
            .into_iter()
            .all(|value| value > 0.0 && value <= 32_768.0)
}

#[cfg(feature = "desktop")]
fn publish_error(view: &WebView, request_id: u32, code: &str, error: &str) {
    publish(
        view,
        json!({ "requestId": request_id, "code": code, "error": error }),
    );
}

#[cfg(feature = "desktop")]
fn publish(view: &WebView, detail: Value) {
    view.evaluate_javascript(
        &format!("window.dispatchEvent(new CustomEvent('hoh-workspace-tracker-reply', {{detail: {detail}}}));"),
        None,
        None,
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}

#[cfg(feature = "desktop")]
pub(super) fn attach(
    view: &WebView,
    manager: &UserContentManager,
    bridge: Rc<Bridge>,
) -> Result<(), String> {
    let owner = view.downgrade();
    let incoming = Rc::clone(&bridge);
    manager.connect_script_message_received(Some(HANDLER), move |_, result| {
        if let Some(view) = owner.upgrade()
            && let Some(value) = result.js_value().filter(|value| value.is_string())
        {
            incoming.request(&view, value.to_str().as_str());
        }
    });
    if !manager.register_script_message_handler(HANDLER) {
        return Err("The Workspace storage and report bridge could not be registered.".into());
    }
    let pointer = Rc::clone(&bridge);
    view.connect_button_press_event(move |view, event| {
        if event.button() == 1 && view.is_mapped() && linux::owns_workspace_view(view) {
            pointer.activation.set(Some(Instant::now()));
        }
        glib::Propagation::Proceed
    });
    let keyboard = Rc::clone(&bridge);
    view.connect_key_press_event(move |view, event| {
        use gtk::gdk::keys::constants as key;
        if [key::Return, key::KP_Enter, key::space].contains(&event.keyval())
            && view.is_mapped()
            && linux::owns_workspace_view(view)
        {
            keyboard.activation.set(Some(Instant::now()));
        }
        glib::Propagation::Proceed
    });
    let hidden = Rc::clone(&bridge);
    view.connect_unmap(move |_| hidden.activation.set(None));
    let unfocused = Rc::clone(&bridge);
    view.connect_focus_out_event(move |_, _| {
        unfocused.activation.set(None);
        glib::Propagation::Proceed
    });
    let loading = Rc::clone(&bridge);
    view.connect_load_changed(move |view, event| {
        if event == LoadEvent::Started {
            loading.reset_document(view);
        }
    });
    view.connect_web_process_terminated(move |view, _| bridge.reset_document(view));
    Ok(())
}
