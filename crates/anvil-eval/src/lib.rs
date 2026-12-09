//! The eval harness (Milestone 8): small tasks with a judged result.
//!
//! A unit test checks one function; an eval checks the whole of Anvil, with a
//! real model, from the task to the result: did the code end up right? Run the
//! same tasks before and after a change, and the numbers say whether it helped.
//!
//! This crate knows tasks and results. Running the agent is the CLI's job
//! (`anvil eval`), so this crate needs no model and no server.

mod report;
mod task;

pub use report::{Comparison, Report, RunResult, Summary};
pub use task::{Task, load_all};

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{}: {source}", path.display())]
    Toml {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("{}: {source}", path.display())]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{}: {problem}", path.display())]
    Invalid { path: PathBuf, problem: String },
    #[error("no task named {0} (they're the folders in evals/tasks)")]
    NoSuchTask(String),
}

/// Wraps an I/O error with its path, for `map_err`.
pub(crate) fn io(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> EvalError + '_ {
    move |source| EvalError::Io {
        path: path.to_path_buf(),
        source,
    }
}
