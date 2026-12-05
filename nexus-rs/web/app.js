/* 前端报错回传：手机上看不到 console，就把错误送回 hub 日志 */
window.addEventListener('error', (ev) => {
  try {
    fetch('/api/clientlog', {
      method: 'POST',
      headers: Object.assign({ 'Content-Type': 'application/json' }, AUTH),
      body: JSON.stringify({ msg: String(ev.message || ev.error), where_: `${ev.filename}:${ev.lineno}` }),
    });
  } catch (e) { /* 上报失败就算了 */ }
});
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
  if (r.status === 401) throw new Error('需要访问令牌：请用启动时打印的 ?token=… 链接打开');
  return r;
}
async function jget(path) {
  const r = await api(path);
  return r.json();
}
async function jsend(path, body) {
  const r = await api(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body || {}),
  });
  return r.json();
}

/* ---------------- 状态 ---------------- */
const jobs = new Map();
let nodes = [];
let shownThread = 0; // 最后一条已渲染消息的 seq
let lastInspect = null;
let currentTab = 'job';
let memCurrent = null;
let myPending = 0; // 这个界面刚发出去、还没在列表里出现的消息数
let stopped = false;

function esc(s) {
  return String(s).replace(/[&<>]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));
}
/* 只有本来就在底部附近才自动跟；否则用户往上翻看历史时会被不断拽回去 */
function nearBottom() {
  return thread.scrollHeight - thread.scrollTop - thread.clientHeight < 80;
}

function scrollDown(force) {
  if (!force && !nearBottom()) return;
  // 平滑滚动在连续更新时会互相打断，这里直接跳到底
  const prev = thread.style.scrollBehavior;
  thread.style.scrollBehavior = 'auto';
  thread.scrollTop = thread.scrollHeight;
  requestAnimationFrame(() => { thread.scrollTop = thread.scrollHeight; thread.style.scrollBehavior = prev || ''; });
}
function hhmmss(ts) {
  const d = ts ? new Date(ts * 1000) : new Date();
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map(n => String(n).padStart(2, '0')).join(':');
}

/* ---------------- 标签页 ---------------- */
function switchTab(name) {
  currentTab = name;
  document.querySelectorAll('.tab').forEach(t => t.classList.toggle('active', t.dataset.tab === name));
  document.querySelectorAll('.pane').forEach(p => p.classList.toggle('hidden', p.id !== 'pane-' + name));
  if (name === 'device') renderDevices(nodes);
  if (name === 'memory') memList();
  if (name === 'brief') { briefLoad(); trendLoad(); }
  if (name === 'notice') { noticesLoad(); noticesRead(); auditLoad(); }
}
$('#tabs').addEventListener('click', (e) => {
  const b = e.target.closest('.tab');
  if (b) switchTab(b.dataset.tab);
});

/* ---------------- 对话 ---------------- */
function emptyState() {
  if ($('#empty') || jobs.size) return;
  const d = document.createElement('div');
  d.className = 'empty';
  d.id = 'empty';
  d.innerHTML = `<h2>还没有对话</h2><p>协议、执行、记忆、值班都是真的</p><div class="chips"></div>`;
  const chips = d.querySelector('.chips');
  ['设备', '适配器', '跑 echo hello-from-nexus', '在树莓派上跑 uname -m', '记住：用中文回答', '简报'].forEach(t => {
    const c = document.createElement('button');
    c.className = 'chip';
    c.textContent = t;
    c.onclick = () => send(t);
    chips.appendChild(c);
  });
  thread.appendChild(d);
}

/* 逐字显示：只在"刚到的"消息上做，历史回放不重播 */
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

function addMsg(role, text, ts, attachment, animate, force) {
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
  scrollDown(!!force);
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
        <span class="risk ${esc(job.risk || 'L0')}">${esc(job.risk || 'L0')}</span>
        <span class="right"><span class="dur"></span><span class="badge queue">queued</span><button class="confirm" hidden>确认</button><button class="deny" hidden>拒绝</button><button class="cancel" hidden>取消</button></span>
      </div>
      <pre class="job-out"><span class="cmd">${esc(job.cmd)}</span>
</pre>`;
    d.onclick = () => inspect(jobs.get(job.id).data, true);
    const btnCancel = d.querySelector('.cancel');
    const btnYes = d.querySelector('.confirm');
    const btnNo = d.querySelector('.deny');
    btnCancel.onclick = async (ev) => {
      ev.stopPropagation();
      btnCancel.disabled = true;
      await jsend('/api/cancel', { id: job.id });
      tick();
    };
    btnYes.onclick = async (ev) => {
      ev.stopPropagation();
      await jsend('/api/confirm', { id: job.id, approve: true });
      tick();
    };
    btnNo.onclick = async (ev) => {
      ev.stopPropagation();
      await jsend('/api/confirm', { id: job.id, approve: false });
      tick();
    };
    const e = $('#empty');
    if (e) e.remove();
    thread.appendChild(d);
    rec = {
      data: job, el: d, out: d.querySelector('.job-out'), badge: d.querySelector('.badge'),
      dur: d.querySelector('.dur'), cancel: btnCancel, confirmBtn: btnYes, denyBtn: btnNo, rendered: 0,
    };
    jobs.set(job.id, rec);
  }
  rec.data = { ...rec.data, ...job };

  const map = { running: ['run', 'running'], ok: ['ok', 'ok'], failed: ['fail', 'failed'], queued: ['queue', 'queued'], pending: ['run', '待确认'], cancelled: ['', 'cancelled'] };
  const [cls, label] = map[job.status] || ['', job.status];
  rec.badge.className = 'badge ' + cls;
  rec.badge.textContent = label;
  rec.cancel.hidden = job.status !== 'running';
  rec.confirmBtn.hidden = job.status !== 'pending';
  rec.denyBtn.hidden = job.status !== 'pending';
  if (job.duration != null) rec.dur.textContent = job.duration + 's';
  if (job.risk) {
    const riskEl = rec.el.querySelector('.risk');
    riskEl.className = 'risk ' + job.risk;
    riskEl.textContent = job.risk;
  }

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
  return rec;
}

/* ---------------- 任务详情 ---------------- */
function inspect(job, force) {
  if (!job) return;
  lastInspect = job.id;
  if (force) switchTab('job');
  const st = job.status === 'ok' ? 'good' : (job.status === 'failed' ? 'bad' : '');
  inspEl.className = '';
  inspEl.innerHTML = `
    <div class="kv"><span class="k">任务</span><span class="v">${esc(job.id)}</span></div>
    <div class="kv"><span class="k">状态</span><span class="v ${st}">${esc(job.status)}</span></div>
    <div class="kv"><span class="k">风险</span><span class="v"><span class="risk ${esc(job.risk || 'L0')}">${esc(job.risk || 'L0')}</span></span></div>
    <div class="kv"><span class="k">节点</span><span class="v">${esc(job.node || '—')}</span></div>
    <div class="kv"><span class="k">能力条件</span><span class="v">${esc(job.expr)}</span></div>
    <div class="kv"><span class="k">耗时</span><span class="v">${job.duration != null ? job.duration + 's' : '—'}</span></div>
    ${(job.artifacts || []).length ? `<div class="kv"><span class="k">产物</span><span class="v">${job.artifacts.map(esc).join('<br>')}</span></div><div class="kv"><span class="k">取回</span><span class="v">在「文件」标签用 file.pull 拉这个路径</span></div>` : ''}
    ${Object.keys(job.outputs || {}).length ? `<div class="sub-h">解析结果</div>${Object.entries(job.outputs).map(([k, v]) => `<div class="kv"><span class="k">${esc(k)}</span><span class="v good">${esc(v)}</span></div>`).join('')}` : ''}
    <div class="sub-h">调度过程</div>
    <ul class="tl">
      <li class="ok">能力匹配 ${esc(job.expr)}</li>
      <li class="ok">选中 ${esc(job.node || '无')}</li>
      <li class="ok">回传事件 ${(job.lines || []).length} 条</li>
      <li class="${job.status === 'ok' ? 'ok' : ''}">${esc(job.status)}</li>
    </ul>
    <div class="kv"><span class="k">复现</span><span class="v"><button class="btn" id="export-script">下载脚本</button></span></div>`;
  const exp = $('#export-script');
  if (exp) {
    exp.onclick = async (ev) => {
      ev.stopPropagation();
      const r = await api(`/api/jobs/${encodeURIComponent(job.id)}/script`);
      const text = await r.text();
      const ext = text.startsWith('#!') ? 'sh' : 'ps1';
      const blob = new Blob([text], { type: 'text/plain;charset=utf-8' });
      const a = document.createElement('a');
      a.href = URL.createObjectURL(blob);
      a.download = `${job.id}.${ext}`;
      a.click();
      URL.revokeObjectURL(a.href);
    };
  }
}

/* ---------------- 设备 ---------------- */
function fmtUptime(sec) {
  sec = Math.max(0, Math.floor(sec || 0));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (h > 0) return h + 'h' + String(m).padStart(2, '0') + 'm';
  if (m > 0) return m + 'm';
  return sec + 's';
}

function renderNodes(list, uptime) {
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
  pillsEl.innerHTML = `<span class="pill"><span class="dot ok"></span>hub ${esc(fmtUptime(uptime))}</span>
                       <span class="pill">${online}/${list.length} 节点</span>`;
}

/* ---------------- 轮询 ---------------- */
async function tick() {
  try {
    const s = await jget('/api/state');
    if (JSON.stringify(s.nodes) !== JSON.stringify(nodes)) {
      nodes = s.nodes;
      renderNodes(nodes, s.uptime);
      renderDevices(nodes);
    }
    const byId = new Map(s.jobs.map(j => [j.id, j]));
    // 按下标增量渲染会在服务端裁剪线程后错位（满了丢头部），所以按 seq 走。
    let grew = false;
    for (const it of s.thread) {
      const seq = it.seq || 0;
      if (seq && seq <= shownThread) continue;
      grew = true;
      if (it.kind === 'msg') {
        const fresh = (Date.now() / 1000 - (it.ts || 0)) < 3;
        const mine = myPending > 0 && it.role === 'user';
        if (mine) myPending -= 1;
        addMsg(it.role, it.text, it.ts, it.attachment, fresh, mine);
      }
      else if (it.kind === 'job' && byId.has(it.id)) upsertJob(byId.get(it.id));
      if (seq) shownThread = seq;
    }
    s.jobs.forEach(j => { if (jobs.has(j.id)) upsertJob(j); });
    if (grew) scrollDown();
    if (!s.thread.length) emptyState();

    const verEl = $('#ver');
    if (verEl && s.version) verEl.textContent = 'v' + s.version;
    stopped = !!s.stopped;
    const banner = $('#banner');
    banner.hidden = !stopped;
    const stopBtn = $('#stop');
    stopBtn.textContent = stopped ? '恢复' : '急停';
    stopBtn.classList.toggle('resume', stopped);

    const unread = s.unread || 0;
    const badge = $('#unread');
    badge.textContent = unread;
    badge.classList.toggle('on', unread > 0);

    const latest = s.jobs[s.jobs.length - 1];
    if (latest && lastInspect !== latest.id && latest.status === 'ok') inspect(latest);
  } catch (e) { console.error('[tick]', e); }
}

/* ---------------- 记忆 ---------------- */
async function memList() {
  try {
    const r = await jget('/api/memory');
    const ul = $('#mem-list');
    ul.innerHTML = '';
    (r.items || []).forEach(m => {
      const li = document.createElement('li');
      li.className = m.name === memCurrent ? 'active' : '';
      const scopeTag = m.scope && m.scope !== 'global' ? ` <span class="sz">${esc(m.scope)}</span>` : '';
      li.innerHTML = `<span>${esc(m.title)}${scopeTag}</span><span class="sz">${m.bytes}B</span>`;
      li.onclick = () => memOpen(m.name);
      li.dataset.name = m.name;
      ul.appendChild(li);
    });
    if (!r.items || !r.items.length) {
      ul.innerHTML = '<li style="cursor:default;color:#3E454E">还没有记忆</li>';
    }
  } catch (e) { console.error(e); }
}

async function memOpen(name) {
  try {
    const r = await jget('/api/memory/' + encodeURIComponent(name));
    if (!r.ok) throw new Error(r.error);
    memCurrent = name;
    $('#mem-title').value = r.meta.title;
    $('#mem-scope').value = r.meta.scope || 'global';
    $('#mem-body').value = r.body;
    $('#mem-status').textContent = name;
    document.querySelectorAll('#mem-list li').forEach(li => li.classList.toggle('active', li.dataset.name === name));
  } catch (e) { $('#mem-status').textContent = String(e); }
}

function memNew() {
  memCurrent = null;
  $('#mem-title').value = '';
  $('#mem-scope').value = 'global';
  $('#mem-body').value = '';
  $('#mem-status').textContent = '新建';
  document.querySelectorAll('#mem-list li').forEach(li => li.classList.remove('active'));
}

async function memSave() {
  const title = $('#mem-title').value.trim() || '未命名';
  const body = $('#mem-body').value;
  const name = memCurrent || ('m-' + Date.now().toString(36));
  const r = await api('/api/memory/' + encodeURIComponent(name), {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ title, scope: ($('#mem-scope').value || 'global').trim(), body }),
  });
  const j = await r.json();
  $('#mem-status').textContent = j.ok ? '已保存' : ('失败：' + j.error);
  memCurrent = name;
  memList();
}

async function memDelete() {
  if (!memCurrent) return;
  await api('/api/memory/' + encodeURIComponent(memCurrent), { method: 'DELETE' });
  memCurrent = null;
  memNew();
  memList();
}

$('#mem-new').onclick = memNew;
$('#mem-save').onclick = memSave;
$('#mem-del').onclick = memDelete;

/* ---------------- 简报 ---------------- */
async function trendLoad() {
  try {
    const t = await jget('/api/trend?hours=12');
    $('#trend').textContent = t.text || '';
  } catch (e) { console.error(e); }
}

async function briefLoad() {
  try {
    const b = await jget('/api/brief');
    const box = $('#brief-body');
    box.className = 'brief-card';
    box.innerHTML = `<h4>${esc(b.title)} · 过去 24 小时</h4>
      <ul>${(b.lines || []).map(l => `<li>${esc(l)}</li>`).join('')}</ul>`;
  } catch (e) {
    $('#brief-body').textContent = String(e);
  }
}
$('#brief-refresh').onclick = () => { briefLoad(); trendLoad(); };
$('#brief-sched').onclick = () => send('定时简报 0 8 * * *');

async function toggleStop() {
  const path = stopped ? '/api/resume' : '/api/stop';
  await jsend(path, {});
  await tick();
}
$('#stop').onclick = toggleStop;

/* 窄屏抽屉：设备列表和标签页靠它出来 */
function openPane(name) {
  switchTab(name);
  const insp = $('#inspector');
  if (insp) insp.classList.add('open');
  closeDrawer();
}

function closePane() {
  const insp = $('#inspector');
  if (insp) insp.classList.remove('open');
}

function closeDrawer() {
  const rail = document.querySelector('.rail');
  if (rail) rail.classList.remove('open');
  const scrim = $('#scrim');
  if (scrim) scrim.hidden = true;
}
$('#drawer').onclick = () => {
  const rail = document.querySelector('.rail');
  if (!rail) return;
  const open = !rail.classList.contains('open');
  rail.classList.toggle('open', open);
  $('#scrim').hidden = !open;
};
$('#scrim').onclick = closeDrawer;
$('#banner').onclick = toggleStop;

/* 键盘：Esc 收起浮层，Ctrl/Cmd+K 直接跳到输入框 */
document.addEventListener('keydown', (ev) => {
  if (ev.key === 'Escape') {
    closePane();
    closeDrawer();
    return;
  }
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'k') {
    ev.preventDefault();
    const box = $('#text');
    if (box) box.focus();
  }
});

/* 抽屉里的面板入口：点一下把右栏拉成全屏（窄屏才这么做） */
document.querySelectorAll('.pane-btn').forEach((b) => {
  b.onclick = () => openPane(b.dataset.tab);
});

/* ---------------- 提醒 ---------------- */
async function noticesLoad() {
  try {
    const r = await jget('/api/notices');
    const ul = $('#notice-list');
    ul.innerHTML = '';
    (r.items || []).slice().reverse().forEach(n => {
      const li = document.createElement('li');
      li.className = 'notice' + (n.read ? '' : ' unread');
      li.innerHTML = `<span class="n-title">${esc(n.title)}<span class="n-time">${hhmmss(n.ts)}</span></span>
                      <span class="n-body">${esc(n.body)}</span>
                      <span class="n-act"><button class="fb" data-v="useful">有用</button><button class="fb" data-v="mute">别推了</button></span>`;
      li.querySelectorAll('.fb').forEach((b) => {
        b.onclick = async (ev) => {
          ev.stopPropagation();
          await jsend('/api/notices/feedback', { title: n.title, verdict: b.dataset.v });
          noticesLoad();
        };
      });
      ul.appendChild(li);
    });
    if (!r.items || !r.items.length) ul.innerHTML = '<li style="color:#3E454E">没有提醒</li>';
  } catch (e) { console.error(e); }
}

async function auditLoad() {
  try {
    const r = await jget('/api/audit?limit=20');
    const ul = $('#audit-list');
    ul.innerHTML = '';
    (r.items || []).slice().reverse().forEach(a => {
      const li = document.createElement('li');
      li.innerHTML = `<span class="a-act">${esc(a.action)}</span>
                      <span class="a-tgt">${esc(a.target)}</span>
                      <span class="${a.ok ? 'a-ok' : 'a-bad'}">${a.ok ? '✓' : '✗'}</span>`;
      ul.appendChild(li);
    });
    if (!r.items || !r.items.length) ul.innerHTML = '<li>还没有操作记录</li>';
  } catch (e) { console.error(e); }
}

async function noticesRead() {
  try { await jsend('/api/notices/read', {}); } catch (e) { /* ignore */ }
}
$('#notice-read').onclick = () => { noticesRead(); tick(); };

/* ---------------- 发送 ---------------- */
async function send(text) {
  text = (text || '').trim();
  if (!text) return;
  input.value = '';
  const e = $('#empty');
  if (e) e.remove();
  try {
    myPending += 1; // 自己发的才强制滚到底
    await jsend('/api/message', { text });
    await tick();
    scrollDown(true);
  } catch (err) {
    addMsg('bot', '连不上 hub：' + err.message);
  }
}

const attachInput = $('#attach-input');
$('#attach').onclick = () => attachInput.click();
attachInput.onchange = async () => {
  const f = attachInput.files[0];
  if (!f) return;
  try {
    const r = await api('/api/upload?name=' + encodeURIComponent(f.name.replace(/\\.[^.]+$/, '')), {
      method: 'POST',
      headers: { 'Content-Type': f.type || 'application/octet-stream' },
      body: f,
    });
    const j = await r.json();
    if (!j.ok) { addMsg('bot', '图片没传上去：' + (j.error || '未知原因')); return; }
    await jsend('/api/message', { text: '', attachment: j.url });
    await tick();
  } catch (e) {
    addMsg('bot', '上传出错：' + e.message);
  } finally {
    attachInput.value = '';
  }
};

input.addEventListener('keydown', (ev) => {
  if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); send(input.value); }
});

(async function boot() {
  await tick();
  emptyState();
  setInterval(tick, 800);
})();



/* ---------------- 文件 ---------------- */
function b64encode(buf) {
  const bytes = new Uint8Array(buf);
  let bin = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}
function b64decode(str) {
  const bin = atob(str);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}
function fileStatus(text) { $('#file-status').textContent = text; }

$('#file-choose').onclick = () => $('#file-input').click();
$('#file-input').onchange = () => {
  const f = $('#file-input').files[0];
  if (f) {
    $('#file-path').value = '/tmp/' + f.name;
    fileStatus(`已选 ${f.name}（${f.size}B），远端路径已填好，点「推送」。`);
  }
};

$('#file-push').onclick = async () => {
  const f = $('#file-input').files[0];
  if (!f) { fileStatus('先点「选择文件」。'); return; }
  const buf = await f.arrayBuffer();
  $('#file-result').textContent = '';
  fileStatus('推送中…');
  try {
    const r = await jsend('/api/files/push', {
      expr: $('#file-expr').value.trim(),
      path: $('#file-path').value.trim(),
      data_b64: b64encode(buf),
    });
    fileStatus(r.ok ? `推送成功：${r.bytes}B → ${$('#file-path').value}` : `失败：${r.error || r.status}`);
  } catch (e) { fileStatus('出错：' + e.message); }
};

$('#file-pull').onclick = async () => {
  $('#file-result').textContent = '';
  fileStatus('拉取中…');
  try {
    const r = await jsend('/api/files/pull', {
      expr: $('#file-expr').value.trim(),
      path: $('#file-path').value.trim(),
    });
    if (!r.ok) { fileStatus(`失败：${r.error || r.status}`); return; }
    const bytes = b64decode(r.data_b64 || '');
    fileStatus(`拉取成功：${r.bytes}B ← ${r.name}`);
    const text = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
    const printable = !/[\u0000-\u0008\u000e-\u001f]/.test(text.slice(0, 400));
    $('#file-result').textContent = printable
      ? text.slice(0, 4000)
      : `（二进制，${r.bytes}B，共 ${bytes.length} 字节，未显示）`;
  } catch (e) { fileStatus('出错：' + e.message); }
};

/* ---------------- 设备管理 ---------------- */
function renderDevices(list) {
  const ul = $('#dev-list');
  const focused = document.activeElement && ul.contains(document.activeElement);
  if (focused) return; // 正在编辑就别重绘
  ul.innerHTML = '';
  list.forEach(n => {
    const ok = n.status === 'online';
    const li = document.createElement('li');
    li.className = 'dev-row' + (n.quarantined ? ' q' : '');
    li.dataset.id = n.id;
    li.innerHTML = `
      <span class="dot ${ok ? 'ok' : 'off'} grid"></span>
      <div class="dev-main">
        <div class="dev-line">
          <input class="dev-name" value="${esc(n.name || n.id)}" spellcheck="false">
          <button class="dev-q">${n.quarantined ? '解除' : '隔离'}</button>
          <button class="dev-k">${n.revoked ? '接入' : '下线'}</button>
        </div>
        <div class="dev-line">
          <input class="dev-tags" value="${esc((n.tags || []).join(','))}" spellcheck="false" placeholder="tags">
        </div>
        <div class="dev-meta">${esc(n.id)} · ${esc(n.os)}/${esc(n.arch)} · ${n.revoked ? '已下线' : (n.quarantined ? '已隔离' : (ok ? '在线' : '离线'))}</div>
      </div>`;
    const nameEl = li.querySelector('.dev-name');
    nameEl.onchange = async () => {
      await jsend(`/api/devices/${encodeURIComponent(n.id)}/rename`, { name: nameEl.value });
      tick();
    };
    const tagsEl = li.querySelector('.dev-tags');
    tagsEl.onchange = async () => {
      const tags = tagsEl.value.split(',').map(s => s.trim()).filter(Boolean);
      await jsend(`/api/devices/${encodeURIComponent(n.id)}/tags`, { tags });
      tick();
    };
    li.querySelector('.dev-q').onclick = async () => {
      await jsend(`/api/devices/${encodeURIComponent(n.id)}/quarantine`, { on: !n.quarantined });
      tick();
    };
    li.querySelector('.dev-k').onclick = async () => {
      await jsend(`/api/devices/${encodeURIComponent(n.id)}/kick`, { on: !n.revoked });
      tick();
    };
    ul.appendChild(li);
  });
}

$('#dev-add').onclick = () => send('添加设备');

$('#search').addEventListener('keydown', (ev) => {
  if (ev.key === 'Enter') {
    const q = ev.target.value.trim();
    if (q) { send('搜 ' + q); ev.target.value = ''; }
  }
});

















