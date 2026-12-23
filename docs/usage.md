# Usage

## Reviewing a file

Pick a file in the sidebar. Galley shows the latest revision and marks the paragraphs that were added, changed or removed. Hover over the mark next to a changed paragraph to see the previous version.

Changes are shown against the last revision you marked as reviewed, or against the previous revision if you haven't reviewed the file yet. Press <kbd>r</kbd> when you are done reading, and the next round of edits will be compared with that point.

Use the revision menu next to the file name to go back in time. <kbd>d</kbd> switches to a line diff of the Markdown source.

## Comments

Click a paragraph to open a comment box for it. Shift-click another paragraph to comment on a range. From the keyboard, move with <kbd>j</kbd> and <kbd>k</kbd> and press <kbd>c</kbd>.

Headings, list items, tables and code blocks can be commented on in the same way.

A thread is in one of three states:

| State | Meaning |
| --- | --- |
| Open | Waiting for the agent or for you. The filter in the comments panel separates the two. |
| Resolved | Closed by you or the agent. You can reopen it. |
| Outdated | The paragraph it was attached to is gone. |

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| <kbd>j</kbd> / <kbd>k</kbd> | Next / previous paragraph |
| <kbd>n</kbd> / <kbd>p</kbd> | Next / previous change |
| <kbd>c</kbd> | Comment on the selected paragraph |
| <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> + <kbd>Enter</kbd> | Send the comment |
| <kbd>r</kbd> | Mark as reviewed |
| <kbd>d</kbd> | Toggle the source diff |
| <kbd>[</kbd> / <kbd>]</kbd> | Previous / next revision |
| <kbd>/</kbd> | Find a file |
| <kbd>f</kbd> | Show or hide the sidebar |
| <kbd>z</kbd> | Focus mode |
| <kbd>Esc</kbd> | Dismiss |
| <kbd>?</kbd> | Show the shortcuts |

## Commands

### `galley serve [DIR]`

Watches `DIR` (default: the current directory) and serves the UI.

| Option | Default | |
| --- | --- | --- |
| `--port <PORT>` | `4711` | If the port is taken, Galley picks a free one and logs the address. |

### `galley init [DIR]`

Installs the Galley skill and registers the MCP server for the workspace. Existing settings in the config file are kept.

| Option | Default | |
| --- | --- | --- |
| `--client <CLIENT>` | `claude` | `claude` or `codex` |
| `--channels` | | Register Claude Code [channel push](claude-setup.md#push-with-channels). Not for Codex. |
| `--user` | | Install only the skill, for all workspaces |
| `--force` | | Replace an installed skill that differs from the bundled one |

The generated config contains absolute paths to the workspace and the `galley` binary. Run `galley init` again if you move either of them.

### `galley mcp`

The MCP server, on stdio. Your agent starts it, so you don't normally run it by hand. It takes `--dir`, `--client` and `--channels`, and reads two environment variables:

| Variable | |
| --- | --- |
| `GALLEY_AGENT_NAME` | Name shown on the agent's replies. Defaults to the client name. |
| `GALLEY_NO_BACKLOG` | Only with `--channels`. If set, unanswered comments are not pushed again when Claude Code connects. |

## Which files are watched

All `.md` files under the workspace, except those in `node_modules`, `target` and anything whose name starts with a dot.

## Where data is stored

Revisions and comments are kept in `.galley/galley.db` inside the workspace. Add `.galley/` to your `.gitignore`. Deleting the directory while the server is stopped removes all history and comments, and leaves your Markdown files alone.

The server listens on `127.0.0.1` only. It has no authentication, so don't put it behind a public proxy.
