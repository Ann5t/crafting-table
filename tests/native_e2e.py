"""Exercise release binaries against one another. All data and model replies are local fixtures."""
import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import platform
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
TOOL_CHAIN_PROMPT = "验收连续工具调用"
TOOL_CHAIN_RESULT = "已经收到十二轮工具结果。"
TOOL_CHAIN_STEPS = 12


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


def png_dimensions(data):
    return int.from_bytes(data[16:20], "big"), int.from_bytes(data[20:24], "big")


def preview(url, path, owner, longest_edge, pages):
    with HTTP.open(Request(url + path, headers={"Authorization": "Bearer " + owner}), timeout=20) as response:
        assert response.headers["Content-Type"] == "image/png"
        assert response.headers["X-Crafting-Table-Pages"] == str(pages)
        assert response.headers["Cache-Control"] == "no-store"
        image = response.read()
    assert image[:8] == bytes.fromhex("89504e470d0a1a0a")
    assert max(png_dimensions(image)) == longest_edge
    return image


def verify_material_previews(url, owner, project, pdf, first, second):
    materials = f"/api/projects/{project}/materials"

    def save(material, name, data, revision=None):
        action = "upload" if revision is None else "replace"
        body = {"action": action, "id": material, "name": name, "data": base64.b64encode(data).decode()}
        if revision is not None:
            body["revision"] = revision
        return api(url, materials, owner, body)

    pdf_id = str(uuid4())
    original = f"{materials}/{pdf_id}/versions/1"
    save(pdf_id, "复习资料.PDF", pdf)
    assert preview(url, original + "/preview/1", owner, 1600, 2) == first
    # Swap the existing PDF page references without changing object offsets.
    swapped = pdf.replace(b"/Kids [ 3 0 R 4 0 R ]", b"/Kids [ 4 0 R 3 0 R ]", 1)
    assert swapped != pdf
    assert save(pdf_id, "复习资料.PDF", swapped, revision=1)["revision"] == 2
    assert preview(url, f"{materials}/{pdf_id}/versions/2/preview/1", owner, 1600, 2) == second
    # Page navigation and download from a previously opened version stay pinned after replacement.
    assert preview(url, original + "/preview/1", owner, 1600, 2) == first
    assert preview(url, original + "/preview/2", owner, 1600, 2) == second
    thumb = preview(url, original + "/preview/2?thumbnail=true", owner, 320, 2)
    assert len(thumb) < len(second)
    w1, h1 = png_dimensions(thumb)
    w2, h2 = png_dimensions(second)
    assert abs(w1 * h2 - w2 * h1) <= max(w2, h2)
    assert api(url, original, owner, raw=True) == pdf
    assert api(url, f"{materials}/{pdf_id}/versions/2", owner, raw=True) == swapped
    image_id = str(uuid4())
    image_version = f"{materials}/{image_id}/versions/1"
    save(image_id, "预览样本.PNG", first)
    image_preview = preview(url, image_version + "/preview/1?thumbnail=true", owner, 320, 1)
    assert len(image_preview) < len(first)
    assert api(url, image_version, owner, raw=True) == first
    try:
        preview(url, image_version + "/preview/2?thumbnail=true", owner, 320, 1)
    except HTTPError as error:
        assert error.code == 404
    else:
        raise AssertionError("a single image was treated as a multipage document")
    features = set(api(url, "/api/state", owner)["features"])
    assert {"material_preview", "material_image_preview", "progressive_pdf_preview"} <= features

    def word(text):
        document = io.BytesIO()
        with ZipFile(document, "w") as package:
            package.writestr("word/document.xml", f"""
                <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
                  <w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body>
                </w:document>""")
        return document.getvalue()

    word_id = str(uuid4())
    original_word = word("复习提纲初稿")
    save(word_id, "复习提纲.docx", original_word)
    assert save(word_id, "复习提纲.docx", word("复习提纲定稿"), revision=1)["revision"] == 2
    word_version = f"{materials}/{word_id}/versions/1"
    assert api(url, word_version + "/text", owner, raw=True).decode() == "复习提纲初稿"
    assert api(url, word_version, owner, raw=True) == original_word
    assert api(url, f"{materials}/{word_id}/versions/2/text", owner, raw=True).decode() == "复习提纲定稿"
    for address, token, code in [
        (original + "/preview/1", None, 401),
        (original + "/preview/0", owner, 404),
        (original + "/preview/3", owner, 404),
        (original.replace(project, str(uuid4()), 1) + "/preview/1", owner, 404),
        (word_version + "/preview/1", owner, 404),
        (word_version + "/text", None, 401),
        (original + "/text", owner, 404),
    ]:
        try:
            api(url, address, token, raw=True)
        except HTTPError as error:
            assert error.code == code, (address, error.code)
        else:
            raise AssertionError(f"invalid project preview request succeeded: {address}")
    print("PASS current and pinned project material preview, Office text, original download and access scope")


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


def is_evidence_review(body):
    first = body["messages"][0]["content"]
    return isinstance(first, str) and first.startswith("你是 Dot 的只读证据审查")


def tools_outside_workspace(body):
    names = {tool["function"]["name"] for tool in body["tools"]}
    delegation_tools = {"spawn_agent", "wait_agents", "list_agents", "stop_agent"}
    return {name for name in names if not name.startswith("workspace_")} - delegation_tools


def execution_facts(body, device):
    heading = "\n本轮工作台执行端事实\n"
    instructions, encoded = next(message["content"].split(heading, 1)
                                 for message in body["messages"]
                                 if message["role"] == "system" and heading in message["content"])
    assert "只在用户询问设备或任务确实涉及设备时提及运行环境" in instructions
    assert "客户端和模型服务所在的系统需要另行确认" in instructions
    facts = json.loads(encoded.splitlines()[0])
    assert facts["device_id"] == device
    assert facts["os"] == ("windows" if os.name == "nt" else "linux")
    assert facts["arch"]
    if facts["os"] == "linux":
        try:
            release = platform.freedesktop_os_release()
        except OSError:
            release = {}
        if release.get("ID") == "ubuntu":
            assert facts["distribution"] == release["NAME"]
            assert facts["distribution_version"] == release["VERSION_ID"]
    return facts


class ModelFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/v1/models":
            self.json_response(404, {"error": "unknown fixture endpoint"})
        elif self.headers.get("Authorization") != "Bearer local-fixture-only":
            self.json_response(401, {"error": "credentials refused"})
        else:
            self.json_response(200, {"data": [
                {"id": "fixture/chat"},
                {"id": "fixture-image", "architecture": {"output_modalities": ["image"]}},
            ]})

    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/v1/tools/search":
            assert body == {"query": "近期 AI 产品动态", "count": 6, "need_content": True}
            self.json_response(200, {"results": [
                {"url": "https://example.org/ai-release", "title": "产品发布记录",
                 "content": "这次更新增加了无障碍键盘操作。", "date": "2026-12-10T00:00:00Z"},
                {"url": "file:///tmp/private", "title": "无效来源", "content": "不可作为网页引用。"},
            ]})
            return
        assert body["messages"][-1]["role"] in ("user", "tool")
        self.server.requests.append(body)
        prompt = body["messages"][-1]["content"]
        if isinstance(prompt, list):
            if len(prompt) == 1:
                assert prompt[0]["type"] == "image_url"
                assert "tools" not in body
                self.json_response(200, {"id": "photo-receipt", "model": body["model"], "choices": [
                    {"message": {"role": "assistant", "content": "已查看这张图片。"}},
                ]})
                return
            words, picture = prompt
            assert words["type"] == "text" and picture["type"] == "image_url"
            prompt = words["text"]
            if prompt == "验证模型拒收图片":
                self.json_response(400, {"error": {"param": "image_url", "code": "unsupported_content"}})
                return
        tool_result = body["messages"][-1].get("tool_call_id")
        if prompt == TOOL_CHAIN_PROMPT or (tool_result or "").startswith("fixture-tool-chain-"):
            rounds = int(tool_result.removeprefix("fixture-tool-chain-")) if tool_result else 0
            if rounds:
                assert json.loads(prompt)["device_id"] == "center"
            message = {"role": "assistant"}
            if rounds < TOOL_CHAIN_STEPS:
                message["tool_calls"] = [{
                    "id": f"fixture-tool-chain-{rounds + 1}", "type": "function",
                    "function": {"name": "get_device_info", "arguments": "{}"},
                }]
            elif self.server.tool_chain_waiting is not None:
                self.server.tool_chain_waiting.set()
                self.connection.settimeout(8)
                try:
                    assert self.connection.recv(1) == b""
                except ConnectionResetError:
                    pass
                self.server.tool_chain_cancelled.set()
                return
            else:
                message["content"] = TOOL_CHAIN_RESULT
            self.json_response(200, {"model": body["model"], "choices": [{"message": message}]})
            return
        if prompt == "你好":
            execution_facts(body, "center")
            self.json_response(200, {"id": "greeting-receipt", "model": body["model"], "choices": [
                {"message": {"role": "assistant", "content": "你好！有什么想聊的？"}},
            ]})
            return
        if prompt == "看看这个项目之前做过什么" or tool_result == "history-list":
            offered = {item["function"]["name"] for item in body["tools"]}
            assert "project_conversations" in offered and "find_materials" in offered
            if tool_result is None:
                calls = [("history-list", {"query": "实验码 B613"})]
            else:
                visible = json.loads(prompt)["conversations"]
                assert {entry["conversation"]: entry["archived"] for entry in visible} == self.server.project_chats
                archived = next(entry["conversation"] for entry in visible if entry["archived"])
                calls = [("history-read", {"conversation": archived}),
                         ("history-adopted", {"conversation": self.server.adopted_chat}),
                         ("history-moved-from-project", {"conversation": self.server.moved_chat}),
                         ("history-denied", {"conversation": self.server.external_chat})]
            self.json_response(200, {"model": body["model"], "choices": [{"message": {
                "role": "assistant", "tool_calls": [{
                    "id": id, "type": "function", "function": {
                        "name": "project_conversations", "arguments": json.dumps(args, ensure_ascii=False),
                    },
                } for id, args in calls],
            }}]})
            return
        if tool_result == "history-denied":
            assert json.loads(prompt)["error"]
            history = next(message for message in body["messages"] if message.get("tool_call_id") == "history-read")
            record = json.loads(history["content"])
            assert record["archived"] and "已归档的测量" in record["turns"][0]["prompt"]
            adopted = next(message for message in body["messages"] if message.get("tool_call_id") == "history-adopted")
            assert "归入项目以前" in json.loads(adopted["content"])["turns"][0]["prompt"]
            moved = next(message for message in body["messages"] if message.get("tool_call_id") == "history-moved-from-project")
            assert not json.loads(moved["content"])["turns"]
            self.json_response(200, {"id": "project-history-receipt", "model": body["model"], "choices": [
                {"message": {"role": "assistant", "content": "已读取同项目归档和普通对话。"}},
            ]})
            return
        if prompt == "继续已经归入项目的对话":
            previous = [item["content"] for item in body["messages"][:-1] if item["role"] == "user"]
            assert "实验码 B613 归入项目以前" in previous
        if prompt == "核对独立新对话的范围":
            assert all(tool["function"]["name"] != "project_conversations" for tool in body["tools"])
        if prompt == "搜索一下最新的 AI 资讯":
            execution_facts(body, "center")
            assert "web_search" in tools_outside_workspace(body)
            self.json_response(200, {"choices": [{"message": {
                "role": "assistant", "tool_calls": [{"id": "fixture-search", "type": "function",
                    "function": {"name": "web_search", "arguments": json.dumps({"query": "近期 AI 产品动态"})}}],
            }}]})
            return
        if body["messages"][-1].get("tool_call_id") == "fixture-search":
            source, = json.loads(prompt)["sources"]
            assert source["date"] == "2026-12-10T00:00:00Z"
            assert source["excerpt"] == "这次更新增加了无障碍键盘操作。"
            self.json_response(200, {"model": body["model"], "choices": [{"message": {
                "role": "assistant", "content": f"12 月 10 日的[产品发布记录]({source['url']})提到新增键盘操作。",
            }}]})
            return
        device_request = "你能访问当前设备吗？用命令行之类的确认当前是什么设备。"
        if prompt in (device_request, "验证设备工具只读取当前执行端"):
            execution_facts(body, "rpi4b")
            assert tools_outside_workspace(body) == {"get_device_info", "web_search"}, tools_outside_workspace(body)
            arguments = {} if prompt == device_request else {"device_id": "center", "command": "uname -a"}
            self.json_response(200, {"model": body["model"], "choices": [{"message": {
                "role": "assistant", "tool_calls": [{"id": "fixture-device", "type": "function",
                    "function": {"name": "get_device_info", "arguments": json.dumps(arguments)}}],
            }}]})
            return
        if body["messages"][-1].get("tool_call_id") == "fixture-device":
            report = json.loads(prompt)
            if "error" in report:
                assert set(report) == {"error"}
                answer = report["error"]
            else:
                facts = execution_facts(body, "rpi4b")
                assert {key: report.get(key) for key in facts} == facts
                answer = f"已通过设备工具核对 {report['device_id']}，系统 {report['os']}，架构 {report['arch']}。"
            self.json_response(200, {"id": "device-tool-receipt", "model": body["model"], "choices": [
                {"message": {"role": "assistant", "content": answer}},
            ]})
            return
        if prompt == "验证设备工具兼容":
            if "tools" in body:
                self.json_response(400, {"error": {"code": "tools_not_supported"}})
                return
            assert all("get_device_info" not in str(message["content"]) for message in body["messages"])
            assert all("workspace_run" not in str(message["content"]) for message in body["messages"])
            execution_facts(body, "center")
        if is_evidence_review(body):
            assert "tools" not in body and not body["stream"]
            review = json.loads(prompt)
            source = review["new_source"]
            quote = "重新安装后，目标支架合格。"
            finding = None
            if quote in source:
                finding = {"question": 0, "quote": quote, "answer": "这次重新装配的目标支架已经验收合格。"}
            elif "虚构出处测试" in source:
                finding = {"question": 0, "quote": "没有出现在文档里的引用", "answer": "不能送达的内容"}
            self.json_response(200, {"choices": [{"message": {"content": json.dumps(finding, ensure_ascii=False)}}]})
            return
        if body["messages"][-1]["role"] == "user" and "验证 Dot 读取资料 " in prompt:
            material_id = prompt.rsplit("验证 Dot 读取资料 ", 1)[1]
            assert tools_outside_workspace(body) == {
                "find_materials", "read_material", "read_attachment", "get_device_info", "web_search"
            }
            self.json_response(200, {"choices": [{"message": {"role": "assistant", "tool_calls": [{
                "id": "dot-project-read", "type": "function",
                "function": {"name": "read_material", "arguments": json.dumps({"id": material_id})},
            }]}}]})
            return
        if prompt == "从附件读取校验标记":
            file, = json.loads(body["messages"][0]["content"].splitlines()[-1])
            assert tools_outside_workspace(body) == {"read_attachment", "get_device_info", "web_search"}
            self.json_response(200, {"choices": [{"message": {"role": "assistant", "tool_calls": [{
                "id": "chat-attachment-read", "type": "function",
                "function": {"name": "read_attachment", "arguments": json.dumps({"id": file["id"]})},
            }]}}]})
            return
        if body["messages"][-1]["role"] == "user" and prompt.startswith("验证生成 Markdown 初稿"):
            assert tools_outside_workspace(body) == {
                "find_materials", "read_material", "read_attachment", "save_note", "get_device_info", "project_conversations", "web_search",
            }
            self.json_response(200, {"choices": [{"message": {"role": "assistant", "tool_calls": [{
                "id": "first-markdown-draft", "type": "function",
                "function": {"name": "save_note", "arguments": json.dumps({
                    "name": "章节初稿.md", "text": "# 章节\n\n验收标记 7319",
                })},
            }]}}]})
            return
        if prompt == "验证逐段回复":
            assert body["stream"] is True
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.server.reasoning_sent_at = time.monotonic()
            self.sse({"id": "stream-1", "model": body["model"], "choices": [
                {"index": 0, "delta": {"reasoning_content": "先核对 local-fixture-"}},
            ]})
            assert self.server.release_more_reasoning.wait(12)
            self.sse({"id": "stream-1", "model": body["model"], "choices": [
                {"index": 0, "delta": {"reasoning_content": "only 再回答"}},
            ]})
            assert self.server.release_reasoning.wait(12)
            self.server.body_sent_at = time.monotonic()
            self.sse({"id": "stream-1", "model": body["model"], "choices": [
                {"index": 0, "delta": {"content": "第一段"}},
            ]})
            assert self.server.release_stream.wait(12)
            self.sse({"id": "stream-1", "model": body["model"], "choices": [
                {"index": 0, "delta": {"content": "和第二段"}, "finish_reason": "stop"},
            ]})
            return
        if isinstance(prompt, str) and prompt.startswith("中枢并行验收 "):
            assert body["stream"] is True
            number = prompt.rsplit(" ", 1)[1]
            request_id = f"parallel-{number}"
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.sse({"id": request_id, "model": body["model"], "choices": [
                {"index": 0, "delta": {"content": f"对话 {number} 已开始"}},
            ]})
            assert self.server.release_parallel.wait(12)
            self.sse({"id": request_id, "model": body["model"], "choices": [
                {"index": 0, "delta": {"content": "并已完成"}, "finish_reason": "stop"},
            ]})
            return
        if prompt == "验证完整回复":
            assert body["stream"] is True
            self.server.single_started.set()
            assert self.server.release_single.wait(12)
        if prompt == "验证流式兼容" and body["stream"] is True:
            self.json_response(400, {"error": {"param": "stream", "code": "stream_not_supported"}})
            return
        reply = {"id": "fixture-receipt", "model": body["model"], "choices": [
            {"message": {"role": "assistant", "content": "已收到本地测试提问"}}]}
        self.json_response(200, reply)

    def json_response(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def sse(self, event):
        self.wfile.write(b"data: " + json.dumps(event, ensure_ascii=False).encode() + b"\n\n")
        self.wfile.flush()

    def log_message(self, *args):
        pass


def verify_live_replies(url, owner, fixture, worker_config, provider="deepseek"):
    def updates(cursor=None):
        query = "?" + urlencode({"cursor": cursor}) if cursor else ""
        return api(url, "/api/replies" + query, owner)

    def submit(prompt):
        id = str(uuid4())
        api(url, "/api/jobs", owner, {"id": id, "kind": "chat", "prompt": prompt,
                                     "target": "center", "provider": provider})
        return id

    def job(id):
        return next((row for row in api(url, "/api/state", owner)["jobs"] if row["id"] == id), None)

    try:
        api(url, "/api/replies")
    except HTTPError as error:
        assert error.code == 401
    else:
        raise AssertionError("private live replies exposed without authorization")

    fixture.release_more_reasoning = threading.Event()
    fixture.release_reasoning = threading.Event()
    fixture.release_stream = threading.Event()
    fixture.release_parallel = threading.Event()
    cursor = updates()["cursor"]

    def next_change():
        nonlocal cursor
        while True:
            update = updates(cursor)
            cursor = update["cursor"]
            if update["changes"]:
                return update["changes"]

    try:
        streaming = submit("验证逐段回复")
        first_thought = [{"id": streaming, "offset": None, "text": "", "reasoning": "先核对 "}]
        assert next_change() == first_thought
        reasoning_relay = time.monotonic() - fixture.reasoning_sent_at
        assert updates()["changes"] == first_thought
        assert job(streaming)["status"] == "running"
        fixture.release_more_reasoning.set()
        assert next_change() == [{
            "id": streaming, "offset": len("先核对 ".encode()), "text": "", "reasoning": "[凭据已隐藏] 再回答",
        }]
        fixture.release_reasoning.set()
        changes = next_change()
        body_relay = time.monotonic() - fixture.body_sent_at
        assert job(streaming)["status"] == "running"
        assert changes == [{"id": streaming, "offset": None, "text": "第一段"}]
        reconnect = updates()
        assert reconnect["reset"] is True and reconnect["changes"] == changes
        credentials = json.loads(worker_config.read_text())
        invalid = {"id": streaming, "lease": "wrong-lease", "sequence": 2, "offset": None, "text": "wrong"}
        denied = Request(url + "/node/reply", json.dumps(invalid).encode(),
                         {"Authorization": "Bearer " + credentials["token"],
                          "X-Device": credentials["id"], "Content-Type": "application/json"})
        try:
            HTTP.open(denied, timeout=4)
        except HTTPError as error:
            assert error.code == 403
        else:
            raise AssertionError("a device without the live task lease published text")

        parallel = []
        for number in range(2, 6):
            other_id = submit(f"中枢并行验收 {number}")
            assert next_change() == [{"id": other_id, "offset": None, "text": f"对话 {number} 已开始"}]
            parallel.append((number, other_id))
        active = {row["id"]: row for row in api(url, "/api/state", owner)["jobs"]}
        assert all(active[id]["status"] == "running" and active[id]["target"] == "center"
                   for id in [streaming, *(id for _, id in parallel)])
        fixture.release_parallel.set()
        for number, other_id in parallel:
            other = until(lambda: (value if (value := job(other_id)) and value["status"] == "done" else None))
            assert other["message"] == f"对话 {number} 已开始并已完成"
            assert other["request_node"] == "center"
        assert job(streaming)["status"] == "running"
        print("PASS five conversations streamed concurrently through one center executor")
    finally:
        fixture.release_more_reasoning.set()
        fixture.release_reasoning.set()
        fixture.release_stream.set()
        fixture.release_parallel.set()
    finished = until(lambda: (value if (value := job(streaming)) and value["status"] == "done" else None))
    assert finished["message"] == "第一段和第二段"
    assert finished["provider_request"] == "stream-1"

    fixture.single_started = threading.Event()
    fixture.release_single = threading.Event()
    try:
        single = submit("验证完整回复")
        assert fixture.single_started.wait(8)
        cursor = updates()["cursor"]
        start = time.monotonic()
        fixture.release_single.set()
        update = updates(cursor)
        assert update["refresh"] and not update["changes"] and time.monotonic() - start < 2.5
        assert job(single)["message"] == "已收到本地测试提问"
    finally:
        fixture.release_single.set()
    before = len(fixture.requests)
    fallback = submit("验证流式兼容")
    assert until(lambda: (value if (value := job(fallback)) and value["status"] == "done" else None))
    assert [body["stream"] for body in fixture.requests[before:]] == [True, False]
    print(f"PASS separate live thinking ({reasoning_relay * 1000:.0f} ms) and text ({body_relay * 1000:.0f} ms), "
          "reconnect, lease checks, prompt final sync and explicit non-stream fallback")

    complete_chain = submit(TOOL_CHAIN_PROMPT)
    finished = until(lambda: (value if (value := job(complete_chain)) and value["status"] in ("done", "error") else None))
    assert finished["status"] == "done" and finished["message"] == TOOL_CHAIN_RESULT, finished["message"]

    fixture.tool_chain_waiting = threading.Event()
    fixture.tool_chain_cancelled = threading.Event()
    try:
        stopped_chain = submit(TOOL_CHAIN_PROMPT)
        assert fixture.tool_chain_waiting.wait(8), "长工具调用未到达最终回复请求"
        assert job(stopped_chain)["status"] == "running"
        api(url, f"/api/jobs/{stopped_chain}/stop", owner, {})
        assert fixture.tool_chain_cancelled.wait(8), "停止后模型连接未断开"
        assert job(stopped_chain)["status"] == "stopped"
    finally:
        fixture.tool_chain_waiting = None
    print(f"PASS chat completes after {TOOL_CHAIN_STEPS} tool round trips and can still be stopped")


def verify_compatible_api(url, owner, fixture, worker_config, project, run_job):
    path = "/api/connections/custom"
    state = lambda: api(url, "/api/state", owner)
    caps = lambda name: next(device["caps"] for device in state()["devices"] if device["id"] == name)
    assert "compatible_api" in state()["features"]
    assert "custom" not in state()["connections"]
    assert "custom" not in caps("center")
    assert api(url, path + "/models", owner)["source"] == "unconfigured"
    for provider, base in [
        ("custom", "http://example.test/v1"),
        ("custom", "https://example.test/v1?key=should-not-go-in-the-url"),
        ("openai", "https://example.test/v1"),
    ]:
        try:
            api(url, f"/api/connections/{provider}", owner, {"key": "local-fixture-only", "base_url": base})
        except HTTPError as error:
            assert error.code == 400
        else:
            raise AssertionError("accepted an invalid or overridden API address")
    base = f"http://127.0.0.1:{fixture.server_port}/v1"
    api(url, path, owner, {"key": "invalid", "base_url": base})
    assert api(url, path + "/models", owner)["source"] == "rejected"
    api(url, path, owner, {"key": "local-fixture-only", "base_url": base + "/chat/completions"})
    assert state()["connections"]["custom"]["base_url"] == base
    assert state()["connections"]["custom"]["configured"]
    assert "local-fixture-only" not in json.dumps(state())
    assert "custom" in caps("center") and "custom" not in caps("rpi4b")
    catalog = api(url, path + "/models", owner)
    assert catalog["source"] == "provider" and catalog["ids"] == ["fixture/chat"]
    existing_default = state()["default"]
    api(url, "/api/config", owner, {"default": existing_default, "models": {"custom": catalog["ids"][0]}})
    assert state()["default"] == existing_default
    reply = run_job({"id": str(uuid4()), "kind": "chat", "target": "auto", "provider": "custom",
                     "prompt": "兼容 API 项目聊天", "project": project})
    assert reply["actual_model"] == "fixture/chat" and reply["credential_source"] == "managed"
    assert fixture.requests[-1]["messages"][-1]["content"] == "兼容 API 项目聊天"
    assert tools_outside_workspace(fixture.requests[-1]) == {"get_device_info"}
    before = len(fixture.requests)
    run_job({"id": str(uuid4()), "kind": "chat", "prompt": "验证设备工具兼容",
             "provider": "custom", "target": "center"})
    assert ["tools" in request for request in fixture.requests[before:]] == [True, False]
    verify_live_replies(url, owner, fixture, worker_config, provider="custom")
    delete = Request(url + path, method="DELETE", headers={"Authorization": "Bearer " + owner})
    with HTTP.open(delete, timeout=10) as response:
        assert not json.load(response)["configured"]
    assert "custom" not in caps("center")
    assert "custom" not in state()["connections"]
    print("PASS compatible API settings, model list, scoped credentials, chat, streaming and disconnect")


def verify_project_conversation_tools(url, owner, fixture, project, other_project, run_job):
    def chat(prompt, scope=None):
        data = {"id": str(uuid4()), "kind": "chat", "prompt": prompt, "target": "center", "provider": "deepseek"}
        return run_job({**data, "project": scope}) if scope else run_job(data)

    active = chat("实验码 B613 普通测量", project)
    archived = chat("实验码 B613 已归档的测量", project)
    external = chat("实验码 B613 外项目记录", other_project)
    moved = chat("实验码 B613 曾位于外项目", other_project)
    adopted = chat("实验码 B613 归入项目以前")
    chat("实验码 B613 独立记录")
    api(url, f"/api/conversations/{archived['conversation']}/archive", owner, {"archived": True})
    for item in (moved, adopted):
        api(url, f"/api/conversations/{item['conversation']}/project", owner, {"project": project})
    fixture.project_chats = {active["conversation"]: False, archived["conversation"]: True, adopted["conversation"]: False}
    fixture.external_chat = external["conversation"]
    fixture.adopted_chat = adopted["conversation"]
    fixture.moved_chat = moved["conversation"]
    reviewed = chat("看看这个项目之前做过什么", project)
    assert reviewed["provider_request"] == "project-history-receipt" and "已读取" in reviewed["message"], reviewed
    resumed = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "继续已经归入项目的对话",
                       "target": "center", "provider": "deepseek", "conversation": fixture.adopted_chat})
    assert resumed["status"] == "done", resumed
    chat("核对独立新对话的范围")
    print("PASS project chat reads active, archived and adopted independent conversations with the scoped tool")


def verify_dot(url, owner, fixture, project, other_project, run_job, restart):
    def state():
        return api(url, "/api/state", owner)

    def material(project_id, text):
        id = str(uuid4())
        api(url, f"/api/projects/{project_id}/materials", owner, {
            "action": "upload", "id": id, "name": "装配结果.txt",
            "data": base64.b64encode(text.encode()).decode(),
        })
        return id

    def ask(prompt, selected=project):
        body = {"id": str(uuid4()), "kind": "chat", "prompt": prompt,
                "conversation": dot, "dot_project": selected}
        assert api(url, "/api/jobs", owner, body)["id"] == body["id"]
        assert api(url, "/api/jobs", owner, body)["id"] == body["id"]
        turns = [turn for turn in state()["jobs"] if turn["id"] == body["id"]]
        assert len(turns) == 1 and turns[0]["kind"] == "dot" and turns[0]["status"] == "done"
        return turns[0]["message"]

    def background_reviews():
        return [json.loads(body["messages"][-1]["content"]) for body in fixture.requests
                if is_evidence_review(body)]

    def pushes():
        return [job for job in state()["jobs"] if job["conversation"] == dot and job["prompt"] == ""]

    dot = state()["dot"]["conversation"]
    chat = run_job({"id": str(uuid4()), "kind": "chat", "conversation": dot, "prompt": "助手，你好"})
    assert chat["conversation"] == dot and chat["project"] is None
    project_file = material(project, "Dot 项目范围的资料。")
    scoped = run_job({"id": str(uuid4()), "kind": "chat", "conversation": dot,
                      "dot_project": project, "prompt": "验证 Dot 读取资料 " + project_file})
    assert scoped["project"] is None and scoped["dot_project"] == project
    assert [read["id"] for read in scoped["sources"]] == [project_file]
    question = "重新装配后靶架是否通过验收"
    assert "我会" in ask("助手，帮我跟进" + question)
    assert question in ask("你在跟进什么")
    second_client = "/api/state?" + urlencode({"cursor": state()["cursor"]})
    restart()

    material(other_project, "跨项目私有资料：重新安装后，目标支架合格。")
    material(project, "正在安排重新装配后靶架的验收，尚未验收。")
    material(project, "虚构出处测试。")
    started = time.monotonic()
    original = material(project, "重新安装后，目标支架合格。")
    message = until(lambda: state()["dot"]["unread"], 25)
    elapsed = time.monotonic() - started
    update, = pushes()
    assert update["id"] == message and update["kind"] == "dot"
    source, = update["references"]
    assert source["id"] == original and source["project"] == project and source["revision"] == 1
    assert source["excerpt"] == "重新安装后，目标支架合格。"
    delta = api(url, second_client, owner)["patch"]
    assert delta["dot"] == {"conversation": dot, "unread": message}
    assert any(turn["id"] == message for turn in delta["jobs"])
    assert any("尚未验收" in item["new_source"] for item in background_reviews())
    assert all("跨项目私有资料" not in item["new_source"] for item in background_reviews())
    assert api(url, f"/api/projects/{project}/materials/{original}/versions/1", owner, raw=True).decode() == source["excerpt"]
    try:
        api(url, "/api/dot/read", payload={"message": message})
    except HTTPError as error:
        assert error.code == 401
    else:
        raise AssertionError("Dot read marker was writable without owner authentication")
    api(url, "/api/dot/read", owner, {"message": message})
    assert state()["dot"]["unread"] is None

    prior_count = len([item for item in background_reviews() if item["new_source"] == source["excerpt"]])
    material(project, source["excerpt"])
    material(project, "来源复印件。重新安装后，目标支架合格。")
    until(lambda: any("来源复印件" in item["new_source"] for item in background_reviews()))
    assert len([item for item in background_reviews() if item["new_source"] == source["excerpt"]]) == prior_count
    assert [turn["id"] for turn in pushes()] == [message]

    assert "停止跟进" in ask("停止跟进" + question)
    assert "还没有" in ask("你在跟进什么")
    api(url, "/api/config", owner, {"default": "codex", "models": {"codex": ""}})
    assert "我会" in ask("帮我跟进热板温差的实测值")
    material(project, "预计复测热板温差为 5.1 °C。")
    offline = material(project, "复测结果显示，热板温差为 2.7 °C。")
    latest = until(lambda: state()["dot"]["unread"])
    assert latest != message
    api(url, "/api/dot/read", owner, {"message": message})
    assert state()["dot"]["unread"] == latest
    assert next(turn for turn in pushes() if turn["id"] == latest)["references"][0]["id"] == offline
    assert len(pushes()) == 2
    print(f"PASS single Dot: scoped review, exact citation, durable follow-up, cross-client unread and offline evidence ({elapsed:.2f}s for first update)")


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
        model_endpoint = f"http://127.0.0.1:{fixture.server_port}/v1/chat/completions"
        environment.update(CRAFTING_TABLE_DEEPSEEK_KEY="local-fixture-only",
                           CRAFTING_TABLE_DEEPSEEK_ENDPOINT=model_endpoint,
                           CRAFTING_TABLE_MINIMAX_KEY="local-fixture-only",
                           CRAFTING_TABLE_MINIMAX_ENDPOINT=model_endpoint)
        fixture.requests = []
        fixture.tool_chain_waiting = None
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
            try:
                api(url, "/api/assistant/notification")
            except HTTPError as exc:
                assert exc.code == 401
            else:
                raise AssertionError("assistant notification endpoint exposed unread state")
            assert api(url, "/api/assistant/notification", owner)["unread"] is None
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
            assert initial["default"] == ""
            try:
                api(url, "/api/jobs", owner, {"id": str(uuid4()), "kind": "chat", "prompt": "尚未接入模型"})
            except HTTPError as exc:
                assert exc.code == 409 and "还没有聊天默认模型" in json.load(exc)["error"]
            else:
                raise AssertionError("A new workspace submitted a chat before a model was configured")
            custom_connection = "/api/connections/custom"
            api(url, custom_connection, owner, {
                "key": "local-fixture-only", "base_url": f"http://127.0.0.1:{fixture.server_port}/v1",
            })
            assert state()["default"] == ""
            api(url, "/api/config", owner, {"models": {"custom": "fixture/chat"}})
            assert state()["default"] == "custom"
            node_cfg = root / "local-device.json"
            subprocess.run([center_bin, "--data", str(data_dir), "pair", "center", "--server", url, "--out",
                            str(node_cfg)], check=True, env=environment, capture_output=True)
            start(worker_bin, str(node_cfg))
            until(lambda: any(d["id"] == "center" and "pdf" in d["caps"] for d in state()["devices"]))
            api(url, "/api/config", owner, {"models": {"minimax": "fixture-mini"}})
            assert state()["default"] == "custom"
            first_chat = str(uuid4())
            api(url, "/api/jobs", owner, {"id": first_chat, "kind": "chat", "prompt": "新对话直接发送"})
            first_reply = until(lambda: next((job for job in state()["jobs"]
                                               if job["id"] == first_chat and job["status"] in ("done", "error")), None))
            assert (first_reply["status"], first_reply["provider"], first_reply["target"],
                    first_reply["actual_model"]) == ("done", "custom", "center", "fixture/chat"), first_reply
            remove = Request(url + custom_connection, method="DELETE", headers={"Authorization": "Bearer " + owner})
            with HTTP.open(remove, timeout=10) as response:
                assert not json.load(response)["configured"]
            assert state()["default"] == "deepseek"
            print("PASS first configured default, first unmodified chat, subsequent settings and fallback on removal")
            pi_cfg = root / "pi-device.json"
            subprocess.run([center_bin, "--data", str(data_dir), "pair", "rpi4b", "--server", url,
                            "--out", str(pi_cfg)], check=True, env=environment, capture_output=True)
            pi_environment = environment.copy()
            del pi_environment["CRAFTING_TABLE_DEEPSEEK_KEY"]
            pi = start(worker_bin, str(pi_cfg), env=pi_environment)
            until(lambda: any(d["id"] == "rpi4b" and "pdf" in d["caps"] and "deepseek" not in d["caps"]
                              for d in state()["devices"]))
            desktop_id, phone_id = str(uuid4()), str(uuid4())
            def from_client(id, platform):
                return api(url, "/api/state?" + urlencode({"client": id, "platform": platform}), owner)

            assert next(d for d in from_client(desktop_id, "windows")["clients"] if d["id"] == desktop_id)["online"]
            assert next(d for d in from_client(phone_id, "android")["clients"] if d["id"] == phone_id)["online"]
            rename = "/api/devices/executor/rpi4b/name"
            try:
                api(url, rename, payload={"name": "未授权"})
            except HTTPError as exc:
                assert exc.code == 401
            else:
                raise AssertionError("device name was writable without owner credentials")
            api(url, rename, owner, {"name": "实验树莓派"})
            api(url, f"/api/devices/client/{phone_id}/name", owner, {"name": "随身手机"})
            snapshot = from_client(desktop_id, "windows")
            assert next(d for d in snapshot["clients"] if d["id"] == phone_id)["name"] == "随身手机"
            assert next(d for d in from_client(phone_id, "android")["devices"] if d["id"] == "rpi4b")["name"] == "实验树莓派"
            print("PASS shared names across client registrations and the stable executor ID")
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
            verify_live_replies(url, owner, fixture, node_cfg)

            def run_job(job):
                sent = api(url, "/api/jobs", owner, job)
                assert sent["id"] == job["id"]
                api(url, "/api/jobs", owner, job)
                record = until(lambda: next((j for j in state()["jobs"] if j["id"] == job["id"] and
                                             j["status"] in ("done", "error")), None), 45)
                assert record["status"] == "done", record.get("message")
                return record

            before_greeting = len(fixture.requests)
            greeting = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "你好"})
            assert greeting["request_node"] == "center" and greeting["provider"] == "deepseek"
            assert greeting["message"] == "你好！有什么想聊的？"
            assert len(fixture.requests) == before_greeting + 1
            assert fixture.requests[-1]["messages"][-1]["content"] == "你好"
            print("PASS simple greeting uses the center's real runtime facts without a device query")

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
            hub_result = run_job({**request, "id": str(uuid4()), "prompt": "用中枢把 PDF 逐页转成 PNG"})
            assert hub_result["kind"] == "pdf" and hub_result["target"] == "center"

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

            device_query = {"kind": "chat", "target": "rpi4b", "provider": "deepseek"}
            device_result = run_job({**device_query, "id": str(uuid4()),
                                    "prompt": "你能访问当前设备吗？用命令行之类的确认当前是什么设备。"})
            assert device_result["request_node"] == "rpi4b"
            assert device_result["provider_request"] == "device-tool-receipt"
            assert "通过设备工具核对 rpi4b" in device_result["message"]
            unauthorized = run_job({**device_query, "id": str(uuid4()), "prompt": "验证设备工具只读取当前执行端"})
            assert "仅接受空参数" in unauthorized["message"]

            web_lookup = run_job({"kind": "chat", "target": "center", "provider": "deepseek",
                                  "id": str(uuid4()), "prompt": "搜索一下最新的 AI 资讯"})
            assert web_lookup["request_node"] == "center" and "https://example.org/ai-release" in web_lookup["message"]
            print("PASS ordinary chat retrieves dated public sources through DeepSeek search")

            ticket = root / "device-only-tool.json"
            ticket.write_text(json.dumps({"id":"rpi4b", "device":True, "attachments":False}))
            rpc = [
                {"id":1, "method":"tools/list"},
                {"id":2, "method":"tools/call", "params":{"name":"get_device_info", "arguments":{}}},
                {"id":3, "method":"tools/call", "params":{"name":"read_attachment", "arguments":{}}},
            ]
            bridge = subprocess.run([worker_bin, "attachment-mcp", str(ticket)],
                                    input="".join(json.dumps({"jsonrpc":"2.0", **value}) + "\n" for value in rpc),
                                    text=True, encoding="utf-8", capture_output=True,
                                    timeout=15, check=True, creationflags=HIDDEN)
            catalog, observed, denied = [json.loads(line)["result"] for line in bridge.stdout.splitlines()]
            assert [tool["name"] for tool in catalog["tools"]] == ["get_device_info"]
            assert json.loads(observed["content"][0]["text"])["device_id"] == "rpi4b"
            assert denied["isError"] is True
            print("PASS independent chat calls the selected execution device and the device-only Codex MCP bridge")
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
            pdf_preview = f"/api/previews/{reading['id']}/attachment"
            first = preview(url, pdf_preview + "/1", owner, 1600, 2)
            second = preview(url, pdf_preview + "/2", owner, 1600, 2)
            assert first != second
            verify_material_previews(url, owner, project, pdf, first, second)
            thumbnail = preview(url, pdf_preview + "/1?thumbnail=true", owner, 320, 2)
            assert len(thumbnail) < len(first)
            for address, token, code in [
                (pdf_preview + "/1", None, 401),
                (pdf_preview + "/0", owner, 404),
                (pdf_preview + "/3", owner, 404),
            ]:
                try:
                    api(url, address, token, raw=True)
                except HTTPError as error:
                    assert error.code == code
                else:
                    raise AssertionError("invalid preview request succeeded")
            preview(url, f"/api/previews/{result['id']}/result/2?thumbnail=true", owner, 320, 1)
            image_job = run_job({**request, "id": str(uuid4()), "prompt": "查看图片",
                                 "provider": "deepseek", "attachment": {
                                     "name": "page.png", "data": base64.b64encode(first).decode(),
                                 }})
            image_preview = f"/api/previews/{image_job['id']}/attachment/1"
            preview(url, image_preview, owner, 1600, 1)
            preview(url, image_preview + "?thumbnail=true", owner, 320, 1)
            assert api(url, f"/api/jobs/{image_job['id']}/attachment", owner, raw=True) == first
            picture = {"name": "page.png", "data": base64.b64encode(first).decode()}
            for provider in ("deepseek", "minimax"):
                prompt = "查看图片里的内容"
                run_job({"id": str(uuid4()), "kind": "chat", "prompt": prompt, "target": "center",
                         "provider": provider, "attachment": picture})
                words, media = fixture.requests[-1]["messages"][-1]["content"]
                assert words == {"type": "text", "text": prompt}
                scheme, encoded = media["image_url"]["url"].split(",", 1)
                assert media["type"] == "image_url" and scheme == "data:image/png;base64"
                assert base64.b64decode(encoded) == first
            rejected_id = str(uuid4())
            model_calls = len(fixture.requests)
            api(url, "/api/jobs", owner, {"id": rejected_id, "kind": "chat", "prompt": "验证模型拒收图片",
                                         "target": "center", "provider": "minimax", "attachment": picture})
            rejected_job = until(lambda: next((j for j in state()["jobs"] if j["id"] == rejected_id
                                                and j["status"] == "error"), None))
            assert "未接受这次图文请求" in rejected_job["message"]
            assert len(fixture.requests) == model_calls + 1
            print("PASS original image bytes reach both model request formats and image rejection stays visible")
            print("PASS PDF page previews, bounded thumbnails, original image preview and owner-only access")
            model_calls = len(fixture.requests)
            file_message = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "", "attachment": {
                "name": "notes.txt", "data": base64.b64encode(b"Upload only.").decode(),
            }})
            assert file_message["prompt"] == file_message["message"] == file_message["target"] == ""
            assert not file_message.get("workspace_id")
            assert file_message["filename"] == "notes.txt" and len(fixture.requests) == model_calls
            api(url, "/api/config", owner, {
                "default": "deepseek", "models": {"deepseek": "deepseek-flash"},
                "model_efforts": {"deepseek": "high"},
            })
            assert state()["model_efforts"]["deepseek"] == "high"
            photo_request = {"id": str(uuid4()), "kind": "chat", "prompt": "", "attachment": picture}
            photo = run_job(photo_request)
            assert photo["prompt"] == "" and photo["message"] == "已查看这张图片。"
            assert photo["provider_request"] == "photo-receipt" and photo["request_node"] == "center"
            assert photo["provider"] == "deepseek" and photo["actual_effort"] == "high"
            [media] = fixture.requests[-1]["messages"][-1]["content"]
            assert media["type"] == "image_url"
            assert base64.b64decode(media["image_url"]["url"].split(",", 1)[1]) == first
            assert api(url, f"/api/jobs/{photo['id']}/attachment", owner, raw=True) == first
            assert api(url, "/api/jobs", owner, photo_request)["id"] == photo["id"]
            assert len(fixture.requests) == model_calls + 1
            literal = "  Read the image I just sent.\n"
            answer = run_job({"id": str(uuid4()), "kind": "chat", "prompt": literal,
                              "conversation": photo["conversation"], "target": "auto"})
            invoked = fixture.requests[-1]
            words, media = invoked["messages"][-1]["content"]
            assert words["text"] == answer["prompt"] == literal
            assert base64.b64decode(media["image_url"]["url"].split(",", 1)[1]) == first
            assert invoked["reasoning_effort"] == answer["actual_effort"] == "high"
            assert answer["request_node"] == "center"
            without_thinking = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "Override thinking.",
                                        "effort": "none"})
            assert fixture.requests[-1]["thinking"] == {"type": "disabled"}
            assert "reasoning_effort" not in fixture.requests[-1] and without_thinking["actual_effort"] == "none"
            assert state()["model_efforts"]["deepseek"] == "high"
            choice = {"kind": "chat", "prompt": "Test a per-turn model option.", "provider": "minimax",
                      "target": "center"}
            achieved = run_job({**choice, "id": str(uuid4()), "model": "MiniMax-M4", "effort": "low"})
            assert fixture.requests[-1]["reasoning_effort"] == achieved["actual_effort"] == "low"
            achieved = run_job({**choice, "id": str(uuid4()), "model": "MiniMax-M3", "effort": "none"})
            assert fixture.requests[-1]["thinking"] == {"type": "disabled"}
            assert "reasoning_effort" not in fixture.requests[-1] and achieved["actual_effort"] == "none"
            try:
                api(url, "/api/jobs", owner, {**choice, "id": str(uuid4()), "model": "MiniMax-M3", "effort": "high"})
            except HTTPError as error:
                assert error.code == 400
            else:
                raise AssertionError("accepted an effort the selected model ignores")
            run_job({"id": str(uuid4()), "kind": "chat", "prompt": "Use the model's own default.", "effort": "auto"})
            assert "reasoning_effort" not in fixture.requests[-1]
            api(url, "/api/config", owner, {**config, "model_efforts": {"deepseek": ""}})
            print("PASS photo-only received a reply once, plain files were stored, and a follow-up kept literal text and the image")

            chat = run_job({"id": str(uuid4()), "kind": "chat", "prompt": "复查样本 A", "target": "center",
                            "project": project, "provider": "deepseek"})
            assert chat["actual_model"] == "fixture-model" and chat["provider_request"] == "fixture-receipt"
            pause = f"/api/assistant/followups/{chat['conversation']}"
            api(url, pause, owner, {"paused": True})
            check = next(item for item in state()["assistant_followups"] if item["conversation"] == chat["conversation"])
            assert check["status"] == "paused" and check["next_check"] is None
            api(url, pause, owner, {"paused": False})
            assert all(item["conversation"] != chat["conversation"] for item in state()["assistant_followups"])
            archive_chat = f"/api/conversations/{chat['conversation']}/archive"
            api(url, archive_chat, owner, {"archived": True})
            stop(hub)
            hub = launch_center()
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
            before = len(fixture.requests)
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
            assert attached["attachment_excerpt"] == artifact_text
            assert api(url, attachment_path + "-text", owner)["text"] == artifact_text
            for private_path in [attachment_path, attachment_path + "-text"]:
                try:
                    api(url, private_path, raw=True)
                except HTTPError as error:
                    assert error.code == 401
                else:
                    raise AssertionError("private attachment exposed without owner authentication")
            initial, after_read = fixture.requests[before:]
            assert initial["messages"][-1]["content"] == "从附件读取校验标记"
            assert artifact_text not in json.dumps(initial, ensure_ascii=False)
            result_message = after_read["messages"][-1]
            assert result_message["role"] == "tool" and result_message["tool_call_id"] == "chat-attachment-read"
            assert json.loads(result_message["content"])["text"] == artifact_text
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
            print("PASS on-demand chat attachment reads, authorized original download, and archived cross-project reference")

            verify_project_conversation_tools(url, owner, fixture, project, other_project, run_job)

            def restart_dot_center():
                stop(hub)
                launch_center()

            verify_dot(url, owner, fixture, project, other_project, run_job, restart_dot_center)
            verify_compatible_api(url, owner, fixture, node_cfg, project, run_job)
            book = run_job({
                "id": str(uuid4()), "kind": "chat", "prompt": "验证生成 Markdown 初稿",
                "target": "center", "provider": "deepseek", "project": project,
                "attachment": file,
            })
            output, = book["outputs"]
            assert book["saved_parts"] == [{"part": "attachment", "project": project}]
            originals = [m for m in state()["materials"] if m["project"] == project and m["name"] == file["name"]]
            assert len(originals) == 1 and api(url, mat_api + "/" + originals[0]["id"], owner, raw=True) == pdf
            assert all(m["id"] != output["id"] for m in state()["materials"])
            hits = api(url, "/api/search?" + urlencode({"q": "验收标记 7319"}), owner)["results"]
            assert not any(hit["kind"] == "material" for hit in hits)
            content = "# 章节\n\n验收标记 7319".encode()
            assert api(url, f"{mat_api}/{output['id']}/versions/1", owner, raw=True) == content
            for part, job, body in [
                ("reply", book, book["message"].encode()),
                (output["id"], book, content),
                ("pages", result, archive),
            ]:
                request = {"job": job["id"], "part": part}
                receipt = api(url, mat_api + "/from-chat", owner, request)
                assert api(url, mat_api + "/from-chat", owner, request) == receipt
                assert api(url, f"{mat_api}/{receipt['id']}", owner, raw=True) == body
            assert any(m["name"] == "章节初稿.md" for m in state()["materials"] if m["project"] == project)
            assistant = state()["dot"]["conversation"]
            answer = run_job({
                "id": str(uuid4()), "conversation": assistant, "kind": "chat",
                "prompt": "这次活动什么时候公布报名价格？",
                "target": "center", "provider": "deepseek",
            })
            assert answer["conversation"] == assistant and answer["message"] == "已收到本地测试提问"
            def assistant_check():
                return next(item for item in state()["assistant_followups"] if item["conversation"] == assistant)

            assert assistant_check()["status"] == "scheduled"
            for paused, expected in [(True, "paused"), (False, "scheduled")]:
                api(url, f"/api/assistant/followups/{assistant}", owner, {"paused": paused})
                assert assistant_check()["status"] == expected
            print("PASS source upload, chat-only draft preview, explicit saves, and followups in assistant chat")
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
