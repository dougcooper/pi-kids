use std::env;
use std::process::{Command, ExitCode};

use anyhow::Result;

use crate::discovery;
use crate::launcher;
use crate::mcp_proxy;
use crate::paths::AppPaths;
use crate::policy::ResolvedPolicy;

pub fn run_doctor(
    paths: &AppPaths,
    resolved: &ResolvedPolicy,
    skip_mcp_probe: bool,
) -> Result<ExitCode> {
    let policy = &resolved.policy;
    let mut failures = 0usize;

    println!("=== Pi Kids Doctor ===");
    println!("[OK] Policy loaded : {}", resolved.source_label);
    println!(
        "[OK] Profile       : {} ({})",
        policy.profile.name, policy.profile.title
    );
    println!(
        "[OK] Host FS mode  : {}",
        policy.host.filesystem_mode.as_str()
    );

    // 1. Pi binary
    match launcher::discover_pi_binary(&policy.pi.binary) {
        Ok(bin) => {
            let ver = Command::new(&bin)
                .arg("--version")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown version".to_string());
            println!("[OK] Pi binary     : {} ({})", bin.display(), ver);
        }
        Err(err) => {
            println!("[FAIL] Pi binary   : {err}");
            failures += 1;
        }
    }

    // 2. Sandbox dir
    let sandbox_dir = policy.resolved_sandbox_dir(paths);
    if sandbox_dir.is_dir() {
        println!("[OK] Sandbox dir   : {}", sandbox_dir.display());
    } else {
        println!(
            "[WARN] Sandbox dir : {} (will be created on first launch)",
            sandbox_dir.display()
        );
    }

    // 3. Managed auth / custom endpoints or forwarded API key env
    let auth_file = paths.agent_dir.join("auth.json");
    let models_file = paths.agent_dir.join("models.json");
    let env_keys_present: Vec<&String> = policy
        .host
        .forward_env
        .iter()
        .filter(|k| env::var(k).map(|v| !v.trim().is_empty()).unwrap_or(false))
        .collect();
    if auth_file.is_file() || models_file.is_file() {
        let mut sources = Vec::new();
        if auth_file.is_file() {
            sources.push(format!("{}", auth_file.display()));
        }
        if models_file.is_file() {
            sources.push(format!("{} (custom endpoint)", models_file.display()));
        }
        println!("[OK] Auth / Models : {}", sources.join(", "));
    } else if !env_keys_present.is_empty() {
        println!(
            "[OK] Auth          : forwarded env {:?}",
            env_keys_present
        );
    } else {
        println!(
            "[WARN] Auth        : no auth.json, models.json, or forwarded API key env vars set (run `pi-kids setup`)"
        );
    }

    // 4. MCP servers
    let enabled = policy.enabled_mcp_servers();
    if enabled.is_empty() {
        println!("[OK] MCP servers   : none enabled (sandbox-only / local mode)");
    } else {
        for (name, cfg) in enabled {
            match discovery::resolve_upstream(name, cfg, None, &[]) {
                Ok(upstream) => {
                    println!(
                        "[OK] MCP '{name}' upstream : {} {:?}",
                        upstream.command, upstream.args
                    );
                    if !skip_mcp_probe {
                        match mcp_proxy::probe_upstream(name, cfg) {
                            Ok(summary) => {
                                println!(
                                    "[OK] MCP '{name}' probe    : {} total upstream tools -> {} allowed, {} filtered out",
                                    summary.total_upstream_tools,
                                    summary.allowed_tools.len(),
                                    summary.filtered_out_tools.len()
                                );
                            }
                            Err(err) => {
                                println!("[FAIL] MCP '{name}' probe  : {err}");
                                failures += 1;
                            }
                        }
                    }
                }
                Err(err) => {
                    println!("[FAIL] MCP '{name}'        : {err}");
                    failures += 1;
                }
            }
        }
    }

    println!();
    if failures == 0 {
        println!("All required checks passed!");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("{failures} check(s) failed. Fix the items marked [FAIL] above and re-run `pi-kids doctor`.");
        Ok(ExitCode::from(1))
    }
}
