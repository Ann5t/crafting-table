const $ = (s) => document.querySelector(s);
const thread = $('#thread');
const nodesEl = $('#nodes');
const inspEl = $('#insp');
const pillsEl = $('#pills');
const input = $('#input');

/* ---------------- 令牌 ---------------- */
const TOKEN = (() => {
  const u = new URL(location.href);
  const t = u.searchParams.get('token');
  if (t) {
    localStorage.setItem('nexus.token', t);
    u.searchParams.delete('token');
    history.replaceState(null, '', u.pathname + u.hash);
    return t;
  }
  return localStorage.getItem('nexus.token') || '';
})();
const AUTH = TOKEN ? { Authorization: 'Bearer ' + TOKEN } : {};
async function api(path, opts = {}) {
  const headers = Object.assign({}, AUTH, opts.headers || {});
  const r = await fetch(path, Object.assign({}, opts, { headers }));
  if (r.status === 401) throw new Error('需要访问令牌：请用服务启动时打印的 ?token=… 链接打开');
  return r;
}

const jobs = new Map();     // id -> { data, el, out, badge, dur, rendered }
let nodes = [];
let shownThread = 0;        // 已渲染的 thread 条数
let lastInspect = null;

function esc(s) {
  return String(s).replace(/[&<>]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));
}
function scrollDown() { thread.scrollTop = thread.scrollHeight; }
function hhmmss(ts) {
  const d = ts ? new Date(ts * 1000) : new Date();
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map(n => String(n).padStart(2, '0')).join(':');
}

/* ---------------- 空状态 ---------------- */
function emptyState() {
  if ($('#empty') || jobs.size) return;
  const d = document.createElement('div');
  d.className = 'empty';
  d.id = 'empty';
  d.innerHTML = `<h2>还没有对话</h2><p>协议、调度、执行都是真的，模型是下一步</p><div class="chips"></div>`;
  const chips = d.querySelector('.chips');
  ['看看有哪些设备', '在 windows 上跑 echo hello', '在 jetson 上编译', '断网 8 秒'].forEach(t => {
    const c = document.createElement('button');
    c.className = 'chip';
    c.textContent = t;
    c.onclick = () => send(t);
    chips.appendChild(c);
  });
  thread.appendChild(d);
}

/* ---------------- 消息 ---------------- */
function addMsg(role, text, ts) {
  const e = $('#empty');
  if (e) e.remove();
  const d = document.createElement('div');
  d.className = `msg ${role}`;
  d.innerHTML = `<div class="msg-role">${role === 'user' ? '你' : 'nexus'} · ${hhmmss(ts)}</div>
                 <div class="msg-body">${esc(text)}</div>`;
  thread.appendChild(d);
  scrollDown();
}

/* ---------------- 任务卡 ---------------- */
function upsertJob(job) {
  let rec = jobs.get(job.id);
  if (!rec) {
    const d = document.createElement('div');
    d.className = 'job';
    d.innerHTML = `
      <div class="job-h">
        <span class="jid">${esc(job.id)}</span>
        <span class="nname">${esc(job.node || '—')}</span>
        <span class="expr">${esc(job.expr)}</span>
        <span class="right"><span class="dur"></span><span class="badge queue">queued</span></span>
      </div>
      <pre class="job-out"><span class="cmd">${esc(job.cmd)}</span>
</pre>`;
    d.onclick = () => inspect(jobs.get(job.id).data);
    thread.appendChild(d);
    const e = $('#empty');
    if (e) e.remove();
    rec = {
      data: job, el: d, out: d.querySelector('.job-out'), badge: d.querySelector('.badge'),
      dur: d.querySelector('.dur'), rendered: 0,
    };
    jobs.set(job.id, rec);
  }
  rec.data = { ...rec.data, ...job };

  const map = {
    running: ['run', 'running'], ok: ['ok', 'ok'],
    failed: ['fail', 'failed'], queued: ['queue', 'queued'],
  };
  const [cls, label] = map[job.status] || ['', job.status];
  rec.badge.className = 'badge ' + cls;
  rec.badge.textContent = label;
  if (job.duration != null) rec.dur.textContent = job.duration + 's';

  const lines = job.lines || [];
  for (let i = rec.rendered; i < lines.length; i++) {
    const span = document.createElement('span');
    span.textContent = lines[i] + '\n';
    rec.out.appendChild(span);
  }
  if (lines.length !== rec.rendered) {
    rec.rendered = lines.length;
    rec.out.scrollTop = rec.out.scrollHeight;
  }
  const arts = job.artifacts || [];
  if (arts.length && !rec.shotDone) {
    arts.filter(a => /\.(png|jpe?g|webp)$/i.test(a)).forEach(a => {
      const img = document.createElement('img');
      img.className = 'shot';
      img.src = a;
      img.loading = 'lazy';
      rec.el.appendChild(img);
    });
    rec.shotDone = true;
  }
  return rec;
}

/* ---------------- 右栏 ---------------- */
function inspect(job) {
  if (!job) return;
  lastInspect = job.id;
  const st = job.status === 'ok' ? 'good' : (job.status === 'failed' ? 'bad' : '');
  inspEl.className = '';
  const lines = (job.lines || []).length;
  inspEl.innerHTML = `
    <div class="kv"><span class="k">任务</span><span class="v">${esc(job.id)}</span></div>
    <div class="kv"><span class="k">状态</span><span class="v ${st}">${esc(job.status)}</span></div>
    <div class="kv"><span class="k">节点</span><span class="v">${esc(job.node || '—')}</span></div>
    <div class="kv"><span class="k">能力条件</span><span class="v">${esc(job.expr)}</span></div>
    <div class="kv"><span class="k">候选</span><span class="v">${(job.candidates || []).join(', ') || '—'}</span></div>
    <div class="kv"><span class="k">耗时</span><span class="v">${job.duration != null ? job.duration + 's' : '—'}</span></div>
    ${job.error ? `<div class="kv"><span class="k">错误</span><span class="v bad">${esc(job.error)}</span></div>` : ''}
    <div class="sub-h">调度过程</div>
    <ul class="tl">
      <li class="ok">能力匹配 ${esc(job.expr)}</li>
      <li class="ok">选中 ${esc(job.node || '无')}</li>
      <li class="ok">回传事件 ${lines} 条</li>
      <li class="${job.status === 'ok' ? 'ok' : ''}">${esc(job.status)}</li>
    </ul>`;
}

/* ---------------- 设备 ---------------- */
function renderNodes(list) {
  $('#n-count').textContent = list.length;
  nodesEl.innerHTML = '';
  list.forEach(n => {
    const ok = n.status === 'online';
    const li = document.createElement('li');
    li.className = 'node';
    li.innerHTML = `
      <span class="dot ${ok ? 'ok' : 'off'}"></span>
      <div class="node-main">
        <div class="name">${esc(n.id)}</div>
        <div class="meta">${esc(n.os)} · ${esc(n.arch)} · ${(n.tags || []).join(', ')}</div>
      </div>
      <span class="load">${ok ? Number(n.load).toFixed(2) : 'off'}</span>`;
    nodesEl.appendChild(li);
  });
  const online = list.filter(n => n.status === 'online').length;
  pillsEl.innerHTML = `<span class="pill"><span class="dot ok"></span>hub</span>
                       <span class="pill">${online}/${list.length} 节点</span>`;
}

/* ---------------- 轮询 ---------------- */
async function tick() {
  try {
    const s = await (await api('/api/state')).json();
    if (JSON.stringify(s.nodes) !== JSON.stringify(nodes)) {
      nodes = s.nodes;
      renderNodes(nodes);
    }
    const byId = new Map(s.jobs.map(j => [j.id, j]));
    for (let i = shownThread; i < s.thread.length; i++) {
      const it = s.thread[i];
      if (it.kind === 'msg') addMsg(it.role, it.text, it.ts);
      else if (it.kind === 'job' && byId.has(it.id)) upsertJob(byId.get(it.id));
    }
    shownThread = s.thread.length;
    s.jobs.forEach(j => { if (jobs.has(j.id)) upsertJob(j); });
    if (!s.thread.length) emptyState();
    const latest = s.jobs[s.jobs.length - 1];
    if (latest && lastInspect !== latest.id && latest.status === 'ok') inspect(latest);
  } catch (e) { /* 服务没起来 */ }
}

/* ---------------- 发送 ---------------- */
async function send(text) {
  text = (text || '').trim();
  if (!text) return;
  input.value = '';
  const e = $('#empty');
  if (e) e.remove();
  try {
    await api('/api/message', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text }),
    });
    await tick();
    scrollDown();
  } catch (err) {
    addMsg('bot', '连不上 hub：' + err);
  }
}

/* ---------------- 启动 ---------------- */
input.addEventListener('keydown', (ev) => {
  if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); send(input.value); }
});

(async function boot() {
  await tick();
  emptyState();
  if (location.hash === '#demo') {
    const seq = ['看看有哪些设备', '在 jetson 上编译', '在 windows 上跑 echo hello-from-windows'];
    for (let i = 0; i < seq.length; i++) {
      await new Promise(r => setTimeout(r, 900));
      await send(seq[i]);
    }
  }
  setInterval(tick, 600);
})();


