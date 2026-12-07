"use strict";
const el = id => document.getElementById(id);
for (const key of ["key", "chat", "project", "project-tab"]) {
  const previous = "antou-" + key;
  const next = "crafting-table-" + key;
  const value = sessionStorage.getItem(previous);
  if (value !== null) {
    if (sessionStorage.getItem(next) === null) sessionStorage.setItem(next, value);
    sessionStorage.removeItem(previous);
  }
}
const fragment = new URLSearchParams(location.hash.slice(1));
if (fragment.has("key")) {
  sessionStorage.setItem("crafting-table-key", fragment.get("key"));
  history.replaceState(null, "", location.pathname);
}
let token = sessionStorage.getItem("crafting-table-key") || "";
let active = sessionStorage.getItem("crafting-table-chat") || "";
let project = sessionStorage.getItem("crafting-table-project") || "";
let projectTab = sessionStorage.getItem("crafting-table-project-tab") || "chat";
let showTrash = false;
let state, shown = "", previewUrls = [], pending, polling = false;
const names = {deepseek:"DeepSeek", minimax:"MiniMax"};
const states = {queued:"等待执行", running:"执行中", uncertain:"执行端失联，结果待确认", done:"已完成", error:"执行失败"};
const nodeName = id => id === "center" ? "中心" : id;

function jobStatus(job) {
  if (job.status !== "queued") return states[job.status];
  const device = state.devices.find(d => d.id === job.target);
  if (!device || !device.online) return "等待设备上线";
  return device.caps.includes(job.kind === "pdf" ? "pdf" : job.provider) ? states.queued : "等待执行端启用所需能力";
}

function tag(name, text, klass) {
  const node = document.createElement(name);
  if (text !== undefined) node.textContent = text;
  if (klass) node.className = klass;
  return node;
}
function option(value, label) { return new Option(label, value); }
function note(message) { el("status").textContent = message; }
function authenticated(ok) {
  el("workspace").hidden = !ok;
  document.querySelector(".header-actions").hidden = !ok;
  el("login").hidden = ok;
}
async function request(path, body, binary=false) {
  const headers = {Authorization:"Bearer " + token};
  if (body) headers["Content-Type"] = "application/json";
  const response = await fetch(path,{method:body?"POST":"GET",headers,body:body?JSON.stringify(body):undefined});
  if (!response.ok) {
    if (response.status === 401) authenticated(false);
    const failure = await response.json();
    throw new Error(failure.error || "请求未完成。");
  }
  return binary ? response.blob() : response.json();
}
function replaceOptions(select, options) {
  const previous = select.value;
  if ([...select.options].map(o => [o.value,o.text].join("|")).join("\n") === options.map(o => [o.value,o.text].join("|")).join("\n")) return;
  select.replaceChildren(...options);
  if ([...select.options].some(o => o.value === previous)) select.value = previous;
}
function setActive(id) {
  active = id; shown = "";
  projectTab = "chat"; sessionStorage.setItem("crafting-table-project-tab",projectTab);
  sessionStorage.setItem("crafting-table-chat",id);
  el("prompt").value = "";
  el("file").value = "";
  el("target").value = "auto";
  el("provider").value = "";
  el("request-model").value = "";
  pending = null;
  fileState();
  if (state) render();
}
function fileState() {
  const file = el("file").files[0];
  el("selection").textContent = file ? file.name : "";
  el("unselect").hidden = !file;
  el("model-label").hidden = !!file;
  modelChoice();
}
function modelChoice() {
  const provider = el("provider").value;
  el("model-override").hidden = !!el("file").files[0] || !provider;
  el("request-model").placeholder = state?.models[provider] || "填写此连接可用的模型 ID";
}
function artifact(job, filename) { return request("/api/artifacts/" + job.id + "/" + filename, null, true); }
function safeClick(button, action) {
  button.addEventListener("click", () => Promise.resolve().then(action).catch(error => note(error.message)));
}
function materialPath(p) { return "/api/projects/" + p + "/materials"; }
function selectProject(id) {
  project=id; showTrash=false; sessionStorage.setItem("crafting-table-project",id); setActive("");
}
function changeTab(tab) {
  projectTab=tab; sessionStorage.setItem("crafting-table-project-tab",tab); render();
}
function askName(title, current, limit) {
  const d=el("name-dialog"), input=el("item-name");
  el("name-title").textContent=title; input.value=current; input.maxLength=limit; d.returnValue="";
  return new Promise(resolve=>{
    d.addEventListener("close",()=>resolve(d.returnValue==="save"?input.value.trim():""),{once:true});
    d.showModal(); input.focus();
  });
}
el("name-dismiss").onclick=()=>el("name-dialog").close();
safeClick(el("add-project"),async()=>{
  const name=await askName("新建项目","",100); if(!name) return;
  const saved=await request("/api/projects",{id:crypto.randomUUID(),name});
  await refresh(); selectProject(saved.id);
});
el("project").onchange=()=>selectProject(el("project").value);
el("chat-tab").onclick=()=>changeTab("chat");
el("files-tab").onclick=()=>changeTab("files");
el("trash-tab").onclick=()=>{showTrash=!showTrash;render();};
el("ask-manage").onclick=()=>{el("file").value="";fileState();pending=null;changeTab("chat");el("prompt").focus();};
el("manage-materials").onchange=async event=>{
  const field=event.target, dest=project, value=field.checked; field.disabled=true;
  try {await request("/api/projects/"+dest+"/access",{ai_write:value});}
  catch(error){note(error.message);}
  finally {field.disabled=false;await refresh().catch(error=>note(error.message));}
};
el("upload-material").onchange=async event=>{
  const picker=event.target, dest=project, files=Array.from(picker.files);
  picker.disabled=true;
  try {
    for(const file of files) {
      if(file.size>12*1024*1024) throw new Error(file.name+" 超出单文件 12 MiB 限制。");
      await request(materialPath(dest),{action:"upload",id:crypto.randomUUID(),name:file.name,data:await readFile64(file)});
    }
    if(files.length) note("已上传 "+files.length+" 份资料。");
  } catch(error){note(error.message);}
  finally{picker.value="";picker.disabled=false;await refresh().catch(error=>note(error.message));}
};
async function downloadMaterial(p, id, name) {
  const url=URL.createObjectURL(await request(materialPath(p)+"/"+id,null,true));
  const a=tag("a"); a.href=url; a.download=name; a.click();
  setTimeout(()=>URL.revokeObjectURL(url),3000);
}
function renderLibrary() {
  const pane=el("materials-pane"), libraryOpen=Boolean(project)&&projectTab==="files";
  el("project-tabs").hidden=!project; el("chat-pane").hidden=libraryOpen; pane.hidden=!libraryOpen;
  el("files-tab").setAttribute("aria-pressed",String(libraryOpen));
  el("chat-tab").setAttribute("aria-pressed",String(!libraryOpen));
  if(!libraryOpen) return;
  const canManage=Boolean(state.projects.find(p=>p.id===project)?.ai_write);
  if(!el("manage-materials").disabled) el("manage-materials").checked=canManage;
  const recs=state.materials.filter(m=>m.project===project&&m.status===(showTrash?"trash":"active"));
  el("trash-tab").setAttribute("aria-pressed",String(showTrash));
  el("trash-tab").textContent=showTrash?"返回资料":"回收站";
  el("ask-manage").hidden=showTrash||!canManage; el("upload-material").parentElement.hidden=showTrash;
  const list=el("material-list"), key=JSON.stringify([project,showTrash,recs]);
  if(list.dataset.key===key) return;
  list.dataset.key=key; list.replaceChildren();
  if(!recs.length) list.append(tag("p",showTrash?"回收站为空。":"这个项目还没有资料。","muted"));
  for(const m of recs) {
    const row=tag("div",undefined,"material-row"), actions=tag("div",undefined,"controls");
    row.append(tag("strong",m.name),tag("p",(m.text_length?"可查正文":"仅原件")+" · "+Math.max(1,Math.ceil(m.bytes/1024))+" KB · 最近操作 "+m.actor,"metadata"));
    const button=(label,fn)=>{const b=tag("button",label);safeClick(b,fn);actions.append(b);};
    const modify=async(action,name)=>{
      await request(materialPath(m.project),{action,id:m.id,revision:m.revision,name});
      await refresh();
    };
    if(showTrash) {
      button("恢复",()=>modify("restore"));
      button("彻底删除",()=>{if(window.confirm("彻底删除“"+m.name+"”的原件？")) return modify("purge");});
    } else {
      button("下载",()=>downloadMaterial(m.project,m.id,m.name));
      button("重命名",async()=>{const name=await askName("重命名资料",m.name,220);if(name) await modify("rename",name);});
      button("移到回收站",()=>modify("trash"));
    }
    row.append(actions);list.append(row);
  }
}
function resultButtons(job, article) {
  const row = tag("div",undefined,"delivery");
  const zip = tag("button","下载全部 PNG");
  safeClick(zip,async () => {
    const url = URL.createObjectURL(await artifact(job,"pages.zip"));
    const a = tag("a"); a.href = url; a.download = (job.filename || "PDF").replace(/\.pdf$/i,"") + "-PNG.zip";
    a.click(); setTimeout(() => URL.revokeObjectURL(url),3000);
  });
  const page = tag("select"); page.setAttribute("aria-label","选择预览页");
  for (let n=1;n<=job.pages;n++) page.add(option(n,"第 " + n + " 页"));
  const show = tag("button","查看图片");
  const image = tag("img"); image.className = "preview"; image.hidden = true;
  safeClick(show,async () => {
    const url = URL.createObjectURL(await artifact(job,"page-" + String(page.value).padStart(4,"0") + ".png"));
    previewUrls.push(url); image.src = url; image.alt = "第 " + page.value + " 页"; image.hidden = false;
  });
  row.append(zip,page,show); article.append(row,image);
}
function render() {
  replaceOptions(el("project"),[option("","独立对话"),...state.projects.map(p=>option(p.id,p.name))]);
  const space=state.projects.find(p=>p.id===project);
  if(!space) project="";
  el("project").value=project;
  renderLibrary();
  replaceOptions(el("target"),[option("auto","自动选择"),...state.devices.map(d => option(d.id,nodeName(d.id) + (d.online ? "" : "（离线）")))]);
  replaceOptions(el("provider"),[option("","默认 · " + names[state.default]),...Object.entries(names).map(([id,name]) => option(id,name + " API"))]);
  modelChoice();
  const threads = new Map();
  for (const job of [...state.jobs].reverse()) if ((job.project||"")===project&&!threads.has(job.conversation)) threads.set(job.conversation,job.prompt);
  const nav = el("recent");
  const navKey = JSON.stringify([active,[...threads]]);
  if (nav.dataset.key !== navKey) {
    nav.dataset.key = navKey;
    nav.replaceChildren(...[...threads].reverse().map(([id,title]) => {
      const b=tag("button",title); if(id===active) b.setAttribute("aria-current","page"); b.onclick=()=>setActive(id); return b;
    }));
  }
  el("title").textContent = ((projectTab==="files"?space?.name:threads.get(active)) || space?.name || "有什么要做？").slice(0,60);
  const jobs=state.jobs.filter(j=>(j.project||"")===project&&j.conversation===active).reverse();
  const next=JSON.stringify(jobs.map(j=>[j.id,jobStatus(j),j.message,j.result_sha256,j.sources,
    j.sources.map(s=>state.materials.some(m=>m.id===s.id&&m.status==="active"))]));
  if (shown === next) return;
  shown=next;
  for(const url of previewUrls) URL.revokeObjectURL(url);
  previewUrls = [];
  el("timeline").replaceChildren(...jobs.map(job => {
    const article=tag("article");
    let connection = "PDF 工具";
    if (job.provider) {
      const model = job.actual_model || ("请求 " + job.model + (job.status === "done" ? "（服务商未回报实际模型）" : ""));
      connection = names[job.provider] + " API · " + model;
    }
    article.append(tag("h2",job.prompt),tag("p",[jobStatus(job),nodeName(job.target),connection].join(" · "),"metadata"));
    if(job.message) article.append(tag("p",job.message));
    if(job.sources.length) {
      const sources=tag("div",undefined,"delivery"); sources.append(tag("span","查阅资料","metadata"));
      for(const source of job.sources) {
        const live=state.materials.find(m=>m.id===source.id&&m.project===job.project&&m.status==="active");
        const b=tag("button",source.name+(live?"":"（已移除）"));
        b.disabled=!live; if(live) safeClick(b,()=>downloadMaterial(job.project,source.id,source.name)); sources.append(b);
      }
      article.append(sources);
    }
    if(job.provider_request) article.append(tag("p","模型请求 " + job.provider_request,"metadata"));
    if(job.pages) resultButtons(job,article);
    return article;
  }));
}
async function refresh() {
  if (!token) return;
  const mine=token;
  const data=await request("/api/state");
  if(mine!==token) return;
  state=data; authenticated(true); render();
}
el("credentials").onsubmit=async event=>{
  event.preventDefault(); token=el("key").value.trim();
  try {await refresh(); sessionStorage.setItem("crafting-table-key",token); el("key").value=""; note("");}
  catch(error){note(error.message);}
};
el("logout").onclick=()=>{
  token=""; state=undefined; active=""; project=""; projectTab="chat"; showTrash=false; pending=null; shown="";
  sessionStorage.removeItem("crafting-table-project"); sessionStorage.removeItem("crafting-table-project-tab");
  el("material-list").replaceChildren(); delete el("material-list").dataset.key;
  sessionStorage.removeItem("crafting-table-key"); sessionStorage.removeItem("crafting-table-chat");
  el("timeline").replaceChildren(); el("recent").replaceChildren(); delete el("recent").dataset.key;
  for(const url of previewUrls) URL.revokeObjectURL(url); previewUrls=[];
  el("composer").reset(); fileState(); authenticated(false); note("");
};
el("newchat").onclick=()=>{ setActive(""); el("prompt").focus(); };
el("file").onchange=()=>{pending=null; fileState();};
el("provider").onchange=()=>{el("request-model").value=""; pending=null; modelChoice();};
el("composer").oninput=()=>{pending=null;};
el("unselect").onclick=()=>{el("file").value="";pending=null;fileState();};
function readFile64(file) {
  return new Promise((resolve,reject)=>{
    const reader=new FileReader();
    reader.onload=()=>resolve(String(reader.result).split(",")[1]);
    reader.onerror=()=>reject(new Error("文件读取失败。"));
    reader.readAsDataURL(file);
  });
}
el("composer").onsubmit=async event=>{
  event.preventDefault(); const submit=el("submit"); if(submit.disabled) return;
  submit.disabled=true;
  try {
    if(!pending) {
      const file=el("file").files[0];
      if(file && file.size>12*1024*1024) throw new Error("开发版支持不超过 12 MiB 的 PDF。");
      const prompt=el("prompt").value.trim() || (file ? "将 " + file.name + " 逐页转为 PNG" : "");
      if(!prompt) throw new Error("请写下问题或选择 PDF。");
      const body={id:crypto.randomUUID(),conversation:active || null,project:project||null,kind:file?"pdf":"chat",prompt,target:el("target").value,provider:el("provider").value};
      if(!file && body.provider && el("request-model").value.trim()) body.model=el("request-model").value.trim();
      if(file) {body.filename=file.name; body.pdf=await readFile64(file);}
      pending=body;
    }
    const sent=pending; await request("/api/jobs",sent);
    if((sent.project||"")===project) setActive(sent.conversation || sent.id); note(""); await refresh();
  } catch(error){note(error.message);} finally{submit.disabled=false;}
};
el("setup").onclick=()=>{
  el("default").value=state.default;
  for(const id of Object.keys(names)) el(id).value=state.models[id];
  el("settings").showModal();
};
el("dismiss").onclick=()=>el("settings").close();
el("connections").onsubmit=async event=>{
  event.preventDefault();
  try {
    await request("/api/config",{default:el("default").value,models:{deepseek:el("deepseek").value.trim(),minimax:el("minimax").value.trim()}});
    el("settings").close();note("");await refresh();
  } catch(error){note(error.message);}
};
refresh().catch(error=>note(error.message));
setInterval(async()=>{
  if(!token || polling || el("workspace").hidden) return;
  polling=true;
  try{await refresh();}catch(error){note(error.message);}finally{polling=false;}
},1800);
