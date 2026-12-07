import argparse
import hmac
import json
import os
import secrets
import threading
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, urlsplit

from operations import MAX_INPUT, MAX_RESULT
from runner import checked_url, run_loop
from store import Problem, Store
import library
from validation import unbase64


ROOT = Path(__file__).resolve().parent
MAX_JSON = (MAX_RESULT * 4 // 3) + 2_000_000


def write_new(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with os.fdopen(os.open(path,os.O_CREAT | os.O_EXCL | os.O_WRONLY,0o600),"w",encoding="utf-8") as f:
        f.write(value)


def node_call(store, host, operation, body):
    if operation == "material":
        return store.material_tool(host,body)
    if operation == "claim":
        return store.claim(host,body.get("caps"))
    if operation == "pulse":
        store.pulse(host,body)
    elif operation == "finish":
        store.finish(host,body)
    else:
        raise Problem(404,"未找到节点操作。")
    return {"ok":True}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass  # Requests may contain private filenames and conversation identifiers.

    def send_data(self, data, mime, status=200, filename=None):
        self.send_response(status)
        self.send_header("Content-Type",mime)
        self.send_header("Content-Length",str(len(data)))
        self.send_header("Cache-Control","no-store")
        self.send_header("X-Content-Type-Options","nosniff")
        self.send_header("Referrer-Policy","no-referrer")
        self.send_header("Content-Security-Policy","default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'none'")
        if filename:
            self.send_header("Content-Disposition","attachment; filename*=UTF-8''" + quote(filename,safe=""))
        self.end_headers()
        self.wfile.write(data)

    def send_json(self, value, status=200):
        self.send_data(json.dumps(value,ensure_ascii=False).encode("utf-8"),"application/json; charset=utf-8",status)

    def read_json(self):
        if self.headers.get_content_type() != "application/json":
            raise Problem(415,"请求需要 JSON。")
        try:
            length = int(self.headers.get("Content-Length",""))
        except ValueError:
            raise Problem(400,"无效的正文长度。") from None
        if not 0 < length <= MAX_JSON:
            raise Problem(413,"请求超出开发版限制。")
        try:
            payload = json.loads(self.rfile.read(length))
        except (UnicodeError, ValueError):
            raise Problem(400,"JSON 无效。") from None
        if not isinstance(payload,dict):
            raise Problem(400,"请求正文应为对象。")
        return payload

    def route(self, method):
        path = urlsplit(self.path).path
        assets = {"/":("index.html","text/html; charset=utf-8"),"/app.js":("app.js","text/javascript; charset=utf-8"),
                  "/style.css":("style.css","text/css; charset=utf-8")}
        if method == "GET" and path in assets:
            name, mime = assets[path]
            return self.send_data((ROOT / "web" / name).read_bytes(),mime)
        scheme, _, credential = self.headers.get("Authorization","").partition(" ")
        token = credential if scheme.lower() == "bearer" else ""
        store = self.server.store
        if path.startswith("/node/") and method == "POST":
            device = self.headers.get("X-Device","")
            if not token or not store.authorize_device(device,token):
                raise Problem(401,"设备凭据无效。")
            return self.send_json(node_call(store,device,path[6:],self.read_json()))
        if not token or not token.isascii() or not hmac.compare_digest(token,self.server.owner):
            raise Problem(401,"请输入管理凭据。")
        if method == "GET" and path == "/api/state":
            return self.send_json(store.state())
        if method == "POST" and path == "/api/projects":
            body = self.read_json()
            with store.connect(True) as db:
                result = library.create_project(db,body)
            return self.send_json(result,201)
        parts = path.strip("/").split("/")
        if method == "POST" and len(parts)==4 and parts[:2]==["api","projects"] and parts[3]=="access":
            value=self.read_json().get("ai_write")
            with store.connect(True) as db:
                result=library.set_access(db,parts[2],value)
            return self.send_json(result)
        if len(parts) in (4,5) and parts[:2] == ["api","projects"] and parts[3] == "materials":
            project = parts[2]
            if method == "GET" and len(parts) == 5:
                with store.connect() as db:
                    name, data = library.download(db,project,parts[4])
                return self.send_data(data,"application/octet-stream",filename=name)
            if method == "POST" and len(parts) == 4:
                body = self.read_json()
                if body.get("action") == "upload":
                    name = library.filename(body.get("name"))
                    data = unbase64(body.get("data"),MAX_INPUT)
                    extracted = library.extract_text(name,data)
                    with store.connect(True) as db:
                        result = library.put(db,project,body.get("id"),name,data,extracted,"本人")
                else:
                    with store.connect(True) as db:
                        result = library.modify(db,project,body,"本人")
                return self.send_json(result)
        if method == "GET" and path.startswith("/api/artifacts/"):
            parts = path.split("/")
            if len(parts) == 5:
                data, mime = store.artifact(parts[3],parts[4])
                return self.send_data(data,mime,filename=parts[4])
        if method == "POST" and path == "/api/config":
            store.configure(self.read_json())
            return self.send_json({"ok":True})
        if method == "POST" and path == "/api/jobs":
            return self.send_json({"id":store.submit(self.read_json())},201)
        raise Problem(404,"未找到此资源。")

    def handle_method(self):
        try:
            self.route(self.command)
        except Problem as error:
            self.send_json({"error":str(error)},error.status)
        except (BrokenPipeError, ConnectionResetError):
            pass
        except (KeyError,TypeError):
            self.send_json({"error":"请求字段无效。"},400)

    do_GET = do_POST = handle_method


def main():
    parser = argparse.ArgumentParser(description="工作台个人工作中心")
    parser.add_argument("--data", type=Path, default=Path("state"))
    commands = parser.add_subparsers(dest="command", required=True)
    start = commands.add_parser("start")
    start.add_argument("--bind",default="127.0.0.1")
    start.add_argument("--port",type=int,default=8765)
    start.add_argument("--open",action="store_true")
    pair = commands.add_parser("pair")
    pair.add_argument("device")
    pair.add_argument("--server",default="http://127.0.0.1:8765")
    pair.add_argument("--out",required=True,type=Path)
    args = parser.parse_args()
    store = Store(args.data)
    if args.command == "pair":
        token = secrets.token_urlsafe(32)
        cfg = {"server":checked_url(args.server),"id":args.device,"token":token}
        write_new(args.out,json.dumps(cfg,indent=2))
        try:
            store.pair(args.device,token)
        except BaseException:
            args.out.unlink(missing_ok=True)
            raise
        print("设备配置已写入",args.out,flush=True)
        return
    key_path = args.data / "owner.key"
    try:
        write_new(key_path,secrets.token_urlsafe(32))
    except FileExistsError:
        pass
    owner = key_path.read_text(encoding="utf-8").strip()
    if len(owner) < 32:
        raise SystemExit("管理凭据文件不完整。")
    with ThreadingHTTPServer((args.bind,args.port),Handler) as server:
        server.store, server.owner = store, owner
        url = f"http://127.0.0.1:{server.server_port}/"
        print(f"工作台已启动，本机入口 {url}。管理凭据文件 {key_path}",flush=True)
        threading.Thread(target=run_loop,args=(lambda op,b:node_call(store,"center",op,b),args.data / "center-outbox","center"),daemon=True).start()
        if args.open:
            webbrowser.open(url + "#key=" + owner)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
