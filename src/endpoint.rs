use std::collections::BTreeSet;
use std::env;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde_json::Value;

/// Resolve `$ENV_VAR`, `${ENV_VAR}`, or `!command` (e.g. `!pi-kids secret get ...`) API keys.
pub fn resolve_api_key_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(cmd_str) = trimmed.strip_prefix('!') {
        // Fast path: if this is our own `secret get <name>`, read directly from OS keychain
        if let Some(idx) = cmd_str.find("secret get ") {
            let secret_name = cmd_str[idx + "secret get ".len()..].trim();
            if let Ok(secret) = crate::secrets::get_secret(secret_name) {
                return secret;
            }
        }
        let out = if cfg!(windows) {
            Command::new("cmd").args(["/C", cmd_str]).output()
        } else {
            Command::new("sh").args(["-c", cmd_str]).output()
        };
        if let Ok(o) = out {
            if o.status.success() {
                return String::from_utf8_lossy(&o.stdout).trim().to_string();
            }
        }
        return String::new();
    }
    if let Some(var_name) = trimmed
        .strip_prefix("${")
        .and_then(|s| s.strip_suffix('}'))
        .or_else(|| trimmed.strip_prefix('$'))
    {
        if !var_name.is_empty()
            && var_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return env::var(var_name).unwrap_or_default();
        }
    }
    trimmed.to_string()
}

/// Query `<base_url>/models` on an OpenAI-compatible endpoint using system `curl` (`curl.exe` on Windows).
/// Sends any Bearer token via stdin (`--config -`) so secrets never appear in command-line arguments.
pub fn fetch_endpoint_models(base_url: &str, api_key: &str) -> Result<Vec<String>> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        bail!("base URL is empty");
    }
    let url = if base.ends_with("/models") {
        base.to_string()
    } else {
        format!("{base}/models")
    };

    let resolved_key = resolve_api_key_value(api_key);
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };

    let mut cfg_stdin = String::from("header = \"Accept: application/json\"\n");
    if !resolved_key.is_empty() && resolved_key != "local" {
        let escaped = resolved_key.replace('\\', "\\\\").replace('"', "\\\"");
        cfg_stdin.push_str(&format!("header = \"Authorization: Bearer {escaped}\"\n"));
    }

    let mut child = Command::new(curl_bin)
        .args(["-fsSL", "--max-time", "10", "--config", "-", &url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to launch `{curl_bin}` to query {url}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(cfg_stdin.as_bytes());
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err_msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "GET {url} failed ({}): {}",
            output.status,
            if err_msg.is_empty() {
                "no details"
            } else {
                &err_msg
            }
        );
    }

    let body = String::from_utf8_lossy(&output.stdout);
    parse_models_response(&body).with_context(|| format!("failed to parse model list from {url}"))
}

/// Parse model IDs from OpenAI (`{ data: [{ id }] }`), Ollama (`{ models: [{ name|id }] }`),
/// or bare array JSON responses.
pub fn parse_models_response(body: &str) -> Result<Vec<String>> {
    let json: Value = serde_json::from_str(body).context("response was not valid JSON")?;
    let mut ids = BTreeSet::new();

    if let Some(arr) = json.get("data").and_then(Value::as_array) {
        extract_ids(arr, &mut ids);
    } else if let Some(arr) = json.get("models").and_then(Value::as_array) {
        extract_ids(arr, &mut ids);
    } else if let Some(arr) = json.as_array() {
        extract_ids(arr, &mut ids);
    } else {
        bail!("unexpected JSON shape (expected top-level 'data' or 'models' array)");
    }

    Ok(ids.into_iter().collect())
}

fn extract_ids(arr: &[Value], out: &mut BTreeSet<String>) {
    for item in arr {
        if let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .or_else(|| item.as_str())
        {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                out.insert(trimmed.to_string());
            }
        }
    }
}

/// Parse a user's selection from a numbered list:
/// - `""` -> first model
/// - `"all"` / `"*"` -> all discovered models
/// - `"1,3"` / `"1-3"` -> 1-based indices into `discovered`
/// - literal model IDs -> preserved as-is
pub fn parse_model_selection(input: &str, discovered: &[String]) -> Vec<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return discovered.first().cloned().into_iter().collect();
    }
    if trimmed.eq_ignore_ascii_case("all") || trimmed == "*" {
        return discovered.to_vec();
    }

    let mut chosen = Vec::new();
    for token in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((a, b)) = token.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<usize>(), b.trim().parse::<usize>()) {
                if start >= 1 && end >= start {
                    for idx in start..=end {
                        if let Some(m) = discovered.get(idx - 1) {
                            push_unique(&mut chosen, m);
                        }
                    }
                    continue;
                }
            }
        }
        if let Ok(idx) = token.parse::<usize>() {
            if idx >= 1 {
                if let Some(m) = discovered.get(idx - 1) {
                    push_unique(&mut chosen, m);
                    continue;
                }
            }
        }
        push_unique(&mut chosen, token);
    }

    chosen
}

fn push_unique(vec: &mut Vec<String>, item: &str) {
    if !vec.iter().any(|existing| existing == item) {
        vec.push(item.to_string());
    }
}

use crate::launcher;

/// Query Pi's built-in catalog (`pi --agent-dir <dir> --offline --no-mcp --list-models [filter]`)
/// and return `<provider>/<model>` entries (optionally restricted to exact `provider_filter`).
pub fn list_pi_catalog_models(
    pi_binary: &Path,
    agent_dir: &Path,
    provider_filter: Option<&str>,
) -> Result<Vec<String>> {
    let mut cmd = Command::new(pi_binary);
    cmd.args([
        "--agent-dir",
        &agent_dir.to_string_lossy(),
        "--offline",
        "--no-mcp",
        "--list-models",
    ]);
    if let Some(p) = provider_filter {
        if !p.trim().is_empty() {
            cmd.arg(p.trim());
        }
    }

    let output = cmd
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run {} --list-models", pi_binary.display()))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_pi_list_models_table(&stdout, provider_filter))
}

/// Parse Pi's `--list-models` table output into `<provider>/<model>` strings.
pub fn parse_pi_list_models_table(stdout: &str, exact_provider: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut cols = trimmed.split_whitespace();
        let (Some(provider), Some(model)) = (cols.next(), cols.next()) else {
            continue;
        };
        if provider.eq_ignore_ascii_case("provider") && model.eq_ignore_ascii_case("model") {
            continue;
        }
        // Skip prose lines like "No models available..." or "Warning: ..."
        if provider.ends_with(':') || provider.eq_ignore_ascii_case("no") || model == "models" {
            continue;
        }
        if let Some(expected) = exact_provider {
            if !provider.eq_ignore_ascii_case(expected.trim()) {
                continue;
            }
        }
        let full = format!("{provider}/{model}");
        push_unique(&mut out, &full);
    }
    out
}

/// CLI handler for `pi-kids models`.
pub fn run_models_cmd(
    agent_dir: &Path,
    base_url: Option<&str>,
    api_key: Option<&str>,
    refresh: bool,
) -> Result<()> {
    if let Some(url) = base_url {
        let key = api_key.unwrap_or("");
        let models = fetch_endpoint_models(url, key)?;
        if models.is_empty() {
            println!("No models returned by {url}.");
            return Ok(());
        }
        println!("Models available at {url} ({}):", models.len());
        for (i, m) in models.iter().enumerate() {
            println!("  {:>3}) {m}", i + 1);
        }
        return Ok(());
    }

    let mut printed_any = false;
    let models_path = agent_dir.join("models.json");
    if models_path.is_file() {
        let raw = std::fs::read_to_string(&models_path)?;
        let parsed: Value = serde_json::from_str(&raw)?;
        if let Some(providers) = parsed.get("providers").and_then(Value::as_object) {
            for (name, cfg) in providers {
                printed_any = true;
                let url = cfg.get("baseUrl").and_then(Value::as_str).unwrap_or("");
                let api = cfg.get("api").and_then(Value::as_str).unwrap_or("");
                let key = cfg.get("apiKey").and_then(Value::as_str).unwrap_or("");
                println!("Custom endpoint '{name}' ({api} @ {url}):");

                if let Some(configured) = cfg.get("models").and_then(Value::as_array) {
                    println!("  Configured models:");
                    for m in configured {
                        if let Some(id) = m.get("id").and_then(Value::as_str) {
                            println!("    - {name}/{id}");
                        }
                    }
                }

                if refresh && !url.is_empty() {
                    match fetch_endpoint_models(url, key) {
                        Ok(live) => {
                            println!("  Live /models on server ({}):", live.len());
                            for (i, id) in live.iter().enumerate() {
                                println!("    {:>3}) {name}/{id}", i + 1);
                            }
                        }
                        Err(err) => {
                            println!("  [WARN] Could not query live /models: {err}");
                        }
                    }
                }
                println!();
            }
        }
    }

    // Also list all models Pi currently has authenticated in <agent_dir> (including opencode-go, anthropic, etc.)
    if let Ok(pi_bin) = launcher::discover_pi_binary("") {
        if let Ok(catalog_models) = list_pi_catalog_models(&pi_bin, agent_dir, None) {
            if !catalog_models.is_empty() {
                printed_any = true;
                println!("Available models in Pi Kids ({}):", catalog_models.len());
                for (i, m) in catalog_models.iter().enumerate() {
                    println!("  {:>3}) {m}", i + 1);
                }
                println!();
            }
        }
    }

    if !printed_any {
        println!("No authenticated providers or custom endpoints configured yet.");
        println!("Run `pi-kids setup` or `pi-kids models --base-url <URL>` to query an endpoint.");
    } else if !refresh && models_path.is_file() {
        println!("Tip: Run `pi-kids models --refresh` to query live `/models` from custom endpoints.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_openai_and_ollama_model_responses() {
        let openai = r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"claude-sonnet-4-5"}]}"#;
        assert_eq!(
            parse_models_response(openai).unwrap(),
            vec!["claude-sonnet-4-5", "gpt-4o"]
        );

        let ollama = r#"{"models":[{"name":"qwen2.5-coder:14b"},{"name":"llama3.2:latest"}]}"#;
        assert_eq!(
            parse_models_response(ollama).unwrap(),
            vec!["llama3.2:latest", "qwen2.5-coder:14b"]
        );
    }

    #[test]
    fn parses_numbered_ranges_all_and_manual_selections() {
        let list = vec![
            "model-a".to_string(),
            "model-b".to_string(),
            "model-c".to_string(),
        ];
        assert_eq!(parse_model_selection("", &list), vec!["model-a"]);
        assert_eq!(parse_model_selection("all", &list), list);
        assert_eq!(
            parse_model_selection("1,3", &list),
            vec!["model-a", "model-c"]
        );
        assert_eq!(
            parse_model_selection("2-3", &list),
            vec!["model-b", "model-c"]
        );
        assert_eq!(
            parse_model_selection("1, custom-x", &list),
            vec!["model-a", "custom-x"]
        );
    }

    #[test]
    fn parses_pi_list_models_table_and_filters_exact_provider() {
        let table = r#"
provider     model                 context  max-out  thinking  images
opencode     amazon-ergo-1.0       1.0M     131.1K   yes       no
opencode-go  claude-haiku-5-5      1M       128K     yes       yes
opencode-go  glm-5.4               1M       131.1K   yes       yes
"#;
        assert_eq!(
            parse_pi_list_models_table(table, Some("opencode-go")),
            vec!["opencode-go/claude-haiku-5-5", "opencode-go/glm-5.4"]
        );
        assert_eq!(
            parse_pi_list_models_table(table, None),
            vec![
                "opencode/amazon-ergo-1.0",
                "opencode-go/claude-haiku-5-5",
                "opencode-go/glm-5.4"
            ]
        );
    }

    #[test]
    fn fetch_endpoint_models_queries_live_http_server_with_bearer_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("GET /v1/models HTTP/"));
            assert!(req.contains("Authorization: Bearer test-secret-123"));

            let body = r#"{"object":"list","data":[{"id":"demo-model-1"},{"id":"demo-model-2"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let models = fetch_endpoint_models(
            &format!("http://{addr}/v1"),
            "test-secret-123",
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(models, vec!["demo-model-1", "demo-model-2"]);
    }
}
