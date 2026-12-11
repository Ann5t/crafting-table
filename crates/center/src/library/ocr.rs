use std::{
    env,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::{
    error::{Problem, Result},
    media_process, previews,
};

const MAX_SCAN_PAGES: u8 = 6;
const OCR_BUDGET: Duration = Duration::from_secs(12);
const MAX_PAGE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TEXT_BYTES: u64 = 128 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

/// Existing opt-in indexing uses the same raster and OCR path as a requested page.
pub(super) struct Scanner {
    input: File,
    tesseract: PathBuf,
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
        let permit = SLOTS.try_acquire().ok()?;
        let mut input = tempfile::tempfile().ok()?;
        input.write_all(pdf).ok()?;
        Some(Self {
            input,
            tesseract,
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
        let pixels = raster(self.input.try_clone().ok()?, page, self.deadline).ok()?;
        recognize(pixels, &self.tesseract, self.deadline).ok()
    }
}

pub(crate) struct Scan {
    pub(crate) text: String,
    pub(crate) jpeg: Option<Vec<u8>>,
    pub(crate) status: &'static str,
}

/// Render one page even when Chinese OCR is unavailable, so a vision route can still see it.
pub(crate) fn page(mut input: File, page: u32, image: bool, visual_only: bool) -> Result<Scan> {
    let _slot = SLOTS.try_acquire().map_err(|_| {
        Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "正在识别其他扫描件，请稍后重试。",
        )
    })?;
    let deadline = Instant::now() + OCR_BUDGET;
    input.rewind()?;
    let pdf_error = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Problem::new(
            StatusCode::SERVICE_UNAVAILABLE,
            if cfg!(target_os = "linux") {
                "中枢找不到 Poppler。Ubuntu 或 Debian 可安装 poppler-utils。"
            } else {
                "中枢找不到 Poppler。请在中枢安装或检查 PDF 工具。"
            },
        ),
        io::ErrorKind::TimedOut => {
            Problem::new(StatusCode::REQUEST_TIMEOUT, "扫描页渲染超时，请稍后重试。")
        }
        _ => Problem::new(StatusCode::UNPROCESSABLE_ENTITY, "无法渲染指定的 PDF 页。"),
    };
    let mut probe = Command::new(previews::poppler_path("pdfinfo"));
    probe.arg(previews::pdf_source()).env("LC_ALL", "C");
    let mut info = Vec::new();
    media_process::run(
        &mut probe,
        Some(input.try_clone()?),
        deadline,
        MAX_TEXT_BYTES,
    )
    .map_err(pdf_error)?
    .read_to_end(&mut info)?;
    let count =
        previews::pdf_page_count(&info).ok_or_else(|| Problem::bad("无法读取这份 PDF 的页数。"))?;
    if page > count {
        return Err(Problem::missing("未找到这页 PDF。"));
    }
    if !visual_only {
        input.rewind()?;
        let page_id = page.to_string();
        let mut native = Command::new(previews::poppler_path("pdftotext"));
        native.args([
            "-f",
            &page_id,
            "-l",
            &page_id,
            "-enc",
            "UTF-8",
            previews::pdf_source(),
            "-",
        ]);
        if let Ok(mut output) = media_process::run(
            &mut native,
            Some(input.try_clone()?),
            deadline,
            MAX_TEXT_BYTES,
        ) {
            let mut text = String::new();
            output.read_to_string(&mut text)?;
            let text = text.trim();
            if !text.is_empty() {
                return Ok(Scan {
                    text: text.to_owned(),
                    jpeg: None,
                    status: "已读取指定页的正文。",
                });
            }
        }
    }
    input.rewind()?;
    let mut pixels = raster(input, page, deadline).map_err(pdf_error)?;
    let tesseract = env::var_os("CRAFTING_TABLE_TESSERACT_BIN").map_or_else(
        || PathBuf::from(format!("tesseract{}", env::consts::EXE_SUFFIX)),
        PathBuf::from,
    );
    let (text, status) = if visual_only {
        (String::new(), "已渲染指定的 PDF 页。")
    } else {
        match recognize(pixels.try_clone()?, &tesseract, deadline) {
            Ok(text) if !text.is_empty() => (text, "已识别指定页的扫描文字。"),
            Ok(_) => (String::new(), "扫描页没有识别出文字。"),
            Err(error) => (
                String::new(),
                match error.kind() {
                    io::ErrorKind::NotFound => "中枢找不到 Tesseract OCR。请在中枢安装 OCR 工具。",
                    io::ErrorKind::TimedOut => "扫描页文字识别超时。",
                    _ => "扫描页识别失败。请检查中枢的中英文识别包。",
                },
            ),
        }
    };
    let jpeg = if image && (visual_only || text.is_empty()) {
        pixels.rewind()?;
        let mut jpeg = Vec::new();
        pixels.read_to_end(&mut jpeg)?;
        Some(jpeg)
    } else {
        None
    };
    Ok(Scan { text, jpeg, status })
}

fn raster(input: File, page: u32, deadline: Instant) -> io::Result<File> {
    let page = page.to_string();
    let mut command = Command::new(previews::poppler_path("pdftoppm"));
    command
        .args(previews::pdf_page_args(
            &page,
            "2200",
            "-jpeg",
            previews::pdf_source(),
        ))
        .env("LC_ALL", "C");
    let output = media_process::run(&mut command, Some(input), deadline, MAX_PAGE_BYTES)?;
    if output.metadata()?.len() == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(output)
}

fn recognize(pixels: File, tesseract: &Path, deadline: Instant) -> io::Result<String> {
    let language = env::var("CRAFTING_TABLE_OCR_LANG").unwrap_or_else(|_| "chi_sim+eng".to_owned());
    if language.is_empty()
        || language.len() > 64
        || !language
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'+'))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = Command::new(tesseract);
    command
        .args(["stdin", "stdout", "-l", &language])
        .env("OMP_THREAD_LIMIT", "1");
    let mut text = String::new();
    media_process::run(&mut command, Some(pixels), deadline, MAX_TEXT_BYTES)?
        .read_to_string(&mut text)?;
    Ok(text.trim().chars().filter(|ch| *ch != '\0').collect())
}
