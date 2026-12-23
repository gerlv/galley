import difflib
import html
import json
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

UI = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NOW = int(time.time() * 1000)
MIN = 60_000

R1 = """# Site publishing pipeline

The pipeline turns Markdown files into HTML pages and publishes them to the website.

## Stages

- Render the pages
- Check internal links
- Upload the site

Failures are retried three times before the run is marked as failed.

## Ownership

The platform team owns the pipeline and its on-call rotation.
"""

R2 = """# Site publishing pipeline

The pipeline turns Markdown files into HTML pages and publishes them to the website.

## Stages

- Render the pages
- Check internal links
- Upload the site
- Publish a completion event

Failures are retried three times with exponential backoff before the run is marked as failed.

## Ownership

The platform team owns the pipeline and its on-call rotation.
"""

R3 = """# Site publishing pipeline

The pipeline turns Markdown files into HTML pages and publishes them to the website. It skips drafts.

## Stages

- Render the pages
- Check internal links
- Upload the site
- Publish a completion event

Failures are retried three times with exponential backoff before the run is marked as failed.

## Monitoring

Dashboards track lag, retry counts and failure rates per run. Alerts page the on-call engineer.
"""

REVS = {
    "docs/pipeline.md": [(R1, NOW - 3 * 86400_000), (R2, NOW - 5 * 3600_000), (R3, NOW - 4 * MIN)],
    "notes/todo.md": [("# Todo\n\nWrite the tests.\n", NOW - 86400_000)],
}
REVIEWED = {"docs/pipeline.md": 1, "notes/todo.md": 1}

THREADS = {}
MESSAGES = {}
_id = [0]
_tid = [0]


def nid():
    _id[0] += 1
    return _id[0]


def blocks_of(md):
    out, pos = [], 0
    for chunk in re.split(r"\n\s*\n", md.strip("\n")):
        start = md.find(chunk, pos)
        pos = start + len(chunk)
        out.append((chunk, start, pos))
    return out


def render(chunk):
    lines = chunk.split("\n")
    if lines[0].startswith("#"):
        n = len(lines[0]) - len(lines[0].lstrip("#"))
        return f"<h{n}>{html.escape(lines[0][n:].strip())}</h{n}>\n"
    if lines[0].startswith("- "):
        items = "".join(f"<li>{html.escape(l[2:])}</li>\n" for l in lines)
        return f"<ul>\n{items}</ul>\n"
    return f"<p>{html.escape(chunk)}</p>\n"


def message(author, body, created_at):
    return {"id": nid(), "author": author, "body": body, "html": render(body), "created_at": created_at}


def kind(chunk):
    if chunk.startswith("#"):
        return "heading"
    if chunk.startswith("- "):
        return "list"
    return "paragraph"


def rev(path, seq):
    return REVS[path][seq - 1][0]


def file_view(path, seq, base):
    new = blocks_of(rev(path, seq))
    old = blocks_of(rev(path, base)) if base else []
    ot = [b[0] for b in old]
    nt = [b[0] for b in new]
    sm = difflib.SequenceMatcher(None, ot, nt, autojunk=False)
    meta = {i: ("added", None) for i in range(len(new))}
    removed = []
    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        if tag == "equal":
            for k in range(i2 - i1):
                meta[j1 + k] = ("unchanged", i1 + k)
        elif tag == "replace":
            pairs = min(i2 - i1, j2 - j1)
            for k in range(pairs):
                meta[j1 + k] = ("modified", i1 + k)
            for k in range(pairs, i2 - i1):
                removed.append({"old_index": i1 + k, "old_text": ot[i1 + k], "after_index": (j2 - 1) if j2 > j1 else (j1 - 1 if j1 else None)})
        elif tag == "delete":
            for k in range(i2 - i1):
                removed.append({"old_index": i1 + k, "old_text": ot[i1 + k], "after_index": j1 - 1 if j1 else None})
    blocks = []
    for i, (chunk, s, e) in enumerate(new):
        ch, oi = meta[i] if base else ("unchanged", None)
        blocks.append({
            "index": i, "kind": kind(chunk), "start": s, "end": e, "text": chunk, "html": render(chunk),
            "change": ch, "old_index": oi, "old_text": ot[oi] if ch == "modified" else None,
        })
    return {
        "path": path, "seq": seq, "base_seq": base, "created_at": REVS[path][seq - 1][1],
        "content": rev(path, seq), "blocks": blocks, "removed": removed,
    }


def line_diff(path, a, b):
    ol = rev(path, a).split("\n")
    nl = rev(path, b).split("\n")
    out = []
    on = nn = 0
    for tag, i1, i2, j1, j2 in difflib.SequenceMatcher(None, ol, nl, autojunk=False).get_opcodes():
        if tag == "equal":
            for k in range(i2 - i1):
                out.append({"op": "equal", "old_no": i1 + k + 1, "new_no": j1 + k + 1, "text": ol[i1 + k]})
            continue
        for k in range(i1, i2):
            out.append({"op": "delete", "old_no": k + 1, "new_no": None, "text": ol[k]})
        for k in range(j1, j2):
            out.append({"op": "insert", "old_no": None, "new_no": k + 1, "text": nl[k]})
    return {"from": a, "to": b, "lines": out}


def anchor_for(path, start, end, created_seq):
    latest = len(REVS[path])
    if created_seq == latest:
        return {"seq": latest, "start_block": start, "end_block": end, "state": "exact"}
    return None


def seed():
    p = "docs/pipeline.md"
    def mk(created_seq, s, e, quote, status, state, anchor_blocks, msgs):
        _tid[0] += 1
        tid = _tid[0]
        MESSAGES[tid] = [
            message(a, b, NOW - (len(msgs) - i) * 20 * MIN)
            for i, (a, b) in enumerate(msgs)
        ]
        THREADS[tid] = {
            "id": tid, "path": p, "created_seq": created_seq, "start_block": s, "end_block": e, "quote": quote,
            "status": status,
            "anchor": {"seq": 3, "start_block": anchor_blocks[0], "end_block": anchor_blocks[1], "state": state},
            "created_at": NOW - 2 * 3600_000,
        }
    mk(1, 1, 1, "The pipeline turns Markdown files into HTML pages and publishes them to the website.",
       "open", "modified", (1, 1), [("user", "Does this include drafts?"), ("agent:claude", "No, the pipeline skips drafts. I added that detail in revision 3.")])
    mk(2, 3, 3, "- Render the pages\n- Check internal links\n- Upload the site\n- Publish a completion event",
       "open", "exact", (3, 3), [("user", "When does the completion event fire?"), ("agent:claude", "After the upload succeeds."), ("user", "Should this also mention retries?")])
    mk(2, 4, 4, "Failures are retried three times with exponential backoff before the run is marked as failed.",
       "open", "exact", (4, 4), [("user", "What is the maximum backoff?")])
    mk(1, 5, 6, "## Ownership\n\nThe platform team owns the pipeline and its on-call rotation.",
       "outdated", "lost", (0, 0), [("user", "Add the secondary on-call contact."), ("agent:claude", "Ownership section was removed in revision 3, so I could not apply this.")])


def view(t):
    m = MESSAGES[t["id"]]
    v = dict(t)
    v["last_author"] = m[-1]["author"]
    v["message_count"] = len(m)
    return v


def files():
    out = []
    for p, revs in REVS.items():
        ts = [t for t in THREADS.values() if t["path"] == p]
        op = [t for t in ts if t["status"] == "open"]
        out.append({
            "path": p, "latest_seq": len(revs), "reviewed_seq": REVIEWED.get(p), "deleted": False,
            "open_threads": len(op),
            "awaiting_agent": len([t for t in op if MESSAGES[t["id"]][-1]["author"] == "user"]),
        })
    return out


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def send(self, code, body, ctype="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"{}")

    def do_GET(self):
        u = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query).items()}
        p = u.path
        try:
            if p == "/api/files":
                return self.send(200, files())
            if p == "/api/revisions":
                return self.send(200, [{"seq": i + 1, "hash": f"h{i+1}", "created_at": r[1]} for i, r in enumerate(REVS[q["path"]])])
            if p == "/api/file":
                path = q["path"]
                latest = len(REVS[path])
                seq = int(q.get("seq", latest))
                if "base" in q:
                    base = int(q["base"])
                else:
                    rs = REVIEWED.get(path)
                    base = rs if rs and rs < seq else (seq - 1 or None)
                return self.send(200, file_view(path, seq, base))
            if p == "/api/diff":
                return self.send(200, line_diff(q["path"], int(q["from"]), int(q["to"])))
            if p == "/api/threads":
                ts = list(THREADS.values())
                if "path" in q:
                    ts = [t for t in ts if t["path"] == q["path"]]
                st = q.get("status")
                if st == "awaiting_agent":
                    ts = [t for t in ts if t["status"] == "open" and MESSAGES[t["id"]][-1]["author"] == "user"]
                elif st:
                    ts = [t for t in ts if t["status"] == st]
                ts.sort(key=lambda t: (t["path"], t["anchor"]["start_block"]))
                return self.send(200, [view(t) for t in ts])
            m = re.fullmatch(r"/api/threads/(\d+)", p)
            if m:
                t = THREADS[int(m.group(1))]
                anchor = t["anchor"]
                current = None
                if anchor["state"] != "lost":
                    blocks = blocks_of(rev(t["path"], anchor["seq"]))
                    selected = blocks[anchor["start_block"]:anchor["end_block"] + 1]
                    current = "\n\n".join(chunk for chunk, _, _ in selected)
                return self.send(200, {"thread": view(t), "messages": MESSAGES[t["id"]], "current_text": current})
            if p == "/api/events":
                return self.send(404, {"error": "no websocket in mock"})
        except (KeyError, ValueError) as e:
            return self.send(400, {"error": str(e)})
        rel = "index.html" if p == "/" else p.lstrip("/")
        fp = os.path.normpath(os.path.join(UI, rel))
        if not fp.startswith(UI) or not os.path.isfile(fp) or "/mock/" in fp:
            return self.send(404, {"error": "not found"})
        ct = {"html": "text/html", "js": "text/javascript", "css": "text/css"}.get(fp.rsplit(".", 1)[-1], "application/octet-stream")
        with open(fp, "rb") as f:
            self.send(200, f.read(), ct + "; charset=utf-8")

    def do_POST(self):
        p = urlparse(self.path).path
        b = self.body()
        if p == "/api/review":
            REVIEWED[b["path"]] = b["seq"]
            return self.send(200, {})
        if p == "/api/threads":
            _tid[0] += 1
            tid = _tid[0]
            path = b["path"]
            latest = len(REVS[path])
            MESSAGES[tid] = [message(b.get("author", "user"), b["body"], int(time.time() * 1000))]
            blocks = file_view(path, b["seq"], None)["blocks"]
            quote = "\n\n".join(x["text"] for x in blocks[b["start_block"]:b["end_block"] + 1])
            THREADS[tid] = {
                "id": tid, "path": path, "created_seq": b["seq"], "start_block": b["start_block"], "end_block": b["end_block"],
                "quote": quote, "status": "open", "created_at": int(time.time() * 1000),
                "anchor": {"seq": latest, "start_block": b["start_block"], "end_block": b["end_block"], "state": "exact"},
            }
            return self.send(200, view(THREADS[tid]))
        m = re.fullmatch(r"/api/threads/(\d+)/messages", p)
        if m:
            tid = int(m.group(1))
            msg = message(b.get("author", "user"), b["body"], int(time.time() * 1000))
            MESSAGES[tid].append(msg)
            return self.send(200, msg)
        m = re.fullmatch(r"/api/threads/(\d+)/status", p)
        if m:
            t = THREADS[int(m.group(1))]
            t["status"] = b["status"]
            return self.send(200, view(t))
        self.send(404, {"error": "not found"})


if __name__ == "__main__":
    seed()
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8787
    ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
