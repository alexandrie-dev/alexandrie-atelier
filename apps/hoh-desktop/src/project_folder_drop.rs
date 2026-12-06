use std::{cell::RefCell, collections::HashSet, rc::Rc};

use gtk::{gdk, prelude::*};
use serde::Serialize;
use tauri::{Emitter, Manager};
use webkit2gtk::WebViewExt;

#[derive(Clone, Serialize)]
struct ProjectFolderDrop {
    x: f64,
    y: f64,
    paths: Vec<String>,
}

#[derive(Default)]
struct Drag {
    context: Option<gdk::DragContext>,
    uris: Option<Vec<String>>,
    drop_point: Option<(f64, f64)>,
}

impl Drag {
    fn observe(&mut self, context: &gdk::DragContext) {
        if self.context.as_ref() != Some(context) {
            *self = Self {
                context: Some(context.clone()),
                ..Self::default()
            };
        }
    }

    fn emit_drop(&mut self, app: &tauri::AppHandle) {
        let Some((x, y)) = self.drop_point else {
            return;
        };
        let Some(uris) = self.uris.take() else { return };
        self.drop_point = None;
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let paths = local_directories(&uris);
            if !paths.is_empty() {
                let _ = app.emit_to(
                    "main",
                    "atelier-project-folder-drop",
                    ProjectFolderDrop { x, y, paths },
                );
            }
        });
    }
}

pub fn install(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    window.with_webview(move |platform| {
        let view = platform.inner();
        let drag = Rc::new(RefCell::new(Drag::default()));

        // WebKit can request the URI list during hover or after the button is released.
        // Match it to the GTK drop context and leave the DOM drag/attachment handling active.
        {
            let drag = drag.clone();
            let app = app.clone();
            view.connect_drag_data_received(move |_, context, _, _, data, _, _| {
                let uris = data.uris();
                if uris.is_empty() {
                    return;
                }
                let mut drag = drag.borrow_mut();
                drag.observe(context);
                drag.uris = Some(uris.iter().take(32).map(ToString::to_string).collect());
                drag.emit_drop(&app);
            });
        }
        view.connect_drag_drop(move |view, context, x, y, _| {
            let zoom = view.zoom_level();
            let mut drag = drag.borrow_mut();
            drag.observe(context);
            drag.drop_point = Some((f64::from(x) / zoom, f64::from(y) / zoom));
            drag.emit_drop(&app);
            false
        });
    })
}

fn local_directories(uris: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    uris.iter()
        .filter_map(|uri| {
            let url = url::Url::parse(uri).ok()?;
            if url.scheme() != "file"
                || url.host_str().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return None;
            }
            let directory = url.to_file_path().ok()?.canonicalize().ok()?;
            if !directory.is_dir() {
                return None;
            }
            directory.into_os_string().into_string().ok()
        })
        .filter(|directory| seen.insert(directory.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn only_canonical_local_directories_can_be_added_from_a_drop() {
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path().join("Rapport 100% # Луна");
        let alias = fixture.path().join("alias");
        let file = fixture.path().join("readme.txt");
        fs::create_dir(&directory).unwrap();
        fs::write(&file, "fixture").unwrap();
        symlink(&directory, &alias).unwrap();
        let uri = |path| url::Url::from_file_path(path).unwrap().to_string();

        assert_eq!(
            local_directories(&[
                uri(&alias),
                uri(&directory),
                uri(&file),
                "file://elsewhere/tmp".into(),
                "https://example.invalid/project".into(),
                format!("{}#different", uri(&directory)),
            ]),
            [directory.canonicalize().unwrap().to_str().unwrap()],
        );
    }
}
