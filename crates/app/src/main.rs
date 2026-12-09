#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> Result<(), slint::PlatformError> {
    let qa = std::env::args_os().skip(1).any(|arg| arg == "--qa");
    crafting_table_app::run(std::sync::Arc::new(
        crafting_table_app::DesktopPlatform::new(qa),
    ))
}

#[cfg(target_os = "android")]
fn main() {}
