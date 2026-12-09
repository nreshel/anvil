//! What the agent tells the outside world while it works.
//!
//! The agent runs as its own task and sends [`AgentEvent`]s down a channel.
//! The CLI prints them; the GUI (later) will draw them. Neither has to know how
//! the loop works inside: the events are the whole interface.
//!
//! Some events need an answer (may I run this? what's your reply?). They carry
//! a `oneshot::Sender`: a channel for exactly one value. The listener sends the
//! answer into it, and the agent, waiting on the other end, continues.

use anvil_tools::{ToolCall, ToolError, ToolOutput};
use tokio::sync::oneshot;

use crate::action::Action;

#[derive(Debug)]
pub enum AgentEvent {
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
    /// The agent gave up: the same call over and over, or no usable reply.
    Stuck { reason: String },
    /// Ctrl+C, or the listener went away.
    Cancelled,
}
