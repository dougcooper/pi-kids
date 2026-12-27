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
            decision: if allowed { "allowed" } else { "blocked" }.to_string(),
            reason: reason.map(|r| r.to_string()),
            args_preview: summarize_args(arguments, 180),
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
