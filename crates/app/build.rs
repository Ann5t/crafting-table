fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into());
    let target_os = std::env::var("CARGO_CFG_TARGET_OS");
    match target_os.as_deref() {
        Ok("android") => slint_build::compile_with_config(
            "ui/crafting-table-android.slint",
            config.embed_resources(slint_build::EmbedResourcesKind::EmbedFiles),
        )?,
        Ok("windows") => {
            slint_build::compile_with_config("ui/crafting-table-windows.slint", config)?
        }
        _ => slint_build::compile_with_config("ui/crafting-table.slint", config)?,
    }
    #[cfg(windows)]
    if target_os.as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set("ProductName", "工作台 (Crafting Table)");
        resource.set("FileDescription", "工作台 (Crafting Table)");
        resource.set("OriginalFilename", "crafting-table.exe");
        resource.set_icon("ui/crafting-table.ico");
        resource.compile()?;
    }
    println!("cargo:rerun-if-changed=ui/crafting-table.ico");
    Ok(())
}
