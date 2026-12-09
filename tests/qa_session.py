"""Run an isolated acceptance center and worker, or check their separation."""
import argparse
import base64
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import tempfile
import threading
import time
from urllib.error import HTTPError
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, ModelFixture, api, fixture_environment, free_port, stop, until


class TestModel(ModelFixture):
    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.json_response(200, {
            "model": body["model"],
            "id": "qa-fixture",
            "choices": [{"message": {"role": "assistant", "content": "验收回复已收到。"}}],
        })


@contextmanager
def instance(center, worker, folder, qa, model_handler=None, *, device_id="center", center_settings=None):
    data = folder / "state"
    pair = folder / f"{device_id}.json"
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    arguments = [center, "--data", data] + (["--qa"] if qa else [])
    env = fixture_environment()
    processes = []
    with ThreadingHTTPServer(("127.0.0.1", 0), model_handler or TestModel) as model, (folder / "session.log").open("ab") as log:
        env.update(CRAFTING_TABLE_DEEPSEEK_KEY="local-fixture-only",
                   CRAFTING_TABLE_DEEPSEEK_ENDPOINT=f"http://127.0.0.1:{model.server_port}/v1/chat/completions")
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            processes.append(subprocess.Popen(
                [*arguments, "serve", "--port", str(port)],
                env={**env, **(center_settings or {})}, stdout=log, stderr=log, creationflags=HIDDEN,
            ))
            until(lambda: api(url, "/api/health").get("ok"))
            owner = (data / "owner.key").read_text().strip()
            api(url, "/api/config", owner, {"default": "deepseek", "models": {"deepseek": "deepseek-flash"}})
            subprocess.run([*arguments, "pair", device_id, "--out", pair, "--server", url],
                           env=env, stdout=log, stderr=log, check=True, creationflags=HIDDEN)
            processes.append(subprocess.Popen([worker, pair], env=env, stdout=log, stderr=log, creationflags=HIDDEN))
            until(lambda: any(device["id"] == device_id and device["online"]
                              for device in api(url, "/api/state", owner)["devices"]))
            yield url, owner, data, pair
        finally:
            for process in reversed(processes):
                stop(process)
            model.shutdown()


def assert_refused(url, owner):
    try:
        api(url, "/api/state", owner)
    except HTTPError as error:
        assert error.code == 401, error
    else:
        raise AssertionError("A management token worked on the other instance")


def complete_chat(url, owner, prompt, *, target="center"):
    job = str(uuid4())
    api(url, "/api/jobs", owner, {
        "id": job, "kind": "chat", "provider": "deepseek", "target": target, "prompt": prompt,
    })
    result = until(lambda: next((row for row in api(url, "/api/state", owner)["jobs"]
                                 if row["id"] == job and row["status"] in ("done", "error")), None))
    assert result["status"] == "done" and result["message"] == "验收回复已收到。", result
    return job


def check(center, worker):
    env = fixture_environment()
    with tempfile.TemporaryDirectory(prefix="ct-formal-fixture-") as formal_root:
        with instance(center, worker, Path(formal_root), False) as (formal_url, formal_owner, formal_data, _):
            formal_job = complete_chat(formal_url, formal_owner, "正式对话样本")
            project, material = str(uuid4()), str(uuid4())
            api(formal_url, "/api/projects", formal_owner, {"id": project, "name": "正式项目样本"})
            materials = f"/api/projects/{project}/materials"
            original = "仅在正式实例中保存的原件。".encode()
            api(formal_url, materials, formal_owner, {
                "action": "upload", "id": material, "name": "正式资料样本.txt",
                "data": base64.b64encode(original).decode(),
            })
            with tempfile.TemporaryDirectory(prefix="ct-qa-fixture-") as qa_root:
                with instance(center, worker, Path(qa_root), True) as (qa_url, qa_owner, qa_data, qa_pair):
                    assert api(qa_url, "/api/health")["qa"]
                    assert "qa" not in api(formal_url, "/api/health")
                    assert formal_owner != qa_owner
                    assert_refused(formal_url, qa_owner)
                    assert_refused(qa_url, formal_owner)
                    for data, flags in [(formal_data, ["--qa"]), (qa_data, [])]:
                        denied = subprocess.run([center, "--data", data, *flags, "revoke", "center"],
                                                env=env, capture_output=True, timeout=10, creationflags=HIDDEN)
                        assert denied.returncode != 0, "The wrong mode could modify the database"
                    rewritten = Path(qa_root) / "wrong-center.json"
                    pairing = json.loads(qa_pair.read_text(encoding="utf-8"))
                    assert pairing["qa"] is True
                    rewritten.write_text(json.dumps({**pairing, "server": formal_url}), encoding="utf-8")
                    rejected = subprocess.run([worker, rewritten, "--once"],
                                              env=env, capture_output=True, timeout=10, creationflags=HIDDEN)
                    assert rejected.returncode != 0 and not rewritten.with_suffix(".outbox").exists()
                    qa_job = complete_chat(qa_url, qa_owner, "验收对话样本")
                    state = api(qa_url, "/api/state", qa_owner)
                    assert [row["id"] for row in state["jobs"]] == [qa_job]
                    assert not state["projects"] and not state["materials"]
            assert not Path(qa_root).exists() and api(formal_url, "/api/health")["ok"]
            formal_state = api(formal_url, "/api/state", formal_owner)
            assert [row["id"] for row in formal_state["jobs"]] == [formal_job]
            assert [row["id"] for row in formal_state["projects"]] == [project]
            assert api(formal_url, f"{materials}/{material}", formal_owner, raw=True) == original
            complete_chat(formal_url, formal_owner, "验收清理后继续对话")
    print("PASS two instances, independent credentials, and formal data retained after QA teardown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--check", action="store_true", help="Verify a QA and a formal fixture side by side")
    args = parser.parse_args()
    center, worker = args.center.resolve(), args.worker.resolve()
    if args.check:
        check(center, worker)
        return
    with tempfile.TemporaryDirectory(prefix="ct-qa-session-") as temp:
        with instance(center, worker, Path(temp), True) as (url, owner, _, _):
            data = json.dumps({"url": url, "token": owner}).encode()
            code = base64.urlsafe_b64encode(data).decode().rstrip("=")
            print(f"验收中枢 {url}\nct-connect-v1:{code}", flush=True)
            print("按 Ctrl+C 停止验收并清理本次数据。", flush=True)
            try:
                while True:
                    time.sleep(1)
            except KeyboardInterrupt:
                pass


if __name__ == "__main__":
    main()
