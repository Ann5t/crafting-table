pub(crate) const DEVICES: &[(&str, &str)] = &[
    ("windows", "Windows"),
    ("linux", "Linux 终端"),
    ("board", "开发板"),
    ("chip", "处理器"),
    ("cloud", "云端"),
    ("screen", "电脑"),
    ("phone", "手机"),
];

pub(crate) const CONNECTIONS: &[(&str, &str)] = &[
    ("code", "代码"),
    ("spark", "星光"),
    ("triangle", "三角"),
    ("wave", "波浪"),
    ("bars", "音柱"),
    ("moon", "月亮"),
    ("grid", "方格"),
    ("diamond", "菱形"),
    ("globe", "地球"),
    ("link", "链接"),
];

pub(crate) fn executor(
    id: &str,
    platform: &str,
    architecture: &str,
    hardware: &str,
) -> &'static str {
    match (platform, architecture, hardware) {
        ("windows", _, _) => "windows",
        ("linux", "arm" | "aarch64", model) if model.starts_with("Raspberry Pi ") => "board",
        ("linux", _, _) => "linux",
        ("android" | "harmonyos", _, _) => "phone",
        ("macos", _, _) => "screen",
        (_, "arm" | "aarch64" | "x86" | "x86_64" | "riscv64", _) => "chip",
        _ if id == "center" => "cloud",
        _ if id == "windows" || id.starts_with("windows-") => "windows",
        _ => "screen",
    }
}
