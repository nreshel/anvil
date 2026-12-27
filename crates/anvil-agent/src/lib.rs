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
mod diagnostics;
mod documents;
mod event;
mod extras;
mod flashcards;
pub mod helpers;
mod lookup;
mod memory;
mod plugins;
mod project;
mod prompt;
mod quick_check;
mod reminders;
mod running;
mod sort;

#[cfg(test)]
mod tests;

pub use action::{Action, Finish, Plan, arguments, describe, describe_call};
pub use agent::{Agent, AgentError, Approval, Events, Router, Settings};
/// Re-exported: the user's flashcards, for `Agent::with_flashcards`.
pub use anvil_cards::Decks;
/// Re-exported: callers fill it in `Settings` without naming anvil-context.
pub use anvil_context::MapSettings;
/// Re-exported: the user's documents, for `Agent::with_documents`.
pub use anvil_docs::{Library, Status as DocumentsStatus};
/// Re-exported: what web search is made with, for `Agent::with_web`.
pub use anvil_mcp::{Connection, Provider, ServerSpec, Web};
/// Re-exported: the user's reminders, for `Agent::with_reminders`.
pub use anvil_reminders::Reminders;
/// Re-exported: callers hand one to `Agent::with_sandbox`.
pub use anvil_sandbox::Sandbox;
pub use check::{Condensed, Problem, condense, problems};
pub use event::{AgentEvent, ModelNews, Outcome, ServerNews};
pub use extras::is_about_making_a_plugin;
pub use flashcards::is_about_flashcards;
pub use lookup::look_up;
pub use memory::Memory;
pub use plugins::{
    Always, Choice, Found, Hook, HookRequest, Moment, Origin, Plugin, PluginError, Skill, Standing,
    Store, ToolServer, Unused, Wants, for_conversation, look_in_folder, look_in_git, servers_in,
};
pub use plugins::{Lifted, lift_keys};
/// Tool servers to suggest, and the system's key store for their keys.
pub use plugins::{ToolInfo, catalog, fit, keys, registry};
pub use project::{project_files, project_skills};
pub use prompt::{HEARD, shell_name};
pub use quick_check::{QuickCheck, quick_check};
pub use running::{IDLE, RunningServers};
pub use sort::{
    Needs, Sorted, TaskKind, Weighed, needs, needs_request, needs_tools_anyway, sort, sort_request,
};
