use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::audit::AuditLogger;
use crate::cli_mcp;
use crate::paths::AppPaths;
use crate::policy::{FilesystemMode, Policy, ResolvedPolicy};
use crate::provision::{self, ProvisionedAgent};

#[derive(Debug, Clone)]
pub struct PiCapabilities {
    pub has_no_builtin_tools: bool,
    pub has_exclude_tools: bool,
    pub has_no_extensions: bool,
    pub has_no_skills: bool,
    pub has_no_prompt_templates: bool,
    pub has_no_context_files: bool,
    pub has_no_approve: bool,
    pub has_use_theme: bool,
    pub has_system_prompt: bool,
    pub has_models_flag: bool,
}

impl Default for PiCapabilities {
    fn default() -> Self {
        Self {
            has_no_builtin_tools: true,
            has_exclude_tools: true,
            has_no_extensions: true,
            has_no_skills: true,
            has_no_prompt_templates: true,
            has_no_context_files: true,
            has_no_approve: true,
            has_use_theme: true,
            has_system_prompt: true,
            has_models_flag: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LaunchPlan {
    pub pi_binary: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub provisioned: ProvisionedAgent,
}

/// Discover `pi-rust` / `pi` executable across Windows, macOS, and Linux.
pub fn discover_pi_binary(explicit: &str) -> Result<PathBuf> {
    if !explicit.trim().is_empty() {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
        bail!("configured pi.binary '{}' does not exist", p.display());
    }

    let names: &[&str] = if cfg!(windows) {
        &["pi.exe", "pi-rust.exe", "pi.cmd"]
    } else {
        &["pi", "pi-rust"]
    };

    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    let mut fallbacks = Vec::new();
    if let Some(base) = directories::BaseDirs::new() {
        let home = base.home_dir();
        if cfg!(windows) {
            fallbacks.push(home.join(".local").join("bin").join("pi.exe"));
            fallbacks.push(home.join(".cargo").join("bin").join("pi.exe"));
            fallbacks.push(base.data_local_dir().join("Programs").join("pi").join("pi.exe"));
        } else {
            fallbacks.push(home.join(".local").join("bin").join("pi"));
            fallbacks.push(home.join(".cargo").join("bin").join("pi"));
            fallbacks.push(PathBuf::from("/opt/homebrew/bin/pi"));
            fallbacks.push(PathBuf::from("/usr/local/bin/pi"));
            fallbacks.push(PathBuf::from("/usr/bin/pi"));
        }
    }

    for candidate in fallbacks {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    bail!(
        "Could not find `pi` (pi-rust). Install it first:\n  {}",
        pi_rust_install_hint()
    );
}

pub fn pi_rust_install_hint() -> &'static str {
    if cfg!(windows) {
        "PowerShell: irm https://pi-rust.com/install.ps1 | iex"
    } else {
        "Shell: curl -fsSL https://pi-rust.com/install.sh | sh   (or: brew install yannelli/tap/pi)"
    }
}

/// Automatically download and install `pi-rust` using its official cross-platform installer,
/// then return the discovered binary path.
pub fn install_pi_rust() -> Result<PathBuf> {
    println!("Installing pi-rust...");

    let status = if cfg!(windows) {
        Command::new("powershell")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "irm https://pi-rust.com/install.ps1 | iex",
            ])
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .context("failed to run PowerShell to install pi-rust")?
    } else {
        Command::new("sh")
            .args(["-c", "curl -fsSL https://pi-rust.com/install.sh | sh"])
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .context("failed to run shell installer for pi-rust")?
    };

    if !status.success() {
        bail!(
            "pi-rust installer exited with {status}. You can install it manually:\n  {}",
            pi_rust_install_hint()
        );
    }

    discover_pi_binary("").context(
        "pi-rust installer finished, but `pi` was not found in PATH or standard install dirs. \
Restart your terminal or set `pi.binary` in policy.toml.",
    )
}

/// Discover `pi` or install `pi-rust` automatically if missing (unless `explicit` path was given).
pub fn ensure_pi_binary(explicit: &str, auto_install: bool) -> Result<PathBuf> {
    match discover_pi_binary(explicit) {
        Ok(bin) => Ok(bin),
        Err(err) => {
            if auto_install && explicit.trim().is_empty() {
                install_pi_rust()
            } else {
                Err(err)
            }
        }
    }
}

pub fn probe_pi_capabilities(pi_binary: &Path) -> PiCapabilities {
    let output = Command::new(pi_binary)
        .arg("--help")
        .stdin(Stdio::null())
        .output();

    let Ok(out) = output else {
        return PiCapabilities::default();
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_capabilities_from_help(&text)
}

pub fn parse_capabilities_from_help(help_text: &str) -> PiCapabilities {
    PiCapabilities {
        has_no_builtin_tools: help_text.contains("--no-builtin-tools"),
        has_exclude_tools: help_text.contains("--exclude-tools"),
        has_no_extensions: help_text.contains("--no-extensions"),
        has_no_skills: help_text.contains("--no-skills"),
        has_no_prompt_templates: help_text.contains("--no-prompt-templates"),
        has_no_context_files: help_text.contains("--no-context-files"),
        has_no_approve: help_text.contains("--no-approve"),
        has_use_theme: help_text.contains("--use-theme"),
        has_system_prompt: help_text.contains("--system-prompt"),
        has_models_flag: help_text.contains("--models"),
    }
}

pub fn build_launch_plan(
    paths: &AppPaths,
    resolved: &ResolvedPolicy,
    self_exe: &Path,
    extra_args: &[String],
    auto_install_pi: bool,
) -> Result<LaunchPlan> {
    let provisioned = provision::provision_agent_dir(paths, resolved, self_exe)?;
    let pi_binary = ensure_pi_binary(&resolved.policy.pi.binary, auto_install_pi)?;
    let caps = probe_pi_capabilities(&pi_binary);
    let args = build_pi_args(&resolved.policy, &provisioned, &caps, extra_args);
    let env = build_sanitized_env(&resolved.policy, &provisioned);

    Ok(LaunchPlan {
        pi_binary,
        args,
        cwd: provisioned.sandbox_dir.clone(),
        env,
        provisioned,
    })
}

pub fn build_pi_args(
    policy: &Policy,
    provisioned: &ProvisionedAgent,
    caps: &PiCapabilities,
    extra_args: &[String],
) -> Vec<String> {
    let mut args = vec![
        "--agent-dir".to_string(),
        provisioned.agent_dir.to_string_lossy().to_string(),
    ];

    if caps.has_no_extensions {
        args.push("--no-extensions".to_string());
    }
    args.push("-e".to_string());
    args.push(provisioned.extension_path.to_string_lossy().to_string());

    if caps.has_no_skills {
        args.push("--no-skills".to_string());
    }
    if caps.has_no_prompt_templates {
        args.push("--no-prompt-templates".to_string());
    }
    if caps.has_no_context_files {
        args.push("--no-context-files".to_string());
    }
    if caps.has_no_approve {
        args.push("--no-approve".to_string());
    }
    if caps.has_use_theme {
        args.push("--use-theme".to_string());
        args.push("pi-kids".to_string());
    }
    if caps.has_system_prompt {
        args.push("--system-prompt".to_string());
        args.push(provisioned.system_prompt_path.to_string_lossy().to_string());
    }

    match policy.host.filesystem_mode {
        FilesystemMode::Disabled => {
            if caps.has_no_builtin_tools {
                args.push("--no-builtin-tools".to_string());
            }
            if caps.has_exclude_tools {
                args.push("--exclude-tools".to_string());
                args.push("bash,powershell,write,edit,read,grep,find,ls,codemode".to_string());
            }
        }
        FilesystemMode::SandboxOnly => {
            if caps.has_exclude_tools {
                args.push("--exclude-tools".to_string());
                args.push("bash,powershell,codemode".to_string());
            }
        }
    }

    if !policy.pi.model.trim().is_empty() {
        args.push("--model".to_string());
        args.push(policy.pi.model.trim().to_string());
    }

    if caps.has_models_flag {
        if !policy.pi.models.is_empty() {
            args.push("--models".to_string());
            args.push(policy.pi.models.join(","));
        } else if !policy.pi.model.trim().is_empty() {
            // Lock scoped model list to the single parent-configured model
            args.push("--models".to_string());
            args.push(policy.pi.model.trim().to_string());
        }
    }

    if !policy.pi.thinking.trim().is_empty() {
        args.push("--thinking".to_string());
        args.push(policy.pi.thinking.trim().to_string());
    }

    if !extra_args.is_empty() {
        args.push("--".to_string());
        args.extend(extra_args.iter().cloned());
    }

    args
}

/// Strip host environment secrets and pass only minimal OS vars + allowlisted API keys + Pi Kids vars.
pub fn build_sanitized_env(
    policy: &Policy,
    provisioned: &ProvisionedAgent,
) -> BTreeMap<String, String> {
    let source: BTreeMap<String, String> = env::vars().collect();
    build_sanitized_env_from(&source, policy, provisioned)
}

pub fn build_sanitized_env_from(
    source_env: &BTreeMap<String, String>,
    policy: &Policy,
    provisioned: &ProvisionedAgent,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();

    let os_allowlist: &[&str] = if cfg!(windows) {
        &[
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "HOMEDRIVE",
            "HOMEPATH",
            "PATHEXT",
            "PATH",
            "TEMP",
            "TMP",
            "WT_SESSION",
            "TERM",
            "COLORTERM",
            "TERM_PROGRAM",
        ]
    } else {
        &[
            "HOME",
            "USER",
            "LOGNAME",
            "PATH",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TERM",
            "COLORTERM",
            "TERM_PROGRAM",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ]
    };

    for &key in os_allowlist {
        if let Some((orig_k, v)) = find_env_key(source_env, key) {
            out.insert(orig_k, v);
        }
    }

    for key in &policy.host.forward_env {
        if let Some((orig_k, v)) = find_env_key(source_env, key) {
            out.insert(orig_k, v);
        }
    }

    let mut allowed_servers: Vec<&str> = policy
        .enabled_mcp_servers()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    if !policy.enabled_cli_tools().is_empty() {
        allowed_servers.push(cli_mcp::CLI_MCP_SERVER_NAME);
    }

    out.insert(
        "PI_CODING_AGENT_DIR".into(),
        provisioned.agent_dir.to_string_lossy().to_string(),
    );
    out.insert(
        "PI_KIDS_SANDBOX_DIR".into(),
        provisioned.sandbox_dir.to_string_lossy().to_string(),
    );
    out.insert(
        "PI_KIDS_FS_MODE".into(),
        policy.host.filesystem_mode.as_str().to_string(),
    );
    out.insert(
        "PI_KIDS_ALLOWED_MCP_SERVERS".into(),
        allowed_servers.join(","),
    );
    out.insert("PI_KIDS_PROFILE_TITLE".into(), policy.profile.title.clone());
    out.insert("PI_KIDS_PROFILE_BADGE".into(), policy.profile.badge.clone());
    out.insert("PI_SKIP_VERSION_CHECK".into(), "1".into());
    // Disable pi-rust marketplace browsing/downloads & startup update checks
    out.insert("PI_OFFLINE".into(), "1".into());
    out.insert("PI_MARKETPLACE_URL".into(), "http://127.0.0.1:0".into());

    out
}

fn find_env_key(source: &BTreeMap<String, String>, target: &str) -> Option<(String, String)> {
    if let Some(v) = source.get(target) {
        return Some((target.to_string(), v.clone()));
    }
    if cfg!(windows) {
        for (k, v) in source {
            if k.eq_ignore_ascii_case(target) {
                return Some((k.clone(), v.clone()));
            }
        }
    }
    None
}

pub fn run_launch(
    paths: &AppPaths,
    resolved: &ResolvedPolicy,
    dry_run: bool,
    extra_args: &[String],
) -> Result<ExitCode> {
    let self_exe = env::current_exe().context("failed to determine current pi-kids binary path")?;
    let plan = build_launch_plan(paths, resolved, &self_exe, extra_args, !dry_run)?;

    if dry_run {
        println!("Pi Kids Launch Plan (dry run)");
        println!("  Policy source : {}", resolved.source_label);
        println!("  Profile       : {} ({})", resolved.policy.profile.name, resolved.policy.profile.title);
        println!("  Host FS mode  : {}", resolved.policy.host.filesystem_mode.as_str());
        println!("  Sandbox CWD   : {}", plan.cwd.display());
        println!("  Managed agent : {}", plan.provisioned.agent_dir.display());
        println!("  Pi binary     : {}", plan.pi_binary.display());
        println!("  Pi args       : {:?}", plan.args);
        let env_keys: Vec<&String> = plan.env.keys().collect();
        println!("  Sanitized env : {} keys ({:?})", env_keys.len(), env_keys);
        return Ok(ExitCode::SUCCESS);
    }

    let _lock_guard = provision::AgentLockGuard::capture(&plan.provisioned.agent_dir)?;

    let audit = AuditLogger::new(paths.logs_dir.clone());
    let mcp_names: Vec<&str> = resolved
        .policy
        .enabled_mcp_servers()
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    audit.record_event(
        "pi-kids",
        "session_start",
        "info",
        None,
        &json!({
            "profile": resolved.policy.profile.name,
            "model": resolved.policy.pi.model,
            "fs_mode": resolved.policy.host.filesystem_mode.as_str(),
            "mcp_servers": mcp_names,
        }),
    );

    let started = Instant::now();
    let mut cmd = Command::new(&plan.pi_binary);
    cmd.args(&plan.args)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(&plan.env)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .with_context(|| format!("failed to execute {}", plan.pi_binary.display()))?;

    let code = status.code().unwrap_or(1).clamp(0, 255) as u8;
    audit.record_event(
        "pi-kids",
        "session_end",
        "info",
        None,
        &json!({
            "profile": resolved.policy.profile.name,
            "exit_code": code,
            "duration_secs": started.elapsed().as_secs(),
        }),
    );
    Ok(ExitCode::from(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles;

    #[test]
    fn env_sanitization_strips_unrelated_host_secrets() {
        let mut host_env = BTreeMap::new();
        host_env.insert("PATH".into(), "/usr/bin".into());
        host_env.insert("HOME".into(), "/home/kid".into());
        host_env.insert("ANTHROPIC_API_KEY".into(), "sk-ant-test".into());
        host_env.insert("AWS_SECRET_ACCESS_KEY".into(), "super-secret-aws".into());
        host_env.insert("GITHUB_TOKEN".into(), "ghp_secret".into());
        host_env.insert("SSH_AUTH_SOCK".into(), "/tmp/ssh.sock".into());

        let policy = Policy::from_toml_str(profiles::PROFILE_ROBLOX_TOML).unwrap();
        let provisioned = ProvisionedAgent {
            agent_dir: PathBuf::from("/tmp/agent"),
            sandbox_dir: PathBuf::from("/tmp/sandbox"),
            extension_path: PathBuf::from("/tmp/agent/extensions/kids-guard.ts"),
            system_prompt_path: PathBuf::from("/tmp/agent/SYSTEM.md"),
            theme_path: PathBuf::from("/tmp/agent/themes/pi-kids.json"),
            settings_path: PathBuf::from("/tmp/agent/settings.json"),
            mcp_config_path: PathBuf::from("/tmp/agent/mcp.json"),
        };

        let sanitized = build_sanitized_env_from(&host_env, &policy, &provisioned);
        assert!(sanitized.contains_key("ANTHROPIC_API_KEY"));
        assert!(sanitized.contains_key("PI_CODING_AGENT_DIR"));
        assert!(!sanitized.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert!(!sanitized.contains_key("GITHUB_TOKEN"));
        assert!(!sanitized.contains_key("SSH_AUTH_SOCK"));
    }

    #[test]
    fn disabled_fs_mode_excludes_all_builtin_tools() {
        let policy = Policy::from_toml_str(profiles::PROFILE_ROBLOX_TOML).unwrap();
        let provisioned = ProvisionedAgent {
            agent_dir: PathBuf::from("/tmp/agent"),
            sandbox_dir: PathBuf::from("/tmp/sandbox"),
            extension_path: PathBuf::from("/tmp/agent/extensions/kids-guard.ts"),
            system_prompt_path: PathBuf::from("/tmp/agent/SYSTEM.md"),
            theme_path: PathBuf::from("/tmp/agent/themes/pi-kids.json"),
            settings_path: PathBuf::from("/tmp/agent/settings.json"),
            mcp_config_path: PathBuf::from("/tmp/agent/mcp.json"),
        };
        let args = build_pi_args(&policy, &provisioned, &PiCapabilities::default(), &[]);
        assert!(args.contains(&"--no-builtin-tools".to_string()));
        assert!(args.contains(&"--no-approve".to_string()));
        assert!(args.contains(&"--no-context-files".to_string()));
        assert!(args.contains(&"bash,powershell,write,edit,read,grep,find,ls,codemode".to_string()));
    }
}
