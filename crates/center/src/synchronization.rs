use std::{fmt::Write, io};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{Problem, Result};

const PREFIX: &str = "v1.";
const DIGEST_LENGTH: usize = 32;

pub(crate) fn response(snapshot: Value, previous: Option<&str>) -> Result<Value> {
    let Value::Object(mut sections) = snapshot else {
        return Err(Problem::internal(io::Error::other(
            "missing state sections",
        )));
    };
    let mut names: Vec<_> = sections.keys().cloned().collect();
    names.sort_unstable();

    let cursor_len = PREFIX.len() + DIGEST_LENGTH * (names.len() + 1);
    let mut cursor = String::with_capacity(cursor_len);
    cursor.push_str(PREFIX);
    let mut schema = Sha256::new();
    serde_json::to_writer(&mut schema, &names)?;
    append_digest(&mut cursor, schema);
    let schema_len = cursor.len();
    let previous = previous.filter(|previous| {
        previous.len() == cursor_len
            && previous.starts_with(cursor.as_str())
            && previous.as_bytes()[schema_len..]
                .iter()
                .all(u8::is_ascii_hexdigit)
    });

    for name in names {
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &sections[&name])?;
        let offset = cursor.len();
        append_digest(&mut cursor, digest);
        if previous.is_some_and(|previous| {
            cursor.as_bytes()[offset..] == previous.as_bytes()[offset..cursor.len()]
        }) {
            sections.remove(&name);
        }
    }
    if previous.is_some() {
        Ok(json!({"cursor":cursor,"patch":sections}))
    } else {
        sections.insert("cursor".into(), Value::String(cursor));
        Ok(Value::Object(sections))
    }
}

fn append_digest(cursor: &mut String, digest: Sha256) {
    for byte in &digest.finalize()[..DIGEST_LENGTH / 2] {
        let _ = write!(cursor, "{byte:02x}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_sections_are_omitted_and_a_changed_schema_falls_back() {
        let first =
            json!({"jobs":[{"status":"running"}],"devices":[{"online":true}],"materials":[]});
        let full = response(first.clone(), None).unwrap();
        let cursor = full["cursor"].as_str();
        assert_eq!(full["jobs"], first["jobs"]);
        assert_eq!(response(first.clone(), cursor).unwrap()["patch"], json!({}));
        let changed =
            json!({"jobs":[{"status":"uncertain"}],"devices":[{"online":false}],"materials":[]});
        let diff = response(changed.clone(), cursor).unwrap();
        assert_eq!(
            diff["patch"],
            json!({"jobs":changed["jobs"],"devices":changed["devices"]})
        );
        assert_ne!(diff["cursor"], full["cursor"]);
        assert_eq!(response(changed, None).unwrap()["cursor"], diff["cursor"]);
        assert!(
            response(json!({"different":[]}), cursor)
                .unwrap()
                .get("patch")
                .is_none()
        );
        assert!(response(first, Some("bad")).unwrap().get("patch").is_none());
    }
}
