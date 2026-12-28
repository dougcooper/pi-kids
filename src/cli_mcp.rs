use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};

use crate::audit::AuditLogger;
use crate::policy::{CliToolConfig, Policy};

const MAX_OUTPUT_BYTES: usize = 32 * 1024;
pub const CLI_MCP_SERVER_NAME: &str = "cli_tools";

/// Built-in stdio JSON-RPC 2.0 MCP server exposing strictly allowlisted `[cli_tools.<name>]`
/// entries from `policy.toml` without ever spawning a shell (`sh -c` / `cmd.exe /c`).
pub fn run_cli_mcp(policy: &Policy, sandbox_dir: &Path, logs_dir: &Path) -> Result<()> {
    let audit = AuditLogger::new(logs_dir.to_path_buf());
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in BufReader::new(stdin).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let Some(id) = req.get("id") else {
            continue; // notification
        };

        let resp = match method {
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            }),
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "pi-kids-cli-tools",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            "tools/list" => {
                let tools: Vec<Value> = policy
                    .enabled_cli_tools()
                    .into_iter()
                    .map(|(name, cfg)| {
                        let desc = if cfg.description.trim().is_empty() {
                            format!("Run allowlisted local CLI tool '{}'", cfg.command)
                        } else {
                            cfg.description.clone()
                        };
                        json!({
                            "name": format!("run_{name}"),
                            "description": desc,
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "args": {
                                        "type": "array",
                                        "items": { "type": "string" },
                                        "description": "Arguments passed directly to the executable (no shell expansion)."
                                    }
                                },
                                "additionalProperties": false
                            }
                        })
                    })
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": tools }
                })
            }
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                let result = handle_cli_tool_call(tool_name, &arguments, policy, sandbox_dir, &audit);
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method {method}") }
            }),
        };

        writeln!(stdout, "{resp}")?;
        stdout.flush()?;
    }

    Ok(())
}

fn handle_cli_tool_call(
    tool_name: &str,
    arguments: &Value,
    policy: &Policy,
    sandbox_dir: &Path,
    audit: &AuditLogger,
) -> Value {
    let Some(cli_name) = tool_name.strip_prefix("run_") else {
        let reason = format!("Unknown CLI tool '{tool_name}'");
        audit.record(CLI_MCP_SERVER_NAME, tool_name, false, Some(&reason), arguments);
        return tool_error(&reason);
    };

    let Some(cfg) = policy.cli_tools.get(cli_name).filter(|c| c.enabled) else {
        let reason = format!("CLI tool '{cli_name}' is not enabled in policy.toml");
        audit.record(CLI_MCP_SERVER_NAME, tool_name, false, Some(&reason), arguments);
        return tool_error(&reason);
    };

    let user_args: Vec<String> = match arguments.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    let reason = "All items in 'args' must be strings".to_string();
                    audit.record(CLI_MCP_SERVER_NAME, tool_name, false, Some(&reason), arguments);
                    return tool_error(&reason);
                };
                out.push(s.to_string());
            }
            out
        }
        Some(_) => {
            let reason = "'args' must be an array of strings".to_string();
            audit.record(CLI_MCP_SERVER_NAME, tool_name, false, Some(&reason), arguments);
            return tool_error(&reason);
        }
    };

    if let Err(reason) = validate_args(&user_args, cfg, sandbox_dir) {
        audit.record(CLI_MCP_SERVER_NAME, tool_name, false, Some(&reason), arguments);
        return tool_error(&reason);
    }

    audit.record(CLI_MCP_SERVER_NAME, tool_name, true, None, arguments);

    match execute_cli_tool(cfg, &user_args, sandbox_dir) {
        Ok((exit_code, output)) => {
            let mut body = format!("Exit code: {exit_code}\n{output}");
            if body.len() > MAX_OUTPUT_BYTES {
                body.truncate(MAX_OUTPUT_BYTES);
                body.push_str("\n... [output truncated]");
            }
            json!({
                "isError": exit_code != 0,
                "content": [{ "type": "text", "text": body }]
            })
        }
        Err(reason) => tool_error(&reason),
    }
}

pub fn validate_args(args: &[String], cfg: &CliToolConfig, sandbox_dir: &Path) -> Result<(), String> {
    let denied: Vec<Regex> = cfg
        .denied_args_regex
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect();
    let allowed: Vec<Regex> = cfg
        .allowed_args_regex
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect();

    for arg in args {
        if arg.contains('\0') {
            return Err("Argument contains NUL byte".into());
        }
        for re in &denied {
            if re.is_match(arg) {
                return Err(format!(
                    "Argument '{arg}' blocked by denied_args_regex '{}'",
                    re.as_str()
                ));
            }
        }
        if !allowed.is_empty() && !allowed.iter().any(|re| re.is_match(arg)) {
            return Err(format!(
                "Argument '{arg}' does not match any allowed_args_regex for this CLI tool"
            ));
        }
        if !cfg.allow_outside_sandbox && arg_escapes_sandbox(arg, sandbox_dir) {
            return Err(format!(
                "Argument '{arg}' references a path outside the sandbox directory"
            ));
        }
    }
    Ok(())
}

fn arg_escapes_sandbox(arg: &str, sandbox_dir: &Path) -> bool {
    let norm = arg.replace('\\', "/");
    if norm.starts_with("//") {
        return true;
    }
    if norm.split('/').any(|seg| seg == "..") {
        return true;
    }
    let is_abs = norm.starts_with('/')
        || (norm.len() >= 2
            && norm.as_bytes()[0].is_ascii_alphabetic()
            && norm.as_bytes()[1] == b':');
    if is_abs {
        let sandbox_norm = sandbox_dir
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        let (cand, root) = if cfg!(windows) {
            (norm.to_ascii_lowercase(), sandbox_norm.to_ascii_lowercase())
        } else {
            (norm, sandbox_norm)
        };
        return !(cand == root || cand.starts_with(&format!("{root}/")));
    }
    false
}

fn execute_cli_tool(
    cfg: &CliToolConfig,
    user_args: &[String],
    sandbox_dir: &Path,
) -> Result<(i32, String), String> {
    let mut cmd = Command::new(&cfg.command);
    cmd.args(&cfg.fixed_args)
        .args(user_args)
        .current_dir(sandbox_dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Forward minimal OS variables needed to locate and run binaries safely
    for key in [
        "PATH",
        "HOME",
        "USER",
        "TMPDIR",
        "TEMP",
        "TMP",
        "SYSTEMROOT",
        "WINDIR",
        "USERPROFILE",
        "LOCALAPPDATA",
        "PATHEXT",
        "LANG",
    ] {
        if let Ok(val) = env::var(key) {
            cmd.env(key, val);
        }
    }
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to run '{}': {e}", cfg.command))?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();

    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = out_pipe {
            let _ = p.take((MAX_OUTPUT_BYTES + 1024) as u64).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = err_pipe {
            let _ = p.take((MAX_OUTPUT_BYTES + 1024) as u64).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });

    let timeout = Duration::from_secs(u64::from(cfg.timeout_seconds.max(1)));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "CLI tool '{}' timed out after {}s",
                        cfg.command, cfg.timeout_seconds
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("error waiting for '{}': {e}", cfg.command)),
        }
    };

    let stdout_str = out_thread.join().unwrap_or_default();
    let stderr_str = err_thread.join().unwrap_or_default();
    let combined = match (stdout_str.is_empty(), stderr_str.is_empty()) {
        (false, false) => format!("{stdout_str}\n--- stderr ---\n{stderr_str}"),
        (false, true) => stdout_str,
        (true, false) => stderr_str,
        (true, true) => "(no output)".to_string(),
    };

    Ok((status.code().unwrap_or(1), combined))
}

fn tool_error(reason: &str) -> Value {
    json!({
        "isError": true,
        "content": [{
            "type": "text",
            "text": format!("Blocked or failed in Pi Kids CLI runner: {reason}")
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_cli_tool_args_and_blocks_escapes() {
        let cfg = CliToolConfig {
            enabled: true,
            command: "selene".into(),
            denied_args_regex: vec![r"^--config".into()],
            allowed_args_regex: vec![r"^[A-Za-z0-9_./-]+$".into()],
            allow_outside_sandbox: false,
            ..Default::default()
        };
        let sandbox = Path::new("/tmp/sandbox");

        assert!(validate_args(&["src/main.luau".into()], &cfg, sandbox).is_ok());
        assert!(validate_args(&["--config=evil.toml".into()], &cfg, sandbox).is_err());
        assert!(validate_args(&["../secret.txt".into()], &cfg, sandbox).is_err());
        assert!(validate_args(&["/etc/passwd".into()], &cfg, sandbox).is_err());
        assert!(validate_args(&["/tmp/sandbox/ok.luau".into()], &cfg, sandbox).is_ok());
    }
}
