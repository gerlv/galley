pub mod anchor;
pub mod blocks;
pub mod init;
pub mod mcp;
pub mod server;
pub mod store;
pub mod types;
pub mod watcher;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Client {
    Claude,
    Codex,
}
