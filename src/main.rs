use std::process::ExitCode;

use clap::Parser;
use pi_kids::cli::{Cli, Command};
use pi_kids::paths::AppPaths;
use pi_kids::policy::Policy;
use pi_kids::{
    cli_mcp, doctor, endpoint, launcher, logs, mcp_cmd, mcp_proxy, profile_cmd, setup, uninstall,
};

fn main() -> ExitCode {
    match try_main() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("pi-kids error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn try_main() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    let paths = AppPaths::resolve()?;

    match cli.command {
        None => {
            let resolved =
                Policy::resolve(&paths, cli.policy.as_deref(), cli.profile.as_deref())?;
            launcher::run_launch(&paths, &resolved, cli.dry_run, &cli.extra_args)
        }
        Some(Command::McpProxy {
            server,
            upstream,
            upstream_args,
        }) => {
            let resolved =
                Policy::resolve(&paths, cli.policy.as_deref(), cli.profile.as_deref())?;
            mcp_proxy::run_proxy(
                &server,
                &resolved.policy,
                &paths.logs_dir,
                upstream.as_deref(),
                &upstream_args,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::CliMcp) => {
            let resolved =
                Policy::resolve(&paths, cli.policy.as_deref(), cli.profile.as_deref())?;
            let sandbox_dir = resolved.policy.resolved_sandbox_dir(&paths);
            paths.ensure_dirs(&sandbox_dir)?;
            cli_mcp::run_cli_mcp(&resolved.policy, &sandbox_dir, &paths.logs_dir)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Mcp { command }) => {
            mcp_cmd::run_mcp_cmd(
                &paths,
                cli.policy.as_deref(),
                cli.profile.as_deref(),
                command,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Setup {
            non_interactive,
            skip_pi_install,
            create_shortcut,
        }) => {
            setup::run_setup(
                &paths,
                cli.profile.as_deref(),
                non_interactive,
                skip_pi_install,
                create_shortcut,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Doctor { skip_mcp_probe }) => {
            let resolved =
                Policy::resolve(&paths, cli.policy.as_deref(), cli.profile.as_deref())?;
            doctor::run_doctor(&paths, &resolved, skip_mcp_probe)
        }
        Some(Command::Profile { command }) => {
            profile_cmd::run_profile(&paths, command)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Models {
            base_url,
            api_key,
            refresh,
        }) => {
            endpoint::run_models_cmd(
                &paths.agent_dir,
                base_url.as_deref(),
                api_key.as_deref(),
                refresh,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Logs {
            days,
            server,
            blocked_only,
            limit,
        }) => {
            logs::run_logs(&paths, days, server.as_deref(), blocked_only, limit)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Uninstall { yes, keep_data }) => {
            uninstall::run_uninstall(&paths, yes, keep_data)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
