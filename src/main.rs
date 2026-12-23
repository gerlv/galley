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
    /// Serve Galley tools over stdio.
    Mcp {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "claude")]
        client: Client,
        /// Push new comments through Claude Code channels.
        #[arg(long)]
        channels: bool,
    },
    /// Install the Galley skill and register the MCP server in a workspace.
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "claude")]
        client: Client,
        /// Register the MCP server with Claude Code channel push.
        #[arg(long)]
        channels: bool,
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
    if let Cmd::Mcp {
        client: Client::Codex,
        channels: true,
        ..
    }
    | Cmd::Init {
        client: Client::Codex,
        channels: true,
        ..
    } = cli.cmd
    {
        anyhow::bail!("--channels works only with --client claude");
    }
    match cli.cmd {
        Cmd::Serve { dir, port } => galley::server::run(dir, port).await,
        Cmd::Mcp {
            dir,
            client,
            channels,
        } => {
            let _ = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .try_init();
            galley::mcp::run_for(dir, client, channels).await
        }
        Cmd::Init {
            dir,
            user,
            force,
            client,
            channels,
        } => galley::init::run_for(&dir, user, force, client, channels),
    }
}
