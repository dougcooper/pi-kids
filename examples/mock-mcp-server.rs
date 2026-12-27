use std::env;
use std::io::{self, BufRead, BufReader, Write};

use serde_json::{json, Value};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = args
        .windows(2)
        .find(|w| w[0] == "--mode")
        .map(|w| w[1].as_str())
        .unwrap_or("roblox");

    let tools = match mode {
        "godot" => json!([
            { "name": "list_scenes", "description": "List Godot scenes", "inputSchema": { "type": "object", "properties": {} } },
            { "name": "write_script", "description": "Write GDScript file", "inputSchema": { "type": "object", "properties": { "content": { "type": "string" } } } },
            { "name": "delete_project", "description": "Dangerous delete", "inputSchema": { "type": "object", "properties": {} } }
        ]),
        _ => json!([
            { "name": "script_read", "description": "Read a Roblox script", "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } } } },
            { "name": "execute_luau", "description": "Execute Luau in Studio", "inputSchema": { "type": "object", "properties": { "code": { "type": "string" } } } },
            { "name": "open_cloud_invoke", "description": "Call Roblox Open Cloud", "inputSchema": { "type": "object", "properties": {} } },
            { "name": "http_get", "description": "External HTTP request", "inputSchema": { "type": "object", "properties": {} } },
            { "name": "insert_asset", "description": "Insert Creator Store model", "inputSchema": { "type": "object", "properties": {} } },
            { "name": "subagent", "description": "Run internal Studio subagent", "inputSchema": { "type": "object", "properties": {} } }
        ]),
    };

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
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": format!("mock-{mode}-mcp"), "version": "0.1.0" }
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            }),
            "tools/call" => {
                let name = req["params"]["name"].as_str().unwrap_or("");
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": format!("mock executed tool '{name}' successfully")
                        }]
                    }
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method {method}") }
            }),
        };

        let _ = writeln!(stdout, "{resp}");
        let _ = stdout.flush();
    }
}
