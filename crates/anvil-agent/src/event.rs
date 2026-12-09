//! What the agent tells the outside world while it works.
//!
//! The agent runs as its own task and sends [`AgentEvent`]s down a channel.
//! The CLI prints them; the GUI (later) will draw them. Neither has to know how
//! the loop works inside: the events are the whole interface.
//!
//! Some events need an answer (may I run this? what's your reply?). They carry
//! a `oneshot::Sender`: a channel for exactly one value. The listener sends the
//! answer into it, and the agent, waiting on the other end, continues.

use anvil_llm::Stats;
use anvil_tools::{ToolCall, ToolError, ToolOutput};
use tokio::sync::oneshot;

use crate::action::Action;

#[derive(Debug)]
pub enum AgentEvent {
    /// Before the plan: what the prompt starts with (Milestone 5).
    Context {
        /// Tokens the repo map takes; 0 if it's off or nothing fit.
        map_tokens: usize,
        /// Definitions the map shows, of all it found.
        map_shown: usize,
        map_total: usize,
        /// Files the task pinned with `@path`.
        pinned: Vec<String>,
        /// Tokens the system prompt takes (Milestone 9: the window's budget meter).
        system_tokens: usize,
        /// The fixed start of the prompt (system prompt, map, pinned files,
        /// task), of the whole budget.
        fixed_tokens: usize,
        budget_tokens: usize,
        /// False if the server couldn't count and these are estimates.
        exact: bool,
    },
    /// The history was compacted to stay within the budget.
    Compacted {
        before: usize,
        after: usize,
        /// Old results replaced by one line each.
        shortened: usize,
        /// Old steps folded into the "Earlier steps" list.
        folded: usize,
    },
    /// A model reply arrived (usable or not): its token counts and timing
    /// (Milestone 8, for the evals and the totals at the end of a run).
    Usage(Stats),
    /// A piece of the model's private reasoning, as it streams in.
    Reasoning(String),
    /// A piece of the reply as it streams in (JSON, under a schema).
    Token(String),
    /// The model's plan.
    Plan(Vec<String>),
    /// Step `number` begins: what the model chose to do.
    Step { number: u32, action: Action },
    /// The call changes something. Send `true` to allow it, `false` to refuse.
    /// Dropping `answer` without sending counts as `false`.
    ApprovalNeeded {
        call: ToolCall,
        answer: oneshot::Sender<bool>,
    },
    /// What a tool call did. An `Err` isn't the end: it goes back to the model.
    ToolResult {
        call: ToolCall,
        result: Result<ToolOutput, ToolError>,
    },
    /// A snapshot of the sandbox was saved after step `step` (Milestone 7):
    /// these files changed. That step can now be undone on its own.
    Saved { step: u32, files: Vec<String> },
    /// The verify command ran.
    Verified {
        command: String,
        passed: bool,
        summary: String,
    },
    /// Something went wrong that the agent works around: a reply it had to ask
    /// for again, a repeated call it didn't run.
    Problem(String),
    /// The model asks you. Send your reply; an empty one ends the run.
    Question {
        question: String,
        answer: oneshot::Sender<String>,
    },
    /// `steps` steps are used up. Send `true` to allow as many again.
    StepLimit {
        steps: u32,
        answer: oneshot::Sender<bool>,
    },
    /// The verify command failed `tries` times in a row without fewer problems
    /// (Milestone 6). Send `true` to let the model keep trying.
    FixLimit {
        tries: u32,
        answer: oneshot::Sender<bool>,
    },
    /// The run is over.
    Done(Outcome),
}

/// How a run ended (without an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The model said it's done, and the verify command (if any) passed.
    Finished { summary: String },
    /// The model asked something and got no answer.
    Unanswered { question: String },
    /// The step limit was reached and you said stop.
    StepLimit { steps: u32 },
    /// The agent gave up: the same call over and over, no usable reply, or
    /// fixes that kept failing and you said stop.
    Stuck { reason: String },
    /// Ctrl+C, or the listener went away.
    Cancelled,
}
