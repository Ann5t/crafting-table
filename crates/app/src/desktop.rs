use crate::{InputFile, LocalRecord, Platform};
use std::io::Write;
use zeroize::Zeroizing;

/// Native desktop file picker and per-user credential storage.
#[derive(Default)]
pub struct DesktopPlatform {
    qa: bool,
}

impl DesktopPlatform {
    pub const fn new(qa: bool) -> Self {
        Self { qa }
    }
}

#[cfg(windows)]
pub(crate) use windows::data_dir;
#[cfg(windows)]
pub(crate) use windows::{create_protected_record, read_protected_record};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, File};
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::ptr::{null, null_mut};
    use tempfile::NamedTempFile;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_ALLOWMULTISELECT,
        OFN_DONTADDTORECENT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    use zeroize::Zeroize;

    impl Platform for DesktopPlatform {
        fn is_qa(&self) -> bool {
            self.qa
        }

        fn notify_assistant(&self, update: &str) {
            if !self.qa {
                crate::notifications::show(update);
            }
        }

        fn supports_local_codex(&self) -> bool {
            !self.qa
        }

        fn open_browser(&self, url: &str, _preview_allowed: bool) -> Result<(), String> {
            let target: Vec<u16> = url.encode_utf16().chain([0]).collect();
            let handle = unsafe {
                ShellExecuteW(
                    null_mut(),
                    null(),
                    target.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            };
            if handle as isize <= 32 {
                return Err("无法打开系统浏览器。".into());
            }
            Ok(())
        }

        fn local_codex_status(&self, login: bool) -> Result<String, String> {
            if self.qa {
                return Err("验收模式使用测试模型连接。".to_owned());
            }
            let worker = std::env::current_exe()
                .map_err(|_| "无法定位本机工作台执行端。")?
                .with_file_name("crafting-table-worker.exe");
            if !worker.is_file() {
                return Err("本机安装缺少工作台执行端。".to_owned());
            }
            let command = |operation: &str| {
                let mut run = Command::new(&worker);
                run.creation_flags(0x08000000)
                    .arg(operation)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null());
                run
            };
            let failed = if login {
                !command("codex-login")
                    .stdout(Stdio::null())
                    .status()
                    .map_err(|_| "无法启动官方 Codex 登录。")?
                    .success()
            } else {
                false
            };
            let outcome = command("codex-status")
                .output()
                .map_err(|_| "无法检查本机 Codex 登录。")?;
            #[derive(serde::Deserialize)]
            struct Status {
                login: String,
                workspace_ready: bool,
            }
            let status: Status = serde_json::from_slice(&outcome.stdout)
                .ok()
                .filter(|_| outcome.status.success())
                .ok_or("无法读取本机 Codex 登录状态。")?;
            let text = match status.login.as_str() {
                "chatgpt" if status.workspace_ready => {
                    "本机 ChatGPT 已登录，已配置 Codex 工作目录。"
                }
                "chatgpt" => "本机 ChatGPT 已登录。请为执行端设置 CRAFTING_TABLE_CODEX_WORKSPACE。",
                "signed_out" if failed => "ChatGPT 登录未完成。请在浏览器中完成授权后重新检查。",
                "signed_out" => "本机 Codex 尚未登录 ChatGPT。",
                "missing_cli" => "请先在本机安装官方 Codex CLI。",
                "other" => "本机 Codex 使用其他授权。请在官方 Codex 中切换到 ChatGPT。",
                _ => "无法检查本机 Codex 登录。请在官方 Codex 中核对状态。",
            };
            Ok(text.to_owned())
        }

        fn load_local(&self, record: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            let filename = format!("{}.dpapi", record.name());
            let current = data_dir(self.qa)?.join(&filename);
            if self.qa {
                return read_record(&current)?
                    .map(|mut bytes| protect(&mut bytes, false))
                    .transpose();
            }
            let previous = local_app_data()?.join("Antou").join(filename);
            load_protected_record(&current, &previous)
        }

        fn store_local(&self, record: LocalRecord, payload: &[u8]) -> Result<(), String> {
            let path = data_dir(self.qa)?.join(format!("{}.dpapi", record.name()));
            let mut plain = Zeroizing::new(payload.to_vec());
            let protected = protect(&mut plain, true)?;
            stage_record(&path, &protected)?
                .persist(path)
                .map_err(|_| "无法更新本机数据。")?;
            Ok(())
        }

        fn image_outbox(&self) -> Option<PathBuf> {
            Some(data_dir(self.qa).ok()?.join("image-uploads"))
        }

        fn pick_inputs(&self, multiple: bool) -> Result<Vec<InputFile>, String> {
            dialog(None, multiple)?
                .into_iter()
                .map(|path| {
                    let name = path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .ok_or("文件名无法读取。")?
                        .to_owned();
                    let read = File::open(path).map_err(|_| "无法打开选中的文件。")?;
                    Ok(InputFile {
                        name,
                        read: Box::new(read),
                    })
                })
                .collect()
        }

        fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
            let Some(path) = dialog(Some(name), false)?.pop() else {
                return Ok(None);
            };
            let parent = path.parent().ok_or("无法读取保存位置。")?;
            let temp = NamedTempFile::new_in(parent).map_err(|_| "无法在所选目录暂存下载。")?;
            Ok(Some(Box::new(DownloadFile {
                target: path,
                temp: Some(temp),
            })))
        }
    }

    pub(crate) fn data_dir(qa: bool) -> Result<PathBuf, String> {
        Ok(local_app_data()?.join(if qa {
            "Crafting Table QA"
        } else {
            "Crafting Table"
        }))
    }

    fn local_app_data() -> Result<PathBuf, String> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| "Windows 本机数据目录未找到。".to_owned())
    }

    fn read_record(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("无法读取本机保存的数据。".to_owned()),
        }
    }

    pub(crate) fn read_protected_record(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        read_record(path)?
            .map(|mut bytes| protect(&mut bytes, false))
            .transpose()
    }

    pub(crate) fn create_protected_record(path: &Path, payload: &[u8]) -> Result<(), String> {
        let mut plain = Zeroizing::new(payload.to_vec());
        let protected = protect(&mut plain, true)?;
        match stage_record(path, &protected)?.persist_noclobber(path) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(_) => Err("无法保存本机执行配对。".to_owned()),
        }
    }

    fn stage_record(path: &Path, protected: &[u8]) -> Result<NamedTempFile, String> {
        let parent = path.parent().ok_or("本机设置目录未找到。")?;
        fs::create_dir_all(parent).map_err(|_| "无法创建本机设置目录。")?;
        let mut pending = NamedTempFile::new_in(parent).map_err(|_| "无法准备本机数据文件。")?;
        pending
            .write_all(protected)
            .and_then(|_| pending.as_file().sync_all())
            .map_err(|_| "无法写入本机数据。")?;
        Ok(pending)
    }

    fn load_protected_record(
        current: &Path,
        previous: &Path,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        if let Some(mut bytes) = read_record(current)? {
            return protect(&mut bytes, false).map(Some);
        }
        let Some(mut bytes) = read_record(previous)? else {
            return Ok(None);
        };
        // Validate the old DPAPI record first. A newer write must win the migration race.
        let payload = protect(&mut bytes, false)?;
        match stage_record(current, &bytes)?.persist_noclobber(current) {
            Ok(_) => Ok(Some(payload)),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                read_record(current)?
                    .map(|mut data| protect(&mut data, false))
                    .transpose()
            }
            Err(_) => Err("无法迁移旧版工作台数据。".to_owned()),
        }
    }

    fn protect(input: &mut [u8], encrypt: bool) -> Result<Zeroizing<Vec<u8>>, String> {
        let size = u32::try_from(input.len()).map_err(|_| "本机连接设置过大。")?;
        let source = CRYPT_INTEGER_BLOB {
            cbData: size,
            pbData: input.as_mut_ptr(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        // The source stays alive throughout the call. DPAPI initializes output on success.
        let ok = unsafe {
            if encrypt {
                CryptProtectData(
                    &source,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &source,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 || output.pbData.is_null() {
            return Err("Windows 凭据保护操作失败。".to_owned());
        }
        // DPAPI transferred ownership of its allocation. Clear it before calling LocalFree.
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            let data = Zeroizing::new(bytes.to_vec());
            bytes.zeroize();
            LocalFree(output.pbData.cast());
            Ok(data)
        }
    }

    fn dialog(save_as: Option<&str>, multiple: bool) -> Result<Vec<PathBuf>, String> {
        let mut selected = vec![0_u16; 32768];
        let filter: Vec<u16> = "全部文件\0*.*\0\0".encode_utf16().collect();
        let mut flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT | OFN_PATHMUSTEXIST;
        let title = match save_as {
            Some(name) => {
                flags |= OFN_OVERWRITEPROMPT;
                let basename = safe_suggested_name(name);
                for (index, code) in basename.encode_utf16().take(200).enumerate() {
                    selected[index] = code;
                }
                "保存到本机\0"
            }
            None => {
                flags |= OFN_FILEMUSTEXIST;
                if multiple {
                    flags |= OFN_ALLOWMULTISELECT;
                }
                "选择文件\0"
            }
        };
        let title: Vec<u16> = title.encode_utf16().collect();
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrTitle: title.as_ptr(),
            lpstrFilter: filter.as_ptr(),
            lpstrFile: selected.as_mut_ptr(),
            nMaxFile: selected.len() as u32,
            Flags: flags,
            ..Default::default()
        };
        // All buffers match the Win32 dialog's pointer and length requirements.
        let result = unsafe {
            if save_as.is_some() {
                GetSaveFileNameW(&mut dialog)
            } else {
                GetOpenFileNameW(&mut dialog)
            }
        };
        if result == 0 {
            // Win32 distinguishes user cancellation from a dialog error via this thread-local value.
            return if unsafe { CommDlgExtendedError() } == 0 {
                Ok(Vec::new())
            } else {
                Err("Windows 文件选择器未能打开。".to_owned())
            };
        }
        selected_paths(&selected)
    }

    fn selected_paths(buffer: &[u16]) -> Result<Vec<PathBuf>, String> {
        let mut parts = buffer
            .split(|&code| code == 0)
            .take_while(|part| !part.is_empty());
        let first = parts.next().ok_or("未收到所选路径。")?;
        let prefix = PathBuf::from(OsString::from_wide(first));
        let mut files = Vec::new();
        for name in parts {
            if files.len() == crate::MAX_IMPORTED_FILES {
                return Err(format!(
                    "一次最多选择 {} 个文件。",
                    crate::MAX_IMPORTED_FILES
                ));
            }
            files.push(prefix.join(OsString::from_wide(name)));
        }
        if files.is_empty() {
            files.push(prefix);
        }
        Ok(files)
    }

    fn safe_suggested_name(name: &str) -> String {
        let name = Path::new(name)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("工作台资料");
        name.chars()
            .map(|character| {
                if character.is_control() || "<>:\"/\\|?*".contains(character) {
                    '_'
                } else {
                    character
                }
            })
            .collect()
    }

    struct DownloadFile {
        target: PathBuf,
        temp: Option<NamedTempFile>,
    }

    impl Write for DownloadFile {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.temp
                .as_mut()
                .ok_or_else(|| io::Error::other("download already committed"))?
                .write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            if let Some(temp) = self.temp.take() {
                temp.as_file().sync_all()?;
                temp.persist(&self.target)
                    .map_err(|failure| failure.error)?;
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_picker_retains_multiple_unicode_paths_in_order() {
            let paths: Vec<_> = "C:\\资料\0甲.pdf\0乙.txt\0\0".encode_utf16().collect();
            assert_eq!(
                selected_paths(&paths).unwrap(),
                [
                    PathBuf::from("C:\\资料\\甲.pdf"),
                    PathBuf::from("C:\\资料\\乙.txt")
                ]
            );
            let single: Vec<_> = "C:\\资料\\甲.pdf\0\0".encode_utf16().collect();
            assert_eq!(
                selected_paths(&single).unwrap(),
                [PathBuf::from("C:\\资料\\甲.pdf")]
            );
        }

        #[test]
        fn protected_record_migration_preserves_source_and_prefers_current_data() {
            let temp = tempfile::tempdir().unwrap();
            let previous = temp.path().join("previous.dpapi");
            let current = temp.path().join("new").join("current.dpapi");
            let mut original_payload = *b"previous";
            let original = protect(&mut original_payload, true).unwrap();
            fs::write(&previous, &*original).unwrap();

            let migrated = load_protected_record(&current, &previous).unwrap().unwrap();
            assert_eq!(migrated.as_slice(), b"previous");
            assert_eq!(fs::read(&current).unwrap(), *original);
            assert_eq!(fs::read(&previous).unwrap(), *original);

            let mut replacement_payload = *b"current";
            let replacement = protect(&mut replacement_payload, true).unwrap();
            fs::write(&current, &*replacement).unwrap();
            let loaded = load_protected_record(&current, &previous).unwrap().unwrap();
            assert_eq!(loaded.as_slice(), b"current");
            assert_eq!(fs::read(&previous).unwrap(), *original);
        }
    }
}

#[cfg(not(windows))]
impl Platform for DesktopPlatform {
    fn is_qa(&self) -> bool {
        self.qa
    }

    fn open_browser(&self, url: &str, _preview_allowed: bool) -> Result<(), String> {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(program)
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|_| "无法打开系统浏览器。".to_owned())
    }

    fn load_local(&self, _: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        Ok(None)
    }

    fn store_local(&self, _: LocalRecord, _: &[u8]) -> Result<(), String> {
        Err("此平台仅在本次运行期间保留本机数据。".to_owned())
    }

    fn pick_inputs(&self, _: bool) -> Result<Vec<InputFile>, String> {
        Err("此平台的文件选择暂未接入。".to_owned())
    }

    fn pick_output(&self, _: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
        Err("此平台的文件保存暂未接入。".to_owned())
    }
}
