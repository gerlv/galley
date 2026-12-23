# Using Galley with Codex

Run these commands from the workspace you want to review, using the Galley binary you plan to keep.

```sh
galley init --client codex
galley serve
```

Open the URL printed by the daemon. Select a paragraph and post a comment.
In a second terminal in the same workspace, start or restart Codex. Codex loads
[project configuration](https://developers.openai.com/codex/config-basic/) only in trusted projects.
Ask it to **check Galley for unanswered comments and reply in each thread**.
New comments wait until you ask again. They won't wake an idle Codex session.

## What gets installed

- The [skill](https://developers.openai.com/codex/skills/) goes in `.agents/skills/galley/SKILL.md`.
  Use `--force` to replace a changed skill. `--user` installs only the skill under
  `$HOME/.agents/skills` and skips MCP registration.
- The [stdio MCP server](https://developers.openai.com/codex/mcp/) goes in
  `.codex/config.toml`. Galley sets the command and arguments for `galley` and
  preserves unrelated settings. It leaves a conflicting remote server or invalid TOML
  untouched. The paths are specific to this machine. Rerun setup after moving the
  workspace or executable.

For example, the generated entry for a workspace at `/work/book` might look like this.

```toml
[mcp_servers.galley]
command = "/usr/local/bin/galley"
args = ["mcp", "--client", "codex", "--dir", "/work/book"]
```

Check the registration with `codex mcp get galley` from the workspace.
If the tools report that the daemon is unavailable, check that `galley serve` is running
for the same directory. The bridge reads `.galley/daemon.json` on each call.

## How reviews work

Codex calls `list_threads(status="awaiting_agent")`, then `get_thread(thread_id)`.
It can inspect revisions with `get_file` and `diff`, edit Markdown with its own tools,
post a `reply`, and `resolve` completed threads. It can also start a new thread on a
paragraph with `add_comment`. Its messages appear as `agent:codex` by
default. Set `GALLEY_AGENT_NAME` in the MCP server environment to change the name.

You can also run [Claude Code](claude-setup.md) in the same workspace. Both clients
share the same pending list. A reply from either removes that thread from the list.
There is no exclusive claim, so avoid assigning the same review to both at once.
