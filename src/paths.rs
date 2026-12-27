use std::env;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::{BaseDirs, UserDirs};

/// Resolved cross-platform directory layout for Pi Kids.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub agent_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub profiles_dir: PathBuf,
    pub default_policy_file: PathBuf,
    pub default_profile_file: PathBuf,
    pub system_policy_override: Option<PathBuf>,
    pub default_sandbox_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        if let Ok(custom_home) = env::var("PI_KIDS_HOME") {
            if !custom_home.trim().is_empty() {
                let root = PathBuf::from(custom_home);
                return Ok(Self::from_root(root.clone(), None, root.join("workspace")));
            }
        }

        let data_dir = default_data_dir()?;
        let default_sandbox_dir = default_sandbox_dir()?;
        let system_policy_override = system_policy_override_path();

        Ok(Self::from_root(
            data_dir,
            system_policy_override,
            default_sandbox_dir,
        ))
    }

    pub fn from_root(
        data_dir: PathBuf,
        system_policy_override: Option<PathBuf>,
        default_sandbox_dir: PathBuf,
    ) -> Self {
        Self {
            agent_dir: data_dir.join("agent"),
            logs_dir: data_dir.join("logs"),
            profiles_dir: data_dir.join("profiles"),
            default_policy_file: data_dir.join("policy.toml"),
            default_profile_file: data_dir.join("default-profile"),
            system_policy_override,
            default_sandbox_dir,
            data_dir,
        }
    }

    pub fn profile_policy_path(&self, name: &str) -> PathBuf {
        self.profiles_dir.join(format!("{name}.toml"))
    }

    pub fn ensure_dirs(&self, sandbox_dir: &Path) -> Result<()> {
        for dir in [
            &self.data_dir,
            &self.agent_dir,
            &self.logs_dir,
            &self.profiles_dir,
            sandbox_dir,
        ] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create directory {}", dir.display()))?;
        }
        Ok(())
    }
}

fn default_data_dir() -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            if !local_app_data.trim().is_empty() {
                return Ok(PathBuf::from(local_app_data).join("PiKids"));
            }
        }
        let base = BaseDirs::new().context("could not resolve Windows user directories")?;
        return Ok(base.data_local_dir().join("PiKids"));
    }

    #[cfg(target_os = "macos")]
    {
        let base = BaseDirs::new().context("could not resolve macOS user directories")?;
        return Ok(base.data_dir().join("PiKids"));
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let base = BaseDirs::new().context("could not resolve XDG user directories")?;
        Ok(base.data_local_dir().join("pi-kids"))
    }
}

fn default_sandbox_dir() -> Result<PathBuf> {
    if let Some(user_dirs) = UserDirs::new() {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            if let Some(docs) = user_dirs.document_dir() {
                return Ok(docs.join("PiKidsWorkspace"));
            }
        }
        return Ok(user_dirs.home_dir().join("PiKidsWorkspace"));
    }

    let base = BaseDirs::new().context("could not resolve user home directory")?;
    Ok(base.home_dir().join("PiKidsWorkspace"))
}

fn system_policy_override_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        env::var("PROGRAMDATA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|p| PathBuf::from(p).join("PiKids").join("policy.toml"))
    }

    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from(
            "/Library/Application Support/PiKids/policy.toml",
        ))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Some(PathBuf::from("/etc/pi-kids/policy.toml"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_root_builds_expected_subpaths() {
        let root = PathBuf::from("/tmp/pi-kids-test");
        let paths = AppPaths::from_root(root.clone(), None, root.join("workspace"));
        assert_eq!(paths.agent_dir, root.join("agent"));
        assert_eq!(paths.logs_dir, root.join("logs"));
        assert_eq!(paths.profiles_dir, root.join("profiles"));
        assert_eq!(paths.default_policy_file, root.join("policy.toml"));
        assert_eq!(
            paths.profile_policy_path("godot"),
            root.join("profiles").join("godot.toml")
        );
    }
}
