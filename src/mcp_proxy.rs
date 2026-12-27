use std::collections::{HashSet, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::audit::AuditLogger;
use crate::discovery;
use crate::guards;
use crate::policy::{McpServerConfig, Policy};

struct RateLimiter {
    max_per_minute: u32,
    timestamps: VecDeque<Instant>,
}

impl RateLimiter {
    fn new(max_per_minute: u32) -> Self {
        Self {
            max_per_minute,
            timestamps: VecDeque::new(),
        }
    }

    fn check_and_record(&mut self) -> Result<(), String> {
        if self.max_per_minute == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let window = Duration::from_secs(60);
        while let Some(&front) = self.timestamps.front() {
            if now.duration_since(front) > window {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.timestamps.len() >= self.max_per_minute as usize {
            return Err(format!(
                "Rate limit exceeded ({} tool calls per minute). Pause a moment before continuing.",
                self.max_per_minute
            ));
        }
        self.timestamps.push_back(now);
        Ok(())
    }
}

/// Run the stdio JSON-RPC 2.0 MCP safety proxy for a named server in `policy`.
pub fn run_proxy(
    server_name: &str,
    policy: &Policy,
    logs_dir: &Path,
    override_upstream: Option<&str>,
    override_args: &[String],
) -> Result<()> {
    let server_cfg = policy
        .mcp_servers
        .get(server_name)
        .with_context(|| format!("MCP server '{server_name}' not found in policy.toml"))?
        .clone();

    if !server_cfg.enabled {
        bail!("MCP server '{server_name}' is disabled in policy.toml");
    }

    let upstream = discovery::resolve_upstream(
        server_name,
        &server_cfg,
        override_upstream,
        override_args,
    )?;

    let mut child_cmd = Command::new(&upstream.command);
    child_cmd
        .args(&upstream.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &upstream.env {
        child_cmd.env(k, v);
    }

    let mut child = child_cmd.spawn().with_context(|| {
        format!(
            "failed to spawn upstream MCP server '{}' ({})",
            server_name, upstream.command
        )
    })?;

    let mut upstream_stdin = child
        .stdin
        .take()
        .context("upstream MCP stdin unavailable")?;
    let upstream_stdout = child
        .stdout
        .take()
        .context("upstream MCP stdout unavailable")?;
    let upstream_stderr = child
        .stderr
        .take()
        .context("upstream MCP stderr unavailable")?;

    let client_stdout = Arc::new(Mutex::new(io::stdout()));
    let pending_tools_list: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

    // Thread 1: relay upstream stderr with prefix
    let stderr_prefix = format!("[mcp:{server_name}]");
    let stderr_handle = thread::spawn(move || {
        let reader = BufReader::new(upstream_stderr);
        for line in reader.lines().map_while(Result::ok) {
            eprintln!("{stderr_prefix} {line}");
        }
    });

    // Thread 2: upstream stdout -> filter tools/list -> client stdout
    let out_writer = Arc::clone(&client_stdout);
    let pending_for_upstream = Arc::clone(&pending_tools_list);
    let server_cfg_for_upstream = server_cfg.clone();
    let upstream_handle = thread::spawn(move || {
        let mut reader = BufReader::new(upstream_stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        continue;
                    }
                    let out_line = filter_upstream_line(
                        trimmed,
                        &pending_for_upstream,
                        &server_cfg_for_upstream,
                    );
                    if let Ok(mut w) = out_writer.lock() {
                        let _ = writeln!(w, "{out_line}");
                        let _ = w.flush();
                    }
                }
                Err(_) => break,
            }
        }
    });

    // Main thread: client stdin -> enforce policy -> upstream stdin (or synthetic error)
    let audit = AuditLogger::new(logs_dir.to_path_buf());
    let mut rate_limiter = RateLimiter::new(server_cfg.max_calls_per_minute);
    let mut stdin_reader = BufReader::new(io::stdin());
    let mut line = String::new();

    loop {
        line.clear();
        match stdin_reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                if trimmed.is_empty() {
                    continue;
                }

                match handle_client_line(
                    trimmed,
                    server_name,
                    &server_cfg,
                    &policy.guards,
                    &pending_tools_list,
                    &mut rate_limiter,
                    &audit,
                ) {
                    ClientDecision::Forward => {
                        if writeln!(upstream_stdin, "{trimmed}").is_err()
                            || upstream_stdin.flush().is_err()
                        {
                            break;
                        }
                    }
                    ClientDecision::SyntheticResponse(resp) => {
                        if let Ok(mut w) = client_stdout.lock() {
                            let _ = writeln!(w, "{resp}");
                            let _ = w.flush();
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }

    // Close upstream stdin so child exits cleanly, then reap/terminate
    drop(upstream_stdin);
    let _ = upstream_handle.join();
    let _ = stderr_handle.join();
    let _ = child.kill();
    let _ = child.wait();

    Ok(())
}

enum ClientDecision {
    Forward,
    SyntheticResponse(String),
}

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

fn handle_client_line(
    trimmed: &str,
    server_name: &str,
    server_cfg: &McpServerConfig,
    guards_cfg: &crate::policy::GuardsConfig,
    pending_tools_list: &Arc<Mutex<HashSet<String>>>,
    rate_limiter: &mut RateLimiter,
    audit: &AuditLogger,
) -> ClientDecision {
    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
        return ClientDecision::Forward;
    };

    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");

    if method == "tools/list" {
        if let Some(id) = msg.get("id") {
            if let Ok(mut set) = pending_tools_list.lock() {
                set.insert(id_key(id));
            }
        }
        return ClientDecision::Forward;
    }

    if method == "tools/call" {
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let tool_name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let block_reason = if let Err(r) = rate_limiter.check_and_record() {
            Some(r)
        } else if !server_cfg.is_tool_allowed(tool_name) {
            Some(format!(
                "Tool '{tool_name}' on server '{server_name}' is blocked by Pi Kids safety policy."
            ))
        } else if let Err(r) =
            guards::evaluate_tool_call(tool_name, &arguments, server_cfg, guards_cfg)
        {
            Some(r)
        } else {
            None
        };

        if let Some(reason) = block_reason {
            audit.record(server_name, tool_name, false, Some(&reason), &arguments);
            if let Some(id) = msg.get("id") {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": true,
                        "content": [{
                            "type": "text",
                            "text": format!("Blocked by Pi Kids safety policy: {reason}")
                        }]
                    }
                });
                return ClientDecision::SyntheticResponse(response.to_string());
            }
            return ClientDecision::SyntheticResponse(String::new());
        }

        audit.record(server_name, tool_name, true, None, &arguments);
    }

    ClientDecision::Forward
}

fn filter_upstream_line(
    trimmed: &str,
    pending_tools_list: &Arc<Mutex<HashSet<String>>>,
    server_cfg: &McpServerConfig,
) -> String {
    let Ok(mut msg) = serde_json::from_str::<Value>(trimmed) else {
        return trimmed.to_string();
    };

    let is_tools_list_resp = msg
        .get("id")
        .map(|id| {
            let key = id_key(id);
            pending_tools_list
                .lock()
                .map(|mut set| set.remove(&key))
                .unwrap_or(false)
        })
        .unwrap_or(false);

    if is_tools_list_resp {
        if let Some(tools) = msg
            .get_mut("result")
            .and_then(|r| r.get_mut("tools"))
            .and_then(Value::as_array_mut)
        {
            tools.retain(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .map(|name| server_cfg.is_tool_allowed(name))
                    .unwrap_or(false)
            });
            return msg.to_string();
        }
    }

    trimmed.to_string()
}

/// Probe an upstream MCP server via `initialize` + `tools/list` (used by `pi-kids doctor`).
#[derive(Debug, Clone)]
pub struct ProbeSummary {
    pub total_upstream_tools: usize,
    pub allowed_tools: Vec<String>,
    pub filtered_out_tools: Vec<String>,
}

pub fn probe_upstream(
    server_name: &str,
    server_cfg: &McpServerConfig,
) -> Result<ProbeSummary> {
    let upstream = discovery::resolve_upstream(server_name, server_cfg, None, &[])?;

    let mut cmd = Command::new(&upstream.command);
    cmd.args(&upstream.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in &upstream.env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "failed to launch upstream MCP server '{}' ({})",
            server_name, upstream.command
        )
    })?;

    let mut stdin = child.stdin.take().context("missing stdin")?;
    let stdout = child.stdout.take().context("missing stdout")?;

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "pi-kids-doctor", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });

    writeln!(stdin, "{init_req}")?;
    writeln!(stdin, "{notif}")?;
    writeln!(stdin, "{list_req}")?;
    stdin.flush()?;
    drop(stdin);

    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                if val.get("id") == Some(&json!(2)) {
                    let _ = tx.send(val);
                    break;
                }
            }
            line.clear();
        }
    });

    let list_resp = rx
        .recv_timeout(Duration::from_secs(10))
        .context("timed out waiting for MCP tools/list response (is the app running and MCP enabled?)");

    let _ = child.kill();
    let _ = child.wait();

    let resp = list_resp?;
    let tools = resp
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut allowed = Vec::new();
    let mut filtered = Vec::new();
    for tool in &tools {
        if let Some(name) = tool.get("name").and_then(Value::as_str) {
            if server_cfg.is_tool_allowed(name) {
                allowed.push(name.to_string());
            } else {
                filtered.push(name.to_string());
            }
        }
    }

    Ok(ProbeSummary {
        total_upstream_tools: tools.len(),
        allowed_tools: allowed,
        filtered_out_tools: filtered,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_blocks_after_threshold() {
        let mut rl = RateLimiter::new(2);
        assert!(rl.check_and_record().is_ok());
        assert!(rl.check_and_record().is_ok());
        assert!(rl.check_and_record().is_err());
    }

    #[test]
    fn filter_upstream_line_strips_disallowed_tools() {
        let pending = Arc::new(Mutex::new(HashSet::from([id_key(&json!(42))])));
        let cfg = McpServerConfig {
            allowed_tools: vec!["script_read".into()],
            blocked_tools: vec!["open_cloud_invoke".into()],
            allow_unknown_tools: false,
            ..Default::default()
        };
        let resp = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "result": {
                "tools": [
                    { "name": "script_read", "description": "Read script" },
                    { "name": "open_cloud_invoke", "description": "Danger" },
                    { "name": "mystery_tool", "description": "Unknown" }
                ]
            }
        })
        .to_string();

        let filtered = filter_upstream_line(&resp, &pending, &cfg);
        let parsed: Value = serde_json::from_str(&filtered).unwrap();
        let names: Vec<&str> = parsed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["script_read"]);
    }
}
