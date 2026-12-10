"""Run scoped file tools and a real Bash process through release binaries."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
from contextlib import closing, contextmanager
from http.server import ThreadingHTTPServer
from urllib.error import HTTPError
from uuid import uuid4

from native_e2e import (
    CENTER_BIN, HIDDEN, WORKER_BIN, ModelFixture, api, fixture_environment,
    free_port, healthy, stop, until,
)


TASK = "在工作目录读取 data.txt，把内容写成脚本 report.sh，运行后告诉我输出和退出状态。"
STOP = "启动用于停止验收的短命令。"
NO_EXTERNAL = "检查默认工作目录能否读到单独登记的文件。"
AUTO_DIR = "000000000000000000000001"
AUTO_WRITE = "在自动对话目录保存校验样本。"
AUTO_READ = "读取当前对话原有样本。"
AUTO_OTHER = "检查另一个对话有没有复用同样的目录。"
SCRIPT = """set -e
printf '设备输出：'; cat data.txt
printf '示例错误\\n' >&2
test ! -e /mnt/c
test ! -e ../outside.txt
test "$(wc -l < /proc/net/route)" -eq 1
printf '已完成\\n' > result.txt
exit 7
"""


class WorkspaceModel(ModelFixture):
    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        start = max(index for index, entry in enumerate(messages) if entry["role"] == "user")
        prompt = messages[start]["content"]
        results = [json.loads(entry["content"]) for entry in messages[start:] if entry["role"] == "tool"]
        offered = {tool["function"]["name"] for tool in body["tools"]}
        if prompt == NO_EXTERNAL:
            assert "workspace_read" in offered, offered
            if results:
                assert results[0]["error"]
                return self.response(body, text="默认目录里没有登记目录中的文件。")
            return self.response(body, calls=[("workspace_read", {"path": "data.txt"})])
        if prompt in (AUTO_WRITE, AUTO_READ, AUTO_OTHER):
            assert {"workspace_write", "workspace_read"} <= offered
            if not results:
                if prompt == AUTO_WRITE:
                    assert "workspace_run" in offered
                    return self.response(body, calls=[("workspace_run", {
                        "command": "printf '%s' '会话原件' > proof.txt",
                    })])
                return self.response(body, calls=[("workspace_read", {"path": "proof.txt"})])
            if prompt == AUTO_WRITE:
                assert results[0]["exit_code"] == 0, results
            elif prompt == AUTO_READ:
                assert results[0]["text"] == "会话原件"
            else:
                assert results[0]["error"]
            return self.response(body, text="自动对话目录已核对。")
        if prompt == STOP:
            assert "workspace_run" in offered
            if results:
                return self.response(body, text="停止验收结束。")
            return self.response(body, calls=[("workspace_run", {
                "command": "printf '开始\\n' > started.txt; sleep 9; printf '异常\\n' > late.txt",
            })])

        assert prompt == TASK, prompt
        assert {"workspace_list", "workspace_read", "workspace_write", "workspace_run"} <= offered, offered
        if not results:
            return self.response(body, calls=[
                ("workspace_list", {}),
                ("workspace_read", {"path": "data.txt"}),
                ("workspace_read", {"path": "../outside.txt"}),
            ])
        assert any(entry["name"] == "data.txt" for entry in results[0]["entries"])
        assert results[1]["text"] == "样本内容\n", results
        assert results[2]["error"], results
        if len(results) == 3:
            return self.response(body, calls=[("workspace_write", {"path": "report.sh", "text": SCRIPT})])
        assert results[3]["saved"] is True, results
        if len(results) == 4:
            return self.response(body, calls=[("workspace_run", {"command": 'bash "report.sh"'})])
        output = results[4]
        assert output["exit_code"] == 7, output
        assert output["stdout"] == "设备输出：样本内容\n", output
        assert output["stderr"] == "示例错误\n", output
        self.server.execution = output
        return self.response(body, text="实机脚本已运行。输出为「设备输出：样本内容」，退出码 7。")

    def response(self, body, text=None, calls=None):
        message = {"role": "assistant", "content": text}
        if calls:
            message["tool_calls"] = [
                {"type": "function", "id": f"workspace-{index}-{uuid4().hex[:8]}",
                 "function": {"name": name, "arguments": json.dumps(arguments, ensure_ascii=False)}}
                for index, (name, arguments) in enumerate(calls)
            ]
        self.json_response(200, {
            "id": "workspace-fixture-receipt", "model": body["model"],
            "choices": [{"message": message}],
        })


@contextmanager
def service(base, center, worker):
    workers = []
    environment = fixture_environment()
    distro = os.environ.get("CRAFTING_TABLE_WORKSPACE_WSL")
    if distro:
        environment["CRAFTING_TABLE_WORKSPACE_WSL"] = distro
    with ThreadingHTTPServer(("127.0.0.1", 0), WorkspaceModel) as model, (base / "services.log").open("ab") as log:
        threading.Thread(target=model.serve_forever, daemon=True).start()
        environment["CRAFTING_TABLE_DEEPSEEK_KEY"] = "local-fixture-only"
        environment["CRAFTING_TABLE_DEEPSEEK_ENDPOINT"] = f"http://127.0.0.1:{model.server_port}/v1/chat/completions"
        data = base / "private"
        workspace = base / "实机 工作目录"
        workspace.mkdir()
        (workspace / "data.txt").write_text("样本内容\n", encoding="utf-8", newline="\n")
        (base / "outside.txt").write_text("outside fixture", encoding="utf-8")
        port = free_port()
        url = f"http://127.0.0.1:{port}"

        def spawn(*args):
            process = subprocess.Popen(args, env=environment, stdout=log, stderr=log, creationflags=HIDDEN)
            workers.append(process)

        def local(*args):
            subprocess.run(args, env=environment, stdout=log, stderr=log, check=True, creationflags=HIDDEN)

        try:
            spawn(center, "--data", data, "serve", "--port", str(port))
            until(lambda: healthy(url))
            owner = (data / "owner.key").read_text().strip()
            api(url, "/api/config", owner, {"default": "deepseek", "models": {"deepseek": "deepseek-flash"}})
            for node in ("center", "test-device"):
                pair = data / f"{node}.device.json"
                local(center, "--data", data, "pair", node, "--server", url, "--out", pair)
                if node == "test-device":
                    local(worker, "workspace-add", pair, "实机验收", workspace)
                spawn(worker, pair)
            snapshot = lambda: api(url, "/api/state", owner)
            device = until(lambda: next((d for d in snapshot()["devices"] if d["id"] == "test-device"
                                         and d["online"] and any(c.startswith("workspace:") for c in d["caps"])), None))
            assert "workspace-terminal" in device["caps"], device
            capability = next(cap for cap in device["caps"] if cap.startswith("workspace:"))
            yield url, owner, capability.split(":", 2)[1], workspace, model, data
        finally:
            for process in reversed(workers):
                stop(process)
            model.shutdown()


def submit(url, owner, prompt, workspace=None, device="test-device"):
    job = {"id": str(uuid4()), "kind": "chat", "target": device, "prompt": prompt}
    if workspace:
        job["workspace_id"] = workspace
    api(url, "/api/jobs", owner, job)
    return job["id"]


def wait_job(url, owner, job_id, expected):
    result = until(lambda: next((job for job in api(url, "/api/state", owner)["jobs"]
                               if job["id"] == job_id and job["status"] in expected), None))
    return result


def verify_mcp(worker, root, private):
    ticket = private / "tool-test.json"
    log = private / "tool-test.log"
    log.touch()
    ticket.write_text(json.dumps({
        "attachments": False, "id": "test-device", "device": True,
        "workspace": {"path": str(root), "mount": None, "log": str(log)},
    }), encoding="utf-8")
    tests = [
        ("tools/list", {}),
        ("tools/call", {"name": "workspace_read", "arguments": {"path": "data.txt"}}),
        ("tools/call", {"name": "workspace_write", "arguments": {"path": "../outside.txt", "text": "blocked"}}),
    ]
    if os.name != "nt":
        (root / "outside-link").symlink_to(root.parent / "outside.txt")
        tests.append(("tools/call", {"name": "workspace_read", "arguments": {"path": "outside-link"}}))
    inp = "".join(json.dumps({"jsonrpc": "2.0", "id": index, "method": method, "params": params}) + "\n"
                  for index, (method, params) in enumerate(tests))
    process = subprocess.run([worker, "attachment-mcp", ticket], input=inp, text=True, encoding="utf-8",
                             capture_output=True, check=True, timeout=8, creationflags=HIDDEN)
    results = [json.loads(line)["result"] for line in process.stdout.splitlines()]
    assert {"workspace_list", "workspace_read", "workspace_write"} <= {
        entry["name"] for entry in results[0]["tools"]
    }
    assert "workspace_run" not in {entry["name"] for entry in results[0]["tools"]}
    assert json.loads(results[1]["content"][0]["text"])["text"] == "样本内容\n"
    assert all(failed["isError"] for failed in results[2:]), results
    print("PASS Codex MCP workspace route, with path confinement and limited grants")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--serve", type=Path, help="Keep an isolated center available for native UI verification")
    args = parser.parse_args()
    center, worker = args.center.resolve(), args.worker.resolve()
    if args.serve:
        import base64
        import time

        base = args.serve.resolve()
        base.mkdir(parents=True, exist_ok=True)
        with service(base, center, worker) as (url, owner, scope, root, model, data):
            code = {"url": url, "token": owner}
            text = "ct-connect-v1:" + base64.urlsafe_b64encode(json.dumps(code).encode()).decode().rstrip("=")
            ready = base / "ready.tmp"
            ready.write_text(json.dumps({"url": url, "code": text}), encoding="utf-8")
            ready.rename(base / "ready.json")
            while not (base / "stop").exists():
                time.sleep(0.2)
        return
    with tempfile.TemporaryDirectory(prefix="ct-workspace-") as test:
        base = Path(test)
        with service(base, center, worker) as (url, owner, scope, root, model, data):
            for device in ("center", "auto"):
                try:
                    submit(url, owner, TASK, scope, device)
                except HTTPError as error:
                    assert error.code in (400, 409), (device, error.code)
                else:
                    raise AssertionError("wrong device was able to use another device's directory")
            automatic = wait_job(url, owner, submit(url, owner, NO_EXTERNAL), {"done", "error"})
            assert automatic["status"] == "done" and automatic["workspace_id"] == AUTO_DIR, automatic
            result = wait_job(url, owner, submit(url, owner, TASK, scope), {"done", "error"})
            assert result["status"] == "done", (result, (base / "services.log").read_text(errors="replace"))
            assert result["target"] == result["request_node"] == "test-device", result
            assert "退出码 7" in result["workspace_log"], result
            assert "设备输出：样本内容" in result["workspace_log"], result
            assert (root / "report.sh").read_text(encoding="utf-8") == SCRIPT
            assert (root / "result.txt").read_text(encoding="utf-8") == "已完成\n"
            assert (base / "outside.txt").read_text(encoding="utf-8") == "outside fixture"
            print("PASS workspace selection, UTF-8 files, real Bash exit status and chat output", model.execution["elapsed_ms"], "ms")

            verify_mcp(worker, root, data)
            if os.name != "nt":
                conversation = str(uuid4())
                directory = data / "center.device.conversations" / conversation
                assert not directory.parent.exists()
                try:
                    api(url, "/api/jobs", owner, {"id": conversation, "kind": "chat", "prompt": ""})
                except HTTPError as error:
                    assert error.code == 400, error.code
                else:
                    raise AssertionError("An empty chat was accepted")
                assert not directory.parent.exists()
                api(url, "/api/jobs", owner, {
                    "id": conversation, "kind": "chat", "target": "auto", "prompt": AUTO_WRITE,
                })
                saved = wait_job(url, owner, conversation, {"done", "error"})
                assert saved["status"] == "done" and saved["workspace_id"] == AUTO_DIR, saved
                assert saved["target"] == "center", saved
                assert "退出码 0" in saved["workspace_log"], saved
                assert (directory / "proof.txt").read_text(encoding="utf-8") == "会话原件"
                project = str(uuid4())
                api(url, "/api/projects", owner, {"id": project, "name": "对话工作目录"})
                api(url, f"/api/conversations/{conversation}/project", owner, {"project": project})
                followup = str(uuid4())
                api(url, "/api/jobs", owner, {"id": followup, "kind": "chat", "target": "center",
                    "conversation": conversation, "project": project, "prompt": AUTO_READ})
                read = wait_job(url, owner, followup, {"done", "error"})
                assert read["status"] == "done", read
                second = submit(url, owner, AUTO_OTHER, device="auto")
                isolated = wait_job(url, owner, second, {"done", "error"})
                assert isolated["status"] == "done", isolated
                assert (directory.parent / second).is_dir()
                assert not (directory.parent / second / "proof.txt").exists()
                print("PASS Linux creates the default directory on first execution, reuses it after a project move, and isolates a second chat")
            import time
            job = submit(url, owner, STOP, scope)
            until(lambda: (root / "started.txt").is_file())
            before = time.monotonic()
            api(url, f"/api/jobs/{job}/stop", owner, {})
            stopped = wait_job(url, owner, job, {"stopped", "done", "error"})
            assert stopped["status"] == "stopped", stopped
            assert "正在工作目录中运行命令" not in stopped["message"], stopped
            stopped = until(lambda: next((entry for entry in api(url, "/api/state", owner)["jobs"]
                                          if entry["id"] == job and entry.get("workspace_log")), None))
            assert "已停止命令" in stopped["workspace_log"], stopped
            with closing(sqlite3.connect(data / "desk.sqlite3")) as db:
                assert db.execute("SELECT confirm_stop FROM jobs WHERE id=?", (job,)).fetchone() == (0,)
            time.sleep(max(0, 10 - (time.monotonic() - before)))
            assert not (root / "late.txt").exists(), stopped
            print("PASS stopping the reply stopped the real terminal process")


if __name__ == "__main__":
    main()
