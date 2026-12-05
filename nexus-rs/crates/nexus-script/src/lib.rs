//! 导出可复现脚本。
//!
//! 目标很朴素：**一年后看到这条任务，能照着脚本手工重跑一遍**。
//! 所以脚本里既要有命令，也要有"它当时在哪台机器、什么时候、结果如何"。

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shell {
    PowerShell,
    Bash,
}

impl Shell {
    pub fn from_format(s: &str) -> Option<Shell> {
        match s.trim().to_lowercase().as_str() {
            "ps1" | "powershell" | "win" => Some(Shell::PowerShell),
            "sh" | "bash" | "linux" => Some(Shell::Bash),
            _ => None,
        }
    }

    pub fn ext(&self) -> &'static str {
        match self {
            Shell::PowerShell => "ps1",
            Shell::Bash => "sh",
        }
    }
}

/// 生成脚本正文。
///
/// `when` 是给人看的时间字符串，`node` 是执行它的设备。
pub fn render(shell: Shell, cmd: &str, node: &str, when: &str, job_id: &str) -> String {
    let mut out = String::new();
    match shell {
        Shell::PowerShell => {
            out.push_str("# Nexus 任务导出\n");
            out.push_str(&format!("# 任务：{job_id}\n"));
            out.push_str(&format!("# 设备：{node}\n"));
            out.push_str(&format!("# 时间：{when}\n"));
            out.push_str("# 这是当时实际执行的命令，可以手工重跑。\n");
            out.push_str("$ErrorActionPreference = 'Stop'\n\n");
            out.push_str(cmd.trim());
            out.push('\n');
        }
        Shell::Bash => {
            out.push_str("#!/usr/bin/env bash\n");
            out.push_str("# Nexus 任务导出\n");
            out.push_str(&format!("# 任务：{job_id}\n"));
            out.push_str(&format!("# 设备：{node}\n"));
            out.push_str(&format!("# 时间：{when}\n"));
            out.push_str("# 这是当时实际执行的命令，可以手工重跑。\n");
            out.push_str("set -euo pipefail\n\n");
            out.push_str(cmd.trim());
            out.push('\n');
        }
    }
    out
}

/// 根据设备系统猜一个默认格式。
pub fn default_shell(os: &str) -> Shell {
    if os.eq_ignore_ascii_case("windows") {
        Shell::PowerShell
    } else {
        Shell::Bash
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_parsed_leniently() {
        assert_eq!(Shell::from_format("ps1"), Some(Shell::PowerShell));
        assert_eq!(Shell::from_format("PowerShell"), Some(Shell::PowerShell));
        assert_eq!(Shell::from_format(" SH "), Some(Shell::Bash));
        assert_eq!(Shell::from_format("python"), None);
    }

    #[test]
    fn bash_has_shebang_and_strict_mode() {
        let s = render(Shell::Bash, "uname -m", "rpi", "2026-12-05 19:00", "J-7");
        assert!(s.starts_with("#!/usr/bin/env bash\n"));
        assert!(s.contains("set -euo pipefail"));
        assert!(s.contains("# 任务：J-7"));
        assert!(s.contains("# 设备：rpi"));
        assert!(s.trim_end().ends_with("uname -m"));
    }

    #[test]
    fn powershell_sets_error_action() {
        let s = render(Shell::PowerShell, "Get-Process", "WIN-01", "now", "J-8");
        assert!(s.contains("$ErrorActionPreference = 'Stop'"));
        assert!(s.trim_end().ends_with("Get-Process"));
        assert!(!s.starts_with("#!"), "ps1 不该有 shebang");
    }

    #[test]
    fn command_is_preserved_verbatim() {
        // 引号、管道、中文都不能被改写
        let cmd = r#"echo "应力 = 214.6" | tee out.txt"#;
        let s = render(Shell::Bash, cmd, "n", "t", "J-9");
        assert!(s.contains(cmd));
    }

    #[test]
    fn default_shell_follows_os() {
        assert_eq!(default_shell("windows"), Shell::PowerShell);
        assert_eq!(default_shell("linux"), Shell::Bash);
        assert_eq!(default_shell(""), Shell::Bash);
    }
}



