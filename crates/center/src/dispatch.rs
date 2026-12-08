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
    ("中枢", &["center"]),
    ("枢纽", &["center"]),
    ("中心", &["center"]),
];

#[derive(PartialEq, Eq)]
enum Selection {
    Device(String),
    Missing,
    Ambiguous,
}

pub(crate) struct Addressed<'a> {
    pub command: &'a str,
    selection: Selection,
}

impl Addressed<'_> {
    pub fn device(&self) -> Result<&str> {
        match &self.selection {
            Selection::Device(device) => Ok(device),
            Selection::Missing => Err(Problem::missing("未登记消息中指定的执行设备。")),
            Selection::Ambiguous => Err(Problem::conflict(
                "消息没有指定唯一的执行设备，请在任务选项里选定一台。",
            )),
        }
    }
}

pub(crate) fn addressed<'a>(db: &Connection, prompt: &'a str) -> Result<Option<Addressed<'a>>> {
    let mut suffix = split_suffix(prompt);
    if suffix.is_none() && split_prefix(prompt).is_none() {
        return Ok(None);
    }
    let devices = select(db, "SELECT id FROM devices", &[], |row| {
        row.get::<_, String>(0)
    })?;
    let mut command = prompt;
    let mut selection = None;
    while let Some((names, task)) = suffix {
        let Some(found) = resolve(&devices, names) else {
            break;
        };
        merge(&mut selection, found);
        command = task;
        suffix = split_suffix(command);
    }
    if let Some((names, task)) = split_prefix(command)
        && let Some(found) = resolve(&devices, names)
    {
        merge(&mut selection, found);
        command = task;
    }
    Ok(selection.map(|selection| Addressed { command, selection }))
}

fn merge(selection: &mut Option<Selection>, found: Selection) {
    *selection = Some(match selection.as_ref() {
        Some(previous) if *previous != found => Selection::Ambiguous,
        _ => found,
    });
}

fn aliases(name: &str) -> Option<&'static [&'static str]> {
    DEVICE_NAMES
        .iter()
        .find_map(|(alias, prefixes)| name.eq_ignore_ascii_case(alias).then_some(*prefixes))
}

fn resolve(devices: &[String], names: &str) -> Option<Selection> {
    device_names(names)
        .enumerate()
        .find_map(|(index, (name, marked, tail))| {
            let selection = resolve_device(devices, name, marked)?;
            Some(if index == 0 && tail.is_empty() {
                selection
            } else {
                Selection::Ambiguous
            })
        })
}

fn resolve_device(devices: &[String], name: &str, marked: bool) -> Option<Selection> {
    if let Some(exact) = devices.iter().find(|id| id.as_str() == name) {
        return Some(Selection::Device(exact.clone()));
    }
    let mut matching = devices
        .iter()
        .filter(|id| id.eq_ignore_ascii_case(name))
        .peekable();
    if matching.peek().is_some() {
        return Some(unique(matching));
    }
    if let Some(prefixes) = aliases(name) {
        return Some(unique(devices.iter().filter(|id| {
            prefixes.iter().any(|prefix| {
                id.split_at_checked(prefix.len())
                    .is_some_and(|(start, tail)| {
                        start.eq_ignore_ascii_case(prefix)
                            && (tail.is_empty()
                                || *prefix != "center" && tail.starts_with(id_suffix))
                    })
            })
        })));
    }
    // Without an explicit device marker, an unregistered tool name is ordinary text.
    marked.then_some(Selection::Missing)
}

fn unique<'a>(mut devices: impl Iterator<Item = &'a String>) -> Selection {
    match (devices.next(), devices.next()) {
        (Some(device), None) => Selection::Device(device.clone()),
        (None, _) => Selection::Missing,
        _ => Selection::Ambiguous,
    }
}

fn split_prefix(prompt: &str) -> Option<(&str, &str)> {
    if prompt.ends_with(['？', '?']) {
        return None;
    }
    let (verb, names, tail) = address_clause(prompt)?;
    let tail = if verb == "在" { place(tail)? } else { tail };
    let command = tail.trim_start();
    let punctuation = [',', '，', ':', '：'];
    let rest = command.trim_start_matches(punctuation).trim_start();
    let direct = rest.strip_prefix('来').unwrap_or(rest).trim_start();
    // Device aliases also name platforms and occur inside longer Chinese words.
    let boundary = rest.len() != command.len()
        || tail
            .trim_start_matches([' ', '\t', '　'])
            .starts_with(['\r', '\n'])
        || (tail.starts_with(char::is_whitespace)
            && (names.starts_with("设备")
                || auth::device_id(names).is_ok() && aliases(names).is_none()));
    let direct_action = [
        "把", "将", "逐页", "每页", "按页", "转换", "转成", "渲染", "导出", "输出", "保存", "概括",
        "总结", "执行", "处理",
    ]
    .iter()
    .any(|start| direct.starts_with(start));
    (!direct.is_empty() && (boundary || direct_action)).then_some((names, direct))
}

fn split_suffix(prompt: &str) -> Option<(&str, &str)> {
    let prompt = prompt.trim_end_matches(|ch: char| ch.is_whitespace() || "。！!.".contains(ch));
    if prompt.rsplit('\n').next()?.trim_start().starts_with('>') {
        return None;
    }
    let (command, clause) = prompt.rsplit_once(['，', ',', '；', ';', '。', '\n'])?;
    let (verb, names, tail) = address_clause(clause)?;
    let tail = if verb == "在" { place(tail)? } else { tail };
    let action = tail
        .trim()
        .strip_prefix('来')
        .unwrap_or(tail.trim())
        .trim_start();
    let command = command.trim_end();
    (!command.is_empty()
        && (matches!(action, "执行" | "处理" | "运行" | "完成")
            || verb == "交给" && action.is_empty()))
    .then_some((names, command))
}

fn place(tail: &str) -> Option<&str> {
    let tail = tail.trim_start();
    tail.strip_prefix("上面")
        .or_else(|| tail.strip_prefix('上'))
}

fn address_clause(text: &str) -> Option<(&str, &str, &str)> {
    let text = text.trim_start();
    let text = ["麻烦帮我", "请帮我", "麻烦你", "请你", "麻烦", "帮我", "请"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text)
        .trim_start();
    let (verb, rest) = ["使用", "交给", "用", "让", "在"]
        .into_iter()
        .find_map(|verb| text.strip_prefix(verb).map(|rest| (verb, rest)))?;
    let rest = rest.trim_start();
    let (_, _, tail) = device_names(rest).last()?;
    Some((verb, &rest[..rest.len() - tail.len()], tail))
}

fn device_names(text: &str) -> impl Iterator<Item = (&str, bool, &str)> {
    std::iter::successors(split_name(text), |&(_, _, tail)| {
        ["或者", "或", "和", "与", "、", "/"]
            .iter()
            .find_map(|join| tail.trim_start().strip_prefix(join))
            .and_then(split_name)
    })
}

fn split_name(text: &str) -> Option<(&str, bool, &str)> {
    let text = text.trim_start();
    let marked = text.strip_prefix("设备");
    let name = marked.unwrap_or(text).trim_start();
    if let Some((candidate, tail)) = DEVICE_NAMES.iter().find_map(|(alias, _)| {
        let (candidate, tail) = name.split_at_checked(alias.len())?;
        (candidate.eq_ignore_ascii_case(alias) && !tail.starts_with(id_character))
            .then_some((candidate, tail))
    }) {
        return Some((candidate, marked.is_some(), tail));
    }
    let end = name.find(|ch| !id_character(ch)).unwrap_or(name.len());
    Some((
        auth::device_id(&name[..end]).ok()?,
        marked.is_some(),
        &name[end..],
    ))
}

fn id_character(ch: char) -> bool {
    ch.is_ascii_alphabetic() || id_suffix(ch)
}

fn id_suffix(ch: char) -> bool {
    ch.is_ascii_digit() || ch == '-' || ch == '_'
}
