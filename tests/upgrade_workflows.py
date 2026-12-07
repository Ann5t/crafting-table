"""Verify an in-place Rust center upgrade, using exact 0.2.0 binaries and data."""
import argparse
import base64
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from native_e2e import HIDDEN, ROOT, api, free_port, stop, until


def probe(old_center, old_worker, new_center, new_worker):
    with tempfile.TemporaryDirectory(prefix="crafting-rust-upgrade-") as work:
        root = Path(work)
        state = root / "state"
        node = root / "worker.json"
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        env = {k: v for k, v in os.environ.items() if not k.startswith(("ANTOU_", "NEXUS_"))}
        if "ANTOU_POPPLER_BIN" in os.environ:
            env["ANTOU_POPPLER_BIN"] = os.environ["ANTOU_POPPLER_BIN"]
        procs = []

        def start(*args):
            proc = subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, creationflags=HIDDEN)
            procs.append(proc)
            return proc

        def center(binary):
            proc = start(binary, "--data", state, "serve", "--port", str(port))
            until(lambda: api(url, "/api/v1/health")["ok"])
            return proc

        def blob(data):
            return base64.b64encode(data).decode()

        try:
            previous = center(old_center)
            owner = (state / "owner.key").read_text().strip()
            subprocess.run([old_center, "--data", state, "pair", "center", "--out", node, "--server", url],
                           cwd=root, env=env, stdout=subprocess.DEVNULL, check=True, timeout=15,
                           creationflags=HIDDEN)
            worker = start(old_worker, node)

            def request(path, payload=None, *, raw=False):
                return api(url, path, owner, payload, raw=raw)

            def ready():
                return any(d["id"] == "center" and d["online"] and "pdf" in d["caps"]
                           for d in request("/api/state")["devices"])

            def complete(id):
                return until(lambda: next(
                    (j for j in request("/api/state")["jobs"] if j["id"] == id and j["status"] == "done"), None
                ), 45)

            until(ready)
            project = str(uuid4())
            doc = str(uuid4())
            request("/api/projects", {"id":project, "name":"覆盖升级项目"})
            request(f"/api/projects/{project}/access", {"ai_write":False})
            path = f"/api/projects/{project}/materials"
            original = "初版工作原件".encode()
            updated = "更新后的工作原件".encode()
            request(path, {"action":"upload","id":doc,"name":"work.txt","data":blob(original)})
            request(path, {"action":"replace","id":doc,"revision":1,"name":"work.txt","data":blob(updated)})
            request("/api/config", {"default":"deepseek","models":{"deepseek":"upgrade-fixture","minimax":"upgrade-alt"}})
            request("/api/connections/deepseek", {"key":"kingfisher-upgrade-fixture","devices":["center"]})
            pdf = (ROOT / "tests" / "two-pages.pdf").read_bytes()
            existing = str(uuid4())
            request("/api/jobs", {"id":existing,"project":project,"target":"center","kind":"pdf",
                                  "prompt":"旧版输出","filename":"sample.pdf","pdf":blob(pdf)})
            complete(existing)
            zip_path = f"/api/artifacts/{existing}/pages.zip"
            archived = request(zip_path, raw=True)
            # HMAC and credentials aren't exposed by this test. Compare their encrypted on-disk records.
            protected = [state/"owner.key", node, *[f for f in (state/"provider-vault").iterdir() if f.is_file()]]
            checksums = [hashlib.sha256(f.read_bytes()).digest() for f in protected]
            before = request("/api/state")
            stop(previous)
            center(new_center)
            update = request("/api/state?cursor=" + before["cursor"])
            after = ({**before, **update["patch"], "cursor":update["cursor"]}
                     if "patch" in update else update)
            assert after == request("/api/state")
            for section in ("projects","materials","models","default","connections","conversations"):
                assert after[section] == before[section], section
            assert [j for j in after["jobs"] if j["id"] == existing] == [j for j in before["jobs"] if j["id"] == existing]
            assert request(f"{path}/{doc}", raw=True) == updated
            assert request(f"{path}/{doc}/versions/1", raw=True) == original
            assert request(f"/api/jobs/{existing}/attachment", raw=True) == pdf
            assert request(zip_path, raw=True) == archived
            assert [hashlib.sha256(f.read_bytes()).digest() for f in protected] == checksums

            # Both forms of the worker must still claim conversion jobs from the new upload interface.
            for binary in (old_worker, new_worker):
                if binary == new_worker:
                    stop(worker)
                    worker = start(new_worker, node)
                until(ready)
                job = str(uuid4())
                request("/api/jobs", {"id":job,"project":project,"target":"center","kind":"chat",
                                      "prompt":"把这份 PDF 逐页转成 PNG",
                                      "attachment":{"name":"sample.pdf","data":blob(pdf)}})
                assert complete(job)["pages"] == 2
            print("PASS overwrite upgrade: owner access, project, permissions, both material revisions, old PDF and ZIP, "
                  "encrypted grants and unchanged device pairing; both worker versions process the unified attachment")
        finally:
            for proc in reversed(procs):
                stop(proc)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("old-center", "old-worker", "center", "worker"):
        parser.add_argument("--" + flag, type=Path, required=True)
    args = parser.parse_args()
    probe(*(str(path.resolve(strict=True)) for path in (args.old_center, args.old_worker, args.center, args.worker)))
