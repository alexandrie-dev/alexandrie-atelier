pub mod agent_sessions;
pub mod approval;
#[cfg(all(feature = "desktop", any(target_os = "linux", target_os = "macos")))]
pub mod auto_update;
pub mod bridge;
#[cfg_attr(windows, path = "chat_secrets/windows.rs")]
pub mod chat_secrets;
#[cfg(all(
    any(feature = "desktop", feature = "electron"),
    any(target_os = "linux", target_os = "macos")
))]
mod desktop_lock;
pub mod engine;
pub mod errors;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod external_ui;
pub mod folders;
pub mod git_workspace;
pub mod image_asset;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod keybindings_file;
#[cfg(all(feature = "lan", any(target_os = "linux", target_os = "macos")))]
pub mod lan;
#[cfg(any(feature = "desktop", feature = "electron"))]
mod managed_projects;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod memory_setup;
#[cfg(feature = "desktop")]
pub mod native;
pub mod opener;
#[cfg(any(feature = "desktop", feature = "electron"))]
mod harness_setup;
#[cfg(any(feature = "desktop", feature = "electron"))]
mod pi_setup;
#[cfg(feature = "desktop")]
mod platform;
#[cfg(all(feature = "probe", target_os = "linux"))]
pub mod probe;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod project_actions;
pub mod project_files;
#[cfg(all(feature = "desktop", target_os = "linux"))]
mod project_folder_drop;
pub mod questions;
#[cfg(all(
    any(feature = "desktop", feature = "electron"),
    any(target_os = "linux", target_os = "macos")
))]
pub mod remote_image;
#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod session_import;
pub mod workspace;
pub mod zoom;

pub fn probe_compiled() -> bool {
    cfg!(all(feature = "probe", target_os = "linux"))
}

#[cfg(any(feature = "desktop", feature = "electron"))]
pub mod html_preview;

#[cfg(all(feature = "desktop", target_os = "linux"))]
pub mod clipboard_image;

#[cfg(feature = "electron")]
pub mod electron;
#[cfg(any(feature = "desktop", feature = "electron"))]
mod host_config;

#[cfg(all(
    any(feature = "desktop", feature = "electron"),
    any(target_os = "linux", target_os = "macos")
))]
mod github_download;
