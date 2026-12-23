# Galley design

Galley is a local, read-only reviewer for Markdown files that agents edit. You comment on paragraphs.
Each comment opens a thread that Claude Code or Codex can answer. Galley records every change to the files,
so you see what changed instead of rereading the whole document.

## Scope (v1)

- One user and one or more local Claude Code or Codex sessions.
- A workspace is a folder. Galley watches Markdown files under it, skipping hidden paths, `node_modules` and `target`.
- Galley never writes the Markdown files. Agents or editors do.
- Review state lives in `.galley/` at the workspace root. Keep it out of version control.

## Processes

```
galley serve [DIR]                    watch files and serve the HTTP API and WebSocket UI
galley init [DIR] [--client CLIENT] [--channels]   install a skill and configure the local MCP server
galley mcp [--dir DIR] [--client CLIENT] [--channels]   serve tools over stdio (launched by the client)
```

The daemon owns review state. The UI and MCP bridge use the same [HTTP API](API.md).
Each client launches its own bridge, which finds the daemon through `.galley/daemon.json`.
The client defaults to `claude`. See the setup guides for [Claude Code](docs/claude-setup.md)
and [Codex](docs/codex-setup.md).

## Storage: `.galley/galley.db` (SQLite)

| Table       | Columns                                                                          |
|-------------|----------------------------------------------------------------------------------|
| `blobs`     | `hash` (blake3) PK, `content`                                                    |
| `files`     | `id`, `path` (relative to the workspace), `deleted`                              |
| `revisions` | `id`, `file_id`, `seq` (per file), `blob_hash`, `created_at`                     |
| `threads`   | `id`, `file_id`, `rev_id` (where created), `start_block`, `end_block`, `quote`, `status` |
| `anchors`   | `thread_id`, `rev_id`, `start_block`, `end_block`, `state`                       |
| `messages`  | `id`, `thread_id`, `author` (`user` or `agent:<name>`), `body`, `created_at`     |
| `marks`     | `file_id`, `rev_id` (the "reviewed up to" marker)                                |

`status` is one of `open`, `resolved` or `outdated`. Anchor `state` is one of `exact`, `modified` or `lost`.

## Revision log

This borrows Jujutsu's idea that every change to the working copy is a snapshot, with no explicit commit.

1. The watcher (`notify`) reports a change. Galley waits 300 ms for writes to settle, then reads the file.
2. If the content hash differs from the file's latest revision, Galley stores the blob and appends a revision.
3. Galley remaps the file's open thread anchors to the new revision (below), then broadcasts
   `revision_created` to the UI.

Full snapshots, not deltas: Markdown files are small, and a diff between any two revisions is cheap to compute.

## Blocks

A revision is split into top-level blocks with `pulldown-cmark` offsets: paragraphs, headings, list items,
code blocks, tables and block quotes. A block is a byte range plus its source text. Blocks are computed
from the blob when needed, not stored.

## Anchoring threads across revisions

A thread anchors to a range of blocks `[start, end]` at the revision where you created it, and keeps the
quoted source text. When a new revision arrives, every open thread's latest anchor is mapped to it:

1. Diff the old and new block lists by exact text (`similar`, Myers).
2. Block unchanged: the anchor moves to the block's new index. State stays `exact`.
3. A one-for-one replacement is `modified`. For larger gaps, choose ordered pairs that maximize
   total normalized edit similarity, with a minimum similarity of 0.5 per pair.
4. No match: the state becomes `lost` and the thread becomes `outdated`. It stays visible with its quote.
5. Range threads map both ends on their own. If either end is lost, the thread is outdated.

`modified` threads show a "changed since comment" badge and a per-paragraph diff.

## UI

Plain HTML, CSS and JavaScript embedded in the binary. No build step. WebSocket events schedule
a refresh of the file list and current threads. Reconnects and fallback polling use the same path.

- **Reading.** The document occupies the main column. The sidebar combines file search
  with a section outline and opens on demand on smaller screens. Use **Aa** to adjust
  type size and face. The browser remembers these settings locally.
- **Focus mode.** Choose **Focus** or press **Z** in the reader to hide the panels,
  toolbar, footer, and review marks. Select **Exit focus**, press **Z**, or press
  **Esc** to restore the workspace at your reading position. Clicking text in focus
  mode leaves the discussion closed.
- **Navigation.** The footer shows reading progress and change controls. Use **N** and
  **P** to move between changes. Adjacent deletions at the same location share a single
  expandable row. Hover or click a modified paragraph's margin marker for a word diff.
- **Comments.** Click a paragraph or Shift-click to extend a selection. On wide screens
  documents with open threads show the discussion alongside the text. On small
  screens comments open below the document. Filter by status or by who replied
  last. **See changes** compares the original quote with the current text.
  Drafts stay in memory for the current page session.
- **Revisions.** Open the revision menu to move through history and choose a comparison
  revision. **Diff** shows raw source side by side. Returning to the reader restores
  the reading position. **Mark reviewed** records the displayed revision without
  resolving its threads. If an edit arrives while a paragraph is selected, a reply
  has focus, or focus mode is on, Galley keeps the displayed revision. Choose
  **View latest revision** to catch up and resume following edits.

## Agent integration

Both clients share one stdio server and seven tools. `list_threads(status="awaiting_agent")`
returns open threads whose last message is from the user. `get_thread(thread_id)` supplies
the discussion and current text. `get_file` and `diff` read revisions. The client edits files
with its own tools, then calls `reply` and, when appropriate, `resolve`. `add_comment` starts a new thread as the
agent. Such a thread is not awaiting the agent until the user replies.

Channel push is opt-in through `--channels` and works only with the Claude client. Such a
bridge advertises `experimental["claude/channel"]`. After initialization it
subscribes to the WebSocket, replays the latest unanswered message in each pending thread,
and forwards live user messages as `notifications/claude/channel`. It deduplicates message
IDs across reconnects within that process. The notification includes the original quote,
body, thread ID, path, block range and revision. See the [Channels reference](https://code.claude.com/docs/en/channels-reference).
It keeps the legacy protocol fallback for requests at or above `2026-07-28`.

Otherwise Claude Code and Codex check on request. The bridge advertises only tools and opens
no event subscription.
