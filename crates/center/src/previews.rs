use std::{
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use axum::http::StatusCode;
use image::{ImageFormat, ImageReader, Limits};
use tokio::{process::Command, sync::OwnedSemaphorePermit, task, time};

use crate::{
    error::{Problem, Result},
    jobs::Artifact,
    storage::Blob,
};

const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn is_pdf(artifact: &Artifact) -> bool {
    artifact.mime == "application/pdf"
        || artifact
            .name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
}

pub(crate) async fn render(
    artifact: Artifact,
    page: u16,
    thumbnail: bool,
    permit: OwnedSemaphorePermit,
) -> Result<(Vec<u8>, String)> {
    let size = if thumbnail { 320 } else { 1600 };
    if is_pdf(&artifact) {
        let (mut file, _permit) =
            task::spawn_blocking(move || pdf_input(artifact.blob).map(|file| (file, permit)))
                .await
                .map_err(Problem::internal)??;
        let input = pdf_source();
        let info = poppler("pdfinfo", &[input], file.try_clone()?).await?;
        let count = pdf_page_count(&info).ok_or_else(invalid_pdf)?;
        if u32::from(page) > count {
            return Err(Problem::missing("未找到该 PDF 页。"));
        }
        file.rewind()?;
        let page = page.to_string();
        let size = size.to_string();
        let image = poppler(
            "pdftoppm",
            &pdf_page_args(&page, &size, "-png", input),
            file,
        )
        .await?;
        Ok((image, count.to_string()))
    } else {
        if page != 1 && artifact.mime != "image/png" {
            return Err(Problem::missing("未找到该图片。"));
        }
        task::spawn_blocking(move || {
            let _permit = permit;
            Ok((image(artifact, size)?, "1".to_owned()))
        })
        .await
        .map_err(Problem::internal)?
    }
}

pub(crate) fn pdf_input(blob: Blob) -> io::Result<File> {
    match blob {
        Blob::Disk(file) => Ok(file),
        Blob::Legacy(bytes) => {
            let mut file = tempfile::tempfile()?;
            file.write_all(&bytes)?;
            file.rewind()?;
            Ok(file)
        }
    }
}

/// Poppler can seek directly through the opened descriptor on Linux.
pub(crate) fn pdf_source() -> &'static str {
    if cfg!(target_os = "linux") && Path::new("/proc/self/fd").is_dir() {
        "/proc/self/fd/0"
    } else {
        "-"
    }
}

pub(crate) fn pdf_page_count(info: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(info)
        .lines()
        .find_map(|line| line.strip_prefix("Pages:")?.trim().parse().ok())
}

pub(crate) fn pdf_page_args<'a>(
    page: &'a str,
    size: &'a str,
    format: &'a str,
    input: &'a str,
) -> [&'a str; 9] {
    [
        "-f",
        page,
        "-l",
        page,
        "-singlefile",
        "-scale-to",
        size,
        format,
        input,
    ]
}

pub(crate) fn poppler_path(tool: &str) -> PathBuf {
    let name = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("CRAFTING_TABLE_POPPLER_BIN").map_or_else(
        || PathBuf::from(&name),
        |folder| PathBuf::from(folder).join(&name),
    )
}

async fn poppler(tool: &str, args: &[&str], input: File) -> Result<Vec<u8>> {
    let child = Command::new(poppler_path(tool))
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Problem::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "中心尚未启用 PDF 预览。可以保存原件。",
                )
            } else {
                Problem::internal(error)
            }
        })?;
    let output = time::timeout(Duration::from_secs(8), child.wait_with_output())
        .await
        .map_err(|_| Problem::new(StatusCode::REQUEST_TIMEOUT, "PDF 预览超时。可以保存原件。"))??;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(invalid_pdf());
    }
    Ok(output.stdout)
}

fn invalid_pdf() -> Problem {
    Problem::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "无法预览这份 PDF。可以保存原件。",
    )
}

fn image(artifact: Artifact, size: u32) -> Result<Vec<u8>> {
    let Artifact {
        blob,
        start,
        length,
        ..
    } = artifact;
    if length > MAX_IMAGE_BYTES {
        return Err(Problem::bad("图片超过预览上限。可以保存原件。"));
    }
    let mut bytes = Vec::new();
    let bytes = match blob {
        Blob::Disk(mut file) => {
            file.seek(SeekFrom::Start(start))?;
            file.take(length).read_to_end(&mut bytes)?;
            &bytes
        }
        Blob::Legacy(ref blob) => &blob[start as usize..(start + length) as usize],
    };
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| {
        Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "无法预览这张图片。可以保存原件。",
        )
    })?;
    let image = if image.width() > size || image.height() > size {
        image.thumbnail(size, size)
    } else {
        image
    };
    let mut output = Cursor::new(Vec::new());
    image
        .write_to(&mut output, ImageFormat::Png)
        .map_err(Problem::internal)?;
    Ok(output.into_inner())
}
