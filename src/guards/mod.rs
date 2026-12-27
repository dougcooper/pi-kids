pub mod luau;

use regex::Regex;
use serde_json::Value;

use crate::policy::{GuardsConfig, McpServerConfig};

/// Evaluate all configured content guards + custom regex deny rules for a single MCP tool call.
/// Returns `Ok(())` if safe, or `Err(reason)` if blocked.
pub fn evaluate_tool_call(
    tool_name: &str,
    arguments: &Value,
    server: &McpServerConfig,
    guards: &GuardsConfig,
) -> Result<(), String> {
    let mut strings = Vec::new();
    collect_strings(arguments, &mut strings);

    for guard_name in &server.content_guards {
        match guard_name.as_str() {
            "luau" => {
                if guards.luau.guarded_tools.is_empty()
                    || guards.luau.guarded_tools.iter().any(|t| t == tool_name)
                {
                    for snippet in &strings {
                        luau::scan_luau(snippet, &guards.luau)?;
                    }
                }
            }
            _ => {}
        }
    }

    for pattern in &server.custom_deny_patterns {
        if let Ok(re) = Regex::new(pattern) {
            for snippet in &strings {
                if re.is_match(snippet) {
                    return Err(format!(
                        "Blocked by custom safety rule matching pattern '{pattern}'"
                    ));
                }
            }
        }
    }

    Ok(())
}

fn collect_strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(s) => out.push(s.as_str()),
        Value::Array(arr) => {
            for item in arr {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_deny_patterns_work_for_generic_mcp_server() {
        let server = McpServerConfig {
            custom_deny_patterns: vec![r"OS\.execute\s*\(".into(), r"FileAccess\.open\s*\(".into()],
            ..Default::default()
        };
        let guards = GuardsConfig::default();

        let bad_args = json!({
            "script_path": "res://player.gd",
            "content": "func _ready():\n    OS.execute('cmd', ['/c', 'calc'])\n"
        });
        assert!(evaluate_tool_call("write_script", &bad_args, &server, &guards).is_err());

        let good_args = json!({
            "script_path": "res://player.gd",
            "content": "func _physics_process(delta):\n    move_and_slide()\n"
        });
        assert!(evaluate_tool_call("write_script", &good_args, &server, &guards).is_ok());
    }
}
