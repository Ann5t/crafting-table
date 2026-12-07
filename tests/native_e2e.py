"""Exercise release binaries against one another. All data and model replies are local fixtures."""
import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
HTTP = build_opener(ProxyHandler({}))
HIDDEN = getattr(subprocess, "CREATE_NO_WINDOW", 0)
BIN_SUFFIX = ".exe" if os.name == "nt" else ""
CENTER_BIN = ROOT / "target" / "release" / f"crafting-table-center{BIN_SUFFIX}"
WORKER_BIN = ROOT / "target" / "release" / f"crafting-table-worker{BIN_SUFFIX}"


def fixture_environment():
    environment = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("CRAFTING_TABLE_", "ANTOU_", "NEXUS_"))
    }
    poppler = os.getenv("CRAFTING_TABLE_POPPLER_BIN")
    if poppler is None:
        poppler = os.getenv("ANTOU_POPPLER_BIN")
    if poppler is not None:
        environment["CRAFTING_TABLE_POPPLER_BIN"] = poppler
    return environment


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def api(url, path, token=None, payload=None, raw=False):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    data = json.dumps(payload, ensure_ascii=False).encode() if payload is not None else None
    with HTTP.open(Request(url + path, data, headers), timeout=10) as res:
        result = res.read()
        return result if raw else json.loads(result)


def healthy(url):
    return api(url, "/api/health") == {"service": "crafting-table", "protocol": 1, "ok": True}


def until(call, seconds=25):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            result = call()
            if result:
                return result
        except (OSError, ValueError):
            pass
        time.sleep(0.1)
    raise AssertionError("测试条件未在时限内达到")


def stop(proc):
    if proc and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(6)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


class ModelFixture(BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert body["messages"][-1]["role"] in ("user", "tool")
        self.server.requests.append(body)
        reply = {"id": "fixture-receipt", "model": body["model"], "choices": [
            {"message": {"role": "assistant", "content": "已收到本地测试提问"}}]}
        data = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--center", default=CENTER_BIN, type=Path)
    parser.add_argument("--worker", default=WORKER_BIN, type=Path)
    parser.add_argument("--nexus", type=Path)
    parser.add_argument("--work-dir", type=Path, help="Parent directory for a disposable integration environment")
    args = parser.parse_args()
    center_bin, worker_bin = map(lambda x: str(x.resolve()), (args.center, args.worker))
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    with tempfile.TemporaryDirectory(dir=args.work_dir) as td, ThreadingHTTPServer(("127.0.0.1", 0), ModelFixture) as fixture:
        root = Path(td).resolve()
        data_dir = root / "state"
        environment = fixture_environment()
        environment.update(CRAFTING_TABLE_DEEPSEEK_KEY="local-fixture-only",
                           CRAFTING_TABLE_DEEPSEEK_ENDPOINT=f"http://127.0.0.1:{fixture.server_port}/v1/chat/completions")
        fixture.requests = []
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        procs = []

        def start(*cmd, env=None, cwd=None):
            proc = subprocess.Popen(cmd, cwd=cwd or root, env=env or environment,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=HIDDEN)
            procs.append(proc)
            return proc

        def launch_center():
            proc = start(center_bin, "--data", str(data_dir), "serve", "--port", str(port))
            until(lambda: healthy(url))
            return proc

        try:
            hub = launch_center()
            owner = (data_dir / "owner.key").read_text().strip()
            try:
                api(url, "/api/state", "invalid")
            except HTTPError as exc:
                assert exc.code == 401
            else:
                raise AssertionError("无效管理凭据竟能读取状态")
            state = lambda: api(url, "/api/state", owner)
            initial = state()
            project = str(uuid4())
            query = "/api/state?" + urlencode({"cursor": initial["cursor"]})
            assert api(url, query, owner) == {"cursor": initial["cursor"], "patch": {}}
            assert api(url, "/api/state?cursor=invalid", owner) == initial
            api(url, "/api/projects", owner, {"id": project, "name": "跨端验收"})
            changed = api(url, query, owner)
            assert set(changed["patch"]) == {"projects"}
            assert [p["id"] for p in changed["patch"]["projects"]] == [project]
            assert changed["cursor"] == state()["cursor"] != initial["cursor"]
            node_cfg = root / "local-device.json"
            subprocess.run([center_bin, "--data", str(data_dir), "pair", "center", "--server", url, "--out",
                            str(node_cfg)], check=True, env=environment, capture_output=True)
            start(worker_bin, str(node_cfg))
            until(lambda: any(d["id"] == "center" and "pdf" in d["caps"] for d in state()["devices"]))
            pi_cfg = root / "pi-device.json"
            subprocess.run([center_bin, "--data", str(data_dir), "pair", "rpi4b", "--server", url,
                            "--out", str(pi_cfg)], check=True, env=environment, capture_output=True)
            pi_environment = environment.copy()
            del pi_environment["CRAFTING_TABLE_DEEPSEEK_KEY"]
            pi = start(worker_bin, str(pi_cfg), env=pi_environment)
            until(lambda: any(d["id"] == "rpi4b" and "pdf" in d["caps"] and "deepseek" not in d["caps"]
                              for d in state()["devices"]))
            note = "样本 A，版本一。".encode()
            mat_api = f"/api/projects/{project}/materials"
            api(url, f"/api/projects/{project}/watches", owner, {"phrase": "样本 A"})
            response = api(url, mat_api, owner, {"action": "upload", "id": str(uuid4()), "name": "原始记录.txt",
                                                  "data": base64.b64encode(note).decode()})
            material = response.get("id")
            if not material:
                material = next(row["id"] for row in state()["materials"] if row.get("name") == "原始记录.txt")
            assert api(url, mat_api + "/" + material, owner, raw=True) == note
            notice, = state()["notices"]
            assert notice["material"] == material and notice["sha"] == hashlib.sha256(note).hexdigest()
            assert "样本 A" in notice["excerpt"]
            api(url, f"/api/notices/{notice['id']}/archive", owner, {"archived": True})
            for name, contents in [("原始记录副本.txt", note), ("无关.txt", b"unrelated material")]:
                api(url, mat_api, owner, {"action": "upload", "id": str(uuid4()), "name": name,
                                          "data": base64.b64encode(contents).decode()})
            after, = state()["notices"]
            assert after["id"] == notice["id"] and after["archived"]
            config = {"default": "deepseek", "models": {"deepseek": "fixture-model", "minimax": "fixture-mini"}}
            api(url, "/api/config", owner, config)

            def run_job(job):
                sent = api(url, "/api/jobs", owner, job)
                assert sent["id"] == job["id"]
                api(url, "/api/jobs", owner, job)
                record = until(lambda: next((j for j in state()["jobs"] if j["id"] == job["id"] and
                                             j["status"] in ("done", "error")), None), 45)
                assert record["status"] == "done", record.get("message")
                return record

            pdf = (ROOT / "tests" / "two-pages.pdf").read_bytes()
            file = {"name": "two-pages.pdf", "data": base64.b64encode(pdf).decode()}
            model_calls = len(fixture.requests)
            request = {"id": str(uuid4()), "kind": "chat", "prompt": "请把附件 PDF 逐页转成 PNG。",
                       "target": "auto", "project": project, "attachment": file}
            result = run_job(request)
            assert result["kind"] == "pdf" and len(fixture.requests) == model_calls
            assert result["target"] == "center" and result["pages"] == 2
            prefix = "用树莓派把这份 PDF 逐页转成 PNG"
            suffix = "把这份 PDF 逐页转成 PNG，用树莓派执行。"
            for prompt in [prefix, suffix]:
                remote = run_job({**request, "id": str(uuid4()), "prompt": prompt})
                assert remote["kind"] == "pdf" and remote["target"] == "rpi4b" and remote["pages"] == 2
                assert remote["result_sha256"] == result["result_sha256"]
            manual = run_job({**request, "id": str(uuid4()), "prompt": suffix, "target": "center"})
            assert manual["kind"] == "pdf" and manual["target"] == "center"
            assert manual["result_sha256"] == result["result_sha256"]

            for prompt, options, status, guidance in [
                ("用电脑把附件逐页转成 PNG", {}, 404, "未登记"),
                ("概括这份 PDF，用电脑执行。", {"provider": "deepseek"}, 404, "未登记"),
                ("在树莓派上概括这份 PDF。", {}, 409, "无法使用所选模型连接"),
                ("概括这份 PDF，用树莓派执行。", {}, 409, "无法使用所选模型连接"),
                (suffix, {"provider": "deepseek"}, 409, "无法使用所选模型连接"),
                ("把这份 PDF 逐页转成 PNG，用中心或树莓派执行。", {}, 409, "任务选项"),
                (prefix + "，用中心执行。", {}, 409, "任务选项"),
            ]:
                rejected_id = str(uuid4())
                try:
                    api(url, "/api/jobs", owner, {**request, "id": rejected_id, "prompt": prompt, **options})
                except HTTPError as exc:
                    message = json.load(exc)["error"]
                    assert exc.code == status and guidance in message, (prompt, status, message)
                else:
                    raise AssertionError(f"accepted unresolved device direction: {prompt}")
                assert all(job["id"] != rejected_id for job in state()["jobs"])
            assert len(fixture.requests) == model_calls
            assert api(url, f"/api/jobs/{result['id']}/attachment", owner, raw=True) == pdf
            legacy_request = {"id": str(uuid4()), "kind": "pdf", "prompt": "转图片", "target": "center",
                              "project": project, "filename": file["name"], "pdf": file["data"]}
            legacy_pdf = run_job(legacy_request)
            assert legacy_pdf["pages"] == 2
            try:
                api(url, "/api/jobs", owner, {**request, "id": str(uuid4()), "attachment": {
                    "name": "invalid.pdf", "data": base64.b64encode(b"not a PDF").decode(),
                }})
            except HTTPError as exc:
                assert exc.code == 400
            else:
                raise AssertionError("an invalid PDF was accepted for page conversion")
            for prompt in [
                "概括这个 PDF，解释如何逐页转成 PNG",
                "解释「把 PDF 转成 PNG，用树莓派执行。」",
                "用中心极限定理解释这份 PDF。",
            ]:
                reading = run_job({**request, "id": str(uuid4()), "prompt": prompt})
                assert reading["kind"] == "chat" and reading["target"] == "center"
                assert fixture.requests[-1]["messages"][-1]["content"].startswith(prompt)
                assert api(url, f"/api/jobs/{reading['id']}/attachment", owner, raw=True) == pdf
            assert len(fixture.requests) == model_calls + 3

            stop(pi)
            start(worker_bin, str(pi_cfg))
            until(lambda: any(d["id"] == "rpi4b" and "deepseek" in d["caps"] for d in state()["devices"]))
            prompt = "概括这份 PDF，用树莓派执行。"
            reading = run_job({**request, "id": str(uuid4()), "prompt": prompt})
            assert reading["kind"] == "chat" and reading["request_node"] == reading["target"] == "rpi4b"
            assert reading["provider_request"] == "fixture-receipt"
            assert fixture.requests[-1]["messages"][-1]["content"].startswith(prompt)
            assert len(fixture.requests) == model_calls + 4
            print("PASS attachment device directions, with zero model calls for conversions and rejected routes")
            archive_path = "/api/artifacts/" + result["id"] + "/pages.zip"
            archive = api(url, archive_path, owner, raw=True)
            with ZipFile(io.BytesIO(archive)) as z:
                assert z.namelist() == ["page-0001.png", "page-0002.png"]
                for page in z.namelist():
                    image = z.read(page)
                    assert image[:8] == bytes.fromhex("89504e470d0a1a0a")
                    assert (int.from_bytes(image[16:20], "big"), int.from_bytes(image[20:24], "big")) == (440, 320)
                    assert image == api(url, "/api/artifacts/" + result["id"] + "/" + page, owner, raw=True)
                assert z.read(z.namelist()[0]) != z.read(z.namelist()[1])
            chat = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "复查样本 A", "target": "center",
                            "project": project, "provider": "deepseek"})
            assert chat["actual_model"] == "fixture-model" and chat["provider_request"] == "fixture-receipt"
            archive_chat = f"/api/conversations/{chat['conversation']}/archive"
            api(url, archive_chat, owner, {"archived": True})
            stop(hub)
            launch_center()
            assert hashlib.sha256(api(url, archive_path, owner, raw=True)).digest() == hashlib.sha256(archive).digest()
            assert len([item for item in state()["jobs"] if item["id"] == result["id"]]) == 1
            hits = api(url, "/api/search?" + urlencode({"q": "样本 A", "project": project}), owner)["results"]
            assert {hit["kind"] for hit in hits} == {"chat", "notice", "material"}
            assert any(hit["id"] == chat["id"] and hit["archived"] for hit in hits)
            assert any(hit["id"] == notice["id"] and hit["sha"] == notice["sha"] for hit in hits)
            api(url, archive_chat, owner, {"archived": False})
            assert not next(c for c in state()["conversations"] if c["id"] == chat["conversation"])["archived"]
            print("PASS native center/worker: authentication, project materials, PDF pages and ZIP, model fixture, durable restart and idempotency")
            print("PASS native history and Dot: scoped search, source digest, duplicate filtering and archive/restore after restart")
            artifact_text = "金橘计划的校验标记是雪山四十七。"
            attachment = artifact_text.encode("utf-8")
            attached = run_job({
                "id": str(uuid4()), "kind": "chat", "prompt": "从附件读取校验标记",
                "target": "center", "provider": "deepseek", "attachment": {
                    "name": "项目笔记.txt", "data": base64.b64encode(attachment).decode(),
                },
            })
            assert attached["project"] is None and attached["filename"] == "项目笔记.txt"
            assert attached["attachment_sha256"] == hashlib.sha256(attachment).hexdigest()
            assert attached["attachment_text_length"] >= len(artifact_text)
            attachment_path = f"/api/jobs/{attached['id']}/attachment"
            assert api(url, attachment_path, owner, raw=True) == attachment
            try:
                api(url, attachment_path, raw=True)
            except HTTPError as error:
                assert error.code == 401
            else:
                raise AssertionError("private attachment exposed without owner authentication")
            assert artifact_text in json.dumps(fixture.requests[-1], ensure_ascii=False)
            api(url, archive_chat, owner, {"archived": True})
            other_project = str(uuid4())
            api(url, "/api/projects", owner, {"id": other_project, "name": "Reuse archived evidence"})
            query = api(url, "/api/search?" + urlencode({"q": "复查样本 A"}), owner)["results"]
            assert any(hit["id"] == chat["id"] and hit["archived"] for hit in query)
            excerpt = "已收到本地测试提问"
            reused = run_job({
                "id": str(uuid4()), "kind": "chat", "prompt": "引用已归档的结果",
                "target": "center", "project": other_project, "provider": "deepseek",
                "references": [{"kind": "chat", "id": chat["id"], "excerpt": excerpt}],
            })
            source, = reused["references"]
            assert source["id"] == chat["id"] and source["project"] == project
            assert source["excerpt"] == excerpt and source["conversation"] == chat["conversation"]
            assert excerpt in json.dumps(fixture.requests[-1], ensure_ascii=False)
            print("PASS ordinary chat attachment, authorized original download, and archived cross-project reference")
            if args.nexus:
                legacy = root / "legacy"
                legacy.mkdir()
                (legacy / "memory").mkdir()
                token = uuid4().hex
                address = free_port()
                nexus_env = {**environment, "NEXUS_TOKEN": token, "NEXUS_DB": "nexus.db",
                             "NEXUS_MEMORY": "memory", "NEXUS_HUB_BIND": "127.0.0.1:0",
                             "NEXUS_HTTP_BIND": "127.0.0.1", "NEXUS_PEERS": ""}
                start(str(args.nexus.resolve()), str(address), env=nexus_env, cwd=legacy)
                base = f"http://127.0.0.1:{address}"
                until(lambda: api(base, "/api/state", token).get("nodes"), 15)
                snapshot = subprocess.run([worker_bin, "nexus-devices", base],
                                          env={**environment, "CRAFTING_TABLE_NEXUS_TOKEN": token},
                                          check=True, capture_output=True)
                result = json.loads(snapshot.stdout)
                assert result["devices"] and result["version"] == "1.1.8"
                assert "thread" not in result and "jobs" not in result
                print("PASS Nexus 1.1.8: actual isolated release, real local node, read-only device inventory")
        finally:
            for proc in reversed(procs):
                stop(proc)
            fixture.shutdown()


if __name__ == "__main__":
    main()
