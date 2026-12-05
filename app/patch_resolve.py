# -*- coding: utf-8 -*-
"""让 hub 支持按节点 id 直接派发（node:<id>），并把 resolve 改成优先认节点名。"""

import re

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

old_resolve = '''fn resolve(t: &str) -> String {
    let l = t.to_lowercase();
    if l.contains("wsl") {
        "tag:wsl".to_string()
    } else if l.contains("树莓") || l.contains("rpi") || l.contains("pi ") {
        "tag:rpi".to_string()
    } else if l.contains("手机") || l.contains("android") {
        "os=android".to_string()
    } else {
        format!("os={}", std::env::consts::OS)
    }
}'''

new_resolve = '''fn resolve(app: &Arc<App>, t: &str) -> String {
    let l = t.to_lowercase();
    // 先看有没有直接点名某台机器（id 或显示名），优先级最高
    {
        let s = app.hub.lock().expect("hub");
        for n in s.nodes.values() {
            let id = n.id.to_lowercase();
            let name = n.name.to_lowercase();
            if (!id.is_empty() && l.contains(&id)) || (!name.is_empty() && name != id && l.contains(&name)) {
                return format!("node:{}", n.id);
            }
        }
    }
    if l.contains("wsl") {
        "tag:wsl".to_string()
    } else if l.contains("树莓") || l.contains("rpi") {
        "tag:rpi".to_string()
    } else if l.contains("手机") || l.contains("android") {
        "os=android".to_string()
    } else {
        format!("os={}", std::env::consts::OS)
    }
}'''

assert old_resolve in src, "resolve 没匹配"
src = src.replace(old_resolve, new_resolve)

# 所有调用点补上 app
src = re.sub(r"resolve\(t\)", "resolve(app, t)", src)
src = re.sub(r"resolve\(text\)", "resolve(app, text)", src)
src = re.sub(r"resolve\(&tail\)", "resolve(app, &tail)", src)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
