use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf, Prefix},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const MAX_APPS: usize = 12;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Application {
    pub(crate) executable: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) args: Vec<String>,
}

fn registry(pair: &Path) -> PathBuf {
    pair.with_extension("desktop-apps.json")
}

fn checked_name(name: &str) -> Result<()> {
    ensure!(
        name == name.trim()
            && (1..=48).contains(&name.chars().count())
            && !name.chars().any(char::is_control)
            && !name.eq_ignore_ascii_case("editor"),
        "登记名须为 1 到 48 个字符，且不能使用保留名称 editor。"
    );
    Ok(())
}

impl Application {
    pub(crate) fn checked(&self) -> Result<Self> {
        ensure!(self.executable.is_absolute(), "请指定本机应用的绝对路径。");
        let file = self
            .executable
            .canonicalize()
            .context("独立桌面应用不存在或不可访问。")?;
        ensure!(
            matches!(file.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
                && file.is_file()
                && file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "请选择本地磁盘上的 Windows .exe 应用。"
        );
        let stem = file
            .file_stem()
            .and_then(|name| name.to_str())
            .context("应用名称须为文本。")?
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "cmd"
                    | "powershell"
                    | "pwsh"
                    | "conhost"
                    | "wt"
                    | "windowsterminal"
                    | "cscript"
                    | "wscript"
                    | "mshta"
                    | "rundll32"
                    | "regsvr32"
                    | "msiexec"
                    | "runas"
                    | "mmc"
                    | "regedit"
                    | "taskmgr"
                    | "explorer"
                    | "applicationframehost"
                    | "systemsettings"
                    | "notepad"
                    | "calc"
                    | "mspaint"
                    | "msedge"
                    | "chrome"
                    | "firefox"
            ) && !stem.starts_with("crafting-table")
                && !stem.starts_with("ct-win-tools")
                && !file
                    .components()
                    .any(|part| part.as_os_str().eq_ignore_ascii_case("WindowsApps")),
            "请选择可直接打开独立窗口的应用，命令解释器、系统启动器和应用别名不可登记。"
        );
        ensure!(
            self.args.len() <= 16
                && self
                    .args
                    .iter()
                    .all(|arg| arg.len() <= 1024 && !arg.contains('\0')),
            "最多可登记 16 个固定参数，每个参数最多 1024 字节。"
        );
        let text = file.to_str().context("应用路径须为文本。")?;
        Ok(Self {
            executable: PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text)),
            args: self.args.clone(),
        })
    }
}

pub(crate) fn load(pair: &Path) -> Result<BTreeMap<String, Application>> {
    let file = match File::open(registry(pair)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let apps: BTreeMap<String, Application> =
        serde_json::from_reader(file.take(512 * 1024)).context("独立桌面应用配置无效。")?;
    ensure!(
        apps.len() <= MAX_APPS,
        "一台执行端最多可登记 12 个独立桌面应用。"
    );
    for name in apps.keys() {
        checked_name(name)?;
    }
    Ok(apps)
}

fn save(pair: &Path, apps: &BTreeMap<String, Application>) -> Result<()> {
    let path = registry(pair);
    let mut staged = NamedTempFile::new_in(path.parent().context("配置缺少目录。")?)?;
    serde_json::to_writer_pretty(staged.as_file_mut(), apps)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

pub(crate) fn register(
    pair: &Path,
    name: &str,
    executable: &Path,
    args: &[OsString],
) -> Result<()> {
    checked_name(name)?;
    let pair = pair
        .canonicalize()
        .context("无法找到本机执行端配对文件。")?;
    ensure!(pair.is_file(), "请选择本机执行端配对文件。");
    let mut apps = load(&pair)?;
    ensure!(
        apps.contains_key(name) || apps.len() < MAX_APPS,
        "一台执行端最多可登记 12 个独立桌面应用。"
    );
    let args = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .map(str::to_owned)
                .context("固定参数须为文本。")
        })
        .collect::<Result<Vec<_>>>()?;
    let application = Application {
        executable: executable.to_owned(),
        args,
    }
    .checked()?;
    apps.insert(name.to_owned(), application);
    save(&pair, &apps)
}

pub(crate) fn remove(pair: &Path, name: &str) -> Result<()> {
    let pair = pair
        .canonicalize()
        .context("无法找到本机执行端配对文件。")?;
    ensure!(pair.is_file(), "请选择本机执行端配对文件。");
    let mut apps = load(&pair)?;
    ensure!(apps.remove(name).is_some(), "没有找到这个登记的应用。");
    save(&pair, &apps)
}
