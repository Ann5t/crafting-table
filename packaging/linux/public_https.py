"""Prepare the optional managed public HTTPS listener for the Linux installer."""
import base64
from contextlib import closing
import errno
import hashlib
import http.client
import ipaddress
import json
import platform
import re
import socket
import ssl
import tarfile
import time
import urllib.parse
import urllib.request


VERSION = "2.11.9"
# Upstream release archive digests from https://github.com/caddyserver/caddy/releases/tag/v2.11.9
ARCHIVES = {
    "x86_64": ("amd64", 18020988, "5b8cb7faf8726a2028ad96a66e54e6e81e8f361bc6175e5d22bbd997cc5177fb"),
    "aarch64": ("arm64", 16342262, "5e377cff994fc9362a6fcf695c53f226cfca3a3ef85bd3a3687cf252d6310165"),
}
LOOPBACK = "http://127.0.0.1:8765"
OPENER = urllib.request.build_opener()


def public_origin(value):
    value = value.strip()
    error = "请输入自己的公网域名、IP 或使用标准 443 端口的 HTTPS 地址。"
    try:
        address = ipaddress.ip_address(value)
    except ValueError:
        address = None
    if address is not None and address.version == 6:
        value = f"[{address}]"
    try:
        url = urllib.parse.urlsplit(value if "://" in value else f"https://{value}")
        if (url.scheme != "https" or not url.hostname or url.port not in (443, None)
                or url.username is not None or url.path not in ("", "/")
                or any(char.isspace() or ord(char) < 32 or char in "?#\\" for char in value)):
            raise ValueError(error)
        host = url.hostname
        if "%" in host:
            raise ValueError(error)
        try:
            address = ipaddress.ip_address(host)
        except ValueError:
            host = host[:-1] if host.endswith(".") else host
            host = host.encode("idna").decode("ascii").lower()
            labels = host.split(".")
            if (len(host) > 253 or len(labels) < 2 or labels[-1].isdigit()
                    or labels[-1] in ("localhost", "local", "internal")
                    or not all(re.fullmatch("[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                               for label in labels)):
                raise ValueError(error)
            return f"https://{host}"
        if not address.is_global or address.is_multicast or address.is_reserved:
            raise ValueError(error)
        host = f"[{address}]" if address.version == 6 else str(address)
        return f"https://{host}"
    except (UnicodeError, ValueError) as exc:
        raise ValueError(error) from exc


def caddyfile(origin):
    host = urllib.parse.urlsplit(origin).hostname
    try:
        ipaddress.ip_address(host)
    except ValueError:
        default_sni, profile = "", ""
    else:
        default_sni = f"\tdefault_sni {host}\n"
        profile = "\t\t\tprofile shortlived\n"
    return (
        "{\n\tadmin off\n\tpersist_config off\n\tauto_https disable_redirects\n"
        f"{default_sni}}}\n\n{origin} {{\n"
        "\ttls {\n\t\tissuer acme {\n"
        "\t\t\tdir https://acme-v02.api.letsencrypt.org/directory\n"
        f"{profile}\t\t\tdisable_http_challenge\n\t\t}}\n\t}}\n"
        "\treverse_proxy 127.0.0.1:8765\n}\n"
    )


def ensure_free_port():
    families = [(socket.AF_INET, ("0.0.0.0", 443))]
    if socket.has_ipv6:
        families.append((socket.AF_INET6, ("::", 443)))
    for family, address in families:
        try:
            with socket.socket(family) as probe:
                probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                if family == socket.AF_INET6:
                    probe.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
                probe.bind(address)
        except OSError as exc:
            # An IPv6 socket may be compiled in but unavailable on this host.
            if family == socket.AF_INET6 and exc.errno in (errno.EAFNOSUPPORT, errno.EADDRNOTAVAIL):
                continue
            raise RuntimeError(
                "TCP 443 已有服务或暂不可用。如果已有 HTTPS 反代，请保留它，"
                "用 --with-worker 安装中心，再用 --connection-code HTTPS地址。"
            ) from exc


def obtain_caddy(scratch, local_archive=None):
    try:
        arch, expected_size, expected_hash = ARCHIVES[platform.machine()]
    except KeyError as exc:
        raise RuntimeError("公网 HTTPS 安装仅提供 Linux x86_64 和 aarch64 的 Caddy。") from exc
    filename = f"caddy_{VERSION}_linux_{arch}.tar.gz"
    archive = local_archive or scratch / filename
    if local_archive is None:
        try:
            with OPENER.open(
                f"https://github.com/caddyserver/caddy/releases/download/v{VERSION}/{filename}",
                timeout=25,
            ) as reply, archive.open("wb") as target:
                remaining = expected_size + 1
                while remaining:
                    chunk = reply.read(min(256 * 1024, remaining))
                    if not chunk:
                        break
                    target.write(chunk)
                    remaining -= len(chunk)
        except OSError as exc:
            raise RuntimeError(
                f"无法下载 {filename}。可在电脑下载 Caddy 官方发行包并上传，"
                "给安装命令添加 --caddy-archive 文件路径。"
            ) from exc
    digest = hashlib.sha256()
    with archive.open("rb") as source:
        if archive.stat().st_size != expected_size:
            raise RuntimeError(f"Caddy 发行包大小不符。需要 {filename}。")
        for chunk in iter(lambda: source.read(256 * 1024), b""):
            digest.update(chunk)
        if digest.hexdigest() != expected_hash:
            raise RuntimeError(f"Caddy 发行包 SHA-256 校验失败。需要官方 {filename}。")
        source.seek(0)
        with tarfile.open(fileobj=source, mode="r:gz") as package:
            binary = package.getmember("caddy")
            if not binary.isfile():
                raise RuntimeError("Caddy 发行包缺少可用的程序。")
            dest = scratch / "caddy"
            with package.extractfile(binary) as program, dest.open("wb") as target:
                for chunk in iter(lambda: program.read(256 * 1024), b""):
                    target.write(chunk)
    return dest


def https_ready(origin, *, local, wait=34):
    url = urllib.parse.urlsplit(origin)
    request = (
        f"GET /api/health HTTP/1.1\r\nHost: {url.netloc}\r\n"
        "Accept: application/json\r\nConnection: close\r\n\r\n"
    ).encode("ascii")
    context = ssl.create_default_context()
    deadline = time.monotonic() + wait
    while True:
        try:
            with socket.create_connection(("127.0.0.1" if local else url.hostname, 443), timeout=2) as tcp:
                with context.wrap_socket(tcp, server_hostname=url.hostname) as tls:
                    tls.sendall(request)
                    with closing(http.client.HTTPResponse(tls)) as reply:
                        reply.begin()
                        if reply.status == 200:
                            data = json.loads(reply.read(4096))
                            if isinstance(data, dict) and data.get("service") == "crafting-table" and data.get("ok") is True:
                                return True
        except (OSError, ValueError, http.client.HTTPException):
            pass
        if time.monotonic() >= deadline:
            return False
        time.sleep(1)


def connection_code(endpoint, token):
    if not re.fullmatch(r"[!-~]{1,256}", token):
        raise RuntimeError("管理凭据格式不符合预期。请检查中心的数据目录。")
    data = json.dumps({"url": endpoint, "token": token}, separators=(",", ":")).encode("utf-8")
    return "ct-connect-v1:" + base64.urlsafe_b64encode(data).decode("ascii").rstrip("=")
