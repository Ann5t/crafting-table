//! Shared native client for the Crafting Table center.

mod activity;
mod api;
mod chatgpt_login;
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(all(windows, target_arch = "x86_64"))]
mod dictation;
#[path = "../../../shared/display_icons.rs"]
mod display_icons;
mod drafts;
mod image_upload;
#[cfg(windows)]
mod local_executor;
mod media;
#[path = "../../../shared/model_providers.rs"]
mod model_providers;
#[cfg(windows)]
mod notifications;
mod platform;
mod replies;
mod rich_chat;
mod session;
mod view;
mod worker;
#[path = "../../../shared/workspaces.rs"]
mod workspaces;

#[cfg(not(target_os = "android"))]
pub use desktop::DesktopPlatform;
pub use platform::{
    BackHandler, FileDrop, FileDropHandler, InputFile, LocalRecord, MAX_IMPORTED_FILES, Platform,
    Settings,
};

slint::include_modules!();

/// Run the native event loop using the host operating system's platform services.
pub fn run(platform: std::sync::Arc<dyn Platform>) -> Result<(), slint::PlatformError> {
    session::run(platform)
}
