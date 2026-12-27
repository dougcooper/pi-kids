use std::collections::BTreeMap;
#[cfg(target_os = "windows")]
use std::env;
#[cfg(any(target_os = "windows", test))]
use std::fs;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
use std::path::PathBuf;
#[cfg(any(target_os = "windows", test))]
use std::path::Path;
#[cfg(any(target_os = "windows", test))]
use std::time::SystemTime;

use anyhow::{bail, Result};

use crate::policy::McpServerConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCommand {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Resolve the upstream MCP server executable and arguments for a policy server entry.
pub fn resolve_upstream(
    server_name: &str,
    server: &McpServerConfig,
    override_cmd: Option<&str>,
    override_args: &[String],
) -> Result<UpstreamCommand> {
    if let Some(cmd) = override_cmd {
        if !cmd.trim().is_empty() {
            return Ok(UpstreamCommand {
                command: cmd.trim().to_string(),
                args: override_args.to_vec(),
                env: server.env.clone(),
            });
        }
    }

    if !server.command.trim().is_empty() {
        return Ok(UpstreamCommand {
            command: expand_tilde(server.command.trim()),
            args: server.args.clone(),
            env: server.env.clone(),
        });
    }

    match server.discovery.trim() {
        "" => bail!(
            "MCP server '{server_name}' has neither 'command' nor 'discovery' configured in policy.toml"
        ),
        "roblox_studio" => discover_roblox_studio(&server.env),
        other => bail!(
            "MCP server '{server_name}' references unknown discovery adapter '{other}'. Supported built-in adapters: roblox_studio (or set command/args directly)."
        ),
    }
}

fn expand_tilde(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(base) = directories::BaseDirs::new() {
            return base.home_dir().join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

fn discover_roblox_studio(env_map: &BTreeMap<String, String>) -> Result<UpstreamCommand> {
    #[cfg(target_os = "windows")]
    {
        return discover_roblox_studio_windows(env_map);
    }

    #[cfg(target_os = "macos")]
    {
        return discover_roblox_studio_macos(env_map);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = env_map;
        bail!(
            "Roblox Studio built-in MCP auto-discovery is supported natively on Windows and macOS. \
On Linux, set `command` and `args` under [mcp_servers.roblox_studio] in policy.toml (for a bridge/Wine wrapper), \
or switch to another MCP engine / `pi-kids --profile sandbox`."
        );
    }
}

#[cfg(any(target_os = "windows", test))]
pub fn parse_roblox_mcp_bat(contents: &str, local_app_data: Option<&str>) -> Option<(String, Vec<String>)> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('@') && line.to_ascii_lowercase().starts_with("@echo")
        {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("rem ") || lower.starts_with("::") || lower.starts_with("set ") {
            continue;
        }
        if !lower.contains("studiomcp.exe") {
            continue;
        }

        let cleaned = line.trim_start_matches('@').trim();
        let expanded = match local_app_data {
            Some(dir) => replace_case_insensitive(cleaned, "%localappdata%", dir),
            None => cleaned.to_string(),
        };

        // Extract path ending with StudioMCP.exe (handles quoted OR unquoted paths with spaces!)
        let expanded_lower = expanded.to_ascii_lowercase();
        let exe_idx = expanded_lower.find("studiomcp.exe")?;
        let exe_end = exe_idx + "studiomcp.exe".len();

        let prefix = &expanded[..exe_end];
        let mut cmd_path = prefix.trim();
        // Strip leading `call ` or `start ` or quotes
        if let Some(rest) = strip_prefix_ci(cmd_path, "call ") {
            cmd_path = rest.trim();
        }
        cmd_path = cmd_path.trim_matches('"').trim();

        let tail = expanded[exe_end..].trim().trim_start_matches('"').trim();
        let args: Vec<String> = tail
            .split_whitespace()
            .filter(|a| !a.eq_ignore_ascii_case("%*"))
            .map(|a| a.trim_matches('"').to_string())
            .filter(|a| !a.is_empty())
            .collect();

        if !cmd_path.is_empty() {
            return Some((cmd_path.to_string(), args));
        }
    }
    None
}

#[cfg(any(target_os = "windows", test))]
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[cfg(any(target_os = "windows", test))]
fn replace_case_insensitive(input: &str, needle: &str, replacement: &str) -> String {
    let lower_input = input.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(pos) = lower_input[idx..].find(&lower_needle) {
        let abs = idx + pos;
        out.push_str(&input[idx..abs]);
        out.push_str(replacement);
        idx = abs + needle.len();
    }
    out.push_str(&input[idx..]);
    out
}

#[cfg(any(target_os = "windows", test))]
pub fn find_newest_studio_mcp_in_versions(versions_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(versions_dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let candidate = path.join("StudioMCP.exe");
        if candidate.is_file() {
            let mtime = fs::metadata(&candidate)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                best = Some((mtime, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(target_os = "windows")]
fn discover_roblox_studio_windows(env_map: &BTreeMap<String, String>) -> Result<UpstreamCommand> {
    let local_app_data = env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            directories::BaseDirs::new()
                .map(|b| b.data_local_dir().to_string_lossy().to_string())
        });

    let Some(local_app_data) = local_app_data else {
        bail!("Could not determine %LOCALAPPDATA% to locate Roblox Studio MCP.");
    };

    let roblox_dir = PathBuf::from(&local_app_data).join("Roblox");
    let mcp_bat = roblox_dir.join("mcp.bat");

    // Strategy 1: Parse mcp.bat directly (bypasses cmd.exe and fixes spaces-in-username bug!)
    if mcp_bat.is_file() {
        if let Ok(contents) = fs::read_to_string(&mcp_bat) {
            if let Some((exe, args)) = parse_roblox_mcp_bat(&contents, Some(&local_app_data)) {
                if Path::new(&exe).is_file() {
                    return Ok(UpstreamCommand {
                        command: exe,
                        args,
                        env: env_map.clone(),
                    });
                }
            }
        }
    }

    // Strategy 2: Scan %LOCALAPPDATA%\Roblox\Versions\version-*\StudioMCP.exe
    let versions_dir = roblox_dir.join("Versions");
    if let Some(exe) = find_newest_studio_mcp_in_versions(&versions_dir) {
        return Ok(UpstreamCommand {
            command: exe.to_string_lossy().to_string(),
            args: Vec::new(),
            env: env_map.clone(),
        });
    }

    bail!(
        "Could not find Roblox Studio's StudioMCP.exe under {}. \
Make sure Roblox Studio is installed, open a place, and enable: \
Assistant -> Settings (...) -> Manage MCP Servers -> Enable Studio as MCP server.",
        roblox_dir.display()
    );
}

#[cfg(target_os = "macos")]
fn discover_roblox_studio_macos(env_map: &BTreeMap<String, String>) -> Result<UpstreamCommand> {
    let mut candidates = vec![PathBuf::from(
        "/Applications/RobloxStudio.app/Contents/MacOS/StudioMCP",
    )];
    if let Some(base) = directories::BaseDirs::new() {
        candidates.push(
            base.home_dir()
                .join("Applications/RobloxStudio.app/Contents/MacOS/StudioMCP"),
        );
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(UpstreamCommand {
                command: candidate.to_string_lossy().to_string(),
                args: vec!["--stdio".to_string()],
                env: env_map.clone(),
            });
        }
    }

    bail!(
        "Could not find Roblox Studio's StudioMCP binary (checked {}). \
Make sure Roblox Studio is installed and enable: \
Assistant -> Settings (...) -> Manage MCP Servers -> Enable Studio as MCP server.",
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn parses_windows_mcp_bat_with_spaces_in_username() {
        let bat = r#"@echo off
C:\Users\Alex Cooper\AppData\Local\Roblox\Versions\version-abc123\StudioMCP.exe %*
"#;
        let parsed = parse_roblox_mcp_bat(bat, None).unwrap();
        assert_eq!(
            parsed.0,
            r"C:\Users\Alex Cooper\AppData\Local\Roblox\Versions\version-abc123\StudioMCP.exe"
        );
        assert!(parsed.1.is_empty());
    }

    #[test]
    fn parses_quoted_windows_mcp_bat_with_localappdata_and_stdio_arg() {
        let bat = r#"@echo off
"%LOCALAPPDATA%\Roblox\Versions\version-xyz\StudioMCP.exe" --stdio %*
"#;
        let parsed = parse_roblox_mcp_bat(bat, Some(r"C:\Users\Sam Smith\AppData\Local")).unwrap();
        assert_eq!(
            parsed.0,
            r"C:\Users\Sam Smith\AppData\Local\Roblox\Versions\version-xyz\StudioMCP.exe"
        );
        assert_eq!(parsed.1, vec!["--stdio"]);
    }

    #[test]
    fn finds_newest_studio_mcp_in_versions_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let old_dir = tmp.path().join("version-old");
        let new_dir = tmp.path().join("version-new");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&new_dir).unwrap();

        let old_exe = old_dir.join("StudioMCP.exe");
        fs::write(&old_exe, b"old").unwrap();
        thread::sleep(Duration::from_millis(20));
        let new_exe = new_dir.join("StudioMCP.exe");
        fs::write(&new_exe, b"new").unwrap();

        let found = find_newest_studio_mcp_in_versions(tmp.path()).unwrap();
        assert_eq!(found, new_exe);
    }

    #[test]
    fn explicit_command_wins_over_discovery() {
        let cfg = McpServerConfig {
            discovery: "roblox_studio".into(),
            command: "/usr/local/bin/godot-mcp".into(),
            args: vec!["--stdio".into()],
            ..Default::default()
        };
        let resolved = resolve_upstream("godot", &cfg, None, &[]).unwrap();
        assert_eq!(resolved.command, "/usr/local/bin/godot-mcp");
        assert_eq!(resolved.args, vec!["--stdio"]);
    }
}
