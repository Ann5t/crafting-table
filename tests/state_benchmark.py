"""Measure full and unchanged-state responses using release binaries on localhost."""
import argparse
from contextlib import closing
import http.client
import json
from math import ceil
from pathlib import Path
import sqlite3
from statistics import median
import subprocess
import tempfile
from time import perf_counter
from urllib.error import HTTPError
from urllib.parse import urlencode
from uuid import UUID

from native_e2e import CENTER_BIN, HIDDEN, api, free_port, healthy, stop, until


def sample(executable, folder):
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    process = subprocess.Popen([executable, "--data", folder, "serve", "--port", str(port)],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=HIDDEN)
    def ready():
        try:
            return healthy(url)
        except HTTPError as error:
            if error.code != 404:
                raise
            error.close()
            return api(url, "/api/v1/health") == {"service": "antou", "protocol": 1, "ok": True}

    try:
        until(ready)
    except BaseException:
        stop(process)
        raise
    return process, port


def populate(executable, folder, jobs):
    process, _ = sample(executable, folder)
    stop(process)
    with closing(sqlite3.connect(folder / "desk.sqlite3")) as db, db:
        project = str(UUID(int=1))
        db.execute("INSERT INTO projects (id,name,created) VALUES (?,?,?)", (project, "状态性能样本", 1))
        db.executemany("INSERT INTO jobs (id,fingerprint,conversation,project,created,prompt,kind,"
                       "target,provider,model,context,status,message) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
                       ((str(UUID(int=i + 1000)), str(i), str(UUID(int=10 + i % 125)), project, i,
                         f"评估研究结果 {i}，比较项目的输入输出和来源。", "chat", "center", "deepseek",
                         "fixture", "[]", "done", "样本包括结果、原始数据及重复性分析。" * (8 + i % 4))
                        for i in range(jobs)))
        db.executemany("INSERT INTO conversation_archives VALUES (?)",
                       ((str(UUID(int=i + 10)),) for i in range(60)))


def measure(executable, folder, job_count, requests):
    process, port = sample(executable, folder)
    try:
        token = (folder / "owner.key").read_text(encoding="utf-8").strip()
        headers = {"Authorization": "Bearer " + token}
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=15)) as client:
            def read(path):
                client.request("GET", path, headers=headers)
                response = client.getresponse()
                assert response.status == 200
                return response.read()

            snapshot = json.loads(read("/api/state"))
            assert len(snapshot["jobs"]) == job_count
            unchanged = "/api/state?" + urlencode({"cursor": snapshot["cursor"]})
            for _ in range(5):
                assert json.loads(read(unchanged))["patch"] == {}
            result = {}
            for label, path in (("unchanged", unchanged), ("full", "/api/state")):
                elapsed = []
                for _ in range(requests):
                    started = perf_counter()
                    payload = read(path)
                    elapsed.append((perf_counter() - started) * 1000)
                result[label] = {
                    "median_ms": round(median(elapsed), 2),
                    "p95_ms": round(sorted(elapsed)[ceil(.95 * requests) - 1], 2),
                    "bytes": len(payload),
                }
            return result
    finally:
        stop(process)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, action="append")
    parser.add_argument("--jobs", type=int, default=2000)
    parser.add_argument("--requests", type=int, default=70)
    args = parser.parse_args()
    if args.jobs < 1 or args.requests < 1:
        parser.error("--jobs and --requests must be positive")
    binaries = [path.resolve(strict=True) for path in args.center or [CENTER_BIN]]
    with tempfile.TemporaryDirectory(prefix="crafting-state-benchmark-") as scratch:
        folder = Path(scratch)
        populate(binaries[0], folder, args.jobs)
        for binary in binaries:
            print(json.dumps({"center": str(binary), "results": measure(binary, folder, args.jobs, args.requests)},
                             ensure_ascii=False), flush=True)
