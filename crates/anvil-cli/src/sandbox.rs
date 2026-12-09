//! `anvil sandbox ...` and `anvil undo` (Milestone 7): look at, apply, drop
//! and undo the sandboxes `anvil run` works in.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Subcommand, ValueEnum};

use anvil_sandbox::{Applied, ChangeKind, Sandbox, SandboxError, undo_apply};

use crate::chat::Style;

#[derive(Args)]
pub struct SandboxArgs {
    #[command(subcommand)]
    command: SandboxCommand,

    /// A folder in the project's repository [default: the current folder]
    #[arg(long, value_name = "DIR", global = true)]
    project: Option<PathBuf>,
}

#[derive(Subcommand)]
enum SandboxCommand {
    /// List the sandboxes of this repository
    List,
    /// Show what a sandbox changed, as a diff
    Diff { id: String },
    /// Copy a sandbox's changes into your project, then remove it
    Apply { id: String },
    /// Remove a sandbox without applying it
    Discard { id: String },
    /// Drop a sandbox's last steps
    Undo {
        id: String,
        /// How many steps
        #[arg(long, default_value_t = 1)]
        steps: u32,
    },
}

#[derive(Args)]
pub struct UndoArgs {
    /// A folder in the project's repository [default: the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,
}

/// What `anvil run` does with the sandbox at the end (`--then`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Then {
    /// Show the changes and ask
    Ask,
    /// Apply the changes without asking
    Apply,
    /// Keep the sandbox for later
    Keep,
    /// Remove the sandbox and its changes
    Discard,
}

/// Runs sandbox work (git, files) on a blocking thread, so the async
/// threads stay free.
pub async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, SandboxError> + Send + 'static,
{
    let result = tokio::task::spawn_blocking(work)
        .await
        .context("the sandbox work stopped unexpectedly")?;
    Ok(result?)
}

fn folder(project: Option<PathBuf>) -> Result<PathBuf> {
    match project {
        Some(dir) => Ok(dir),
        None => std::env::current_dir().context("cannot read the current folder"),
    }
}

pub async fn run(args: SandboxArgs) -> Result<()> {
    let project = folder(args.project)?;
    let style = Style::detect();
    match args.command {
        SandboxCommand::List => {
            let list = blocking(move || Sandbox::list(&project)).await?;
            if list.is_empty() {
                println!("No sandboxes.");
            }
            for info in list {
                println!(
                    "{}  {} steps, {} files changed  {}{}{}",
                    info.id,
                    info.steps,
                    info.files,
                    style.dim(),
                    info.path.display(),
                    style.reset()
                );
            }
        }
        SandboxCommand::Diff { id } => {
            let diff = blocking(move || Sandbox::open(&project, &id)?.diff()).await?;
            print!("{diff}");
        }
        SandboxCommand::Apply { id } => {
            let applied = blocking(move || Sandbox::open(&project, &id)?.apply()).await?;
            print_applied("Applied", &applied);
            println!("`anvil undo` takes it back.");
        }
        SandboxCommand::Discard { id } => {
            let shown = id.clone();
            blocking(move || Sandbox::open(&project, &id)?.discard()).await?;
            println!("Removed sandbox {shown}.");
        }
        SandboxCommand::Undo { id, steps } => {
            let dropped = blocking(move || Sandbox::open(&project, &id)?.undo(steps)).await?;
            println!("Dropped {dropped} step(s).");
        }
    }
    Ok(())
}

pub async fn undo(args: UndoArgs) -> Result<()> {
    let project = folder(args.project)?;
    let undone = blocking(move || undo_apply(&project)).await?;
    print_applied("Took back sandbox", &undone);
    Ok(())
}

/// "Applied 1765...: 2 files" and one line per file.
pub fn print_applied(what: &str, applied: &Applied) {
    println!("{what} {}: {} files", applied.id, applied.changes.len());
    for change in &applied.changes {
        let mark = match change.kind {
            ChangeKind::Added => "+",
            ChangeKind::Modified => "~",
            ChangeKind::Deleted => "-",
        };
        println!("  {mark} {}", change.path);
    }
}

/// The end of `anvil run` in a sandbox: show what changed, then apply, keep
/// or discard it.
pub async fn finish(sandbox: Sandbox, then: Then, style: Style) -> Result<()> {
    let (dim, reset) = (style.dim(), style.reset());
    let id = sandbox.id().to_string();
    let root = sandbox.root().display().to_string();
    let looked = sandbox.clone();
    let (files, stat) = blocking(move || {
        looked.snapshot("Last changes")?;
        Ok((looked.changes()?.len(), looked.stat()?))
    })
    .await?;
    if files == 0 {
        blocking(move || sandbox.discard()).await?;
        eprintln!("{dim}No changes, so the sandbox was removed.{reset}");
        return Ok(());
    }
    println!("\nChanged in the sandbox:\n{}", stat.trim_end());
    let then = match then {
        Then::Ask => {
            if crate::run::ask_yes_no("Apply these changes to your project?".into()).await? {
                Then::Apply
            } else {
                Then::Keep
            }
        }
        other => other,
    };
    match then {
        Then::Apply => match blocking(move || sandbox.apply()).await {
            Ok(applied) => {
                print_applied("Applied", &applied);
                println!("`anvil undo` takes it back.");
            }
            // A conflict: nothing was written, and the sandbox is still there.
            Err(error) => {
                eprintln!("{error}");
                eprintln!("Kept sandbox {id} at {root}.");
            }
        },
        Then::Keep | Then::Ask => {
            println!(
                "Kept sandbox {id} at {root}.\n{dim}Later: anvil sandbox diff|apply|discard {id}{reset}"
            );
        }
        Then::Discard => {
            blocking(move || sandbox.discard()).await?;
            println!("Removed sandbox {id} and its changes.");
        }
    }
    Ok(())
}
