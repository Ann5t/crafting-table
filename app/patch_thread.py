# -*- coding: utf-8 -*-
"""给会话线程加单调递增的 seq：前端按下标增量渲染，裁剪后会错位。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) 线程推进统一走 push_thread
old = """    {
        let mut thread = app.thread.lock().expect("thread");
        thread.push(bot_item.clone());
        if let Some(ji) = &job_item {
            thread.push(ji.clone());
        }
        if thread.len() > 120 {
            let cut = thread.len() - 120;
            thread.drain(0..cut);
        }
    }"""
new = """    app.push_thread(bot_item.clone());
    if let Some(ji) = &job_item {
        app.push_thread(ji.clone());
    }"""
assert old in src, "线程追加块没匹配"
src = src.replace(old, new)

old2 = """    app.thread.lock().expect("thread").push(user_item.clone());"""
new2 = """    app.push_thread(user_item.clone());"""
assert old2 in src, "user_item 追加没匹配"
src = src.replace(old2, new2)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
