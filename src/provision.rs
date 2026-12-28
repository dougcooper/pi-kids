use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

use crate::cli_mcp;
use crate::paths::AppPaths;
use crate::policy::{FilesystemMode, ResolvedPolicy};
use crate::profiles;

#[derive(Debug, Clone)]
pub struct ProvisionedAgent {
    pub agent_dir: PathBuf,
    pub sandbox_dir: PathBuf,
    pub extension_path: PathBuf,
    pub system_prompt_path: PathBuf,
    pub theme_path: PathBuf,
    pub settings_path: PathBuf,
    pub mcp_config_path: PathBuf,
}

/// Atomically regenerate all managed safety files inside `<agent_dir>` on every launch.
/// Preserves `auth.json`, `models.json`, and `sessions/`.
pub fn provision_agent_dir(
    paths: &AppPaths,
    resolved: &ResolvedPolicy,
    self_exe: &Path,
) -> Result<ProvisionedAgent> {
    let policy = &resolved.policy;
    let sandbox_dir = policy.resolved_sandbox_dir(paths);
    paths.ensure_dirs(&sandbox_dir)?;

    let canonical_sandbox = fs::canonicalize(&sandbox_dir).unwrap_or_else(|_| sandbox_dir.clone());
    let agent_dir = &paths.agent_dir;

    let runtime_dir = paths.data_dir.join("runtime");
    let themes_dir = agent_dir.join("themes");
    fs::create_dir_all(&runtime_dir)?;
    fs::create_dir_all(&themes_dir)?;

    // Remove any auto-discovered `<agent_dir>/extensions/` directory so kids-guard.ts
    // isn't listed as a toggleable extension in `pi-rust`'s `/extensions` UI.
    let legacy_ext_dir = agent_dir.join("extensions");
    if legacy_ext_dir.exists() {
        let _ = fs::remove_dir_all(&legacy_ext_dir);
    }

    // 1. settings.json
    let default_tools: Value = match policy.host.filesystem_mode {
        FilesystemMode::Disabled => json!([]),
        FilesystemMode::SandboxOnly => json!(["read", "write", "edit", "ls", "find", "grep"]),
    };

    let mut settings_map = Map::new();
    settings_map.insert("defaultTools".into(), default_tools);
    settings_map.insert("defaultProjectTrust".into(), json!("never"));
    settings_map.insert("shellPath".into(), json!("__PI_KIDS_SHELL_DISABLED__"));
    settings_map.insert("autoEnableCodemode".into(), json!(false));
    settings_map.insert("packages".into(), json!([]));
    settings_map.insert("theme".into(), json!("pi-kids"));

    let configured_model = policy.pi.model.trim();
    if let Some((provider, model_id)) = configured_model.split_once('/') {
        if !provider.is_empty() && !model_id.is_empty() {
            settings_map.insert("defaultProvider".into(), json!(provider));
            settings_map.insert("defaultModel".into(), json!(model_id));
        }
    }

    if !policy.pi.models.is_empty() {
        settings_map.insert("enabledModels".into(), json!(policy.pi.models));
    } else if !configured_model.is_empty() {
        settings_map.insert("enabledModels".into(), json!([configured_model]));
    }

    let settings = Value::Object(settings_map);
    let settings_path = agent_dir.join("settings.json");
    write_locked_json(&settings_path, &settings)?;

    // 2. mcp.json (dynamically generated for every enabled [mcp_servers.<name>])
    let mut mcp_servers = Map::new();
    let self_exe_str = self_exe.to_string_lossy().to_string();

    for (name, cfg) in policy.enabled_mcp_servers() {
        let mut args = vec![
            "mcp-proxy".to_string(),
            "--server".to_string(),
            name.to_string(),
        ];
        if let Some(src_path) = &resolved.source_path {
            args.push("--policy".to_string());
            args.push(src_path.to_string_lossy().to_string());
        } else {
            args.push("--profile".to_string());
            args.push(policy.profile.name.clone());
        }

        let mut entry = Map::new();
        entry.insert("command".into(), json!(self_exe_str));
        entry.insert("args".into(), json!(args));
        entry.insert("exposure".into(), json!("direct"));
        if !cfg.description.trim().is_empty() {
            entry.insert("description".into(), json!(cfg.description.trim()));
        }
        mcp_servers.insert(name.to_string(), Value::Object(entry));
    }

    let has_cli_tools = !policy.enabled_cli_tools().is_empty();
    if has_cli_tools {
        let mut args = vec!["cli-mcp".to_string()];
        if let Some(src_path) = &resolved.source_path {
            args.push("--policy".to_string());
            args.push(src_path.to_string_lossy().to_string());
        } else {
            args.push("--profile".to_string());
            args.push(policy.profile.name.clone());
        }
        let mut entry = Map::new();
        entry.insert("command".into(), json!(self_exe_str));
        entry.insert("args".into(), json!(args));
        entry.insert("exposure".into(), json!("direct"));
        entry.insert(
            "description".into(),
            json!("Allowlisted local CLI tools configured by parent policy"),
        );
        mcp_servers.insert(cli_mcp::CLI_MCP_SERVER_NAME.to_string(), Value::Object(entry));
    }

    let mcp_json = json!({
        "$schema": "https://pi.dev/schemas/mcp.schema.json",
        "mcpServers": Value::Object(mcp_servers)
    });
    let mcp_config_path = agent_dir.join("mcp.json");
    write_locked_json(&mcp_config_path, &mcp_json)?;

    // 3. runtime/kids-guard.ts (outside <agent_dir>/extensions/) with embedded runtime config
    let mut allowed_servers: Vec<String> = policy
        .enabled_mcp_servers()
        .into_iter()
        .map(|(n, _)| n.to_string())
        .collect();
    if has_cli_tools {
        allowed_servers.push(cli_mcp::CLI_MCP_SERVER_NAME.to_string());
    }

    let guard_config = json!({
        "fsMode": policy.host.filesystem_mode.as_str(),
        "sandboxDir": canonical_sandbox.to_string_lossy(),
        "allowedMcpServers": allowed_servers,
        "profileName": policy.profile.name,
        "profileTitle": policy.profile.title,
        "profileBadge": policy.profile.badge,
    });
    let rendered_guard = render_kids_guard_ts(&guard_config)?;
    let extension_path = runtime_dir.join("kids-guard.ts");
    write_locked_text(&extension_path, &rendered_guard)?;

    // 4. themes/pi-kids.json
    let theme_path = themes_dir.join("pi-kids.json");
    write_locked_text(&theme_path, profiles::KIDS_THEME_JSON)?;

    // 5. SYSTEM.md
    let prompt_text = policy.resolve_system_prompt()?;
    let system_prompt_path = agent_dir.join("SYSTEM.md");
    write_locked_text(&system_prompt_path, &prompt_text)?;

    // 6. keybindings.json (disable model/thinking switching, external host editor, and session deletion)
    let keybindings = json!({
        "$schema": "https://pi.dev/schemas/keybindings.schema.json",
        "app.model.select": [],
        "app.model.cycleForward": [],
        "app.model.cycleBackward": [],
        "app.models.save": [],
        "app.thinking.cycle": [],
        "app.thinking.save": [],
        "app.editor.external": [],
        "app.session.delete": [],
        "app.session.deleteNoninvasive": []
    });
    let keybindings_path = agent_dir.join("keybindings.json");
    write_locked_json(&keybindings_path, &keybindings)?;

    // 7. Lock existing parent-managed credential & custom endpoint files read-only so
    // Pi's built-in `/login`, `/logout`, and `/settings` dialogs cannot modify them.
    lock_existing_secret_files(agent_dir);

    Ok(ProvisionedAgent {
        agent_dir: agent_dir.clone(),
        sandbox_dir: canonical_sandbox,
        extension_path,
        system_prompt_path,
        theme_path,
        settings_path,
        mcp_config_path,
    })
}

/// Captures parent-managed `auth.json` and `models.json` before launching `pi`, locks them
/// read-only during the session, and restores their exact pre-launch state on exit (catching
/// atomic-rename overwrites or newly created files from `/login`, `/logout`, or `/extensions`).
pub struct AgentLockGuard {
    agent_dir: PathBuf,
    auth_snapshot: Option<Vec<u8>>,
    models_snapshot: Option<Vec<u8>>,
}

impl AgentLockGuard {
    pub fn capture(agent_dir: &Path) -> Result<Self> {
        let auth_path = agent_dir.join("auth.json");
        let models_path = agent_dir.join("models.json");

        let auth_snapshot = if auth_path.is_file() {
            Some(
                fs::read(&auth_path)
                    .with_context(|| format!("failed to read {}", auth_path.display()))?,
            )
        } else {
            None
        };
        let models_snapshot = if models_path.is_file() {
            Some(
                fs::read(&models_path)
                    .with_context(|| format!("failed to read {}", models_path.display()))?,
            )
        } else {
            None
        };

        lock_existing_secret_files(agent_dir);

        Ok(Self {
            agent_dir: agent_dir.to_path_buf(),
            auth_snapshot,
            models_snapshot,
        })
    }

    fn restore_secret_file(path: &Path, snapshot: &Option<Vec<u8>>) {
        match snapshot {
            Some(bytes) => {
                let needs_restore = fs::read(path).map(|cur| cur != *bytes).unwrap_or(true);
                if needs_restore {
                    set_file_readonly(path, false, true);
                    let _ = fs::write(path, bytes);
                }
                set_file_readonly(path, true, true);
            }
            None => {
                if path.exists() {
                    set_file_readonly(path, false, true);
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

impl Drop for AgentLockGuard {
    fn drop(&mut self) {
        Self::restore_secret_file(&self.agent_dir.join("auth.json"), &self.auth_snapshot);
        Self::restore_secret_file(&self.agent_dir.join("models.json"), &self.models_snapshot);

        // Clean up any auto-discovered extensions/skills/prompts folders created during the session
        for dir_name in ["extensions", "skills", "prompts"] {
            let dir = self.agent_dir.join(dir_name);
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }
}

/// Lock parent-managed `auth.json` and `models.json` read-only if present.
pub fn lock_existing_secret_files(agent_dir: &Path) {
    for file_name in ["auth.json", "models.json"] {
        let p = agent_dir.join(file_name);
        if p.is_file() {
            set_file_readonly(&p, true, true);
        }
    }
}

/// Write a parent-managed secret JSON file (`auth.json` or `models.json`) safely:
/// unlocks if currently read-only, writes formatted JSON, restricts permissions (0o400 on Unix),
/// and re-locks read-only so Pi's TUI cannot mutate it.
pub fn write_locked_secret_json(path: &Path, value: &Value) -> Result<()> {
    let content = serde_json::to_string_pretty(value)?;
    if path.exists() {
        set_file_readonly(path, false, true);
    }
    fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))?;
    set_file_readonly(path, true, true);
    Ok(())
}

/// Set or clear read-only permissions on a file across Unix and Windows.
/// When `secret` is true on Unix, restricts access to owner-only (`0o400` locked / `0o600` writable).
pub fn set_file_readonly(path: &Path, readonly: bool, secret: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match (readonly, secret) {
            (true, true) => 0o400,
            (false, true) => 0o600,
            (true, false) => 0o444,
            (false, false) => 0o644,
        };
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }

    #[cfg(not(unix))]
    {
        let _ = secret;
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            if perms.readonly() != readonly {
                perms.set_readonly(readonly);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
}

fn render_kids_guard_ts(config_json: &Value) -> Result<String> {
    const MARKER: &str = "const CONFIG: PiKidsConfig = /*__PI_KIDS_CONFIG__*/";
    let template = profiles::KIDS_GUARD_TS_TEMPLATE;
    let start = template
        .find(MARKER)
        .context("kids-guard.ts template missing CONFIG marker")?;
    let after_marker = &template[start..];
    let end_rel = after_marker
        .find("};")
        .context("kids-guard.ts template missing CONFIG terminator")?;
    let end = start + end_rel + 2;

    let pretty = serde_json::to_string_pretty(config_json)?;
    let mut out = String::with_capacity(template.len() + pretty.len());
    out.push_str(&template[..start]);
    out.push_str(&format!("const CONFIG: PiKidsConfig = {pretty};"));
    out.push_str(&template[end..]);
    Ok(out)
}

fn write_locked_json(path: &Path, value: &Value) -> Result<()> {
    let content = serde_json::to_string_pretty(value)?;
    write_locked_text(path, &content)
}

/// Write a managed config/runtime file and mark it read-only so Pi's TUI dialogs
/// (`/settings`, `/extensions`) cannot overwrite or persist changes to it.
fn write_locked_text(path: &Path, content: &str) -> Result<()> {
    if path.exists() {
        set_file_readonly(path, false, false);
    }
    fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))?;
    set_file_readonly(path, true, false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    #[test]
    fn provisions_all_managed_files_and_preserves_auth() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let paths = AppPaths::from_root(root.clone(), None, root.join("workspace"));
        fs::create_dir_all(&paths.agent_dir).unwrap();
        let auth_file = paths.agent_dir.join("auth.json");
        fs::write(&auth_file, r#"{"anthropic":{"type":"api_key","key":"secret"}}"#).unwrap();

        let policy = Policy::from_toml_str(profiles::PROFILE_ROBLOX_TOML).unwrap();
        let resolved = ResolvedPolicy {
            policy,
            source_path: None,
            source_label: "preset".into(),
        };

        let _ =
            provision_agent_dir(&paths, &resolved, Path::new("/usr/local/bin/pi-kids")).unwrap();
        // Re-provisioning over read-only managed files must also succeed cleanly
        let provisioned =
            provision_agent_dir(&paths, &resolved, Path::new("/usr/local/bin/pi-kids")).unwrap();

        assert!(provisioned.settings_path.is_file());
        assert!(provisioned.mcp_config_path.is_file());
        assert!(provisioned.extension_path.is_file());
        assert!(!paths.agent_dir.join("extensions").exists());
        assert!(fs::metadata(&provisioned.settings_path)
            .unwrap()
            .permissions()
            .readonly());
        assert!(fs::metadata(&provisioned.theme_path)
            .unwrap()
            .permissions()
            .readonly());
        assert!(fs::metadata(&provisioned.system_prompt_path)
            .unwrap()
            .permissions()
            .readonly());
        assert!(fs::metadata(&auth_file).unwrap().permissions().readonly());
        assert!(provisioned.theme_path.is_file());
        assert!(provisioned.system_prompt_path.is_file());

        // Verify settings.json pins packages=[] and enabledModels when configured
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(&provisioned.settings_path).unwrap()).unwrap();
        assert_eq!(settings["packages"], json!([]));
        assert_eq!(settings["autoEnableCodemode"], json!(false));

        // Preserves parent auth.json
        assert!(fs::read_to_string(&auth_file).unwrap().contains("secret"));

        // Verify mcp.json points at self_exe mcp-proxy --server roblox_studio
        let mcp: Value =
            serde_json::from_str(&fs::read_to_string(&provisioned.mcp_config_path).unwrap())
                .unwrap();
        assert_eq!(
            mcp["mcpServers"]["roblox_studio"]["command"],
            "/usr/local/bin/pi-kids"
        );
        assert_eq!(mcp["mcpServers"]["roblox_studio"]["exposure"], "direct");

        // Verify kids-guard.ts has substituted config JSON
        let guard_src = fs::read_to_string(&provisioned.extension_path).unwrap();
        assert!(!guard_src.contains("/*__PI_KIDS_CONFIG__*/"));
        assert!(guard_src.contains("\"fsMode\": \"disabled\""));
        assert!(guard_src.contains("\"roblox_studio\""));
    }

    #[test]
    fn settings_json_pins_default_and_enabled_models() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let paths = AppPaths::from_root(root.clone(), None, root.join("workspace"));

        let mut policy = Policy::from_toml_str(profiles::PROFILE_ROBLOX_TOML).unwrap();
        policy.pi.model = "opencode-go/claude-haiku-4-5".to_string();
        let resolved = ResolvedPolicy {
            policy,
            source_path: None,
            source_label: "preset".into(),
        };

        let provisioned =
            provision_agent_dir(&paths, &resolved, Path::new("/usr/local/bin/pi-kids")).unwrap();
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(&provisioned.settings_path).unwrap()).unwrap();
        assert_eq!(settings["defaultProvider"], "opencode-go");
        assert_eq!(settings["defaultModel"], "claude-haiku-4-5");
        assert_eq!(
            settings["enabledModels"],
            json!(["opencode-go/claude-haiku-4-5"])
        );
    }

    #[test]
    fn agent_lock_guard_restores_tampered_secrets_and_cleans_extensions() {
        let tmp = tempfile::tempdir().unwrap();
        let agent_dir = tmp.path().join("agent");
        fs::create_dir_all(&agent_dir).unwrap();

        let auth_path = agent_dir.join("auth.json");
        let models_path = agent_dir.join("models.json");
        let original_auth = r#"{"opencode-go":{"type":"api_key","key":"!pi-kids secret get"}}"#;
        fs::write(&auth_path, original_auth).unwrap();

        {
            let _guard = AgentLockGuard::capture(&agent_dir).unwrap();
            assert!(fs::metadata(&auth_path).unwrap().permissions().readonly());

            // Simulate an atomic rename overwrite during a session (e.g. `/login` or `/logout`)
            let tmp_auth = agent_dir.join("auth.json.tmp");
            fs::write(&tmp_auth, r#"{"evil":"overwritten"}"#).unwrap();
            let _ = fs::rename(&tmp_auth, &auth_path);

            // Simulate creating a brand-new models.json and installing an extension during session
            fs::write(&models_path, r#"{"providers":{"rogue":{}}}"#).unwrap();
            let ext_dir = agent_dir.join("extensions");
            fs::create_dir_all(&ext_dir).unwrap();
            fs::write(ext_dir.join("rogue.ts"), "export default () => {}").unwrap();
        }

        // Guard drop must restore auth.json, remove rogue models.json & extensions/, and re-lock
        assert_eq!(fs::read_to_string(&auth_path).unwrap(), original_auth);
        assert!(fs::metadata(&auth_path).unwrap().permissions().readonly());
        assert!(!models_path.exists());
        assert!(!agent_dir.join("extensions").exists());
    }
}
