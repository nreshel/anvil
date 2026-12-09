//! What goes into a prompt besides the conversation (Milestone 5).
//!
//! - [`RepoMap`]: an outline of the project, its packages and the definitions
//!   most likely to matter for the task, cut to fit its share of the budget
//!   (design rule 5).
//! - [`mentions`]: files the user pinned with `@path` in the task.
//! - [`TokenCounts`]: real token counts from the server, each text counted once.
//! - [`History`]: the conversation, kept inside the budget by shortening old
//!   results and then summarizing old steps (design rule 4).
//!
//! The prompt's order never changes: system prompt and repo map, pinned files,
//! then the history. The first two are built once per run, so they stay
//! byte-identical and llama-server keeps reusing its cache for them (rule 8).

mod history;
mod lang;
mod manifest;
mod map;
mod mentions;
mod rank;
mod symbols;
mod tokens;

pub use history::{Compaction, History, KEEP_STEPS, Prompt, Step, TARGET_PERCENT};
pub use lang::Lang;
pub use map::{Fitted, MapSettings, RepoMap};
pub use mentions::mentions;
pub use symbols::{Def, Extractor, FileSymbols};
pub use tokens::{MESSAGE_OVERHEAD, TokenCounts};
