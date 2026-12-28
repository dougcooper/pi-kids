use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{Duration, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: String,
    pub server: String,
    pub tool: String,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub args_preview: String,
}

#[derive(Debug, Clone)]
pub struct AuditLogger {
    logs_dir: PathBuf,
}

impl AuditLogger {
    pub fn new(logs_dir: PathBuf) -> Self {
        Self { logs_dir }
    }

    pub fn record(
        &self,
        server: &str,
        tool: &str,
        allowed: bool,
        reason: Option<&str>,
        arguments: &Value,
    ) {
        let decision = if allowed { "allowed" } else { "blocked" };
        self.record_event(server, tool, decision, reason, arguments);
    }

    pub fn record_event(
        &self,
        server: &str,
        tool: &str,
        decision: &str,
        reason: Option<&str>,
        details: &Value,
    ) {
        if fs::create_dir_all(&self.logs_dir).is_err() {
            return;
        }
        let now = Local::now();
        let file_name = format!("audit-{}.jsonl", now.format("%Y-%m-%d"));
        let path = self.logs_dir.join(file_name);

        let entry = AuditEntry {
            timestamp: now.to_rfc3339(),
            server: server.to_string(),
            tool: tool.to_string(),
            decision: decision.to_string(),
            reason: reason.map(|r| r.to_string()),
            args_preview: summarize_args(details, 180),
        };

        if let Ok(line) = serde_json::to_string(&entry) {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

pub fn summarize_args(arguments: &Value, max_chars: usize) -> String {
    let raw = serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_string());
    let single_line = raw.replace('\n', " ").replace('\r', "");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut s: String = single_line.chars().take(max_chars).collect();
        s.push_str("...");
        s
    }
}

pub fn read_recent_entries(
    logs_dir: &Path,
    days: u32,
    server_filter: Option<&str>,
    blocked_only: bool,
    limit: usize,
) -> Result<Vec<AuditEntry>> {
    if !logs_dir.exists() {
        return Ok(Vec::new());
    }

    let today = Local::now().date_naive();
    let mut entries = Vec::new();

    for offset in (0..days).rev() {
        let day = today - Duration::days(i64::from(offset));
        let path = logs_dir.join(format!("audit-{}.jsonl", day.format("%Y-%m-%d")));
        if !path.is_file() {
            continue;
        }
        let file = fs::File::open(&path)
            .with_context(|| format!("failed to open audit log {}", path.display()))?;
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<AuditEntry>(trimmed) {
                if let Some(srv) = server_filter {
                    if entry.server != srv {
                        continue;
                    }
                }
                if blocked_only && entry.decision != "blocked" {
                    continue;
                }
                entries.push(entry);
            }
        }
    }

    if entries.len() > limit {
        let start = entries.len() - limit;
        Ok(entries.split_off(start))
    } else {
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_session_and_tool_events_and_filters_blocked() {
        let tmp = tempfile::tempdir().unwrap();
        let logger = AuditLogger::new(tmp.path().to_path_buf());

        logger.record_event(
            "pi-kids",
            "session_start",
            "info",
            None,
            &json!({"profile": "sandbox", "fs_mode": "sandbox_only"}),
        );
        logger.record("roblox_studio", "script_read", true, None, &json!({"path": "a"}));
        logger.record(
            "roblox_studio",
            "open_cloud_invoke",
            false,
            Some("blocked by policy"),
            &json!({}),
        );

        let all = read_recent_entries(tmp.path(), 1, None, false, 50).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].tool, "session_start");
        assert_eq!(all[0].decision, "info");

        let blocked = read_recent_entries(tmp.path(), 1, None, true, 50).unwrap();
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].tool, "open_cloud_invoke");

        let sessions = read_recent_entries(tmp.path(), 1, Some("pi-kids"), false, 50).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].tool, "session_start");
    }
}
