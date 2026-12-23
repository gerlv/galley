---
name: galley
description: Answer review comments on Markdown files left in Galley, a local review tool. Use when asked to check, address, or answer Galley review comments, when a Galley channel message arrives, or when the Galley MCP tools are mentioned.
---
<!-- galley-skill-version: {{VERSION}} -->

# Galley review threads

Galley shows the user a Markdown file. The user comments on a paragraph or a range of paragraphs, and each
comment opens a thread. You answer in the thread and edit the file. Galley is read-only, so you change files
with your normal edit tools. Galley records every save as a new revision and moves comments to follow the
paragraphs they belong to.

## Where comments come from

- **Claude Code and Codex** check on request. Call `list_threads` with
  `status: "awaiting_agent"`. Use each result's `id` as the `thread_id` for subsequent calls.
- **Channels are optional.** Claude Code set up with `galley init --channels` and started with the
  channels flag also receives each new user message as
  `<channel source="galley" thread_id="12" path="docs/plan.md" blocks="3-4" seq="7">`.
  The tag holds the quoted paragraphs and the comment.

`path` is relative to the Galley workspace, which is the folder passed to `galley serve`. `blocks` are
0-based paragraph indices in revision `seq`.

## Handling a comment

1. Call `get_thread` with `thread_id`. Read every message and `current_text`, the paragraphs as they are now.
   The original quote may be stale. Check whether another agent already answered.
2. Decide what the comment asks for.
   - **A change:** edit only the commented paragraphs, plus what the change requires elsewhere.
   - **A question:** answer it. Don't edit the file unless the user asks.
   - **Unclear:** ask in the thread before editing.
3. Reply with `reply`. Say what you changed in one or two sentences, or give the answer. Don't paste the whole
   paragraph back; the user sees the diff in Galley.
4. Call `resolve` only when the comment is fully handled and needs no answer from the user. Leave questions
   and discussions open.

## Starting a thread

Use `add_comment` to flag a problem or ask the user about a paragraph nobody has commented on. Get the block
indices from `get_file`.

- If the user asked you to fix something and you can, just fix it. Don't open a thread for it.
- Call `list_threads` with the file's `path` first and don't duplicate an existing thread.
- To answer an existing thread, use `reply`.

## Rules

- Keep edits small and local. Rewriting or reordering paragraphs nobody commented on makes other threads
  "outdated" and creates diff noise for the user.
- Rewriting a commented paragraph in place is fine. Its thread follows the new text.
- Handle each comment on its own. When several arrive together, handle them one at a time. Make one save per
  comment where practical, so each change gets its own revision.
- Never edit anything under `.galley/`.
- Use `get_file` to see block indices, and `diff` (`from`, `to` revision numbers) to see what changed between
  revisions.

## If the tools fail

- **"galley daemon not running":** tell the user to start it with `galley serve <workspace>`.
- **Galley tools missing:** check the workspace setup. For Codex, use `galley init --client codex`
  and restart Codex in the trusted project. For Claude Code, use `galley init` and restart Claude Code.
  Push through channels is optional and needs `galley init --channels`.
