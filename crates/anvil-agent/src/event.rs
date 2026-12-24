//! What the agent tells the outside world while it works.
//!
//! The agent runs as its own task and sends [`AgentEvent`]s down a channel.
//! The CLI prints them; the GUI (later) will draw them. Neither has to know how
//! the loop works inside: the events are the whole interface.
//!
//! Some events need an answer (may I run this? what's your reply?). They carry
//! a `oneshot::Sender`: a channel for exactly one value. The listener sends the
//! answer into it, and the agent, waiting on the other end, continues.

use std::time::Duration;

use anvil_llm::Stats;
use anvil_tools::{ToolCall, ToolError, ToolOutput};
use tokio::sync::oneshot;

use crate::action::Action;
use crate::plugins::HookRequest;

#[derive(Debug)]
pub enum AgentEvent {
    /// Project policy requires a fresh answer, even for remembered commands.
    Confirm {
        text: String,
        answer: oneshot::Sender<bool>,
    },
    /// A plugin's hook or tool server wants to run, and you haven't allowed it
    /// yet (or not as it is now). The answer also counts for the rest of the run; keep it
    /// for the next ones.
    HookApproval {
        request: HookRequest,
        answer: oneshot::Sender<bool>,
    },
    /// A plugin's hook ran, or couldn't (`problem`).
    HookRan {
        plugin: String,
        command: String,
        /// What it wrote.
        said: String,
        problem: Option<String>,
    },
    /// A plugin's tool server starts, is ready, or can't be used.
    Server(ServerNews),
    /// A plugin's skill is in the prompt, because the task asks for it.
    SkillUsed { skill: String, plugin: String },
    /// Before the run: which model it gets, and the loading and closing that
    /// takes (per-task routing). Sent by whoever starts the agent.
    Model(ModelNews),
    /// Another model is open and has to be closed first; something else may
    /// be using it. Send `true` to close it.
    CloseModels {
        /// What's open, e.g. "gpt-oss-20b (llama-server)".
        open: Vec<String>,
        /// The profile that needs the room.
        to_load: String,
        answer: oneshot::Sender<bool>,
    },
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
        /// Tokens the tools take: the action's schema, sent with every
        /// step, with the tools from outside (web search, plugins' tools).
        tool_tokens: usize,
        /// The fixed start of the prompt (system prompt, those tools, map,
        /// pinned files, earlier conversation, task), of the whole budget.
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
    /// A piece of the answer to the user, in plain words, as it streams in.
    /// The `Step` with done that follows has all of it.
    Answer(String),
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
    /// A helper the model handed a job to (`delegate`) takes a step: `step`
    /// in one line, as [`crate::describe_call`] puts it. Its report is the
    /// delegate call's `ToolResult`.
    Helper { agent: String, step: String },
    /// What a tool call did. An `Err` isn't the end: it goes back to the model.
    ToolResult {
        call: ToolCall,
        result: Result<ToolOutput, ToolError>,
    },
    /// A snapshot of the sandbox was saved after step `step` (Milestone 7):
    /// these files changed. That step can now be undone on its own.
    Saved { step: u32, files: Vec<String> },
    /// A check ran: the verify command, or a language server's diagnostics
    /// after an edit (`command` is then the server's name).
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

/// What happens to the models before a run. Profiles go by their names in
/// anvil.toml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelNews {
    /// `profile` works on this task, because `why`.
    Chosen { profile: String, why: String },
    /// Closing a model to make room.
    Closing { name: String },
    /// Loading a model; it's stopped if it isn't ready after `limit`.
    Loading { profile: String, limit: Duration },
    /// The model is loaded.
    Ready { profile: String, took: Duration },
}

impl std::fmt::Display for ModelNews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Chosen { profile, why } => write!(f, "Model: {profile} ({why})"),
            Self::Closing { name } => write!(f, "Closing {name}…"),
            Self::Loading { profile, limit } => write!(
                f,
                "Loading {profile}… (stopped if it isn't ready after {} s)",
                limit.as_secs()
            ),
            Self::Ready { profile, took } => {
                write!(f, "{profile} is ready after {:.0} s", took.as_secs_f64())
            }
        }
    }
}

/// What happens to a plugin's tool server at the start of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerNews {
    Starting {
        server: String,
    },
    /// It runs, and these are its tools, by their names for people.
    Ready {
        server: String,
        tools: Vec<String>,
    },
    /// The run goes on without it.
    Failed {
        server: String,
        why: String,
    },
}

impl std::fmt::Display for ServerNews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Starting { server } => write!(f, "Starting {server}…"),
            Self::Ready { server, tools } => {
                let s = if tools.len() == 1 { "" } else { "s" };
                write!(f, "{server} is ready: {} tool{s}", tools.len())
            }
            Self::Failed { server, why } => write!(f, "{server} can't be used: {why}."),
        }
    }
}

/// How a run ended (without an error).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
