# galley

Review Markdown files in the browser while a coding agent edits them.

![A document open in galley, with two comment threads beside it](docs/screenshot.png)

Galley watches a directory and records a revision every time a Markdown file is saved. You read the rendered document, see what changed since your last review, and leave comments on paragraphs. Claude Code or Codex reads the comments over MCP, edits the file, and replies in the thread.

Comments follow their paragraph when the text around it moves or the paragraph itself is reworded. If the paragraph is deleted, the thread is marked outdated and keeps the original quote.

Galley never writes to your Markdown files. It runs on localhost and stores everything in a SQLite database inside the workspace.

## Install

You need [Rust](https://rustup.rs).

```sh
git clone https://github.com/gerlv/galley.git
cd galley
cargo install --path . --locked
```

This gives you a single `galley` binary with the UI built in. rustup installs the right toolchain from `rust-toolchain.toml`.

## Usage

Go to the directory with your Markdown files, connect your agent, and start the server:

```sh
cd ~/projects/book
galley init
galley serve
```

Open http://127.0.0.1:4711, click a paragraph and write a comment.

`galley init` sets up Claude Code. Start `claude` in the same directory and ask it to check Galley for unanswered comments.

For Codex, run `galley init --client codex` and ask it the same.

Claude Code can also have comments pushed to the session as you post them. This is optional and your organization must allow channels:

```sh
galley init --channels
claude --dangerously-load-development-channels server:galley
```

You can also skip `init` and use Galley on its own to read through changes.

Press <kbd>?</kbd> in the browser for keyboard shortcuts.

## Documentation

- [Usage](docs/usage.md): reviewing, shortcuts, command line options, where data is stored
- [Claude Code setup](docs/claude-setup.md)
- [Codex setup](docs/codex-setup.md)
- [HTTP API](API.md)

## Development

```sh
cargo run -- serve path/to/markdown
cargo test
```

Debug builds read `ui/` from disk, so you can edit the frontend and reload the page. There is no frontend build step.

Before sending a change, run:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

## License

[MIT](LICENSE)
