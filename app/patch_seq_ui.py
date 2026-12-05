# -*- coding: utf-8 -*-
"""前端按 seq 增量渲染，避免线程裁剪后下标错位。"""

path = r"web\app.js"
src = open(path, encoding="utf-8").read()

old = """    let grew = false;
    for (let i = shownThread; i < s.thread.length; i++) {
      grew = true;
      const it = s.thread[i];
      if (it.kind === 'msg') {
        const fresh = (Date.now() / 1000 - (it.ts || 0)) < 3;
        addMsg(it.role, it.text, it.ts, it.attachment, fresh);
      }
      else if (it.kind === 'job' && byId.has(it.id)) upsertJob(byId.get(it.id));
    }
    shownThread = s.thread.length;"""

new = """    // 按下标增量渲染会在服务端裁剪线程后错位（满了丢头部），所以按 seq 走。
    let grew = false;
    for (const it of s.thread) {
      const seq = it.seq || 0;
      if (seq && seq <= shownThread) continue;
      grew = true;
      if (it.kind === 'msg') {
        const fresh = (Date.now() / 1000 - (it.ts || 0)) < 3;
        addMsg(it.role, it.text, it.ts, it.attachment, fresh);
      }
      else if (it.kind === 'job' && byId.has(it.id)) upsertJob(byId.get(it.id));
      if (seq) shownThread = seq;
    }"""

assert old in src, "tick 线程循环没匹配"
src = src.replace(old, new)

# shownThread 语义从"条数"改成"最后一条的 seq"
old2 = "let shownThread = 0;"
new2 = "let shownThread = 0; // 最后一条已渲染消息的 seq"
if old2 in src:
    src = src.replace(old2, new2)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
