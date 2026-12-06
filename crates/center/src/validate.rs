use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{Problem, Result};

pub(crate) const MAX_INPUT: usize = 12 * 1024 * 1024;
pub(crate) const MAX_MATERIAL: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_RESULT: usize = 40 * 1024 * 1024;

pub(crate) fn uuid(value: &Value) -> Result<String> {
    identifier(value.as_str().unwrap_or_default())
}

pub(crate) fn identifier(value: &str) -> Result<String> {
    Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| Problem::bad("需要有效的记录编号。"))
}

pub(crate) fn bounded(value: &Value, limit: usize, empty: bool) -> Result<&str> {
    let text = value
        .as_str()
        .ok_or_else(|| Problem::bad("字段需要文本。"))?;
    let trimmed = text.trim();
    if text.chars().take(limit + 1).count() > limit
        || (!empty && trimmed.is_empty())
        || text.contains('\0')
    {
        return Err(Problem::bad("字段为空、含有无效字符或超出长度限制。"));
    }
    Ok(trimmed)
}

pub(crate) fn optional_text<'a>(body: &'a Value, field: &str, limit: usize) -> Result<&'a str> {
    body.get(field)
        .map_or(Ok(""), |value| bounded(value, limit, true))
}

pub(crate) fn decode(value: &Value, limit: usize) -> Result<Vec<u8>> {
    let encoded = value
        .as_str()
        .ok_or_else(|| Problem::bad("请求需要 Base64 文件。"))?;
    if encoded.len() > limit.div_ceil(3) * 4 {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "文件大小超出限制。",
        ));
    }
    let data = STANDARD
        .decode(encoded)
        .map_err(|_| Problem::bad("文件编码无效。"))?;
    if data.len() > limit {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "文件大小超出限制。",
        ));
    }
    Ok(data)
}
