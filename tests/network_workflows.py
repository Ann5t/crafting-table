"""Verify that a worker limits its proxy to model traffic and reconnects to the center."""
import argparse
import base64
from contextlib import ExitStack
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import tempfile
import threading
from urllib.error import HTTPError
from urllib.request import Request
from uuid import uuid4

from native_e2e import (
    CENTER_BIN, HIDDEN, HTTP, ROOT, WORKER_BIN, api, fixture_environment, free_port, healthy, stop, until,
)


class ProxyFixture(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.server.unexpected_count += 1
        self.send_error(403)

    def do_POST(self):
        if self.path != self.server.expected_url:
            self.server.unexpected_count += 1
            self.send_error(403)
            return
        self.server.model_count += 1
        if self.headers.get("Authorization") != "Bearer isolated-network-fixture":
            self.send_error(401)
            return
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        payload = json.dumps({
            "id": "model-via-application-proxy",
            "model": request["model"],
            "choices": [{"message": {"role": "assistant", "content": "Fixed proxy fixture response."}}],
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(payload)
        self.close_connection = True

    def log_message(self, *args):
        pass


def run(center, worker, pdf):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="crafting-network-")))
        state_dir = root / "state"
        pairing = root / "network-device.json"
        worker_log = root / "worker.log"
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        model_port = free_port()
        proxy = ThreadingHTTPServer(("127.0.0.1", 0), ProxyFixture)
        proxy.expected_url = f"http://127.0.0.1:{model_port}/v1/chat/completions"
        proxy.unexpected_count = 0
        proxy.model_count = 0
        thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        thread.start()

        def close_proxy():
            if thread.is_alive():
                proxy.shutdown()
                thread.join(5)
            proxy.server_close()

        stack.callback(close_proxy)
        environment = fixture_environment()
        proxy_url = f"http://127.0.0.1:{proxy.server_port}"
        environment.update(
            CRAFTING_TABLE_DEEPSEEK_KEY="isolated-network-fixture",
            CRAFTING_TABLE_DEEPSEEK_ENDPOINT=proxy.expected_url,
            CRAFTING_TABLE_OUTBOUND_PROXY=proxy_url,
            ANTOU_DEEPSEEK_KEY="unused-legacy-fixture",
            ANTOU_DEEPSEEK_ENDPOINT="http://127.0.0.1:0/unused-legacy-endpoint",
            ANTOU_OUTBOUND_PROXY="http://127.0.0.1:0",
            ALL_PROXY=proxy_url,
            HTTP_PROXY=proxy_url,
            HTTPS_PROXY=proxy_url,
        )

        disabled = {**environment, "CRAFTING_TABLE_DEEPSEEK_KEY": ""}
        capabilities = subprocess.check_output(
            [worker, "--capabilities"], cwd=root, env=disabled, timeout=10, creationflags=HIDDEN,
        )
        assert "deepseek" not in json.loads(capabilities)

        def start(*args, stderr=subprocess.DEVNULL, env=None):
            proc = subprocess.Popen(args, cwd=root, env=environment if env is None else env, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=stderr, creationflags=HIDDEN)
            stack.callback(stop, proc)
            return proc

        subprocess.run([center, "--data", state_dir, "pair", "offline-node", "--server", url,
                        "--out", pairing], cwd=root, env=environment, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=HIDDEN)
        with worker_log.open("wb") as errors:
            process = start(worker, pairing, stderr=errors)
        until(lambda: worker_log.stat().st_size > 0, seconds=18)
        assert process.poll() is None, "the worker exited when the center was offline"

        start(center, "--data", state_dir, "serve", "--port", str(port))
        until(lambda: healthy(url))
        owner = (state_dir / "owner.key").read_text(encoding="utf-8").strip()

        local_pairing = root / "local-device.json"
        subprocess.run([center, "--data", state_dir, "pair", "center", "--server", url,
                        "--out", local_pairing], cwd=root, env=environment, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=HIDDEN)
        local_device = json.loads(local_pairing.read_text(encoding="utf-8"))
        pulse_headers = {"Content-Type": "application/json", "X-Device": "center",
                         "Authorization": "Bearer " + local_device["token"]}
        pulse_body = json.dumps({"id": str(uuid4()), "lease": "network-fixture"}).encode()
        pulse_url = url + "/node/pulse"
        with HTTP.open(Request(pulse_url, pulse_body, pulse_headers), timeout=10) as response:
            assert json.load(response)["ok"]
        for name, value in (("X-Forwarded-For", "192.0.2.1"), ("Forwarded", "for=192.0.2.1")):
            request = Request(pulse_url, pulse_body, {**pulse_headers, name: value})
            try:
                with HTTP.open(request, timeout=10):
                    raise AssertionError("proxied request accepted a local-only pairing")
            except HTTPError as error:
                assert error.code == 401
                error.close()

        def call(route, payload=None, *, raw=False):
            return api(url, route, owner, payload, raw)

        until(lambda: any(node["id"] == "offline-node" and node["online"] and "pdf" in node["caps"]
                          for node in call("/api/state")["devices"]), seconds=24)

        def submit(**fields):
            job_id = str(uuid4())
            call("/api/jobs", {"id": job_id, "target": "offline-node", **fields})

            def completed():
                job = next(item for item in call("/api/state")["jobs"] if item["id"] == job_id)
                return job if job["status"] in ("done", "error") else None

            return until(completed, seconds=24)

        successful = submit(kind="chat", prompt="Verify the application proxy.", provider="deepseek",
                            model="proxy-fixture-model")
        assert successful["status"] == "done" and successful["request_node"] == "offline-node", successful["message"]
        assert successful["provider_request"] == "model-via-application-proxy"
        assert proxy.model_count == 1 and proxy.unexpected_count == 0

        legacy = environment.copy()
        for suffix in ("DEEPSEEK_KEY", "DEEPSEEK_ENDPOINT", "OUTBOUND_PROXY"):
            legacy[f"ANTOU_{suffix}"] = legacy.pop(f"CRAFTING_TABLE_{suffix}")
        stop(process)
        start(worker, pairing, env=legacy)
        compatible = submit(kind="chat", prompt="Verify the existing worker environment.",
                            provider="deepseek", model="proxy-fixture-model")
        assert compatible["status"] == "done", compatible["message"]
        assert compatible["provider_request"] == "model-via-application-proxy"
        assert proxy.model_count == 2 and proxy.unexpected_count == 0

        close_proxy()
        unavailable = submit(kind="chat", prompt="Verify that the stopped proxy is not bypassed.",
                             provider="deepseek", model="proxy-fixture-model")
        assert unavailable["status"] == "error" and unavailable["failure_code"] == "network"
        assert unavailable["request_node"] == "offline-node" and not unavailable["provider_request"]

        document = submit(kind="pdf", prompt="Convert the attached sample.", filename="network-sample.pdf",
                          pdf=base64.b64encode(pdf.read_bytes()).decode())
        assert document["status"] == "done" and document["pages"] == 2
        archive = call(f"/api/artifacts/{document['id']}/pages.zip", raw=True)
        assert hashlib.sha256(archive).hexdigest() == document["result_sha256"]
        assert proxy.unexpected_count == 0, "center traffic reached the model proxy"
        print("PASS offline worker recovery, new environment precedence, legacy environment and proxy isolation")
        print("PASS local-only pairing, PDF, result ZIP, and source node checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--pdf", type=Path, default=ROOT / "tests" / "two-pages.pdf")
    args = parser.parse_args()
    run(args.center.resolve(), args.worker.resolve(), args.pdf.resolve())
