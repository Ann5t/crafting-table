import base64
import hmac
import io
import json
import re
import secrets
import sqlite3
import time
from contextlib import contextmanager
from pathlib import Path
from zipfile import BadZipFile, ZIP_STORED, ZipFile

from operations import ENDPOINTS, MAX_INPUT, MAX_RESULT, capabilities
import library
from validation import Problem, bounded, digest, unbase64, uuid_text


FRESH = 35
SCHEMA = """
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, hash TEXT NOT NULL, seen REAL DEFAULT 0, caps TEXT DEFAULT '[]');
CREATE TABLE IF NOT EXISTS jobs (
 id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, conversation TEXT NOT NULL, created REAL NOT NULL,
 prompt TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL,
 context TEXT NOT NULL, filename TEXT, input BLOB, status TEXT NOT NULL DEFAULT 'queued',
 lease TEXT, touched REAL, message TEXT DEFAULT '', actual_model TEXT DEFAULT '', provider_request TEXT DEFAULT '',
 pages INTEGER DEFAULT 0, result BLOB, result_sha256 TEXT DEFAULT ''
);
CREATE INDEX IF NOT EXISTS pending ON jobs(target,status,created);
CREATE INDEX IF NOT EXISTS history ON jobs(conversation,created);
"""


class Store:
    def __init__(self, folder):
        self.folder = Path(folder)
        self.folder.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.path = self.folder / "desk.sqlite3"
        with self.connect() as db:
            db.execute("PRAGMA journal_mode=WAL")
            db.executescript(SCHEMA + library.SCHEMA)
            db.execute("BEGIN IMMEDIATE")
            columns = {row["name"] for row in db.execute("PRAGMA table_info(jobs)")}
            if "project" not in columns:
                db.execute("ALTER TABLE jobs ADD COLUMN project TEXT")
            if "manage_files" not in columns:
                db.execute("ALTER TABLE jobs ADD COLUMN manage_files INTEGER NOT NULL DEFAULT 0")
            if "ai_write" not in {row["name"] for row in db.execute("PRAGMA table_info(projects)")}:
                db.execute("ALTER TABLE projects ADD COLUMN ai_write INTEGER NOT NULL DEFAULT 1")
            db.execute("INSERT OR IGNORE INTO settings VALUES ('models',?)", (json.dumps({"deepseek":"", "minimax":"MiniMax-M4"}),))
            db.execute("INSERT OR IGNORE INTO settings VALUES ('default','minimax')")

    @contextmanager
    def connect(self, write=False):
        db = sqlite3.connect(self.path, timeout=10)
        db.row_factory = sqlite3.Row
        try:
            if write:
                db.execute("BEGIN IMMEDIATE")
            yield db
            db.commit()
        finally:
            db.close()

    def pair(self, ident, token):
        if not re.fullmatch(r"[a-zA-Z0-9_-]{1,50}", ident) or ident in ("center","auto"):
            raise Problem(400, "设备 ID 需为 1 至 50 位字母、数字、下划线或连字符。")
        with self.connect(True) as db:
            try:
                db.execute("INSERT INTO devices(id,hash) VALUES (?,?)", (ident,digest(token.encode())))
            except sqlite3.IntegrityError:
                raise Problem(409, "此设备 ID 已登记。") from None

    def authorize_device(self, ident, token):
        with self.connect() as db:
            row = db.execute("SELECT hash FROM devices WHERE id=?", (ident,)).fetchone()
        return bool(row and hmac.compare_digest(row["hash"], digest(token.encode())))

    @staticmethod
    def settings(db):
        values = dict(db.execute("SELECT key,value FROM settings"))
        return {"models": json.loads(values["models"]), "default": values["default"]}

    def configure(self, body):
        default, models = body.get("default"), body.get("models")
        if default not in ENDPOINTS or not isinstance(models,dict) or set(models) != set(ENDPOINTS):
            raise Problem(400, "未知的 AI 连接。")
        fields = {p:bounded(v,120,empty=True) for p,v in models.items()}
        with self.connect(True) as db:
            db.executemany("UPDATE settings SET value=? WHERE key=?", [(default,"default"),(json.dumps(fields),"models")])

    def state(self):
        with self.connect() as db:
            result = self.settings(db)
            result["projects"] = [dict(r) for r in db.execute("SELECT id,name,ai_write FROM projects ORDER BY created,id")]
            result["materials"] = library.inventory(db)
            sources = {}
            for src in db.execute("SELECT job,material AS id,name,sha FROM material_reads ORDER BY rowid"):
                sources.setdefault(src["job"],[]).append({"id":src["id"],"name":src["name"],"sha":src["sha"]})
            devices = db.execute("SELECT id,seen,caps FROM devices ORDER BY id").fetchall()
            jobs = db.execute("""SELECT id,conversation,created,prompt,kind,target,provider,model,status,touched,
                                 project,filename,message,actual_model,provider_request,pages,result_sha256 FROM jobs ORDER BY created DESC""").fetchall()
        now = time.time()
        result["devices"] = [{"id":"center","online":True,"caps":capabilities()}] + [
            {"id":row["id"],"online":now-row["seen"] < FRESH,"caps":json.loads(row["caps"])} for row in devices]
        result["jobs"] = [dict(row) for row in jobs]
        for job in result["jobs"]:
            job["sources"] = sources.get(job["id"],[])
            if job["status"] == "running" and now - job["touched"] > FRESH:
                job["status"] = "uncertain"
        return result

    def submit(self, body):
        ident = uuid_text(body.get("id"))
        fingerprint = digest(json.dumps(body, sort_keys=True, ensure_ascii=False, separators=(",",":")).encode())
        with self.connect(True) as db:
            previous = db.execute("SELECT fingerprint FROM jobs WHERE id=?", (ident,)).fetchone()
            if previous:
                if previous[0] != fingerprint:
                    raise Problem(409, "同一请求编号已用于其他内容。")
                return ident
            conversation = uuid_text(body.get("conversation") or ident)
            project = body.get("project") or None
            if conversation != ident:
                parent = db.execute("SELECT project FROM jobs WHERE conversation=? LIMIT 1",(conversation,)).fetchone()
                if parent is None:
                    raise Problem(404,"未找到要继续的对话。")
                if "project" in body and project != parent["project"]:
                    raise Problem(409,"这段对话属于另一个工作空间。")
                project = parent["project"]
            manage_files = bool(project and library.project_info(db,project)["ai_write"] and body.get("manage_files",True) is True)
            prompt = bounded(body.get("prompt"), 12000)
            kind = body.get("kind")
            if kind not in ("pdf","chat"):
                raise Problem(400, "不支持的任务类型。")
            settings = self.settings(db)
            provider = model = ""
            filename = file = None
            context = []
            if kind == "pdf":
                filename = bounded(body.get("filename"),240)
                file = unbase64(body.get("pdf"),MAX_INPUT)
                if b"%PDF-" not in file[:1024]:
                    raise Problem(400, "附件不是可识别的 PDF。")
                needed = "pdf"
            else:
                provider = body.get("provider") or settings["default"]
                if provider not in ENDPOINTS:
                    raise Problem(400, "未知的 AI 连接。")
                override = bounded(body.get("model",""),120,empty=True)
                model = override or settings["models"][provider]
                if not model:
                    raise Problem(400, "请先设置此连接的模型名称。")
                needed = provider
                for row in db.execute("SELECT prompt,message FROM jobs WHERE conversation=? AND status='done' ORDER BY created", (conversation,)):
                    context += [{"role":"user","content":row["prompt"]},{"role":"assistant","content":row["message"]}]
            target = body.get("target","auto")
            devices = {r["id"]:r for r in db.execute("SELECT id,seen,caps FROM devices ORDER BY seen DESC,id")}
            if target == "auto":
                target = "center" if needed in capabilities() else next((d for d,r in devices.items() if time.time()-r["seen"] < FRESH and needed in json.loads(r["caps"])), None)
            if target is None or (target == "center" and needed not in capabilities()):
                raise Problem(409, "当前没有具备工具或此连接授权的可用执行端。")
            if target != "center" and target not in devices:
                raise Problem(404, "执行设备未登记。")
            db.execute("""INSERT INTO jobs(id,fingerprint,conversation,created,prompt,kind,target,provider,model,context,filename,input,project,manage_files)
                          VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)""",
                       (ident,fingerprint,conversation,time.time(),prompt,kind,target,provider,model,json.dumps(context),filename,file,project,int(manage_files)))
        return ident

    def claim(self, host, caps):
        if not isinstance(caps,list) or any(not isinstance(c,str) or c not in (*ENDPOINTS,"pdf") for c in caps):
            raise Problem(400, "无效的设备能力。")
        with self.connect(True) as db:
            now = time.time()
            if host != "center":
                db.execute("UPDATE devices SET seen=?,caps=? WHERE id=?", (now,json.dumps(caps),host))
            if not caps:
                return None
            placeholders = ",".join("?" for _ in caps)
            row = db.execute(f"""SELECT id,kind,prompt,provider,model,context,input,project,manage_files FROM jobs WHERE target=? AND status='queued'
                AND CASE WHEN kind='pdf' THEN 'pdf' ELSE provider END IN ({placeholders}) ORDER BY created LIMIT 1""", (host,*caps)).fetchone()
            if row is None:
                return None
            lease = secrets.token_urlsafe(24)
            db.execute("UPDATE jobs SET status='running',touched=?,lease=? WHERE id=?", (now,lease,row["id"]))
            return {"id":row["id"],"lease":lease,"kind":row["kind"],"prompt":row["prompt"],"provider":row["provider"],
                    "model":row["model"],"context":json.loads(row["context"]),"project":row["project"],"manage_files":bool(row["manage_files"]),
                    "pdf":base64.b64encode(row["input"]).decode() if row["input"] else None}

    def material_tool(self, host, body):
        with self.connect(True) as db:
            job = db.execute("SELECT id,project,manage_files,lease FROM jobs WHERE id=? AND target=? AND status='running'",
                             (body.get("id"),host)).fetchone()
            lease = body.get("lease")
            if not job or not job["project"] or not isinstance(lease,str) or not lease.isascii() or not hmac.compare_digest(job["lease"],lease):
                raise Problem(403,"当前任务没有该项目的资料权限。")
            return library.tool_call(db,job,body)

    def pulse(self, host, body):
        with self.connect(True) as db:
            now = time.time()
            db.execute("UPDATE devices SET seen=? WHERE id=?", (now,host))
            db.execute("UPDATE jobs SET touched=? WHERE id=? AND target=? AND lease=? AND status='running'",
                       (now,body["id"],host,body["lease"]))

    def finish(self, host, body):
        with self.connect(True) as db:
            row = db.execute("SELECT kind,status,lease,target FROM jobs WHERE id=?",(body.get("id"),)).fetchone()
            if not row or row["target"] != host or not row["lease"] or not hmac.compare_digest(row["lease"], str(body.get("lease",""))):
                raise Problem(409, "执行凭据与任务不一致。")
            if row["status"] in ("done","error"):
                return  # ACK lost: the first committed outcome remains authoritative.
            error = body.get("error")
            message = bounded(error or body.get("message"), 300000)
            output = None
            pages = 0
            if row["kind"] == "pdf" and not error:
                output = unbase64(body.get("zip"),MAX_RESULT)
                try:
                    with ZipFile(io.BytesIO(output)) as z:
                        names = z.infolist()
                        pages = len(names)
                        if not 1 <= pages <= 100 or any(i.filename != f"page-{n:04d}.png" or i.compress_type != ZIP_STORED for n,i in enumerate(names,1)):
                            raise ValueError()
                        for member in names:
                            with z.open(member) as image:
                                if image.read(8) != b"\x89PNG\r\n\x1a\n":
                                    raise ValueError()
                except (BadZipFile,ValueError,RuntimeError):
                    raise Problem(400, "回传的图片包格式不正确。") from None
            db.execute("""UPDATE jobs SET status=?,touched=?,message=?,actual_model=?,provider_request=?,
                        pages=?,result=?,result_sha256=? WHERE id=?""",
                       ("error" if error else "done",time.time(),message,
                        bounded(body.get("actual_model",""),180,empty=True),bounded(body.get("provider_request",""),256,empty=True),
                        pages,output,digest(output) if output else "",body["id"]))

    def artifact(self, ident, name):
        with self.connect() as db:
            row = db.execute("SELECT result,pages FROM jobs WHERE id=? AND status='done' AND result IS NOT NULL", (uuid_text(ident),)).fetchone()
        if row and name == "pages.zip":
            return row["result"], "application/zip"
        if row and re.fullmatch(r"page-\d{4}\.png",name) and 1 <= int(name[5:9]) <= row["pages"]:
            with ZipFile(io.BytesIO(row["result"])) as z:
                return z.read(name), "image/png"
        raise Problem(404, "未找到该产物。")
