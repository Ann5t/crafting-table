//! 危险命令分级。
//!
//! 这是刹车，不是装饰。分级只在 Hub 侧做一次，节点侧执行前还会再查一次
//! （防止 Hub 被绕过直接下发）。
//!
//! - L0 只读：随便跑
//! - L1 可逆写：跑，但记账
//! - L2 破坏性：默认跑，但界面标红；将来要人工确认
//! - L3 高危：**直接拦**，不进执行队列

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    L0,
    L1,
    L2,
    L3,
}

impl Risk {
    pub fn as_str(&self) -> &'static str {
        match self {
            Risk::L0 => "L0",
            Risk::L1 => "L1",
            Risk::L2 => "L2",
            Risk::L3 => "L3",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Risk::L0 => "只读",
            Risk::L1 => "可逆写",
            Risk::L2 => "破坏性",
            Risk::L3 => "高危",
        }
    }
}

/// L3：无论谁来说，都不执行。
const L3: &[&str] = &[
    "format ", "format.com", "diskpart", "mkfs", "mke2fs",
    "dd if=", "dd of=/dev/", "> /dev/sd", "> /dev/nvme",
    "shutdown", "reboot", "poweroff", "halt",
    "bcdedit", "reg delete hklm", "reg delete hkcu\\software\\microsoft\\windows\\currentversion\\run",
    "rm -rf /", "rm -rf /*", "rm -fr /", "rd /s /q c:\\", "del /f /s /q c:\\",
    "chmod -r 777 /", ":(){", "taskkill /f /im csrss", "taskkill /f /im winlogon",
];

/// L2：破坏性或难以回滚。
const L2: &[&str] = &[
    "rm ", "rmdir", "del ", "unlink", "truncate", "shred",
    "kill ", "pkill", "taskkill",
    "systemctl stop", "systemctl disable", "service stop", "sc stop", "sc delete",
    "apt remove", "apt purge", "apt-get remove", "dpkg -r",
    "pip uninstall", "npm uninstall", "cargo uninstall",
    "drop table", "delete from", "truncate table",
    "mv ", "move ",
];

/// L1：写操作，但通常可逆。
const L1: &[&str] = &[
    "apt install", "apt-get install", "pip install", "npm install", "npm i ", "cargo install",
    "systemctl start", "systemctl restart", "service start", "sc start",
    "mkdir", "touch", "cp ", "copy ", "ln ", "chmod", "chown",
    "git clone", "git pull", "git push", "docker run", "docker start",
    "curl -o", "wget ",
];

pub fn classify(cmd: &str) -> Risk {
    // GUI 自动化：点哪儿、敲什么，后果不可预知 —— 一律要人点头
    let head = cmd.trim_start().to_lowercase();
    if head.starts_with("click ")
        || head.starts_with("type ")
        || head.starts_with("key ")
        || head.starts_with("keys ")
    {
        return Risk::L2;
    }
    let c = format!(" {} ", cmd.to_ascii_lowercase().replace(['\n', '\t'], " "));
    let c = collapse_spaces(&c);

    // L3 用子串匹配：这些模式足够独特（mkfs、dd if=、rm -rf /）
    if L3.iter().any(|p| c.contains(p)) {
        return Risk::L3;
    }
    // L1/L2 必须落在"命令词"的位置：前面得是空格或分隔符。
    // 否则 model 里的 "del " 会把一条只读命令误判成删除。
    if L2.iter().any(|p| has_word(&c, p)) {
        return Risk::L2;
    }
    if L1.iter().any(|p| has_word(&c, p)) {
        return Risk::L1;
    }
    Risk::L0
}

fn has_word(hay: &str, pat: &str) -> bool {
    let mut from = 0;
    while let Some(i) = hay[from..].find(pat) {
        let abs = from + i;
        let prev_ok = abs == 0
            || matches!(
                hay.as_bytes()[abs - 1],
                b' ' | b'\t' | b';' | b'&' | b'|' | b'('
            );
        if prev_ok {
            return true;
        }
        from = abs + 1;
    }
    false
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        if ch == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_commands_are_l0() {
        for c in ["ls -la", "echo hi", "uname -a", "df -h", "cat /etc/hosts", "ps aux", "getprop ro.product.model"] {
            assert_eq!(classify(c), Risk::L0, "{c}");
        }
    }

    #[test]
    fn installs_are_l1() {
        for c in ["apt install nginx", "pip install requests", "mkdir -p /tmp/x", "cp a b"] {
            assert_eq!(classify(c), Risk::L1, "{c}");
        }
    }

    #[test]
    fn destructive_are_l2() {
        for c in ["rm -rf build/", "del old.log", "systemctl stop nginx", "kill 1234"] {
            assert_eq!(classify(c), Risk::L2, "{c}");
        }
    }

    #[test]
    fn catastrophic_are_l3() {
        for c in [
            "rm -rf /",
            "mkfs.ext4 /dev/sdb1",
            "shutdown -h now",
            "dd if=/dev/zero of=/dev/sda",
            "diskpart",
            "format c:",
        ] {
            assert_eq!(classify(c), Risk::L3, "{c}");
        }
    }

    #[test]
    fn case_and_whitespace_do_not_hide_it() {
        assert_eq!(classify("  RM   -RF   /  "), Risk::L3);
        assert_eq!(classify("SHUTDOWN now"), Risk::L3);
    }

    #[test]
    fn l3_wins_over_l1_mention() {
        // 一条命令里既有 install 又有高危，按最严的算
        assert_eq!(classify("apt install foo && rm -rf /"), Risk::L3);
    }

    #[test]
    fn unknown_falls_back_to_l0_and_is_documented() {
        // 未知命令按只读处理；这是有意的取舍：不能因为不认识就拦住用户日常操作。
        assert_eq!(classify("my-custom-tool --help"), Risk::L0);
    }

    #[test]
    fn gui_actions_need_confirmation() {
        // 点哪儿、敲什么，后果不可预知 —— 一律 L2
        assert_eq!(classify("click 100 200"), Risk::L2);
        assert_eq!(classify("type hello world"), Risk::L2);
        assert_eq!(classify("key enter"), Risk::L2);
        assert_eq!(classify("echo hi"), Risk::L0);
        assert_eq!(classify("clicker 1 2"), Risk::L0, "不能误伤同前缀的命令");
    }
}




