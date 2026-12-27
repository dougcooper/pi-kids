use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::profiles;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    #[serde(default)]
    pub profile: ProfileConfig,

    #[serde(default)]
    pub pi: PiConfig,

    #[serde(default)]
    pub host: HostConfig,

    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,

    #[serde(default)]
    pub cli_tools: BTreeMap<String, CliToolConfig>,

    #[serde(default)]
    pub guards: GuardsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileConfig {
    #[serde(default = "default_profile_name")]
    pub name: String,

    #[serde(default = "default_profile_title")]
    pub title: String,

    #[serde(default = "default_profile_badge")]
    pub badge: String,

    #[serde(default = "default_prompt_preset")]
    pub system_prompt_preset: String,

    #[serde(default)]
    pub system_prompt_file: String,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            name: default_profile_name(),
            title: default_profile_title(),
            badge: default_profile_badge(),
            system_prompt_preset: default_prompt_preset(),
            system_prompt_file: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PiConfig {
    #[serde(default)]
    pub binary: String,

    #[serde(default)]
    pub model: String,

    #[serde(default)]
    pub models: Vec<String>,

    #[serde(default = "default_thinking")]
    pub thinking: String,
}

impl Default for PiConfig {
    fn default() -> Self {
        Self {
            binary: String::new(),
            model: String::new(),
            models: Vec::new(),
            thinking: default_thinking(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemMode {
    Disabled,
    SandboxOnly,
}

impl Default for FilesystemMode {
    fn default() -> Self {
        Self::Disabled
    }
}

impl FilesystemMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::SandboxOnly => "sandbox_only",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    #[serde(default)]
    pub filesystem_mode: FilesystemMode,

    #[serde(default)]
    pub sandbox_dir: String,

    #[serde(default = "default_forward_env")]
    pub forward_env: Vec<String>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            filesystem_mode: FilesystemMode::Disabled,
            sandbox_dir: String::new(),
            forward_env: default_forward_env(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,

    #[serde(default)]
    pub description: String,

    #[serde(default)]
    pub discovery: String,

    #[serde(default)]
    pub command: String,

    #[serde(default)]
    pub args: Vec<String>,

    #[serde(default)]
    pub env: BTreeMap<String, String>,

    #[serde(default)]
    pub allow_unknown_tools: bool,

    #[serde(default = "default_rate_limit")]
    pub max_calls_per_minute: u32,

    #[serde(default)]
    pub content_guards: Vec<String>,

    #[serde(default)]
    pub custom_deny_patterns: Vec<String>,

    #[serde(default)]
    pub allowed_tools: Vec<String>,

    #[serde(default)]
    pub blocked_tools: Vec<String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            description: String::new(),
            discovery: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            allow_unknown_tools: false,
            max_calls_per_minute: default_rate_limit(),
            content_guards: Vec::new(),
            custom_deny_patterns: Vec::new(),
            allowed_tools: Vec::new(),
            blocked_tools: Vec::new(),
        }
    }
}

impl McpServerConfig {
    /// Enforce denylist-first, allowlist-second, default-deny-unless-allow_unknown_tools.
    pub fn is_tool_allowed(&self, tool_name: &str) -> bool {
        if self.blocked_tools.iter().any(|t| matches_pattern(t, tool_name)) {
            return false;
        }
        if self.allowed_tools.iter().any(|t| matches_pattern(t, tool_name)) {
            return true;
        }
        self.allow_unknown_tools
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliToolConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,

    #[serde(default)]
    pub description: String,

    pub command: String,

    #[serde(default)]
    pub fixed_args: Vec<String>,

    #[serde(default)]
    pub allowed_args_regex: Vec<String>,

    #[serde(default)]
    pub denied_args_regex: Vec<String>,

    #[serde(default)]
    pub env: BTreeMap<String, String>,

    #[serde(default = "default_cli_timeout")]
    pub timeout_seconds: u32,

    #[serde(default)]
    pub allow_outside_sandbox: bool,
}

impl Default for CliToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            description: String::new(),
            command: String::new(),
            fixed_args: Vec::new(),
            allowed_args_regex: Vec::new(),
            denied_args_regex: Vec::new(),
            env: BTreeMap::new(),
            timeout_seconds: default_cli_timeout(),
            allow_outside_sandbox: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuardsConfig {
    #[serde(default)]
    pub luau: LuauGuardConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LuauGuardConfig {
    #[serde(default = "default_true")]
    pub block_http_service: bool,

    #[serde(default = "default_true")]
    pub block_numeric_require: bool,

    #[serde(default = "default_true")]
    pub block_loadstring: bool,

    #[serde(default = "default_true")]
    pub block_root_clear_all: bool,

    #[serde(default = "default_luau_guarded_tools")]
    pub guarded_tools: Vec<String>,
}

impl Default for LuauGuardConfig {
    fn default() -> Self {
        Self {
            block_http_service: true,
            block_numeric_require: true,
            block_loadstring: true,
            block_root_clear_all: true,
            guarded_tools: default_luau_guarded_tools(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedPolicy {
    pub policy: Policy,
    pub source_path: Option<PathBuf>,
    pub source_label: String,
}

impl Policy {
    pub fn from_toml_str(src: &str) -> Result<Self> {
        let policy: Policy = toml::from_str(src).context("failed to parse policy TOML")?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn load_file(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read policy file {}", path.display()))?;
        Self::from_toml_str(&raw)
            .with_context(|| format!("invalid policy file {}", path.display()))
    }

    /// Resolve active policy in precedence order:
    /// 1. Explicit `--policy <path>`
    /// 2. Explicit `--profile <name>` (`<data_dir>/profiles/<name>.toml`, then built-in preset)
    /// 3. System read-only parent override (`/etc/pi-kids/policy.toml`, `%PROGRAMDATA%\PiKids\policy.toml`, etc.)
    /// 4. Selected default profile in `<data_dir>/default-profile` (`profiles/<name>.toml` or built-in preset)
    /// 5. Legacy user `<data_dir>/policy.toml`
    /// 6. Built-in default preset (`roblox`)
    pub fn resolve(
        paths: &AppPaths,
        explicit_policy: Option<&Path>,
        explicit_profile: Option<&str>,
    ) -> Result<ResolvedPolicy> {
        if let Some(path) = explicit_policy {
            let policy = Self::load_file(path)?;
            return Ok(ResolvedPolicy {
                policy,
                source_path: Some(path.to_path_buf()),
                source_label: path.display().to_string(),
            });
        }

        if let Some(profile_name) = explicit_profile {
            return Self::resolve_named_profile(paths, profile_name);
        }

        if let Some(sys_override) = &paths.system_policy_override {
            if sys_override.exists() {
                let policy = Self::load_file(sys_override)?;
                return Ok(ResolvedPolicy {
                    policy,
                    source_path: Some(sys_override.clone()),
                    source_label: format!("system override {}", sys_override.display()),
                });
            }
        }

        if let Some(default_name) = read_default_profile(paths) {
            return Self::resolve_named_profile(paths, &default_name);
        }

        if paths.default_policy_file.exists() {
            let policy = Self::load_file(&paths.default_policy_file)?;
            return Ok(ResolvedPolicy {
                policy,
                source_path: Some(paths.default_policy_file.clone()),
                source_label: paths.default_policy_file.display().to_string(),
            });
        }

        let default_toml = profiles::builtin_profile_toml(profiles::DEFAULT_PROFILE)
            .expect("default profile must exist");
        let policy = Self::from_toml_str(default_toml)?;
        Ok(ResolvedPolicy {
            policy,
            source_path: None,
            source_label: format!("built-in default preset '{}'", profiles::DEFAULT_PROFILE),
        })
    }

    pub fn resolve_named_profile(paths: &AppPaths, profile_name: &str) -> Result<ResolvedPolicy> {
        let custom_path = paths.profile_policy_path(profile_name);
        if custom_path.exists() {
            let policy = Self::load_file(&custom_path)?;
            return Ok(ResolvedPolicy {
                policy,
                source_path: Some(custom_path.clone()),
                source_label: custom_path.display().to_string(),
            });
        }
        if let Some(preset_toml) = profiles::builtin_profile_toml(profile_name) {
            let policy = Self::from_toml_str(preset_toml)?;
            return Ok(ResolvedPolicy {
                policy,
                source_path: None,
                source_label: format!("built-in preset '{profile_name}'"),
            });
        }
        bail!(
            "unknown profile '{profile_name}'. Run `pi-kids profile list` to see available profiles, or create one with `pi-kids profile add {profile_name}`."
        );
    }

    pub fn validate(&self) -> Result<()> {
        for (name, server) in &self.mcp_servers {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                bail!(
                    "invalid MCP server name '{name}': must contain only letters, digits, '_', or '-'"
                );
            }
            for pattern in &server.custom_deny_patterns {
                Regex::new(pattern).with_context(|| {
                    format!("invalid regex in mcp_servers.{name}.custom_deny_patterns: {pattern}")
                })?;
            }
        }
        for (name, tool) in &self.cli_tools {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                bail!(
                    "invalid CLI tool name '{name}': must contain only letters, digits, '_', or '-'"
                );
            }
            if tool.command.trim().is_empty() {
                bail!("cli_tools.{name}.command cannot be empty");
            }
            for pattern in &tool.allowed_args_regex {
                Regex::new(pattern).with_context(|| {
                    format!("invalid regex in cli_tools.{name}.allowed_args_regex: {pattern}")
                })?;
            }
            for pattern in &tool.denied_args_regex {
                Regex::new(pattern).with_context(|| {
                    format!("invalid regex in cli_tools.{name}.denied_args_regex: {pattern}")
                })?;
            }
        }
        Ok(())
    }

    pub fn enabled_mcp_servers(&self) -> Vec<(&str, &McpServerConfig)> {
        self.mcp_servers
            .iter()
            .filter(|(_, cfg)| cfg.enabled)
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }

    pub fn enabled_cli_tools(&self) -> Vec<(&str, &CliToolConfig)> {
        self.cli_tools
            .iter()
            .filter(|(_, cfg)| cfg.enabled)
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }

    pub fn resolved_sandbox_dir(&self, paths: &AppPaths) -> PathBuf {
        if self.host.sandbox_dir.trim().is_empty() {
            paths.default_sandbox_dir.clone()
        } else {
            PathBuf::from(self.host.sandbox_dir.trim())
        }
    }

    pub fn resolve_system_prompt(&self) -> Result<String> {
        let custom_file = self.profile.system_prompt_file.trim();
        if !custom_file.is_empty() {
            return fs::read_to_string(custom_file)
                .with_context(|| format!("failed to read system_prompt_file '{custom_file}'"));
        }
        let preset = self.profile.system_prompt_preset.trim();
        Ok(profiles::builtin_prompt(preset).to_string())
    }
}

pub fn read_default_profile(paths: &AppPaths) -> Option<String> {
    fs::read_to_string(&paths.default_profile_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn write_default_profile(paths: &AppPaths, profile_name: &str) -> Result<()> {
    fs::create_dir_all(&paths.data_dir)?;
    fs::write(&paths.default_profile_file, format!("{profile_name}\n"))
        .with_context(|| format!("failed to write {}", paths.default_profile_file.display()))
}

/// Supports exact match or `*` glob wildcard.
fn matches_pattern(pattern: &str, value: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == value;
    }
    let escaped = regex::escape(pattern).replace("\\*", ".*");
    Regex::new(&format!("^{escaped}$"))
        .map(|re| re.is_match(value))
        .unwrap_or(false)
}

fn default_profile_name() -> String {
    profiles::DEFAULT_PROFILE.to_string()
}

fn default_profile_title() -> String {
    "Pi Kids — Game Builder".to_string()
}

fn default_profile_badge() -> String {
    "Safe Mode: Host Locked".to_string()
}

fn default_prompt_preset() -> String {
    "general".to_string()
}

fn default_thinking() -> String {
    "medium".to_string()
}

fn default_true() -> bool {
    true
}

fn default_rate_limit() -> u32 {
    60
}

fn default_cli_timeout() -> u32 {
    30
}

fn default_forward_env() -> Vec<String> {
    vec![
        "ANTHROPIC_API_KEY".into(),
        "OPENAI_API_KEY".into(),
        "GEMINI_API_KEY".into(),
        "OPENROUTER_API_KEY".into(),
        "OPENCODE_API_KEY".into(),
    ]
}

fn default_luau_guarded_tools() -> Vec<String> {
    vec!["execute_luau".into(), "multi_edit".into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roblox_preset_parses_and_enforces_rules() {
        let toml_src = profiles::builtin_profile_toml("roblox").unwrap();
        let policy = Policy::from_toml_str(toml_src).unwrap();
        assert_eq!(policy.profile.name, "roblox");
        assert_eq!(policy.host.filesystem_mode, FilesystemMode::Disabled);

        let rbx = policy.mcp_servers.get("roblox_studio").unwrap();
        assert!(rbx.is_tool_allowed("script_read"));
        assert!(rbx.is_tool_allowed("execute_luau"));
        assert!(!rbx.is_tool_allowed("open_cloud_invoke"));
        assert!(!rbx.is_tool_allowed("http_get"));
        assert!(!rbx.is_tool_allowed("insert_asset"));
        assert!(!rbx.is_tool_allowed("brand_new_unknown_tool"));
    }

    #[test]
    fn blocked_always_beats_allowed_and_glob() {
        let cfg = McpServerConfig {
            allowed_tools: vec!["scene_*".into(), "delete_all".into()],
            blocked_tools: vec!["delete_*".into()],
            allow_unknown_tools: false,
            ..Default::default()
        };
        assert!(cfg.is_tool_allowed("scene_list"));
        assert!(!cfg.is_tool_allowed("delete_all"));
        assert!(!cfg.is_tool_allowed("delete_node"));
        assert!(!cfg.is_tool_allowed("other_tool"));
    }

    #[test]
    fn sandbox_preset_parses_cleanly() {
        let toml_src = profiles::builtin_profile_toml("sandbox").unwrap();
        let policy = Policy::from_toml_str(toml_src).unwrap();
        assert_eq!(policy.profile.name, "sandbox");
        assert_eq!(policy.host.filesystem_mode, FilesystemMode::SandboxOnly);
        assert!(policy.mcp_servers.is_empty());
    }

    #[test]
    fn rejects_invalid_server_name_or_regex() {
        let bad_name = r#"
[mcp_servers."bad name!"]
enabled = true
"#;
        assert!(Policy::from_toml_str(bad_name).is_err());

        let bad_regex = r#"
[mcp_servers.godot]
enabled = true
custom_deny_patterns = ["[unclosed"]
"#;
        assert!(Policy::from_toml_str(bad_regex).is_err());
    }
}
