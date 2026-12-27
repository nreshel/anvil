//! The agent's tools.
//!
//! - [`ToolCall`] (Milestone 2): what the model may ask for, as Rust types with a
//!   JSON schema.
//! - [`Toolbox`] (Milestone 3): runs a call inside one project folder. It gives
//!   back a [`ToolOutput`] for the model, or a [`ToolError`] whose message is
//!   written for the model too, so it can correct itself.
//!
//! Every path goes through [`ProjectRoot::resolve`] first, so no tool can touch
//! a file outside the project or inside `.git`. The one exception: the folders
//! of plugins that are switched on, which the model can read but not change.

mod call;
mod command;
mod edit;
mod error;
mod keep_alive;
mod list;
mod paths;
mod read;
mod search;
mod shell;
mod text;

// Test-only helpers: a fake project in a temporary folder. `#[cfg(test)]` leaves
// this module out of normal builds entirely.
#[cfg(test)]
mod fixture;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

pub use call::{
    DelegateCall, DocumentsCall, ExtraCall, Flashcard, FlashcardsCall, MemoryCall, PluginCall,
    PluginChange, PluginPart, ReminderChange, RemindersCall, ToolCall, WebCall,
};
pub use error::ToolError;
pub use keep_alive::KeepAlive;
pub use list::project_files;
pub use paths::{ProjectPath, ProjectRoot};
pub use shell::{is_wsl, shell_name, shell_path};
pub use text::changes;

/// Limits and settings from anvil.toml's `[tools]` section.
///
/// The CLI fills this in from the config. Like anvil-llm, this crate doesn't
/// read config files itself, so it stays easy to test and reuse.
#[derive(Debug, Clone)]
pub struct Settings {
    /// read_file shows at most this many lines per call.
    pub read_max_lines: usize,
    /// Longer lines are cut, in every tool's output.
    pub max_line_chars: usize,
    pub list_max_entries: usize,
    pub search_max_matches: usize,
    /// edit's last fallback: how similar (0.5 to 1.0) a fuzzy match must be.
    pub fuzzy_min_similarity: f64,
    /// The program and its first arguments; the command line is added as the
    /// last argument. E.g. `["bash", "-lc"]`.
    pub shell: Vec<String>,
    pub command_timeout: Duration,
    /// Output kept per stream (stdout and stderr): its first and last half.
    pub command_max_output_bytes: usize,
    /// A command kept running from the first `run_command` until the toolbox
    /// is dropped, e.g. `["wsl.exe", "-e", "cat"]` so WSL doesn't shut down
    /// between commands. It gets a pipe as input, closed at the end. Empty:
    /// none.
    pub keep_alive: Vec<String>,
}

/// What a tool did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// One line for people, e.g. "Read src/main.rs, lines 1-40 of 120". The CLI
    /// prints it; the GUI's tool cards (Milestone 9) will show it.
    pub summary: String,
    /// The whole result, for the model.
    pub text: String,
    /// run_command only: the command's exit code. `None` for the other tools,
    /// and for a command that was stopped (time limit, signal).
    pub exit_code: Option<i32>,
}

/// Runs tool calls inside one project folder.
#[derive(Debug, Clone)]
pub struct Toolbox {
    root: ProjectRoot,
    settings: Settings,
    /// Started by the first command, shared by clones, stopped with the last.
    keep_alive: Arc<OnceLock<Option<KeepAlive>>>,
}

impl Toolbox {
    pub fn new(project: &Path, settings: Settings) -> Result<Self, ToolError> {
        Ok(Self {
            root: ProjectRoot::new(project)?,
            settings,
            keep_alive: Arc::default(),
        })
    }

    /// Also lets the model read in `dir`, as `@name/...` (a plugin's folder).
    pub fn with_folder(mut self, name: &str, dir: &Path) -> Self {
        if let Err(error) = self.root.add_folder(name, dir, &self.settings.shell) {
            tracing::warn!(name, %error, "the plugin's files can't be read");
        }
        self
    }

    /// The project folder.
    pub fn project(&self) -> &Path {
        self.root.dir()
    }

    /// The file `read_file` shows for `path`, as the model sees it:
    /// "src/main.rs", or "@name/..." for a plugin's.
    pub fn shown(&self, path: &str) -> String {
        let found = self.root.resolve_to_read(path);
        found.map_or_else(|_| path.to_string(), |path| path.shown)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// An approved command hook receives its event as JSON on stdin. `folders`
    /// are variables it can use, each with a folder in it.
    pub async fn hook(
        &self,
        command: &str,
        input: Vec<u8>,
        timeout: u64,
        folders: &[(&str, &Path)],
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let mut settings = self.settings.clone();
        settings.command_timeout = settings
            .command_timeout
            .min(std::time::Duration::from_secs(timeout));
        let hook = command::Hook { input, folders };
        command::execute(&self.root, &settings, command, Some(hook), cancel).await
    }

    /// Runs one call. `cancel` stops a running command (Ctrl+C).
    ///
    /// The file tools are plain (blocking) functions: on small files they take
    /// microseconds. Only `run_command` is truly `async`, because it waits on a
    /// process, a timer and `cancel` at the same time. (The GUI may later move the
    /// file tools onto a background thread with `tokio::task::spawn_blocking`.)
    pub async fn run(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        // The same meaning checks as after parsing the model's reply, in case a
        // call arrives from somewhere else.
        call.check().map_err(ToolError::Rejected)?;
        tracing::debug!(tool = call.name(), "running tool");
        let (root, settings) = (&self.root, &self.settings);
        match call {
            ToolCall::ReadFile {
                path,
                start_line,
                end_line,
            } => read::read_file(root, settings, path, *start_line, *end_line),
            // `check()` above made sure depth is 1 to 3, so `as usize` can't lose anything.
            ToolCall::ListDir { path, depth } => {
                list::list_dir(root, settings, path, depth.unwrap_or(1) as usize)
            }
            ToolCall::Search { pattern, path } => {
                search::search(root, settings, pattern, path.as_deref())
            }
            ToolCall::Edit {
                path,
                search,
                replace,
            } => edit::edit(root, settings, path, search, replace),
            ToolCall::RunCommand { command } => {
                self.keep_alive
                    .get_or_init(|| KeepAlive::start(&settings.keep_alive));
                command::run_command(root, settings, command, cancel).await
            }
            // These don't work in the project folder; the agent runs them.
            ToolCall::Web(_)
            | ToolCall::Plugin(_)
            | ToolCall::Memory(_)
            | ToolCall::Documents(_)
            | ToolCall::Reminders(_)
            | ToolCall::Flashcards(_)
            | ToolCall::Extra(_)
            | ToolCall::Delegate(_) => Err(ToolError::Rejected(format!(
                "{} isn't available here",
                call.name()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Fixture;

    #[tokio::test]
    async fn run_checks_the_call_before_running_it() {
        let fx = Fixture::new();
        let call = ToolCall::ReadFile {
            path: "src/main.rs".into(),
            start_line: Some(0),
            end_line: None,
        };
        let error = fx.toolbox.run(&call, &CancellationToken::new()).await;
        assert_eq!(
            error,
            Err(ToolError::Rejected("line numbers start at 1, not 0".into()))
        );
    }

    #[tokio::test]
    async fn run_sends_each_call_to_its_tool() {
        let fx = Fixture::new();
        let cancel = CancellationToken::new();
        let calls = [
            ToolCall::ListDir {
                path: ".".into(),
                depth: None,
            },
            ToolCall::ReadFile {
                path: "README.md".into(),
                start_line: None,
                end_line: None,
            },
            ToolCall::Search {
                pattern: "double".into(),
                path: None,
            },
        ];
        let summaries: Vec<String> = {
            let mut out = Vec::new();
            for call in &calls {
                out.push(fx.toolbox.run(call, &cancel).await.unwrap().summary);
            }
            out
        };
        assert!(summaries[0].starts_with("Listed ."), "{summaries:?}");
        assert!(summaries[1].starts_with("Read README.md"), "{summaries:?}");
        assert!(summaries[2].starts_with("Searched"), "{summaries:?}");
    }
}
