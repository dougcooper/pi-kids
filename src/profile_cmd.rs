use std::collections::BTreeSet;
use std::fs;

use anyhow::{bail, Context, Result};

use crate::cli::ProfileCommand;
use crate::paths::AppPaths;
use crate::policy::{self, Policy};
use crate::profiles;

pub fn run_profile(paths: &AppPaths, cmd: ProfileCommand) -> Result<()> {
    match cmd {
        ProfileCommand::List => list_profiles(paths),
        ProfileCommand::Add {
            name,
            from,
            set_default,
        } => add_profile(paths, &name, &from, set_default),
        ProfileCommand::Use { name } => use_profile(paths, &name),
        ProfileCommand::Path { name } => show_profile_path(paths, name.as_deref()),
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
        "  {:<2} {:<16} {:<10} {:<14} {}",
        "", "NAME", "SOURCE", "HOST FILES", "MCP SERVERS"
    );
    println!("  {}", "-".repeat(72));

    for name in names {
        let custom_file = paths.profile_policy_path(&name);
        let source = if custom_file.is_file() {
            "custom"
        } else {
            "built-in"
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
                    "  {:<2} {:<16} {:<10} {:<14} {}",
                    marker,
                    name,
                    source,
                    resolved.policy.host.filesystem_mode.as_str(),
                    server_str
                );
            }
            Err(err) => {
                println!("  {:<2} {:<16} {:<10} ERROR: {}", marker, name, source, err);
            }
        }
    }

    println!();
    println!("Commands:");
    println!("  pi-kids profile use <name>                 Switch the default profile");
    println!("  pi-kids profile add <name> --from roblox   Create an editable custom profile");
    println!("  pi-kids --profile <name>                   Launch a profile one time");
    Ok(())
}

fn add_profile(paths: &AppPaths, name: &str, from: &str, set_default: bool) -> Result<()> {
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

    let serialized = toml::to_string_pretty(&base_policy)?;
    fs::write(&target_path, serialized)
        .with_context(|| format!("failed to write {}", target_path.display()))?;

    println!("[OK] Created profile '{name}' from '{from}':");
    println!("     {}", target_path.display());

    if set_default {
        policy::write_default_profile(paths, name)?;
        println!("[OK] Set '{name}' as the default profile.");
    } else {
        println!();
        println!("Next:");
        println!("  Edit {} to customize tools/MCP servers/model.", target_path.display());
        println!("  Run `pi-kids profile use {name}` to make it the default.");
    }

    Ok(())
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

fn show_profile_path(paths: &AppPaths, name: Option<&str>) -> Result<()> {
    let target = name
        .map(|s| s.to_string())
        .unwrap_or_else(|| active_default_name(paths));
    let resolved = Policy::resolve_named_profile(paths, &target)?;
    if let Some(path) = resolved.source_path {
        println!("{}", path.display());
    } else {
        println!(
            "'{}' is currently using the built-in preset (not yet customized on disk).",
            target
        );
        println!(
            "To create an editable copy, run: pi-kids profile add {target} --from {target} --set-default"
        );
    }
    Ok(())
}
