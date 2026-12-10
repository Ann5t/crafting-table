use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use zeroize::{Zeroize, Zeroizing};

/// Connection profile stored using the operating system's credential protection.
#[derive(Serialize, Deserialize)]
pub struct Settings {
    /// Base URL of the center.
    pub url: String,
    /// Owner credential, or an empty string after sign-out.
    pub token: String,
}

impl Drop for Settings {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// Maximum number of files read in one platform selection or drop.
pub const MAX_IMPORTED_FILES: usize = 12;

/// A document selected using an operating system file picker.
pub struct InputFile {
    /// Display name used when uploading the document.
    pub name: String,
    /// Stream opened with the user's permission.
    pub read: Box<dyn Read + Send>,
}

/// Notifications from an operating system file drag.
pub enum FileDrop {
    /// The drag pointer entered or left the application's window.
    Hover(bool),
    /// An external file provider started opening a dropped file.
    Started(i64),
    /// The provider finished opening the files with this ticket.
    Finished(i64, Result<Vec<InputFile>, String>),
    /// Documents explicitly shared to the app, without an in-window drop target.
    Shared(Result<Vec<InputFile>, String>),
}

/// Callback safe to invoke outside the native client event loop.
pub type FileDropHandler = std::sync::Arc<dyn Fn(FileDrop) + Send + Sync>;

/// Close an in-app preview in response to the platform's Back action.
pub type PreviewBackHandler = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Records kept in the platform's protected local storage.
#[derive(Clone, Copy)]
pub enum LocalRecord {
    /// Center address and owner credential.
    Connection,
    /// Unsent text written on this device.
    Drafts,
    /// Stable identifier for this installation in the center's device list.
    ClientIdentity,
}

impl LocalRecord {
    /// Identifier shared with platform storage implementations.
    pub fn name(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Drafts => "drafts",
            Self::ClientIdentity => "client-identity",
        }
    }
}

/// File and credential operations, called on the application's worker threads.
pub trait Platform: Send + Sync + 'static {
    /// Use the separate data and connection scope for acceptance testing.
    fn is_qa(&self) -> bool {
        false
    }

    /// Read a protected record or return `None` when it does not exist.
    fn load_local(&self, record: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String>;

    /// Replace a protected record atomically.
    fn store_local(&self, record: LocalRecord, payload: &[u8]) -> Result<(), String>;

    /// Load previously protected connection settings.
    fn load_settings(&self) -> Result<Option<Settings>, String> {
        self.load_local(LocalRecord::Connection)?
            .map(|payload| serde_json::from_slice(&payload))
            .transpose()
            .map_err(|_| "本机连接设置已损坏。".to_owned())
    }

    /// Save the connection settings under the current system user.
    fn store_settings(&self, settings: &Settings) -> Result<(), String> {
        let payload =
            Zeroizing::new(serde_json::to_vec(settings).map_err(|_| "无法编码连接设置。")?);
        self.store_local(LocalRecord::Connection, &payload)
    }

    /// Whether this platform can authorize the official local Codex CLI.
    fn supports_local_codex(&self) -> bool {
        false
    }

    /// Optionally start official sign-in, then return a credential-free status message.
    fn local_codex_status(&self, _login: bool) -> Result<String, String> {
        Err("请在执行设备上登录官方 Codex。".to_owned())
    }

    /// Open a browser. A chat link can use a local preview if no browser is available.
    fn open_browser(&self, _url: &str, _preview_allowed: bool) -> Result<(), String> {
        Err("无法打开系统浏览器。".into())
    }

    /// Present a new assistant update using the host's notification surface.
    fn notify_assistant(&self, _update: &str) {}

    /// Request permission or show the operating system's notification settings.
    fn enable_assistant_notifications(&self) {}

    /// Consume a request to open the assistant after tapping a system notification.
    fn take_assistant_notification_open(&self) -> bool {
        false
    }

    /// Prompt for an original document, returning `None` if the user cancels.
    fn pick_input(&self) -> Result<Option<InputFile>, String> {
        self.pick_inputs(false).map(|mut files| files.pop())
    }

    /// Prompt for documents, returning an empty list when the user cancels.
    fn pick_inputs(&self, multiple: bool) -> Result<Vec<InputFile>, String>;

    /// Whether a system app can capture a photo.
    fn supports_camera(&self) -> bool {
        false
    }

    /// Prompt for a photo, returning `None` when the user cancels.
    fn take_photo(&self) -> Result<Option<InputFile>, String> {
        Err("此设备无法打开系统相机。".to_owned())
    }

    /// Whether the platform has an image-only picker.
    fn supports_photo_picker(&self) -> bool {
        false
    }

    /// Choose up to `maximum` photos. Cancellation returns an empty list.
    fn pick_photos(&self, _maximum: usize) -> Result<Vec<InputFile>, String> {
        Err("此设备无法打开系统图库。".to_owned())
    }

    /// Connect a platform-specific file drop source to the application's event loop.
    fn set_file_drop_handler(&self, _handler: FileDropHandler) {}

    /// Give the open preview priority over the system's normal Back action.
    fn set_preview_back_handler(&self, _handler: Option<PreviewBackHandler>) {}

    /// Prompt for a destination, returning `None` if the user cancels.
    /// The writer is flushed once the complete download has been copied.
    fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String>;

    /// Create temporary storage private to the current application.
    fn temporary_file(&self) -> std::io::Result<std::fs::File> {
        tempfile::tempfile()
    }

    /// Private directory for photo originals waiting to reach their center.
    fn image_outbox(&self) -> Option<std::path::PathBuf> {
        None
    }
}
