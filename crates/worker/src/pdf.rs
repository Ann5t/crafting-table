use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Cursor, copy},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MAX_INPUT: usize = 12 * 1024 * 1024;
const MAX_RESULT: u64 = 40 * 1024 * 1024;

fn executable(tool: &str) -> PathBuf {
    let filename = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    crate::setting_os("CRAFTING_TABLE_POPPLER_BIN").map_or_else(
        || PathBuf::from(&filename),
        |dir| Path::new(&dir).join(&filename),
    )
}

pub fn available() -> bool {
    ["pdfinfo", "pdftoppm"].iter().all(|name| {
        Command::new(executable(name))
            .arg("-v")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn info(source: &Path, pages: Option<usize>) -> Result<String> {
    let mut command = Command::new(executable("pdfinfo"));
    if let Some(count) = pages {
        command
            .args(["-f", "1", "-l"])
            .arg(count.to_string())
            .arg("-box");
    }
    let result = command
        .env("LC_ALL", "C")
        .arg(source)
        .output()
        .context("无法启动 pdfinfo")?;
    ensure!(
        result.status.success(),
        "无法读取 PDF，文件可能损坏或有密码"
    );
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

fn dimensions_safe(line: &str) -> Option<bool> {
    let (prefix, dimensions) = line.split_once(" size:")?;
    let number = prefix
        .trim_start()
        .strip_prefix("Page")?
        .trim()
        .parse::<usize>()
        .ok()?;
    if number == 0 {
        return None;
    }
    let mut parts = dimensions.split_whitespace();
    let width: f64 = parts.next()?.parse().ok()?;
    if parts.next()? != "x" {
        return None;
    }
    let height: f64 = parts.next()?.parse().ok()?;
    Some(
        width.is_finite()
            && height.is_finite()
            && width > 0.0
            && height > 0.0
            && width <= 6000.0
            && height <= 6000.0
            && (width * 2.0).ceil() * (height * 2.0).ceil() <= 16_000_000.0,
    )
}

pub fn convert(encoded: &str) -> Result<Value> {
    ensure!(
        encoded.len() <= MAX_INPUT.div_ceil(3) * 4,
        "PDF 超过 12 MiB"
    );
    let pdf = STANDARD.decode(encoded).context("PDF 编码无效")?;
    ensure!(
        pdf.len() <= MAX_INPUT && pdf[..pdf.len().min(1024)].windows(5).any(|w| w == b"%PDF-"),
        "输入不是有效的 PDF"
    );
    let folder = tempfile::tempdir().context("无法创建 PDF 临时目录")?;
    let source = folder.path().join("input.pdf");
    fs::write(&source, pdf)?;
    let page_count = info(&source, None)?
        .lines()
        .find_map(|line| line.strip_prefix("Pages:")?.trim().parse::<usize>().ok())
        .context("未能读取 PDF 页数")?;
    ensure!((1..=100).contains(&page_count), "每次支持 1 至 100 页");
    let details = info(&source, Some(page_count))?;
    let sizes: Vec<bool> = details.lines().filter_map(dimensions_safe).collect();
    ensure!(
        sizes.len() == page_count && sizes.iter().all(|ok| *ok),
        "PDF 页面尺寸无效或超过像素上限"
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let entry = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let stem = folder.path().join("render");
    let image = stem.with_extension("png");
    let mut total = 0;
    for index in 1..=page_count {
        let page = index.to_string();
        let status = Command::new(executable("pdftoppm"))
            .args(["-f", &page, "-l", &page, "-r", "144", "-png", "-singlefile"])
            .arg(&source)
            .arg(&stem)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("无法启动 pdftoppm")?;
        ensure!(status.success(), "第 {index} 页渲染失败");
        let mut input = File::open(&image)?;
        total += input.metadata()?.len();
        ensure!(total + 32_768 <= MAX_RESULT, "PNG 包超过 40 MiB");
        zip.start_file(format!("page-{index:04}.png"), entry)?;
        copy(&mut input, &mut zip)?;
        drop(input);
        fs::remove_file(&image)?;
    }
    let archive = zip.finish()?.into_inner();
    if archive.len() as u64 > MAX_RESULT {
        bail!("PNG 包超过 40 MiB");
    }
    Ok(
        json!({"message":format!("已生成 {page_count} 张 PNG。"), "pages":page_count, "zip": STANDARD.encode(archive)}),
    )
}
