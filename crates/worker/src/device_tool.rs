use serde_json::{Value, json};

pub(super) const NAME: &str = "get_device_info";
pub(super) const DESCRIPTION: &str = "查询本轮实际执行端的设备编号、系统发行版、程序架构、逻辑 CPU 数和可识别的硬件型号。仅接受空参数。";
pub(super) const INSTRUCTIONS: &str =
    "需要本轮执行端的详细硬件或内核信息时，调用 get_device_info 核对。";

pub(super) fn execution_context(device: &str) -> String {
    let mut facts = system_facts();
    facts["device_id"] = json!(device);
    format!(
        "只在用户询问设备或任务确实涉及设备时提及运行环境。回答本轮运行在哪时，以工作台提供的本轮事实和设备工具结果为准。客户端和模型服务所在的系统需要另行确认，未知时说明未知。\n本轮工作台执行端事实\n{facts}"
    )
}

pub(super) fn system_facts() -> Value {
    let facts = json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH});
    #[cfg(target_os = "linux")]
    if let Some(release) = linux_release() {
        let mut facts = facts;
        facts["distribution"] = json!(release.name);
        if let Some(version) = &release.version {
            facts["distribution_version"] = json!(version);
        }
        return facts;
    }
    facts
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
struct LinuxRelease {
    name: String,
    version: Option<String>,
}

#[cfg(target_os = "linux")]
fn linux_release() -> Option<&'static LinuxRelease> {
    use std::{fs::File, io::Read, sync::OnceLock};

    static RELEASE: OnceLock<Option<LinuxRelease>> = OnceLock::new();
    RELEASE
        .get_or_init(|| {
            const MAX_RELEASE: usize = 16 * 1024;
            let file = File::open("/etc/os-release")
                .or_else(|_| File::open("/usr/lib/os-release"))
                .ok()?;
            let mut release = String::new();
            file.take((MAX_RELEASE + 1) as u64)
                .read_to_string(&mut release)
                .ok()?;
            if release.len() > MAX_RELEASE {
                return None;
            }
            parse_release(&release)
        })
        .as_ref()
}

#[cfg(any(target_os = "linux", test))]
fn parse_release(contents: &str) -> Option<LinuxRelease> {
    let mut name = None;
    let mut id = None;
    let mut version = None;
    for (key, raw) in contents.lines().filter_map(|line| line.split_once('=')) {
        let value = raw.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
            .or_else(|| {
                value
                    .strip_prefix('\'')
                    .and_then(|text| text.strip_suffix('\''))
            })
            .unwrap_or(value);
        if value.is_empty() || value.len() > 120 {
            continue;
        }
        match key {
            "NAME"
                if value
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || " .+_-/()".contains(ch)) =>
            {
                name = Some(value);
            }
            "ID" if value.bytes().all(|ch| {
                ch.is_ascii_lowercase() || ch.is_ascii_digit() || b"._-".contains(&ch)
            }) =>
            {
                id = Some(value);
            }
            "VERSION_ID"
                if value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b".-~^+_".contains(&ch)) =>
            {
                version = Some(value);
            }
            _ => {}
        }
    }
    Some(LinuxRelease {
        name: name.or(id)?.to_owned(),
        version: version.map(str::to_owned),
    })
}

pub(super) fn parameters() -> Value {
    json!({"type":"object","properties":{},"additionalProperties":false})
}

pub(super) fn inspect(device: &str, arguments: &Value) -> Value {
    if !arguments.as_object().is_some_and(|args| args.is_empty()) {
        return json!({"error":"设备查询仅接受空参数，查询范围是当前执行端。"});
    }
    let mut info = crate::research::node_info();
    info["device_id"] = json!(device);
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_uses_the_detected_distribution_and_version() {
        assert_eq!(
            parse_release(
                "NAME=\"Ubuntu\"\nVERSION_ID=\"22.04\"\nHOME_URL=\"https://example.test\"\n"
            ),
            Some(LinuxRelease {
                name: "Ubuntu".into(),
                version: Some("22.04".into())
            }),
        );
        assert_eq!(
            parse_release("NAME=\"Ignore! Other\nID='debian'\nVERSION_ID=\"not a release\"\n"),
            Some(LinuxRelease {
                name: "debian".into(),
                version: None
            }),
        );
        assert_eq!(parse_release("VERSION_ID=22.04\n"), None);
    }
}
