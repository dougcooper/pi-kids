use std::env;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use inquire::{Confirm, InquireError, MultiSelect, Password, PasswordDisplayMode, Select, Text};
use serde_json::{json, Map, Value};

use crate::endpoint;
use crate::launcher;
use crate::paths::AppPaths;
use crate::policy::{self, Policy, ResolvedPolicy};
use crate::profiles;
use crate::provision;
use crate::secrets;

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

    if explicit_profile.is_some() || !paths.default_profile_file.exists() {
        policy::write_default_profile(paths, &profile_name)?;
    }

    let mut policy = Policy::load_file(&profile_path)?;
    let sandbox_dir = policy.resolved_sandbox_dir(paths);
    paths.ensure_dirs(&sandbox_dir)?;
    println!("[OK] Sandbox directory ready: {}", sandbox_dir.display());

    // 2. Ensure pi-rust / pi binary is installed
    let discovered_pi = match launcher::discover_pi_binary(&policy.pi.binary) {
        Ok(bin) => {
            println!("[OK] Found Pi binary: {}", bin.display());
            Some(bin)
        }
        Err(_) if skip_pi_install => {
            println!("[WARN] `pi` (pi-rust) is not installed (skipped via --skip-pi-install).");
            println!("       Install it with: {}", launcher::pi_rust_install_hint());
            None
        }
        Err(_) => {
            println!("[INFO] `pi` (pi-rust) not found — installing pi-rust automatically...");
            match launcher::install_pi_rust() {
                Ok(bin) => {
                    println!("[OK] Installed pi-rust: {}", bin.display());
                    Some(bin)
                }
                Err(err) => {
                    println!("[WARN] Automatic pi-rust install failed: {err}");
                    None
                }
            }
        }
    };

    let self_exe = env::current_exe().context("failed to determine current executable path")?;

    // 3. Optional interactive provider/endpoint + default model configuration
    if !non_interactive {
        match configure_provider_interactive(&paths.agent_dir, &self_exe) {
            Ok(outcome) => {
                if let Err(err) = configure_model_interactive(
                    &mut policy,
                    &profile_path,
                    &paths.agent_dir,
                    discovered_pi.as_deref(),
                    &outcome,
                ) {
                    if !is_user_cancel(&err) {
                        return Err(err);
                    }
                    println!("Setup cancelled.");
                    return Ok(());
                }
            }
            Err(err) if is_user_cancel(&err) => {
                println!("Setup cancelled.");
                return Ok(());
            }
            Err(err) => return Err(err),
        }
    }

    // 4. Provision managed agent-dir immediately so `pi-kids doctor` works right away
    let resolved = ResolvedPolicy {
        policy: policy.clone(),
        source_path: Some(profile_path.clone()),
        source_label: profile_path.display().to_string(),
    };
    provision::provision_agent_dir(paths, &resolved, &self_exe)?;
    println!(
        "[OK] Provisioned managed agent dir: {}",
        paths.agent_dir.display()
    );

    // 5. Optional OS-native launcher shortcut
    let should_shortcut = if create_shortcut {
        true
    } else if !non_interactive {
        let default_yes = !os_shortcut_exists();
        Confirm::new("Create a desktop/app launcher shortcut for Pi Kids?")
            .with_default(default_yes)
            .prompt()
            .unwrap_or(false)
    } else {
        false
    };

    if should_shortcut {
        match create_os_shortcut(&self_exe, &paths.data_dir, &policy.profile.title) {
            Ok(path) => println!("[OK] Created launcher shortcut: {path}"),
            Err(err) => println!("[WARN] Could not create shortcut: {err}"),
        }
    }

    println!();
    println!("Next steps:");
    println!("  1. Run `pi-kids doctor` to verify your active profile and connections.");
    println!("  2. Run `pi-kids` to launch!");
    println!("  Tip: Manage profiles anytime with `pi-kids profile list|add|use`.");

    Ok(())
}

fn is_user_cancel(err: &anyhow::Error) -> bool {
    err.downcast_ref::<InquireError>()
        .map(|e| {
            matches!(
                e,
                InquireError::OperationCanceled | InquireError::OperationInterrupted
            )
        })
        .unwrap_or(false)
}

#[derive(Debug, Default)]
struct ProviderSetupOutcome {
    /// Provider ID just configured (e.g. "opencode-go", "anthropic", "custom")
    provider_id: Option<String>,
    /// Explicit pre-picked `<provider>/<model>` (e.g. from custom endpoint MultiSelect)
    suggested_model: Option<String>,
}

/// Interactive provider / custom API endpoint configuration powered by `inquire`.
fn configure_provider_interactive(agent_dir: &Path, self_exe: &Path) -> Result<ProviderSetupOutcome> {
    let auth_path = agent_dir.join("auth.json");
    let models_path = agent_dir.join("models.json");
    let has_existing = auth_path.is_file() || models_path.is_file();

    if has_existing {
        if auth_path.is_file() {
            println!("[OK] Existing managed auth.json: {}", auth_path.display());
        }
        if models_path.is_file() {
            println!("[OK] Existing custom endpoints: {}", models_path.display());
        }
        let proceed = Confirm::new("Configure or add a provider / custom API endpoint?")
            .with_default(false)
            .prompt()?;
        if !proceed {
            return Ok(ProviderSetupOutcome::default());
        }
    }

    println!();
    let mut choices = vec![
        "Anthropic (Claude)",
        "Google (Gemini)",
        "OpenAI (GPT)",
        "OpenRouter",
        "OpenCode Zen (opencode)",
        "OpenCode Go (opencode-go)",
        "Custom API endpoint (Omarchy local AI, Ollama, LM Studio, LiteLLM, proxy)",
    ];
    if has_existing {
        choices.push("Clear saved providers (reset auth.json / models.json)");
    }
    choices.push("Skip for now");

    let picked = Select::new("How should Pi Kids connect to an AI model?", choices).prompt()?;

    if picked == "Clear saved providers (reset auth.json / models.json)" {
        let confirmed = Confirm::new(
            "Remove saved auth.json and models.json from Pi Kids' managed agent directory?",
        )
        .with_default(false)
        .prompt()?;
        if confirmed {
            for p in [&auth_path, &models_path] {
                if p.exists() {
                    provision::set_file_readonly(p, false, true);
                    let _ = fs::remove_file(p);
                }
            }
            println!("[OK] Cleared saved providers.");
        }
        return Ok(ProviderSetupOutcome::default());
    }

    match picked {
        "Anthropic (Claude)" => {
            configure_builtin_provider_key(&auth_path, "anthropic", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("anthropic".to_string()),
                suggested_model: Some("anthropic/claude-sonnet-4-5".to_string()),
            })
        }
        "Google (Gemini)" => {
            configure_builtin_provider_key(&auth_path, "google", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("google".to_string()),
                suggested_model: Some("google/gemini-2.5-pro".to_string()),
            })
        }
        "OpenAI (GPT)" => {
            configure_builtin_provider_key(&auth_path, "openai", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("openai".to_string()),
                suggested_model: Some("openai/gpt-4o".to_string()),
            })
        }
        "OpenRouter" => {
            configure_builtin_provider_key(&auth_path, "openrouter", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("openrouter".to_string()),
                suggested_model: Some("openrouter/anthropic/claude-sonnet-4-5".to_string()),
            })
        }
        "OpenCode Zen (opencode)" => {
            configure_builtin_provider_key(&auth_path, "opencode", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("opencode".to_string()),
                suggested_model: None,
            })
        }
        "OpenCode Go (opencode-go)" => {
            configure_builtin_provider_key(&auth_path, "opencode-go", self_exe)?;
            Ok(ProviderSetupOutcome {
                provider_id: Some("opencode-go".to_string()),
                suggested_model: None,
            })
        }
        "Custom API endpoint (Omarchy local AI, Ollama, LM Studio, LiteLLM, proxy)" => {
            let suggested = configure_custom_endpoint(&models_path, self_exe)?;
            let provider_id = suggested
                .as_deref()
                .and_then(|s| s.split('/').next())
                .map(|s| s.to_string());
            Ok(ProviderSetupOutcome {
                provider_id,
                suggested_model: suggested,
            })
        }
        _ => {
            println!(
                "Skipping provider setup. Re-run `pi-kids setup` anytime to configure a provider."
            );
            Ok(ProviderSetupOutcome::default())
        }
    }
}

/// Prompt (masked!) for an API key and store it in the locked managed config file (default,
/// no OS keychain prompts), as an `$ENV_VAR` reference, or optionally in the OS Keychain.
fn prompt_and_store_secret(
    secret_name: &str,
    label: &str,
    allow_empty_local: bool,
    self_exe: &Path,
) -> Result<Option<(String, String)>> {
    const OPT_MANAGED_FILE: &str =
        "Managed config file (recommended — locked read-only, no keychain prompts)";
    const OPT_ENV_VAR: &str = "Environment variable reference (e.g. $MY_API_KEY)";
    const OPT_NO_KEY: &str = "No key required (local server like Ollama / LM Studio)";
    const OPT_KEYCHAIN: &str =
        "OS Keychain (advanced — may prompt for OS password on macOS / after updates)";

    let storage_choices = if allow_empty_local {
        vec![OPT_MANAGED_FILE, OPT_NO_KEY, OPT_ENV_VAR, OPT_KEYCHAIN]
    } else {
        vec![OPT_MANAGED_FILE, OPT_ENV_VAR, OPT_KEYCHAIN]
    };

    let storage = Select::new(
        &format!("How should the {label} API key be stored?"),
        storage_choices,
    )
    .prompt()?;

    match storage {
        OPT_NO_KEY => Ok(Some(("local".to_string(), "local".to_string()))),
        OPT_ENV_VAR => {
            let var = Text::new("Environment variable name (without $):")
                .with_placeholder("MY_API_KEY")
                .prompt()?;
            let cleaned = var.trim().trim_start_matches('$').to_string();
            if cleaned.is_empty() {
                return Ok(None);
            }
            let ref_str = format!("${cleaned}");
            let resolved = endpoint::resolve_api_key_value(&ref_str);
            Ok(Some((ref_str, resolved)))
        }
        OPT_KEYCHAIN => {
            let raw = Password::new(&format!("Enter API key for {label}:"))
                .with_display_mode(PasswordDisplayMode::Masked)
                .without_confirmation()
                .prompt()?;
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                return Ok(None);
            }
            match secrets::set_secret(secret_name, &trimmed) {
                Ok(()) => {
                    let cmd_ref = secrets::pi_command_reference(self_exe, secret_name);
                    println!("[OK] Stored key in OS Keychain.");
                    Ok(Some((cmd_ref, trimmed)))
                }
                Err(err) => {
                    println!("[WARN] OS Keychain unavailable ({err}).");
                    let fallback = Confirm::new(
                        "Fall back to storing the key in the locked managed config file?",
                    )
                    .with_default(true)
                    .prompt()?;
                    if fallback {
                        Ok(Some((trimmed.clone(), trimmed)))
                    } else {
                        Ok(None)
                    }
                }
            }
        }
        _ => {
            let raw = Password::new(&format!("Enter API key for {label}:"))
                .with_display_mode(PasswordDisplayMode::Masked)
                .without_confirmation()
                .prompt()?;
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                return Ok(None);
            }
            Ok(Some((trimmed.clone(), trimmed)))
        }
    }
}

fn configure_builtin_provider_key(
    auth_path: &Path,
    provider: &str,
    self_exe: &Path,
) -> Result<()> {
    let secret_name = format!("provider:{provider}");
    let Some((stored_value, _)) =
        prompt_and_store_secret(&secret_name, provider, false, self_exe)?
    else {
        return Ok(());
    };

    // For env-var references on built-in providers, let Pi read the env var natively
    // if user chose an env var instead of writing a literal `$NAME` into auth.json.
    if let Some(var_name) = stored_value.strip_prefix('$') {
        println!(
            "[INFO] Make sure '{var_name}' is listed under host.forward_env in your profile TOML."
        );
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
            "key": stored_value
        }),
    );

    provision::write_locked_secret_json(auth_path, &Value::Object(root))?;
    println!(
        "[OK] Saved '{provider}' credential reference to {}",
        auth_path.display()
    );
    Ok(())
}

fn configure_custom_endpoint(models_path: &Path, self_exe: &Path) -> Result<Option<String>> {
    println!();
    println!("--- Custom API Endpoint Setup ---");

    let provider_id = Text::new("Endpoint name:")
        .with_default("custom")
        .with_help_message("Short name used in <endpoint>/<model>, e.g. omarchy, ollama, litellm")
        .prompt()?;
    let provider_id = provider_id.trim().to_string();
    if provider_id.is_empty() {
        return Ok(None);
    }

    let base_url = Text::new("Base URL:")
        .with_placeholder("http://127.0.0.1:11435/v1")
        .with_help_message("OpenAI/Anthropic/Gemini-compatible base URL (usually ends with /v1)")
        .prompt()?;
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        println!("No base URL entered; cancelled custom endpoint setup.");
        return Ok(None);
    }

    let api_choices = vec![
        "openai-completions",
        "openai-responses",
        "anthropic-messages",
        "google-generative-ai",
    ];
    let api = Select::new("API protocol format:", api_choices)
        .with_help_message("Use openai-completions for Omarchy local AI, Ollama, LM Studio, LiteLLM, vLLM")
        .prompt()?;

    let secret_name = format!("endpoint:{provider_id}");
    let Some((stored_key, live_key)) =
        prompt_and_store_secret(&secret_name, &provider_id, true, self_exe)?
    else {
        return Ok(None);
    };

    let model_ids: Vec<String> = if matches!(api, "openai-completions" | "openai-responses") {
        println!(
            "Checking {}/models for available models...",
            base_url.trim_end_matches('/')
        );
        match endpoint::fetch_endpoint_models(&base_url, &live_key) {
            Ok(discovered) if !discovered.is_empty() => {
                println!("Found {} model(s) on endpoint.", discovered.len());
                let picked = MultiSelect::new(
                    "Select model(s) to enable (Space to toggle, type to filter, Enter to confirm):",
                    discovered.clone(),
                )
                .with_default(&[0])
                .prompt()?;

                if picked.is_empty() {
                    vec![discovered[0].clone()]
                } else {
                    picked
                }
            }
            Ok(_) => prompt_manual_models()?,
            Err(err) => {
                println!("[WARN] Could not auto-list models ({err}). Enter model ID(s) manually.");
                prompt_manual_models()?
            }
        }
    } else {
        prompt_manual_models()?
    };

    if model_ids.is_empty() {
        println!("At least one model ID is required for a custom endpoint; cancelled.");
        return Ok(None);
    }

    save_custom_endpoint(
        models_path,
        &provider_id,
        &base_url,
        api,
        &stored_key,
        &model_ids,
    )?;

    let first_full_model = format!("{provider_id}/{}", model_ids[0]);
    println!(
        "[OK] Saved custom endpoint '{provider_id}' ({base_url}) to {}",
        models_path.display()
    );
    Ok(Some(first_full_model))
}

fn prompt_manual_models() -> Result<Vec<String>> {
    let raw = Text::new("Model ID(s) on this endpoint (comma-separated):")
        .with_placeholder("qwen2.5-coder:14b")
        .prompt()?;
    Ok(raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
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

    provision::write_locked_secret_json(models_path, &Value::Object(root))?;
    Ok(())
}

fn configure_model_interactive(
    policy: &mut Policy,
    profile_path: &Path,
    agent_dir: &Path,
    pi_binary: Option<&Path>,
    outcome: &ProviderSetupOutcome,
) -> Result<()> {
    println!();

    // Try fetching available models from Pi's own catalog for the chosen (or all authenticated) provider(s)
    let catalog_models: Vec<String> = match pi_binary {
        Some(bin) => endpoint::list_pi_catalog_models(bin, agent_dir, outcome.provider_id.as_deref())
            .unwrap_or_default(),
        None => Vec::new(),
    };

    const MANUAL_OPTION: &str = "(Enter model manually)";
    const KEEP_OPTION: &str = "(Keep current / decide later)";

    let chosen: Option<String> = if !catalog_models.is_empty() {
        let mut options = catalog_models;
        options.push(MANUAL_OPTION.to_string());
        options.push(KEEP_OPTION.to_string());

        let starting_cursor = outcome
            .suggested_model
            .as_deref()
            .and_then(|s| options.iter().position(|o| o == s))
            .or_else(|| {
                if !policy.pi.model.is_empty() {
                    options.iter().position(|o| o == &policy.pi.model)
                } else {
                    None
                }
            })
            .unwrap_or(0);

        let selected = Select::new(
            "Select the default AI model (type to filter, Enter to confirm):",
            options,
        )
        .with_starting_cursor(starting_cursor)
        .prompt()?;

        if selected == KEEP_OPTION {
            None
        } else if selected == MANUAL_OPTION {
            prompt_manual_default_model(policy, outcome.suggested_model.as_deref())?
        } else {
            Some(selected)
        }
    } else {
        prompt_manual_default_model(policy, outcome.suggested_model.as_deref())?
    };

    if let Some(model) = chosen {
        if !model.is_empty() && model != policy.pi.model {
            policy.pi.model = model;
            let updated = toml::to_string_pretty(policy)?;
            fs::write(profile_path, updated)?;
            println!(
                "[OK] Default AI model set to '{}' in {}",
                policy.pi.model,
                profile_path.display()
            );
        }
    }

    Ok(())
}

fn prompt_manual_default_model(
    policy: &Policy,
    suggested: Option<&str>,
) -> Result<Option<String>> {
    let default_val = suggested
        .map(|s| s.to_string())
        .unwrap_or_else(|| policy.pi.model.clone());

    let mut prompt = Text::new("Default AI model (<provider>/<model>, leave blank to skip):")
        .with_help_message("Examples: opencode-go/claude-haiku-5-5, anthropic/claude-sonnet-4-5, google/gemini-2.5-pro");
    if !default_val.is_empty() {
        prompt = prompt.with_default(&default_val);
    }

    let answer = prompt.prompt()?;
    let trimmed = answer.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

fn os_shortcut_exists() -> bool {
    #[cfg(target_os = "windows")]
    {
        directories::UserDirs::new()
            .and_then(|u| u.desktop_dir().map(|p| p.join("Pi Kids.lnk").exists()))
            .unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        directories::BaseDirs::new()
            .map(|b| b.home_dir().join("Applications").join("Pi Kids.app").exists())
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        directories::BaseDirs::new()
            .map(|b| {
                b.data_local_dir()
                    .join("applications")
                    .join("pi-kids.desktop")
                    .exists()
            })
            .unwrap_or(false)
    }
}

fn create_os_shortcut(self_exe: &Path, _data_dir: &Path, title: &str) -> Result<String> {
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
        use std::os::unix::fs::{self as unix_fs, PermissionsExt};
        use std::process::Command;

        let _ = title;
        let base = directories::BaseDirs::new().context("could not resolve macOS home dir")?;
        let apps_dir = base.home_dir().join("Applications");
        fs::create_dir_all(&apps_dir)?;
        let app_bundle = apps_dir.join("Pi Kids.app");
        if app_bundle.exists() {
            let _ = fs::remove_dir_all(&app_bundle);
        }

        let runtime_dir = _data_dir.join("runtime");
        fs::create_dir_all(&runtime_dir)?;
        let run_cmd_path = runtime_dir.join("launch.command");
        let exe_escaped = self_exe.to_string_lossy().replace('"', "\\\"");
        let run_cmd = format!(
            "#!/bin/sh\n\
             export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH\"\n\
             exec \"{exe_escaped}\"\n"
        );
        fs::write(&run_cmd_path, run_cmd)?;
        fs::set_permissions(&run_cmd_path, fs::Permissions::from_mode(0o755))?;

        let cmd_escaped = run_cmd_path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let applescript = format!(
            "do shell script \"/usr/bin/open -a Terminal \" & quoted form of \"{cmd_escaped}\""
        );

        let status = Command::new("/usr/bin/osacompile")
            .arg("-o")
            .arg(&app_bundle)
            .args(["-e", &applescript])
            .status()
            .context("failed to run /usr/bin/osacompile to build Pi Kids.app")?;
        if !status.success() {
            anyhow::bail!("osacompile exited with {status}");
        }

        let mut created = vec![app_bundle.display().to_string()];
        if let Some(desktop) =
            directories::UserDirs::new().and_then(|u| u.desktop_dir().map(|p| p.to_path_buf()))
        {
            let legacy_cmd = desktop.join("Pi Kids.command");
            if legacy_cmd.exists() {
                let _ = fs::remove_file(&legacy_cmd);
            }
            let desktop_link = desktop.join("Pi Kids.app");
            if desktop_link.symlink_metadata().is_ok() {
                let _ =
                    fs::remove_file(&desktop_link).or_else(|_| fs::remove_dir_all(&desktop_link));
            }
            match unix_fs::symlink(&app_bundle, &desktop_link) {
                Ok(()) => created.push(desktop_link.display().to_string()),
                Err(err) => {
                    println!(
                        "[WARN] Created {} (available in Spotlight/Applications), but could not link onto Desktop ({err}).",
                        app_bundle.display()
                    );
                }
            }
        }
        return Ok(created.join(" and "));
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
        assert!(fs::metadata(&models_path).unwrap().permissions().readonly());
    }
}
