"""Run the actual media tools with a local chat model and throwaway credentials."""
import argparse
import base64
import json
import os
from pathlib import Path
import tempfile
from uuid import uuid4

from native_e2e import CENTER_BIN, WORKER_BIN, ModelFixture, api, until
from qa_session import instance


class MediaModel(ModelFixture):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        current = messages[-1]
        if current["role"] == "tool":
            if current["tool_call_id"] == "project-find":
                files = json.loads(current["content"])["files"]
                assert len(files) == 1 and files[0]["name"] == "扫描题目.pdf", files
                self.call("page-2", "read_attachment", {"id": files[0]["id"], "page": 2})
            else:
                self.read_result(current["content"])
            return
        prompt = current["content"]
        manifest = next((json.loads(message["content"].rsplit("\n", 1)[1]) for message in messages
                         if message["role"] == "system" and message["content"].startswith("附件目录如下")), [])
        files = [file for file in manifest if file["scope"] == "current"]
        if isinstance(prompt, list):
            assert any(part["type"] == "image_url" for part in prompt)
            self.answer("这是上一轮的测试照片。")
        elif files and files[0]["kind"] == "pdf":
            self.call("page-2", "read_attachment", {"id": files[0]["id"], "page": 2})
        elif "项目资料里的扫描题目" in prompt:
            self.call("project-find", "find_materials", {"query": "扫描题目"})
        elif files and files[0]["kind"] == "audio":
            audio = next(json.loads(message["content"].rsplit("\n", 1)[1]) for message in messages
                         if message["role"] == "assistant" and message["content"].startswith("本轮录音转写结果"))
            assert audio[0]["id"] == files[0]["id"] and "meeting on Monday morning" in audio[0]["text"], audio
            assert any(file["scope"] == "history" and file["name"].endswith(".jpg") for file in manifest), manifest
            assert all(not isinstance(item["content"], list) for item in messages)
            self.answer(f"本条录音转写为 {audio[0]['text']}")
        else:
            self.answer("独立验收环境已连接。")

    def call(self, identifier, tool, arguments):
        self.json_response(200, {"choices": [{"message": {
            "role": "assistant", "tool_calls": [{"id": identifier, "type": "function", "function": {
                "name": tool, "arguments": json.dumps(arguments)
            }}]
        }}]})

    def read_result(self, content):
        if isinstance(content, list):
            assert content[0]["text"].endswith("第 2 页")
            assert content[1]["image_url"]["url"].startswith("data:image/jpeg;base64,")
            self.answer("模型收到了扫描 PDF 第 2 页的图像。")
        else:
            result = json.loads(content)
            assert result["page"] == 2 and "19+23" in result["text"].replace(" ", ""), result
            assert "7+5" not in result["text"].replace(" ", ""), result
            self.answer("第 2 页题干是计算 19 + 23，答案是 42。")

    def answer(self, content):
        self.json_response(200, {"choices": [{"message": {"role": "assistant", "content": content}}]})


def run(center, worker, sample, settings, vision_only=False):
    with tempfile.TemporaryDirectory(prefix="ct-qa-media-") as folder:
        with instance(center, worker, Path(folder), True, model_handler=MediaModel,
                      center_settings=settings) as (url, owner, _, _):
            conversation = str(uuid4())

            def send(path, prompt, job=None):
                job = job or str(uuid4())
                payload = {"id": job, "conversation": conversation, "kind": "chat", "prompt": prompt,
                           "attachment": {"name": path.name, "data": base64.b64encode(path.read_bytes()).decode()}}
                api(url, "/api/jobs", owner, payload)
                result = until(lambda: next((row for row in api(url, "/api/state", owner)["jobs"]
                                             if row["id"] == job and row["status"] in ("done", "error")), None))
                assert result["status"] == "done", result
                return result["message"]

            if vision_only:
                result = send(sample / "扫描题目.pdf", "查看扫描 PDF 第 2 页", conversation)
                assert result == "模型收到了扫描 PDF 第 2 页的图像。", result
                print("PASS scan with OCR unavailable delivers only the requested page as a model image")
                return

            assert send(sample / "上一轮照片.jpg", "这张照片是什么？", conversation) == "这是上一轮的测试照片。"
            assert "meeting on Monday morning" in send(sample / "meeting.wav", "把这条录音转写出来。")
            result = send(sample / "扫描题目.pdf", "请读取扫描 PDF 第 2 页的题目并解答。")
            assert result == "第 2 页题干是计算 19 + 23，答案是 42。", result
            project, task = str(uuid4()), str(uuid4())
            api(url, "/api/projects", owner, {"id": project, "name": "媒体验收项目"})
            api(url, f"/api/projects/{project}/materials", owner, {
                "id": str(uuid4()), "action": "upload", "name": "扫描题目.pdf",
                "data": base64.b64encode((sample / "扫描题目.pdf").read_bytes()).decode(),
            })
            api(url, "/api/jobs", owner, {"id": task, "project": project, "kind": "chat",
                                         "prompt": "请查找项目资料里的扫描题目，读取第 2 页并解答。"})
            result = until(lambda: next((row for row in api(url, "/api/state", owner)["jobs"]
                                         if row["id"] == task and row["status"] in ("done", "error")), None))
            assert result["message"] == "第 2 页题干是计算 19 + 23，答案是 42。", result
            print("PASS page-2 Chinese OCR for uploads and project documents; actual ASR reads the current voice after a photo")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--samples", type=Path, required=True)
    args = parser.parse_args()
    settings = {key: os.environ[key] for key in (
        "CRAFTING_TABLE_TESSERACT_BIN", "CRAFTING_TABLE_OCR_LANG",
        "CRAFTING_TABLE_FFMPEG_BIN", "CRAFTING_TABLE_SENSEVOICE_DIR"
    ) if key in os.environ}
    run(args.center.resolve(), args.worker.resolve(), args.samples, settings)
    settings["CRAFTING_TABLE_TESSERACT_BIN"] = str(Path(tempfile.gettempdir()) / "ct-qa-missing-ocr")
    run(args.center.resolve(), args.worker.resolve(), args.samples, settings, vision_only=True)


if __name__ == "__main__":
    main()
