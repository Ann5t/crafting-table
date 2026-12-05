# -*- coding: utf-8 -*-
"""给 bot 消息加逐字显示（A-03）。"""

path = r"web\app.js"
src = open(path, encoding="utf-8").read()

old = """function addMsg(role, text, ts, attachment) {
  const e = $('#empty');
  if (e) e.remove();
  const d = document.createElement('div');
  d.className = `msg ${role}`;
  const img = attachment ? `<img class="msg-img" src="${esc(attachment)}" alt="附件">` : '';
  d.innerHTML = `<div class="msg-role">${role === 'user' ? '你' : 'nexus'} · ${hhmmss(ts)}</div>
                 <div class="msg-body">${esc(text)}${img}</div>`;
  thread.appendChild(d);
  scrollDown();
}"""

new = """/* 逐字显示：只在"刚到的"消息上做，历史回放不重播 */
function typewriter(el, text) {
  let i = 0;
  const step = () => {
    i += 2;
    el.textContent = text.slice(0, i);
    scrollDown();
    if (i < text.length) setTimeout(step, 16);
  };
  step();
}

function addMsg(role, text, ts, attachment, animate) {
  const e = $('#empty');
  if (e) e.remove();
  const d = document.createElement('div');
  d.className = `msg ${role}`;
  const img = attachment ? `<img class="msg-img" src="${esc(attachment)}" alt="附件">` : '';
  d.innerHTML = `<div class="msg-role">${role === 'user' ? '你' : 'nexus'} · ${hhmmss(ts)}</div>
                 <div class="msg-body">${esc(text)}${img}</div>`;
  thread.appendChild(d);
  const body = d.querySelector('.msg-body');
  if (animate && role === 'bot' && !attachment && text) {
    body.textContent = '';
    typewriter(body, text);
  }
  scrollDown();
}"""

assert old in src, "addMsg 没有匹配"
src = src.replace(old, new)

old2 = "      if (it.kind === 'msg') addMsg(it.role, it.text, it.ts, it.attachment);"
new2 = ("      if (it.kind === 'msg') {\n"
        "        const fresh = (Date.now() / 1000 - (it.ts || 0)) < 3;\n"
        "        addMsg(it.role, it.text, it.ts, it.attachment, fresh);\n"
        "      }")
assert old2 in src, "tick 调用没有匹配"
src = src.replace(old2, new2)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
