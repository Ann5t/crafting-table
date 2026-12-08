use std::{
    env,
    fs::File,
    io::{Read, Seek, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use tokio::sync::{Semaphore, SemaphorePermit};

const MAX_SCAN_PAGES: u8 = 6;
const OCR_BUDGET: Duration = Duration::from_secs(12);
const MAX_OUTPUT_BYTES: u64 = 128 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

/// Local OCR runs before the user upload starts its SQLite write transaction.
pub(super) struct Scanner {
    input: File,
    tesseract: PathBuf,
    language: String,
    deadline: Instant,
    pages_left: u8,
    _permit: SemaphorePermit<'static>,
}

impl Scanner {
    pub(super) fn new(pdf: &[u8]) -> Option<Self> {
        let tesseract = PathBuf::from(env::var_os("CRAFTING_TABLE_TESSERACT_BIN")?);
        if !tesseract.is_absolute() || !tesseract.is_file() {
            return None;
        }
        let language = env::var("CRAFTING_TABLE_OCR_LANG").unwrap_or_else(|_| "eng".to_owned());
        if language.is_empty()
            || language.len() > 64
            || !language
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'+'))
        {
            return None;
        }
        let permit = SLOTS.try_acquire().ok()?;
        let mut input = tempfile::tempfile().ok()?;
        input.write_all(pdf).ok()?;
        Some(Self {
            input,
            tesseract,
            language,
            deadline: Instant::now() + OCR_BUDGET,
            pages_left: MAX_SCAN_PAGES,
            _permit: permit,
        })
    }

    pub(super) fn recognize(&mut self, page: u32) -> Option<String> {
        if self.pages_left == 0 || Instant::now() >= self.deadline {
            return None;
        }
        self.pages_left -= 1;
        self.input.rewind().ok()?;
        let page = page.to_string();
        let renderer = format!("pdftoppm{}", env::consts::EXE_SUFFIX);
        let renderer = env::var_os("CRAFTING_TABLE_POPPLER_BIN").map_or_else(
            || PathBuf::from(&renderer),
            |directory| PathBuf::from(directory).join(&renderer),
        );
        let mut render = Command::new(renderer);
        render
            .args([
                "-f",
                &page,
                "-l",
                &page,
                "-singlefile",
                "-scale-to",
                "2200",
                "-gray",
                "-",
            ])
            .env("LC_ALL", "C");
        let pixels = run(&mut render, self.input.try_clone().ok()?, self.deadline)?;
        let mut ocr = Command::new(&self.tesseract);
        ocr.args(["stdin", "stdout", "-l", &self.language])
            .env("OMP_THREAD_LIMIT", "1");
        let text = run(&mut ocr, pixels, self.deadline)?;
        if text.metadata().ok()?.len() > MAX_OUTPUT_BYTES {
            return None;
        }
        let mut value = String::new();
        text.take(MAX_OUTPUT_BYTES)
            .read_to_string(&mut value)
            .ok()?;
        let value = value.trim();
        (!value.is_empty() && !value.contains('\0')).then(|| value.to_owned())
    }
}

fn run(command: &mut Command, input: File, deadline: Instant) -> Option<File> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut output = tempfile::tempfile().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output.try_clone().ok()?))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                output.rewind().ok()?;
                return Some(output);
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(12)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}
