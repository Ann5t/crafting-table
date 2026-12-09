"""Package Crafting Table's two Linux targets from a Cargo release target directory."""
import argparse
import gzip
import hashlib
import io
from pathlib import Path
import shutil
import tarfile
import tempfile
import tomllib
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
# Keep the official CLI and its distribution notices reproducible across releases.
CODEX_RELEASE = "rust-v0.175.0"
CODEX_RELEASE_URL = f"https://github.com/openai/codex/releases/download/{CODEX_RELEASE}"
CODEX_SOURCE_URL = f"https://raw.githubusercontent.com/openai/codex/{CODEX_RELEASE}"
TARGETS = {
    "x86_64-unknown-linux-gnu": (62, "9ed2110b4f0a2792faa7ee5a6bec2c56c14204470affbdef0f03c4c184299c42"),
    "aarch64-unknown-linux-gnu": (183, "c0a23098ae235cb4336e04fe86a19dc0ffc81bcbcc07f7c1cc5e39dc88e11bad"),
}
CODEX_NOTICES = {
    "LICENSE": "d17f227e4df5da1600391338865ce0f3055211760a36688f816941d58232d8dc",
    "NOTICE": "9d71575ecfd9a843fc1677b0efb08053c6ba9fd686a0de1a6f5382fd3c220915",
}


def verify_sha256(path, expected):
    with path.open("rb") as stream:
        actual = hashlib.file_digest(stream, "sha256").hexdigest()
    if actual != expected:
        raise ValueError(f"{path} does not match the pinned Codex SHA-256")


def checked_asset(cache, name, url, expected):
    path = cache / name
    if path.is_file():
        verify_sha256(path, expected)
        return path
    print(f"Downloading {name} ({CODEX_RELEASE})", flush=True)
    with tempfile.TemporaryDirectory(dir=cache) as folder:
        downloaded = Path(folder) / name
        with urlopen(url, timeout=60) as response, downloaded.open("wb") as stream:
            shutil.copyfileobj(response, stream)
        verify_sha256(downloaded, expected)
        downloaded.replace(path)
    return path


def add_elf(archive, name, stream, size, machine):
    header = stream.read(20)
    if header[:6] != b"\x7fELF\x02\x01" or int.from_bytes(header[18:20], "little") != machine:
        raise ValueError(f"{name} is not a 64-bit ELF for this target")
    stream.seek(0)
    item = tarfile.TarInfo(name)
    item.mode = 0o755
    item.size = size
    archive.addfile(item, stream)


def package(target, machine, version, target_dir, output, codex, notices):
    name = f"crafting-table-{version}-{target}"
    binaries = [target_dir / target / "release" / binary
                for binary in ("crafting-table-center", "crafting-table-worker")]
    installer = HERE / "install-server.sh"
    files = [installer, HERE / "install_server.py", HERE / "public_https.py",
             HERE / "install-media.py", HERE / "INSTALL.md",
             HERE / "crafting-table-center.service", HERE / "crafting-table-worker.service",
             HERE / "crafting-table-https.service", HERE.parent / "backup_center.py", *notices]
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as staging:
        destination = Path(staging) / (name + ".tar.gz")
        with destination.open("wb") as file, gzip.GzipFile(
            filename="", fileobj=file, mode="wb", mtime=0, compresslevel=6
        ) as compressed, tarfile.open(fileobj=compressed, mode="w") as archive:
            for binary in binaries:
                with binary.open("rb") as data:
                    add_elf(archive, f"{name}/{binary.name}", data, binary.stat().st_size, machine)
            with tarfile.open(codex, "r:gz") as upstream:
                binary = upstream.getmember(codex.name.removesuffix(".tar.gz"))
                if not binary.isfile():
                    raise ValueError(f"{binary.name} is not a regular file")
                with upstream.extractfile(binary) as data:
                    add_elf(archive, f"{name}/crafting-table-codex", data, binary.size, machine)
            for source in files:
                item = tarfile.TarInfo(f"{name}/{source.name}")
                item.mode = 0o755 if source == installer else 0o644
                data = source.read_bytes()
                if source not in notices:
                    data = data.replace(b"\r\n", b"\n")
                item.size = len(data)
                archive.addfile(item, io.BytesIO(data))
        destination.replace(output / destination.name)
        print(output / destination.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=PROJECT / "dist")
    parser.add_argument("--codex-cache", type=Path, help="directory for the pinned upstream files")
    args = parser.parse_args()
    with (PROJECT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    cache = args.codex_cache or args.target_dir / "codex-release" / CODEX_RELEASE
    cache.mkdir(parents=True, exist_ok=True)
    notices = [
        checked_asset(cache, f"Codex-{name}", f"{CODEX_SOURCE_URL}/{name}", digest)
        for name, digest in CODEX_NOTICES.items()
    ]
    for target, (machine, digest) in TARGETS.items():
        name = f"codex-{target.removesuffix('-gnu')}-musl.tar.gz"
        codex = checked_asset(cache, name, f"{CODEX_RELEASE_URL}/{name}", digest)
        package(target, machine, version, args.target_dir, args.out, codex, notices)
