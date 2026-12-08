"""Verify an in-place upgrade from a previous Rust release."""
import argparse
import base64
import hashlib
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile
import tempfile
from uuid import uuid4

from native_e2e import (
    CENTER_BIN, HIDDEN, ROOT, WORKER_BIN, api, fixture_environment, free_port, healthy, stop, until,
)


def old_binaries(package, folder):
    binaries = []
    with tarfile.open(package, "r:*") as archive:
        for role in ("center", "worker"):
            names = {f"antou-{role}", f"crafting-table-{role}"}
            matches = [
                item for item in archive.getmembers()
                if item.isfile() and PurePosixPath(item.name).name in names
            ]
            if len(matches) != 1:
                raise ValueError(f"{package.name} must contain exactly one {role} executable")
            target = folder / PurePosixPath(matches[0].name).name
            with archive.extractfile(matches[0]) as source, target.open("xb") as binary:
                shutil.copyfileobj(source, binary)
            target.chmod(0o700)
            binaries.append(target)
    return binaries


def probe(old_center, old_worker, new_center, new_worker):
    with tempfile.TemporaryDirectory(prefix="crafting-rust-upgrade-") as work:
        root = Path(work)
        state = root / "state"
        node = root / "worker.json"
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        env = fixture_environment()
        if "CRAFTING_TABLE_POPPLER_BIN" in env:
            env["ANTOU_POPPLER_BIN"] = env.pop("CRAFTING_TABLE_POPPLER_BIN")
        legacy_health = {"service": "antou", "protocol": 1, "ok": True}
        procs = []

        def start(*args):
            proc = subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, creationflags=HIDDEN)
            procs.append(proc)
            return proc

        def center(binary, *, legacy=False):
            proc = start(binary, "--data", state, "serve", "--port", str(port))
            if legacy:
                until(lambda: api(url, "/api/v1/health") == legacy_health)
            else:
                until(lambda: healthy(url))
            return proc

        def blob(data):
            return base64.b64encode(data).decode()

        try:
            previous = center(old_center, legacy=True)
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
            assert api(url, "/api/v1/health") == legacy_health
            update = request("/api/state?cursor=" + before["cursor"])
            after = ({**before, **update["patch"], "cursor":update["cursor"]}
                     if "patch" in update else update)
            assert after == request("/api/state")
            for section in ("projects","materials","models","default","connections","conversations"):
                assert after[section] == before[section], section
            (old_job,) = (job for job in before["jobs"] if job["id"] == existing)
            (upgraded_job,) = (job for job in after["jobs"] if job["id"] == existing)
            # Earlier releases omitted the pending-original flag. This old conversion is complete.
            if "attachment_pending" not in old_job and "attachment_pending" in upgraded_job:
                old_job = {**old_job, "attachment_pending": False}
            assert upgraded_job == old_job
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
            print(
                "PASS overwrite upgrade: both health endpoints, owner access, project, permissions, "
                "material revisions, old PDF and ZIP, encrypted grants and unchanged device pairing; "
                "both worker versions process the unified attachment"
            )
        finally:
            for proc in reversed(procs):
                stop(proc)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--old-package", type=Path, help="Linux tar archive of a previous release")
    parser.add_argument("--old-center", type=Path)
    parser.add_argument("--old-worker", type=Path)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    args = parser.parse_args()
    new = [path.resolve(strict=True) for path in (args.center, args.worker)]
    if args.old_package:
        if args.old_center or args.old_worker:
            parser.error("use --old-package or the two --old binary paths")
        with tempfile.TemporaryDirectory(prefix="crafting-legacy-release-") as folder:
            probe(*old_binaries(args.old_package.resolve(strict=True), Path(folder)), *new)
    elif args.old_center and args.old_worker:
        probe(args.old_center.resolve(strict=True), args.old_worker.resolve(strict=True), *new)
    else:
        parser.error("provide --old-package or both --old-center and --old-worker")
