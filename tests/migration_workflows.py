"""Verify that the Rust center can reopen a captured legacy workbench data set."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4
from zipfile import ZipFile

from native_e2e import CENTER_BIN, HIDDEN, api, free_port, healthy, stop, until

# Synthetic records written by the legacy store, with a fresh login set by the test.
FIXTURE = Path(__file__).with_name("legacy-store.zip")


def check_migration(center):
    with tempfile.TemporaryDirectory(prefix="crafting-legacy-migration-") as directory:
        fixture = Path(directory)
        original_dir = fixture / "legacy"
        original_dir.mkdir()
        source_database = original_dir / "desk.sqlite3"
        with ZipFile(FIXTURE) as archive:
            expected = json.loads(archive.read("expected.json"))
            source_database.write_bytes(archive.read("desk.sqlite3"))
        token = uuid4().hex
        (original_dir / "owner.key").write_text(token, encoding="utf-8")
        project = expected["project"]
        material = expected["material"]
        conversation = expected["conversation"]
        pdf = expected["pdf"]
        original = expected["original"].encode()
        source_hash = hashlib.sha256(source_database.read_bytes()).hexdigest()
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
                pages = call(f"/api/artifacts/{pdf}/pages.zip", raw=True)
                assert hashlib.sha256(pages).hexdigest() == expected["pages_sha256"]
                assert next(j for j in state["jobs"] if j["id"] == pdf)["pages"] == 2
                assert any(node["id"] == "legacy-device" for node in state["devices"])
            finally:
                stop(service)

        inspect()
        inspect()
        assert hashlib.sha256(source_database.read_bytes()).hexdigest() == source_hash
        print("PASS legacy data migration and repeat startup: projects, original bytes, read receipt, archived PNG ZIP and permissions")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    check_migration(parser.parse_args().center.resolve())
