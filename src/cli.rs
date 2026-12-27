use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "pi-kids",
    version,
    about = "Safe, profile-driven Rust harness and MCP safety proxy wrapping pi-rust for kid-friendly game development"
)]
pub struct Cli {
    /// Named profile preset or custom profile in <data_dir>/profiles/<name>.toml
    #[arg(long, global = true)]
    pub profile: Option<String>,

    /// Explicit path to a policy.toml file (overrides --profile and default policy.toml)
    #[arg(long, global = true)]
    pub policy: Option<PathBuf>,

    /// Print resolved launch configuration and provisioned agent-dir without starting Pi
    #[arg(long)]
    pub dry_run: bool,

    /// Extra arguments passed after `--` (e.g. an initial prompt)
    #[arg(last = true)]
    pub extra_args: Vec<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Launch Pi in locked-down Pi Kids mode (default when no subcommand is given)
    Launch {
        /// Print resolved launch configuration without spawning Pi
        #[arg(long)]
        dry_run: bool,

        /// Extra arguments forwarded to Pi
        #[arg(last = true)]
        extra_args: Vec<String>,
    },

    /// Run the stdio JSON-RPC 2.0 MCP safety proxy for a configured server
    McpProxy {
        /// Server name under [mcp_servers.<name>] in policy.toml
        #[arg(long)]
        server: String,

        /// Override upstream MCP server command (primarily for testing/custom bridges)
        #[arg(long)]
        upstream: Option<String>,

        /// Additional arguments for --upstream
        #[arg(long = "upstream-arg", allow_hyphen_values = true)]
        upstream_args: Vec<String>,
    },

    /// Interactive parent setup wizard (installs pi-rust if missing, configures policy, auth, sandbox, and optional OS shortcut)
    Setup {
        /// Skip interactive prompts and write defaults only
        #[arg(long)]
        non_interactive: bool,

        /// Skip automatic installation of pi-rust if not found
        #[arg(long)]
        skip_pi_install: bool,

        /// Create a native desktop/app launcher shortcut (Windows Terminal .lnk, macOS .command, Linux .desktop)
        #[arg(long)]
        create_shortcut: bool,
    },

    /// Run health checks across Pi, policy, sandbox, and every enabled MCP server
    Doctor {
        /// Skip live MCP initialize/tools/list handshake probes
        #[arg(long)]
        skip_mcp_probe: bool,
    },

    /// Display recent MCP tool calls and blocked attempts from the parent audit log
    Logs {
        /// Number of days of logs to inspect (default: 7)
        #[arg(long, default_value_t = 7)]
        days: u32,

        /// Filter to a specific MCP server name
        #[arg(long)]
        server: Option<String>,

        /// Show only blocked tool calls
        #[arg(long)]
        blocked_only: bool,

        /// Maximum number of most recent entries to print
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}
