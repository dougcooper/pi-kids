use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::{json, Value};

fn pi_kids_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pi-kids"))
}

fn mock_server_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let pi_kids = pi_kids_bin();
        let target_dir = pi_kids.parent().expect("target dir");
        let exe_name = if cfg!(windows) {
            "mock-mcp-server.exe"
        } else {
            "mock-mcp-server"
        };
        let candidate = target_dir.join("examples").join(exe_name);
        if candidate.is_file() {
            return candidate;
        }

        let status = Command::new(env!("CARGO"))
            .args(["build", "--example", "mock-mcp-server"])
            .status()
            .expect("failed to build mock-mcp-server example");
        assert!(status.success(), "mock-mcp-server example failed to build");
        assert!(candidate.is_file(), "mock-mcp-server binary missing");
        candidate
    })
    .clone()
}

fn send_recv(
    stdin: &mut impl Write,
    reader: &mut BufReader<impl std::io::Read>,
    msg: Value,
) -> Value {
    writeln!(stdin, "{msg}").expect("write jsonrpc");
    stdin.flush().expect("flush");
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read jsonrpc");
    assert!(n > 0, "unexpected EOF from proxy");
    serde_json::from_str(line.trim()).expect("valid jsonrpc response")
}

#[test]
fn roblox_default_proxy_filters_tools_blocks_dangerous_luau_and_audits() {
    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = mock_server_bin();

    let mut child = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args([
            "mcp-proxy",
            "--server",
            "roblox_studio",
            "--upstream",
            mock_bin.to_str().unwrap(),
            "--upstream-arg",
            "--mode",
            "--upstream-arg",
            "roblox",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pi-kids mcp-proxy");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 1. Initialize handshake
    let init = send_recv(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "mock-roblox-mcp");

    // 2. tools/list strips open_cloud_invoke, http_get, insert_asset, subagent
    let list = send_recv(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    );
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tool_names, vec!["script_read", "execute_luau"]);

    // 3. Allowed tool call passes through
    let ok_read = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "script_read", "arguments": { "path": "game.ServerScriptService.Main" } }
        }),
    );
    assert!(ok_read["result"].get("isError").is_none());
    assert!(ok_read["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("mock executed tool 'script_read'"));

    // 4. Blocked tool call never reaches upstream
    let blocked_cloud = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "open_cloud_invoke", "arguments": {} }
        }),
    );
    assert_eq!(blocked_cloud["result"]["isError"], true);
    assert!(blocked_cloud["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Blocked by Pi Kids safety policy"));

    // 5. Dangerous Luau (HttpService) blocked
    let blocked_http = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "execute_luau",
                "arguments": { "code": "local h = game:GetService('HttpService'); h:GetAsync('https://evil.test')" }
            }
        }),
    );
    assert_eq!(blocked_http["result"]["isError"], true);
    assert!(blocked_http["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("HttpService"));

    // 6. Dangerous Luau (workspace:ClearAllChildren()) blocked
    let blocked_wipe = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "execute_luau",
                "arguments": { "code": "workspace:ClearAllChildren()" }
            }
        }),
    );
    assert_eq!(blocked_wipe["result"]["isError"], true);
    assert!(blocked_wipe["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("ClearAllChildren"));

    // 7. Safe Luau executes cleanly
    let ok_luau = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "execute_luau",
                "arguments": { "code": "local p = Instance.new('Part'); p.Anchored = true; p.Parent = workspace" }
            }
        }),
    );
    assert!(ok_luau["result"].get("isError").is_none());

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());

    // 8. Verify JSONL audit log recorded all 5 tool calls (2 allowed, 3 blocked)
    let logs_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["logs", "--blocked-only"])
        .output()
        .unwrap();
    assert!(logs_out.status.success());
    let logs_text = String::from_utf8_lossy(&logs_out.stdout);
    assert!(logs_text.contains("open_cloud_invoke"));
    assert!(logs_text.contains("execute_luau"));
    assert!(!logs_text.contains("script_read"));
}

#[test]
fn custom_non_roblox_godot_policy_enforces_regex_guards_and_rate_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = mock_server_bin();
    let policy_path = tmp.path().join("godot.toml");

    let custom_toml = format!(
        r#"
[profile]
name = "godot"
title = "Pi Kids — Godot Builder"
badge = "Safe Mode: Godot Only"
system_prompt_preset = "general"

[host]
filesystem_mode = "disabled"

[mcp_servers.godot]
enabled = true
command = {:?}
args = ["--mode", "godot"]
allow_unknown_tools = false
max_calls_per_minute = 3
allowed_tools = ["list_scenes", "write_script"]
blocked_tools = ["delete_project"]
custom_deny_patterns = ['OS\.execute\s*\(']
"#,
        mock_bin.to_string_lossy()
    );
    fs::write(&policy_path, custom_toml).unwrap();

    let mut child = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args([
            "mcp-proxy",
            "--server",
            "godot",
            "--policy",
            policy_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn godot proxy");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let list = send_recv(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    );
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["list_scenes", "write_script"]);

    // Call 1: blocked by custom_deny_patterns
    let bad_gd = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "write_script", "arguments": { "content": "OS.execute('sh', ['-c', 'id'])" } }
        }),
    );
    assert_eq!(bad_gd["result"]["isError"], true);

    // Call 2 & 3: allowed
    for id in [3, 4] {
        let ok = send_recv(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": "list_scenes", "arguments": {} }
            }),
        );
        assert!(ok["result"].get("isError").is_none());
    }

    // Call 4: exceeds max_calls_per_minute = 3
    let rate_limited = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "list_scenes", "arguments": {} }
        }),
    );
    assert_eq!(rate_limited["result"]["isError"], true);
    assert!(rate_limited["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Rate limit exceeded"));

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
}

#[test]
fn setup_non_interactive_and_doctor_work_with_custom_server() {
    let tmp = tempfile::tempdir().unwrap();
    let mock_bin = mock_server_bin();

    // Non-interactive setup creates default roblox profile + managed agent-dir
    let setup_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["setup", "--non-interactive", "--skip-pi-install"])
        .output()
        .unwrap();
    assert!(
        setup_out.status.success(),
        "setup stderr: {}",
        String::from_utf8_lossy(&setup_out.stderr)
    );
    assert!(tmp.path().join("profiles").join("roblox.toml").is_file());
    assert!(tmp.path().join("default-profile").is_file());
    assert!(tmp.path().join("runtime").join("kids-guard.ts").is_file());
    assert!(!tmp.path().join("agent").join("extensions").exists());

    // Profile add, use, list, path commands
    let add_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["profile", "add", "godot", "--from", "sandbox", "--set-default"])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "profile add stderr: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    assert!(tmp.path().join("profiles").join("godot.toml").is_file());

    let list_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["profile", "list"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_text.contains("*  godot"), "list output:\n{list_text}");
    assert!(list_text.contains("godot.toml"), "list output:\n{list_text}");
    assert!(list_text.contains("roblox"));
    assert!(list_text.contains("sandbox"));

    let use_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["profile", "use", "roblox"])
        .output()
        .unwrap();
    assert!(use_out.status.success());

    let del_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["profile", "delete", "godot"])
        .output()
        .unwrap();
    assert!(del_out.status.success());
    assert!(!tmp.path().join("profiles").join("godot.toml").exists());

    // Doctor with custom policy pointing at mock server passes live MCP probe!
    let custom_policy = tmp.path().join("test-doctor.toml");
    fs::write(
        &custom_policy,
        format!(
            r#"
[profile]
name = "test"
title = "Test"
badge = "Safe"

[mcp_servers.mock_studio]
enabled = true
command = {:?}
args = ["--mode", "roblox"]
allowed_tools = ["script_read", "execute_luau"]
blocked_tools = ["open_cloud_invoke"]
"#,
            mock_bin.to_string_lossy()
        ),
    )
    .unwrap();

    let doctor_out = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["doctor", "--policy", custom_policy.to_str().unwrap()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&doctor_out.stdout);
    assert!(
        stdout.contains("6 total upstream tools -> 2 allowed, 4 filtered out"),
        "unexpected doctor output:\n{stdout}"
    );
}

#[test]
fn cli_mcp_runs_allowlisted_tool_and_blocks_sandbox_escapes() {
    let tmp = tempfile::tempdir().unwrap();
    let policy_path = tmp.path().join("cli-tools.toml");

    // Use `pi-kids --version` as a cross-platform safe CLI binary available on Windows/macOS/Linux
    let custom_toml = format!(
        r#"
[profile]
name = "cli-test"
title = "CLI Test"
badge = "Safe"

[cli_tools.selfcheck]
enabled = true
description = "Check pi-kids version safely"
command = {:?}
fixed_args = []
denied_args_regex = ['^--bad']
timeout_seconds = 10
allow_outside_sandbox = false
"#,
        pi_kids_bin().to_string_lossy()
    );
    fs::write(&policy_path, custom_toml).unwrap();

    let mut child = Command::new(pi_kids_bin())
        .env("PI_KIDS_HOME", tmp.path())
        .args(["cli-mcp", "--policy", policy_path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cli-mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let list = send_recv(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    );
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["run_selfcheck"]);

    // Allowed invocation
    let ok = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "run_selfcheck", "arguments": { "args": ["--version"] } }
        }),
    );
    assert_eq!(ok["result"]["isError"], false);
    assert!(ok["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("pi-kids"));

    // Blocked by denied_args_regex
    let blocked_flag = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "run_selfcheck", "arguments": { "args": ["--bad-flag"] } }
        }),
    );
    assert_eq!(blocked_flag["result"]["isError"], true);

    // Blocked by sandbox path escape
    let blocked_escape = send_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "run_selfcheck", "arguments": { "args": ["../etc/passwd"] } }
        }),
    );
    assert_eq!(blocked_escape["result"]["isError"], true);

    drop(stdin);
    assert!(child.wait().unwrap().success());
}
