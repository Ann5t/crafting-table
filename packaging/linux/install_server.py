"""Install the Linux services and migrate an existing antou deployment."""
import argparse
import fcntl
import filecmp
import grp
import json
import os
from pathlib import Path
import pwd
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request


BUNDLE = Path(__file__).resolve().parent
STATE = Path("/var/lib/crafting-table")
LEGACY_STATE = Path("/var/lib/antou")
WORKER_ENV = Path("/etc/crafting-table/worker.env")
LEGACY_WORKER_ENV = Path("/etc/antou/worker.env")
BIN = Path("/usr/local/bin")
UNITS = Path("/etc/systemd/system")
RUN = Path("/run")
ACCOUNT = "crafting-table"
PREFIX = "crafting-table-"
LOOPBACK = "http://127.0.0.1:8765"
PAIRING = "node.device.json"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def command(*args, capture=False, check=True):
    return subprocess.run(args, check=check, capture_output=capture, text=True)


def service(action, *options):
    command("systemctl", action, *options)


def service_status(unit):
    active = command("systemctl", "is-active", unit, capture=True, check=False).stdout.strip()
    enabled = command("systemctl", "is-enabled", unit, capture=True, check=False).stdout.strip()
    return active, enabled


def available(path):
    if path.is_symlink():
        raise RuntimeError(f"请先检查符号链接 {path}")
    return path.exists()


def directory(path, uid, gid, mode):
    if not available(path):
        path.mkdir(mode=mode)
        os.chown(path, uid, gid)
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode) or (info.st_uid, info.st_gid) != (uid, gid):
        raise RuntimeError(f"目录所有者不符合预期。请检查 {path}")


def installer_lock(folder):
    directory(folder, 0, 0, 0o700)
    if folder.stat().st_mode & 0o077:
        raise RuntimeError(f"安装锁目录必须是 root 私有目录。请检查 {folder}")
    fd = os.open(folder / "lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError as exc:
        os.close(fd)
        raise RuntimeError("另一个工作台安装正在执行。") from exc
    return fd


def account_ids():
    try:
        grp.getgrnam(ACCOUNT)
    except KeyError:
        command("groupadd", "--system", ACCOUNT)
    try:
        pwd.getpwnam(ACCOUNT)
    except KeyError:
        command("useradd", "--system", "--gid", ACCOUNT, "--home-dir", STATE,
                "--shell", "/usr/sbin/nologin", "--no-create-home", ACCOUNT)
    uid = pwd.getpwnam(ACCOUNT).pw_uid
    gid = grp.getgrnam(ACCOUNT).gr_gid
    if not uid or not gid:
        raise RuntimeError("工作台需要独立的服务账号和用户组。")
    return uid, gid


def copy_atomic(source, target, mode, uid, gid, validation=None):
    fd, name = tempfile.mkstemp(prefix=f".{target.name}.", dir=target.parent)
    stage = Path(name)
    try:
        with os.fdopen(fd, "wb") as stream, source.open("rb") as data:
            shutil.copyfileobj(data, stream)
        stage.chmod(mode)
        os.chown(stage, uid, gid)
        if validation:
            command("runuser", "-u", ACCOUNT, "-g", ACCOUNT, "--", stage, validation,
                    capture=True)
        stage.replace(target)
    finally:
        stage.unlink(missing_ok=True)


def pairing_record(path):
    if not available(path) or not path.is_file():
        raise RuntimeError(f"没有找到设备配对文件 {path}")
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (UnicodeError, ValueError) as exc:
        raise RuntimeError(f"请检查设备配对文件的 JSON 格式 {path}") from exc
    if not isinstance(record, dict) or not all(
        isinstance(record.get(field), str) and record[field] for field in ("id", "token", "server")
    ):
        raise RuntimeError(f"设备配对文件缺少 id、token 或 server。请检查 {path}")
    return record


def check_center():
    for _ in range(15):
        try:
            with OPENER.open(LOOPBACK + "/api/health", timeout=2) as reply:
                record = json.load(reply)
            if record.get("service") == "crafting-table" and record.get("ok") is True:
                return
        except (OSError, ValueError, urllib.error.URLError):
            pass
        time.sleep(1)
    raise RuntimeError("工作台中心健康检查未通过。请查看 journalctl -u crafting-table-center。")


class Installation:
    def __init__(self, args, scratch, uid, gid):
        self.args, self.scratch, self.uid, self.gid = args, scratch, uid, gid
        self.original_units = {}
        self.stopped_legacy = []
        self.disabled_legacy = []
        self.touched_units = []
        self.saved_files = {}
        self.created_state = False
        self.units = ("worker",) if args.worker_only else ("center",)
        self.legacy = {role: service_status(f"antou-{role}.service")
                       for role in ("center", "worker")}
        current_worker = available(UNITS / f"{PREFIX}worker.service")
        old_worker = available(UNITS / "antou-worker.service")
        if args.worker_only:
            if (available(UNITS / "antou-center.service")
                    or available(UNITS / f"{PREFIX}center.service")
                    or self.legacy["center"][0] == "active"):
                raise RuntimeError("该服务器已有中心服务，请使用中心的升级方式。")
        elif args.with_worker or current_worker or (
            old_worker and available(LEGACY_STATE / PAIRING)
        ):
            self.units += ("worker",)
        self.migrate = available(LEGACY_STATE) and not available(STATE)
        if available(STATE) and any(
            self.legacy[role][0] in ("active", "activating", "reloading") for role in self.units
        ):
            raise RuntimeError("新数据目录和运行中的旧服务同时存在。请先确认使用哪份数据。")

    def save(self, path):
        if path in self.saved_files:
            return
        previous = None
        if available(path):
            info = path.stat()
            if not stat.S_ISREG(info.st_mode):
                raise RuntimeError(f"请检查不是普通文件的路径 {path}")
            saved = self.scratch / f"saved-{len(self.saved_files)}"
            shutil.copyfile(path, saved)
            previous = saved, stat.S_IMODE(info.st_mode), info.st_uid, info.st_gid
        self.saved_files[path] = previous

    def publish(self, source, target, mode, uid=0, gid=0, validation=None):
        if available(target):
            info = target.stat()
            if (stat.S_ISREG(info.st_mode)
                    and (stat.S_IMODE(info.st_mode), info.st_uid, info.st_gid) == (mode, uid, gid)
                    and filecmp.cmp(source, target, shallow=False)):
                return False
        self.save(target)
        copy_atomic(source, target, mode, uid, gid, validation)
        return True

    def prepare_state(self):
        for role in reversed(self.units):
            name = f"antou-{role}.service"
            if self.legacy[role][0] in ("active", "activating", "reloading", "deactivating"):
                self.stopped_legacy.append(name)
                service("stop", name)
        if available(STATE):
            directory(STATE, self.uid, self.gid, 0o700)
            return
        staged_state = self.scratch / "state"
        staged_state.mkdir(mode=0o700)
        if self.migrate:
            command("cp", "-a", "--reflink=auto", "--",
                    f"{LEGACY_STATE}/.", staged_state)
        command("chown", "-hRP", "--", f"{self.uid}:{self.gid}", staged_state)
        staged_state.chmod(0o700)
        staged_state.rename(STATE)
        self.created_state = True

    def prepare_worker(self):
        env_changed = False
        if not available(WORKER_ENV) and available(LEGACY_WORKER_ENV):
            directory(WORKER_ENV.parent, 0, 0, 0o755)
            env_changed = self.publish(LEGACY_WORKER_ENV, WORKER_ENV, 0o600)
        path = STATE / PAIRING
        exists = available(path)
        if self.args.device_config and exists:
            raise RuntimeError("已存在设备配对。请使用 --server 修改地址以保留原设备身份。")
        if not exists and not self.args.worker_only:
            self.save(path)
            command("runuser", "-u", ACCOUNT, "-g", ACCOUNT, "--",
                    BIN / f"{PREFIX}center", "--data", STATE, "pair", "center",
                    "--server", LOOPBACK, "--out", path)
            return True
        source = self.args.device_config or path
        record = pairing_record(source)
        if self.args.worker_only and record["id"] == "center":
            raise RuntimeError("此配对仅用于与中心同机的执行端。请提供独立设备的配对文件。")
        if self.args.server and record["server"] != self.args.server:
            record["server"] = self.args.server
            source = self.scratch / "pairing"
            source.write_text(json.dumps(record, ensure_ascii=False) + "\n", encoding="utf-8")
        changed = self.publish(source, path, 0o600, self.uid, self.gid)
        return env_changed or changed

    def activate(self, name, changed):
        old_active, old_enabled = self.original_units[name]
        if old_active == "active" and old_enabled == "enabled" and not changed:
            return
        self.touched_units.append(name)
        if old_enabled != "enabled":
            service("enable", name)
        if old_active != "active":
            service("start", name)
        elif changed:
            service("restart", name)

    def install(self):
        for role in self.units:
            name = f"{PREFIX}{role}.service"
            self.original_units[name] = service_status(name)
            for file in (BUNDLE / f"{PREFIX}{role}", BUNDLE / name):
                if not file.is_file():
                    raise RuntimeError(f"安装包缺少 {file.name}")
        changed = {}
        for role in self.units:
            binary = f"{PREFIX}{role}"
            name = f"{binary}.service"
            flag = "--version" if role == "center" else "--capabilities"
            binary_changed = self.publish(BUNDLE / binary, BIN / binary, 0o755, validation=flag)
            unit_changed = self.publish(BUNDLE / name, UNITS / name, 0o644)
            changed[role] = binary_changed or unit_changed
        self.publish(BUNDLE / "backup_center.py", BIN / f"{PREFIX}backup.py", 0o644)
        self.prepare_state()
        if "worker" in self.units and self.prepare_worker():
            changed["worker"] = True
        service("daemon-reload")
        for role in self.units:
            name = f"{PREFIX}{role}.service"
            self.activate(name, changed[role])
            if role == "center":
                check_center()
            if service_status(name)[0] != "active":
                raise RuntimeError(f"请检查服务状态 {name}")
        for role in self.units:
            if self.legacy[role][1] in ("enabled", "enabled-runtime"):
                name = f"antou-{role}.service"
                self.disabled_legacy.append((name, self.legacy[role][1]))
                service("disable", name)
        if "center" in self.units:
            print(f"工作台中心已通过本机检查 {LOOPBACK}/api/health")
        if "worker" in self.units:
            print("工作台执行端已启动。")

    def rollback(self):
        errors = []

        def attempt(function, *args, **kwargs):
            try:
                function(*args, **kwargs)
            except Exception as exc:
                errors.append(str(exc))

        for name in reversed(self.touched_units):
            attempt(service, "stop", name)
            if self.original_units[name][1] != "enabled":
                attempt(service, "disable", name)
        for path, previous in reversed(list(self.saved_files.items())):
            if previous is None:
                attempt(path.unlink, missing_ok=True)
            else:
                attempt(copy_atomic, previous[0], path, *previous[1:])
        if self.created_state:
            attempt(STATE.rename, self.scratch / "failed-state")
        if self.saved_files:
            attempt(service, "daemon-reload")
        for name in self.touched_units:
            active, enabled = self.original_units[name]
            if enabled == "enabled-runtime":
                attempt(service, "enable", "--runtime", name)
            if active == "active":
                attempt(service, "start", name)
        for name, enabled in self.disabled_legacy:
            if enabled == "enabled-runtime":
                attempt(service, "enable", "--runtime", name)
            else:
                attempt(service, "enable", name)
        for name in reversed(self.stopped_legacy):
            if self.legacy[name[len("antou-"):-len(".service")]][0] != "deactivating":
                attempt(service, "start", name)
        return errors


def parse_args():
    parser = argparse.ArgumentParser(description="安装或升级工作台 Linux 服务")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--with-worker", action="store_true", help="同时安装云机上的同机执行端")
    mode.add_argument("--worker-only", action="store_true", help="只安装或迁移独立执行端")
    parser.add_argument("--device-config", type=Path, help="独立执行端首次安装时使用的配对文件")
    parser.add_argument("--server", help="修改独立执行端的中心 HTTPS 地址并保留设备身份")
    args = parser.parse_args()
    if (args.device_config or args.server) and not args.worker_only:
        parser.error("--device-config 和 --server 需要与 --worker-only 一起使用。")
    if args.server:
        try:
            parsed = urllib.parse.urlsplit(args.server)
            parsed.port
            if (parsed.scheme != "https" or not parsed.hostname
                    or parsed.username is not None or "?" in args.server or "#" in args.server
                    or any(char.isspace() for char in args.server)):
                raise ValueError
        except ValueError:
            parser.error("--server 需要完整的 HTTPS 地址，请把配对凭据留在设备配对文件中。")
    return args


def interrupted(signum, _):
    raise InterruptedError(f"安装收到信号 {signum}")


def main():
    args = parse_args()
    if os.geteuid() != 0:
        raise RuntimeError("请用 sudo 运行服务端安装。")
    os.umask(0o077)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupted)
    locks = [installer_lock(RUN / "crafting-table-install")]
    old_lock = RUN / "antou-install"
    if available(LEGACY_STATE) or available(old_lock):
        locks.append(installer_lock(old_lock))
    scratch = None
    keep_scratch = False
    try:
        uid, gid = account_ids()
        scratch = Path(tempfile.mkdtemp(prefix=".crafting-table-install-", dir=STATE.parent))
        install = Installation(args, scratch, uid, gid)
        try:
            install.install()
        except Exception:
            errors = install.rollback()
            keep_scratch = bool(errors or (scratch / "failed-state").exists())
            if keep_scratch:
                print(f"升级失败，迁回证据及文件保存在 {scratch}", file=sys.stderr)
            for error in errors:
                print(f"自动回退出错：{error}", file=sys.stderr)
            raise
    finally:
        if scratch is not None and not keep_scratch:
            shutil.rmtree(scratch)
        for fd in locks:
            os.close(fd)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
        print(exc, file=sys.stderr)
        sys.exit(1)
