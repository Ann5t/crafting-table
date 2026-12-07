"""Exercise the running center and a paired worker using temporary credentials."""
import argparse
import base64
import hashlib
import io
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4
from zipfile import ZipFile

from PIL import Image
import project_checks

PROTOTYPE = Path(__file__).resolve().parents[1]
FIXTURE = PROTOTYPE.parents[1] / "tests" / "two-pages.pdf"
BOOT = """
import operations, os, runpy, sys, time
from pathlib import Path
for name, (_, key) in tuple(operations.ENDPOINTS.items()):
    operations.ENDPOINTS[name] = (os.environ['CRAFTING_TABLE_TEST_ENDPOINT'], key)
real_execute = operations.execute
def controlled_execute(job):
    if job['prompt'] == '手机提交的两页 PDF':
        deadline = time.monotonic() + 25
        while not Path(os.environ['CRAFTING_TABLE_TEST_BROWSER_CLOSED']).exists():
            if time.monotonic() >= deadline:
                raise TimeoutError('浏览器未关闭')
            time.sleep(0.1)
    return real_execute(job)
operations.execute = controlled_execute
script = sys.argv.pop(1)
sys.argv[0] = script
runpy.run_path(script, run_name='__main__')
"""
LOCAL = build_opener(ProxyHandler({}))


def until(fn, timeout=30):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        try:
            value = fn()
            if value:
                return value
        except (URLError, OSError):
            pass
        time.sleep(0.15)
    raise AssertionError("等待超时：" + fn.__qualname__)


def call(url, path, headers=None, body=None, *, binary=False):
    data = json.dumps(body).encode() if body is not None else None
    req = Request(url + path, data=data, headers={"Content-Type":"application/json", **(headers or {})})
    with LOCAL.open(req, timeout=6) as response:
        return response.read() if binary else json.load(response)


def rejected(code, fn):
    try:
        fn()
    except HTTPError as exc:
        assert exc.code == code, (exc.code, code)
        return
    raise AssertionError(f"应拒绝请求并返回 HTTP {code}")


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        proc.wait(timeout=8)


def run(temp, args, stack):
    received, reached, release = [], threading.Event(), threading.Event()

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            prompt = data["messages"][-1]["content"]
            request_id = "local-" + str(uuid4())
            received.append((request_id, self.headers["Authorization"], data))
            if prompt == "断开中心后回传":
                reached.set()
                release.wait(15)
            if prompt == "模拟额度用尽":
                self.send_error(429)
                return
            answer = project_checks.model_turn(data) or {"role":"assistant","content":"回执：" + prompt}
            payload = {"id":request_id,"choices":[{"message":answer}]}
            if prompt != "断开中心后回传":
                payload["model"] = data["model"]
            response = json.dumps(payload).encode()
            self.send_response(200)
            self.send_header("Content-Length",str(len(response)))
            self.end_headers()
            self.wfile.write(response)

    provider = stack.enter_context(ThreadingHTTPServer(("127.0.0.1",0), Model))
    threading.Thread(target=provider.serve_forever,daemon=True).start()
    stack.callback(provider.shutdown)
    stack.callback(release.set)
    with closing(socket.socket()) as sock:
        sock.bind(("127.0.0.1",0))
        port = sock.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    base_env = {k:v for k,v in os.environ.items() if not k.upper().startswith(("CRAFTING_TABLE_", "ANTOU_"))}
    closed_flag = temp / "browser-closed"
    base_env.update(PYTHONDONTWRITEBYTECODE="1", PYTHONUTF8="1", NO_PROXY="*",
                    CRAFTING_TABLE_TEST_BROWSER_CLOSED=str(closed_flag),
                    CRAFTING_TABLE_TEST_ENDPOINT=f"http://127.0.0.1:{provider.server_port}/test")
    state_dir = temp / "state"
    key_path = state_dir / "owner.key"
    device_file = temp / "test-node.device.json"

    def launch(label, argv, **env):
        log = stack.enter_context((temp / (label + ".log")).open("ab"))
        proc = subprocess.Popen([sys.executable,"-c",BOOT,*map(str,argv)],cwd=PROTOTYPE,
                                env={**base_env,**env},stdout=log,stderr=log)
        stack.callback(stop,proc)
        return proc

    def start_center():
        return launch("center",["server.py","--data",state_dir,"start","--port",port], CRAFTING_TABLE_MINIMAX_KEY="fixture-center")

    center = start_center()
    until(key_path.is_file)
    owner = {"Authorization":"Bearer " + key_path.read_text().strip()}
    state = lambda: call(url,"/api/state",owner)
    until(state)
    rejected(401,lambda: call(url,"/api/state"))

    def post(job):
        return call(url,"/api/jobs",owner,job)["id"]

    def job(kind, prompt, target="auto", **more):
        return {"id":str(uuid4()),"kind":kind,"prompt":prompt,"target":target,**more}

    def row(ident):
        return next(item for item in state()["jobs"] if item["id"] == ident)

    def completed(ident):
        answer = until(lambda: (r if (r:=row(ident))["status"] in ("done","error") else None))
        assert answer["status"] == "done", answer["message"]
        return answer

    pdf = dict(filename=FIXTURE.name,pdf=base64.b64encode(FIXTURE.read_bytes()).decode())
    first = job("pdf","将附件逐页转成 PNG",**pdf)
    with ThreadPoolExecutor(2) as pool:
        assert list(pool.map(post,[first,first])) == [first["id"]]*2
    rejected(409,lambda: post({**first,"prompt":"不同的请求"}))
    item = completed(first["id"])
    assert (item["target"],item["pages"],item["conversation"]) == ("center",2,first["id"])

    def png_files(item):
        prefix = "/api/artifacts/" + item["id"] + "/"
        raw = call(url,prefix+"pages.zip",owner,binary=True)
        assert hashlib.sha256(raw).hexdigest() == item["result_sha256"]
        with ZipFile(io.BytesIO(raw)) as archive:
            assert archive.namelist() == ["page-0001.png","page-0002.png"]
            images = [archive.read(name) for name in archive.namelist()]
            for n, name in enumerate(archive.namelist()):
                assert images[n] == call(url,prefix+name,owner,binary=True)
                with Image.open(io.BytesIO(images[n])) as pic:
                    assert pic.size == (440,320)
                    red, _, blue = pic.convert("RGB").getpixel((10,10))
                    assert (red > blue if n == 0 else blue > red)
            return images

    originals = png_files(item)
    assert sum(r["id"] == item["id"] for r in state()["jobs"]) == 1
    print("通过：中心无设备时真实转换 PDF，核对两页像素、下载、摘要与并发重复提交。",flush=True)

    def pair(name, path):
        subprocess.run([sys.executable,"server.py","--data",str(state_dir),"pair",name,"--out",str(path),"--server",url],
                       check=True, cwd=PROTOTYPE, env=base_env, stdout=subprocess.PIPE)
        cfg = json.loads(path.read_text())
        return {"Authorization":"Bearer " + cfg["token"],"X-Device":cfg["id"]}

    paired = pair("test-node",device_file)
    rejected(401,lambda: call(url,"/api/state",paired))
    pinned = post(job("pdf","在指定设备转换","test-node",**pdf))
    assert row(pinned)["status"] == "queued"
    launch("device",["runner.py",device_file],CRAFTING_TABLE_MINIMAX_KEY="fixture-node",CRAFTING_TABLE_DEEPSEEK_KEY="fixture-node")
    node_pdf = completed(pinned)
    assert node_pdf["target"] == "test-node" and png_files(node_pdf) == originals
    print("通过：离线指定设备上线后领取 PDF，独立执行、回传成果。",flush=True)

    config = {"default":"minimax","models":{"minimax":"fixture-mm","deepseek":"fixture-ds"}}
    call(url,"/api/config",owner,config)
    assert state()["models"] == config["models"]
    center_chat = completed(post(job("chat","中心发起推理")))
    device_chat = completed(post(job("chat","设备接续推理",provider="deepseek",conversation=center_chat["conversation"])))
    assert [r["target"] for r in (center_chat,device_chat)] == ["center","test-node"]
    assert [r["actual_model"] for r in (center_chat,device_chat)] == ["fixture-mm","fixture-ds"]
    assert [r["provider_request"] for r in (center_chat,device_chat)] == [r[0] for r in received]
    assert [r[1] for r in received] == ["Bearer fixture-center","Bearer fixture-node"]
    assert received[-1][2]["messages"] == [{"role":"user","content":"中心发起推理"},
        {"role":"assistant","content":"回执：中心发起推理"},{"role":"user","content":"设备接续推理"}]
    override = completed(post(job("chat","同一连接临时改模型",provider="minimax",model="fixture-mm-once")))
    assert (override["actual_model"],override["target"]) == ("fixture-mm-once","center")
    assert state()["default"] == "minimax" and state()["models"] == config["models"]
    failed = post(job("chat","模拟额度用尽"))
    until(lambda: row(failed)["status"] == "error")
    assert "429" in row(failed)["message"] and len(received) == 4
    assert received[-1][2]["model"] == "fixture-mm"
    print("通过：默认与单次模型选择、按能力分派、两端直连模拟模型、延续上下文、额度错误。",flush=True)

    probe = pair("probe",temp/"probe.device.json")
    test_id = post(job("chat","重复回传只记一次","probe"))
    claim = call(url,"/node/claim",probe,{"caps":["minimax"]})
    assert claim["id"] == test_id
    result = {"id":test_id,"lease":claim["lease"],"message":"唯一结果"}
    rejected(409,lambda: call(url,"/node/finish",paired,result))
    call(url,"/node/finish",probe,result)
    call(url,"/node/finish",probe,{**result,"message":"过期的第二份结果"})
    assert row(test_id)["message"] == "唯一结果" and call(url,"/node/claim",probe,{"caps":["minimax"]}) is None

    interrupted = post(job("chat","断开中心后回传","test-node",provider="deepseek"))
    assert reached.wait(15)
    stop(center)
    release.set()
    until(lambda: (temp/"test-node.device.outbox"/(interrupted+".json")).exists())
    start_center()
    recovered = completed(interrupted)
    assert recovered["provider_request"] == received[-1][0] and len(received) == 5
    assert recovered["model"] == "fixture-ds" and recovered["actual_model"] == ""
    assert png_files(row(first["id"])) == originals
    print("通过：执行端越权回传被拒、重复回传只生效一次、中心重启后补传且未重复推理。",flush=True)

    def call_owner(path,body=None,**options):
        return call(url,path,owner,body,**options)
    def node_post(action,headers,body):
        return call(url,"/node/"+action,headers,body)
    project_checks.exercise(call_owner,node_post,rejected,post,job,completed,probe,paired,FIXTURE)

    if args.browser_python:
        argv = [str(args.browser_python.resolve()),str(PROTOTYPE/"tests"/"browser_smoke.py"),url,str(key_path),str(FIXTURE),str(closed_flag)]
        if args.browser_exe:
            argv.extend(["--browser-exe",str(args.browser_exe.resolve())])
        if args.screens:
            argv.extend(["--screens",str(args.screens.resolve())])
        subprocess.run(argv,cwd=PROTOTYPE,env=base_env,check=True,timeout=85)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--work",type=Path,help="临时测试目录存放处")
    ap.add_argument("--browser-python",type=Path,help="可选，已安装 Playwright 的 Python")
    ap.add_argument("--browser-exe",type=Path,help="可选，本机 Chromium 或 Edge")
    ap.add_argument("--screens",type=Path,help="可选，浏览器测试画面输出目录")
    args = ap.parse_args()
    if args.work:
        args.work.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.work) as folder, ExitStack() as stack:
        run(Path(folder).resolve(),args,stack)
