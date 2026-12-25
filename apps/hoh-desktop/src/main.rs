#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager};

fn startup_notice(error: &str) -> (&'static str, String) {
    let already_open = error.starts_with("Atelier is already running or an update is in progress.");
    let title = if already_open {
        "Atelier is already open"
    } else {
        "Atelier could not recover the update"
    };
    let message = if already_open {
        error.to_owned()
    } else {
        let error = error.replace("HoH", "Atelier");
        format!(
            "Atelier could not finish starting or recover an interrupted update.\n\n{error}\n\nKeep this installation folder unchanged. If Atelier opens, retry safe recovery with hoh-desktop --hoh-recover-update. If this binary will not start, use the recovery launcher beside the installation: ./hoh-recover-update on Linux or a hidden .hoh-…-recover-update file on macOS. If the launcher is absent or recovery fails, include this message when asking for help."
        )
    };
    (title, message)
}

fn show_startup_error(error: &str) {
    let (title, message) = startup_notice(error);
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        if gtk::init().is_ok() {
            let dialog = gtk::MessageDialog::new(
                None::<&gtk::Window>,
                gtk::DialogFlags::MODAL,
                gtk::MessageType::Error,
                gtk::ButtonsType::Close,
                title,
            );
            dialog.set_secondary_text(Some(&message));
            dialog.run();
            dialog.close();
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSAlert;
        use objc2_foundation::NSString;
        if let Some(main) = MainThreadMarker::new() {
            let alert = NSAlert::new(main);
            alert.setMessageText(&NSString::from_str(title));
            alert.setInformativeText(&NSString::from_str(&message));
            alert.addButtonWithTitle(&NSString::from_str("Close"));
            alert.runModal();
            return;
        }
    }
    eprintln!("{message}");
}

fn setup_application(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    app.manage(hoh_desktop::lan::ipc::Lan::new(&app.path().app_data_dir()?));

    #[cfg(target_os = "macos")]
    hoh_desktop::html_preview::create_main_window(app)?;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    app.state::<hoh_desktop::auto_update::Installation>()
        .watch_update_worker(app.handle().clone());
    // Tauri creates configured windows before setup, so probes can safely attach
    // observers to an already-loaded main WebView.
    #[cfg(all(feature = "probe", target_os = "linux"))]
    {
        hoh_desktop::probe::trace("setup:application:start");
        hoh_desktop::probe::setup(app)
    }
    #[cfg(not(all(feature = "probe", target_os = "linux")))]
    {
        hoh_desktop::native::setup(app)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn defer_exit(app: &tauri::AppHandle, user_quit: bool) -> bool {
    let installation = app.state::<hoh_desktop::auto_update::Installation>();
    if user_quit {
        installation.report_user_quit();
    }
    installation.defer_exit()
}

#[derive(Default)]
struct DesktopShutdown {
    started: AtomicBool,
    finished: AtomicBool,
}

impl DesktopShutdown {
    /// Keep close requests deferred while one shutdown worker owns cleanup.
    fn begin_once(&self, start: impl FnOnce()) -> bool {
        if self.finished.load(Ordering::Acquire) {
            return false;
        }
        if !self.started.swap(true, Ordering::AcqRel) {
            start();
        }
        true
    }
}

fn begin_desktop_shutdown(app: &tauri::AppHandle, exit_code: i32) -> bool {
    let state = app.state::<DesktopShutdown>();
    state.begin_once(|| {
        let _ = app.emit("hoh-desktop-closing", ());
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let stopped = app
                .try_state::<hoh_desktop::native::Host>()
                .is_none_or(|host| hoh_desktop::native::shutdown(&app, &host));
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if stopped {
                app.state::<hoh_desktop::auto_update::Installation>()
                    .acknowledge_shutdown();
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let _ = stopped;
            app.state::<DesktopShutdown>()
                .finished
                .store(true, Ordering::Release);
            app.exit(exit_code);
        });
    })
}

#[cfg(test)]
mod shutdown_tests {
    use super::DesktopShutdown;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn repeated_window_close_and_exit_requests_start_one_shutdown() {
        let state = DesktopShutdown::default();
        let shutdown_calls = AtomicUsize::new(0);

        // A window X and a platform quit shortcut can both reach these paths.
        for _source in ["window-close", "quit-shortcut", "exit-request", "repeat-x"] {
            assert!(state.begin_once(|| {
                shutdown_calls.fetch_add(1, Ordering::SeqCst);
            }));
        }

        assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
        state.finished.store(true, Ordering::Release);
        assert!(!state.begin_once(|| {
            shutdown_calls.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod startup_notice_tests {
    use super::startup_notice;

    #[test]
    fn recovery_startup_notice_names_safe_next_steps() {
        let (title, message) = startup_notice("synthetic recovery failure");
        assert_eq!(title, "Atelier could not recover the update");
        assert!(message.contains("hoh-desktop --hoh-recover-update"));
        assert!(message.contains("./hoh-recover-update"));
        assert!(message.contains("Keep this installation folder unchanged"));
        assert!(message.contains("synthetic recovery failure"));
    }

    #[test]
    fn occupied_instance_notice_keeps_the_existing_window_guidance() {
        let (title, message) = startup_notice(
            "Atelier is already running or an update is in progress. Switch to its open window.",
        );
        assert_eq!(title, "Atelier is already open");
        assert!(message.contains("Switch to its open window"));
        assert!(!message.contains("hoh-recover-update"));
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;

        let mut args = std::env::args_os();
        if args
            .next()
            .is_some_and(|program| program.to_str().is_none())
        {
            // GTK 3 reads argv[0] as UTF-8. Re-exec the same binary with a valid name.
            let error = std::process::Command::new("/proc/self/exe")
                .arg0("hoh-desktop")
                .args(args)
                .exec();
            eprintln!("Failed to restart Atelier with a UTF-8 launch name: {error}");
            std::process::exit(1);
        }
    }

    #[cfg(all(feature = "probe", target_os = "linux"))]
    hoh_desktop::probe::trace("process:start");
    let context = tauri::generate_context!();
    #[cfg(target_os = "macos")]
    let context = {
        let mut context = context;
        for window in &mut context.config_mut().app.windows {
            if window.label == "main" {
                window.create = false;
            }
        }
        context
    };
    let builder = tauri::Builder::default().manage(DesktopShutdown::default());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let builder =
        match hoh_desktop::auto_update::Installation::startup(&context.package_info().version) {
            Ok(Some(installation)) => builder.manage(installation),
            Ok(None) => return,
            Err(error) => {
                show_startup_error(&error);
                std::process::exit(1);
            }
        };
    #[cfg(target_os = "linux")]
    let builder = builder.manage(hoh_desktop::clipboard_image::ImagePasteGesture::default());
    builder
        .manage(hoh_desktop::html_preview::HtmlPreviews::default())
        .plugin(hoh_desktop::native::main_security_plugin())
        .on_permission_request(hoh_desktop::native::webview_permission)
        .invoke_handler(tauri::generate_handler![
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_settings,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_host_watch,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_host_pipe,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_client_address,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_client_watch,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_client_pipe,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::lan::ipc::lan_client_disconnect,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::auto_update::auto_update,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::auto_update::check_for_update,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::auto_update::open_update_releases,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::auto_update::desktop_ui_ready,
            #[cfg(windows)]
            hoh_desktop::native::check_for_update,
            #[cfg(windows)]
            hoh_desktop::native::open_update_releases,
            hoh_desktop::native::engine_request,
            hoh_desktop::native::environment_platform,
            hoh_desktop::native::subscribe_engine_notifications,
            hoh_desktop::native::pick_folder,
            hoh_desktop::native::harness_setup,
            hoh_desktop::native::pi_setup_read,
            hoh_desktop::native::pi_setup_save,
            hoh_desktop::native::select_cli_profile,
            hoh_desktop::native::scan_cli_profile,
            hoh_desktop::native::import_cli_sessions,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::native::save_chat_export,
            hoh_desktop::native::browse_folders,
            hoh_desktop::native::new_projects_root,
            hoh_desktop::native::create_named_project,
            hoh_desktop::native::scan_agent_session_projects,
            hoh_desktop::git_workspace::project_git,
            hoh_desktop::native::project_git_write,
            hoh_desktop::native::project_worktree,
            hoh_desktop::project_actions::project_action_run,
            hoh_desktop::project_actions::project_action_status,
            hoh_desktop::native::project_list_entries,
            hoh_desktop::native::project_search_contents,
            hoh_desktop::native::project_read_file,
            hoh_desktop::native::project_read_icon,
            hoh_desktop::native::project_save_plan,
            hoh_desktop::native::project_write_file,
            hoh_desktop::native::project_open_in_editor,
            hoh_desktop::native::project_available_editors,
            hoh_desktop::keybindings_file::keybindings_read,
            hoh_desktop::keybindings_file::keybindings_write,
            hoh_desktop::keybindings_file::keybindings_open,
            hoh_desktop::native::read_image_asset,
            hoh_desktop::native::read_video_asset,
            hoh_desktop::native::confirm_external_image,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            hoh_desktop::remote_image::read_remote_image,
            hoh_desktop::native::preview_html,
            hoh_desktop::external_ui::list_external_ui_plugins,
            hoh_desktop::external_ui::install_external_ui_plugin,
            hoh_desktop::external_ui::preview_external_ui_plugin,
            hoh_desktop::external_ui::confirm_external_ui_replacement,
            hoh_desktop::external_ui::rollback_external_ui_plugin,
            hoh_desktop::external_ui::list_marketplace_plugins,
            hoh_desktop::external_ui::read_marketplace_cover,
            hoh_desktop::memory_setup::memory_setup_plan,
            hoh_desktop::memory_setup::memory_setup,
            hoh_desktop::external_ui::install_marketplace_plugin,
            hoh_desktop::external_ui::remove_external_ui_plugin,
            hoh_desktop::external_ui::remove_rejected_external_ui_plugin,
            hoh_desktop::external_ui::open_external_ui_plugin,
            hoh_desktop::external_ui::layout_external_ui_workspace,
            hoh_desktop::external_ui::reply_external_ui_secretary,
            hoh_desktop::external_ui::update_external_ui_panel,
            #[cfg(target_os = "linux")]
            hoh_desktop::clipboard_image::read_pasted_image,
            #[cfg(target_os = "linux")]
            hoh_desktop::native::copy_file_path,
            hoh_desktop::native::open_link,
            hoh_desktop::native::question_answer,
            hoh_desktop::native::pending_engine_questions,
            hoh_desktop::native::question_secret_answer,
            hoh_desktop::native::store_chat_secret,
            hoh_desktop::native::approval_history,
            hoh_desktop::native::approval_current,
            hoh_desktop::native::approval_decide
        ])
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if defer_exit(window.app_handle(), true) {
                    api.prevent_close();
                    return;
                }
                if begin_desktop_shutdown(window.app_handle(), 0) {
                    api.prevent_close();
                }
            }
        })
        .setup(setup_application)
        .build(context)
        .expect("build HoH desktop")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { code, api, .. } = &event {
                if app
                    .state::<DesktopShutdown>()
                    .finished
                    .load(Ordering::Acquire)
                {
                    return;
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if defer_exit(app, code.is_none()) {
                    api.prevent_exit();
                    return;
                }
                if begin_desktop_shutdown(app, code.unwrap_or(0)) {
                    api.prevent_exit();
                }
            }
            if matches!(event, tauri::RunEvent::Exit) {
                #[cfg(all(feature = "probe", target_os = "linux"))]
                hoh_desktop::probe::trace("process:exit-event");
                // A forced OS exit may bypass ExitRequested. In that case the existing
                // synchronous cleanup still writes engine state before the process ends.
                if !app
                    .state::<DesktopShutdown>()
                    .started
                    .load(Ordering::Acquire)
                    && let Some(host) = app.try_state::<hoh_desktop::native::Host>()
                {
                    let stopped = hoh_desktop::native::shutdown(app, &host);
                    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                    let _ = stopped;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if stopped {
                        app.state::<hoh_desktop::auto_update::Installation>()
                            .acknowledge_shutdown();
                    }
                }
            }
        });
}
