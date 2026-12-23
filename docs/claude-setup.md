# Using Galley with Claude Code

Run these commands from the workspace you want to review, using the Galley binary you plan to keep.

```sh
galley init
galley serve
```

Open the URL printed by the daemon. Select a paragraph and post a comment.
In a second terminal in the same workspace, start or restart `claude`, and approve the
`galley` MCP server if asked. Ask it to
**check Galley for unanswered comments and reply in each thread**.
New comments wait until you ask again. They won't wake an idle session.

Claude is the default client. For Codex, see [Codex setup](codex-setup.md).

## What gets installed

- The skill goes in `.claude/skills/galley/SKILL.md`. Use `--force` to replace a changed
  skill. `--user` installs only the skill under `$HOME/.claude/skills` and skips MCP
  registration.
- The stdio MCP server goes in `.mcp.json`. Galley sets the `galley` entry and preserves
  other servers and keys. It leaves invalid JSON untouched. The paths are specific to
  this machine. Rerun setup after moving the workspace or executable.

For example, the generated file for a workspace at `/work/book` might look like this.

```json
{
  "mcpServers": {
    "galley": {
      "command": "/usr/local/bin/galley",
      "args": ["mcp", "--dir", "/work/book"]
    }
  }
}
```

Check the registration with `claude mcp get galley` from the workspace.
If the tools report that the daemon is unavailable, check that `galley serve` is running
for the same directory. The bridge reads `.galley/daemon.json` on each call.

## How reviews work

Claude calls `list_threads(status="awaiting_agent")`, then `get_thread(thread_id)`.
It can inspect revisions with `get_file` and `diff`, edit Markdown with its own tools,
post a `reply`, and `resolve` completed threads. It can also start a new thread on a
paragraph with `add_comment`. Its messages appear as `agent:claude` by
default. Set `GALLEY_AGENT_NAME` in the MCP server environment to change the name.

You can also run [Codex](codex-setup.md) in the same workspace. Both clients
share the same pending list. A reply from either removes that thread from the list.
There is no exclusive claim, so avoid assigning the same review to both at once.

## Push with channels

Channels are a research preview. With them, new comments are pushed to the session
as you post them. This is optional. Team and Enterprise orgs need an owner to enable
channels (`channelsEnabled`) first.

```sh
galley init --channels
claude --dangerously-load-development-channels server:galley
```

New user comments then arrive as `<channel source="galley" thread_id=... path=... blocks=... seq=...>`
tags. Claude answers with the `reply` tool and can `resolve` the thread.

The MCP server finds the daemon through `.galley/daemon.json` and keeps retrying until
it exists. On connect it pushes unanswered comments. Set `GALLEY_NO_BACKLOG=1` to skip that.

Running `galley init` again without `--channels` switches the entry back to checking on request.
