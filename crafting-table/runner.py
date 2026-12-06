import argparse
import json
import os
import tempfile
import threading
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, build_opener

from operations import NoRedirect, capabilities, execute
from validation import Problem


def checked_url(raw):
    url = urlsplit(raw)
    loopback = url.hostname in ("localhost","127.0.0.1","::1")
    if not url.hostname or url.username or url.password or url.query or url.fragment or (url.scheme != "https" and not (url.scheme == "http" and loopback)):
        raise ValueError("远程节点连接需要 HTTPS，本机连接可使用 HTTP。")
    return raw.rstrip("/")


class Remote:
    def __init__(self, config):
        self.url = checked_url(config["server"])
        self.headers = {"Authorization":"Bearer " + config["token"], "X-Device":config["id"], "Content-Type":"application/json"}
        self.http = build_opener(NoRedirect)

    def post(self, method, body):
        req = Request(self.url + "/node/" + method, data=json.dumps(body).encode(), headers=self.headers)
        with self.http.open(req, timeout=20) as response:
            return json.load(response)


def private_write(path, data):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile("w", encoding="utf-8", dir=path.parent, delete=False) as f:
        tmp = f.name
        try:
            json.dump(data,f,ensure_ascii=False)
            f.flush()
            os.fsync(f.fileno())
        except Exception:
            f.close()
            Path(tmp).unlink(missing_ok=True)
            raise
    os.replace(tmp,path)


def run_loop(post, spool, label):
    spool = Path(spool)
    spool.mkdir(parents=True, exist_ok=True, mode=0o700)
    pending_warning = ""
    while True:
        try:
            for saved in sorted(spool.glob("*.json")):
                post("finish",json.loads(saved.read_text(encoding="utf-8")))
                saved.unlink(missing_ok=True)
            job = post("claim", {"caps":capabilities()})
            pending_warning = ""
            if not job:
                time.sleep(1)
                continue
            stop = threading.Event()
            identity = {"id":job["id"],"lease":job["lease"]}
            if job.get("project"):
                def call_material(tool, args, call_id):
                    packet = {**identity,"tool":tool,"arguments":args,"call_id":call_id}
                    for attempt in range(2):
                        try:
                            return post("material",packet)
                        except Problem as error:
                            return {"error":str(error)}
                        except HTTPError as error:
                            try:
                                return {"error":json.load(error).get("error","中心拒绝此操作。")}
                            except (ValueError,OSError):
                                return {"error":"中心拒绝此资料操作。"}
                        except OSError:
                            if attempt:
                                raise ValueError("与资料空间连接中断，请在项目中查看已完成的操作。") from None
                job["call_material"] = call_material

            def keep_alive(stopped, task):
                while not stopped.wait(6):
                    try:
                        post("pulse",task)
                    except (OSError, ValueError):
                        continue

            threading.Thread(target=keep_alive,args=(stop,identity),daemon=True).start()
            try:
                outcome = execute(job)
                private_write(spool / (job["id"] + ".json"), {**identity, **outcome})
            finally:
                stop.set()
        except HTTPError as error:
            message = f"中心返回 HTTP {error.code}。"
            if message != pending_warning:
                print(label, message, flush=True)
            pending_warning = message
            time.sleep(3)
        except (OSError, ValueError) as error:
            message = f"连接或回传暂未完成（{type(error).__name__}）。"
            if message != pending_warning:
                print(label, message, flush=True)
            pending_warning = message
            time.sleep(3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="运行工作台设备执行端")
    parser.add_argument("config", type=Path)
    options = parser.parse_args()
    config = json.loads(options.config.read_text(encoding="utf-8"))
    run_loop(Remote(config).post, options.config.parent / (options.config.stem + ".outbox"), config["id"])
