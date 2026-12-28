use std::collections::BTreeMap;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use inquire::{Confirm, MultiSelect};

use crate::cli::McpCommand;
use crate::mcp_proxy;
use crate::paths::AppPaths;
use crate::policy::{McpServerConfig, Policy, ResolvedPolicy};

pub fn run_mcp_cmd(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    cmd: McpCommand,
) -> Result<()> {
    match cmd {
        McpCommand::List => list_servers(paths, explicit_policy, explicit_profile),
        McpCommand::Get { name } => get_server(paths, explicit_policy, explicit_profile, &name),
        McpCommand::Add {
            name,
            discovery,
            description,
            env,
            allow_tool,
            block_tool,
            allow_all_tools,
            max_calls_per_minute,
            guard,
            command_and_args,
        } => add_server(
            paths,
            explicit_policy,
            explicit_profile,
            AddServerParams {
                name,
                discovery,
                description,
                env,
                allow_tool,
                block_tool,
                allow_all_tools,
                max_calls_per_minute,
                guard,
                command_and_args,
            },
        ),
        McpCommand::Remove { name } => {
            remove_server(paths, explicit_policy, explicit_profile, &name)
        }
        McpCommand::Enable { name } => {
            set_server_enabled(paths, explicit_policy, explicit_profile, &name, true)
        }
        McpCommand::Disable { name } => {
            set_server_enabled(paths, explicit_policy, explicit_profile, &name, false)
        }
        McpCommand::Test { name } => {
            test_servers(paths, explicit_policy, explicit_profile, name.as_deref())
        }
    }
}

struct AddServerParams {
    name: String,
    discovery: Option<String>,
    description: Option<String>,
    env: Vec<String>,
    allow_tool: Vec<String>,
    block_tool: Vec<String>,
    allow_all_tools: bool,
    max_calls_per_minute: Option<u32>,
    guard: Vec<String>,
    command_and_args: Vec<String>,
}

/// Resolve the active policy and the writable TOML file path for edits.
/// If the active profile is currently an uncustomized built-in preset, materializes
/// `<data_dir>/profiles/<name>.toml` so changes persist cleanly.
fn resolve_editable_policy(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
) -> Result<(ResolvedPolicy, PathBuf)> {
    let resolved = Policy::resolve(paths, explicit_policy, explicit_profile)?;
    let target_path = if let Some(src) = &resolved.source_path {
        src.clone()
    } else {
        fs::create_dir_all(&paths.profiles_dir)?;
        paths.profile_policy_path(&resolved.policy.profile.name)
    };
    Ok((resolved, target_path))
}

fn save_policy(path: &std::path::Path, policy: &Policy) -> Result<()> {
    policy.validate()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = toml::to_string_pretty(policy)?;
    fs::write(path, serialized).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

fn validate_server_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        bail!("invalid MCP server name '{name}': use only letters, digits, '_', or '-'");
    }
    Ok(())
}

fn parse_env_pairs(raw: &[String]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for item in raw {
        let Some((k, v)) = item.split_once('=') else {
            bail!("invalid --env '{item}': expected KEY=VALUE");
        };
        let key = k.trim();
        if key.is_empty() {
            bail!("invalid --env '{item}': key cannot be empty");
        }
        map.insert(key.to_string(), v.to_string());
    }
    Ok(map)
}

fn format_target(cfg: &McpServerConfig) -> String {
    if !cfg.command.trim().is_empty() {
        if cfg.args.is_empty() {
            cfg.command.clone()
        } else {
            format!("{} {}", cfg.command, cfg.args.join(" "))
        }
    } else if !cfg.discovery.trim().is_empty() {
        format!("discovery:{}", cfg.discovery)
    } else {
        "(unconfigured)".to_string()
    }
}

fn list_servers(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
) -> Result<()> {
    let resolved = Policy::resolve(paths, explicit_policy, explicit_profile)?;
    let policy = &resolved.policy;

    println!(
        "MCP servers for profile '{}' ({}):",
        policy.profile.name, resolved.source_label
    );
    println!();

    if policy.mcp_servers.is_empty() {
        println!("  (no MCP servers configured)");
    } else {
        println!(
            "  {:<18} {:<10} {:<14} {}",
            "NAME", "STATUS", "TOOLS POLICY", "COMMAND / DISCOVERY"
        );
        println!("  {}", "-".repeat(74));
        for (name, cfg) in &policy.mcp_servers {
            let status = if cfg.enabled { "enabled" } else { "disabled" };
            let tool_policy = if cfg.allow_unknown_tools {
                if cfg.blocked_tools.is_empty() {
                    "allow-all".to_string()
                } else {
                    format!("all (-{} blk)", cfg.blocked_tools.len())
                }
            } else {
                format!("{} allowed", cfg.allowed_tools.len())
            };
            println!(
                "  {:<18} {:<10} {:<14} {}",
                name,
                status,
                tool_policy,
                format_target(cfg)
            );
        }
    }

    if !policy.cli_tools.is_empty() {
        println!();
        println!("Allowlisted local CLI tools ([cli_tools]):");
        for (name, cfg) in &policy.cli_tools {
            let status = if cfg.enabled { "enabled" } else { "disabled" };
            println!("  - {name} [{status}]: {} {:?}", cfg.command, cfg.fixed_args);
        }
    }

    println!();
    println!("Commands:");
    println!("  pi-kids mcp add <name> -- <cmd> [args...]  Add a stdio MCP server");
    println!("  pi-kids mcp get <name>                     Show server config & allowlist");
    println!("  pi-kids mcp enable|disable <name>          Toggle a server on/off");
    println!("  pi-kids mcp remove <name>                  Remove a server from this profile");
    println!("  pi-kids mcp test [name]                    Probe upstream tools/list live");
    Ok(())
}

fn get_server(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    name: &str,
) -> Result<()> {
    let resolved = Policy::resolve(paths, explicit_policy, explicit_profile)?;
    let Some(cfg) = resolved.policy.mcp_servers.get(name) else {
        bail!(
            "MCP server '{}' not found in profile '{}'. Run `pi-kids mcp list` to see configured servers.",
            name,
            resolved.policy.profile.name
        );
    };

    println!("Profile              : {} ({})", resolved.policy.profile.name, resolved.source_label);
    println!("Server               : {name}");
    println!("Enabled              : {}", cfg.enabled);
    if !cfg.description.is_empty() {
        println!("Description          : {}", cfg.description);
    }
    if !cfg.discovery.is_empty() {
        println!("Discovery            : {}", cfg.discovery);
    }
    if !cfg.command.is_empty() {
        println!("Command              : {}", cfg.command);
        println!("Args                 : {:?}", cfg.args);
    }
    if !cfg.env.is_empty() {
        let keys: Vec<&String> = cfg.env.keys().collect();
        println!("Env keys             : {:?}", keys);
    }
    println!("Allow unknown tools  : {}", cfg.allow_unknown_tools);
    println!("Max calls / minute   : {}", cfg.max_calls_per_minute);
    println!("Content guards       : {:?}", cfg.content_guards);
    println!("Allowed tools ({:>2})   : {:?}", cfg.allowed_tools.len(), cfg.allowed_tools);
    println!("Blocked tools ({:>2})   : {:?}", cfg.blocked_tools.len(), cfg.blocked_tools);
    if !cfg.custom_deny_patterns.is_empty() {
        println!("Custom deny patterns : {:?}", cfg.custom_deny_patterns);
    }
    Ok(())
}

fn add_server(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    params: AddServerParams,
) -> Result<()> {
    validate_server_name(&params.name)?;

    let (mut resolved, target_path) =
        resolve_editable_policy(paths, explicit_policy, explicit_profile)?;

    let discovery = params.discovery.unwrap_or_default().trim().to_string();
    let (command, args) = if let Some((first, rest)) = params.command_and_args.split_first() {
        (first.clone(), rest.to_vec())
    } else {
        (String::new(), Vec::new())
    };

    if command.is_empty() && discovery.is_empty() {
        bail!(
            "missing MCP server command. Pass `-- <command> [args...]` (for example: \
`pi-kids mcp add {name} -- npx -y @modelcontextprotocol/server-memory`) or `--discovery <adapter>`.",
            name = params.name
        );
    }

    let env = parse_env_pairs(&params.env)?;
    let mut cfg = McpServerConfig {
        enabled: true,
        description: params.description.unwrap_or_default(),
        discovery,
        command,
        args,
        env,
        allow_unknown_tools: params.allow_all_tools,
        max_calls_per_minute: params.max_calls_per_minute.unwrap_or(60),
        content_guards: params.guard,
        allowed_tools: params.allow_tool,
        blocked_tools: params.block_tool,
        custom_deny_patterns: Vec::new(),
    };

    // If neither --allow-tool nor --allow-all-tools was passed in an interactive terminal,
    // probe the MCP server so the parent can pick safe tools with a checklist.
    if !cfg.allow_unknown_tools && cfg.allowed_tools.is_empty() && io::stdin().is_terminal() {
        println!(
            "Probing '{}' ({}) to discover available tools...",
            params.name,
            format_target(&cfg)
        );
        let mut probe_cfg = cfg.clone();
        probe_cfg.allow_unknown_tools = true;
        match mcp_proxy::probe_upstream(&params.name, &probe_cfg) {
            Ok(summary) if !summary.allowed_tools.is_empty() => {
                println!(
                    "Found {} tool(s) on '{}'.",
                    summary.allowed_tools.len(),
                    params.name
                );
                let defaults: Vec<usize> = (0..summary.allowed_tools.len()).collect();
                if let Ok(picked) = MultiSelect::new(
                    "Select tools to allow (Space to toggle, Enter to confirm):",
                    summary.allowed_tools,
                )
                .with_default(&defaults)
                .prompt()
                {
                    cfg.allowed_tools = picked;
                }
            }
            Ok(_) => {
                println!("[WARN] Server responded with 0 tools.");
            }
            Err(err) => {
                println!("[WARN] Could not probe tools live ({err}).");
                if Confirm::new(
                    "Allow all tools from this server for now? (No = keep strict empty allowlist until edited)",
                )
                .with_default(false)
                .prompt()
                .unwrap_or(false)
                {
                    cfg.allow_unknown_tools = true;
                }
            }
        }
    }

    let replaced = resolved
        .policy
        .mcp_servers
        .insert(params.name.clone(), cfg.clone())
        .is_some();

    save_policy(&target_path, &resolved.policy)?;

    println!(
        "[OK] {} MCP server '{}' in profile '{}' ({})",
        if replaced { "Updated" } else { "Added" },
        params.name,
        resolved.policy.profile.name,
        target_path.display()
    );
    if !cfg.allow_unknown_tools && cfg.allowed_tools.is_empty() {
        println!(
            "[NOTE] Strict safety mode: no tools are allowed yet for '{}'. \
Re-run with `--allow-tool <name>` / `--allow-all-tools`, or edit `allowed_tools` in {}.",
            params.name,
            target_path.display()
        );
    }
    Ok(())
}

fn remove_server(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    name: &str,
) -> Result<()> {
    let (mut resolved, target_path) =
        resolve_editable_policy(paths, explicit_policy, explicit_profile)?;

    if resolved.policy.mcp_servers.remove(name).is_none() {
        bail!(
            "MCP server '{}' not found in profile '{}'.",
            name,
            resolved.policy.profile.name
        );
    }

    save_policy(&target_path, &resolved.policy)?;
    println!(
        "[OK] Removed MCP server '{}' from profile '{}' ({})",
        name,
        resolved.policy.profile.name,
        target_path.display()
    );
    Ok(())
}

fn set_server_enabled(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    name: &str,
    enabled: bool,
) -> Result<()> {
    let (mut resolved, target_path) =
        resolve_editable_policy(paths, explicit_policy, explicit_profile)?;

    let Some(cfg) = resolved.policy.mcp_servers.get_mut(name) else {
        bail!(
            "MCP server '{}' not found in profile '{}'.",
            name,
            resolved.policy.profile.name
        );
    };
    cfg.enabled = enabled;

    save_policy(&target_path, &resolved.policy)?;
    println!(
        "[OK] {} MCP server '{}' in profile '{}' ({})",
        if enabled { "Enabled" } else { "Disabled" },
        name,
        resolved.policy.profile.name,
        target_path.display()
    );
    Ok(())
}

fn test_servers(
    paths: &AppPaths,
    explicit_policy: Option<&std::path::Path>,
    explicit_profile: Option<&str>,
    target_name: Option<&str>,
) -> Result<()> {
    let resolved = Policy::resolve(paths, explicit_policy, explicit_profile)?;
    let policy = &resolved.policy;

    let targets: Vec<(&str, &McpServerConfig)> = if let Some(name) = target_name {
        let Some(cfg) = policy.mcp_servers.get(name) else {
            bail!(
                "MCP server '{}' not found in profile '{}'.",
                name,
                policy.profile.name
            );
        };
        vec![(name, cfg)]
    } else {
        policy.enabled_mcp_servers()
    };

    if targets.is_empty() {
        println!(
            "No enabled MCP servers to test in profile '{}'.",
            policy.profile.name
        );
        return Ok(());
    }

    let mut failures = 0usize;
    for (name, cfg) in targets {
        println!("Testing MCP server '{name}' ({})...", format_target(cfg));
        match mcp_proxy::probe_upstream(name, cfg) {
            Ok(summary) => {
                println!(
                    "  [OK] {} upstream tool(s): {} allowed, {} filtered out",
                    summary.total_upstream_tools,
                    summary.allowed_tools.len(),
                    summary.filtered_out_tools.len()
                );
                if !summary.allowed_tools.is_empty() {
                    println!("       Allowed : {}", summary.allowed_tools.join(", "));
                }
                if !summary.filtered_out_tools.is_empty() {
                    println!("       Blocked : {}", summary.filtered_out_tools.join(", "));
                }
            }
            Err(err) => {
                println!("  [FAIL] {err}");
                failures += 1;
            }
        }
    }

    if failures > 0 {
        bail!("{failures} MCP server check(s) failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_add_disable_enable_remove_roundtrip_on_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let paths = AppPaths::from_root(root.clone(), None, root.join("workspace"));

        // Add a server to the built-in "sandbox" profile (materializes profiles/sandbox.toml)
        run_mcp_cmd(
            &paths,
            None,
            Some("sandbox"),
            McpCommand::Add {
                name: "memory".into(),
                discovery: None,
                description: Some("Local memory server".into()),
                env: vec!["MEMORY_MODE=safe".into()],
                allow_tool: vec!["read_graph".into(), "create_entities".into()],
                block_tool: vec!["delete_entities".into()],
                allow_all_tools: false,
                max_calls_per_minute: Some(30),
                guard: vec![],
                command_and_args: vec![
                    "npx".into(),
                    "-y".into(),
                    "@modelcontextprotocol/server-memory".into(),
                ],
            },
        )
        .unwrap();

        let profile_path = paths.profile_policy_path("sandbox");
        assert!(profile_path.is_file());

        let loaded = Policy::load_file(&profile_path).unwrap();
        let srv = loaded.mcp_servers.get("memory").unwrap();
        assert!(srv.enabled);
        assert_eq!(srv.command, "npx");
        assert_eq!(srv.args, vec!["-y", "@modelcontextprotocol/server-memory"]);
        assert_eq!(srv.env.get("MEMORY_MODE").map(String::as_str), Some("safe"));
        assert_eq!(srv.max_calls_per_minute, 30);
        assert!(srv.is_tool_allowed("read_graph"));
        assert!(!srv.is_tool_allowed("delete_entities"));

        // Disable
        run_mcp_cmd(
            &paths,
            None,
            Some("sandbox"),
            McpCommand::Disable {
                name: "memory".into(),
            },
        )
        .unwrap();
        assert!(
            !Policy::load_file(&profile_path)
                .unwrap()
                .mcp_servers
                .get("memory")
                .unwrap()
                .enabled
        );

        // Enable
        run_mcp_cmd(
            &paths,
            None,
            Some("sandbox"),
            McpCommand::Enable {
                name: "memory".into(),
            },
        )
        .unwrap();
        assert!(
            Policy::load_file(&profile_path)
                .unwrap()
                .mcp_servers
                .get("memory")
                .unwrap()
                .enabled
        );

        // Remove
        run_mcp_cmd(
            &paths,
            None,
            Some("sandbox"),
            McpCommand::Remove {
                name: "memory".into(),
            },
        )
        .unwrap();
        assert!(
            !Policy::load_file(&profile_path)
                .unwrap()
                .mcp_servers
                .contains_key("memory")
        );
    }
}
