//! Sorting a task before it starts: does it need the coding model, or will
//! the everyday one do? One short question to the model that's open now
//! (per-task routing; the switch itself is in anvil-setup).

use anvil_llm::{
    Backend, CancellationToken, ChatRequest, Message, Sampling, Strategy, StructuredError,
    chat_json,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Enough for a short reasoning and the answer. A model that needs more is
/// lost, and the caller then stays on the everyday model.
const MAX_TOKENS: u32 = 1024;
/// A pasted log says no more about the task after this many characters.
const MAX_TASK_CHARS: usize = 4000;

/// The two kinds of task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Everyday,
    Coding,
}

/// What kind of task this is.
///
/// The reason comes first: the model writes the fields in this order, so it
/// says what the task is before it decides (like `tool` before its arguments).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sorted {
    /// What the task asks for, in at most ten words.
    pub reason: String,
    pub kind: TaskKind,
}

const SYSTEM: &str = "You sort tasks for Anvil, a coding agent. You don't do the task; you \
     only say which kind it is.\n\
     \n\
     coding: source code or tests have to be written or changed, and it takes thought. \
     Fixing a bug or a failing test, implementing or changing a function, refactoring, \
     renaming across files.\n\
     everyday: everything else. Questions and explanations (also about code), summaries, \
     looking something up, running a command, git chores, editing notes or a README, and \
     tiny code edits that need no thought, such as a typo, a comment or a version number.";

/// The question itself. (`anvil probe --sort` asks it too, to measure it.)
pub fn sort_request(task: &str, sampling: Sampling) -> ChatRequest {
    let task: String = task.chars().take(MAX_TASK_CHARS).collect();
    ChatRequest {
        messages: vec![
            Message::system(SYSTEM),
            // Marked off, so a task that reads like an order isn't taken as one.
            Message::user(format!("<task>\n{task}\n</task>\n\nWhich kind is it?")),
        ],
        max_tokens: Some(MAX_TOKENS),
        sampling,
        ..ChatRequest::default()
    }
}

/// Asks the model which kind of task `task` is.
pub async fn sort<B: Backend>(
    backend: &B,
    task: &str,
    strategy: Strategy,
    sampling: Sampling,
    cancel: &CancellationToken,
) -> Result<Sorted, StructuredError> {
    let request = sort_request(task, sampling);
    let reply = chat_json::<Sorted, _>(backend, &request, strategy, cancel, &mut |_| {}).await?;
    Ok(reply.value)
}
