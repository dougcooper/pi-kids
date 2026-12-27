use anyhow::Result;

use crate::audit;
use crate::paths::AppPaths;

pub fn run_logs(
    paths: &AppPaths,
    days: u32,
    server: Option<&str>,
    blocked_only: bool,
    limit: usize,
) -> Result<()> {
    let entries = audit::read_recent_entries(&paths.logs_dir, days, server, blocked_only, limit)?;
    if entries.is_empty() {
        println!(
            "No matching audit log entries found in {} (last {days} day(s)).",
            paths.logs_dir.display()
        );
        return Ok(());
    }

    println!(
        "{:<20} {:<10} {:<16} {:<22} {}",
        "TIMESTAMP", "DECISION", "SERVER", "TOOL", "DETAILS"
    );
    println!("{}", "-".repeat(96));

    for entry in entries {
        let ts: String = entry.timestamp.chars().take(19).collect();
        let detail = if let Some(reason) = entry.reason {
            format!("REASON: {reason}")
        } else {
            entry.args_preview
        };
        println!(
            "{:<20} {:<10} {:<16} {:<22} {}",
            ts,
            entry.decision.to_uppercase(),
            entry.server,
            entry.tool,
            detail
        );
    }

    Ok(())
}
