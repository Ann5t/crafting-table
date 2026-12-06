"""Project-scoped originals, extracted text and the tools available to a project chat."""
import io
import json
import time
from pathlib import PurePath
from uuid import uuid4
from xml.etree import ElementTree
from zipfile import BadZipFile, ZipFile

from validation import Problem, bounded, digest, uuid_text


SCHEMA = """
CREATE TABLE IF NOT EXISTS projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, created REAL NOT NULL, ai_write INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS materials(
 id TEXT PRIMARY KEY, project TEXT NOT NULL, original_name TEXT NOT NULL, name TEXT NOT NULL,
 sha TEXT NOT NULL, bytes INTEGER NOT NULL, body BLOB, extracted TEXT NOT NULL,
 actor TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL DEFAULT 'active', created REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS material_project ON materials(project,status,created);
CREATE TABLE IF NOT EXISTS material_reads(job TEXT,material TEXT,name TEXT,sha TEXT,PRIMARY KEY(job,material,sha));
CREATE TABLE IF NOT EXISTS material_writes(job TEXT,call_id TEXT,signature TEXT,receipt TEXT,PRIMARY KEY(job,call_id));
"""
MAX_TEXT = 180_000
TEXT_TYPES = {".txt",".md",".csv",".tsv",".json",".yaml",".yml",".log",".py",".toml",".tex",".xml"}
META = "id,project,name,sha,bytes,actor,revision,status,length(extracted) AS text_length"


def filename(value):
    name = bounded(value,220)
    if name in (".","..") or "/" in name or "\\" in name or any(ord(c) < 32 for c in name):
        raise Problem(400,"请输入有效的文件名。")
    return name


def extract_text(name, data):
    suffix = PurePath(name).suffix.lower()
    if suffix in TEXT_TYPES:
        enc = "utf-16" if data.startswith((b"\xff\xfe",b"\xfe\xff")) else "utf-8-sig"
        try:
            value = data.decode(enc)
        except UnicodeDecodeError:
            try:
                value = data.decode("gb18030")
            except UnicodeDecodeError:
                return ""
        return value[:MAX_TEXT] if "\x00" not in value else ""
    if suffix == ".docx":
        try:
            with ZipFile(io.BytesIO(data)) as doc:
                info = doc.getinfo("word/document.xml")
                if info.file_size > 8 * 1024 * 1024:
                    return ""
                xml = ElementTree.fromstring(doc.read(info))
                ns = {"w":"http://schemas.openxmlformats.org/wordprocessingml/2006/main"}
                return "\n".join("".join(n.text or "" for n in p.findall(".//w:t",ns))
                                 for p in xml.findall(".//w:p",ns))[:MAX_TEXT]
        except (BadZipFile,KeyError,ElementTree.ParseError,RuntimeError,ValueError,NotImplementedError):
            return ""
    if suffix == ".pdf":
        # pypdf is independent of the PDFium renderer operating on the worker thread.
        try:
            from pypdf import PdfReader
            reader = PdfReader(io.BytesIO(data),strict=False)
            parts, remaining = [], MAX_TEXT
            for n in range(min(len(reader.pages),100)):
                text = (reader.pages[n].extract_text() or "")[:remaining]
                parts.append(text)
                remaining -= len(text) + 1
                if remaining <= 0:
                    break
            return "\n".join(parts).strip()
        except Exception:
            return ""  # Encrypted, malformed and image-only originals remain downloadable.
    return ""


def project_info(db, ident):
    row = db.execute("SELECT name,ai_write FROM projects WHERE id=?",(uuid_text(ident),)).fetchone()
    if not row:
        raise Problem(404,"未找到项目。")
    return row


def create_project(db, body):
    ident, name = uuid_text(body.get("id")), bounded(body.get("name"),100)
    db.execute("INSERT OR IGNORE INTO projects(id,name,created) VALUES (?,?,?)",(ident,name,time.time()))
    if project_info(db,ident)["name"] != name:
        raise Problem(409,"项目编号已被其他内容使用。")
    return {"id":ident}


def set_access(db, ident, value):
    project_info(db,ident)
    if type(value) is not bool:
        raise Problem(400,"请选择项目 AI 的资料权限。")
    db.execute("UPDATE projects SET ai_write=? WHERE id=?",(int(value),ident))
    return {"ai_write":value}


def inventory(db):
    return [dict(r) for r in db.execute("SELECT " + META + " FROM materials WHERE status<>'purged' ORDER BY created DESC,id")]


def put(db, project, ident, name, data, extracted, actor):
    project_info(db,project)
    ident, name, sha = uuid_text(ident), filename(name), digest(data)
    existing = db.execute("SELECT project,original_name,sha FROM materials WHERE id=?",(ident,)).fetchone()
    if existing:
        if tuple(existing) != (project,name,sha):
            raise Problem(409,"资料编号已用于其他内容。")
        return {"id":ident,"name":name}
    db.execute("""INSERT INTO materials(id,project,original_name,name,sha,bytes,body,extracted,actor,created)
                  VALUES (?,?,?,?,?,?,?,?,?,?)""",(ident,project,name,name,sha,len(data),data,extracted,actor,time.time()))
    return {"id":ident,"name":name}


def modify(db, project, body, actor):
    ident = uuid_text(body.get("id"))
    row = db.execute("SELECT name,status,revision FROM materials WHERE id=? AND project=? AND status<>'purged'",(ident,project)).fetchone()
    if not row:
        raise Problem(404,"当前项目中没有这份资料。")
    if type(body.get("revision")) is not int or body["revision"] != row["revision"]:
        raise Problem(409,"资料已有变化，请刷新后重试。")
    action = body.get("action")
    name, status = row["name"], row["status"]
    if action == "rename" and status == "active":
        name = filename(body.get("name"))
    elif action == "trash" and status == "active":
        status = "trash"
    elif action == "restore" and status == "trash":
        status = "active"
    elif action == "purge" and status == "trash" and actor == "本人":
        status = "purged"
        db.execute("UPDATE materials SET body=NULL,extracted='' WHERE id=?",(ident,))
    else:
        raise Problem(409,"当前状态不支持此操作。")
    db.execute("UPDATE materials SET name=?,status=?,actor=?,revision=revision+1 WHERE id=?",(name,status,actor,ident))
    return {"id":ident,"name":name,"revision":row["revision"]+1,"status":status}


def download(db, project, ident):
    row = db.execute("SELECT name,body FROM materials WHERE id=? AND project=? AND status='active'",(ident,project)).fetchone()
    if not row:
        raise Problem(404,"这份资料当前不可下载。")
    return row["name"],row["body"]


def offset(args):
    value = args.get("offset",0)
    if type(value) is not int or value < 0:
        raise Problem(400,"起始位置无效。")
    return value


def tool_call(db, job, body):
    project, ident = job["project"], job["id"]
    action, args = body.get("tool"), body.get("arguments")
    if not isinstance(args,dict):
        raise Problem(400,"工具参数应为对象。")
    if action == "find_materials":
        query = bounded(args.get("query",""),200,empty=True)
        start = offset(args)
        rows = db.execute("""SELECT id,name,revision,length(extracted) AS text_length FROM materials
              WHERE project=? AND status='active' AND (instr(lower(name),lower(?)) OR instr(lower(extracted),lower(?)))
              ORDER BY created DESC,id LIMIT 26 OFFSET ?""",(project,query,query,start)).fetchall()
        return {"files":[dict(r) for r in rows[:25]],"next_offset":start+25 if len(rows)>25 else None}
    if action == "read_material":
        item = db.execute("SELECT id,name,sha,extracted FROM materials WHERE id=? AND project=? AND status='active'",
                          (uuid_text(args.get("id")),project)).fetchone()
        if not item:
            raise Problem(404,"本项目中找不到这份可读资料。")
        value, start = item["extracted"], offset(args)
        query = bounded(args.get("query",""),200,empty=True)
        if query:
            found = value.lower().find(query.lower(),start)
            if found < 0:
                return {"name":item["name"],"found":False}
            start = max(start,found-200)
        if not value:
            return {"name":item["name"],"text":"","status":"仅保存原件，尚无可读正文。"}
        chunk = value[start:start+5000]
        if chunk:
            db.execute("INSERT OR IGNORE INTO material_reads VALUES (?,?,?,?)",(ident,item["id"],item["name"],item["sha"]))
        return {"name":item["name"],"sha":item["sha"],"text":chunk,"offset":start,
                "next_offset":start+len(chunk) if start+len(chunk)<len(value) else None}
    if not job["manage_files"] or not project_info(db,project)["ai_write"] or action not in ("save_note","rename_material","remove_material"):
        raise Problem(403,"本次任务未获准执行此资料操作。")
    call_id = bounded(body.get("call_id"),200)
    signature = digest(json.dumps([action,args],ensure_ascii=False,sort_keys=True).encode())
    receipt = db.execute("SELECT signature,receipt FROM material_writes WHERE job=? AND call_id=?",(ident,call_id)).fetchone()
    if receipt:
        if receipt["signature"] != signature:
            raise Problem(409,"工具请求编号重复。")
        return json.loads(receipt["receipt"])
    if action == "save_note":
        name = filename(args.get("name"))
        text = bounded(args.get("text"),40000)
        if not name.lower().endswith((".md",".txt")):
            name += ".md"
        result = put(db,project,str(uuid4()),name,text.encode(),text,"AI")
    else:
        result = modify(db,project,{**args,"action":"rename" if action=="rename_material" else "trash"},"AI")
    db.execute("INSERT INTO material_writes VALUES (?,?,?,?)",(ident,call_id,signature,json.dumps(result,ensure_ascii=False)))
    return result
