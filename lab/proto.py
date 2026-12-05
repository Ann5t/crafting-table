# -*- coding: utf-8 -*-
"""协议与能力匹配的最小实现（测试骨架用 Python，产品本体另用 Rust）。"""
import json
import time
import uuid

VERSION = 1


def now():
    return time.time()


def envelope(mtype, payload, corr_id="", seq=0):
    return {
        "v": VERSION,
        "type": mtype,
        "id": uuid.uuid4().hex[:8],
        "seq": seq,
        "ts": round(now(), 3),
        "corr_id": corr_id,
        "payload": payload,
    }


def encode(msg):
    return (json.dumps(msg, ensure_ascii=False) + "\n").encode("utf-8")


def decode(line):
    if not line.strip():
        return None
    return json.loads(line.decode("utf-8"))


class BadExpr(Exception):
    pass


def _eval(expr, caps):
    """能力表达式：os=windows AND tag:gpu AND NOT arch=arm64。

    支持 key=value、tag:name、sw:name（软件名），AND / OR / NOT。
    """
    e = expr.strip()
    if not e:
        return True

    # 先拆 OR（最低优先级）
    parts = _split_top(e, " OR ")
    if len(parts) > 1:
        return any(_eval(p, caps) for p in parts)

    parts = _split_top(e, " AND ")
    if len(parts) > 1:
        return all(_eval(p, caps) for p in parts)

    if e.upper().startswith("NOT "):
        return not _eval(e[4:], caps)

    e = e.strip().strip("()")
    if e.startswith("tag:"):
        return e[4:].strip().lower() in {t.lower() for t in caps.get("tags", [])}
    if e.startswith("sw:"):
        return e[3:].strip().lower() in {k.lower() for k in caps.get("software", {})}
    if "=" in e:
        k, v = e.split("=", 1)
        return str(caps.get(k.strip(), "")).lower() == v.strip().lower()
    raise BadExpr(f"看不懂的条件：{e}")


def _split_top(expr, sep):
    """按 sep 切分，但忽略括号内的内容。"""
    out, depth, buf, i = [], 0, "", 0
    while i < len(expr):
        if expr[i] == "(":
            depth += 1
        elif expr[i] == ")":
            depth -= 1
        if depth == 0 and expr.startswith(sep, i):
            out.append(buf)
            buf = ""
            i += len(sep)
            continue
        buf += expr[i]
        i += 1
    out.append(buf)
    return out


def match(expr, caps):
    try:
        return _eval(expr, caps)
    except BadExpr:
        return False
