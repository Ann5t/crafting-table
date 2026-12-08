use std::io::{Read, Seek};

use image::ImageFormat;
use serde_json::{Value, json};

use crate::{
    auth,
    error::{Problem, Result},
    library,
    storage::Blob,
    validate::{MAX_INPUT, decode},
};

pub(crate) struct Attachment<'a> {
    pub name: &'a str,
    pub bytes: Vec<u8>,
    pub convert_pages: bool,
}

pub(crate) fn image_mime(blob: &mut Blob) -> Result<Option<&'static str>> {
    let mut header = [0; 16];
    let bytes = match blob {
        Blob::Disk(file) => {
            let length = file.metadata()?.len().min(header.len() as u64) as usize;
            file.read_exact(&mut header[..length])?;
            file.rewind()?;
            &header[..length]
        }
        Blob::Legacy(bytes) => &bytes[..bytes.len().min(header.len())],
    };
    Ok(match image::guess_format(bytes) {
        Ok(ImageFormat::Jpeg) => Some("image/jpeg"),
        Ok(ImageFormat::Png) => Some("image/png"),
        Ok(ImageFormat::Gif) => Some("image/gif"),
        Ok(ImageFormat::WebP) => Some("image/webp"),
        _ => None,
    })
}

pub(crate) fn image_metadata(mut blob: Blob, sha: Option<&str>) -> Result<Option<Value>> {
    let Some(mime) = image_mime(&mut blob)? else {
        return Ok(None);
    };
    let sha = match &blob {
        Blob::Legacy(bytes) => auth::digest(bytes),
        Blob::Disk(_) => sha.unwrap_or_default().to_owned(),
    };
    Ok(Some(json!({"mime":mime,"sha":sha,"bytes":blob.size()?})))
}

pub(crate) fn read<'a>(
    body: &'a Value,
    kind: &str,
    prompt: &str,
) -> Result<Option<Attachment<'a>>> {
    let legacy_conversion = kind == "pdf";
    let (name, data) = if legacy_conversion {
        (&body["filename"], &body["pdf"])
    } else if let Some(attachment) = body.get("attachment").filter(|a| !a.is_null()) {
        (&attachment["name"], &attachment["data"])
    } else {
        return Ok(None);
    };
    let name = library::filename(name)?;
    let bytes = decode(data, MAX_INPUT)?;
    // A caller can select a model explicitly to discuss or handle the attachment.
    let automatic = ["provider", "model", "session"]
        .iter()
        .all(|key| body[*key].is_null() || body[*key].as_str() == Some(""));
    let wants_images = automatic && requests_page_images(prompt, name);
    let is_pdf = bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|part| part == b"%PDF-");
    let named_pdf = name
        .get(name.len().saturating_sub(4)..)
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".pdf"));
    if !is_pdf
        && (legacy_conversion
            || wants_images && (named_pdf || prompt.to_ascii_lowercase().contains("pdf")))
    {
        return Err(Problem::bad("要逐页转成图片，请添加可读取的 PDF 文件。"));
    }
    let convert_pages = is_pdf && (legacy_conversion || wants_images);
    Ok(Some(Attachment {
        name,
        bytes,
        convert_pages,
    }))
}

fn strip_prefix<'a>(text: &'a str, prefixes: &[&str]) -> &'a str {
    prefixes
        .iter()
        .find_map(|word| text.strip_prefix(word))
        .unwrap_or(text)
}

fn requests_page_images(prompt: &str, filename: &str) -> bool {
    // Only a complete conversion instruction can switch away from the selected chat workflow.
    let prompt = prompt
        .trim_end_matches(['。', '！', '!', '.'])
        .trim_end()
        .to_ascii_lowercase();
    let name = filename.to_ascii_lowercase();
    let compact: String = prompt.chars().filter(|ch| !ch.is_whitespace()).collect();
    let command = strip_prefix(
        &compact,
        &["麻烦帮我", "请帮我", "麻烦你", "请你", "麻烦", "帮我", "请"],
    );
    let command = strip_prefix(command, &["把", "将"]);
    let compact_name: String = name.chars().filter(|ch| !ch.is_whitespace()).collect();
    let command = if let Some(rest) = command.strip_prefix(compact_name.as_str()) {
        rest
    } else {
        strip_prefix(
            command,
            &[
                "附件里的这份pdf文件",
                "附件中的pdf文件",
                "附件里的pdf文件",
                "这份pdf文件",
                "这个pdf文件",
                "附件里的pdf",
                "附件中的pdf",
                "这份pdf",
                "这个pdf",
                "该pdf",
                "此pdf",
                "pdf附件",
                "pdf文件",
                "附件pdf",
                "pdf",
                "这份文件",
                "这个文件",
                "该附件",
                "这个附件",
                "附件",
                "它",
            ],
        )
    };
    let command = strip_prefix(
        command,
        &[
            "的每一页",
            "的每页",
            "每一页",
            "逐页",
            "每页",
            "按页",
            "分别",
        ],
    );
    let verb = ["转换", "转", "渲染", "导出", "输出", "保存"]
        .iter()
        .find_map(|word| command.strip_prefix(word));
    if let Some(result) = verb {
        let result = strip_prefix(result, &["成", "为"]);
        let result = result.trim_end_matches("即可").trim_end_matches('吧');
        if matches!(
            result,
            "图片"
                | "图像"
                | "png"
                | "png图片"
                | "png格式"
                | "png格式的图片"
                | "多张png"
                | "一组png"
                | "一张张图片"
                | "每页一张png"
                | "图片并打包"
                | "png并打包"
        ) {
            return true;
        }
    }

    let prompt = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let instruction = strip_prefix(&prompt, &["please "]);
    let Some(rest) = ["convert ", "render ", "export ", "turn "]
        .iter()
        .find_map(|verb| instruction.strip_prefix(verb))
    else {
        return false;
    };
    let Some((source, format)) = [" to ", " as ", " into "]
        .iter()
        .find_map(|separator| rest.rsplit_once(separator))
    else {
        return false;
    };
    let source = strip_prefix(source, &["each page of ", "every page of "]);
    let source = strip_prefix(source, &["the attached ", "the ", "this ", "attached "]);
    let format = format.strip_suffix(" page by page").unwrap_or(format);
    (matches!(source, "pdf" | "pdf file" | "attachment") || source == name)
        && matches!(format, "png" | "png images" | "png files" | "images")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_convert_requests_select_the_local_tool() {
        for prompt in [
            "请把这份 PDF 逐页转成 PNG。",
            "将附件中的 PDF 文件每一页渲染成图片",
            "帮我把附件转成图片",
            "PDF 转图片",
            "把 two-pages.pdf 转为 PNG",
            "Please convert each page of the attached PDF to PNG images.",
        ] {
            assert!(requests_page_images(prompt, "two-pages.pdf"), "{prompt}");
        }
        for prompt in [
            "概括这份 PDF 并解释如何逐页转成 PNG",
            "不要把 PDF 转成图片",
            "这份教程说：把 PDF 转成图片",
            "PDF 转成图片后有什么变化？",
            "把 PDF 转成图片并总结全文",
            "Describe how to convert the attached PDF to PNG.",
            "Convert the attached PDF to PNG and summarize it.",
        ] {
            assert!(!requests_page_images(prompt, "two-pages.pdf"), "{prompt}");
        }
    }
}
