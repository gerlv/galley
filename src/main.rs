use clap::{Parser, Subcommand};
use galley::Client;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "galley", about = "Review markdown files that agents edit")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Watch a workspace and serve the review UI.
    Serve {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long, default_value_t = 4711)]
        port: u16,
    },
    /// Serve Galley tools over stdio, with channel push for Claude Code.
    Mcp {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "claude")]
        client: Client,
    },
    /// Install the Galley skill and register the MCP server in a workspace.
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "claude")]
        client: Client,
        /// Install only the skill, user-wide for the selected client.
        #[arg(long)]
        user: bool,
        /// Overwrite an installed skill written by an older galley.
        #[arg(long)]
        force: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve { dir, port } => galley::server::run(dir, port).await,
        Cmd::Mcp { dir, client } => {
            let _ = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .try_init();
            galley::mcp::run_for(dir, client).await
        }
        Cmd::Init {
            dir,
            user,
            force,
            client,
        } => galley::init::run_for(&dir, user, force, client),
    }
}
