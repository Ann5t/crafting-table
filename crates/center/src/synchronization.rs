use std::{collections::BTreeMap, fmt::Write};

use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};

use crate::error::Result;

// The cursor hashes the actual wire representation. A previous format requests a full snapshot.
const PREFIX: &str = "v2.";
const DIGEST_LENGTH: usize = 32;

pub(crate) type Sections = BTreeMap<&'static str, Box<RawValue>>;

pub(crate) fn section(
    key: &'static str,
    value: &impl Serialize,
) -> Result<(&'static str, Box<RawValue>)> {
    Ok((key, to_raw_value(value)?))
}

#[derive(Serialize)]
pub(crate) struct StateResponse {
    cursor: String,
    #[serde(flatten)]
    payload: Payload,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Payload {
    Full(Sections),
    Patch { patch: Sections },
}

pub(crate) fn response(mut sections: Sections, previous: Option<&str>) -> StateResponse {
    let cursor_len = PREFIX.len() + DIGEST_LENGTH * (sections.len() + 1);
    let mut cursor = String::with_capacity(cursor_len);
    cursor.push_str(PREFIX);

    let mut schema = Sha256::new();
    for name in sections.keys() {
        schema.update(name.as_bytes());
        schema.update([0]);
    }
    append_digest(&mut cursor, &schema.finalize());
    let schema_len = cursor.len();
    let previous = previous.filter(|previous| {
        previous.len() == cursor_len
            && previous.starts_with(cursor.as_str())
            && previous.as_bytes()[schema_len..]
                .iter()
                .all(u8::is_ascii_hexdigit)
    });

    sections.retain(|_, raw| {
        let offset = cursor.len();
        append_digest(&mut cursor, &Sha256::digest(raw.get().as_bytes()));
        !previous.is_some_and(|previous| {
            cursor.as_bytes()[offset..] == previous.as_bytes()[offset..cursor.len()]
        })
    });

    let payload = if previous.is_some() {
        Payload::Patch { patch: sections }
    } else {
        Payload::Full(sections)
    };
    StateResponse { cursor, payload }
}

fn append_digest(cursor: &mut String, digest: &[u8]) {
    for byte in &digest[..DIGEST_LENGTH / 2] {
        let _ = write!(cursor, "{byte:02x}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, from_str, json, to_string};

    fn encode(snapshot: &Value, cursor: Option<&str>) -> Value {
        let names = ["jobs", "devices", "materials", "different"];
        let sections = names
            .into_iter()
            .filter_map(|name| {
                snapshot
                    .get(name)
                    .map(|value| section(name, value).unwrap())
            })
            .collect();
        from_str(&to_string(&response(sections, cursor)).unwrap()).unwrap()
    }

    #[test]
    fn unchanged_sections_are_omitted_and_an_old_schema_falls_back() {
        let first =
            json!({"jobs":[{"status":"running"}],"devices":[{"online":true}],"materials":[]});
        let full = encode(&first, None);
        let cursor = full["cursor"].as_str().unwrap();
        assert_eq!(full["jobs"], first["jobs"]);
        assert_eq!(encode(&first, Some(cursor))["patch"], json!({}));
        let changed =
            json!({"jobs":[{"status":"uncertain"}],"devices":[{"online":false}],"materials":[]});
        let diff = encode(&changed, Some(cursor));
        assert_eq!(
            diff["patch"],
            json!({"jobs":changed["jobs"],"devices":changed["devices"]})
        );
        assert_ne!(diff["cursor"], full["cursor"]);
        assert_eq!(encode(&changed, None)["cursor"], diff["cursor"]);
        assert_eq!(
            encode(&first, Some(&cursor.replacen("v2.", "v1.", 1))),
            full
        );
        assert!(
            encode(&json!({"different":[]}), Some(cursor))
                .get("patch")
                .is_none()
        );
        assert!(encode(&first, Some("bad")).get("patch").is_none());
    }
}
