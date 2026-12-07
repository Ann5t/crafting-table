"""Exercise hot backup, manifest validation and a clean restore with release binaries."""

import argparse
import base64
from contextlib import ExitStack
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4
from zipfile import ZipFile

from native_e2e import CENTER_BIN, HIDDEN, ROOT, api, free_port, healthy, stop, until


def check(center):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="crafting-backup-")))
        program = ROOT / "packaging" / "backup_center.py"

        def start(data):
            port = free_port()
            url = f"http://127.0.0.1:{port}"
            proc = subprocess.Popen([center, "--data", data, "serve", "--port", str(port)],
                                    cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, creationflags=HIDDEN)
            stack.callback(stop, proc)
            until(lambda: healthy(url))
            key = (data / "owner.key").read_text(encoding="utf-8").strip()
            return lambda route, payload=None, *, raw=False: api(url, route, key, payload, raw)

        def backup(action, source, destination, *, check=True):
            return subprocess.run([sys.executable, program, action, source, destination], cwd=root,
                                  check=check, capture_output=True, creationflags=HIDDEN)

        store = root / "live"
        call = start(store)
        key = "backup-fixture-" + uuid4().hex
        call("/api/connections/deepseek", {"key": key, "devices": ["center"]})
        project_id, material_id = str(uuid4()), str(uuid4())
        call("/api/projects", {"id": project_id, "name": "Backup acceptance"})
        route = f"/api/projects/{project_id}/materials"
        original = "备份验收：保存原件与模型授权。\n".encode()
        call(route, {
            "action": "upload", "id": material_id, "name": "backup-sample.txt",
            "data": base64.b64encode(original).decode(),
        })
        initial = call("/api/state")
        archive = root / "snapshot.zip"
        backup("backup", store, archive)
        assert key.encode() not in archive.read_bytes(), "provider secret appeared in the backup"
        assert backup("backup", store, archive, check=False).returncode != 0

        corrupted = root / "corrupted.zip"
        blob_name = "blobs/" + hashlib.sha256(original).hexdigest()
        with ZipFile(archive) as source, ZipFile(corrupted, "w") as target:
            assert blob_name in source.namelist()
            for name in source.namelist():
                target.writestr(name, b"incomplete copy" if name == blob_name else source.read(name))
        rejected = root / "rejected"
        assert backup("restore", corrupted, rejected, check=False).returncode != 0
        assert not rejected.exists()

        restored = root / "restored"
        backup("restore", archive, restored)
        assert backup("restore", archive, restored, check=False).returncode != 0
        assert (restored / "owner.key").read_bytes() == (store / "owner.key").read_bytes()
        read_back = start(restored)
        final = read_back("/api/state")
        assert final["projects"] == initial["projects"]
        assert final["connections"] == initial["connections"]
        assert read_back(f"{route}/{material_id}", raw=True) == original
        print("PASS running-center backup, owner access, encrypted grants, blob integrity and clean restore")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    check(parser.parse_args().center.resolve())
