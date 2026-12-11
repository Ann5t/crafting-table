"""Exercise workspace tools, session isolation, and concurrent subagents against real binaries."""
import argparse
import json
import os
from pathlib import Path
import tempfile
from threading import Event
from uuid import uuid4

from native_e2e import CENTER_BIN, WORKER_BIN, ModelFixture, api, until
from qa_session import instance


REPORT = "工作记录.txt"
BEFORE = "标题\r\n状态：草稿\r\n保留原行\r\n"
AFTER = "标题\r\n状态：已核对\r\n保留原行\r\n"


def terminal_script(stage):
    if os.name == "nt":
        return {
            "start": "New-Item -ItemType Directory -Path 'Session' | Out-Null; Set-Location -LiteralPath 'Session'; $ctToken='kept-42'; [Console]::Write('ready')",
            "continue": "[Console]::Write($ctToken + ' ' + (Get-Location).Path)",
            "isolate": "[Console]::Write('empty=' + [string](-not $ctToken))",
        }[stage]
    return {
        "start": "mkdir -p Session; cd Session; ct_token=kept-42; printf 'ready'",
        "continue": 'printf "%s %s" "$ct_token" "$PWD"',
        "isolate": '[ -z "$ct_token" ] && printf "empty=True"',
    }[stage]


class ToolsModel(ModelFixture):
    stalled = Event()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        last = messages[-1]
        if last["role"] == "tool":
            self.handle_result(last["tool_call_id"], json.loads(last["content"]))
            return
        prompt = last["content"]
        tools = {entry["function"]["name"] for entry in body["tools"]}
        if prompt == "文件与终端回归":
            assert {"workspace_search", "workspace_patch", "workspace_terminal", "spawn_agent"} <= tools, tools
            self.call("write", "workspace_write", {"path": REPORT, "text": BEFORE})
        elif prompt == "续聊并验证终端状态":
            self.call("continue", "workspace_terminal", {"action": "run", "command": terminal_script("continue")})
        elif prompt == "独立会话验证":
            self.call("isolate", "workspace_terminal", {"action": "run", "command": terminal_script("isolate")})
        elif prompt == "PARENT-ONLY-BRIEF 测试同时委派两项工作":
            self.respond([
                self.tool("spawn-first", "spawn_agent", {"title": "核对补丁", "task": "子任务读取修订文件"}),
                self.tool("spawn-second", "spawn_agent", {"title": "等待取消", "task": "子任务等待人工停止"}),
            ])
        elif prompt == "子任务读取修订文件":
            assert "PARENT-ONLY-BRIEF" not in json.dumps(messages), messages
            assert {"workspace_search", "workspace_read"} <= tools, tools
            assert not {"spawn_agent", "workspace_write", "workspace_run", "workspace_patch"} & tools, tools
            self.call("child-search", "workspace_search", {"query": "已核对"})
        elif prompt == "子任务等待人工停止":
            self.stalled.wait(15)
            try:
                self.answer("用来验证取消的延迟回复。")
            except ConnectionError:
                pass
        else:
            raise AssertionError(prompt)

    def handle_result(self, call, result):
        if call == "write":
            assert result["saved"], result
            self.call("search", "workspace_search", {"glob": "**/*.txt", "query": "^状态：草稿$", "regex": True})
        elif call == "search":
            assert result["matches"] == [{"path": REPORT, "line": 2, "text": "状态：草稿"}], result
            self.call("patch", "workspace_patch", {"path": REPORT, "edits": [
                {"old_text": "状态：草稿", "new_text": "状态：已核对"},
            ]})
        elif call == "patch":
            assert result["saved"], result
            self.call("stale", "workspace_patch", {"path": REPORT, "edits": [
                {"old_text": "保留原行", "new_text": "此处分支必须回滚"},
                {"old_text": "已不存在的原文", "new_text": "任何替换"},
            ]})
        elif call == "stale":
            assert "error" in result, result
            self.call("read", "workspace_read", {"path": REPORT})
        elif call == "read":
            assert result["text"] == AFTER, result
            self.call("start", "workspace_terminal", {"action": "run", "command": terminal_script("start")})
        elif call == "start":
            assert result["exit_code"] == 0 and "ready" in result["output"], result
            self.answer("精确补丁和终端已验证。")
        elif call == "continue":
            assert not result["new_session"] and "kept-42" in result["output"] and "Session" in result["output"], result
            self.answer("同一对话保留目录和变量。")
        elif call == "isolate":
            assert result["new_session"] and "empty=True" in result["output"], result
            self.call("close", "workspace_terminal", {"action": "close"})
        elif call == "close":
            assert result["status"] == "closed", result
            self.answer("另一对话使用独立终端。")
        elif call == "spawn-second":
            assert result["status"] == "running", result
            self.call("wait", "wait_agents", {"timeout_seconds": 20})
        elif call == "child-search":
            assert result["matches"] == [{"path": REPORT, "line": 2, "text": "状态：已核对"}], result
            self.answer("报告第 2 行为状态：已核对。")
        elif call == "wait":
            rows = {agent["title"]: agent for agent in result["agents"]}
            assert rows["核对补丁"]["status"] == "done", rows
            assert "状态：已核对" in rows["核对补丁"]["result"], rows
            assert rows["等待取消"]["status"] == "stopped", rows
            self.answer("已合并核对结果，另一位子代理已停止。")
        else:
            raise AssertionError(call)

    @staticmethod
    def tool(identifier, name, args):
        return {"id": identifier, "type": "function",
                "function": {"name": name, "arguments": json.dumps(args)}}

    def call(self, identifier, name, args):
        self.respond([self.tool(identifier, name, args)])

    def respond(self, calls):
        self.json_response(200, {"choices": [{"message": {"role": "assistant", "tool_calls": calls}}]})

    def answer(self, text):
        self.json_response(200, {"choices": [{"message": {"role": "assistant", "content": text}}]})


def run(center, worker):
    with tempfile.TemporaryDirectory(prefix="ct-qa-toolset-") as folder:
        with instance(center, worker, Path(folder), True, model_handler=ToolsModel) as (url, owner, _, _):
            conversation = str(uuid4())
            other = str(uuid4())
            sent = set()

            def send(thread, prompt):
                identifier = str(uuid4()) if thread in sent else thread
                api(url, "/api/jobs", owner, {"id": identifier, "conversation": thread, "kind": "chat", "prompt": prompt})
                sent.add(thread)
                return identifier

            def complete(identifier, expected):
                job = until(lambda: next((job for job in api(url, "/api/state", owner)["jobs"]
                                          if job["id"] == identifier and job["status"] in ("done", "error")), None), 60)
                assert job["status"] == "done" and job["message"] == expected, job

            complete(send(conversation, "文件与终端回归"), "精确补丁和终端已验证。")
            complete(send(conversation, "续聊并验证终端状态"), "同一对话保留目录和变量。")
            complete(send(other, "独立会话验证"), "另一对话使用独立终端。")
            print("PASS recursive glob/grep, exact atomic patch, terminal state across turns, and isolated terminal")

            parent = send(conversation, "PARENT-ONLY-BRIEF 测试同时委派两项工作")
            path = f"/api/conversations/{conversation}/subagents"

            def cancellable():
                agents = api(url, path, owner)["agents"]
                return next((agent for agent in agents if agent["title"] == "等待取消" and agent["status"] == "running"), None)

            to_stop = until(cancellable, 25)
            api(url, f"/api/subagents/{to_stop['id']}/stop", owner, {}, raw=True)
            complete(parent, "已合并核对结果，另一位子代理已停止。")
            agent_state = {agent["title"]: agent["status"] for agent in api(url, path, owner)["agents"]}
            assert agent_state == {"核对补丁": "done", "等待取消": "stopped"}, agent_state
            assert api(url, f"/api/conversations/{other}/subagents", owner)["agents"] == []
            ToolsModel.stalled.set()
            print("PASS independent model contexts, scoped tools, cancellation, results in original conversation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    arguments = parser.parse_args()
    run(arguments.center.resolve(), arguments.worker.resolve())
