//! `anvil`: the command-line front end.
//!
//! Milestone 1: `anvil chat` streams answers from the model in the chosen
//! profile, and `anvil profiles` lists the profiles in anvil.toml.
//! Milestone 2: `anvil act` turns a request into a typed tool call, and
//! `anvil probe` measures how reliably that works on hard prompts.
//! Milestone 3: `anvil act --run` runs the tool call in a project folder.
//! Milestone 4: `anvil run` works on a task step by step until it's done.
//! Milestone 5: `anvil map` shows the repo map a run starts with.
//! After Milestone 10: `anvil run` picks the model for each task, and `anvil
//! model` shows, loads and closes models.

mod act;
mod chat;
mod check;
mod eval;
mod map;
mod model;
mod probe;
mod run;
mod sandbox;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use anvil_agent::AgentError;
use anvil_config::{Config, ConfigError, Profile, REASONING_EFFORTS};
use anvil_llm::{LlmError, StructuredError};
use anvil_setup::thinking::{self, Offer};
use anvil_tools::ToolError;

/// clap turns this struct into the command-line parser: field names become
/// flags, and the `///` doc comments become the `--help` text.
#[derive(Parser)]
#[command(name = "anvil", version, about = "A coding agent for small local LLMs")]
struct Cli {
    /// Path to anvil.toml [default: the nearest one in this folder or above]
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Model profile from anvil.toml [default: its `profile` setting; for
    /// `anvil run`, the model its `[route]` section picks for the task]
    #[arg(long, short, global = true, value_name = "NAME")]
    profile: Option<String>,

    /// Print debug logs to stderr; twice (-vv) also every prompt sent
    #[arg(long, short, global = true, action = clap::ArgAction::Count)]
    verbose: u8,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Chat with the model. Without a prompt, starts an interactive chat.
    Chat(ChatArgs),
    /// Work on a task step by step: plan, act, check, until done
    Run(run::RunArgs),
    /// Show the repo map a run would start with for a task
    Map(map::MapArgs),
    /// Run the verify command and show the failure as the model would read it
    Check(check::CheckArgs),
    /// List, show, apply or remove the sandboxes `anvil run` works in
    Sandbox(sandbox::SandboxArgs),
    /// Take back the last sandbox you applied
    Undo(sandbox::UndoArgs),
    /// Run the eval tasks with the model and measure the results
    Eval(eval::EvalArgs),
    /// Ask the model for the single next tool call; --run runs it
    Act(act::ActArgs),
    /// Measure structured output on hard prompts
    Probe(probe::ProbeArgs),
    /// List the model profiles in anvil.toml
    Profiles,
    /// Show which model is open; load or close one
    Model(model::ModelArgs),
}

#[derive(Args)]
pub struct ChatArgs {
    /// What to ask. Leave it out for an interactive chat.
    prompt: Vec<String>,

    /// System prompt
    #[arg(long)]
    system: Option<String>,

    /// Most tokens to generate per answer (reasoning included)
    #[arg(long, default_value_t = 4096)]
    max_tokens: u32,

    /// Override the profile's temperature for this run
    #[arg(long)]
    temperature: Option<f32>,

    /// Override the profile's top_p for this run
    #[arg(long)]
    top_p: Option<f32>,

    /// Override the profile's reasoning effort for this run
    #[arg(long, value_parser = REASONING_EFFORTS)]
    reasoning_effort: Option<String>,

    /// Also show the model's reasoning (dimmed, on stderr)
    #[arg(long)]
    show_reasoning: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    anvil_setup::init_logging(cli.verbose);
    match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            report(&err);
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current folder")?;
    let path = Config::find(cli.config.as_deref(), &cwd)?;
    let config = Config::load(&path)?;
    tracing::debug!(path = %path.display(), "loaded config");

    match cli.command {
        Command::Profiles => list_profiles(&config, &path).await,
        Command::Model(args) => model::run(&config, args).await?,
        Command::Chat(args) => {
            let (name, profile) = config.profile(cli.profile.as_deref())?;
            chat::run(name, profile, args).await?;
        }
        Command::Run(args) => {
            run::run(&config, cli.profile.as_deref(), args).await?;
        }
        Command::Map(args) => {
            let (_, profile) = config.profile(cli.profile.as_deref())?;
            map::run(&config, profile, args).await?;
        }
        Command::Sandbox(args) => sandbox::run(args).await?,
        Command::Eval(args) => {
            let (name, profile) = config.profile(cli.profile.as_deref())?;
            let setup = eval::Setup {
                config: &config,
                config_path: &path,
                profile_name: name,
                profile,
            };
            eval::run(setup, args).await?;
        }
        Command::Undo(args) => sandbox::undo(args).await?,
        // The one command whose exit code says something: 1 if the check failed.
        Command::Check(args) => return check::run(&config, args).await,
        Command::Act(args) => {
            let (_, profile) = config.profile(cli.profile.as_deref())?;
            act::run(profile, &config.tools, args).await?;
        }
        Command::Probe(args) => {
            let (name, profile) = config.profile(cli.profile.as_deref())?;
            probe::run(name, profile, args).await?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn list_profiles(config: &Config, path: &Path) {
    println!("Profiles in {} (* = default):", path.display());
    // All at once: an Ollama that isn't running takes a moment to say so.
    let offers: Vec<_> = config
        .profiles
        .values()
        .cloned()
        .map(|profile| tokio::spawn(async move { thinking::offer(&profile).await }))
        .collect();
    for ((name, p), offer) in config.profiles.iter().zip(offers) {
        let marker = if *name == config.profile { "*" } else { " " };
        let ctx = p.ctx_size.map_or("-".to_string(), |n| n.to_string());
        println!(
            "{marker} {name:<18} {:<13} {:<14} ctx {ctx:<7} {}",
            p.backend.to_string(),
            p.model,
            p.base_url
        );
        println!(
            "  {:<18} {}",
            "",
            thinking_line(p, offer.await.ok().flatten())
        );
    }
}

/// What a profile's model offers for `reasoning_effort`, and what it gets.
fn thinking_line(profile: &Profile, offer: Option<Offer>) -> String {
    let Some(Offer { thinking, .. }) = offer else {
        return "thinking: can't tell now (the model's server or file isn't there)".into();
    };
    if thinking.levels.is_empty() {
        return "thinking: no levels to choose from".into();
    }
    let levels = thinking.levels.join(", ");
    match (&profile.reasoning_effort, &thinking.default) {
        (Some(effort), _) => format!("thinking: {levels}; set to {effort}"),
        (None, Some(default)) => format!("thinking: {levels}; {default} if not set"),
        (None, None) => format!("thinking: {levels}"),
    }
}

/// Prints an error with all its causes, plus advice when we recognise it.
pub fn report(err: &anyhow::Error) {
    // `{:#}` prints the whole chain of causes, separated by ": ".
    eprintln!("error: {err:#}");
    if let Some(hint) = hint(err) {
        eprintln!("hint: {hint}");
    }
}

/// Advice for errors we recognise. `anyhow::Error` hides the concrete type, so we
/// walk the chain of causes and *downcast*: "is this one of our error types?"
fn hint(err: &anyhow::Error) -> Option<&'static str> {
    for cause in err.chain() {
        if let Some(llm) = cause.downcast_ref::<LlmError>() {
            return llm_hint(llm);
        }
        if let Some(AgentError::Llm(llm)) = cause.downcast_ref::<AgentError>() {
            return llm_hint(llm);
        }
        if let Some(structured) = cause.downcast_ref::<StructuredError>() {
            return match structured {
                // `#[error(transparent)]` hides the inner error from `chain()`,
                // so we look inside ourselves.
                StructuredError::Llm(llm) => llm_hint(llm),
                StructuredError::Unfinished(_) => Some(
                    "the model ran out of tokens before answering; try again, a higher \
                     --max-tokens, or the other --strategy",
                ),
                StructuredError::NoAnswer { .. } => Some(
                    "the model answered in another form than asked; try again, or the other \
                     --strategy",
                ),
                _ => None,
            };
        }
        if let Some(ToolError::Shell { .. }) = cause.downcast_ref::<ToolError>() {
            return Some(
                "check [tools] shell in anvil.toml. For WSL: does `wsl -l -v` list a \
                 distribution? For Git Bash: is the path to bash.exe right?",
            );
        }
        if let Some(ConfigError::NotFound { .. }) = cause.downcast_ref::<ConfigError>() {
            return Some(
                "run anvil inside the project folder, or pass --config <path to anvil.toml>",
            );
        }
    }
    None
}

fn llm_hint(error: &LlmError) -> Option<&'static str> {
    match error {
        LlmError::Connect { .. } => Some(
            "is the server running? llama-server: .\\scripts\\start-llama-server.ps1; \
             Ollama: start the Ollama app. Or pick another profile with --profile.",
        ),
        LlmError::Http { status: 404, .. } => {
            Some("check base_url (it should end in /v1) and model in anvil.toml")
        }
        LlmError::Http { status: 400, .. } => Some(
            "the server refused the request; with --strategy schema or tools, the server \
             may not support part of the schema",
        ),
        LlmError::Stream(_) | LlmError::EndedEarly => {
            Some("the server stopped in the middle of the reply; check its window for errors")
        }
        _ => None,
    }
}
