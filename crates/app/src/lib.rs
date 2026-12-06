//! Shared native client for the Crafting Table center.

mod api;
#[cfg(not(target_os = "android"))]
mod desktop;
mod drafts;
mod platform;
mod session;
mod view;
mod worker;

#[cfg(not(target_os = "android"))]
pub use desktop::DesktopPlatform;
pub use platform::{InputFile, LocalRecord, Platform, Settings};

slint::include_modules!();

/// Run the native event loop using the host operating system's platform services.
pub fn run(platform: std::sync::Arc<dyn Platform>) -> Result<(), slint::PlatformError> {
    session::run(platform)
}
