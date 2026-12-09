use std::{
    io::{Cursor, Read, Seek, Write},
    path::Path,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, codecs::jpeg::JpegEncoder};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    auth::Device,
    error::{Problem, Result},
    jobs::{self, Artifact, LiveJob},
    library, previews, project_history,
    storage::{Blob, Store, select, write_transaction},
    validate::{MAX_INPUT, uuid},
};

use super::audio;

pub(crate) fn manifest(db: &Connection, job: &str) -> Result<Vec<Value>> {
    let mut files = select(
        db,
        "WITH history AS (
            SELECT source.id,source.filename,source.created,
                source.id=current.id OR source.id=COALESCE(retry.original,'') AS current_turn
            FROM jobs current JOIN jobs source ON source.conversation=current.conversation
            LEFT JOIN job_retries retry ON retry.retry=current.id
            WHERE current.id=?1 AND (source.created,source.id)<=(current.created,current.id)
                  AND source.filename IS NOT NULL
         ), files AS (
            SELECT h.id,h.filename,p.preview_sha IS NOT NULL AS preview,h.current_turn,
                   h.id AS job,h.created,0 AS position
            FROM history h LEFT JOIN job_image_previews p ON p.job=h.id
            UNION ALL
            SELECT a.id,a.filename,0,h.current_turn,h.id,h.created,a.position FROM history h
            JOIN job_extra_attachments a ON a.job=h.id
         )
         SELECT id,filename,preview,current_turn FROM files
         ORDER BY current_turn DESC,created DESC,job,position LIMIT 24",
        &[&job],
        |row| {
            let name = row.get::<_, String>(1)?;
            Ok(attachment_entry(
                row.get(0)?,
                &name,
                if row.get(3)? { "current" } else { "history" },
                row.get(2)?,
            ))
        },
    )?;
    let references = select(
        db,
        "SELECT json_extract(snapshot,'$.id'),json_extract(snapshot,'$.title')
         FROM job_references WHERE job=?1 AND json_extract(snapshot,'$.kind')='material'
         ORDER BY position",
        &[&job],
        |row| {
            Ok(attachment_entry(
                row.get(0)?,
                &row.get::<_, String>(1)?,
                "reference",
                false,
            ))
        },
    )?;
    files.extend(references);
    Ok(files)
}

fn attachment_entry(id: String, name: &str, scope: &str, preview: bool) -> Value {
    let kind = if audio::supported(name) {
        "audio"
    } else if Path::new(name)
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case("pdf"))
    {
        "pdf"
    } else {
        "file"
    };
    json!({"id":id,"name":name,"scope":scope,"kind":kind,"preview":preview})
}

fn open(store: &Store, db: &Connection, task: &LiveJob, id: &str) -> Result<Artifact> {
    let pinned: Option<(String, i64)> = db
        .query_row(
            "SELECT json_extract(snapshot,'$.project'),json_extract(snapshot,'$.revision')
         FROM job_references WHERE job=?1 AND json_extract(snapshot,'$.kind')='material'
         AND json_extract(snapshot,'$.id')=?2 ORDER BY position LIMIT 1",
            params![task.id, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if pinned.is_none() {
        let attached = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs current JOIN jobs source ON source.conversation=current.conversation
          WHERE current.id=?1 AND source.id=?2 AND (source.created,source.id)<=(current.created,current.id) AND source.filename IS NOT NULL)
         OR EXISTS(SELECT 1 FROM jobs current JOIN jobs source ON source.conversation=current.conversation
          JOIN job_extra_attachments file ON file.job=source.id
          WHERE current.id=?1 AND file.id=?2 AND (source.created,source.id)<=(current.created,current.id))
         OR EXISTS(SELECT 1 FROM job_references WHERE job=?1 AND json_extract(snapshot,'$.kind')='chat'
          AND json_extract(snapshot,'$.id')=?2)",
        params![task.id, id],
        |row| row.get::<_, bool>(0),
    )?;
        if attached {
            return jobs::attachment(store, db, id);
        }
    }
    let material = match (pinned, task.project.as_deref()) {
        (Some(version), _) => Some(version),
        (None, Some(project)) => db.query_row(
            "SELECT project,revision FROM materials WHERE id=?1 AND project=?2 AND status='active'",
            params![id, project],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?,
        (None, None) => None,
    };
    let (project, revision) =
        material.ok_or_else(|| Problem::missing("本轮没有可访问的这个附件。"))?;
    let file = project_history::version(store, db, &project, id, revision)?;
    let sha: String = db.query_row(
        "SELECT sha FROM material_versions WHERE material=?1 AND revision=?2",
        params![id, revision],
        |row| row.get(0),
    )?;
    library::record_read(db, &task.id, id, &file.name, &sha, revision)?;
    Ok(file)
}

pub(crate) fn authorized(
    store: &Store,
    db: &mut Connection,
    device: &Device,
    body: &Value,
    id: &str,
) -> Result<Artifact> {
    let tx = write_transaction(db)?;
    device.authenticate(&tx)?;
    let task = jobs::live_job(&tx, device, body)?;
    if task.kind != "chat" {
        return Err(Problem::forbidden("当前任务无权读取聊天附件。"));
    }
    let file = open(store, &tx, &task, id)?;
    tx.commit()?;
    Ok(file)
}

pub(crate) async fn tool(store: &Store, device: Device, body: Value) -> Result<Value> {
    let id = uuid(&body["arguments"]["id"])?;
    let authorization = body.clone();
    let executor = device.clone();
    let file = match store
        .run(move |store, db| authorized(store, db, &executor, &authorization, &id))
        .await
    {
        Ok(file) => file,
        Err(problem) if problem.status == axum::http::StatusCode::CONFLICT => {
            return Ok(json!({"uploading":true,"message":"原图正在上传。"}));
        }
        Err(problem) if problem.status == axum::http::StatusCode::NOT_FOUND => {
            return Ok(json!({"error":problem.to_string()}));
        }
        Err(problem) => return Err(problem),
    };
    // OCR and speech recognition run after the authorization transaction and outside
    // the store's request slots. A read cannot hold up heartbeats or other chats.
    let job = json!({"id":body["id"],"lease":body["lease"]});
    let result = tokio::task::spawn_blocking(move || inspect(file, &body))
        .await
        .map_err(Problem::internal)??;
    store
        .run(move |_, db| {
            device.authenticate(db)?;
            jobs::live_job(db, &device, &job)?;
            Ok(result)
        })
        .await
}

fn inspect(file: Artifact, body: &Value) -> Result<Value> {
    let arguments = &body["arguments"];
    let is_pdf = previews::is_pdf(&file);
    let image = body["page_images"] == true;
    let page = match arguments.get("page").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => match value.as_u64().and_then(|page| u32::try_from(page).ok()) {
            Some(page) if page > 0 => Some(page),
            _ => return Ok(json!({"name":file.name,"error":"PDF 页码从 1 开始。"})),
        },
    };
    let visual = arguments["visual"] == true;
    if (visual || page.is_some()) && !is_pdf {
        return Ok(json!({"name":file.name,"error":"按页读取适用于 PDF。"}));
    }
    if visual && (!image || page.is_none()) {
        return Ok(
            json!({"name":file.name,"error":"查看原页图像需要指定 PDF 页码和支持图像输入的模型。"}),
        );
    }
    if let (true, Some(page)) = (is_pdf, page)
        && (file.length > MAX_INPUT as u64 || visual)
    {
        let scan = library::ocr::page(previews::pdf_input(file.blob)?, page, image, visual);
        return scanned_result(&file.name, page, arguments, scan);
    }
    if file.length > MAX_INPUT as u64 {
        let status = if is_pdf {
            "原件过大，请用 page 指定要读取的 PDF 页码。"
        } else {
            "原件过大，可用项目资料工具分段读取已提取正文。"
        };
        return Ok(json!({"name":file.name,"status":status}));
    }
    let name = file.name;
    let bytes: std::borrow::Cow<'_, [u8]> = match file.blob {
        Blob::Legacy(data) => std::borrow::Cow::Owned(data.to_vec()),
        Blob::Disk(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_INPUT as u64 + 1).read_to_end(&mut bytes)?;
            std::borrow::Cow::Owned(bytes)
        }
    };
    if audio::supported(&name) {
        return Ok(audio::read(&name, &bytes, arguments));
    }
    if super::image_mime_from_bytes(&bytes).is_some() {
        return match image_detail(&bytes, &arguments["region"]) {
            Ok(image) => {
                Ok(json!({"name":name,"image":{"mime":"image/jpeg","data":STANDARD.encode(image)}}))
            }
            Err(problem) if problem.status.is_client_error() => {
                Ok(json!({"name":name,"error":problem.to_string()}))
            }
            Err(problem) => Err(problem),
        };
    }
    if let Some(page) = page {
        match library::extract_pdf_page(&bytes, page) {
            Ok(text) if !text.trim().is_empty() => {
                return Ok(text_result(
                    &name,
                    &text,
                    Some(page),
                    arguments,
                    "已读取指定页的正文。",
                ));
            }
            Ok(_) => {
                let mut input = tempfile::tempfile()?;
                input.write_all(&bytes)?;
                input.rewind()?;
                let scan = library::ocr::page(input, page, image, false);
                return scanned_result(&name, page, arguments, scan);
            }
            Err(problem) => return Ok(json!({"name":name,"error":problem.to_string()})),
        }
    }
    let text = library::extract_text(&name, &bytes);
    let status = if !text.is_empty() {
        "已读取"
    } else if is_pdf {
        "PDF 没有可提取的文字。请用 page 指定需要识别或查看的页码。"
    } else {
        "这种格式没有可提取的正文。原件可下载。"
    };
    Ok(text_result(&name, &text, None, arguments, status))
}

fn scanned_result(
    name: &str,
    page: u32,
    arguments: &Value,
    result: Result<library::ocr::Scan>,
) -> Result<Value> {
    match result {
        Ok(scan) => {
            let mut result = text_result(name, &scan.text, Some(page), arguments, scan.status);
            if let Some(jpeg) = scan.jpeg {
                result["image"] = json!({"mime":"image/jpeg","data":STANDARD.encode(jpeg)});
            }
            Ok(result)
        }
        Err(problem)
            if problem.status.is_client_error()
                || problem.status == axum::http::StatusCode::SERVICE_UNAVAILABLE =>
        {
            Ok(json!({"name":name,"page":page,"error":problem.to_string()}))
        }
        Err(problem) => Err(problem),
    }
}

fn text_result(name: &str, text: &str, page: Option<u32>, args: &Value, status: &str) -> Value {
    let offset = args["offset"].as_u64().unwrap_or_default().min(180_000) as usize;
    let mut rest = text.chars().skip(offset);
    let piece: String = rest.by_ref().take(5_000).collect();
    let next = rest.next().map(|_| offset + piece.chars().count());
    json!({"name":name,"page":page,"text":piece,"next_offset":next,"status":status})
}

fn image_detail(bytes: &[u8], region: &Value) -> Result<Vec<u8>> {
    let invalid = || Problem::bad("无法解码这张图片。");
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| invalid())?;
    let orientation = decoder.orientation().map_err(|_| invalid())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
    image.apply_orientation(orientation);
    if !region.is_null() {
        let invalid_region =
            || Problem::bad("区域需要四个 0 到 1000 的整数，依次表示左、上、右、下。");
        let values = region
            .as_array()
            .filter(|coordinates| coordinates.len() == 4)
            .ok_or_else(invalid_region)?;
        let [left, top, right, bottom] =
            std::array::from_fn(|i| values[i].as_u64().and_then(|n| u32::try_from(n).ok()));
        let (Some(left), Some(top), Some(right), Some(bottom)) = (left, top, right, bottom) else {
            return Err(invalid_region());
        };
        if left >= right || top >= bottom || right > 1000 || bottom > 1000 {
            return Err(invalid_region());
        }
        let x = left * image.width() / 1000;
        let y = top * image.height() / 1000;
        let end_x = (right * image.width()).div_ceil(1000);
        let end_y = (bottom * image.height()).div_ceil(1000);
        image = image.crop_imm(x, y, end_x - x, end_y - y);
    }
    if image.width().max(image.height()) > 2048 {
        image = image.thumbnail(2048, 2048);
    }
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, 88)
        .encode_image(&image.into_rgb8())
        .map_err(Problem::internal)?;
    Ok(output)
}
