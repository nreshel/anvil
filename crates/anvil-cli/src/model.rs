//! `anvil model`: which model is open, and loading or closing one yourself.
//!
//! `anvil run` does this by itself when anvil.toml has a `[route]` section;
//! this is for when you want the model ready before a task, or gone after it.

use anyhow::Result;
use clap::{Args, Subcommand};

use anvil_config::{Config, RouteConfig};
use anvil_setup::models::{Host, Machine, OpenModel, available_ram};
use anvil_setup::route::{Pick, Request};

use crate::act::cancel_on_ctrl_c;
use crate::run::{Printer, open_model};

#[derive(Args)]
pub struct ModelArgs {
    #[command(subcommand)]
    command: Option<ModelCommand>,
}

#[derive(Subcommand)]
enum ModelCommand {
    /// Show which model is open, and the free RAM (the default)
    Status,
    /// Load a profile's model; closes the open one first, after asking
    Load {
        /// A profile from anvil.toml
        profile: String,
        /// Close other models without asking
        #[arg(long)]
        close_models: bool,
    },
    /// Close every open model, and free its memory
    Close,
}

pub async fn run(config: &Config, args: ModelArgs) -> Result<()> {
    let host = Host::new(config.clone());
    match args.command.unwrap_or(ModelCommand::Status) {
        ModelCommand::Status => status(config, &host).await,
        ModelCommand::Load {
            profile,
            close_models,
        } => {
            let cancel = cancel_on_ctrl_c();
            let mut printer = Printer::new(false, false, 0);
            let request = Request {
                task: "",
                pick: Pick::Profile(profile),
                read_only: false,
                close: close_models,
                images: false,
            };
            let loaded = open_model(config, &host, &request, &cancel, &mut printer).await?;
            if loaded.is_none() {
                eprintln!("stopped");
            }
        }
        ModelCommand::Close => close(&host).await?,
    }
    Ok(())
}

async fn status(config: &Config, host: &Host) {
    let open = host.open().await;
    if open.is_empty() {
        println!("No model is open.");
    }
    for model in &open {
        let state = if model.ready { "ready" } else { "loading" };
        let profile = match &model.profile {
            Some(profile) => format!("profile {profile}"),
            None => "no profile in anvil.toml".to_string(),
        };
        println!("{}: {state}, {profile}", model.name);
    }
    if let Some(free) = host.free_ram_gb(&[]).await {
        println!(
            "Free RAM: {}{}",
            available_ram(free),
            if_closed(host, &open).await
        );
    }
    match &config.route {
        Some(RouteConfig { everyday, coding }) => {
            println!("Routing: {everyday} for everyday tasks, {coding} for coding");
        }
        None => println!("Routing: off (anvil.toml has no [route] section)"),
    }
}

/// " (31.2 GB once it's closed)", or nothing if no model is open.
async fn if_closed(host: &Host, open: &[OpenModel]) -> String {
    if open.is_empty() {
        return String::new();
    }
    match host.free_ram_gb(open).await {
        Some(free) => format!(" ({} with every model closed)", available_ram(free)),
        None => String::new(),
    }
}

async fn close(host: &Host) -> Result<()> {
    let open = host.open().await;
    if open.is_empty() {
        println!("No model is open.");
    }
    for model in &open {
        println!("Closing {}…", model.name);
        host.close(model)
            .await
            .map_err(|error| anyhow::anyhow!("could not close {}: {error}", model.name))?;
    }
    Ok(())
}
