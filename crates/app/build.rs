fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        slint_build::compile_with_config(
            "ui/antou-android.slint",
            config.embed_resources(slint_build::EmbedResourcesKind::EmbedFiles),
        )?;
    } else {
        slint_build::compile_with_config("ui/antou.slint", config)?;
    }
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set("ProductName", "工作台 (Crafting Table)");
        resource.set("FileDescription", "工作台 (Crafting Table)");
        resource.set("OriginalFilename", "antou.exe");
        resource.set_icon("ui/antou.ico");
        resource.compile()?;
    }
    println!("cargo:rerun-if-changed=ui/antou.ico");
    Ok(())
}
