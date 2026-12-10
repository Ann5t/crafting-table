"""Check ChatGPT plan sign-in and execution with a signed local OAuth/Responses fixture."""
import argparse
import base64
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request
from uuid import uuid4

from native_e2e import (
    CENTER_BIN, HIDDEN, HTTP, WORKER_BIN, ModelFixture, api, fixture_environment, free_port, stop, until,
)


MODEL = "gpt-6.2-sol"
SECOND = "gpt-6.2-astra"
CLIENT = "oaiapp_crafting_table_qa"
RESOURCE = "https://api.openai.com/v1"
SCOPE = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
SAMPLE = "CRAFTING_TABLE_PLAN_LOCAL_PROOF"


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def request(url, path, token, method, body=None, device=None):
    headers = {"Authorization": f"Bearer {token}", "Content-Type": "application/json"}
    if device:
        headers["X-Device"] = device
    data = json.dumps(body).encode() if body is not None else None
    with HTTP.open(Request(url + path, data, headers, method=method), timeout=20) as response:
        return json.load(response)


def rejects(status, operation):
    try:
        operation()
    except HTTPError as error:
        assert error.code == status, (error.code, error.read())
    else:
        raise AssertionError(f"expected HTTP {status}")


class Provider(ModelFixture):
    def do_GET(self):
        if self.path == "/.well-known/jwks.json":
            self.json_response(200, {"keys": [self.server.jwk]})
            return
        assert self.path == "/v1/models", self.path
        assert self.headers["Authorization"] in ("Bearer qa-first-access", "Bearer qa-renewed-access")
        self.server.catalogs += 1
        items = [
            {"slug": "hidden", "display_name": "Hidden", "visibility": "hide"},
            {"slug": MODEL, "display_name": "QA Sol", "visibility": "list",
             "supported_reasoning_levels": [{"effort": "high"}]},
            {"slug": SECOND, "display_name": "QA Astra", "visibility": "list"},
        ]
        self.json_response(200, {"models": items})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/api/accounts/oauth/token":
            return self.token({key: value[0] for key, value in parse_qs(raw.decode()).items()})
        if self.path == "/api/accounts/oauth/revoke":
            assert parse_qs(raw.decode()) == {
                "client_id": [CLIENT], "token": ["qa-renewed-refresh"], "token_type_hint": ["refresh_token"],
            }
            self.server.revocations += 1
            self.send_response(200)
            self.end_headers()
            return
        assert self.path == "/v1/responses", self.path
        assert self.headers["Authorization"] == "Bearer qa-renewed-access"
        self.inference(json.loads(raw))

    def token(self, form):
        assert form["client_id"] == CLIENT and form["resource"] == RESOURCE, form
        if form["grant_type"] == "refresh_token":
            assert form["refresh_token"] == "qa-first-refresh" and "scope" not in form
            self.server.refreshes += 1
            self.json_response(200, {"access_token": "qa-renewed-access",
                                     "refresh_token": "qa-renewed-refresh",
                                     "expires_in": 3600, "token_type": "Bearer"})
            return
        login = self.server.login
        assert form["grant_type"] == "authorization_code", form
        assert form["redirect_uri"] == login["redirect_uri"]
        assert b64(hashlib.sha256(form["code_verifier"].encode()).digest()) == login["code_challenge"]
        proof = {
            "iss": self.server.origin, "sub": "qa-chatgpt-owner", "aud": CLIENT,
            "exp": int(time.time()) + 60, "email": "fixture@example.invalid",
            "nonce": login["nonce"] if form["code"] == "fixture-approved" else "wrong",
        }
        header = {"alg": "RS256", "kid": self.server.jwk["kid"]}
        signing = ".".join(b64(json.dumps(item).encode()) for item in (header, proof))
        signed = subprocess.run(
            [self.server.openssl, "dgst", "-sha256", "-sign", self.server.key],
            input=signing.encode(), capture_output=True, check=True, creationflags=HIDDEN,
        ).stdout
        self.json_response(200, {
            "access_token": "qa-first-access", "refresh_token": "qa-first-refresh",
            "id_token": signing + "." + b64(signed), "expires_in": 30, "token_type": "Bearer",
            "scope": SCOPE,
        })

    def inference(self, body):
        self.server.calls += 1
        assert body["store"] is False and body["stream"] is True
        assert not {"previous_response_id", "max_tokens", "temperature"} & body.keys()
        messages = body["input"]
        assert not any(item.get("role") == "system" for item in messages)
        start = max(index for index, item in enumerate(messages) if item.get("role") == "user")
        mode = messages[start]["content"]
        results = [json.loads(item["output"]) for item in messages[start:]
                   if item.get("type") == "function_call_output"]
        names = {tool["name"] for group in body.get("tools", [])
                 if group["type"] == "namespace" and group["name"] == "workbench" for tool in group["tools"]}
        assert body["model"] == (SECOND if mode == "stream" else MODEL)
        if mode == "stream":
            return self.stream(body, "第一段", "第二段")
        assert {"workspace_run", "workspace_read", "workspace_write"} <= names, names
        if results:
            assert any(item.get("encrypted_content") == "fixture-encrypted-reasoning" for item in messages)
        if mode == "command":
            if not results:
                command = (f"echo {SAMPLE}>proof.txt" if os.name == "nt"
                           else f"printf '%s' '{SAMPLE}' > proof.txt")
                args = {"command": command}
                if os.name == "nt":
                    args["shell"] = "cmd"
                return self.tool(body, "workspace_run", args)
            assert results[0]["exit_code"] == 0, results
            if len(results) == 1:
                return self.tool(body, "workspace_read", {"path": "proof.txt"})
            assert results[1]["text"].strip() == SAMPLE, results
            return self.stream(body, "命令和文件回执已核对。")
        assert mode == "resume", mode
        if not results:
            return self.tool(body, "workspace_read", {"path": "proof.txt"})
        assert results[0]["text"].strip() == SAMPLE, results
        self.stream(body, "续聊读到原文件。")

    def tool(self, body, name, args):
        call = f"call_{self.server.calls}"
        return self.stream(body, output=[
            {"type": "reasoning", "id": f"rs_{call}", "summary": [],
             "encrypted_content": "fixture-encrypted-reasoning"},
            {"type": "function_call", "id": f"fc_{call}", "call_id": call, "namespace": "workbench",
             "name": name, "arguments": json.dumps(args), "status": "completed"},
        ])

    def stream(self, body, text="", rest="", output=None):
        def send(event):
            self.wfile.write(b"data: " + json.dumps(event, ensure_ascii=False).encode() + b"\n\n")
            self.wfile.flush()

        parts = [{"type": "output_text", "text": text + rest, "annotations": []}]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("X-Request-Id", "qa-chatgpt-plan-response")
        self.end_headers()
        if text:
            send({"type": "response.output_text.delta", "delta": text})
        if rest:
            assert self.server.release_final.wait(15), "first SSE delta did not reach the client"
            send({"type": "response.output_text.delta", "delta": rest})
        send({"type": "response.completed", "response": {
            "status": "completed", "id": "resp_qa", "model": body["model"],
            "output": output or [{"type": "message", "role": "assistant", "content": parts}],
        }})


@contextmanager
def center_instance(center, worker, folder, origin=None):
    env = fixture_environment()
    addr = f"http://127.0.0.1:{free_port()}"
    state = folder / "state"
    pair = folder / "node.json"
    args = [center, "--data", state, "--qa"]
    running = []
    with (folder / "session.log").open("ab") as log:
        try:
            settings = {**env, "CRAFTING_TABLE_QA_CHATGPT_ORIGIN": origin} if origin else env
            running.append(subprocess.Popen(
                [*args, "serve", "--port", str(urlsplit(addr).port)],
                env=settings, stdout=log, stderr=log, creationflags=HIDDEN,
            ))
            until(lambda: api(addr, "/api/health").get("qa"))
            owner = (state / "owner.key").read_text().strip()
            # A separately paired worker receives tools even though it holds no OpenAI credential.
            subprocess.run([*args, "pair", "test-device", "--server", addr, "--out", pair],
                           env=env, stdout=log, stderr=log, check=True, creationflags=HIDDEN)
            running.append(subprocess.Popen([worker, pair], env=env, stdout=log, stderr=log,
                                            creationflags=HIDDEN))
            until(lambda: any(device["id"] == "test-device" and device["online"]
                              for device in api(addr, "/api/state", owner)["devices"]))
            yield addr, owner, state, pair
        finally:
            for process in reversed(running):
                stop(process)


def submit(url, owner, prompt, **options):
    id = str(uuid4())
    api(url, "/api/jobs", owner, {"id": id, "kind": "chat", "prompt": prompt, **options})
    return id


def job_state(url, owner, id):
    return next(row for row in api(url, "/api/state", owner)["jobs"] if row["id"] == id)


def finished(url, owner, id):
    return until(lambda: (row if (row := job_state(url, owner, id))["status"] in {"done", "error"}
                          else None), seconds=45)


def verify(center, worker, openssl):
    with tempfile.TemporaryDirectory(prefix="ct-chatgpt-plan-") as temporary:
        folder = Path(temporary)
        with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
            provider.origin = f"http://127.0.0.1:{provider.server_port}"
            provider.openssl, provider.key = openssl, folder / "fixture.pem"
            subprocess.run([openssl, "genpkey", "-algorithm", "RSA", "-out", provider.key],
                           check=True, capture_output=True, creationflags=HIDDEN)
            modulus = subprocess.run([openssl, "rsa", "-in", provider.key, "-noout", "-modulus"],
                                     check=True, capture_output=True, creationflags=HIDDEN).stdout
            provider.jwk = {"kty": "RSA", "alg": "RS256", "kid": "fixture",
                            "n": b64(bytes.fromhex(modulus.decode().strip().split("=", 1)[1])), "e": "AQAB"}
            provider.catalogs = provider.refreshes = provider.calls = provider.revocations = 0
            provider.release_final = threading.Event()
            threading.Thread(target=provider.serve_forever, daemon=True).start()
            try:
                with center_instance(center, worker, folder, provider.origin) as (url, owner, state, pair):
                    check_plan(url, owner, state, pair, provider)
            except Exception:
                print((folder / "session.log").read_text(encoding="utf-8", errors="replace"))
                raise
            finally:
                provider.release_final.set()
                provider.shutdown()


def check_plan(url, owner, state, pair, provider):
    assert api(url, "/api/codex", owner)["worker"] == "signed_out"
    host = None
    for code in ("fixture-wrong-nonce", "fixture-approved"):
        pending = api(url, "/api/codex/login", owner, {"port": 1455})
        params = {key: value[0] for key, value in parse_qs(urlsplit(pending["authorization_url"]).query).items()}
        assert params["client_id"] == "dynamic_agent_client" and params["code_challenge_method"] == "S256"
        assert params["code_challenge"] and set(params["scope"].split()) == set(SCOPE.split())
        assert params["resource"] == RESOURCE and params["agent_name_hint"] == "Crafting Table"
        assert params["redirect_uri"] == "http://127.0.0.1:1455/auth/callback"
        host = host or params["ext_agent_host_id"]
        assert host.startswith("urn:uuid:") and host == params["ext_agent_host_id"]
        provider.login = params
        finish = f"/api/codex/login/{pending['attempt']}"
        payload = {"code": code, "state": "wrong", "client_id": CLIENT}
        rejects(400, lambda: request(url, finish, owner, "PUT", payload))
        payload["state"] = params["state"]
        if code == "fixture-approved":
            assert request(url, finish, owner, "PUT", payload)["ok"]
        else:
            rejects(400, lambda: request(url, finish, owner, "PUT", payload))
            assert api(url, "/api/codex", owner)["phase"] == "failed"

    until(lambda: api(url, "/api/state", owner)["default"] == "codex")
    models = api(url, "/api/codex", owner)["models"]
    assert [(item["id"], item["default"]) for item in models] == [(MODEL, True), (SECOND, False)]
    assert models[0]["efforts"] == ["high"]
    assert request(url, "/api/codex/models", owner, "POST")["models"] == models
    assert provider.refreshes == 1 and provider.catalogs == 2
    sealed = (state / "provider-vault" / "chatgpt-plan.sealed").read_bytes()
    assert b"qa-renewed-access" not in sealed and b"qa-renewed-refresh" not in sealed
    assert b"qa-renewed" not in pair.read_bytes()
    rejects(409, lambda: submit(url, owner, "model removed", model="hidden"))
    print("PASS signed OAuth, state/nonce and PKCE, ordered models, automatic default, refresh")

    cursor = api(url, "/api/replies", owner)["cursor"]
    live = submit(url, owner, "stream", model=SECOND)
    until(lambda: any(change["id"] == live and "第一段" in change["text"]
                      for change in api(url, f"/api/replies?cursor={cursor}", owner)["changes"]))
    assert job_state(url, owner, live)["status"] == "running"
    token = json.loads(pair.read_text())["token"]
    rejects(403, lambda: request(url, "/node/chatgpt", token, "POST",
                                 {"id": live, "lease": "wrong", "request": {"input": []}}, "test-device"))
    provider.release_final.set()
    outcome = finished(url, owner, live)
    assert outcome["message"] == "第一段第二段", outcome
    assert outcome["billing_source"] == "chatgpt_subscription" and outcome["actual_model"] == SECOND, outcome
    print("PASS visible SSE delta before completion, exact selected model and invalid lease rejection")

    command = submit(url, owner, "command", target="test-device")
    outcome = finished(url, owner, command)
    assert outcome["status"] == "done" and outcome["request_node"] == "test-device", outcome
    assert outcome["message"] == "命令和文件回执已核对。", outcome
    if os.name != "nt":
        assert (pair.with_suffix(".conversations") / command / "proof.txt").read_text().strip() == SAMPLE
    resume = finished(url, owner, submit(url, owner, "resume", conversation=command, target="test-device"))
    assert resume["message"] == "续聊读到原文件。", resume
    assert provider.calls == 6 and provider.refreshes == 1
    print("PASS workbench terminal, two tool rounds, local file and same-conversation file reuse")

    signed_out = request(url, "/api/codex/login", owner, "DELETE")
    assert signed_out["registered"] and signed_out["worker"] == "signed_out"
    assert not signed_out["revocation_unconfirmed"] and provider.revocations == 1
    rejects(409, lambda: submit(url, owner, "Plan authorization cleared"))
    next_login = api(url, "/api/codex/login", owner, {"port": 1645})
    params = parse_qs(urlsplit(next_login["authorization_url"]).query)
    assert params["client_id"] == [CLIENT] and params["ext_agent_host_id"] == [host]
    assert "agent_name_hint" not in params and params["redirect_uri"] == ["http://127.0.0.1:1645/auth/callback"]
    cancelled = request(url, f"/api/codex/login/{next_login['attempt']}", owner, "DELETE")
    assert cancelled["phase"] == "idle" and cancelled["attempt"] is None
    print("PASS revocation, same-registration sign-in and cancellation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--openssl", default="openssl")
    args = parser.parse_args()
    verify(args.center.resolve(), args.worker.resolve(), args.openssl)
