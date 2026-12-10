"""Run the Windows worker's background desktop against an isolated QA center."""
import argparse
import base64
from contextlib import ExitStack
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Event
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, ModelFixture, api, until
from qa_session import instance

NATIVE_WORKSPACE = "000000000000000000000001"
PROMPT = "用独立 Windows 桌面打开工作台文本编辑器，输入文字并预览。"
NEXT_PROMPT = "检查上一轮结束后的独立窗口授权。"
TYPED = "独立桌面能够输入中文。"
TITLE = "工作台独立文本编辑器"
REPLY = "独立窗口已接收输入和点击，并返回画面。"
REGISTERED = "打开登记的 Windows 字符映射表。"
FIXED = "核对登记应用的固定参数。"
REMOVED = "检查已移除的字符映射表登记。"
ALIAS = "字符映射表"
FIXTURE_ALIAS = "本机参数窗"
FIXED_TEXT = '固定参数：两个 空格，"引号"，反斜杠\\'
QA_DESKTOP = "CraftingTable-Background-QA"


class IsolatedModel(ModelFixture):
    picture = None
    screen_ready = Event()
    observer_checked = Event()

    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        user = max(i for i, row in enumerate(messages) if row["role"] == "user")
        results = [json.loads(row["content"]) if isinstance(row["content"], str) else row["content"]
                   for row in messages[user:] if row["role"] == "tool"]
        assert any(item["function"]["name"] == "workspace_desktop" for item in body["tools"])
        if messages[user]["content"] in (REGISTERED, FIXED, REMOVED):
            self.registered(body, results, messages[user]["content"])
            return
        if messages[user]["content"] == NEXT_PROMPT:
            if not results:
                self.choose(body, action="read")
            else:
                assert len(results) == 1 and "先让 Windows 用户选择" in results[0]["error"]
                self.complete(body, "上一轮结束后，窗口已回收。")
            return
        assert messages[user]["content"] == PROMPT
        index = len(results)
        if index == 0:
            self.choose(body, action="read")
        elif index == 1:
            assert "先让 Windows 用户选择" in results[-1]["error"]
            self.choose(body, action="open", app="not-approved")
        elif index == 2:
            assert "未在本机执行端登记" in results[-1]["error"]
            self.choose(body, action="open", app="editor")
        elif index == 3:
            assert results[-1]["mode"] == "isolated" and results[-1]["window"] == TITLE
            self.choose(body, action="read")
        elif index == 4:
            assert results[-1]["pointer"] is None
            self.use_control(body, results[-1], "正文")
        elif index == 5:
            pointer = results[-1]["pointer"]
            assert all(0 <= pointer[axis] <= 999 for axis in ("x", "y"))
            self.choose(body, action="type", text=TYPED, revision=results[-2]["revision"])
        elif index == 6:
            assert results[-1]["ok"] and results[-1]["mode"] == "isolated"
            self.use_control(body, results[3], "预览正文")
        elif index == 7:
            assert results[-1].get("ok") and results[-1]["pointer"] != results[4]["pointer"], results[-1]
            self.choose(body, action="read")
        elif index == 8:
            assert any(TYPED in control["label"] for control in results[-1]["controls"])
            self.choose(body, action="screenshot")
        else:
            media = next(item["image_url"]["url"] for item in results[-1] if item["type"] == "image_url")
            header, encoded = media.split(",", 1)
            assert header == "data:image/jpeg;base64"
            image = base64.b64decode(encoded, validate=True)
            assert len(image) > 4096 and image.startswith(b"\xff\xd8") and image.endswith(b"\xff\xd9")
            type(self).picture = image
            self.screen_ready.set()
            assert self.observer_checked.wait(12), "The live activity response was not verified"
            self.complete(body, REPLY)

    def registered(self, body, results, prompt):
        alias = FIXTURE_ALIAS if prompt == FIXED else ALIAS
        tool = next(item["function"] for item in body["tools"] if item["function"]["name"] == "workspace_desktop")
        app_choices = tool["parameters"]["properties"]["app"]["enum"]
        assert (alias in app_choices) == (prompt != REMOVED)
        index = len(results)
        if index == 0:
            # Even with a valid name, a model-supplied launch parameter is rejected.
            self.choose(body, action="open", app=alias, args=["unexpected"])
        elif index == 1:
            assert "只接受设备上的应用登记名" in results[-1]["error"]
            self.choose(body, action="open", app=alias)
        elif index == 2 and prompt == REMOVED:
            assert "未在本机执行端登记" in results[-1]["error"]
            self.complete(body, "设备已撤销这个应用。")
        elif index == 2:
            assert results[-1]["mode"] == "isolated" and results[-1]["program"] == alias
            self.choose(body, action="read")
        else:
            assert results[-1]["window"] and len(results[-1]["controls"]) > 3
            assert all(TYPED not in row["label"] for row in results[-1]["controls"])
            if prompt == FIXED:
                assert any(row["label"] == FIXED_TEXT for row in results[-1]["controls"])
            self.complete(body, "登记应用已在独立桌面打开。")

    def use_control(self, body, observation, label):
        control = next(item for item in observation["controls"] if item["label"] == label)
        self.choose(body, action="click", ref=control["ref"], revision=observation["revision"])

    def choose(self, body, **arguments):
        self.complete(body, None, [{
            "type": "function", "id": uuid4().hex,
            "function": {"name": "workspace_desktop", "arguments": json.dumps(arguments, ensure_ascii=False)},
        }])

    def complete(self, body, content, tools=None):
        message = {"role": "assistant", "content": content}
        if tools:
            message["tool_calls"] = tools
        self.json_response(200, {"id": "isolated-desktop", "model": body["model"],
                                 "choices": [{"message": message}]})


def desktop_names():
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.LPWSTR, wintypes.LPARAM)
    user = ctypes.windll.user32
    user.GetProcessWindowStation.restype = wintypes.HANDLE
    enum = user.EnumDesktopsW
    enum.argtypes = (wintypes.HANDLE, callback_type, wintypes.LPARAM)
    enum.restype = wintypes.BOOL
    found = set()

    @callback_type
    def visit(name, _):
        if name.startswith("CraftingTable-"):
            found.add(name)
        return True

    assert enum(user.GetProcessWindowStation(), visit, 0)
    return found


def foreground_and_cursor():
    user = ctypes.windll.user32
    user.GetForegroundWindow.restype = wintypes.HWND
    point = wintypes.POINT()
    assert user.GetCursorPos(ctypes.byref(point))
    return user.GetForegroundWindow(), point.x, point.y


def visible_fixture_windows():
    user = ctypes.windll.user32
    user.OpenDesktopW.argtypes = (wintypes.LPCWSTR, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    user.OpenDesktopW.restype = wintypes.HANDLE
    user.CloseDesktop.argtypes = (wintypes.HANDLE,)
    desktop = user.OpenDesktopW(QA_DESKTOP, 0, False, 1)
    if not desktop:
        return set()
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.EnumDesktopWindows.argtypes = (wintypes.HANDLE, callback_type, wintypes.LPARAM)
    user.IsWindowVisible.argtypes = (wintypes.HWND,)
    found = set()

    @callback_type
    def visit(hwnd, _):
        if user.IsWindowVisible(hwnd):
            found.add(hwnd)
        return True

    try:
        user.EnumDesktopWindows(desktop, visit, 0)
    finally:
        user.CloseDesktop(desktop)
    return found


def make_application_fixture(folder):
    source = folder / "RegisteredFixture.cs"
    source.write_text("""
using System;
using System.Drawing;
using System.Windows.Forms;
static class Registered {
    [STAThread]
    static void Main(string[] args) {
        using (var form = new Form()) {
            form.Text = "已登记验收窗";
            form.ClientSize = new Size(380, 120);
            form.Controls.Add(new Label { Text = args.Length == 1 ? args[0] : "参数错误", Dock = DockStyle.Fill });
            Application.Run(form);
        }
    }
}
""", encoding="utf-8")
    output = folder / "RegisteredFixture.exe"
    compiler = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
    subprocess.run([compiler, "/nologo", "/codepage:65001", "/reference:System.Windows.Forms.dll",
                    "/reference:System.Drawing.dll", "/out:" + str(output), source],
                   check=True, capture_output=True, creationflags=HIDDEN)
    return output


def verify_overlapping_windows(helper):
    def action(host, name, **arguments):
        request = {"action": "desktop", "arguments": {"action": name, **arguments}}
        host.stdin.write(json.dumps(request, ensure_ascii=False) + "\n")
        host.stdin.flush()
        result = json.loads(host.stdout.readline())
        assert "error" not in result, result
        return result

    def click(host, name):
        screen = action(host, "read")
        control = next(row for row in screen["controls"] if row["label"] == name)
        action(host, "click", ref=control["ref"], revision=screen["revision"])
        return screen["revision"]

    messages = "第一窗口的内容", "第二窗口的内容"
    with ExitStack() as stack:
        hosts = [stack.enter_context(subprocess.Popen(
            [helper, "--isolated-host"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8", creationflags=HIDDEN,
            env={**os.environ, "CRAFTING_TABLE_QA_DESKTOP": "1"},
        )) for _ in messages]
        for host in hosts:
            assert action(host, "open", app="editor")["mode"] == "isolated"
        for host, content in zip(hosts, messages):
            revision = click(host, "正文")
            action(host, "type", text=content, revision=revision)
            click(host, "预览正文")
        for host, content in zip(hosts, messages):
            labels = [row["label"] for row in action(host, "read")["controls"]]
            assert [label for label in labels if label.startswith("正文预览")] == ["正文预览：" + content]


def verify(center, worker, evidence, check_input):
    before_desktops = desktop_names()
    before_windows = visible_fixture_windows()
    IsolatedModel.screen_ready.clear()
    IsolatedModel.observer_checked.clear()
    with tempfile.TemporaryDirectory(prefix="ct-isolated-desktop-") as folder:
        folder = Path(folder)
        with instance(center, worker, folder, True, IsolatedModel, device_id="windows") as (url, owner, _, pair):
            state = lambda: api(url, "/api/state", owner)
            assert api(url, "/api/health")["qa"]
            until(lambda: any(device["id"] == "windows"
                              and "workspace:" + NATIVE_WORKSPACE + ":当前对话" in device["caps"]
                              for device in state()["devices"]))

            def send(prompt, conversation=None):
                job = str(uuid4())
                request = {"id": job, "kind": "chat", "provider": "deepseek",
                           "target": "windows", "workspace_id": NATIVE_WORKSPACE, "prompt": prompt}
                if conversation:
                    request["conversation"] = conversation
                api(url, "/api/jobs", owner, request)
                return job

            def done(job):
                row = until(lambda: next((value for value in state()["jobs"]
                                          if value["id"] == job and value["status"] in {"done", "error"}), None), 75)
                assert row["status"] == "done" and row["target"] == row["request_node"] == "windows", row
                return row

            charmap = Path(os.environ["SystemRoot"]) / "System32/charmap.exe"
            assert charmap.is_file()
            fixture = make_application_fixture(folder)
            def register(name, executable, *args):
                return subprocess.run([worker, "desktop-app-add", pair, name, executable, *args],
                                      capture_output=True, creationflags=HIDDEN)
            assert register("未授权命令行", charmap.with_name("cmd.exe")).returncode != 0
            for command in [register(ALIAS, charmap), register(FIXTURE_ALIAS, fixture, FIXED_TEXT)]:
                assert command.returncode == 0, command.stderr.decode("utf-8", errors="replace")
            listed = subprocess.run([worker, "desktop-app-list", pair], capture_output=True,
                                    check=True, creationflags=HIDDEN)
            assert set(json.loads(listed.stdout)) == {ALIAS, FIXTURE_ALIAS}

            physical = foreground_and_cursor()
            job = send(PROMPT)
            assert IsolatedModel.screen_ready.wait(45), (folder / "session.log").read_text(errors="replace")
            try:
                path = f"/api/conversations/{job}/activity"
                def active():
                    result = api(url, path, owner)
                    return result if result["jpeg"] and any(window["pointer"] for window in result["windows"]) else None
                activity = until(active)
                active_window, = activity["windows"]
                assert active_window["title"] == TITLE and active_window["kind"] == "isolated_desktop"
                assert active_window["job"] == job and active_window["device"] == "windows"
                assert all(0 <= active_window["pointer"][axis] <= 999 for axis in ("x", "y"))
                assert base64.b64decode(activity["jpeg"], validate=True).startswith(b"\xff\xd8")
                assert not api(url, f"/api/conversations/{uuid4()}/activity", owner)["windows"]
                assert QA_DESKTOP in desktop_names()
                assert visible_fixture_windows() - before_windows
            finally:
                IsolatedModel.observer_checked.set()
            first = done(job)
            assert first["message"] == REPLY
            assert done(send(REGISTERED))["message"] == "登记应用已在独立桌面打开。"
            assert done(send(FIXED))["message"] == "登记应用已在独立桌面打开。"
            subprocess.run([worker, "desktop-app-remove", pair, ALIAS], capture_output=True,
                           check=True, creationflags=HIDDEN)
            assert done(send(REMOVED))["message"] == "设备已撤销这个应用。"
            assert done(send(NEXT_PROMPT, first["conversation"]))["message"] == "上一轮结束后，窗口已回收。"
            helper, = pair.with_suffix(".outbox").glob("ct-win-tools-*.exe")
            verify_overlapping_windows(helper)
            if check_input:
                assert foreground_and_cursor() == physical, "The active desktop cursor or foreground window changed"
    if evidence:
        evidence.write_bytes(IsolatedModel.picture)
    until(lambda: visible_fixture_windows() <= before_windows)
    assert desktop_names() <= before_desktops | {QA_DESKTOP}, "Unexpected desktop objects were retained"
    print("PASS Windows worker, registered Character Map, fixed args, overlapping window input/JPEG, observed pointer, no live windows or accumulating desktop objects")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--check-input", action="store_true")
    args = parser.parse_args()
    assert os.name == "nt", "Windows Win32 desktop test."
    verify(args.center.resolve(), args.worker.resolve(), args.evidence, args.check_input)


if __name__ == "__main__":
    main()
