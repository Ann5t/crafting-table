use std::{
    env,
    fs::{File, OpenOptions, TryLockError},
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    api::{Connection, Error, State},
    desktop::{create_protected_record, data_dir, read_protected_record},
};

const CREATE_NO_WINDOW: u32 = 0x08000000;
pub(crate) const CAPABILITY: &str = "windows_executor_pairing";

#[derive(Default)]
pub(crate) struct LocalExecutor {
    running: Option<Running>,
}

struct Running {
    profile: PathBuf,
    child: Child,
    _lock: File,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Deserialize, Serialize)]
struct Credential {
    installation: String,
    token: String,
}

impl Drop for Credential {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

impl Credential {
    fn load(profile: &Path) -> Result<Option<Self>, Error> {
        read_protected_record(profile)?
            .map(|data| serde_json::from_slice(&data).map_err(|_| "本机执行配对已损坏。".into()))
            .transpose()
    }

    fn create(profile: &Path) -> Result<Self, Error> {
        let credential = Self {
            installation: Uuid::new_v4().to_string(),
            token: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
        };
        let data =
            Zeroizing::new(serde_json::to_vec(&credential).map_err(|_| "无法保存本机执行配对。")?);
        create_protected_record(profile, &data)?;
        // If another app instance created the file first, keep its identity.
        Self::load(profile)?.ok_or_else(|| "本机执行配对文件未找到。".into())
    }

    fn id(&self) -> String {
        format!("windows-{}", self.installation)
    }
}

impl LocalExecutor {
    pub(crate) fn stop(&mut self) {
        self.running = None;
    }

    pub(crate) fn restore(
        &mut self,
        connection: &Connection,
        state: &State,
        qa: bool,
    ) -> Result<Option<String>, Error> {
        if !state.supports(CAPABILITY) {
            self.stop();
            return Ok(None);
        }
        let profile = profile(connection, qa)?;
        if self
            .running
            .as_ref()
            .is_some_and(|run| run.profile != profile)
        {
            self.stop();
        }
        if let Some(credential) = Credential::load(&profile)? {
            let id = credential.id();
            if state
                .devices
                .iter()
                .any(|device| device.id == id && device.registered)
            {
                self.start_worker(
                    worker_binary()?,
                    profile,
                    &credential,
                    connection.executor_server(),
                    qa,
                )?;
                return Ok(Some(id));
            }
        }
        self.stop();
        Ok(None)
    }

    pub(crate) fn enable(&mut self, connection: &Connection, qa: bool) -> Result<String, Error> {
        let worker = worker_binary()?;
        let profile = profile(connection, qa)?;
        let credential = match Credential::load(&profile)? {
            Some(saved) => saved,
            None => Credential::create(&profile)?,
        };
        let machine = env::var("COMPUTERNAME")
            .ok()
            .filter(|name| name.chars().count() <= 36 && !name.chars().any(char::is_control))
            .unwrap_or_default();
        connection.post(
            &["api", "devices", "windows-pair"],
            &serde_json::json!({
                "installation": credential.installation,
                "credential_hash": format!("{:x}", Sha256::digest(credential.token.as_bytes())),
                "computer_name": machine,
            }),
        )?;
        self.start_worker(
            worker,
            profile,
            &credential,
            connection.executor_server(),
            qa,
        )?;
        Ok(credential.id())
    }

    fn start_worker(
        &mut self,
        worker: PathBuf,
        profile: PathBuf,
        credential: &Credential,
        server: &str,
        qa: bool,
    ) -> Result<(), Error> {
        if let Some(run) = self.running.as_mut()
            && run.profile == profile
            && run
                .child
                .try_wait()
                .map_err(|_| "无法检查本机执行进程。")?
                .is_none()
        {
            return Ok(());
        }
        self.stop();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(profile.with_extension("lock"))
            .map_err(|_| "无法打开本机执行端锁。")?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(_)) => return Err("无法锁定本机执行端。".into()),
        }

        #[derive(Serialize)]
        struct Pair<'a> {
            server: &'a str,
            id: String,
            token: &'a str,
            qa: bool,
        }
        let payload = Zeroizing::new(
            serde_json::to_vec(&Pair {
                server,
                id: credential.id(),
                token: &credential.token,
                qa,
            })
            .map_err(|_| "无法准备本机执行配对。")?,
        );
        let mut child = Command::new(worker)
            .creation_flags(CREATE_NO_WINDOW)
            .arg("--desktop-worker")
            .arg(&profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "无法启动本机执行端。")?;
        let written = child.stdin.as_mut().is_some_and(|pipe| {
            pipe.write_all(&payload)
                .and_then(|_| pipe.write_all(b"\n"))
                .is_ok()
        });
        if !written {
            let _ = child.kill();
            let _ = child.wait();
            return Err("无法把配对交给本机执行端。".into());
        }
        self.running = Some(Running {
            profile,
            child,
            _lock: lock,
        });
        Ok(())
    }
}

fn worker_binary() -> Result<PathBuf, Error> {
    let worker = env::current_exe()
        .map_err(|_| "无法定位本机工作台执行端。")?
        .with_file_name("crafting-table-worker.exe");
    if !worker.is_file() {
        return Err("本机安装缺少工作台执行端，请覆盖安装 Windows 完整包。".into());
    }
    Ok(worker)
}

fn profile(connection: &Connection, qa: bool) -> Result<PathBuf, Error> {
    let id = format!(
        "{:x}",
        Sha256::digest(connection.executor_server().as_bytes())
    );
    Ok(data_dir(qa)?
        .join("executors")
        .join(id)
        .join("pairing.dpapi"))
}
