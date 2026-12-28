use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::cli::ProfileCommand;
use crate::paths::AppPaths;
use crate::policy::{self, CliToolConfig, McpServerConfig, Policy};
use crate::profiles;

pub fn run_profile(paths: &AppPaths, cmd: ProfileCommand) -> Result<()> {
    match cmd {
        ProfileCommand::List => list_profiles(paths),
        ProfileCommand::Add {
            name,
            from,
            set_default,
            no_edit,
        } => add_profile(paths, &name, &from, set_default, no_edit),
        ProfileCommand::Use { name } => use_profile(paths, &name),
        ProfileCommand::Edit { name } => edit_profile(paths, name.as_deref()),
        ProfileCommand::Delete { name } => delete_profile(paths, &name),
    }
}

fn validate_profile_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        bail!("invalid profile name '{name}': use only letters, digits, '_', or '-'");
    }
    Ok(())
}

fn active_default_name(paths: &AppPaths) -> String {
    if let Some(name) = policy::read_default_profile(paths) {
        return name;
    }
    if paths.default_policy_file.exists() {
        if let Ok(p) = Policy::load_file(&paths.default_policy_file) {
            return p.profile.name;
        }
    }
    profiles::DEFAULT_PROFILE.to_string()
}

fn list_profiles(paths: &AppPaths) -> Result<()> {
    let mut names = BTreeSet::new();
    for &b in profiles::BUILTIN_PROFILES {
        names.insert(b.to_string());
    }
    if let Ok(entries) = fs::read_dir(&paths.profiles_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    names.insert(stem.to_string());
                }
            }
        }
    }

    let default_name = active_default_name(paths);
    println!("Available Pi Kids profiles (* = current default):");
    println!();
    println!(
        "  {:<2} {:<14} {:<13} {:<18} {}",
        "", "NAME", "HOST FILES", "MCP SERVERS", "PATH"
    );
    println!("  {}", "-".repeat(86));

    for name in names {
        let custom_file = paths.profile_policy_path(&name);
        let path_col = if custom_file.is_file() {
            custom_file.display().to_string()
        } else {
            "(built-in preset)".to_string()
        };
        let marker = if name == default_name { "*" } else { " " };

        match Policy::resolve_named_profile(paths, &name) {
            Ok(resolved) => {
                let servers: Vec<&str> = resolved
                    .policy
                    .enabled_mcp_servers()
                    .into_iter()
                    .map(|(s, _)| s)
                    .collect();
                let server_str = if servers.is_empty() {
                    "(none)".to_string()
                } else {
                    servers.join(", ")
                };
                println!(
                    "  {:<2} {:<14} {:<13} {:<18} {}",
                    marker,
                    name,
                    resolved.policy.host.filesystem_mode.as_str(),
                    server_str,
                    path_col
                );
            }
            Err(err) => {
                println!(
                    "  {:<2} {:<14} ERROR: {} ({})",
                    marker, name, err, path_col
                );
            }
        }
    }

    println!();
    println!("Commands:");
    println!("  pi-kids profile use <name>                 Switch the default profile");
    println!("  pi-kids profile add <name> --from <preset> Create an editable custom profile");
    println!("  pi-kids profile edit [name]                Open a profile in your default editor");
    println!("  pi-kids profile delete <name>              Delete a custom profile (or reset a preset)");
    println!("  pi-kids --profile <name>                   Launch a profile one time");
    Ok(())
}

fn add_profile(
    paths: &AppPaths,
    name: &str,
    from: &str,
    set_default: bool,
    no_edit: bool,
) -> Result<()> {
    validate_profile_name(name)?;
    fs::create_dir_all(&paths.profiles_dir)?;

    let target_path = paths.profile_policy_path(name);
    if target_path.exists() {
        bail!(
            "profile '{}' already exists at {}",
            name,
            target_path.display()
        );
    }

    let mut base_policy = Policy::resolve_named_profile(paths, from)?.policy;
    base_policy.profile.name = name.to_string();
    if name != from {
        base_policy.profile.title = format!("Pi Kids — {name}");
    }

    let serialized = render_profile_template(&base_policy)?;
    fs::write(&target_path, serialized)
        .with_context(|| format!("failed to write {}", target_path.display()))?;

    println!("[OK] Created profile '{name}' from '{from}':");
    println!("     {}", target_path.display());

    if set_default {
        policy::write_default_profile(paths, name)?;
        println!("[OK] Set '{name}' as the default profile.");
    }

    if !no_edit && io::stdin().is_terminal() {
        open_in_editor_and_validate(&target_path, name)?;
    }

    if !set_default {
        println!();
        println!("Tip: Run `pi-kids profile use {name}` to make it the default, or `pi-kids --profile {name}` to launch it once.");
    }

    Ok(())
}

/// Render a TOML template for a newly created profile from the actual `Policy` /
/// `McpServerConfig` / `CliToolConfig` structs so defaults and field names stay in sync.
fn render_profile_template(policy: &Policy) -> Result<String> {
    #[derive(Serialize)]
    struct ExampleMcpSection {
        mcp_servers: BTreeMap<String, McpServerConfig>,
    }

    #[derive(Serialize)]
    struct ExampleCliSection {
        cli_tools: BTreeMap<String, CliToolConfig>,
    }

    let mut out = String::from("# Pi Kids profile (manage MCP servers via `pi-kids mcp` or edit directly)\n\n");
    out.push_str(&toml::to_string_pretty(policy)?);

    if policy.mcp_servers.is_empty() {
        let mut mcp_servers = BTreeMap::new();
        mcp_servers.insert("example_server".to_string(), McpServerConfig::default());
        let rendered = toml::to_string_pretty(&ExampleMcpSection { mcp_servers })?;
        out.push_str("\n# Optional MCP server block (uncomment and fill in command/args/allowed_tools):\n");
        out.push_str(&comment_out_toml(&rendered));
    }

    if policy.cli_tools.is_empty() {
        let mut cli_tools = BTreeMap::new();
        cli_tools.insert("example_tool".to_string(), CliToolConfig::default());
        let rendered = toml::to_string_pretty(&ExampleCliSection { cli_tools })?;
        out.push_str("\n# Optional allowlisted local CLI tool (uncomment and fill in command):\n");
        out.push_str(&comment_out_toml(&rendered));
    }

    Ok(out)
}

fn comment_out_toml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 64);
    for line in raw.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn use_profile(paths: &AppPaths, name: &str) -> Result<()> {
    validate_profile_name(name)?;
    let resolved = Policy::resolve_named_profile(paths, name)?;
    policy::write_default_profile(paths, name)?;
    println!(
        "[OK] Default profile is now '{}' ({}).",
        name, resolved.source_label
    );
    Ok(())
}

fn edit_profile(paths: &AppPaths, name: Option<&str>) -> Result<()> {
    let target = name
        .map(|s| s.to_string())
        .unwrap_or_else(|| active_default_name(paths));
    validate_profile_name(&target)?;

    fs::create_dir_all(&paths.profiles_dir)?;
    let target_path = paths.profile_policy_path(&target);

    if !target_path.is_file() {
        if let Some(preset) = profiles::builtin_profile_toml(&target) {
            fs::write(&target_path, preset)
                .with_context(|| format!("failed to write {}", target_path.display()))?;
            println!(
                "[OK] Created editable copy of built-in preset '{target}' at {}",
                target_path.display()
            );
        } else {
            bail!(
                "profile '{target}' not found. Create it first with `pi-kids profile add {target}`."
            );
        }
    }

    open_in_editor_and_validate(&target_path, &target)
}

fn open_in_editor_and_validate(target_path: &Path, profile_name: &str) -> Result<()> {
    let (editor_prog, editor_args) = resolve_editor_command(target_path);
    println!(
        "Opening {} with {}...",
        target_path.display(),
        editor_prog
    );

    let status = Command::new(&editor_prog)
        .args(&editor_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| {
            format!(
                "failed to launch editor '{}'. Set $EDITOR or edit {} directly.",
                editor_prog,
                target_path.display()
            )
        })?;

    if !status.success() {
        bail!("editor '{}' exited with {status}", editor_prog);
    }

    match Policy::load_file(target_path) {
        Ok(_) => {
            println!("[OK] Profile '{profile_name}' validated cleanly.");
        }
        Err(err) => {
            println!("[WARN] Profile '{profile_name}' has a configuration error: {err:#}");
            println!(
                "       Re-run `pi-kids profile edit {profile_name}` to fix {}",
                target_path.display()
            );
        }
    }
    Ok(())
}

/// Resolve the user's preferred text editor command and arguments for opening `file`.
/// Precedence: `$VISUAL` -> `$EDITOR` -> OS default (`open -t -W` on macOS, `notepad.exe` on Windows,
/// `nano`/`vi` on Linux or SSH sessions).
fn resolve_editor_command(file: &Path) -> (String, Vec<String>) {
    for var in ["VISUAL", "EDITOR"] {
        if let Ok(raw) = env::var(var) {
            let parts = split_editor_words(&raw);
            if let Some((prog, rest)) = parts.split_first() {
                let mut args = rest.to_vec();
                args.push(file.to_string_lossy().to_string());
                return (prog.clone(), args);
            }
        }
    }

    let file_str = file.to_string_lossy().to_string();

    #[cfg(target_os = "macos")]
    {
        if env::var_os("SSH_TTY").is_none() && env::var_os("SSH_CONNECTION").is_none() {
            return (
                "open".to_string(),
                vec!["-t".to_string(), "-W".to_string(), file_str],
            );
        }
        return ("nano".to_string(), vec![file_str]);
    }

    #[cfg(target_os = "windows")]
    {
        return ("notepad.exe".to_string(), vec![file_str]);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for candidate in ["nano", "vi"] {
            if command_in_path(candidate) {
                return (candidate.to_string(), vec![file_str]);
            }
        }
        ("vi".to_string(), vec![file_str])
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn command_in_path(name: &str) -> bool {
    env::var_os("PATH")
        .map(|paths| env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
        .unwrap_or(false)
}

/// Split an `$EDITOR` / `$VISUAL` string (e.g. `code --wait` or `"/Applications/My Editor" -w`)
/// into argv tokens without invoking a shell.
fn split_editor_words(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn delete_profile(paths: &AppPaths, name: &str) -> Result<()> {
    validate_profile_name(name)?;
    let target_path = paths.profile_policy_path(name);
    let is_builtin = profiles::builtin_profile_toml(name).is_some();

    if !target_path.is_file() {
        if is_builtin {
            bail!(
                "profile '{name}' is a built-in preset with no custom file on disk to delete ({}).",
                target_path.display()
            );
        }
        bail!(
            "profile '{name}' not found at {}. Run `pi-kids profile list` to see available profiles.",
            target_path.display()
        );
    }

    fs::remove_file(&target_path)
        .with_context(|| format!("failed to remove {}", target_path.display()))?;

    if is_builtin {
        println!(
            "[OK] Deleted custom overrides for built-in preset '{name}' ({}); reverted to built-in defaults.",
            target_path.display()
        );
    } else {
        println!(
            "[OK] Deleted custom profile '{name}' ({}).",
            target_path.display()
        );
        if policy::read_default_profile(paths).as_deref() == Some(name) {
            policy::write_default_profile(paths, profiles::DEFAULT_PROFILE)?;
            println!(
                "[INFO] '{name}' was the default profile; switched default back to '{}'.",
                profiles::DEFAULT_PROFILE
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_delete_custom_profile_resets_default_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let paths = AppPaths::from_root(root.clone(), None, root.join("workspace"));

        run_profile(
            &paths,
            ProfileCommand::Add {
                name: "godot".into(),
                from: "sandbox".into(),
                set_default: true,
                no_edit: true,
            },
        )
        .unwrap();
        let godot_path = paths.profile_policy_path("godot");
        assert!(godot_path.is_file());
        let godot_toml = fs::read_to_string(&godot_path).unwrap();
        assert!(godot_toml.contains("# [mcp_servers.example_server]"));
        assert!(godot_toml.contains("# [cli_tools.example_tool]"));
        assert!(Policy::load_file(&godot_path).is_ok());
        assert_eq!(
            policy::read_default_profile(&paths).as_deref(),
            Some("godot")
        );

        run_profile(
            &paths,
            ProfileCommand::Delete {
                name: "godot".into(),
            },
        )
        .unwrap();
        assert!(!paths.profile_policy_path("godot").exists());
        assert_eq!(
            policy::read_default_profile(&paths).as_deref(),
            Some(profiles::DEFAULT_PROFILE)
        );

        // Deleting a built-in preset without a custom file fails cleanly
        assert!(run_profile(
            &paths,
            ProfileCommand::Delete {
                name: "sandbox".into(),
            },
        )
        .is_err());
    }

    #[test]
    fn splits_editor_command_with_flags_and_quotes() {
        assert_eq!(
            split_editor_words("code --wait"),
            vec!["code", "--wait"]
        );
        assert_eq!(
            split_editor_words("\"/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code\" -w"),
            vec![
                "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                "-w"
            ]
        );
    }
}
