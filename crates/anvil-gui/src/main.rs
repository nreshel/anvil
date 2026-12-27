//! `anvil-gui`: Anvil's window (Milestone 9). The same agent as `anvil run`,
//! with its events drawn instead of printed.
//!
//! `anvil-gui --demo` plays a scripted run with fake events: no model, no
//! server, for trying the window out.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod attachments;
mod changes;
mod code;
mod demo;
mod diff;
mod editor;
#[cfg(any(target_os = "macos", test))]
mod macos;
mod models;
mod notify;
mod open_apps;
mod palette;
mod status;
mod task;
mod terminal;
mod theme;
mod thread;
mod tree;
mod view;
mod voice;
mod widgets;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use eframe::egui;

#[derive(Parser)]
#[command(version, about = "Anvil's window: tasks, their threads, their changes")]
struct Args {
    /// A scripted run with fake events: no model, no server
    #[arg(long)]
    demo: bool,

    /// anvil.toml to use [default: the nearest one, from the current folder up]
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Model profile from anvil.toml [default: the one used last]
    #[arg(long, short)]
    profile: Option<String>,

    /// The project folder [default: the one used last, or the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,

    /// Print debug logs to stderr; twice (-vv) also every prompt sent
    #[arg(long, short, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn main() -> ExitCode {
    let args = Args::parse();
    anvil_setup::init_logging(args.verbose);
    // The agent is async; egui isn't. The window runs on this thread, the
    // runs on the runtime's threads.
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    // On a Mac this would replace the app's own icon in the Dock, with one that's
    // bigger than its neighbors' and blurry. Empty leaves it alone.
    let icon = if cfg!(target_os = "macos") {
        egui::IconData::default()
    } else {
        widgets::brand_icon(64)
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Anvil")
            .with_app_id("anvil")
            .with_icon(icon)
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };
    let app = app::Options {
        demo: args.demo,
        config: args.config,
        profile: args.profile,
        project: args.project,
    };
    let started = eframe::run_native(
        "Anvil",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            macos::quit_like_the_close_button();
            Ok(Box::new(app::App::new(cc, app, runtime)))
        }),
    );
    match started {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
