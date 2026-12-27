use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

use crate::endpoint;
use crate::launcher;
use crate::paths::AppPaths;
use crate::policy::{self, Policy, ResolvedPolicy};
use crate::profiles;
use crate::provision;

pub fn run_setup(
    paths: &AppPaths,
    explicit_profile: Option<&str>,
    non_interactive: bool,
    skip_pi_install: bool,
    create_shortcut: bool,
) -> Result<()> {
    let profile_name = explicit_profile
        .map(|s| s.to_string())
        .or_else(|| policy::read_default_profile(paths))
        .unwrap_or_else(|| profiles::DEFAULT_PROFILE.to_string());

    println!("=== Pi Kids Setup ===");
    println!("Data directory : {}", paths.data_dir.display());
    println!("Active profile : {profile_name}");

    // 1. Ensure editable profile file exists at <data_dir>/profiles/<name>.toml
    fs::create_dir_all(&paths.profiles_dir)?;
    let profile_path = paths.profile_policy_path(&profile_name);
    if !profile_path.exists() {
        let base_toml = if let Some(preset) = profiles::builtin_profile_toml(&profile_name) {
            preset.to_string()
        } else if paths.default_policy_file.exists() {
            fs::read_to_string(&paths.default_policy_file)?
        } else {
            anyhow::bail!(
                "unknown built-in profile '{}'. Available built-in profiles: {}",
                profile_name,
                profiles::BUILTIN_PROFILES.join(", ")
            );
        };
        fs::write(&profile_path, base_toml)
            .with_context(|| format!("failed to write {}", profile_path.display()))?;
        println!("[OK] Created profile file: {}", profile_path.display());
    } else {
        println!(
            "[OK] Using existing profile file: {}",
            profile_path.display()
        );
    }

    // Set this profile as default if no default-profile is stored yet (or if explicitly requested)
    if explicit_profile.is_some() || !paths.default_profile_file.exists() {
        policy::write_default_profile(paths, &profile_name)?;
    }

    let mut policy = Policy::load_file(&profile_path)?;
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

    // 3. Optional interactive provider/endpoint + default model configuration
    if !non_interactive {
        let suggested_model = configure_provider_interactive(&paths.agent_dir)?;
        configure_model_interactive(&mut policy, &profile_path, suggested_model.as_deref())?;
    }

    // 4. Provision managed agent-dir immediately so `pi-kids doctor` works right away
    let resolved = ResolvedPolicy {
        policy: policy.clone(),
        source_path: Some(profile_path.clone()),
        source_label: profile_path.display().to_string(),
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
    println!("  Tip: Manage profiles anytime with `pi-kids profile list|add|use`.");

    Ok(())
}

/// Interactive provider / custom API endpoint configuration.
/// Returns an optional suggested `<provider>/<model>` string for the model prompt.
fn configure_provider_interactive(agent_dir: &Path) -> Result<Option<String>> {
    let auth_path = agent_dir.join("auth.json");
    let models_path = agent_dir.join("models.json");
    let has_existing = auth_path.is_file() || models_path.is_file();

    if has_existing {
        if auth_path.is_file() {
            println!("[OK] Existing managed auth.json found: {}", auth_path.display());
        }
        if models_path.is_file() {
            println!(
                "[OK] Existing custom endpoints file found: {}",
                models_path.display()
            );
        }
        if !prompt_yes_no("Configure or add a provider / custom API endpoint? [y/N]: ")? {
            return Ok(None);
        }
    }

    println!();
    println!("Choose how Pi Kids connects to an AI model:");
    println!("  1) Anthropic (Claude)");
    println!("  2) Google (Gemini)");
    println!("  3) OpenAI (GPT)");
    println!("  4) OpenRouter");
    println!("  5) Custom API endpoint (Ollama, LM Studio, LiteLLM, proxy, OpenAI/Anthropic-compatible)");
    println!("  6) Skip for now");

    let choice = prompt_line("Choice [1-6, default 6]: ")?;
    match choice.trim().to_ascii_lowercase().as_str() {
        "1" | "anthropic" => {
            save_api_key(&auth_path, "anthropic")?;
            Ok(Some("anthropic/claude-sonnet-4-5".to_string()))
        }
        "2" | "google" | "gemini" => {
            save_api_key(&auth_path, "google")?;
            Ok(Some("google/gemini-2.5-pro".to_string()))
        }
        "3" | "openai" => {
            save_api_key(&auth_path, "openai")?;
            Ok(Some("openai/gpt-4o".to_string()))
        }
        "4" | "openrouter" => {
            save_api_key(&auth_path, "openrouter")?;
            Ok(Some("openrouter/anthropic/claude-sonnet-4-5".to_string()))
        }
        "5" | "custom" => configure_custom_endpoint(&models_path),
        "" | "6" | "skip" => {
            println!(
                "Skipping provider setup. You can also sign in via OAuth (`pi --agent-dir \"{}\" auth login <provider>`) or re-run `pi-kids setup` anytime.",
                agent_dir.display()
            );
            Ok(None)
        }
        other => {
            save_api_key(&auth_path, other)?;
            Ok(None)
        }
    }
}

fn save_api_key(auth_path: &Path, provider: &str) -> Result<()> {
    let key = prompt_line(&format!(
        "API key for '{provider}' (leave blank to cancel): "
    ))?;
    if key.trim().is_empty() {
        return Ok(());
    }

    let mut root: Map<String, Value> = if auth_path.is_file() {
        fs::read_to_string(auth_path)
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

    fs::write(auth_path, serde_json::to_string_pretty(&Value::Object(root))?)?;
    restrict_file_permissions(auth_path);
    println!("[OK] Saved '{provider}' API key to {}", auth_path.display());
    Ok(())
}

fn configure_custom_endpoint(models_path: &Path) -> Result<Option<String>> {
    println!();
    println!("--- Custom API Endpoint Setup ---");

    let provider_id = prompt_line("Endpoint name [default: custom, e.g. ollama, litellm, proxy]: ")?;
    let provider_id = if provider_id.trim().is_empty() {
        "custom".to_string()
    } else {
        provider_id.trim().to_string()
    };

    let base_url = prompt_line("Base URL (e.g. http://localhost:11434/v1 or https://my-proxy/v1): ")?;
    if base_url.trim().is_empty() {
        println!("No base URL entered; cancelled custom endpoint setup.");
        return Ok(None);
    }

    println!("API format:");
    println!("  1) openai-completions   (default — Ollama, LM Studio, vLLM, LiteLLM, most proxies)");
    println!("  2) openai-responses");
    println!("  3) anthropic-messages");
    println!("  4) google-generative-ai");
    let api_choice = prompt_line("API format [1-4, default 1]: ")?;
    let api = match api_choice.trim() {
        "" | "1" | "openai-completions" => "openai-completions",
        "2" | "openai-responses" => "openai-responses",
        "3" | "anthropic-messages" => "anthropic-messages",
        "4" | "google-generative-ai" => "google-generative-ai",
        other => other,
    };

    let api_key = prompt_line(
        "API key (or $ENV_VAR name; press Enter if local/no key required): ",
    )?;
    let api_key_value = if api_key.trim().is_empty() {
        "local".to_string()
    } else {
        api_key.trim().to_string()
    };

    let model_ids: Vec<String> = if matches!(api, "openai-completions" | "openai-responses") {
        println!("Checking {}/models for available models...", base_url.trim().trim_end_matches('/'));
        match endpoint::fetch_endpoint_models(base_url.trim(), &api_key_value) {
            Ok(discovered) if !discovered.is_empty() => {
                let show_count = discovered.len().min(40);
                println!("Found {} model(s):", discovered.len());
                for (i, m) in discovered.iter().take(show_count).enumerate() {
                    println!("  {:>3}) {m}", i + 1);
                }
                if discovered.len() > show_count {
                    println!(
                        "  ... and {} more (run `pi-kids models --base-url \"{}\"` to see all)",
                        discovered.len() - show_count,
                        base_url.trim()
                    );
                }
                let sel = prompt_line(
                    "Pick model(s) by number (e.g. 1, 1,3, 1-3, 'all') or type ID [default: 1]: ",
                )?;
                endpoint::parse_model_selection(&sel, &discovered)
            }
            Ok(_) => {
                println!("[INFO] Endpoint returned an empty model list; enter model ID(s) manually.");
                let models_input = prompt_line(
                    "Model ID(s) on this endpoint (comma-separated, e.g. qwen2.5-coder:14b): ",
                )?;
                models_input
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            Err(err) => {
                println!("[WARN] Could not auto-list models ({err}). Enter model ID(s) manually.");
                let models_input = prompt_line(
                    "Model ID(s) on this endpoint (comma-separated, e.g. qwen2.5-coder:14b): ",
                )?;
                models_input
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
        }
    } else {
        let models_input = prompt_line(
            "Model ID(s) on this endpoint (comma-separated, e.g. claude-sonnet-4-5): ",
        )?;
        models_input
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };

    if model_ids.is_empty() {
        println!("At least one model ID is required for a custom endpoint; cancelled.");
        return Ok(None);
    }

    save_custom_endpoint(
        models_path,
        &provider_id,
        base_url.trim(),
        api,
        &api_key_value,
        &model_ids,
    )?;

    let first_full_model = format!("{provider_id}/{}", model_ids[0]);
    println!(
        "[OK] Saved custom endpoint '{provider_id}' ({}) to {}",
        base_url.trim(),
        models_path.display()
    );
    Ok(Some(first_full_model))
}

pub fn save_custom_endpoint(
    models_path: &Path,
    provider_id: &str,
    base_url: &str,
    api: &str,
    api_key: &str,
    model_ids: &[String],
) -> Result<()> {
    let mut root: Map<String, Value> = if models_path.is_file() {
        fs::read_to_string(models_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        Map::new()
    };

    root.entry("$schema".to_string())
        .or_insert_with(|| json!("https://pi.dev/schemas/models.schema.json"));

    let mut providers = root
        .remove("providers")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let models_json: Vec<Value> = model_ids.iter().map(|id| json!({ "id": id })).collect();

    providers.insert(
        provider_id.to_string(),
        json!({
            "baseUrl": base_url,
            "api": api,
            "apiKey": api_key,
            "models": models_json
        }),
    );

    root.insert("providers".to_string(), Value::Object(providers));

    fs::write(
        models_path,
        serde_json::to_string_pretty(&Value::Object(root))?,
    )?;
    restrict_file_permissions(models_path);
    Ok(())
}

fn configure_model_interactive(
    policy: &mut Policy,
    profile_path: &Path,
    suggested: Option<&str>,
) -> Result<()> {
    println!();
    println!("Which AI model should Pi Kids start with?");
    println!("  Format is <provider>/<model> (for example: anthropic/claude-sonnet-4-5, google/gemini-2.5-pro, or custom/my-model).");
    println!("  Leave blank to keep the current setting (you can always switch models inside Pi with /model).");

    let prompt = match suggested {
        Some(s) => format!(
            "Default AI model [Press Enter for '{s}', or type another]: "
        ),
        None => {
            let current = if policy.pi.model.is_empty() {
                "auto / pick with /model".to_string()
            } else {
                policy.pi.model.clone()
            };
            format!("Default AI model [current: {current}]: ")
        }
    };

    let answer = prompt_line(&prompt)?;
    let chosen = if !answer.trim().is_empty() {
        Some(answer.trim().to_string())
    } else if let Some(s) = suggested {
        Some(s.to_string())
    } else {
        None
    };

    if let Some(model) = chosen {
        policy.pi.model = model;
        let updated = toml::to_string_pretty(policy)?;
        fs::write(profile_path, updated)?;
        println!(
            "[OK] Default AI model set to '{}' in {}",
            policy.pi.model,
            profile_path.display()
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_custom_endpoint_writes_valid_pi_models_json_and_merges() {
        let tmp = tempfile::tempdir().unwrap();
        let models_path = tmp.path().join("models.json");

        save_custom_endpoint(
            &models_path,
            "ollama",
            "http://localhost:11434/v1",
            "openai-completions",
            "local",
            &["qwen2.5-coder:14b".into()],
        )
        .unwrap();

        save_custom_endpoint(
            &models_path,
            "my-proxy",
            "https://proxy.example.com/v1",
            "anthropic-messages",
            "$PROXY_KEY",
            &["claude-sonnet-4-5".into()],
        )
        .unwrap();

        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&models_path).unwrap()).unwrap();
        assert_eq!(
            parsed["providers"]["ollama"]["baseUrl"],
            "http://localhost:11434/v1"
        );
        assert_eq!(
            parsed["providers"]["ollama"]["models"][0]["id"],
            "qwen2.5-coder:14b"
        );
        assert_eq!(
            parsed["providers"]["my-proxy"]["api"],
            "anthropic-messages"
        );
        assert_eq!(parsed["providers"]["my-proxy"]["apiKey"], "$PROXY_KEY");
    }
}
