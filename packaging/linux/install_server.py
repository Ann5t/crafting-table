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

import public_https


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
LOOPBACK = public_https.LOOPBACK
HTTPS_CONFIG = Path("/etc/crafting-table-https")
HTTPS_UNIT = f"{PREFIX}https.service"
HTTPS_BINARY = f"{PREFIX}caddy"
PAIRING = "node.device.json"
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def command(*args, capture=False, check=True):
    return subprocess.run(args, check=check, capture_output=capture, text=True)


def missing_runtime_packages(roles):
    missing = []
    if not all(shutil.which(program) for program in ("pdfinfo", "pdftoppm", "pdftotext")):
        missing.append("poppler-utils")
    if "worker" in roles and not shutil.which("bwrap"):
        missing.append("bubblewrap")
    if "center" not in roles:
        return missing
    try:
        report = command("tesseract", "--list-langs", capture=True, check=False)
    except OSError:
        missing.append("tesseract-ocr")
        languages = []
    else:
        languages = report.stdout.splitlines() if report.returncode == 0 else []
    missing.extend(package for lang, package in (("eng", "tesseract-ocr-eng"), ("chi_sim", "tesseract-ocr-chi-sim"))
                   if lang not in languages)
    return missing


def prepare_runtime(roles):
    missing = missing_runtime_packages(roles)
    if not missing:
        return
    if shutil.which("apt-get"):
        print(f"正在安装工作台所需的系统组件：{' '.join(missing)}。", flush=True)
        try:
            command("apt-get", "update")
            command("env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "install",
                    "-y", "--no-install-recommends", *missing)
        except (OSError, subprocess.CalledProcessError):
            print("未能通过 apt 准备系统组件。工作台安装会继续。", file=sys.stderr)
        else:
            missing = missing_runtime_packages(roles)
    if missing:
        print(f"工作台系统组件尚未就绪。请补装 {' '.join(missing)}。",
              file=sys.stderr)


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


def installed_public_origin():
    location = HTTPS_CONFIG / "public-url"
    if not available(location):
        return None
    try:
        return public_https.public_origin(location.read_text(encoding="utf-8"))
    except ValueError as exc:
        raise RuntimeError(f"已保存的公网地址无效。请检查 {location}。") from exc


def print_connection_code(endpoint):
    key = STATE / "owner.key"
    if not available(key) or not key.is_file():
        raise RuntimeError("还没有找到中心管理凭据。请先安装并启动工作台中心。")
    print(public_https.connection_code(endpoint, key.read_text(encoding="utf-8").strip()))


def export_connection_code(requested):
    managed = installed_public_origin()
    endpoint = requested or managed or LOOPBACK
    if endpoint != LOOPBACK and not public_https.https_ready(endpoint, local=endpoint == managed, wait=8):
        raise RuntimeError(
            "HTTPS 尚未通过证书与工作台健康检查。请核对公网地址、TCP 443 和反代状态。"
        )
    print_connection_code(endpoint)


def print_next_step(args):
    endpoint = args.public_address or LOOPBACK
    if args.public_address:
        if not public_https.https_ready(endpoint, local=True):
            print(f"中心和 HTTPS 服务已启动。{endpoint} 正等待有效证书。")
            print("请核对公网 TCP 443 和 DNS，稍后运行 sudo ./install-server.sh --connection-code。")
            print(f"证书日志：sudo journalctl -u {HTTPS_UNIT} -n 50")
            return
        print(f"公网 HTTPS 已通过证书与工作台健康检查 {endpoint}")
    if not sys.stdout.isatty():
        print(f"在私有终端运行 sudo ./install-server.sh --connection-code {endpoint} 查看连接码。")
        return
    print("在新版工作台的「管理凭据或连接码」粘贴下面一整行，再点「连接中心」。请自行保管连接码。")
    print_connection_code(endpoint)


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

    def prepare_https(self):
        active, enabled = service_status(HTTPS_UNIT)
        self.original_units[HTTPS_UNIT] = active, enabled
        if active != "active":
            public_https.ensure_free_port()
        new_config_folder = not available(HTTPS_CONFIG)
        directory(HTTPS_CONFIG, 0, 0, 0o755)
        if new_config_folder:
            HTTPS_CONFIG.chmod(0o755)
        if not HTTPS_CONFIG.stat().st_mode & stat.S_IXOTH:
            raise RuntimeError(f"HTTPS 服务需要读取安装器配置目录 {HTTPS_CONFIG}。")
        binary = BIN / HTTPS_BINARY
        current = ""
        if available(binary) and self.args.caddy_archive is None:
            current = command(binary, "version", capture=True, check=False).stdout
        binary_changed = False
        if not current.startswith(f"v{public_https.VERSION} ") and current.strip() != f"v{public_https.VERSION}":
            print(f"正在准备公网 HTTPS 代理 Caddy {public_https.VERSION}。", flush=True)
            source = public_https.obtain_caddy(self.scratch, self.args.caddy_archive)
            binary_changed = self.publish(source, binary, 0o755, validation="version")

        config = self.scratch / "Caddyfile"
        config.write_text(public_https.caddyfile(self.args.public_address), encoding="utf-8")
        try:
            command("env", f"XDG_DATA_HOME={self.scratch}", f"XDG_CONFIG_HOME={self.scratch}",
                    binary, "validate", "--config", config, "--adapter", "caddyfile", capture=True)
        except subprocess.CalledProcessError as exc:
            raise RuntimeError("HTTPS 配置校验失败。\n" + exc.stderr.strip()) from exc
        config_changed = self.publish(config, HTTPS_CONFIG / "Caddyfile", 0o644)
        unit_changed = self.publish(BUNDLE / HTTPS_UNIT, UNITS / HTTPS_UNIT, 0o644)
        origin = self.scratch / "public-url"
        origin.write_text(self.args.public_address + "\n", encoding="utf-8")
        self.publish(origin, HTTPS_CONFIG / "public-url", 0o600)
        return binary_changed or config_changed or unit_changed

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
        prepare_runtime(self.units)
        with_worker = "worker" in self.units
        https_changed = self.prepare_https() if self.args.public_address else None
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
        if with_worker:
            directory(STATE / "codex-workspace", self.uid, self.gid, 0o700)
            changed["worker"] |= self.prepare_worker()
        service("daemon-reload")
        for role in self.units:
            name = f"{PREFIX}{role}.service"
            self.activate(name, changed[role])
            if role == "center":
                check_center()
            if service_status(name)[0] != "active":
                raise RuntimeError(f"请检查服务状态 {name}")
        if https_changed is not None:
            self.activate(HTTPS_UNIT, https_changed)
            if service_status(HTTPS_UNIT)[0] != "active":
                raise RuntimeError(f"HTTPS 服务未能启动。请查看 journalctl -u {HTTPS_UNIT}。")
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
    public = parser.add_mutually_exclusive_group()
    public.add_argument("--guided", action="store_true", help="输入公网域名或 IP，自动配置中心和 HTTPS")
    public.add_argument("--public-address", help="直接指定要安装的公网 HTTPS 域名或 IP")
    public.add_argument("--connection-code", nargs="?", const="", metavar="HTTPS地址",
                        help="只显示连接码；省略地址时沿用上次设置")
    parser.add_argument("--caddy-archive", type=Path, help="公网安装时使用预下载的官方 Caddy 发行包")
    parser.add_argument("--device-config", type=Path, help="独立执行端首次安装时使用的配对文件")
    parser.add_argument("--server", help="修改独立执行端的中心 HTTPS 地址并保留设备身份")
    args = parser.parse_args()
    if (args.device_config or args.server) and not args.worker_only:
        parser.error("--device-config 和 --server 需要与 --worker-only 一起使用。")
    if args.worker_only and (args.guided or args.public_address or args.connection_code is not None):
        parser.error("独立执行端不配置中心或 HTTPS。")
    if args.connection_code is not None and (args.with_worker or args.caddy_archive):
        parser.error("--connection-code 只查看连接码，请单独使用。")
    if args.public_address is not None and not args.public_address.strip():
        parser.error("--public-address 需要输入自己的公网域名或 IP。")
    if args.guided:
        try:
            args.public_address = input("输入自己的公网域名或 IP（仅本机试用可留空）\n> ").strip()
        except EOFError:
            parser.error("未读到地址。无人值守安装可用 --public-address。")
    if args.caddy_archive and not args.public_address:
        parser.error("--caddy-archive 需要指定公网地址。")
    if args.guided or args.public_address:
        args.with_worker = True
    for name in ("public_address", "connection_code"):
        address = getattr(args, name)
        if address and not (name == "connection_code" and address == LOOPBACK):
            try:
                setattr(args, name, public_https.public_origin(address))
            except ValueError as exc:
                parser.error(str(exc))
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
    if args.connection_code is not None:
        export_connection_code(args.connection_code)
        return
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
    if args.guided or args.public_address:
        print_next_step(args)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
        print(exc, file=sys.stderr)
        sys.exit(1)
