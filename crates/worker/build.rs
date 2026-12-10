use std::{env, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    let sources = ["Host.cs", "Terminal.cs", "Desktop.cs", "IsolatedDesktop.cs"];
    let code = PathBuf::from("src/workspace/windows");
    for name in sources {
        println!("cargo:rerun-if-changed={}", code.join(name).display());
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let net = PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join(r"Microsoft.NET\Framework64\v4.0.30319");
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ct-windows-tools.exe");
    let dos = |path: PathBuf| path.to_string_lossy().replace('/', "\\");
    let mut compiler = Command::new(net.join("csc.exe"));
    compiler.args([
        "/nologo",
        "/optimize+",
        "/utf8output",
        "/codepage:65001",
        "/reference:System.Drawing.dll",
        "/reference:System.Windows.Forms.dll",
        "/reference:System.Web.Extensions.dll",
    ]);
    for reference in [
        "UIAutomationClient.dll",
        "UIAutomationTypes.dll",
        "WindowsBase.dll",
    ] {
        compiler.arg(format!(
            "/reference:{}",
            dos(net.join("WPF").join(reference))
        ));
    }
    compiler.arg(format!("/out:{}", dos(out)));
    for name in sources {
        compiler.arg(dos(manifest.join(&code).join(name)));
    }
    let output = compiler.output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Windows tools helper build failed\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}
