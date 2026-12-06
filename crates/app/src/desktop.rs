use crate::{InputFile, Platform, Settings};
use std::io::Write;

/// Native desktop file picker and per-user credential storage.
pub struct DesktopPlatform;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, File};
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use tempfile::NamedTempFile;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_DONTADDTORECENT,
        OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };
    use zeroize::{Zeroize, Zeroizing};

    impl Platform for DesktopPlatform {
        fn load_settings(&self) -> Result<Option<Settings>, String> {
            let stored = match fs::read(settings_path()?) {
                Ok(value) => value,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err("无法读取本机连接设置。".to_owned()),
            };
            let mut stored = stored;
            let plain = protect(&mut stored, false)?;
            serde_json::from_slice(&plain)
                .map(Some)
                .map_err(|_| "本机连接设置已损坏。".to_owned())
        }

        fn store_settings(&self, settings: Option<&Settings>) -> Result<(), String> {
            let path = settings_path()?;
            let Some(settings) = settings else {
                return match fs::remove_file(path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(_) => Err("无法清除本机连接设置。".to_owned()),
                };
            };
            let mut plain =
                Zeroizing::new(serde_json::to_vec(settings).map_err(|_| "无法保存本机连接设置。")?);
            let protected = protect(&mut plain, true)?;
            let parent = path.parent().ok_or("本机设置目录未找到。")?;
            fs::create_dir_all(parent).map_err(|_| "无法创建本机设置目录。")?;
            let mut pending =
                NamedTempFile::new_in(parent).map_err(|_| "无法创建本机设置文件。")?;
            pending
                .write_all(&protected)
                .and_then(|_| pending.as_file().sync_all())
                .map_err(|_| "无法写入本机连接设置。")?;
            pending
                .persist(path)
                .map_err(|_| "无法更新本机连接设置。")?;
            Ok(())
        }

        fn pick_input(&self, pdf_only: bool) -> Result<Option<InputFile>, String> {
            let Some(path) = dialog(None, pdf_only)? else {
                return Ok(None);
            };
            let name = path
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or("文件名无法读取。")?
                .to_owned();
            let read = File::open(path).map_err(|_| "无法打开选中的文件。")?;
            Ok(Some(InputFile {
                name,
                read: Box::new(read),
            }))
        }

        fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
            let Some(path) = dialog(Some(name), false)? else {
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

    fn settings_path() -> Result<PathBuf, String> {
        std::env::var_os("LOCALAPPDATA")
            .map(|path| PathBuf::from(path).join("Antou").join("connection.dpapi"))
            .ok_or_else(|| "Windows 本机数据目录未找到。".to_owned())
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

    fn dialog(save_as: Option<&str>, pdf_only: bool) -> Result<Option<PathBuf>, String> {
        let mut selected = vec![0_u16; 32768];
        let filter = if pdf_only {
            "PDF 文件\0*.pdf\0\0"
        } else {
            "全部文件\0*.*\0\0"
        };
        let filter: Vec<u16> = filter.encode_utf16().collect();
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
                if pdf_only {
                    "选择 PDF\0"
                } else {
                    "选择项目资料\0"
                }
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
                Ok(None)
            } else {
                Err("Windows 文件选择器未能打开。".to_owned())
            };
        }
        let end = selected
            .iter()
            .position(|&code| code == 0)
            .ok_or("所选文件路径过长。")?;
        Ok(Some(PathBuf::from(OsString::from_wide(&selected[..end]))))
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
}

#[cfg(not(windows))]
impl Platform for DesktopPlatform {
    fn load_settings(&self) -> Result<Option<Settings>, String> {
        Ok(None)
    }

    fn store_settings(&self, _: Option<&Settings>) -> Result<(), String> {
        Err("此平台仅在本次运行期间保留登录。".to_owned())
    }

    fn pick_input(&self, _: bool) -> Result<Option<InputFile>, String> {
        Err("此平台的文件选择暂未接入。".to_owned())
    }

    fn pick_output(&self, _: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
        Err("此平台的文件保存暂未接入。".to_owned())
    }
}
