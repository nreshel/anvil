//! `anvil map "fix the config parser"`: the repo map the agent would start
//! with for that task (Milestone 5). Handy for seeing what the model is told
//! about your project, and for tuning `[context] repo_map_tokens`.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Args;

use anvil_config::{Config, Profile};
use anvil_context::{RepoMap, TokenCounts};
use anvil_tools::Toolbox;

use crate::chat::Style;
use anvil_setup::{Build, client_for, map_settings, tool_settings};

#[derive(Args)]
pub struct MapArgs {
    /// The task to rank the definitions for; without one, the most used come first
    task: Vec<String>,

    /// The project folder [default: the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,

    /// Token budget for the map [default: [context] repo_map_tokens]
    #[arg(long)]
    tokens: Option<usize>,
}

pub async fn run(config: &Config, profile: &Profile, args: MapArgs) -> Result<()> {
    let project = match &args.project {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().context("cannot read the current folder")?,
    };
    // The toolbox checks the folder the same way `anvil run` does.
    let toolbox = Toolbox::new(&project, tool_settings(&config.tools, Build::Main))?;
    let project = toolbox.project().to_path_buf();
    let settings = map_settings(&config.context);
    let task = args.task.join(" ");

    let started = Instant::now();
    let map = tokio::task::spawn_blocking(move || RepoMap::scan(&project, &task, &settings))
        .await
        .context("the repo map failed")?;
    let scanned = started.elapsed();

    // The token counts come from the profile's server, as in `anvil run`.
    let backend = client_for(profile)?;
    let mut counts = TokenCounts::new();
    let budget = args
        .tokens
        .unwrap_or(config.context.repo_map_tokens as usize);
    let fitted = map.fit(budget, &mut counts, &backend).await;

    println!("{}", fitted.text);
    let style = Style::detect();
    let estimated = if counts.estimated() {
        " (estimated: the server could not count)"
    } else {
        ""
    };
    eprintln!(
        "{}{} of {} definitions, {} of {budget} tokens{estimated} · scanned in {} ms{}",
        style.dim(),
        fitted.shown,
        fitted.total,
        fitted.tokens,
        scanned.as_millis(),
        style.reset()
    );
    Ok(())
}
