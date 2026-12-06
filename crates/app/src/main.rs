#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> Result<(), slint::PlatformError> {
    antou_app::run(std::sync::Arc::new(antou_app::DesktopPlatform))
}

#[cfg(target_os = "android")]
fn main() {}
