use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use zeroize::Zeroize;

/// Connection profile stored using the operating system's credential protection.
#[derive(Serialize, Deserialize)]
pub struct Settings {
    /// Base URL of the private center.
    pub url: String,
    /// Owner credential, or an empty string after sign-out.
    pub token: String,
}

impl Drop for Settings {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// A document selected using an operating system file picker.
pub struct InputFile {
    /// Display name used when uploading the document.
    pub name: String,
    /// Stream opened with the user's permission.
    pub read: Box<dyn Read + Send>,
}

/// File and credential operations, called on the application's worker thread.
pub trait Platform: Send + Sync + 'static {
    /// Load previously protected connection settings.
    fn load_settings(&self) -> Result<Option<Settings>, String>;

    /// Save protected settings, or remove them if `settings` is `None`.
    fn store_settings(&self, settings: Option<&Settings>) -> Result<(), String>;

    /// Prompt for an original document, returning `None` if the user cancels.
    fn pick_input(&self, pdf_only: bool) -> Result<Option<InputFile>, String>;

    /// Prompt for a destination, returning `None` if the user cancels.
    /// The writer is flushed once the complete download has been copied.
    fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String>;

    /// Create temporary storage private to the current application.
    fn temporary_file(&self) -> std::io::Result<std::fs::File> {
        tempfile::tempfile()
    }
}
