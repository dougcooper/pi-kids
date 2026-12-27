use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

use crate::launcher;
use crate::paths::AppPaths;
use crate::policy::{Policy, ResolvedPolicy};
use crate::profiles;
use crate::provision;

pub fn run_setup(
    paths: &AppPaths,
    explicit_profile: Option<&str>,
    non_interactive: bool,
    skip_pi_install: bool,
    create_shortcut: bool,
) -> Result<()> {
    let profile_name = explicit_profile.unwrap_or(profiles::DEFAULT_PROFILE);
    let preset_toml = profiles::builtin_profile_toml(profile_name).with_context(|| {
        format!(
            "unknown built-in profile '{}'. Available: {}",
            profile_name,
            profiles::BUILTIN_PROFILES.join(", ")
        )
    })?;

    println!("=== Pi Kids Setup ===");
    println!("Data directory : {}", paths.data_dir.display());
    println!("Profile preset : {profile_name}");

    // 1. Write policy.toml if absent
    fs::create_dir_all(&paths.data_dir)?;
    let policy_path = &paths.default_policy_file;
    if !policy_path.exists() {
        fs::write(policy_path, preset_toml)
            .with_context(|| format!("failed to write {}", policy_path.display()))?;
        println!("[OK] Created policy file: {}", policy_path.display());
    } else {
        println!(
            "[OK] Keeping existing policy file: {}",
            policy_path.display()
        );
    }

    let mut policy = Policy::load_file(policy_path)?;
    let sandbox_dir = policy.resolved_sandbox_dir(paths);
    paths.ensure_dirs(&sandbox_dir)?;
    println!("[OK] Sandbox directory ready: {}", sandbox_dir.display());

    // 2. Ensure pi-rust / pi binary is installed
    match launcher::discover_pi_binary(&policy.pi.binary) {
        Ok(bin) => println!("[OK] Found Pi binary: {}", bin.display()),
        Err(_) if skip_pi_install => {
            println!("[WARN] `pi` (pi-rust) is not installed (skipped via --skip-pi-install).");
            println!("       Install it with: {}", launcher::pi_rust_install_hint());
        }
        Err(_) => {
            println!("[INFO] `pi` (pi-rust) not found — installing pi-rust automatically...");
            match launcher::install_pi_rust() {
                Ok(bin) => println!("[OK] Installed pi-rust: {}", bin.display()),
                Err(err) => {
                    println!("[WARN] Automatic pi-rust install failed: {err}");
                }
            }
        }
    }

    // 3. Optional interactive API key + model configuration
    if !non_interactive {
        configure_auth_interactive(&paths.agent_dir)?;
        configure_model_interactive(&mut policy, policy_path)?;
    }

    // 4. Provision managed agent-dir immediately so `pi-kids doctor` works right away
    let resolved = ResolvedPolicy {
        policy: policy.clone(),
        source_path: Some(policy_path.clone()),
        source_label: policy_path.display().to_string(),
    };
    let self_exe = env::current_exe().context("failed to determine current executable path")?;
    provision::provision_agent_dir(paths, &resolved, &self_exe)?;
    println!(
        "[OK] Provisioned managed agent dir: {}",
        paths.agent_dir.display()
    );

    // 5. Optional OS-native launcher shortcut
    let should_shortcut = if create_shortcut {
        true
    } else if !non_interactive {
        prompt_yes_no("Create a desktop/launcher shortcut for Pi Kids? [y/N]: ")?
    } else {
        false
    };

    if should_shortcut {
        match create_os_shortcut(&self_exe, &policy.profile.title) {
            Ok(path) => println!("[OK] Created launcher shortcut: {path}"),
            Err(err) => println!("[WARN] Could not create shortcut: {err}"),
        }
    }

    println!();
    println!("Next steps:");
    if policy.mcp_servers.contains_key("roblox_studio") {
        println!("  1. Open Roblox Studio -> Assistant -> Settings (...) -> Manage MCP Servers");
        println!("     and turn ON 'Enable Studio as MCP server'.");
        println!("  2. Run `pi-kids doctor` to verify everything connects cleanly.");
        println!("  3. Run `pi-kids` to launch!");
    } else {
        println!("  1. Run `pi-kids doctor` to verify your setup.");
        println!("  2. Run `pi-kids` to launch!");
    }

    Ok(())
}

fn configure_auth_interactive(agent_dir: &Path) -> Result<()> {
    let auth_path = agent_dir.join("auth.json");
    if auth_path.is_file() {
        println!(
            "[OK] Existing managed auth.json found at {}",
            auth_path.display()
        );
        if !prompt_yes_no("Update/add a provider API key in managed auth.json? [y/N]: ")? {
            return Ok(());
        }
    } else {
        println!();
        println!("Choose a provider to store an API key in managed auth.json (or press Enter to skip):");
        println!("  1) anthropic  2) google (Gemini)  3) openai  4) openrouter  5) skip");
    }

    let choice = prompt_line("Provider [1-5, default 5]: ")?;
    let provider = match choice.trim() {
        "1" | "anthropic" => "anthropic",
        "2" | "google" | "gemini" => "google",
        "3" | "openai" => "openai",
        "4" | "openrouter" => "openrouter",
        "" | "5" | "skip" => {
            println!("Skipping API key entry. You can also run `pi --agent-dir \"{}\" auth login <provider>` or set an API key env var.", agent_dir.display());
            return Ok(());
        }
        other => other,
    };

    let key = prompt_line(&format!("API key for '{provider}' (leave blank to cancel): "))?;
    if key.trim().is_empty() {
        return Ok(());
    }

    let mut root: Map<String, Value> = if auth_path.is_file() {
        fs::read_to_string(&auth_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        Map::new()
    };

    root.insert(
        provider.to_string(),
        json!({
            "type": "api_key",
            "key": key.trim()
        }),
    );

    fs::write(&auth_path, serde_json::to_string_pretty(&Value::Object(root))?)?;
    restrict_file_permissions(&auth_path);
    println!("[OK] Saved '{provider}' credential to {}", auth_path.display());
    Ok(())
}

fn configure_model_interactive(policy: &mut Policy, policy_path: &Path) -> Result<()> {
    let current = if policy.pi.model.is_empty() {
        "(default)".to_string()
    } else {
        policy.pi.model.clone()
    };
    let model = prompt_line(&format!(
        "Default model pattern [current: {current}, e.g. anthropic/claude-sonnet-4-5, Enter to keep]: "
    ))?;
    if !model.trim().is_empty() {
        policy.pi.model = model.trim().to_string();
        let updated = toml::to_string_pretty(policy)?;
        fs::write(policy_path, updated)?;
        println!("[OK] Updated default model to '{}'", policy.pi.model);
    }
    Ok(())
}

fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    Ok(buf.trim_end_matches(&['\r', '\n'][..]).to_string())
}

fn prompt_yes_no(prompt: &str) -> Result<bool> {
    let ans = prompt_line(prompt)?;
    Ok(matches!(ans.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

#[cfg(unix)]
fn restrict_file_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) {}

fn create_os_shortcut(self_exe: &Path, title: &str) -> Result<String> {
    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        let desktop = directories::UserDirs::new()
            .and_then(|u| u.desktop_dir().map(|p| p.to_path_buf()))
            .context("could not resolve Windows Desktop folder")?;
        let lnk = desktop.join("Pi Kids.lnk");
        let exe_str = self_exe.to_string_lossy().replace('\'', "''");
        let lnk_str = lnk.to_string_lossy().replace('\'', "''");
        let title_esc = title.replace('\'', "''");

        let ps_script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             $s = $ws.CreateShortcut('{lnk_str}'); \
             $wt = Get-Command wt.exe -ErrorAction SilentlyContinue; \
             if ($wt) {{ $s.TargetPath = $wt.Source; $s.Arguments = '--title \"{title_esc}\" -- \"{exe_str}\"'; }} \
             else {{ $s.TargetPath = '{exe_str}'; }} \
             $s.Description = '{title_esc}'; \
             $s.Save()"
        );
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_script])
            .status()
            .context("failed to invoke PowerShell to create Desktop shortcut")?;
        if !status.success() {
            anyhow::bail!("PowerShell shortcut creation exited with {status}");
        }
        return Ok(lnk.display().to_string());
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let desktop = directories::UserDirs::new()
            .and_then(|u| u.desktop_dir().map(|p| p.to_path_buf()))
            .context("could not resolve macOS Desktop folder")?;
        let script_path = desktop.join("Pi Kids.command");
        let exe = self_exe.to_string_lossy();
        let contents = format!("#!/bin/sh\n# {title}\nexec \"{exe}\"\n");
        fs::write(&script_path, contents)?;
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))?;
        return Ok(script_path.display().to_string());
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let base = directories::BaseDirs::new().context("could not resolve XDG data dir")?;
        let apps_dir = base.data_local_dir().join("applications");
        fs::create_dir_all(&apps_dir)?;
        let desktop_file = apps_dir.join("pi-kids.desktop");
        let exe = self_exe.to_string_lossy();
        let contents = format!(
            "[Desktop Entry]\nType=Application\nName={title}\nComment=Safe AI game development harness\nExec=\"{exe}\"\nTerminal=true\nCategories=Development;Education;Game;\n"
        );
        fs::write(&desktop_file, contents)?;
        Ok(desktop_file.display().to_string())
    }
}
