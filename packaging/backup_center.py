"""Back up or restore a Crafting Table data directory. Requires standard Python 3.11+."""

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import tempfile
from zipfile import ZIP_STORED, ZipFile


FIXED = {
    "desk.sqlite3", "owner.key", "provider-vault/master.key",
    "provider-vault/connections.sealed", "provider-vault/chatgpt-plan.sealed",
}
BLOB_NAME = re.compile(r"[0-9a-f]{64}")
DEVICE_NAME = re.compile(r"[A-Za-z0-9_-]{1,64}\.device\.json")


def allowed(name):
    return (name in FIXED
            or name.startswith("blobs/") and BLOB_NAME.fullmatch(name[6:]) is not None
            or DEVICE_NAME.fullmatch(name) is not None)


def copy_checked(reader, writer):
    digest = hashlib.sha256()
    while chunk := reader.read(1024 * 1024):
        digest.update(chunk)
        writer.write(chunk)
    return digest.hexdigest()


def snapshot_files(folder, snapshot):
    source_db = folder / "desk.sqlite3"
    blob_dir = folder / "blobs"
    for path in (source_db, blob_dir, folder / "provider-vault"):
        if path.is_symlink():
            raise ValueError("中心中存在不支持的符号链接")
    uri = source_db.as_uri() + "?mode=rw"
    with closing(sqlite3.connect(uri, uri=True, timeout=20)) as guard, \
            closing(sqlite3.connect(uri, uri=True)) as reader:
        guard.execute("BEGIN IMMEDIATE")
        with closing(sqlite3.connect(snapshot / "desk.sqlite3")) as saved:
            reader.backup(saved)
        names = FIXED - {"desk.sqlite3"}
        names.update(path.name for path in folder.glob("*.device.json") if allowed(path.name))
        names.update("blobs/" + path.name for path in blob_dir.iterdir() if BLOB_NAME.fullmatch(path.name))
        for name in sorted(names):
            source = folder / name
            if source.is_symlink():
                raise ValueError("中心中存在不支持的符号链接")
            if not source.exists():
                if name == "owner.key":
                    raise ValueError("中心缺少登录凭据")
                continue
            if not source.is_file():
                raise ValueError("中心中存在不支持的文件")
            target = snapshot / name
            target.parent.mkdir(parents=True, exist_ok=True)
            try:
                os.link(source, target)
            except OSError:
                shutil.copyfile(source, target)
        guard.rollback()


def export(folder, output):
    folder = folder.resolve(strict=True)
    output = output.absolute()
    if not (folder / "desk.sqlite3").is_file() or output.exists():
        raise ValueError("中心必须存在，备份目标须为新文件")
    with tempfile.TemporaryDirectory(dir=folder, prefix=".snapshot-") as scratch:
        snapshot = Path(scratch)
        snapshot_files(folder, snapshot)
        manifest = {}
        with tempfile.NamedTemporaryFile(dir=output.parent, delete=False) as stream:
            archive = Path(stream.name)
        try:
            with ZipFile(archive, "w", ZIP_STORED, allowZip64=True) as package:
                for file in sorted(snapshot.rglob("*")):
                    if file.is_file():
                        name = file.relative_to(snapshot).as_posix()
                        with file.open("rb") as reader, package.open(name, "w", force_zip64=True) as writer:
                            manifest[name] = copy_checked(reader, writer)
                        if name.startswith("blobs/") and name[6:] != manifest[name]:
                            raise ValueError("中心原件摘要不一致")
                package.writestr("manifest.json", json.dumps({"version": 1, "sha256": manifest}, sort_keys=True))
            with archive.open("rb+") as stream:
                os.fsync(stream.fileno())
            if os.name == "nt":
                # On Windows, rename is exclusive even when the destination volume lacks hard links.
                archive.rename(output)
            else:
                os.link(archive, output)
        finally:
            archive.unlink(missing_ok=True)


def restore(archive, target):
    target = target.absolute()
    if target.exists():
        raise ValueError("还原目标须为新目录")
    with tempfile.TemporaryDirectory(dir=target.parent, prefix=".restore-") as scratch, ZipFile(archive) as package:
        staged = Path(scratch)
        manifest_info = package.getinfo("manifest.json")
        if manifest_info.file_size > 16 * 1024 * 1024:
            raise ValueError("备份清单过大")
        manifest = json.loads(package.read(manifest_info))
        hashes = manifest["sha256"]
        if manifest.get("version") != 1 or not {"desk.sqlite3", "owner.key"} <= hashes.keys():
            raise ValueError("备份清单不完整")
        if len(package.infolist()) != 1 + len(hashes) or set(package.namelist()) != set(hashes) | {"manifest.json"}:
            raise ValueError("备份条目与清单不符")
        for name, digest in hashes.items():
            if not allowed(name) or not BLOB_NAME.fullmatch(digest):
                raise ValueError("备份条目无效")
            file = staged / name
            file.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            with package.open(name) as reader, os.fdopen(os.open(file, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as writer:
                if copy_checked(reader, writer) != digest or (name.startswith("blobs/") and name[6:] != digest):
                    raise ValueError("备份文件摘要不一致")
        with closing(sqlite3.connect((staged / "desk.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
            if db.execute("PRAGMA integrity_check").fetchone() != ("ok",):
                raise ValueError("数据库完整性检查失败")
        # The marker prevents serving data if publication is interrupted.
        target.mkdir(mode=0o700)
        pending = target / ".restore-pending"
        pending.touch(exist_ok=False)
        for item in staged.iterdir():
            os.replace(item, target / item.name)
        pending.unlink()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="operation", required=True)
    for command in ("backup", "restore"):
        subparser = actions.add_parser(command)
        subparser.add_argument("source", type=Path)
        subparser.add_argument("destination", type=Path)
    args = parser.parse_args()
    (export if args.operation == "backup" else restore)(args.source, args.destination)
    print("OK")
