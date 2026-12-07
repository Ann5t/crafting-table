"""Verify that the Rust center can reopen a copy of the Python prototype data."""

import argparse
import base64
import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4
from zipfile import ZIP_STORED, ZipFile

from native_e2e import CENTER_BIN, HIDDEN, ROOT, api, free_port, healthy, stop, until

sys.path.insert(0, str(ROOT / "legacy" / "python"))
import library
from store import Store


def encode(data):
    return base64.b64encode(data).decode()


def seed_python_data(folder):
    data = Store(folder)
    token = uuid4().hex
    (folder / "owner.key").write_text(token, encoding="utf-8")
    data.pair("legacy-device", uuid4().hex)
    project, material, conversation, pdf = (str(uuid4()) for _ in range(4))
    original = "旧项目校验记录，保留读写权限和原件。".encode()
    with data.connect(True) as db:
        library.create_project(db, {"id": project, "name": "Python archive migration"})
        library.put(db, project, material, "legacy-note.txt", original, original.decode(), "本人")
    data.submit({
        "id": conversation, "kind": "chat", "project": project, "provider": "minimax",
        "prompt": "核对旧项目资料", "target": "legacy-device",
    })
    chat = data.claim("legacy-device", ["minimax"])
    read = data.material_tool("legacy-device", {
        "id": conversation, "lease": chat["lease"], "tool": "read_material",
        "call_id": "old-library-call", "arguments": {"id": material},
    })
    assert read["text"] == original.decode()
    data.finish("legacy-device", {"id": conversation, "lease": chat["lease"],
                                  "message": "旧任务已阅读项目资料。", "actual_model": "MiniMax-M4",
                                  "provider_request": "python-fixture-receipt"})
    with data.connect(True) as db:
        library.set_access(db, project, False)

    sample = ROOT / "tests" / "two-pages.pdf"
    data.submit({
        "id": pdf, "kind": "pdf", "project": project, "prompt": "保留旧转换任务", "target": "legacy-device",
        "filename": sample.name, "pdf": encode(sample.read_bytes()),
    })
    conversion = data.claim("legacy-device", ["pdf"])
    process = subprocess.run(["pdftoppm", "-r", "72", "-png", sample, folder / "render"],
                             check=True, capture_output=True, creationflags=HIDDEN)
    assert process.returncode == 0
    outputs = sorted(folder.glob("render-*.png"))
    assert len(outputs) == 2
    buffer = io.BytesIO()
    with ZipFile(buffer, "w", ZIP_STORED) as result:
        for page, image in enumerate(outputs, start=1):
            result.writestr(f"page-{page:04d}.png", image.read_bytes())
            image.unlink()
    zipped = buffer.getvalue()
    data.finish("legacy-device", {"id": pdf, "lease": conversion["lease"],
                                  "message": "生成两张 PNG", "zip": encode(zipped)})
    return token, project, material, conversation, pdf, original, zipped


def check_migration(center):
    with tempfile.TemporaryDirectory(prefix="crafting-legacy-migration-") as directory:
        fixture = Path(directory)
        original_dir = fixture / "python"
        token, project, material, conversation, pdf, original, zipped = seed_python_data(original_dir)
        source_hash = hashlib.sha256((original_dir / "desk.sqlite3").read_bytes()).hexdigest()
        migration = fixture / "rust"
        shutil.copytree(original_dir, migration)
        port = free_port()
        origin = f"http://127.0.0.1:{port}"

        def inspect():
            service = subprocess.Popen([center, "--data", migration, "serve", "--port", str(port)],
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=HIDDEN)
            try:
                until(lambda: healthy(origin))

                def call(path, *, raw=False):
                    return api(origin, path, token, raw=raw)

                state = call("/api/state")
                assert next(p for p in state["projects"] if p["id"] == project)["ai_write"] == 0
                job = next(j for j in state["jobs"] if j["id"] == conversation)
                assert job["status"] == "done" and job["provider_request"] == "python-fixture-receipt"
                assert job["sources"][0]["sha"] == hashlib.sha256(original).hexdigest()
                assert job["sources"][0]["id"] == material
                route = f"/api/projects/{project}/materials/{material}"
                assert call(route, raw=True) == original
                versions = call(route + "/history")["versions"]
                assert len(versions) == 1 and versions[0]["revision"] == 1
                assert call(route + "/versions/1", raw=True) == original
                assert call(f"/api/artifacts/{pdf}/pages.zip", raw=True) == zipped
                assert next(j for j in state["jobs"] if j["id"] == pdf)["pages"] == 2
                assert any(node["id"] == "legacy-device" for node in state["devices"])
            finally:
                stop(service)

        inspect()
        inspect()
        assert hashlib.sha256((original_dir / "desk.sqlite3").read_bytes()).hexdigest() == source_hash
        print("PASS Python copy migration and repeat startup: projects, original bytes, read receipt, archived PNG ZIP and permissions")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    check_migration(parser.parse_args().center.resolve())
