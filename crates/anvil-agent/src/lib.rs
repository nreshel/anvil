//! The agent loop (Milestone 4): plan first, then act and verify one step at a
//! time, with a step cap, as a stream of typed events.
//!
//! ```no_run
//! # async fn demo(agent: anvil_agent::Agent<anvil_llm::OpenAiClient>) {
//! let (events, mut incoming) = tokio::sync::mpsc::unbounded_channel();
//! let cancel = anvil_llm::CancellationToken::new();
//! // The agent works in its own task; we listen.
//! let run = tokio::spawn(agent.run("fix the failing test".into(), events, cancel));
//! while let Some(event) = incoming.recv().await {
//!     println!("{event:?}");
//! }
//! let outcome = run.await;
//! # }
//! ```

mod action;
mod agent;
mod check;
mod event;
mod plugins;
mod project;
mod prompt;
mod sort;

#[cfg(test)]
mod tests;

pub use action::{Action, Finish, Plan, describe, describe_call};
pub use agent::{Agent, AgentError, Approval, Events, Router, Settings};
/// Re-exported: callers fill it in `Settings` without naming anvil-context.
pub use anvil_context::MapSettings;
/// Re-exported: callers hand one to `Agent::with_sandbox`.
pub use anvil_sandbox::Sandbox;
pub use check::{Condensed, Problem, condense, problems};
pub use event::{AgentEvent, ModelNews, Outcome};
pub use plugins::{
    Always, Choice, Found, Hook, HookRequest, Moment, Origin, Plugin, PluginError, Skill, Standing,
    Store, Unused, look_in_folder, look_in_git,
};
pub use project::{project_files, project_skills};
pub use prompt::shell_name;
pub use sort::{Sorted, TaskKind, sort, sort_request};
