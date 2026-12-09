"""Run the released Workbench workflow on Windows MATLAB and a real Raspberry Pi.

The hub is started with --qa and listens only on loopback. The Pi receives a
temporary build and one QA pairing over SSH, then connects over a loopback
reverse tunnel. The checkout and both installed clients are independent.
"""
import argparse
from contextlib import ExitStack
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, api, fixture_environment, free_port, stop, until


PROMPT = "用 MATLAB 做热仿真，再用树莓派测温并对照"
DEVICE_DIR = re.compile(r"/tmp/crafting-table-thermal-qa\.[0-9a-zA-Z]{8}")
REMOTE_CLEANUP = """
import os, pathlib, shutil, signal, sys, time
folder = pathlib.Path(sys.argv[1])
exe = folder / "worker"
pid_file = folder / "worker.pid"
if pid_file.is_file():
    pid = int(pid_file.read_text())
    proc = pathlib.Path(f"/proc/{pid}/exe")
    def is_worker():
        try:
            return os.readlink(proc) == str(exe)
        except (FileNotFoundError, PermissionError, ProcessLookupError):
            return False
    if is_worker():
        os.kill(pid, signal.SIGTERM)
        deadline = time.monotonic() + 5
        while is_worker() and time.monotonic() < deadline:
            time.sleep(0.1)
    if is_worker():
        raise SystemExit("QA worker still running")
shutil.rmtree(folder)
"""


def run_ssh(ssh, host, command, data=None):
    result = subprocess.run([*ssh, host, command], input=data, capture_output=True, timeout=30,
                            creationflags=HIDDEN, check=False)
    if result.returncode:
        raise RuntimeError(result.stderr.decode("utf-8", errors="replace").strip())
    return result.stdout.decode("utf-8").strip()


def require_job(url, owner, predicate, timeout=60):
    terminal = {"done", "error", "stopped", "uncertain"}

    def lookup():
        return next((job for job in api(url, "/api/state", owner)["jobs"]
                     if predicate(job) and job["status"] in terminal), None)

    job = until(lookup, timeout)
    assert job["status"] == "done", (job.get("status"), job.get("message"), job.get("failure_code"))
    return job


def device_report(url, owner, device, capability):
    path = f"/api/devices/{device}/capabilities"
    record = next(item for item in api(url, path, owner)["capabilities"] if item["id"] == capability)
    assert record["available"] and record["enabled"], record
    if capability == "thermal-test":
        assert record["verified"], record

    alias = "验收 " + record["label"]
    changed = api(url, path, owner, {"capability": capability, "enabled": False, "alias": alias})
    current = next(item for item in changed["capabilities"] if item["id"] == capability)
    assert not current["enabled"] and current["alias"] == alias
    enabled = api(url, path, owner, {"capability": capability, "enabled": True})
    current = next(item for item in enabled["capabilities"] if item["id"] == capability)
    assert current["enabled"] and current["alias"] == alias
    return current


def qa(args, root):
    flags = ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10"]
    if args.ssh_config:
        flags += ["-F", str(args.ssh_config.resolve())]
    ssh = ["ssh", *flags]
    if run_ssh(ssh, args.pi, "uname -m") != "aarch64":
        raise RuntimeError("Raspberry Pi worker requires a 64-bit ARM user space")
    board = run_ssh(ssh, args.pi, "tr -d '\\000' < /proc/device-tree/model")
    assert board.startswith("Raspberry Pi"), board

    env = fixture_environment()
    env.update(CRAFTING_TABLE_MATLAB=str(args.matlab.resolve()), TMP=str(root), TEMP=str(root))
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    data = root / "center"
    center = [str(args.center.resolve()), "--data", str(data), "--qa"]
    with ExitStack() as cleanup:
        remote_dir = run_ssh(ssh, args.pi, "mktemp -d /tmp/crafting-table-thermal-qa.XXXXXXXX")
        if not DEVICE_DIR.fullmatch(remote_dir):
            raise RuntimeError(f"Unexpected Pi scratch path: {remote_dir}")
        cleanup.callback(run_ssh, ssh, args.pi,
                         f"python3 -c {shlex.quote(REMOTE_CLEANUP)} {shlex.quote(remote_dir)}")
        remote_port = int(run_ssh(
            ssh, args.pi, "python3 -c 'import socket; s=socket.socket(); "
            's.bind(("127.0.0.1", 0)); print(s.getsockname()[1])\'',
        ))

        def launch(arguments, name):
            log = cleanup.enter_context((root / f"{name}.log").open("wb"))
            proc = subprocess.Popen(arguments, env=env, stdout=log, stderr=log, creationflags=HIDDEN)
            cleanup.callback(stop, proc)
            return proc

        launch([*center, "serve", "--port", str(port)], "center")
        until(lambda: api(url, "/api/health").get("qa") is True)
        owner = (data / "owner.key").read_text().strip()

        win_id, pi_id = "qa-windows", "qa-pi"
        win_pair, pi_pair = root / "win.json", root / "pi.json"
        for device, pair, server in [(win_id, win_pair, url), (pi_id, pi_pair, f"http://127.0.0.1:{remote_port}")]:
            subprocess.run([*center, "pair", device, "--out", str(pair), "--server", server],
                           env=env, check=True, capture_output=True, creationflags=HIDDEN)
            assert json.loads(pair.read_bytes())["qa"] is True

        subprocess.run(["scp", *flags, str(args.pi_worker.resolve()), f"{args.pi}:{remote_dir}/worker"],
                       check=True, timeout=60, creationflags=HIDDEN)
        run_ssh(ssh, args.pi, f"umask 077; cat > {remote_dir}/pi.json", pi_pair.read_bytes())
        launch([str(args.worker.resolve()), str(win_pair)], "windows")
        launch([*ssh, "-T", "-o", "ExitOnForwardFailure=yes", "-R",
                f"127.0.0.1:{remote_port}:127.0.0.1:{port}", args.pi,
                f"set -eu; umask 077; chmod 700 {remote_dir}/worker; "
                f'echo "$$" > {remote_dir}/worker.pid; '
                f"exec env -i PATH=/usr/bin:/bin TMPDIR={remote_dir} "
                f"{remote_dir}/worker {remote_dir}/pi.json"], "pi")
        until(lambda: {item["id"] for item in api(url, "/api/state", owner)["devices"] if item["online"]}
              >= {win_id, pi_id}, 45)
        device_report(url, owner, win_id, "thermal-sim")
        device_report(url, owner, pi_id, "thermal-test")
        pi_report = f"/api/devices/{pi_id}/capabilities"
        api(url, pi_report, owner, {"capability": "thermal-test", "enabled": False})
        print("Windows MATLAB and Pi sensor were registered and their settings round-tripped.", flush=True)

        project, first_id = str(uuid4()), str(uuid4())
        api(url, "/api/projects", owner, {"id": project, "name": "实机接力验收"})
        submission = {"id": first_id, "kind": "chat", "target": "auto", "project": project, "prompt": PROMPT}
        assert api(url, "/api/jobs", owner, submission)["id"] == first_id
        assert api(url, "/api/jobs", owner, submission)["id"] == first_id
        first = require_job(url, owner, lambda row: row["id"] == first_id, 230)
        assert first["kind"] == "research" and first["operation"] == "thermal-sim" and first["target"] == win_id, first
        assert first["handoff_step"] == 1 and first["handoff_id"] == first_id

        def is_measurement(row):
            return row.get("handoff_id") == first_id and row.get("handoff_step") == 2

        waiting, = [row for row in api(url, "/api/state", owner)["jobs"] if is_measurement(row)]
        assert waiting["status"] == "queued" and not waiting["target"], waiting
        api(url, pi_report, owner, {"capability": "thermal-test", "enabled": True})
        second = require_job(url, owner, is_measurement)
        assert second["kind"] == "research" and second["operation"] == "thermal-test" and second["target"] == pi_id, second
        assert first["conversation"] == second["conversation"] and first["project"] == second["project"] == project
        assert first["prompt"] == PROMPT and not second["prompt"]

        output, = first["outputs"]
        measured_output, = second["outputs"]
        source, = second["sources"]
        assert source["id"] == output["id"] and source["revision"] == output["revision"] and source["sha"] == output["sha"]
        def original(item):
            path = f"/api/projects/{project}/materials/{item['id']}/versions/{item['revision']}"
            return api(url, path, owner, raw=True)

        prediction_bytes = original(output)
        prediction = json.loads(prediction_bytes)
        measured = json.loads(original(measured_output))
        assert prediction["solver"] == "MATLAB ode45" and prediction["matlab_release"]
        assert measured["input_sha256"] == output["sha"] == hashlib.sha256(prediction_bytes).hexdigest()
        assert measured["sensor"].startswith("/sys/class/thermal/")
        assert len(measured["samples"]) == 4 and all(math.isfinite(row["measured_c"]) for row in measured["samples"])

        state = api(url, "/api/state", owner)
        assert {row["id"] for row in state["jobs"] if row.get("handoff_id") == first_id} == {first_id, second["id"]}
        assert not any(row["id"] in {output["id"], measured_output["id"]} for row in state["materials"])
        return {
            "board": board, "solver": prediction["solver"], "matlab_release": prediction["matlab_release"],
            "solver_exit_clean": prediction["solver_exit_clean"], "input_sha256": measured["input_sha256"],
            "sensor": measured["sensor"], "samples": measured["samples"], "conversation": first["conversation"],
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--pi", required=True, help="SSH destination for the Raspberry Pi")
    parser.add_argument("--ssh-config", type=Path)
    parser.add_argument("--pi-worker", required=True, type=Path, help="Linux ARM64 worker executable")
    parser.add_argument("--matlab", required=True, type=Path, help="Windows MATLAB executable")
    parser.add_argument("--evidence", type=Path, help="Write the measured receipt and artifact digest to JSON")
    args = parser.parse_args()
    for path in (args.center, args.worker, args.pi_worker, args.matlab):
        if not path.is_file():
            parser.error(f"missing executable: {path}")
    with tempfile.TemporaryDirectory(prefix="ct-thermal-handoff-qa-") as folder:
        root = Path(folder)
        try:
            result = qa(args, root)
        except Exception:
            for path in sorted(root.glob("*.log")):
                print(f"{path.name}\n{path.read_text(encoding='utf-8', errors='replace')[-3500:]}")
            raise
    if args.evidence:
        args.evidence.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False))
    print("PASS real Windows MATLAB -> Raspberry Pi board sensor, exact version, one original conversation, QA teardown.")


if __name__ == "__main__":
    main()
