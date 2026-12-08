"""Exercise split uploads and permission-scoped attachment reads with release binaries."""

import base64
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import threading
from http.server import ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request
from uuid import uuid4

from native_e2e import (
    CENTER_BIN, WORKER_BIN, HIDDEN, HTTP, ModelFixture,
    api, fixture_environment, free_port, healthy, stop, until,
)


PREVIEW = base64.b64decode(
    "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/"
    "2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wAARCAAgAEADASIAAhEBAxEB"
    "/8QAFQABAQAAAAAAAAAAAAAAAAAAAAb/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFgEBAQEAAAAAAAAAAAAAAAAAAAYH/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/"
    "aAAwDAQACEQMRAD8AhwGko0AAAAAAAAAAAAAB/9k="
)
ORIGINAL = PREVIEW[:2] + b"\xff\xef" + (4098).to_bytes(2, "big") + b"x" * 4096 + PREVIEW[2:]
PAGE_ONE = "FIRST-PAGE-471"
PAGE_TWO = "SECOND-PAGE-982"


def build_pdf(second_page):
    def stream(value):
        contents = f"BT /F1 24 Tf 30 75 Td ({value}) Tj ET".encode()
        return f"<< /Length {len(contents)} >>\nstream\n".encode() + contents + b"\nendstream"

    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        *[f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 220 150] /Resources "
          f"<< /Font << /F1 7 0 R >> >> /Contents {i} 0 R >>".encode() for i in (5, 6)],
        stream(PAGE_ONE), stream(second_page),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    data = b"%PDF-1.4\n"
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data += f"{index} 0 obj\n".encode() + obj + b"\nendobj\n"
    xref = f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n"
    xref += "".join(f"{offset:010d} 00000 n \n" for offset in offsets)
    trailer = f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{len(data)}\n%%EOF\n"
    return data + (xref + trailer).encode()


class AttachmentFixture(ModelFixture):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        message = messages[-1]
        if isinstance(message["content"], list):
            if message["role"] == "tool":
                assert message["tool_call_id"] == "zoom"
                data = message["content"][1]["image_url"]["url"].split(",")[1]
                assert base64.b64decode(data).startswith(b"\xff\xd8")
                self.answer("原图局部已读")
                return
            preview = message["content"][1]["image_url"]["url"].split(",")[1]
            assert base64.b64decode(preview) == PREVIEW
            assert body["stream"]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.sse({"reasoning_content": "原图到达之前开始思考"})
            assert self.server.original_ready.wait(20)
            attachment = message["content"][0]["text"].split()[-1]
            self.sse({"tool_calls": [{
                "index": 0, "id": "zoom", "type": "function",
                "function": {"name": "read_attachment", "arguments": json.dumps({
                    "id": attachment, "region": [0, 0, 500, 1000],
                })},
            }]}, "tool_calls")
            self.wfile.write(b"data: [DONE]\n\n")
            return
        if message["role"] == "tool":
            result = json.loads(message["content"])
            if message["tool_call_id"] == "reject":
                assert not result.get("text") and result.get("error")
                self.answer("越权读取被拒绝")
            else:
                assert result["page"] == 2 and PAGE_TWO in result["text"]
                assert PAGE_ONE not in result["text"]
                self.answer("已读取第二页")
            return
        assert PAGE_TWO not in json.dumps(messages)
        command, attachment = message["content"].split()
        assert "read_attachment" in {tool["function"]["name"] for tool in body["tools"]}
        self.json_response(200, {"choices":[{"message":{"role":"assistant","tool_calls":[{
            "id":command, "type":"function", "function":{"name":"read_attachment",
                "arguments":json.dumps({"id":attachment,"page":2})},
        }]}}]})

    def sse(self, delta, finish=None):
        frame = {"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
        self.wfile.write(b"data: " + json.dumps(frame, ensure_ascii=False).encode() + b"\n\n")
        self.wfile.flush()

    def answer(self, text):
        self.json_response(200, {"choices": [{"message": {"content": text}}]})


def run():
    url = f"http://127.0.0.1:{free_port()}"
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 0), AttachmentFixture) as fixture:
        fixture.original_ready = threading.Event()
        listener = threading.Thread(target=fixture.serve_forever, daemon=True)
        listener.start()
        root = Path(directory)
        state = root / "center"
        config = root / "pair.json"
        env = fixture_environment()
        env.update(CRAFTING_TABLE_DEEPSEEK_KEY="attachment-fixture",
                   CRAFTING_TABLE_DEEPSEEK_ENDPOINT=f"http://127.0.0.1:{fixture.server_port}")
        center = subprocess.Popen([str(CENTER_BIN), "--data", str(state), "serve",
                                   "--port", url.rsplit(":", 1)[-1]], env=env, creationflags=HIDDEN)
        worker = None
        try:
            until(lambda: healthy(url))
            owner = (state / "owner.key").read_text().strip()
            subprocess.run([str(CENTER_BIN), "--data", str(state), "pair", "center", "--server", url,
                            "--out", str(config)], env=env, capture_output=True, check=True)
            worker = subprocess.Popen([str(WORKER_BIN), str(config)], env=env, creationflags=HIDDEN)
            snapshot = lambda: api(url, "/api/state", owner)
            until(lambda: any(node["id"] == "center" and "deepseek" in node["caps"] for node in snapshot()["devices"]))

            def submit(job, prompt, **fields):
                body = dict(id=job, kind="chat", prompt=prompt, provider="deepseek", model="deepseek-flash", **fields)
                return api(url, "/api/jobs", owner, body)

            def row(job):
                return next(r for r in snapshot()["jobs"] if r["id"] == job)

            def wait_message(job, expected):
                until(lambda: row(job)["status"] in {"done", "error"})
                assert row(job)["message"] == expected, row(job)

            photo = str(uuid4())
            prompt = f"photo {photo}"
            payload = {"name":"upload.jpg","data":base64.b64encode(PREVIEW).decode(),
                       "original":{"sha":hashlib.sha256(ORIGINAL).hexdigest(),"bytes":len(ORIGINAL)}}
            submit(photo, prompt, attachment=payload)
            assert row(photo)["attachment_pending"]

            def first_thought():
                return any(change["id"] == photo and "思考" in change.get("reasoning", "")
                           for change in api(url, "/api/replies", owner)["changes"])

            until(first_thought)
            assert row(photo)["attachment_pending"]
            try:
                api(url, f"/api/jobs/{photo}/attachment", owner, raw=True)
            except HTTPError as exc:
                assert exc.code == 409
            else:
                raise AssertionError("preview was served as the original")

            def original(data):
                return HTTP.open(Request(f"{url}/api/jobs/{photo}/attachment/content", data,
                    {"Authorization":f"Bearer {owner}", "Content-Type":"application/octet-stream"}, method="PUT"))

            try:
                original(ORIGINAL[:-1] + b"x")
            except HTTPError as exc:
                assert exc.code == 409
            else:
                raise AssertionError("incorrect original digest accepted")
            submit(photo, prompt, attachment=payload)
            for _ in range(2):
                with original(ORIGINAL) as response:
                    assert response.status == 204
            assert not row(photo)["attachment_pending"]
            assert api(url, f"/api/jobs/{photo}/attachment", owner, raw=True) == ORIGINAL
            fixture.original_ready.set()
            wait_message(photo, "原图局部已读")

            document = str(uuid4())
            file = build_pdf(PAGE_TWO)
            submit(document, f"page {document}", attachment={"name":"manual.pdf","data":base64.b64encode(file).decode()})
            wait_message(document, "已读取第二页")

            project, material = str(uuid4()), str(uuid4())
            api(url, "/api/projects", owner, {"id":project,"name":"附件验收"})
            library = f"/api/projects/{project}/materials"
            api(url, library, owner, {"id":material,"action":"upload","name":"manual.pdf","data":base64.b64encode(file).decode()})
            api(url, library, owner, {"id":material,"revision":1,"action":"replace","name":"manual.pdf",
                                     "data":base64.b64encode(build_pdf("REPLACED-PAGE")).decode()})
            reference = str(uuid4())
            submit(reference, f"ref {material}", project=project,
                   references=[{"kind":"material","id":material,"revision":1,"excerpt":""}])
            wait_message(reference, "已读取第二页")
            assert len(snapshot()["materials"]) == 1

            forbidden = str(uuid4())
            submit(forbidden, f"reject {material}", conversation=document)
            wait_message(forbidden, "越权读取被拒绝")
            print("PASS thought preceded original, original hash and retry, image crop, PDF page, pinned project reference, lease scope")
        finally:
            fixture.original_ready.set()
            stop(worker)
            stop(center)
            fixture.shutdown()
            listener.join()


if __name__ == "__main__":
    run()
