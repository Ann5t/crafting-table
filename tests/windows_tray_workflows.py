"""Pair a Windows app from its device page, then test dispatch and tray restore."""
import argparse
from contextlib import contextmanager
import ctypes as win
from ctypes import wintypes as wt
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from threading import Thread
from urllib.error import HTTPError
from urllib.parse import urlencode
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, api, fixture_environment, free_port, stop, until
from qa_session import TestModel, complete_chat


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
        yield name, desktop, process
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


def prepare_profile(folder, url, owner, environment):
    directory = folder / "Crafting Table QA"
    directory.mkdir()
    environment = environment.copy()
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


def invoke_buttons(desktop, hwnd, environment):
    env = {**environment, "CT_TEST_DESKTOP": desktop, "CT_TEST_WINDOW": str(hwnd)}
    subprocess.run([
        "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
        r"""
        $ErrorActionPreference = 'Stop'
        Add-Type -AssemblyName UIAutomationClient
        Add-Type -AssemblyName UIAutomationTypes
        Add-Type -ReferencedAssemblies UIAutomationClient,UIAutomationTypes,WindowsBase -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Automation;

public static class WorkbenchTestUI {
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr OpenDesktop(string name, uint flags, bool inherit, uint access);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32.dll")]
    private static extern bool CloseDesktop(IntPtr desktop);

    public static void Pair(string desktop, long hwnd, string[] buttons) {
        Exception failure = null;
        Thread thread = new Thread(delegate() {
            IntPtr handle = OpenDesktop(desktop, 0, false, 0x0181);
            try {
                if (handle == IntPtr.Zero || !SetThreadDesktop(handle))
                    throw new System.ComponentModel.Win32Exception();
                AutomationElement root = AutomationElement.FromHandle(new IntPtr(hwnd));
                foreach (string button in buttons) {
                    PropertyCondition match = new PropertyCondition(AutomationElement.NameProperty, button);
                    DateTime deadline = DateTime.UtcNow.AddSeconds(8);
                    for (;;) {
                        AutomationElement item = root.FindFirst(TreeScope.Descendants, match);
                        object action;
                        if (item != null && item.Current.IsEnabled &&
                            item.TryGetCurrentPattern(InvokePattern.Pattern, out action)) {
                            ((InvokePattern)action).Invoke();
                            break;
                        }
                        if (DateTime.UtcNow >= deadline)
                            throw new InvalidOperationException("Button unavailable: " + button);
                        Thread.Sleep(100);
                    }
                }
            } catch (Exception error) {
                failure = error;
            } finally {
                if (handle != IntPtr.Zero)
                    CloseDesktop(handle);
            }
        });
        thread.SetApartmentState(ApartmentState.MTA);
        thread.Start();
        thread.Join();
        if (failure != null)
            throw new InvalidOperationException("Cannot invoke the device controls", failure);
    }
}
'@
        [WorkbenchTestUI]::Pair($env:CT_TEST_DESKTOP, [long]$env:CT_TEST_WINDOW,
                               @('设置', '设备', '启用本机执行端'))
        """,
    ], env=env, check=True, creationflags=HIDDEN, timeout=35)


@contextmanager
def fresh_center(center, root):
    data = root / "hub"
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    with ThreadingHTTPServer(("127.0.0.1", 0), TestModel) as model:
        Thread(target=model.serve_forever, daemon=True).start()
        env = {
            **fixture_environment(),
            "CRAFTING_TABLE_DEEPSEEK_KEY": "local-fixture-only",
            "CRAFTING_TABLE_DEEPSEEK_ENDPOINT": f"http://127.0.0.1:{model.server_port}/v1/chat/completions",
        }
        process = subprocess.Popen([center, "--data", data, "--qa", "serve", "--port", str(port)],
                                   env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                   creationflags=HIDDEN)
        try:
            until(lambda: api(url, "/api/health").get("qa"))
            owner = (data / "owner.key").read_text().strip()
            api(url, "/api/config", owner, {"default": "deepseek", "models": {"deepseek": "deepseek-flash"}})
            yield url, owner, env
        finally:
            stop(process)
            model.shutdown()


def spool_unlocked(profile):
    import msvcrt

    lock = profile.with_suffix(".outbox") / "worker.lock"
    with lock.open("r+b") as file:
        try:
            msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError:
            return False
        msvcrt.locking(file.fileno(), msvcrt.LK_UNLCK, 1)
    return True


def check(executable, center, worker):
    user = win.windll.user32
    visible = bind(user, "IsWindowVisible", wt.BOOL, wt.HWND)
    is_window = bind(user, "IsWindow", wt.BOOL, wt.HWND)
    post = bind(user, "PostMessageW", wt.BOOL, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)
    with tempfile.TemporaryDirectory(prefix="ct-tray-qa-") as temp:
        root = Path(temp).resolve()
        installed = root / "installed"
        installed.mkdir()
        app = Path(shutil.copy2(executable, installed / "crafting-table.exe"))
        shutil.copy2(worker, installed / "crafting-table-worker.exe")
        with fresh_center(center, root) as (url, owner, env):
            state = lambda: api(url, "/api/state", owner)
            windows = lambda: [device for device in state()["devices"] if device["id"].startswith("windows-")]
            assert not any(device["registered"] for device in state()["devices"])
            environment = prepare_profile(root, url, owner, env)
            with acceptance_window(app, environment) as (name, desktop, process):
                by_name = lambda: windows_for(desktop, process.pid)
                main = until(lambda: by_name().get("工作台验收"))
                until(lambda: visible(main))
                tray = until(lambda: by_name().get("SlintSystemTrayWindow"))
                until(lambda: any(row["platform"] == "windows" and row["online"]
                                  for row in state()["clients"]))
                invoke_buttons(name, main, environment)
                device = until(lambda: next((device for device in windows() if device["online"]), None))
                assert len(windows()) == 1 and device["registered"], device
                saved = list((root / "Crafting Table QA" / "executors").glob("*/pairing.dpapi"))
                assert len(saved) == 1 and not saved[0].read_bytes().startswith(b"{")
                assert not spool_unlocked(saved[0])
                pairing = {"installation": device["id"].removeprefix("windows-"),
                           "credential_hash": "0" * 64, "computer_name": "qa-conflict"}
                for bearer, status in [(None, 401), (owner, 409)]:
                    try:
                        api(url, "/api/devices/windows-pair", bearer, pairing)
                    except HTTPError as error:
                        assert error.code == status, error
                    else:
                        raise AssertionError("An unauthorized or conflicting pair was accepted")
                print("PASS fresh Windows app paired from Settings, Devices and came online", flush=True)
                require(post(main, 0x0010, 0, 0))  # WM_CLOSE
                until(lambda: is_window(main) and not visible(main))
                print("PASS Windows closed its window and kept the tray alive", flush=True)

                phone = str(uuid4())
                phone_state = api(url, "/api/state?" + urlencode({"client": phone, "platform": "android"}), owner)
                assert any(row["id"] == phone and row["online"] for row in phone_state["clients"])
                complete_chat(url, owner, "窗口隐藏时的移动端任务", target=device["id"])
                assert is_window(main) and not visible(main)
                print("PASS simulated phone dispatched a job to the Windows executor while the window was hidden",
                      flush=True)

                # The locked Slint Windows backend forwards the native tray click via WM_APP + 1.
                require(post(tray, 0x8001, 1, 0x0202))  # WM_LBUTTONUP
                until(lambda: visible(main))
                assert by_name()["工作台验收"] == main
                print("PASS left-click tray notification restored the original Windows window", flush=True)
            until(lambda: spool_unlocked(saved[0]))
            # Reuse the saved protected profile with no executor command or pairing click.
            with acceptance_window(app, environment) as (_, desktop, process):
                until(lambda: windows_for(desktop, process.pid).get("工作台验收"))
                complete_chat(url, owner, "应用重启后自动恢复的移动端任务", target=device["id"])
                assert [row["id"] for row in windows()] == [device["id"]]
                print("PASS app restart reused the same Windows executor and accepted another job", flush=True)


if __name__ == "__main__":
    if os.name != "nt":
        raise SystemExit("Run this acceptance check on Windows")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, default=CENTER_BIN.with_name("crafting-table.exe"))
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    args = parser.parse_args()
    check(args.app.resolve(), args.center.resolve(), args.worker.resolve())
