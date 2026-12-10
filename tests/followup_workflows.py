"""Exercise natural follow-up through the QA hub, worker and loopback search fixture."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
from threading import Event
import time
from urllib.error import HTTPError
from uuid import uuid4

from native_e2e import CENTER_BIN, WORKER_BIN, ModelFixture, api, until
from qa_session import instance


class EvidenceFixture(ModelFixture):
    mode = "pending"
    evidence = {
        "valid": ("https://qa-notice.example.org/official", "验收样例官方通知", "北门店周五起标准版用券每部减 500 元。",
                  "北门店确认周五起这款机型可减 500 元，符合资格时再前往。"),
        "mirror": ("https://qa-mirror.example.net/report", "验收样例转载", "到周五北门门店的标准版就少付五百元。",
                   "转载说从周五开始，这款会有五百元减免。"),
    }
    saw_previous_update = False
    search_started = Event()
    allow_search = None

    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer local-fixture-only"
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = type(self).mode
        if self.path == "/v1/tools/search":
            type(self).search_started.set()
            if self.allow_search is not None:
                assert self.allow_search.wait(10), "fixture did not release held search"
            if mode == "search_error":
                self.json_response(503, {"error": "search temporarily unavailable"})
                return
            item = self.evidence.get(mode, ("https://qa-notice.example.org/old", "旧资料", "目前暂无已确认的新活动。", ""))
            self.json_response(200, {"results": [{"url": item[0], "title": item[1], "content": item[2]}]})
            return
        content = "当前仍在等门店公开确认。"
        system = body["messages"][0]["content"]
        if system.startswith("你在替工作台判断要不要复查"):
            content = json.dumps({"query": "验收标准版 北门店 公开资格 折扣"}, ensure_ascii=False)
        if system.startswith("你是工作台助手，在后台复查"):
            if mode == "pending":
                content = '{"pending":true}'
            else:
                context = json.loads(json.loads(body["messages"][-1]["content"])["context"].split("\n", 1)[-1])
                if mode == "mirror":
                    type(self).saw_previous_update = any(
                        "减 500 元" in old["answer"] for old in context["previous_updates"]
                    )
                url, _, quote, answer = self.evidence[mode]
                content = json.dumps(
                    {"url": url, "quote": quote, "answer": answer,
                     "fact": "北门店 周五起 标准版优惠券 每部减 500 元"}, ensure_ascii=False)
        self.json_response(200, {
            "model": body["model"], "id": "qa-followup-fixture",
            "choices": [{"message": {"role": "assistant", "content": content}}],
        })

def query(data, statement, parameters=()):
    with closing(sqlite3.connect(data / "desk.sqlite3")) as db, db:
        return db.execute(statement, parameters).fetchall()

def send(url, owner, conversation, prompt, create=False):
    job = conversation if create else str(uuid4())
    api(url, "/api/jobs", owner, {"id": job, "conversation": conversation, "kind": "chat", "target": "center",
                                  "provider": "deepseek", "prompt": prompt})
    until(lambda: any(row["id"] == job and row["status"] == "done" for row in api(url, "/api/state", owner)["jobs"]))
    return job

def run_due(data, source, expected_round, seconds=25):
    queued = until(lambda: query(data, "SELECT id FROM jobs WHERE kind='followup' AND status='queued' "
                                      "AND followup_from=? AND followup_round=?", (source, expected_round)))
    job = queued[0][0]
    query(data, "UPDATE jobs SET not_before=? WHERE id=?", (time.time() - 1., job))
    status = until(lambda: next((row for row in query(data, "SELECT kind,status FROM jobs WHERE id=?", (job,))
                                 if row[1] in ("done", "error")), None), seconds=seconds)
    return job, status

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ct-qa-natural-followup-") as folder:
        with instance(args.center.resolve(), args.worker.resolve(), Path(folder), True,
                      model_handler=EvidenceFixture) as (url, owner, data, _):
            convo = str(uuid4())
            origin = send(url, owner, convo, "北门店这款标准版优惠券要等公布资格，我先等公告再决定。", create=True)
            path = f"/api/assistant/followups/{convo}"

            def check():
                return next((item for item in api(url, "/api/state", owner)["assistant_followups"]
                             if item["conversation"] == convo), None)

            def manual(token):
                return api(url, path, owner, {"check_now": True, "check_id": token})["id"]

            initial = until(lambda: check() if check() and check()["status"] == "scheduled" else None)
            assert initial["next_check"] > time.time() and initial["last_check"] is None
            api(url, path, owner, {"paused": True})
            assert check()["status"] == "paused" and check()["check_id"] is None
            try:
                manual(initial["check_id"])
            except HTTPError as error:
                assert error.code == 409
            else:
                raise AssertionError("manual check ignored a pause")
            api(url, path, owner, {"paused": False})
            assert check()["status"] == "scheduled" and check()["check_id"] != initial["check_id"]

            EvidenceFixture.allow_search = Event()
            token = check()["check_id"]
            first = manual(token)
            try:
                assert EvidenceFixture.search_started.wait(8)
                running = check()
                assert running["status"] == "checking" and running["check_id"] is None, running
                assert manual(token) == first
            finally:
                EvidenceFixture.allow_search.set()
                EvidenceFixture.allow_search = None
            pending = until(lambda: check() if check()["last_result"] == "no_change" else None)
            assert pending["status"] == "scheduled" and pending["last_check"] and pending["next_check"] > time.time()
            assert manual(token) == first and check()["check_id"] == pending["check_id"]
            assert api(url, "/api/state", owner)["dot"]["unread"] is None

            EvidenceFixture.mode = "search_error"
            failed = manual(pending["check_id"])
            errored = until(lambda: check() if check()["status"] == "failed" else None)
            assert errored["check_id"] == f"retry:{failed}" and errored["last_check"]
            assert "公开搜索暂不可用" in errored["detail"] and errored["last_result"] == "failed"
            assert api(url, "/api/state", owner)["dot"]["unread"] is None

            EvidenceFixture.mode = "valid"
            found = manual(errored["check_id"])
            assert manual(errored["check_id"]) == found
            completed = until(lambda: check() if check()["status"] == "complete" else None)
            assert completed["last_result"] == "progress" and completed["last_check"]
            assert completed["next_check"] is None and completed["check_id"] is None
            assert manual(errored["check_id"]) == found
            state = api(url, "/api/state", owner)
            assert state["dot"]["unread_conversation"] == convo and state["dot"]["unread"] == found
            progress = next(job for job in state["jobs"] if job["id"] == found)
            assert progress["conversation"] == convo and "减 500 元" in progress["message"]
            assert progress["references"][0]["url"] == EvidenceFixture.evidence["valid"][0]
            EvidenceFixture.mode = "mirror"
            second = send(url, owner, convo, "标准版优惠资格什么时候截止？我等有准信再决定。")
            assert second != origin
            manual(check()["check_id"])
            duplicate = until(lambda: check() if check()["last_result"] == "no_change" else None)
            assert duplicate["next_check"] > time.time()
            assert EvidenceFixture.saw_previous_update
            assert api(url, "/api/state", owner)["dot"]["unread"] == found
            send(url, owner, convo, "我已经买了，不用再查优惠。")
            assert not query(data, "SELECT id FROM jobs WHERE conversation=? AND kind='followup' "
                                   "AND status IN ('queued','running')", (convo,))
            assert query(data, "SELECT count(*) FROM dot_updates") == [(1,)]
            print("PASS follow-up scheduled, pause/resume, immediate check with idempotent taps, waiting without a message, "
                  "visible search failure, retry, exact cited update in original chat and duplicate suppression")


if __name__ == "__main__":
    main()
