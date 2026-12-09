//! `anvil check`: runs the verify command the way the agent does, and shows
//! what the model would read if it failed (Milestone 6). Needs no model.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Args;

use anvil_config::Config;
use anvil_tools::{ToolCall, Toolbox};

use crate::act::cancel_on_ctrl_c;
use crate::chat::Style;
use anvil_setup::{Build, tool_settings};

#[derive(Args)]
pub struct CheckArgs {
    /// The command to run [default: [agent] verify_command]
    command: Vec<String>,

    /// The project folder [default: the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,

    /// Show the command's whole output too, before the condensed report
    #[arg(long)]
    raw: bool,
}

pub async fn run(config: &Config, args: CheckArgs) -> Result<ExitCode> {
    let command = if args.command.is_empty() {
        config.agent.verify_command.trim().to_string()
    } else {
        args.command.join(" ")
    };
    if command.is_empty() {
        bail!("no command: give one, or set [agent] verify_command in anvil.toml");
    }
    let project = match &args.project {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().context("cannot read the current folder")?,
    };
    let toolbox = Toolbox::new(&project, tool_settings(&config.tools, Build::Main))?;
    let call = ToolCall::RunCommand {
        command: command.clone(),
    };
    let output = toolbox.run(&call, &cancel_on_ctrl_c()).await?;
    let style = Style::detect();
    if args.raw {
        println!("{}\n", output.text);
    }
    eprintln!("{}{}{}", style.dim(), output.summary, style.reset());
    if output.exit_code == Some(0) {
        println!("✓ `{command}` passed.");
        return Ok(ExitCode::SUCCESS);
    }
    let condensed = anvil_agent::condense(
        &command,
        &output.text,
        toolbox.project(),
        config.agent.check_max_errors,
    );
    println!("{}", condensed.text);
    let raw_lines = output.text.lines().count();
    let short_lines = condensed.text.lines().count();
    eprintln!(
        "{}{raw_lines} lines of output, {short_lines} for the model{}",
        style.dim(),
        style.reset()
    );
    Ok(ExitCode::FAILURE)
}
