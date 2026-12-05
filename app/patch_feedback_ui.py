# -*- coding: utf-8 -*-
"""提醒列表加「有用 / 别推了」两个按钮（G-05）。"""

path = r"web\app.js"
src = open(path, encoding="utf-8").read()

old = """      li.innerHTML = `<span class="n-title">${esc(n.title)}<span class="n-time">${hhmmss(n.ts)}</span></span>
                      <span class="n-body">${esc(n.body)}</span>`;
      ul.appendChild(li);"""

new = """      li.innerHTML = `<span class="n-title">${esc(n.title)}<span class="n-time">${hhmmss(n.ts)}</span></span>
                      <span class="n-body">${esc(n.body)}</span>
                      <span class="n-act"><button class="fb" data-v="useful">有用</button><button class="fb" data-v="mute">别推了</button></span>`;
      li.querySelectorAll('.fb').forEach((b) => {
        b.onclick = async (ev) => {
          ev.stopPropagation();
          await jsend('/api/notices/feedback', { title: n.title, verdict: b.dataset.v });
          noticesLoad();
        };
      });
      ul.appendChild(li);"""

assert old in src, "提醒渲染没匹配"
src = src.replace(old, new)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
