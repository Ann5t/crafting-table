# -*- coding: utf-8 -*-
"""Hub 重启后，节点补报的结果要把任务状态改回来，并留下说明。"""

path = r"crates\nexus-hub\src\lib.rs"
src = open(path, encoding="utf-8").read()

# 1) Job 加 lost 标记
old = """    /// 派发时带的环境变量，重试时沿用
    pub env: Map<String, Value>,"""
new = """    /// 派发时带的环境变量，重试时沿用
    pub env: Map<String, Value>,
    /// 重启时被标成失败的（节点还可能补报）
    pub lost: bool,"""
assert old in src
src = src.replace(old, new, 1)

# 2) 三处初始化补 false
src = src.replace("            env: Map::new(),\n", "            env: Map::new(),\n            lost: false,\n")
src = src.replace("                env: Map::new(),\n", "                env: Map::new(),\n                lost: false,\n")
src = src.replace("                    env: Map::new(),\n", "                    env: Map::new(),\n                    lost: false,\n")

# 3) 恢复时按 reconcile 结果打标记
old = """            // 重启后没人还在跑：running → failed，pending → cancelled
            let status = reconcile_restored(&rec.status).to_string();"""
new = """            // 重启后没人还在跑：running → failed，pending → cancelled
            let status = reconcile_restored(&rec.status).to_string();
            let lost = status != rec.status && status == "failed";"""
assert old in src
src = src.replace(old, new, 1)

old = """                    status,
                    lines,"""
new = """                    status,
                    lost,
                    lines,"""
assert old in src
src = src.replace(old, new, 1)

# 4) 补报时改回状态并说明
old = """                j.duration = Some((dur * 100.0).round() / 100.0);
                j.status = if ok { "ok" } else { "failed" }.to_string();"""
new = """                j.duration = Some((dur * 100.0).round() / 100.0);
                let was_lost = j.lost;
                j.lost = false;
                j.status = if ok { "ok" } else { "failed" }.to_string();
                if was_lost {
                    j.lines.push(
                        "（节点重启后补报了结果，状态已按实际结果更新）".to_string(),
                    );
                }"""
assert old in src
src = src.replace(old, new, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
