"""Exercise the Windows worker with native cmd, installed Edge and the user-window tool contract."""
import argparse
from base64 import b64decode
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import urlencode, urlparse
from uuid import uuid4

from native_e2e import CENTER_BIN, WORKER_BIN, HIDDEN, ModelFixture, api, fixture_environment, free_port, healthy, stop, until

NATIVE = "000000000000000000000001"
MARKER = b"authorized local download\n"
NOTE = "只在授权目录内"
PS_CASE = "核对 Windows PowerShell 和桌面窗口授权。"
REDIRECT_CASE = "读取这个测试网页"
STOP_CASE = "停止一个 Windows 原生命令"
COMMAND = "@echo Windows-native\r\n@echo " + NOTE + "\r\n@echo %CD%\r\n@exit /b 7\r\n"


class LocalFixture(ModelFixture):
    def do_GET(self):
        path = urlparse(self.path).path
        if path == "/sample":
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", 'attachment; filename="sample.txt"')
            self.end_headers()
            self.wfile.write(MARKER)
            return
        if path == "/redirect":
            self.send_response(302)
            self.send_header("Location", self.server.unrelated_url)
            self.end_headers()
            return
        if path == "/demo":
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(b"""<!doctype html><title>Windows Browser Fixture</title>
<h1>Windows Browser Fixture</h1><label>Name <input aria-label="Name" id="name"></label>
<button onclick="document.querySelector('#output').textContent=document.querySelector('#name').value">Show name</button>
<output id="output"></output><a download href="/sample">Download sample</a>""")
            return
        super().do_GET()

    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        first = max(i for i, message in enumerate(messages) if message["role"] == "user")
        results = [json.loads(message["content"])
                   for message in messages[first:] if message["role"] == "tool"]
        tools = {value["function"]["name"] for value in body["tools"]}
        assert {"workspace_list", "workspace_run", "workspace_desktop"} <= tools
        if messages[first]["content"] == PS_CASE:
            assert "workspace_browser" not in tools
            if not results:
                self.tool(body, "workspace_run", {
                    "command": "Write-Output 'PowerShell 已执行'; Set-Content -Encoding UTF8 ps-result.txt '已写入'",
                    "shell": "powershell",
                })
            elif len(results) == 1:
                assert results[0]["exit_code"] == 0 and "PowerShell 已执行" in results[0]["stdout"], results
                self.tool(body, "workspace_desktop", {"action": "read"})
            elif len(results) == 2:
                assert "先让 Windows 用户选择" in results[1]["error"], results
                self.tool(body, "workspace_read", {"path": "ps-result.txt"})
            else:
                assert "已写入" in results[2]["text"], results
                self.reply(body, {"role": "assistant", "content": "PowerShell 已运行，桌面工具要求本机选择窗口。"})
            return
        if messages[first]["content"] == STOP_CASE:
            assert not results
            self.tool(body, "workspace_run", {
                "command": "Set-Content -LiteralPath started.txt ok; Start-Sleep -Seconds 8; Set-Content -LiteralPath late.txt bad",
                "shell": "powershell",
            })
            return
        assert "workspace_browser" in tools
        if messages[first]["content"].startswith(REDIRECT_CASE):
            if not results:
                self.tool(body, "workspace_browser", {"action": "open",
                    "url": self.server.page_url.replace("/demo", "/redirect")})
            else:
                assert len(results) == 1 and "超出本轮授权地址" in results[0]["error"], results
                self.reply(body, {"role": "assistant", "content": "已停止读取跳转后的网页。"})
            return
        index = len(results)
        if index == 0:
            self.tool(body, "workspace_write", {"path": "report.cmd", "text": COMMAND})
        elif index == 1:
            assert results[0]["saved"], results
            self.tool(body, "workspace_run", {"command": "cmd.exe /d /c report.cmd"})
        elif index == 2:
            assert results[-1]["exit_code"] == 7 and NOTE in results[-1]["stdout"], results
            self.server.workspace = Path(results[-1]["stdout"].splitlines()[-1])
            assert (self.server.workspace / "report.cmd").is_file()
            self.tool(body, "workspace_run", {"command": 'type "' + str(self.server.unrelated_file) + '"'})
        elif index == 3:
            assert results[-1]["exit_code"] != 0, results
            assert "outside-fixture" not in results[-1]["stdout"], results
            self.tool(body, "workspace_browser", {"action": "open", "url": "http://127.0.0.2:1/"})
        elif index == 4:
            assert "地址范围" in results[-1]["error"], results
            self.tool(body, "workspace_browser", {"action": "open", "url": self.server.page_url})
        elif index in (5, 6, 7):
            last = results[-1]
            assert last["title"] == "Windows Browser Fixture", last
            action, label = {5: ("fill", "Name"), 6: ("click", "Show name"), 7: ("download", "Download sample")}[index]
            if index == 7:
                assert "本机浏览器" in last["text"], last
                self.server.browser_clicked.set()
                assert self.server.continue_browser.wait(12)
            ref = next(row["ref"] for row in last["controls"] if row["label"] == label)
            self.tool(body, "workspace_browser", dict(action=action, ref=ref, revision=last["revision"],
                                                        text="本机浏览器", filename="download.txt"))
        elif index == 8:
            assert results[-1]["download"] == "download.txt", results
            self.tool(body, "workspace_read", {"path": "download.txt"})
        else:
            assert index == 9 and results[-1]["text"] == MARKER.decode("utf-8"), results
            self.reply(body, {"role": "assistant", "content": "Windows 原生命令已返回，Edge 已操作网页并下载文件。"})

    def tool(self, body, name, args):
        self.reply(body, {"role": "assistant", "content": None, "tool_calls": [
            {"type": "function", "id": uuid4().hex, "function": {
                "name": name, "arguments": json.dumps(args, ensure_ascii=False)
            }}
        ]})

    def reply(self, body, message):
        self.json_response(200, {"id": "windows-native-fixture", "model": body["model"],
                                 "choices": [{"message": message}]})


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    options = parser.parse_args()
    assert os.name == "nt", "This workflow uses Windows AppContainer and the locally installed Edge."
    with tempfile.TemporaryDirectory(prefix="ct-windows-tools-") as temp:
        root = Path(temp)
        data = root / "hub"
        prefix = f"http://127.0.0.1:{free_port()}"
        environment = fixture_environment()
        environment["CRAFTING_TABLE_WORKSPACE_WSL"] = "ws-test-no-wsl"
        procs = []
        with ThreadingHTTPServer(("127.0.0.1", 0), LocalFixture) as model, (root / "process.log").open("ab") as log:
            threading.Thread(target=model.serve_forever, daemon=True).start()
            endpoint = f"http://127.0.0.1:{model.server_port}"
            model.page_url = endpoint + "/demo"
            model.unrelated_url = f"http://localhost:{model.server_port}/demo"
            model.unrelated_file = root / "outside-fixture.txt"
            model.unrelated_file.write_text("outside-fixture\n", encoding="utf-8")
            model.browser_clicked = threading.Event()
            model.continue_browser = threading.Event()
            environment.update(CRAFTING_TABLE_DEEPSEEK_KEY="local-fixture-only",
                               CRAFTING_TABLE_DEEPSEEK_ENDPOINT=endpoint + "/v1/chat/completions")
            def spawn(*args):
                procs.append(subprocess.Popen(args, env=environment, stdout=log, stderr=log, creationflags=HIDDEN))

            try:
                spawn(options.center.resolve(), "--data", data, "serve", "--port", prefix.rsplit(":", 1)[1])
                until(lambda: healthy(prefix))
                owner = (data / "owner.key").read_text().strip()
                api(prefix, "/api/config", owner, {"default": "deepseek", "models": {"deepseek": "deepseek-flash"}})
                pair = data / "windows.device.json"
                subprocess.run([options.center.resolve(), "--data", data, "pair", "windows",
                                "--server", prefix, "--out", pair], env=environment,
                               stdout=log, stderr=log, check=True, creationflags=HIDDEN)
                spawn(options.worker.resolve(), pair)
                state = lambda: api(prefix, "/api/state", owner)
                until(lambda: next((dev for dev in state()["devices"] if dev["id"] == "windows" and dev["online"]
                                    and f"workspace:{NATIVE}:当前对话" in dev["caps"]), None))
                task = str(uuid4())
                api(prefix, "/api/jobs", owner, {"id": task, "kind": "chat", "target": "windows",
                                                "workspace_id": NATIVE,
                                                "prompt": f"运行批处理，并操作此页面 {model.page_url} 下载样本。"})
                activity_path = f"/api/conversations/{task}/activity"
                def clicked_window():
                    snapshot = api(prefix, activity_path, owner)
                    windows = snapshot["windows"]
                    return snapshot if windows and windows[0]["action"] == "click" else None

                try:
                    assert model.browser_clicked.wait(55)
                    snapshot = until(clicked_window, 8)
                    window = snapshot["windows"][0]
                    assert window["status"] == "running" and window["kind"] == "browser", window
                    assert window["title"] == "Windows Browser Fixture" and window["device"] == "windows", window
                    assert all(0 <= value <= 999 for value in window["pointer"].values()), window
                    jpeg = b64decode(snapshot["jpeg"], validate=True)
                    assert jpeg.startswith(b"\xff\xd8") and jpeg.endswith(b"\xff\xd9") and len(jpeg) < 384 * 1024
                    version = urlencode({"view": window["id"], "revision": window["revision"]})
                    assert api(prefix, f"{activity_path}?{version}", owner)["jpeg"] is None
                    assert not api(prefix, f"/api/conversations/{uuid4()}/activity", owner)["windows"]
                    try:
                        api(prefix, activity_path)
                    except HTTPError as error:
                        assert error.code == 401, error
                    else:
                        raise AssertionError("An unauthenticated reader saw an execution window")
                    print("PASS authenticated execution viewer follows an active Edge click with JPEG and pointer")
                finally:
                    model.continue_browser.set()
                try:
                    result = until(lambda: next((job for job in state()["jobs"]
                                      if job["id"] == task and job["status"] in ("done", "error")), None), 70)
                except AssertionError as error:
                    raise AssertionError((state()["jobs"], (root / "process.log").read_text(errors="replace"))) from error
                assert result["status"] == "done", (result, (root / "process.log").read_text(errors="replace"))
                assert result["target"] == result["request_node"] == "windows", result
                assert "Windows-native" in result["workspace_log"] and "退出码 7" in result["workspace_log"], result
                assert "浏览器下载 download.txt" in result["workspace_log"], result
                assert api(prefix, activity_path, owner)["windows"][0]["status"] == "done"
                print("PASS Windows native batch and isolated workspace; Edge navigation, control operations and download in the same chat")
                project = str(uuid4())
                api(prefix, "/api/projects", owner, {"id": project, "name": "Windows 工作目录验收"})
                api(prefix, f"/api/conversations/{task}/project", owner, {"project": project})
                ps_id = str(uuid4())
                api(prefix, "/api/jobs", owner, {"id": ps_id, "kind": "chat", "target": "windows",
                    "conversation": task, "workspace_id": NATIVE, "prompt": PS_CASE})
                result = until(lambda: next((job for job in state()["jobs"]
                                    if job["id"] == ps_id and job["status"] in ("done", "error")), None), 65)
                assert result["status"] == "done" and "PowerShell 已执行" in result["workspace_log"], result
                assert "已写入" in (model.workspace / "ps-result.txt").read_text(encoding="utf-8-sig")
                print("PASS Windows PowerShell, desktop window authorization and the same directory after moving the chat")
                redirect_id = str(uuid4())
                api(prefix, "/api/jobs", owner, {"id": redirect_id, "kind": "chat", "target": "windows",
                    "conversation": task, "workspace_id": NATIVE,
                    "prompt": f"{REDIRECT_CASE} {endpoint}/redirect"})
                result = until(lambda: next((job for job in state()["jobs"]
                                    if job["id"] == redirect_id and job["status"] in ("done", "error")), None), 45)
                assert result["status"] == "done", result
                print("PASS browser tool checks the document origin after a redirect")
                stop_id = str(uuid4())
                api(prefix, "/api/jobs", owner, {"id": stop_id, "kind": "chat", "target": "windows",
                    "conversation": task, "workspace_id": NATIVE, "prompt": STOP_CASE})
                until(lambda: (model.workspace / "started.txt").is_file())
                stopping = time.monotonic()
                api(prefix, f"/api/jobs/{stop_id}/stop", owner, {})
                result = until(lambda: next((job for job in state()["jobs"]
                                    if job["id"] == stop_id and job.get("workspace_log")), None), 15)
                assert result["status"] == "stopped" and "已停止命令" in result["workspace_log"], result
                time.sleep(max(0, 9 - (time.monotonic() - stopping)))
                assert not (model.workspace / "late.txt").exists(), result
                print("PASS stopping a reply halts the native PowerShell process before a delayed write")
            finally:
                for proc in reversed(procs):
                    stop(proc)
                model.shutdown()


if __name__ == "__main__":
    main()
