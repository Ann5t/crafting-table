#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> Result<(), slint::PlatformError> {
    crafting_table_app::run(std::sync::Arc::new(crafting_table_app::DesktopPlatform))
}

#[cfg(target_os = "android")]
fn main() {}
