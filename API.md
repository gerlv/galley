# Galley daemon HTTP API (contract)

The daemon listens on `127.0.0.1:<port>`. It writes `{"port": N, "pid": P}` to `<workspace>/.galley/daemon.json`
at startup. All bodies are JSON.

## Conventions

- `path`: workspace-relative, with `/` separators.
- `seq`: per-file revision number, starting at 1.
- Times: Unix milliseconds.
- `author` must be `"user"` or `"agent:<name>"` for both initial comments and replies. Message bodies must contain non-whitespace text.
- Errors: HTTP 4xx/5xx with body `{"error": "..."}`.

## Files and revisions

`GET /api/files` returns:

```json
[{"path", "latest_seq", "reviewed_seq": null|n, "open_threads", "awaiting_agent", "deleted"}]
```

`GET /api/revisions?path=P` returns `[{"seq", "hash", "created_at"}]`, oldest first.

`GET /api/file?path=P[&seq=N][&base=M]` returns the rendered revision `seq`, compared against revision `base`.

- `seq` defaults to the latest revision.
- `base` defaults to `reviewed_seq` if it is set and below `seq`. Otherwise it defaults to `seq-1`. When `seq` is 1, there is no base.

```json
{
  "path": "...", "seq": 3, "base_seq": 2|null, "created_at": 0,
  "content": "<raw markdown>",
  "blocks": [{"index", "kind", "start", "end", "text", "html",
              "change": "unchanged"|"modified"|"added",
              "old_index": null|n, "old_text": null|"..."}],
  "removed": [{"old_index", "old_text", "after_index": null|n}]
}
```

- `html` is that block rendered alone with pulldown-cmark.
- `old_text` is set when `change` is `modified`.
- `after_index` is the new block that the removed block followed. It is `null` if the removed block was at the top.

`GET /api/diff?path=P&from=A&to=B` returns a line diff:

```json
{"from", "to", "lines": [{"op": "equal"|"delete"|"insert", "old_no": null|n, "new_no": null|n, "text"}]}
```

- Line numbers start at 1.
- The UI pairs `delete` and `insert` runs into side-by-side rows.

`POST /api/review` with body `{"path", "seq"}` sets the "reviewed up to" mark. It returns `{}`.

## Threads

ThreadView:

```json
{"id", "path", "created_seq", "start_block", "end_block", "quote",
 "status": "open"|"resolved"|"outdated",
 "anchor": {"seq", "start_block", "end_block", "state": "exact"|"modified"|"lost"},
 "last_author", "message_count", "created_at"}
```

- `anchor` follows the latest revision while a thread is open. Resolved threads retain their last anchor until reopened.
- `start_block` and `end_block` (top level) are the block indices at `created_seq`.

| Endpoint | Request | Returns |
|----------|---------|---------|
| `GET /api/threads[?path=P][&status=S]` | `S` is one of `open`, `resolved`, `outdated`, `awaiting_agent` | `[ThreadView]`, sorted by path then `anchor.start_block` |
| `POST /api/threads` | `{"path", "seq", "start_block", "end_block", "body", "author"?}` | `ThreadView` |
| `GET /api/threads/:id` | | `{"thread": ThreadView, "messages": [Message], "current_text": null\|"..."}` |
| `POST /api/threads/:id/messages` | `{"author", "body"}` | Message |
| `POST /api/threads/:id/status` | `{"status": "open"\|"resolved"}` | `ThreadView` |

- `Message` is `{"id", "author", "body", "html", "created_at"}`. `body` is the markdown source. `html` is the rendered body, safe to insert into a page: raw HTML is escaped, link and image URLs with a scheme other than `http`, `https` or `mailto` become `#`, and single newlines become line breaks. The MCP `get_thread` tool omits `html`.
- `awaiting_agent` means the thread is open and its last message is from `"user"`.
- `POST /api/threads`: `seq` is the revision the user was viewing. `author` defaults to `"user"`. The body becomes the first message.
- `current_text` is the source text of the anchored blocks at `anchor.seq`. It is `null` if the anchor is lost.

## Events

`GET /api/events` is a WebSocket. The server sends JSON text frames:

```json
{"type": "revision_created", "path", "seq"}
{"type": "file_deleted", "path"}
{"type": "thread_created", "thread": ThreadView}
{"type": "thread_updated", "thread": ThreadView}
{"type": "message_created", "thread_id", "path", "message": Message}
```

- After a revision, the anchors of every open thread in the file are remapped.
- Each thread whose anchor or status changed gets a `thread_updated` event.
- `thread_created` is followed by `message_created` for the first message.

## Static UI

`GET /` and `GET /<asset>` serve the files embedded from `ui/` (`index.html`, `app.js`, `style.css`).
