use rusqlite::Connection;

use crate::{
    auth,
    error::{Problem, Result},
    storage::select,
};

const DEVICE_NAMES: &[(&str, &[&str])] = &[
    ("树莓派 4B", &["rpi4b", "raspberry-pi-4b", "pi4b"]),
    ("树莓派4B", &["rpi4b", "raspberry-pi-4b", "pi4b"]),
    ("树莓派", &["rpi", "raspberry", "pi"]),
    ("raspberry pi", &["rpi", "raspberry", "pi"]),
    ("Windows 电脑", &["windows", "win"]),
    ("Windows", &["windows", "win"]),
    ("电脑", &["windows", "win"]),
    ("阿里云", &["center"]),
    ("云端", &["center"]),
    ("中心", &["center"]),
];

pub(crate) struct Addressed<'a> {
    pub command: &'a str,
    devices: Vec<String>,
}

impl Addressed<'_> {
    pub fn device(&self) -> Result<&str> {
        match self.devices.as_slice() {
            [device] => Ok(device),
            [] => Err(Problem::missing("未登记消息中指定的执行设备。")),
            _ => Err(Problem::conflict(
                "有多台执行设备符合要求，请在任务选项里选定一台。",
            )),
        }
    }
}

pub(crate) fn addressed<'a>(db: &Connection, prompt: &'a str) -> Result<Option<Addressed<'a>>> {
    let Some((name, command)) = split_address(prompt) else {
        return Ok(None);
    };
    let prefixes = DEVICE_NAMES
        .iter()
        .find_map(|(alias, prefixes)| name.eq_ignore_ascii_case(alias).then_some(*prefixes));
    let mut devices = select(db, "SELECT id FROM devices", &[], |row| {
        row.get::<_, String>(0)
    })?;
    if let Some(exact) = devices.iter().position(|id| id == name) {
        devices = vec![devices.swap_remove(exact)];
    } else if devices.iter().any(|id| id.eq_ignore_ascii_case(name)) {
        devices.retain(|id| id.eq_ignore_ascii_case(name));
    } else if let Some(prefixes) = prefixes {
        devices.retain(|id| {
            let id = id.to_ascii_lowercase();
            prefixes.iter().any(|prefix| {
                id.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.is_empty()
                        || *prefix != "center"
                            && suffix.starts_with(|ch: char| {
                                ch.is_ascii_digit() || ch == '-' || ch == '_'
                            })
                })
            })
        });
    } else {
        // An arbitrary tool name after “用” is not necessarily an execution device.
        return Ok(None);
    }
    Ok(Some(Addressed { command, devices }))
}

fn split_address(prompt: &str) -> Option<(&str, &str)> {
    let request = ["麻烦帮我", "请帮我", "麻烦", "帮我", "请"]
        .iter()
        .find_map(|prefix| prompt.strip_prefix(prefix))
        .unwrap_or(prompt)
        .trim_start();
    let (verb, rest) = ["使用", "交给", "用", "让", "在"]
        .into_iter()
        .find_map(|verb| request.strip_prefix(verb).map(|rest| (verb, rest)))?;
    let rest = rest.trim_start();
    let named = DEVICE_NAMES.iter().find_map(|(name, _)| {
        let (candidate, tail) = (rest.get(..name.len())?, rest.get(name.len()..)?);
        (candidate.eq_ignore_ascii_case(name) && !tail.starts_with(id_character))
            .then_some((candidate, tail))
    });
    let (name, tail) = match named {
        Some(parts) => parts,
        None => {
            let end = rest.find(|ch| !id_character(ch))?;
            let name = auth::device_id(&rest[..end]).ok()?;
            (name, &rest[end..])
        }
    };
    let tail = tail.trim_start();
    let command = if verb == "在" {
        tail.strip_prefix("上面")
            .or_else(|| tail.strip_prefix('上'))
            .unwrap_or(tail)
    } else {
        tail
    };
    let command =
        command.trim_start_matches(|ch: char| ch.is_whitespace() || "，,：:".contains(ch));
    (!command.is_empty()).then_some((name, command))
}

fn id_character(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'
}
