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
    /// Run the stdio JSON-RPC 2.0 MCP safety proxy for a configured server (internal)
    #[command(hide = true)]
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

    /// Run the built-in stdio MCP server for allowlisted `[cli_tools.<name>]` entries (internal)
    #[command(hide = true)]
    CliMcp,

    /// Manage MCP servers for the active (or --profile) profile (list, add, remove, enable, disable, test)
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },

    /// Store, retrieve, or delete secrets in the OS keychain (used by Pi's `!command` auth lookup)
    Secret {
        #[command(subcommand)]
        command: SecretCommand,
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

    /// Manage game-dev profiles (list, add custom profiles, and select the default)
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },

    /// List configured custom endpoint models or query an OpenAI-compatible `/models` endpoint
    Models {
        /// OpenAI-compatible base URL to query (e.g. http://localhost:11434/v1)
        #[arg(long)]
        base_url: Option<String>,

        /// Optional API key (or $ENV_VAR) when using --base-url
        #[arg(long)]
        api_key: Option<String>,

        /// Query configured custom endpoints live via GET <baseUrl>/models
        #[arg(long)]
        refresh: bool,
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

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// List available built-in and custom profiles and show the current default
    List,

    /// Create a new editable profile template in <data_dir>/profiles/<name>.toml and open it in your default editor
    Add {
        /// Profile name (letters, digits, '_', or '-')
        name: String,

        /// Starting template: built-in preset ("sandbox" or "roblox") or existing profile name
        #[arg(long, default_value = "sandbox")]
        from: String,

        /// Immediately set the newly created profile as the default
        #[arg(long)]
        set_default: bool,

        /// Create the profile file without opening it in an editor
        #[arg(long)]
        no_edit: bool,
    },

    /// Select which profile `pi-kids` launches by default
    Use {
        /// Profile name to set as default (built-in or custom)
        name: String,
    },

    /// Edit a profile in your default text editor ($VISUAL / $EDITOR / OS default)
    Edit {
        /// Optional profile name (defaults to the active default profile)
        name: Option<String>,
    },

    /// Delete a custom profile (or reset a customized built-in preset)
    #[command(visible_alias = "remove", alias = "rm")]
    Delete {
        /// Profile name to delete
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SecretCommand {
    /// Prompt (masked) and store a secret in the OS keychain
    Set {
        /// Secret key name (e.g. provider:anthropic or endpoint:omarchy)
        name: String,
    },

    /// Print a stored secret from the OS keychain to stdout (for Pi `!command` auth)
    Get {
        /// Secret key name
        name: String,
    },

    /// Delete a stored secret from the OS keychain
    Delete {
        /// Secret key name
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// List configured MCP servers and CLI tools for the active profile
    List,

    /// Show full configuration and tool allowlist for a specific MCP server
    Get {
        /// Server name
        name: String,
    },

    /// Add or update an MCP server in the active profile (e.g. `pi-kids mcp add foo -- npx ...`)
    Add {
        /// Short server name (letters, digits, '_', or '-')
        name: String,

        /// Built-in discovery adapter (e.g. "roblox_studio") instead of an explicit command
        #[arg(long)]
        discovery: Option<String>,

        /// Human-readable description of this MCP server
        #[arg(long)]
        description: Option<String>,

        /// Environment variable passed to the server as KEY=VALUE (repeatable)
        #[arg(short = 'e', long = "env")]
        env: Vec<String>,

        /// Allow a specific tool name or glob pattern (repeatable)
        #[arg(long = "allow-tool")]
        allow_tool: Vec<String>,

        /// Block a specific tool name or glob pattern (repeatable)
        #[arg(long = "block-tool")]
        block_tool: Vec<String>,

        /// Allow all tools exposed by this server (sets allow_unknown_tools = true)
        #[arg(long)]
        allow_all_tools: bool,

        /// Rate limit in tool calls per minute (0 = unlimited, default: 60)
        #[arg(long)]
        max_calls_per_minute: Option<u32>,

        /// Content guard to enable (e.g. "luau", repeatable)
        #[arg(long = "guard")]
        guard: Vec<String>,

        /// Server executable and arguments after `--` (e.g. `-- npx -y @scope/mcp-server`)
        #[arg(last = true)]
        command_and_args: Vec<String>,
    },

    /// Remove an MCP server from the active profile
    Remove {
        /// Server name
        name: String,
    },

    /// Enable an existing MCP server in the active profile
    Enable {
        /// Server name
        name: String,
    },

    /// Disable an existing MCP server without deleting its config
    Disable {
        /// Server name
        name: String,
    },

    /// Probe one (or all enabled) MCP server(s) live via initialize + tools/list
    Test {
        /// Optional server name (defaults to all enabled servers in the active profile)
        name: Option<String>,
    },
}
