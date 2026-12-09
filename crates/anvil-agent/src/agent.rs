//! The loop: plan, then one action per step, until done (design rule 6).
//!
//! ```text
//!   task ─► plan ─► ┌─► ask for one action ─► done? ── verify passes ─► Finished
//!                   │        │
//!                   │        ▼
//!                   │   approve? ─► run tool ─► verify after an edit
//!                   │                               │
//!                   └──── result goes back ◄────────┘
//! ```
//!
//! Every way out of the loop is a `return` with an [`Outcome`]; every way to go
//! round again is a `continue` after adding a message the model should read.

use std::collections::VecDeque;

use anvil_llm::{
    Backend, CancellationToken, ChatRequest, ChatResponse, FinishReason, LlmError, Message,
    Sampling, Strategy, StreamEvent, StructuredError, chat_json,
};
use anvil_tools::{ToolCall, ToolError, Toolbox};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::action::{Action, Finish, Plan};
use crate::event::{AgentEvent, Outcome};
use crate::history::History;
use crate::prompt;

/// What may run without asking you (`[agent] approval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Every edit and every command asks first.
    Ask,
    /// Edits and the verify command run on their own; other commands ask.
    Auto,
    /// Nothing asks.
    Full,
}

/// The agent's settings, from `[agent]`, `[context]` and the profile.
#[derive(Debug, Clone)]
pub struct Settings {
    pub max_steps: u32,
    pub max_repeats: u32,
    pub max_retries: u32,
    pub reply_max_tokens: u32,
    pub budget_tokens: usize,
    pub approval: Approval,
    pub verify_command: Option<String>,
    pub strategy: Strategy,
    pub sampling: Sampling,
}

/// Errors that end a run: the agent can't work around them.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("could not make the reply schema: {0}")]
    Schema(String),
}

/// The sending end of the event channel.
///
/// Unbounded: sending never waits. The model's tokens arrive in a plain
/// (not async) callback, which can't wait, and they are small.
pub type Events = mpsc::UnboundedSender<AgentEvent>;

pub struct Agent<B> {
    backend: B,
    toolbox: Toolbox,
    settings: Settings,
}

/// What asking the model gave.
enum Reply<T> {
    Got { value: T, json: String },
    Cancelled,
    GaveUp(String),
}

impl<B: Backend> Agent<B> {
    pub fn new(backend: B, toolbox: Toolbox, settings: Settings) -> Self {
        Self {
            backend,
            toolbox,
            settings,
        }
    }

    /// Works on `task` until it's done, stuck, out of steps or cancelled.
    ///
    /// Takes `self` (not `&self`): the caller hands the agent over, usually to
    /// `tokio::spawn`, and gets events back through `events`.
    pub async fn run(
        self,
        task: String,
        events: Events,
        cancel: CancellationToken,
    ) -> Result<Outcome, AgentError> {
        let outcome = self.work(&task, &events, &cancel).await?;
        send(&events, AgentEvent::Done(outcome.clone()));
        Ok(outcome)
    }

    async fn work(
        &self,
        task: &str,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<Outcome, AgentError> {
        let verify = self.settings.verify_command.as_deref();
        let system = prompt::system(&self.toolbox.settings().shell, verify);
        let mut history = History::new(system, self.settings.budget_tokens);
        history.push(Message::user(prompt::task(task)));

        // 1. The plan.
        let plan = match self.ask::<Plan>(&mut history, events, cancel).await? {
            Reply::Got { value, json } => {
                history.push(Message::assistant(json));
                value
            }
            Reply::Cancelled => return Ok(Outcome::Cancelled),
            Reply::GaveUp(reason) => return Ok(Outcome::Stuck { reason }),
        };
        send(events, AgentEvent::Plan(plan.steps));
        history.push(Message::user(prompt::START));

        // 2. One action per step.
        let mut step = 0;
        let mut limit = self.settings.max_steps;
        let mut last_call: Option<ToolCall> = None;
        let mut repeats = 0;
        // The last four calls, oldest first, to catch A, B, A, B. A `VecDeque`
        // is a queue: push at the back, drop from the front, both cheap.
        let mut recent: VecDeque<ToolCall> = VecDeque::with_capacity(4);
        // True after an edit, until the verify command passes.
        let mut unverified = false;

        loop {
            if cancel.is_cancelled() {
                return Ok(Outcome::Cancelled);
            }
            if step == limit {
                if !self
                    .confirm(events, |answer| AgentEvent::StepLimit {
                        steps: step,
                        answer,
                    })
                    .await
                {
                    return Ok(Outcome::StepLimit { steps: step });
                }
                limit += self.settings.max_steps;
            }
            step += 1;

            let action = match self.ask::<Action>(&mut history, events, cancel).await? {
                Reply::Got { value, json } => {
                    history.push(Message::assistant(json));
                    value
                }
                Reply::Cancelled => return Ok(Outcome::Cancelled),
                Reply::GaveUp(reason) => return Ok(Outcome::Stuck { reason }),
            };
            send(
                events,
                AgentEvent::Step {
                    number: step,
                    action: action.clone(),
                },
            );

            let call = match action {
                Action::Finish(Finish::Done { summary }) => {
                    // "Done" is the model's opinion; the verify command is the fact.
                    if unverified && let Some(command) = verify {
                        let Some((passed, output)) = self.verify(command, events, cancel).await
                        else {
                            return Ok(Outcome::Cancelled);
                        };
                        if !passed {
                            history.push(Message::user(prompt::not_done(command, &output)));
                            continue;
                        }
                    }
                    return Ok(Outcome::Finished { summary });
                }
                Action::Finish(Finish::AskUser { question }) => {
                    let (answer, reply) = oneshot::channel();
                    let asked = question.clone();
                    send(
                        events,
                        AgentEvent::Question {
                            question: asked,
                            answer,
                        },
                    );
                    // A dropped sender (the listener went away) reads as no answer.
                    let reply = reply.await.unwrap_or_default();
                    if reply.trim().is_empty() {
                        return Ok(Outcome::Unanswered { question });
                    }
                    history.push(Message::user(prompt::answer(reply.trim())));
                    // The user's answer is new information: old calls may be
                    // worth making again.
                    last_call = None;
                    recent.clear();
                    continue;
                }
                Action::Tool(call) => call,
            };

            // The same call twice in a row can't give a new result: nothing ran
            // in between. Don't run it; say so. Too many times: stuck.
            if last_call.as_ref() == Some(&call) {
                repeats += 1;
            } else {
                repeats = 1;
                last_call = Some(call.clone());
            }
            if repeats >= self.settings.max_repeats {
                return Ok(Outcome::Stuck {
                    reason: format!(
                        "the model asked for the same {} call {repeats} times in a row",
                        call.name()
                    ),
                });
            }
            if repeats > 1 {
                let text = prompt::repeated(&call);
                send(events, AgentEvent::Problem(text.clone()));
                history.push(Message::user(text));
                continue;
            }

            // Going back and forth: A, B, A, B. The fourth call can't show
            // anything the second didn't, and a model that has made the same
            // pair twice is circling, not slipping: stop, no warning first.
            recent.push_back(call.clone());
            if recent.len() > 4 {
                recent.pop_front();
            }
            if back_and_forth(&recent) {
                return Ok(Outcome::Stuck {
                    reason: format!(
                        "the model went back and forth between the same {} and {} calls",
                        recent[0].name(),
                        recent[1].name()
                    ),
                });
            }

            if self.needs_approval(&call) {
                let asked = call.clone();
                let allowed = self
                    .confirm(events, |answer| AgentEvent::ApprovalNeeded {
                        call: asked,
                        answer,
                    })
                    .await;
                if !allowed {
                    history.push(Message::user(prompt::refused(&call)));
                    continue;
                }
            }

            let result = self.toolbox.run(&call, cancel).await;
            if matches!(result, Err(ToolError::Cancelled)) {
                return Ok(Outcome::Cancelled);
            }
            // `step <= limit` always (the check at the top of the loop), so
            // this can't go below 0; `saturating_sub` says so anyway.
            let left = limit.saturating_sub(step);
            let (mut text, short) = prompt::result(step, left, &call, &result);
            let edited = result.is_ok() && matches!(call, ToolCall::Edit { .. });
            send(events, AgentEvent::ToolResult { call, result });

            if edited {
                unverified = true;
                if let Some(command) = verify {
                    let Some((passed, output)) = self.verify(command, events, cancel).await else {
                        return Ok(Outcome::Cancelled);
                    };
                    unverified = !passed;
                    text.push_str(&prompt::verified(command, passed, &output));
                }
            }
            history.push_shortenable(Message::user(text), short);
        }
    }

    /// Asks the model for a `T`, trying again (up to `max_retries` more times)
    /// when the reply is empty, cut off or malformed.
    async fn ask<T: JsonSchema + DeserializeOwned>(
        &self,
        history: &mut History,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<Reply<T>, AgentError> {
        let tries = self.settings.max_retries + 1;
        let mut nudge: Option<String> = None;
        let mut problem = String::new();
        for attempt in 1..=tries {
            let mut messages = history.messages();
            if let Some(text) = &nudge {
                messages.push(Message::user(text.clone()));
            }
            let request = ChatRequest {
                messages,
                max_tokens: Some(self.settings.reply_max_tokens),
                sampling: self.settings.sampling.clone(),
                ..ChatRequest::default()
            };
            // The tokens stream into this closure; it passes them on as events.
            let mut on_event = |event| {
                send(
                    events,
                    match event {
                        StreamEvent::Content(text) => AgentEvent::Token(text),
                        StreamEvent::Reasoning(text) => AgentEvent::Reasoning(text),
                    },
                );
            };
            let reply = chat_json::<T, B>(
                &self.backend,
                &request,
                self.settings.strategy,
                cancel,
                &mut on_event,
            )
            .await;
            problem = match reply {
                Ok(reply) => {
                    return Ok(Reply::Got {
                        value: reply.value,
                        json: reply.json,
                    });
                }
                // No server, a broken connection: trying again won't help here.
                Err(StructuredError::Llm(error)) => return Err(error.into()),
                Err(StructuredError::Schema(error)) => return Err(AgentError::Schema(error)),
                Err(StructuredError::Unfinished(response))
                    if response.finish == FinishReason::Cancelled =>
                {
                    return Ok(Reply::Cancelled);
                }
                Err(StructuredError::Unfinished(_)) => {
                    "it was cut off at the token limit; think less and answer sooner".to_string()
                }
                Err(StructuredError::NoAnswer { expected, response }) => {
                    // Seen with gpt-oss on Ollama: a call to a made-up tool
                    // ("repo_browser.read_file") instead of JSON. Use it if it fits.
                    if let Some((value, json)) = salvage::<T>(&response) {
                        tracing::debug!(%json, "used a tool call the model made up");
                        return Ok(Reply::Got { value, json });
                    }
                    format!("it had no {expected}")
                }
                Err(StructuredError::Mismatch { error, .. }) => {
                    format!("it did not match the format ({error})")
                }
            };
            if cancel.is_cancelled() {
                return Ok(Reply::Cancelled);
            }
            tracing::debug!(attempt, %problem, "unusable reply");
            send(
                events,
                AgentEvent::Problem(format!("unusable reply ({attempt} of {tries}): {problem}")),
            );
            nudge = Some(prompt::nudge(&problem));
        }
        Ok(Reply::GaveUp(format!(
            "no usable reply in {tries} tries; the last one: {problem}"
        )))
    }

    /// Runs the verify command. `None` if it was cancelled.
    async fn verify(
        &self,
        command: &str,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Option<(bool, String)> {
        let call = ToolCall::RunCommand {
            command: command.to_string(),
        };
        let (passed, output, summary) = match self.toolbox.run(&call, cancel).await {
            Ok(output) => (output.exit_code == Some(0), output.text, output.summary),
            Err(ToolError::Cancelled) => return None,
            // The shell itself is missing, say. The model can't fix that, but it
            // should know, and the user sees it in the event.
            Err(error) => (false, error.to_string(), error.to_string()),
        };
        send(
            events,
            AgentEvent::Verified {
                command: command.to_string(),
                passed,
                summary,
            },
        );
        Some((passed, output))
    }

    pub(crate) fn needs_approval(&self, call: &ToolCall) -> bool {
        // A `match` on a pair: both values at once, first matching arm wins.
        match (self.settings.approval, call) {
            (_, ToolCall::ReadFile { .. } | ToolCall::Search { .. } | ToolCall::ListDir { .. }) => {
                false
            }
            (Approval::Full, _) => false,
            (Approval::Auto, ToolCall::Edit { .. }) => false,
            (Approval::Auto, ToolCall::RunCommand { command }) => {
                Some(command.trim()) != self.settings.verify_command.as_deref().map(str::trim)
            }
            (Approval::Ask, _) => true,
        }
    }

    /// Sends an event that wants a yes or no, and waits for it.
    ///
    /// `make` builds the event around the answer channel's sending end. It's a
    /// closure because each kind of question wraps the sender differently.
    async fn confirm(
        &self,
        events: &Events,
        make: impl FnOnce(oneshot::Sender<bool>) -> AgentEvent,
    ) -> bool {
        let (answer, reply) = oneshot::channel();
        send(events, make(answer));
        // `Err` means the sender was dropped unanswered: that's a no.
        reply.await.unwrap_or(false)
    }
}

/// True when the last four calls are A, B, A, B, with A and B different
/// (A, A, A, A is the same-call rule's job, and it stops that sooner).
pub(crate) fn back_and_forth(recent: &VecDeque<ToolCall>) -> bool {
    recent.len() == 4 && recent[0] == recent[2] && recent[1] == recent[3] && recent[0] != recent[1]
}

/// Sends an event. If nobody is listening any more there's no one to tell, so
/// a failed send is ignored. (The run still ends: every question then reads as
/// "no".)
fn send(events: &Events, event: AgentEvent) {
    if events.send(event).is_err() {
        tracing::debug!("no one is listening to the agent's events");
    }
}

/// A `T` from a tool call the model made instead of the JSON reply asked for.
fn salvage<T: DeserializeOwned>(response: &ChatResponse) -> Option<(T, String)> {
    for call in &response.tool_calls {
        let Ok(Value::Object(arguments)) = serde_json::from_str::<Value>(&call.arguments) else {
            continue;
        };
        // As written first (a Plan has no tag) ...
        if let Ok(value) = serde_json::from_value::<T>(Value::Object(arguments.clone())) {
            return Some((value, call.arguments.clone()));
        }
        // ... then with the tool's name as the tag, written first like the
        // schema wants it. "repo_browser.read_file" becomes "read_file".
        let name = call.name.rsplit('.').next().unwrap_or(&call.name);
        let mut tagged = Map::new();
        tagged.insert("tool".to_string(), Value::String(name.to_string()));
        tagged.extend(arguments);
        let json = Value::Object(tagged).to_string();
        if let Ok(value) = serde_json::from_str::<T>(&json) {
            return Some((value, json));
        }
    }
    None
}
