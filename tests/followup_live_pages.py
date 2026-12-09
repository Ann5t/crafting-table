"""Replay Rust announcements fetched over HTTPS through an isolated Workbench."""
import argparse
import html
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen
from uuid import uuid4

from followup_workflows import query, run_due, send
from native_e2e import CENTER_BIN, HIDDEN, WORKER_BIN, ModelFixture, api, fixture_environment
from qa_session import instance


BEFORE = "https://blog.rust-lang.org/2026/11/12/Rust-1.100.0/"
UPDATE = "https://blog.rust-lang.org/2026/11/27/Rust-1.100.1/"
NOTES = "https://raw.githubusercontent.com/rust-lang/rust/1.100.1/RELEASES.md"
SCENARIO = (
    "我们项目在 Rust 1.100.0 下遇到了 Iterator 类型推断的问题。我先等等，"
    "等官方确认补丁修了这个问题，再决定要不要换工具链。"
)


def release_page(url):
    request = Request(url, headers={"User-Agent": "Crafting Table release acceptance",
                                    "Cache-Control": "no-cache"})
    with urlopen(request, timeout=9) as response:
        assert response.url == url and response.status == 200, response.url
        page = response.read(96 * 1024).decode("utf-8", errors="ignore")
    if url == NOTES:
        title = page.splitlines()[0]
        excerpt = page.split("\nVersion 1.100.0 ", 1)[0]
    else:
        title = html.unescape(re.search(r"<title>(.+?)</title>", page, re.S)[1]).strip()
        paragraphs = re.findall(r"<(?:h[1-4]|p)\b[^>]*>(.*?)</(?:h[1-4]|p)>", page, re.S)
        excerpt = "\n".join(html.unescape(re.sub(r"<[^>]*>", "", item)) for item in paragraphs)
    excerpt = re.sub(r"\s+", " ", excerpt).strip()[:2300]
    assert ("1.100.0" if url == BEFORE else "1.100.1") in title, title
    assert excerpt and (url == BEFORE or "Iterator" in excerpt), title
    return {"url": url, "title": title, "content": excerpt}


class LivePagesFixture(ModelFixture):
    source = BEFORE
    search_count = 0
    review_count = 0
    previous_update_in_review = False
    pages = {}
    reviews = {}
    codex = None
    model = None
    work = None
    errors = []

    def complete(self, system, user):
        env = fixture_environment()
        env.pop("OPENAI_API_KEY", None)
        env.pop("CODEX_API_KEY", None)
        with tempfile.TemporaryDirectory(dir=self.work, prefix="review-") as folder:
            output = Path(folder) / "reply.txt"
            result = subprocess.run([
                self.codex, "-a", "never", "-c", 'web_search="disabled"',
                "-c", 'model_reasoning_effort="low"', "exec",
                "--ephemeral", "--ignore-user-config", "--ignore-rules",
                "--skip-git-repo-check", "-s", "read-only", "-m", self.model,
                "--disable", "shell_tool", "--disable", "unified_exec",
                "--disable", "apps", "--disable", "browser_use",
                "--disable", "computer_use", "--disable", "multi_agent",
                "--json", "--output-last-message", str(output), "-",
            ], input=system + "\n\n" + user, cwd=folder, env=env, encoding="utf-8",
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=29,
                creationflags=HIDDEN)
            if result.returncode != 0 or not output.is_file():
                raise RuntimeError(f"Codex fixture completion failed with status {result.returncode}")
            return output.read_text(encoding="utf-8").strip()

    def do_POST(self):
        owner = type(self)
        try:
            assert self.headers.get("Authorization") == "Bearer local-fixture-only"
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/v1/tools/search":
                public_query = body["query"].casefold()
                assert "rust" in public_query or "iterator" in public_query, body["query"]
                source = release_page(owner.source)
                owner.pages[owner.source] = source
                owner.search_count += 1
                print("HTTPS search result", owner.source, flush=True)
                self.json_response(200, {"results": [source]})
                return
            system = body["messages"][0]["content"]
            user = body["messages"][-1]["content"]
            content = "这个问题可能影响升级，等官方补丁说明出来再决定。"
            if system.startswith("你在替工作台判断要不要复查"):
                content = self.complete(system, user)
            elif system.startswith("你是工作台助手，在后台复查"):
                owner.review_count += 1
                context = json.loads(json.loads(user)["context"].split("\n", 1)[-1])
                owner.previous_update_in_review |= any(
                    "1.100.1" in item["answer"] for item in context["previous_updates"]
                )
                content = self.complete(system, user)
                owner.reviews[owner.source] = content
            self.json_response(200, {
                "model": body["model"], "id": "qa-live-pages",
                "choices": [{"message": {"role": "assistant", "content": content}}],
            })
        except (AssertionError, OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
            owner.errors.append(f"{type(error).__name__}: {error}")
            self.json_response(502, {"error": {"message": "验收模型或网页连接未完成"}})


def check(url, owner, data):
    fixture = LivePagesFixture
    assert api(url, "/api/health")["qa"] is True
    conversation = str(uuid4())
    origin = send(url, owner, conversation, SCENARIO, create=True)
    queued = query(data, "SELECT not_before - created FROM jobs WHERE followup_from=? AND status='queued'", (origin,))
    assert len(queued) == 1 and 44 * 60 <= queued[0][0] <= 46 * 60, queued
    _, outcome = run_due(data, origin, 0, seconds=85)
    assert not fixture.errors, fixture.errors
    assert outcome == ("followup", "done") and fixture.review_count == 1, outcome
    assert api(url, "/api/state", owner)["dot"]["unread"] is None
    queued = query(data, "SELECT not_before FROM jobs WHERE followup_from=? AND followup_round=1 AND status='queued'",
                   (origin,))
    assert len(queued) == 1 and 23.9 * 3600 <= queued[0][0] - time.time() <= 24.1 * 3600, queued
    print("PASS old announcement stayed silent and scheduled another check", flush=True)

    fixture.source = UPDATE
    found, outcome = run_due(data, origin, 1, seconds=85)
    assert not fixture.errors, fixture.errors
    assert outcome == ("dot", "done"), (outcome, fixture.reviews.get(UPDATE))
    state = api(url, "/api/state", owner)
    reply = next(job for job in state["jobs"] if job["id"] == found)
    assert state["dot"]["unread"] == found and state["dot"]["unread_conversation"] == conversation
    assert reply["conversation"] == conversation
    assert "1.100.1" in reply["message"] and "Iterator" in reply["message"], reply["message"]
    citation, = reply["references"]
    assert citation["url"] == UPDATE
    assert citation["excerpt"] in fixture.pages[UPDATE]["content"]
    print("PASS the live patch announcement and its exact quotation reached the original chat", flush=True)

    fixture.source = NOTES
    origin = send(url, owner, conversation,
                  "Iterator 那个修复我知道了。升级前我还想等官方公布有没有更进一步的补丁或限制，我先等等。")
    _, outcome = run_due(data, origin, 0, seconds=85)
    assert not fixture.errors, fixture.errors
    assert outcome == ("followup", "done") and fixture.previous_update_in_review, (
        outcome, fixture.reviews.get(NOTES)
    )
    assert NOTES in fixture.pages and fixture.search_count == 3
    assert api(url, "/api/state", owner)["dot"]["unread"] == found
    outstanding = "SELECT id FROM jobs WHERE conversation=? AND kind='followup' AND status IN ('queued','running')"
    assert query(data, outstanding, (conversation,))
    send(url, owner, conversation, "我已经升级完了。")
    assert not query(data, outstanding, (conversation,))
    assert query(data, "SELECT count(*) FROM dot_updates") == [(1,)]
    print("PASS the same fact on the second official source stayed quiet and a natural close cancelled review", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--center", type=Path, default=CENTER_BIN)
    parser.add_argument("--worker", type=Path, default=WORKER_BIN)
    parser.add_argument("--model", default="gpt-6.2-sol")
    args = parser.parse_args()
    fixture = LivePagesFixture
    fixture.codex = shutil.which("codex")
    if fixture.codex is None:
        parser.error("An authenticated Codex executable is required for the review model")
    fixture.model = args.model
    with tempfile.TemporaryDirectory(prefix="ct-followup-live-") as folder:
        fixture.work = Path(folder)
        with instance(args.center.resolve(), args.worker.resolve(), fixture.work,
                      True, model_handler=fixture) as (url, owner, data, _):
            check(url, owner, data)


if __name__ == "__main__":
    main()
