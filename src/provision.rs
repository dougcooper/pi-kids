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

    let settings = json!({
        "defaultTools": default_tools,
        "defaultProjectTrust": "never",
        "shellPath": "__PI_KIDS_SHELL_DISABLED__",
        "autoEnableCodemode": false,
        "theme": "pi-kids"
    });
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
    fs::write(&theme_path, profiles::KIDS_THEME_JSON)
        .with_context(|| format!("failed to write {}", theme_path.display()))?;

    // 5. SYSTEM.md
    let prompt_text = policy.resolve_system_prompt()?;
    let system_prompt_path = agent_dir.join("SYSTEM.md");
    fs::write(&system_prompt_path, prompt_text)
        .with_context(|| format!("failed to write {}", system_prompt_path.display()))?;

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
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
    fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))?;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(path, perms);
    }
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
        assert!(provisioned.theme_path.is_file());
        assert!(provisioned.system_prompt_path.is_file());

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
}
