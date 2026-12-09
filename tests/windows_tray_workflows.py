"""Exercise close and restore on a private Windows desktop and dispatch from a second client."""
import argparse
from contextlib import contextmanager
import ctypes as win
from ctypes import wintypes as wt
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlencode
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, api, fixture_environment, until
from qa_session import complete_chat, instance


def bind(dll, name, result, *parameters):
    function = getattr(dll, name)
    function.restype = result
    function.argtypes = parameters
    return function


class StartupInfo(win.Structure):
    _fields_ = [
        ("cb", wt.DWORD), ("reserved", wt.LPWSTR), ("desktop", wt.LPWSTR), ("title", wt.LPWSTR),
        *[(name, wt.DWORD) for name in ("x", "y", "width", "height", "cols", "rows", "fill", "flags")],
        ("show", wt.WORD), ("reserved_size", wt.WORD), ("reserved_data", wt.LPVOID),
        ("stdin", wt.HANDLE), ("stdout", wt.HANDLE), ("stderr", wt.HANDLE),
    ]


class ProcessInfo(win.Structure):
    _fields_ = [
        ("process", wt.HANDLE), ("thread", wt.HANDLE), ("pid", wt.DWORD), ("tid", wt.DWORD),
    ]


def require(result):
    if not result:
        raise win.WinError()
    return result


@contextmanager
def acceptance_window(executable, environment):
    user, kernel = win.windll.user32, win.windll.kernel32
    create_desktop = bind(user, "CreateDesktopW", wt.HANDLE, wt.LPCWSTR, wt.LPCWSTR,
                          wt.LPVOID, wt.DWORD, wt.DWORD, wt.LPVOID)
    close_desktop = bind(user, "CloseDesktop", wt.BOOL, wt.HANDLE)
    create_process = bind(kernel, "CreateProcessW", wt.BOOL, wt.LPCWSTR, wt.LPWSTR, wt.LPVOID,
                          wt.LPVOID, wt.BOOL, wt.DWORD, wt.LPVOID, wt.LPCWSTR,
                          win.POINTER(StartupInfo), win.POINTER(ProcessInfo))
    close_handle = bind(kernel, "CloseHandle", wt.BOOL, wt.HANDLE)
    wait = bind(kernel, "WaitForSingleObject", wt.DWORD, wt.HANDLE, wt.DWORD)
    terminate = bind(kernel, "TerminateProcess", wt.BOOL, wt.HANDLE, wt.UINT)
    name = "CraftingTableTrayQA-" + uuid4().hex
    desktop = require(create_desktop(name, None, None, 0, 0x01FF, None))
    process = ProcessInfo()
    try:
        startup = StartupInfo(cb=win.sizeof(StartupInfo), desktop=f"WinSta0\\{name}")
        command = win.create_unicode_buffer(subprocess.list2cmdline([str(executable), "--qa"]))
        pairs = [f"{key}={value}" for key, value in sorted(environment.items())]
        block = win.create_unicode_buffer("\0".join(pairs) + "\0\0")
        require(create_process(str(executable), command, None, None, False, 0x0400,
                               block, str(executable.parent), win.byref(startup), win.byref(process)))
        yield desktop, process
    finally:
        if process.process:
            if wait(process.process, 0) == 0x0102:
                terminate(process.process, 0)
                wait(process.process, 5000)
            close_handle(process.thread)
            close_handle(process.process)
        close_desktop(desktop)


def windows_for(desktop, pid):
    user = win.windll.user32
    callback_type = win.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    enumerate_windows = bind(user, "EnumDesktopWindows", wt.BOOL, wt.HANDLE, callback_type, wt.LPARAM)
    window_pid = bind(user, "GetWindowThreadProcessId", wt.DWORD, wt.HWND, win.POINTER(wt.DWORD))
    title = bind(user, "GetWindowTextW", win.c_int, wt.HWND, wt.LPWSTR, win.c_int)
    window_class = bind(user, "GetClassNameW", win.c_int, wt.HWND, wt.LPWSTR, win.c_int)
    names = {}

    @callback_type
    def visit(hwnd, _):
        owner = wt.DWORD()
        window_pid(hwnd, win.byref(owner))
        if owner.value == pid:
            text = win.create_unicode_buffer(160)
            title(hwnd, text, len(text))
            names[text.value] = hwnd
            window_class(hwnd, text, len(text))
            names[text.value] = hwnd
        return True

    enumerate_windows(desktop, visit, 0)
    return names


def prepare_profile(folder, url, owner):
    directory = folder / "Crafting Table QA"
    directory.mkdir()
    environment = fixture_environment()
    environment["LOCALAPPDATA"] = str(folder)
    environment["CT_TRAY_TEST_CONNECTION"] = json.dumps({"url": url, "token": owner})
    subprocess.run([
        "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
        """
        Add-Type -AssemblyName System.Security
        $directory = Join-Path $env:LOCALAPPDATA 'Crafting Table QA'
        $data = [Text.Encoding]::UTF8.GetBytes($env:CT_TRAY_TEST_CONNECTION)
        $blob = [Security.Cryptography.ProtectedData]::Protect($data, $null, 'CurrentUser')
        [IO.File]::WriteAllBytes((Join-Path $directory 'connection.dpapi'), $blob)
        """,
    ], env=environment, check=True, timeout=15, creationflags=HIDDEN)
    environment.pop("CT_TRAY_TEST_CONNECTION")
    return environment


def check(executable, center, worker):
    user = win.windll.user32
    visible = bind(user, "IsWindowVisible", wt.BOOL, wt.HWND)
    is_window = bind(user, "IsWindow", wt.BOOL, wt.HWND)
    post = bind(user, "PostMessageW", wt.BOOL, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)
    with tempfile.TemporaryDirectory(prefix="ct-tray-qa-") as temp:
        root = Path(temp).resolve()
        with instance(center, worker, root, True, device_id="windows-tray-qa") as (url, owner, _, _):
            environment = prepare_profile(root, url, owner)
            with acceptance_window(executable, environment) as (desktop, process):
                by_name = lambda: windows_for(desktop, process.pid)
                main = until(lambda: by_name().get("工作台验收"))
                until(lambda: visible(main))
                tray = until(lambda: by_name().get("SlintSystemTrayWindow"))
                until(lambda: any(row["platform"] == "windows" and row["online"]
                                  for row in api(url, "/api/state", owner)["clients"]))
                require(post(main, 0x0010, 0, 0))  # WM_CLOSE
                until(lambda: is_window(main) and not visible(main))
                print("PASS Windows closed its window and kept the tray alive", flush=True)

                phone = str(uuid4())
                state = api(url, "/api/state?" + urlencode({"client": phone, "platform": "android"}), owner)
                assert any(row["id"] == phone and row["online"] for row in state["clients"])
                complete_chat(url, owner, "窗口隐藏时的移动端任务", target="windows-tray-qa")
                assert is_window(main) and not visible(main)
                print("PASS simulated phone dispatched a job to the Windows executor while the window was hidden",
                      flush=True)

                # The locked Slint Windows backend forwards the native tray click via WM_APP + 1.
                require(post(tray, 0x8001, 1, 0x0202))  # WM_LBUTTONUP
                until(lambda: visible(main))
                assert by_name()["工作台验收"] == main
                print("PASS left-click tray notification restored the original Windows window", flush=True)
            complete_chat(url, owner, "客户端退出后的独立执行端任务", target="windows-tray-qa")
            print("PASS the independently launched Windows executor took another job after the client process stopped",
                  flush=True)


if __name__ == "__main__":
    if os.name != "nt":
        raise SystemExit("Run this acceptance check on Windows")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, default=CENTER_BIN.with_name("crafting-table.exe"))
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    args = parser.parse_args()
    check(args.app.resolve(), args.center.resolve(), args.worker.resolve())
