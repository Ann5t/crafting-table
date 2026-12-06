"""Back up or restore a Crafting Table data directory. Requires standard Python 3.11+."""
import argparse
import hashlib
import json
import os
import re
import shutil
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path
from zipfile import ZIP_STORED, ZipFile

FIXED={"desk.sqlite3","owner.key","provider-vault/master.key","provider-vault/connections.sealed"}
def allowed(name):
    return name in FIXED or re.fullmatch(r"blobs/[0-9a-f]{64}",name) or re.fullmatch(r"[A-Za-z0-9_-]{1,64}\.device\.json",name)

def copy_checked(reader, writer):
    digest=hashlib.sha256()
    while chunk:=reader.read(1024*1024):
        digest.update(chunk)
        writer.write(chunk)
    return digest.hexdigest()

def export(folder, output):
    folder=folder.resolve(strict=True)
    output=output.absolute()
    if not (folder/"desk.sqlite3").is_file() or output.exists():
        raise ValueError("中心必须存在，备份目标须为新文件")
    uri=(folder/"desk.sqlite3").as_uri()+"?mode=rw"
    with tempfile.TemporaryDirectory(dir=folder,prefix=".snapshot-") as tmp:
        snapshot=Path(tmp)
        with closing(sqlite3.connect(uri,uri=True,timeout=20)) as guard, closing(sqlite3.connect(uri,uri=True)) as reader:
            guard.execute("BEGIN IMMEDIATE")
            with closing(sqlite3.connect(snapshot/"desk.sqlite3")) as saved:
                reader.backup(saved)
            names=[*FIXED-{"desk.sqlite3"},*(p.name for p in folder.glob("*.device.json"))]
            names.extend("blobs/"+p.name for p in (folder/"blobs").iterdir() if re.fullmatch(r"[0-9a-f]{64}",p.name))
            for name in sorted(names):
                src=folder/name
                if not src.exists():
                    if name=="owner.key": raise ValueError("中心缺少登录凭据")
                    continue
                if not allowed(name) or src.is_symlink() or not src.is_file():
                    raise ValueError("中心中存在不支持的文件")
                dest=snapshot/name
                dest.parent.mkdir(parents=True,exist_ok=True)
                try:os.link(src,dest)
                except OSError:shutil.copyfile(src,dest)
            guard.rollback()
        manifest={}
        with tempfile.NamedTemporaryFile(dir=output.parent,delete=False) as scratch:
            archive=Path(scratch.name)
        try:
            with ZipFile(archive,"w",ZIP_STORED,allowZip64=True) as z:
                for file in sorted(snapshot.rglob("*")):
                    if file.is_file():
                        name=file.relative_to(snapshot).as_posix()
                        with file.open("rb") as data,z.open(name,"w",force_zip64=True) as target:
                            manifest[name]=copy_checked(data,target)
                        if name.startswith("blobs/") and name[6:]!=manifest[name]:
                            raise ValueError("中心原件摘要不一致")
                z.writestr("manifest.json",json.dumps({"version":1,"sha256":manifest},sort_keys=True))
            with archive.open("rb+") as final:
                os.fsync(final.fileno())
            os.link(archive,output)
        finally:archive.unlink(missing_ok=True)

def restore(archive, target):
    target=target.absolute()
    if target.exists():raise ValueError("还原目标须为新目录")
    with tempfile.TemporaryDirectory(dir=target.parent,prefix=".restore-") as tmp, ZipFile(archive) as z:
        staged=Path(tmp)
        manifest_bytes=z.getinfo("manifest.json")
        if manifest_bytes.file_size>16*1024*1024:raise ValueError("备份清单过大")
        manifest=json.loads(z.read(manifest_bytes))
        names=manifest["sha256"]
        if manifest.get("version")!=1 or not {"desk.sqlite3","owner.key"}<=names.keys():
            raise ValueError("备份清单不完整")
        if len(z.infolist())!=1+len(names) or set(z.namelist())!=set(names)|{"manifest.json"}:
            raise ValueError("备份条目与清单不符")
        for name,digest in names.items():
            if not allowed(name) or not re.fullmatch(r"[0-9a-f]{64}",digest):
                raise ValueError("备份条目无效")
            file=staged/name
            file.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
            with z.open(name) as data,os.fdopen(os.open(file,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),"wb") as out:
                if copy_checked(data,out)!=digest or (name.startswith("blobs/") and name[6:]!=digest):
                    raise ValueError("备份文件摘要不一致")
        with closing(sqlite3.connect((staged/"desk.sqlite3").as_uri()+"?mode=ro",uri=True)) as db:
            if db.execute("PRAGMA integrity_check").fetchone()!=("ok",):
                raise ValueError("数据库完整性检查失败")
        # Reserve the destination exclusively. The on-disk marker prevents serving a partial restore.
        target.mkdir(mode=0o700)
        pending=target/".restore-pending"
        pending.touch(exist_ok=False)
        for item in staged.iterdir():os.replace(item,target/item.name)
        pending.unlink()

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    actions=parser.add_subparsers(dest="op",required=True)
    for op in ("backup","restore"):
        sub=actions.add_parser(op)
        sub.add_argument("source",type=Path)
        sub.add_argument("destination",type=Path)
    args=parser.parse_args()
    (export if args.op=="backup" else restore)(args.source,args.destination)
    print("OK")
