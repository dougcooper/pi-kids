use std::io::{self, Write};

use anyhow::{bail, Context, Result};
use inquire::{Password, PasswordDisplayMode};
use keyring::Entry;

use crate::cli::SecretCommand;

const KEYRING_SERVICE: &str = "pi-kids";

pub fn set_secret(name: &str, value: &str) -> Result<()> {
    validate_secret_name(name)?;
    let entry = Entry::new(KEYRING_SERVICE, name)
        .with_context(|| format!("failed to open OS keychain entry for '{name}'"))?;
    entry
        .set_password(value)
        .with_context(|| format!("failed to store '{name}' in OS keychain"))?;
    Ok(())
}

pub fn get_secret(name: &str) -> Result<String> {
    validate_secret_name(name)?;
    let entry = Entry::new(KEYRING_SERVICE, name)
        .with_context(|| format!("failed to open OS keychain entry for '{name}'"))?;
    entry
        .get_password()
        .with_context(|| format!("secret '{name}' not found in OS keychain"))
}

pub fn delete_secret(name: &str) -> Result<()> {
    validate_secret_name(name)?;
    let entry = Entry::new(KEYRING_SERVICE, name)
        .with_context(|| format!("failed to open OS keychain entry for '{name}'"))?;
    entry
        .delete_credential()
        .with_context(|| format!("failed to delete '{name}' from OS keychain"))?;
    Ok(())
}

/// Format a Pi `!command` value pointing to `<self_exe> secret get <name>`.
pub fn pi_command_reference(self_exe: &std::path::Path, secret_name: &str) -> String {
    let exe = self_exe.to_string_lossy();
    if exe.contains(' ') {
        format!("!\"{exe}\" secret get {secret_name}")
    } else {
        format!("!{exe} secret get {secret_name}")
    }
}

pub fn run_secret_cmd(cmd: SecretCommand) -> Result<()> {
    match cmd {
        SecretCommand::Set { name } => {
            validate_secret_name(&name)?;
            let value = Password::new(&format!("Enter secret value for '{name}':"))
                .with_display_mode(PasswordDisplayMode::Masked)
                .without_confirmation()
                .prompt()
                .context("cancelled")?;
            if value.trim().is_empty() {
                bail!("secret value cannot be empty");
            }
            set_secret(&name, value.trim())?;
            println!("[OK] Stored '{name}' in your OS keychain (service: {KEYRING_SERVICE}).");
            Ok(())
        }
        SecretCommand::Get { name } => {
            let value = get_secret(&name)?;
            // Print bare secret with no trailing newline for Pi's `!command` resolution
            let mut stdout = io::stdout();
            stdout.write_all(value.as_bytes())?;
            stdout.flush()?;
            Ok(())
        }
        SecretCommand::Delete { name } => {
            delete_secret(&name)?;
            println!("[OK] Deleted '{name}' from your OS keychain.");
            Ok(())
        }
    }
}

pub fn validate_secret_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    {
        bail!("invalid secret name '{name}': use only letters, digits, '_', '-', '.', or ':'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn validates_secret_names_and_formats_command_ref() {
        assert!(validate_secret_name("provider:anthropic").is_ok());
        assert!(validate_secret_name("my_endpoint-1").is_ok());
        assert!(validate_secret_name("bad name").is_err());
        assert!(validate_secret_name("bad;rm").is_err());

        assert_eq!(
            pi_command_reference(Path::new("/usr/local/bin/pi-kids"), "provider:anthropic"),
            "!/usr/local/bin/pi-kids secret get provider:anthropic"
        );
        assert_eq!(
            pi_command_reference(
                Path::new(r"C:\Users\Alex Cooper\.cargo\bin\pi-kids.exe"),
                "endpoint:ollama"
            ),
            r#"!"C:\Users\Alex Cooper\.cargo\bin\pi-kids.exe" secret get endpoint:ollama"#
        );
    }
}
