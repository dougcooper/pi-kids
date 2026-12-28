use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::BaseDirs;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use directories::UserDirs;
use inquire::Confirm;

use crate::paths::AppPaths;
use crate::provision;

pub fn run_uninstall(paths: &AppPaths, yes: bool, keep_data: bool) -> Result<()> {
    let self_exe = env::current_exe().ok();
    let shortcuts = collect_shortcut_paths();
    let receipts = collect_cargo_dist_receipts();

    println!("=== Pi Kids Uninstall ===");
    println!("The following items will be removed:");

    let mut anything_to_remove = false;

    if let Some(ref exe) = self_exe {
        if exe.exists() {
            println!("  [binary]   {}", exe.display());
            anything_to_remove = true;
        }
    }

    if !keep_data && paths.data_dir.exists() {
        println!("  [data]     {}", paths.data_dir.display());
        anything_to_remove = true;
    }

    for s in &shortcuts {
        if s.symlink_metadata().is_ok() {
            println!("  [shortcut] {}", s.display());
            anything_to_remove = true;
        }
    }

    for r in &receipts {
        if r.is_file() {
            println!("  [receipt]  {}", r.display());
            anything_to_remove = true;
        }
    }

    if !anything_to_remove {
        println!("  (nothing found to remove)");
        return Ok(());
    }

    if !yes {
        println!();
        let confirmed = Confirm::new("Proceed with uninstalling Pi Kids?")
            .with_default(false)
            .prompt()?;
        if !confirmed {
            println!("Uninstall cancelled.");
            return Ok(());
        }
    }

    // 1. Remove OS shortcuts
    for s in &shortcuts {
        remove_path_force(s, "shortcut");
    }

    // 2. Remove cargo-dist receipt file(s) and their directory if now empty
    for r in &receipts {
        remove_receipt(r);
    }

    // 3. Remove Pi Kids data dir (profiles, logs, managed agent dir)
    if !keep_data && paths.data_dir.exists() {
        match remove_dir_all_force(&paths.data_dir) {
            Ok(()) => println!("[OK] Removed data directory: {}", paths.data_dir.display()),
            Err(err) => println!(
                "[WARN] Could not fully remove {}: {err}",
                paths.data_dir.display()
            ),
        }
    }

    // 4. Remove the pi-kids binary itself last
    if let Some(ref exe) = self_exe {
        if exe.exists() {
            match remove_self_binary(exe) {
                Ok(deferred) => {
                    if deferred {
                        println!(
                            "[OK] Scheduled removal of binary after exit: {}",
                            exe.display()
                        );
                    } else {
                        println!("[OK] Removed binary: {}", exe.display());
                    }
                }
                Err(err) => println!("[WARN] Could not remove binary {}: {err}", exe.display()),
            }
        }
    }

    println!();
    println!("Pi Kids has been uninstalled.");
    println!();
    println!("Notes:");
    if cfg!(windows) {
        println!(
            "  - Check your Windows User PATH if the installer added %USERPROFILE%\\.cargo\\bin or %USERPROFILE%\\.local\\bin and you no longer need it."
        );
    } else {
        println!(
            "  - Check your shell profile (~/.zshrc, ~/.bashrc, ~/.profile, or ~/.config/fish/config.fish) for any PATH line added by install.sh."
        );
    }
    if paths.default_sandbox_dir.exists() {
        println!(
            "  - Your projects workspace was left intact: {}",
            paths.default_sandbox_dir.display()
        );
    }
    println!(
        "  - pi-rust (`pi`) was installed separately; remove it manually if you no longer use it."
    );

    Ok(())
}

fn collect_shortcut_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();

    #[cfg(target_os = "macos")]
    {
        if let Some(base) = BaseDirs::new() {
            out.push(base.home_dir().join("Applications").join("Pi Kids.app"));
        }
        if let Some(user) = UserDirs::new() {
            if let Some(desktop) = user.desktop_dir() {
                out.push(desktop.join("Pi Kids.app"));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(user) = UserDirs::new() {
            if let Some(desktop) = user.desktop_dir() {
                out.push(desktop.join("Pi Kids.lnk"));
            }
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(base) = BaseDirs::new() {
            out.push(
                base.data_local_dir()
                    .join("applications")
                    .join("pi-kids.desktop"),
            );
        }
    }

    out
}

/// Locate `cargo-dist` installer receipt file(s) (`pi-kids-receipt.json`).
fn collect_cargo_dist_receipts() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(base) = BaseDirs::new() {
        #[cfg(target_os = "windows")]
        {
            candidates.push(
                base.data_local_dir()
                    .join("pi-kids")
                    .join("pi-kids-receipt.json"),
            );
        }

        #[cfg(not(target_os = "windows"))]
        {
            // cargo-dist / axoupdater writes to $XDG_CONFIG_HOME/pi-kids/pi-kids-receipt.json
            // or $HOME/.config/pi-kids/pi-kids-receipt.json (even on macOS).
            if let Ok(xdg_cfg) = env::var("XDG_CONFIG_HOME") {
                if !xdg_cfg.trim().is_empty() {
                    candidates.push(
                        PathBuf::from(xdg_cfg)
                            .join("pi-kids")
                            .join("pi-kids-receipt.json"),
                    );
                }
            }
            candidates.push(
                base.home_dir()
                    .join(".config")
                    .join("pi-kids")
                    .join("pi-kids-receipt.json"),
            );
            candidates.push(
                base.config_dir()
                    .join("pi-kids")
                    .join("pi-kids-receipt.json"),
            );
        }
    }

    let mut unique = Vec::new();
    for path in candidates {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

fn remove_receipt(receipt: &Path) {
    if !receipt.is_file() {
        return;
    }
    provision::set_file_readonly(receipt, false, false);
    match fs::remove_file(receipt) {
        Ok(()) => {
            println!("[OK] Removed cargo-dist receipt: {}", receipt.display());
            if let Some(parent) = receipt.parent() {
                // Only succeeds if the receipt directory is now completely empty
                let _ = fs::remove_dir(parent);
            }
        }
        Err(err) => println!(
            "[WARN] Could not remove receipt {}: {err}",
            receipt.display()
        ),
    }
}

fn remove_path_force(path: &Path, label: &str) {
    let Ok(meta) = path.symlink_metadata() else {
        return;
    };
    let result = if meta.file_type().is_symlink() || meta.is_file() {
        provision::set_file_readonly(path, false, false);
        fs::remove_file(path).map_err(anyhow::Error::from)
    } else {
        remove_dir_all_force(path)
    };
    match result {
        Ok(()) => println!("[OK] Removed {label}: {}", path.display()),
        Err(err) => println!("[WARN] Could not remove {label} {}: {err}", path.display()),
    }
}

/// Recursively clear read-only permissions (needed on Windows for locked `0400`/readonly
/// files in `<data_dir>/agent/`) before removing a directory tree.
pub fn remove_dir_all_force(dir: &Path) -> Result<()> {
    clear_readonly_recursive(dir);
    fs::remove_dir_all(dir).with_context(|| format!("failed to remove {}", dir.display()))
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = path.symlink_metadata() else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                clear_readonly_recursive(&entry.path());
            }
        }
    } else {
        provision::set_file_readonly(path, false, false);
    }
}

/// Remove the currently running binary. Returns `Ok(true)` if deferred until process exit (Windows).
fn remove_self_binary(exe: &Path) -> Result<bool> {
    #[cfg(target_os = "windows")]
    {
        use std::process::{Command, Stdio};
        provision::set_file_readonly(exe, false, false);
        let exe_str = exe.to_string_lossy().replace('"', "");
        let cmdline = format!("ping -n 2 127.0.0.1 >NUL & del /F /Q \"{exe_str}\"");
        Command::new("cmd")
            .args(["/C", &cmdline])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to schedule binary removal via cmd.exe")?;
        Ok(true)
    }

    #[cfg(not(target_os = "windows"))]
    {
        provision::set_file_readonly(exe, false, false);
        fs::remove_file(exe).with_context(|| format!("failed to remove {}", exe.display()))?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_dir_all_force_deletes_readonly_locked_files() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("PiKids");
        let agent = data.join("agent");
        fs::create_dir_all(&agent).unwrap();

        let locked = agent.join("auth.json");
        fs::write(&locked, "{}").unwrap();
        provision::set_file_readonly(&locked, true, true);
        assert!(fs::metadata(&locked).unwrap().permissions().readonly());

        remove_dir_all_force(&data).unwrap();
        assert!(!data.exists());
    }

    #[test]
    fn remove_receipt_deletes_file_and_empty_parent_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("pi-kids");
        fs::create_dir_all(&cfg_dir).unwrap();
        let receipt = cfg_dir.join("pi-kids-receipt.json");
        fs::write(&receipt, r#"{"binaries":["pi-kids"]}"#).unwrap();

        remove_receipt(&receipt);
        assert!(!receipt.exists());
        assert!(!cfg_dir.exists());
    }
}
