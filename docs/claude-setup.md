# Using galley with Claude Code

`galley mcp` is a stdio MCP server that forwards review comments to Claude Code as channel messages and gives Claude tools to answer them.

Claude is the default client. For Codex, see [Codex setup](codex-setup.md).

1. Start the daemon: `galley serve /abs/workspace`.
2. Set up the workspace: `galley init /abs/workspace`. It installs the Galley skill in `.claude/skills/galley/` and registers the MCP server in `.mcp.json`. Use `--user` to install only the skill user-wide (MCP registration is per workspace, so run `galley init` in each one). Use `--force` to update a skill installed by an older galley.
3. Launch Claude Code with the channel enabled (research preview):

   ```sh
   claude --dangerously-load-development-channels server:galley
   ```

New user comments then arrive as `<channel source="galley" thread_id=... path=... blocks=... seq=...>` tags. Claude answers with the `reply` tool and can `resolve` the thread.

Notes:

- Team and Enterprise orgs: an owner must enable channels (`channelsEnabled`) first.
- The MCP server finds the daemon through `<dir>/.galley/daemon.json` and keeps retrying until it exists.
- `GALLEY_AGENT_NAME` sets the reply author (default `claude`, shown as `agent:claude`). `GALLEY_NO_BACKLOG=1` skips replaying unanswered comments at startup.
- Pull fallback, when channels are unavailable: ask Claude to call `list_threads` with `status` set to `awaiting_agent`, then `reply` to each.
- Tools: `list_threads`, `get_thread`, `reply`, `resolve`, `get_file`, `diff`.
