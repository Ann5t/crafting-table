"""Exercise the shipped center/worker protocol in a disposable single-user project."""
import argparse
import base64
import hashlib
import http.client
import json
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4

from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, fixture_environment, free_port, healthy, stop, until

def uid():
    return str(uuid4())

def streamed_digest(port, path, owner_key):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    size = 0
    digest = hashlib.sha256()
    try:
        connection.request("GET", path, headers={"Authorization": "Bearer " + owner_key})
        result = connection.getresponse()
        assert result.status == 200
        for chunk in iter(lambda: result.read(1024 * 1024), b""):
            size += len(chunk)
            digest.update(chunk)
        return size, digest.hexdigest()
    finally:
        connection.close()


def check_streamed_materials(port, owner_key, project, other, call, sizes):
    name = "流式样本.bin"
    authorization = {"Authorization": "Bearer " + owner_key, "Content-Type": "application/octet-stream"}
    chunk_size = 1024 * 1024

    def upload(data, route, headers):
        with_connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
        try:
            with_connection.request("PUT", route, body=data, headers=headers, encode_chunked=True)
            response = with_connection.getresponse()
            return response.status, json.loads(response.read())
        finally:
            with_connection.close()

    for megabytes in sizes:
        material = uid()
        path = f"/api/projects/{project}/materials/{material}"
        query = urlencode({"name": name})
        route = f"{path}/content?{query}"
        assert upload(b"unsigned", route, {})[0] == 401
        assert upload(b"", route, dict(authorization, **{"Content-Length": str(256 * chunk_size + 1)}))[0] == 413

        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
        try:
            connection.putrequest("PUT", route)
            for header, value in authorization.items():
                connection.putheader(header, value)
            connection.putheader("Content-Length", str(megabytes * chunk_size))
            connection.endheaders()
            connection.send(b"partial upload")
        finally:
            connection.close()
        try:
            call(path)
        except HTTPError as error:
            assert error.code == 404
        else:
            raise AssertionError("a partial upload was published")

        chunk = bytes(range(256)) * (chunk_size // 256)
        expected = hashlib.sha256()
        for _ in range(megabytes):
            expected.update(chunk)
        status, receipt = upload((chunk for _ in range(megabytes)), route, authorization)
        assert status == 200 and receipt["bytes"] == megabytes * chunk_size
        assert receipt["sha"] == expected.hexdigest() and receipt["revision"] == 1

        assert streamed_digest(port, path, owner_key) == (megabytes * chunk_size, expected.hexdigest())

        revision_route = f"{route}&revision=1"
        for _ in range(2):
            status, replaced = upload(b"new version", revision_route, authorization)
            assert status == 200 and replaced["revision"] == 2
        assert upload(b"other revision", revision_route, authorization)[0] == 409
        assert upload(b"wrong project", revision_route.replace(project, other, 1), authorization)[0] == 404
        history = call(f"{path}/history")["versions"]
        assert [item["revision"] for item in history] == [2, 1]
        assert history[1]["sha"] == expected.hexdigest()

    print("Streamed upload, interruption, retry, size, revision and download verified for", sizes, "MiB", flush=True)
    return material, megabytes * chunk_size, expected.hexdigest()


def check(center,worker,matlab=False,codex=False,large_files=False,gpu=False):
    port=free_port()
    root_url=f"http://127.0.0.1:{port}"
    direct=build_opener(ProxyHandler({}))
    with tempfile.TemporaryDirectory(prefix="crafting-project-test-") as temp:
        root=Path(temp)
        state=root/"state"
        computer=root/"computer.device.json"
        disk=root/"storage"
        disk.mkdir()
        environment = fixture_environment()
        environment["CRAFTING_TABLE_STORAGE_DIR"] = str(disk)
        if codex:
            workspace=root/"study"
            workspace.mkdir()
            environment["CRAFTING_TABLE_CODEX_WORKSPACE"] = str(workspace)
        procs=[]
        def start(*args):
            child=subprocess.Popen(args,cwd=root,env=environment,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,creationflags=HIDDEN)
            procs.append(child)
            return child
        def call(path,body=None,*,raw=False):
            token=(state/"owner.key").read_text().strip()
            headers={"Authorization":"Bearer "+token}
            if body is not None:headers["Content-Type"]="application/json"
            req=Request(root_url+path,headers=headers,data=None if body is None else json.dumps(body).encode())
            with direct.open(req,timeout=8) as res:
                data=res.read()
                return data if raw else json.loads(data)
        def status(id):
            return next(x for x in call("/api/state")["jobs"] if x["id"]==id)
        def launch_job(body,timeout=30):
            id=uid()
            call("/api/jobs",dict(body,id=id))
            def done():
                j=status(id)
                return j if j["status"] in ("done","error") else None
            j=until(done,seconds=timeout)
            assert j["status"]=="done",j.get("message")
            return j
        def source(project,name,data):
            id=uid()
            call(f"/api/projects/{project}/materials",{"action":"upload","id":id,"name":name,"data":base64.b64encode(data).decode()})
            return id
        def save_output(job, project):
            output, = job["outputs"]
            materials = f"/api/projects/{project}/materials"
            assert all(item["id"] != output["id"] for item in call("/api/state")["materials"])

            request = {"job": job["id"], "part": output["id"]}
            saved = call(f"{materials}/from-chat", request)
            assert call(f"{materials}/from-chat", request) == saved

            material = next(item for item in call("/api/state")["materials"] if item["id"] == saved["id"])
            assert material["project"] == project and material["sha"] == output["sha"]
            history = call(f"{materials}/{material['id']}/history")
            assert any(source["job"] == job["id"] for source in history["produced_by"])
            return material
        try:
            start(center,"--data",state,"serve","--port",str(port))
            until(lambda: healthy(root_url))
            subprocess.run([center,"--data",state,"pair","desktop","--out",computer,"--server",root_url],
                env=environment,stdout=subprocess.DEVNULL,creationflags=HIDDEN,check=True)
            start(worker,computer)
            until(lambda:any(v["id"]=="desktop" and v["online"] for v in call("/api/state")["devices"]))
            p,other=uid(),uid()
            for id in (p,other):call("/api/projects",{"id":id,"name":"Project "+id[:5]})
            owner_key = (state / "owner.key").read_text(encoding="utf-8").strip()
            source_id, source_size, source_digest = check_streamed_materials(
                port, owner_key, p, other, call, [16, 128] if large_files else [16]
            )
            m=source(p,"parameters.txt",b"original 1")
            new=base64.b64encode(b"revised 2").decode()
            action={"action":"replace","id":m,"revision":1,"name":"parameters.txt","data":new}
            for _ in range(2):assert call(f"/api/projects/{p}/materials",action)["revision"]==2
            history=call(f"/api/projects/{p}/materials/{m}/history")
            assert [v["revision"] for v in history["versions"]]==[2,1]
            assert call(f"/api/projects/{p}/materials/{m}/versions/1",raw=True)==b"original 1"
            try:call(f"/api/projects/{other}/materials/{m}/versions/1")
            except HTTPError as e:assert e.code==404
            else:raise AssertionError("cross-project read")
            base={"kind":"research","project":p,"target":"desktop","prompt":"核对项目输入"}
            job=launch_job(dict(base,operation="storage-store",material=m,revision=1))
            receipt=save_output(job,p)
            restored=launch_job(dict(base,operation="storage-fetch",material=receipt["id"],revision=1))
            artifact=save_output(restored,p)
            assert call(f"/api/projects/{p}/materials/{artifact['id']}",raw=True)==b"original 1"
            if large_files:
                stored_large = launch_job(dict(base, operation="storage-store", material=source_id, revision=1), 190)
                receipt_large = save_output(stored_large, p)
                fetched_large = launch_job(
                    dict(base, operation="storage-fetch", material=receipt_large["id"], revision=1), 190
                )
                large_result = save_output(fetched_large, p)
                result_path = f"/api/projects/{p}/materials/{large_result['id']}"
                assert streamed_digest(port, result_path, owner_key) == (source_size, source_digest)
                prior = call(f"/api/projects/{p}/materials/{source_id}/history")
                use = next(item for item in prior["uses"] if item["job"] == stored_large["id"])
                assert use["revision"] == 1 and use["sha"] == source_digest
                print("Streamed 128 MiB revision through the worker and back with verified provenance.", flush=True)
            refs=call(f"/api/projects/{p}/materials/{m}/history")
            assert refs["uses"][0]["job"]==job["id"] and refs["uses"][0]["sha"]==hashlib.sha256(b"original 1").hexdigest()
            failed_id = uid()
            call("/api/jobs", dict(base, id=failed_id, operation="storage-fetch", material=m, revision=1))
            until(lambda: status(failed_id)["status"] == "error")
            retry_path = f"/api/jobs/{failed_id}/retry"
            try:
                call(retry_path, {"id": uid(), "confirmed": False})
            except HTTPError as error:
                assert error.code == 400
            else:
                raise AssertionError("retry did not require confirmation")
            retry_id = uid()
            for request_id in (retry_id, retry_id, uid()):
                assert call(retry_path, {"id": request_id, "confirmed": True})["id"] == retry_id
            until(lambda: status(retry_id)["status"] == "error")
            assert status(retry_id)["retry_of"] == failed_id and status(failed_id)["retried_as"] == retry_id
            assert status(retry_id)["conversation"] == status(failed_id)["conversation"]
            retry_refs = call(f"/api/projects/{p}/materials/{m}/history")["uses"]
            assert next(ref for ref in retry_refs if ref["job"] == retry_id)["sha"] == hashlib.sha256(b"original 1").hexdigest()

            note_id=uid()
            note={"id":note_id,"title":"下一步","detail":"对比热仿真与板上温度"}
            for _ in range(2):call(f"/api/projects/{p}/timeline",note)
            timeline=call(f"/api/projects/{p}/timeline")["events"]
            assert sum(e["id"]==note_id for e in timeline)==1
            assert {e["kind"] for e in timeline}>={"question","result","material","decision"}
            call(f"/api/projects/{p}/watches",{"phrase":"星点漂移"})
            source(p,"old-record.txt","星点漂移：本次没有新测量，沿用先前记录。".encode())
            forecast = "预计恒星像的质心将在十分钟内移动 1.3 像素。"
            source(p, "forecast.txt", forecast.encode())
            assert not any(n["phrase"]=="星点漂移" for n in call("/api/state")["notices"])
            lead = "🔭 观测日志。\n预计恒星像的质心将在十分钟内移动 2.4 像素，"
            result = "复测结果：恒星像的质心在十分钟内移动了 1.3 像素。"
            observation = lead + result
            measurement = source(p,"evidence.txt",observation.encode())
            source(p,"duplicate.txt","复测结果，恒星像的质心在十分钟内移动了 1.3 像素！".encode())
            notices=[n for n in call("/api/state")["notices"] if n["phrase"]=="星点漂移"]
            assert len(notices)==1 and notices[0]["next_step"] and notices[0]["reason"]
            notice = notices[0]
            assert notice["material"] == measurement and notice["source_revision"] == 1
            assert notice["sha"] == hashlib.sha256(observation.encode()).hexdigest()
            assert notice["source_offset"] == len(lead)
            assert notice["excerpt"] == result == observation[notice["source_offset"]:]
            assert "报告了相关测量结果" in notice["reason"]
            assert call(f"/api/projects/{p}/materials/{measurement}/versions/1",raw=True) == observation.encode()
            call("/api/notices/"+notice["id"]+"/archive",{"archived":True})
            assert any(i["archived"] for i in call("/api/search?q=%E6%98%9F%E7%82%B9")["results"] if i["kind"]=="notice")
            if matlab:
                sim=launch_job(dict(base,operation="thermal-sim"),200)
                result=save_output(sim,p)
                data=json.loads(call(f"/api/projects/{p}/materials/{result['id']}",raw=True))
                assert len(data["ratios"])==4 and data["solver"]=="MATLAB ode45"
                print("MATLAB",data["matlab_release"],"numeric solver verified",flush=True)
            if gpu:
                job = launch_job(dict(base, operation="gpu-compute"), 180)
                result = save_output(job, p)
                data = json.loads(call(f"/api/projects/{p}/materials/{result['id']}", raw=True))
                assert data["format"] == "gpu-fft-v1" and data["peak_bin"] == 17
                print("MATLAB GPU FFT verified", data["device"], flush=True)
            if codex:
                one=launch_job({"kind":"chat","provider":"codex","model":"gpt-6.2-sol","target":"desktop","prompt":"Remember the harmless marker MINT-821. Reply only MINT-821."},250)
                assert one["actual_model"]=="gpt-6.2-sol" and one["billing_source"]=="chatgpt_subscription"
                call(f"/api/conversations/{one['conversation']}/project",{"project":p})
                two=launch_job({"kind":"chat","provider":"codex","conversation":one["conversation"],"project":p,
                    "target":"auto","prompt":"Without using any tools, reply only with the marker from our previous turn."},250)
                assert "MINT-821" in two["message"] and two["session"]==one["session"] and two["provider_request"]!=one["provider_request"]
                print("Official ChatGPT subscription, model, two turns in one session and project association verified",flush=True)
            print("Material history, reverse provenance, project boundaries, storage, timeline and Dot passed",flush=True)
        finally:
            for child in reversed(procs):stop(child)

if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--center", type=Path, default=CENTER_BIN)
    p.add_argument("--worker", type=Path, default=WORKER_BIN)
    p.add_argument("--matlab",action="store_true")
    p.add_argument("--codex-account",action="store_true")
    p.add_argument("--large-files", action="store_true")
    p.add_argument("--gpu", action="store_true")
    opts=p.parse_args()
    check(str(opts.center.resolve()), str(opts.worker.resolve()), opts.matlab, opts.codex_account,
          opts.large_files, opts.gpu)
