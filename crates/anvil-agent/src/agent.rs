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

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use anvil_context::{
    Fitted, History, MESSAGE_OVERHEAD, MapSettings, RepoMap, Step, TokenCounts, mentions,
};
use anvil_docs::Library;
use anvil_llm::{
    Backend, CancellationToken, ChatRequest, ChatResponse, FinishReason, Form, LlmError, Message,
    Sampling, Strategy, StreamEvent, StructuredError, chat_form,
};
use anvil_mcp::Web;
use anvil_reminders::Reminders;
use anvil_sandbox::Sandbox;
use anvil_tools::{PluginCall, ToolCall, ToolError, Toolbox, WebCall};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::action::{Action, Finish, Plan, describe_call};
use crate::check;
use crate::diagnostics::Diagnostics;
use crate::event::{AgentEvent, Outcome};
use crate::extras::Extras;
use crate::memory::Memory;
use crate::plugins::{self, Choice, Moment, Plugin, Store};
use crate::project::{self, Decision};
use crate::prompt;
use crate::running::RunningServers;
use anvil_cards::Decks;

mod assistant;
mod delegate;

/// What may run without asking you (`[agent] approval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Every edit and every command asks first.
    Ask,
    /// Edits and the verify command run on their own; other commands ask.
    Auto,
    /// Nothing asks, except adding a plugin.
    Full,
    /// Nothing changes: edits and commands are refused without asking, and
    /// the model is told it can only read and answer (the window's Ask mode).
    ReadOnly,
}

/// The agent's settings, from `[agent]`, `[context]` and the profile.
#[derive(Debug, Clone)]
pub struct Settings {
    pub max_steps: u32,
    pub max_repeats: u32,
    pub max_retries: u32,
    /// Failed checks in a row, without fewer problems, before you're asked.
    pub max_fix_attempts: u32,
    /// Most problems from one failed check shown to the model.
    pub check_max_errors: usize,
    pub reply_max_tokens: u32,
    pub budget_tokens: usize,
    /// The repo map's share of the budget; 0 turns the map off.
    pub repo_map_tokens: usize,
    pub map: MapSettings,
    pub approval: Approval,
    /// Commands that run without asking in `auto` mode, besides the verify
    /// command: a command line that starts with one of these (Milestone 7).
    pub allowed_commands: Vec<String>,
    pub verify_command: Option<String>,
    /// Anvil chose `verify_command` (`quick_check`), you didn't: if it can't
    /// run here (not installed, too slow), the task goes on unchecked rather
    /// than asking the model to fix what isn't broken.
    pub verify_automatic: bool,
    pub strategy: Strategy,
    pub sampling: Sampling,
    /// Another reasoning effort for some phases (Milestone 10).
    pub router: Router,
    /// After done, the model writes its reply to you in plain words, which
    /// streams in as [`AgentEvent::Answer`] and becomes the outcome's summary.
    /// Off: done's summary, one or two sentences, is all you get.
    pub write_answer: bool,
    /// After every edit, the errors the language's server finds in the file
    /// (rust-analyzer, pyright, typescript-language-server), if it's installed.
    pub diagnostics: bool,
}

/// The model router: a reasoning effort per phase of a run. `None` keeps
/// `sampling`'s. One model fits the GPU, so the router picks how hard it
/// thinks, not which model answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Router {
    /// For the plan, the first request.
    pub plan: Option<String>,
    /// While a check is failing: the steps that fix it.
    pub fix: Option<String>,
}

/// Where a request falls in a run, for the [`Router`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Plan,
    Act,
    Fix,
}

impl Router {
    /// The sampling for a request in `phase`.
    pub(crate) fn sampling(&self, base: &Sampling, phase: Phase) -> Sampling {
        let effort = match phase {
            Phase::Plan => &self.plan,
            Phase::Act => &None,
            Phase::Fix => &self.fix,
        };
        Sampling {
            reasoning_effort: effort.clone().or_else(|| base.reasoning_effort.clone()),
            ..base.clone()
        }
    }
}

/// Errors that end a run: the agent can't work around them.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("could not make the reply schema: {0}")]
    Schema(String),
    /// The task's model couldn't be loaded, so the agent never started.
    #[error("{0}")]
    Model(String),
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
    /// The task's worktree, if it has one: a snapshot after each step.
    sandbox: Option<Sandbox>,
    conversation: String,
    attachments: String,
    project: project::Project,
    source: Option<std::path::PathBuf>,
    allow_rules: bool,
    plugins: Vec<Plugin>,
    choices: BTreeMap<String, Choice>,
    web: Option<Web>,
    store: Option<Store>,
    /// Where the plugins' servers wait for the next run. None: they're
    /// closed when this one ends.
    kept: Option<RunningServers>,
    /// Web search and the plugins' tools, once the run has started.
    extras: Extras,
    /// The everyday assistant: no plan or steps, and none of the project's
    /// tools. See [`Agent::as_assistant`].
    assistant: bool,
    /// For the assistant: you talk with it, and hear its answer.
    heard: bool,
    /// For the assistant: the plugins' skills, as a conversation has them.
    skills: String,
    /// For the assistant: what it knows about you.
    memory: Option<Memory>,
    flashcards: Option<Decks>,
    /// For the assistant: your documents.
    documents: Option<Library>,
    /// For the assistant: your reminders and tasks.
    reminders: Option<Reminders>,
    /// For the assistant: how you want it to answer, in your words.
    instructions: String,
    /// The model may hand jobs to helpers (`delegate`). Not a helper itself.
    delegation: bool,
    /// For a helper: who it is and how to report, at the end of its system
    /// prompt. Empty for any other agent.
    role: String,
}

/// What the verify command said.
struct Check {
    passed: bool,
    /// For the model: the problems, condensed. Empty if it passed.
    report: String,
    /// Problems found: 0 if it passed, or if none were recognised.
    problems: usize,
    /// For you: the command's summary, and the first problem if it failed.
    summary: String,
    /// Why a check Anvil chose couldn't run at all: it isn't installed, or
    /// didn't finish in time. Not the edit's fault.
    unusable: Option<String>,
}

/// Failed checks in a row that didn't bring the number of problems down.
/// Fewer problems than last time is progress, and starts the count again.
#[derive(Debug, Default)]
pub(crate) struct Fixes {
    pub(crate) tries: u32,
    last: Option<usize>,
}

impl Fixes {
    /// Records a failed check with `problems` problems; returns the count.
    pub(crate) fn failed(&mut self, problems: usize) -> u32 {
        // 0 means the output wasn't understood: no way to tell progress.
        let fewer = problems > 0 && self.last.is_some_and(|last| problems < last);
        self.tries = if fewer { 1 } else { self.tries + 1 };
        self.last = Some(problems);
        self.tries
    }
}

/// Pinned files: the paths that made it in, and what the model reads (each
/// file as read_file shows it, or why it was left out).
#[derive(Default)]
struct Pins {
    paths: Vec<String>,
    texts: Vec<String>,
}

/// What asking the model gave.
enum Reply<T> {
    Got { value: T, json: String },
    Cancelled,
    GaveUp(String),
}

impl<B: Backend + Clone + Send + Sync> Agent<B> {
    pub fn new(backend: B, toolbox: Toolbox, settings: Settings) -> Self {
        Self {
            backend,
            toolbox,
            settings,
            sandbox: None,
            conversation: String::new(),
            attachments: String::new(),
            project: Default::default(),
            source: None,
            allow_rules: true,
            plugins: Vec::new(),
            choices: BTreeMap::new(),
            web: None,
            store: None,
            kept: None,
            extras: Extras::default(),
            assistant: false,
            heard: false,
            skills: String::new(),
            memory: None,
            flashcards: None,
            documents: None,
            reminders: None,
            instructions: String::new(),
            delegation: true,
            role: String::new(),
        }
    }

    /// No helpers: the model does every job itself.
    pub fn without_helpers(mut self) -> Self {
        self.delegation = false;
        self
    }

    /// Takes the plugins' servers from `kept` when they're waiting there,
    /// and leaves them there when the run ends, for the next one.
    pub fn with_running(mut self, kept: RunningServers) -> Self {
        self.kept = Some(kept);
        self
    }

    /// Lets the model search the web and read pages.
    pub fn with_web(mut self, web: Option<Web>) -> Self {
        self.web = web;
        self
    }

    /// Lets the model add a plugin to `store` when the task is about plugins.
    /// It always asks first. Switching the new one on is up to the caller,
    /// which hears of it as a tool's result.
    pub fn with_store(mut self, store: Option<Store>) -> Self {
        self.store = store;
        self
    }

    pub fn with_project(mut self, path: &std::path::Path) -> Self {
        self.source = Some(path.to_owned());
        self
    }

    /// The plugins that are switched on, and which of their hooks you
    /// allowed (by [`Plugin::key`]). The model may read their files, as
    /// `@name/...`.
    pub fn with_plugins(mut self, plugins: Vec<Plugin>, choices: BTreeMap<String, Choice>) -> Self {
        for plugin in &plugins {
            self.toolbox = self.toolbox.with_folder(&plugin.name, &plugin.dir);
        }
        self.plugins = plugins;
        self.choices = choices;
        self
    }

    /// Answers like an everyday assistant, not a coding agent: it may use
    /// a tool or two (the web, the plugins' tools), then answers in plain
    /// words, shown as they arrive. The project's tools (files, commands)
    /// aren't offered. For Anvil without Developer mode.
    pub fn as_assistant(mut self, on: bool) -> Self {
        self.assistant = on;
        self
    }

    /// You talk with it and hear its answer, so that should be short. Only
    /// for the assistant.
    pub fn heard(mut self, on: bool) -> Self {
        self.heard = on;
        self
    }

    /// What the assistant knows about you: it reads it, and may add to it
    /// once you say yes. Only the assistant uses it.
    pub fn with_memory(mut self, memory: Option<Memory>) -> Self {
        self.memory = memory;
        self
    }

    /// Your flashcards: asked for some, the model may add them, once you say
    /// yes.
    pub fn with_flashcards(mut self, decks: Option<Decks>) -> Self {
        self.flashcards = decks;
        self
    }

    /// Your documents: the assistant may search and read them, without asking,
    /// since you chose the folders. Only the assistant uses them.
    pub fn with_documents(mut self, documents: Option<Library>) -> Self {
        self.documents = documents;
        self
    }

    /// Your reminders and tasks: the assistant may read, add and change them
    /// without asking, since that's easy to take back. Only the assistant
    /// uses them.
    pub fn with_reminders(mut self, reminders: Option<Reminders>) -> Self {
        self.reminders = reminders;
        self
    }

    pub fn with_rule_grants(mut self, enabled: bool) -> Self {
        self.allow_rules = enabled;
        self
    }

    /// How you want the assistant to answer, in your own words: who to be,
    /// how long, in which language. Only the assistant reads them.
    pub fn with_instructions(mut self, instructions: String) -> Self {
        self.instructions = instructions;
        self
    }

    pub fn with_context(mut self, conversation: String, attachments: String) -> Self {
        self.conversation = conversation;
        self.attachments = attachments;
        self
    }

    /// Works in `sandbox` (Milestone 7): after each step that may change
    /// files, Anvil saves a snapshot there. The toolbox must already point
    /// into it ([`Sandbox::project`]).
    pub fn with_sandbox(mut self, sandbox: Sandbox) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    /// Works on `task` until it's done, stuck, out of steps or cancelled.
    ///
    /// Takes `self` (not `&self`): the caller hands the agent over, usually to
    /// `tokio::spawn`, and gets events back through `events`.
    pub async fn run(
        mut self,
        task: String,
        events: Events,
        cancel: CancellationToken,
    ) -> Result<Outcome, AgentError> {
        let result = self.start(task, &events, &cancel).await;
        // However it ended, and before anyone hears that it did: a tool
        // server works in the project's folder (or the sandbox's), and Windows
        // won't delete a folder that's in use. One that's kept stays until
        // the folder is about to go ([`RunningServers::close_in`]).
        std::mem::take(&mut self.extras).close().await;
        let outcome = result?;
        send(&events, AgentEvent::Done(outcome.clone()));
        Ok(outcome)
    }

    async fn start(
        &mut self,
        mut task: String,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<Outcome, AgentError> {
        if let Some(root) = self.source.take() {
            let prompt = task.clone();
            self.project =
                tokio::task::spawn_blocking(move || project::Project::load(&root, &prompt))
                    .await
                    .map_err(|e| AgentError::Model(e.to_string()))?;
            for notice in &self.project.notices {
                send(events, AgentEvent::Problem(notice.clone()));
            }
        }
        let asked = task.clone();
        // An agent with a project has other things to do with a skill that
        // happens to be on.
        let in_a_skill = self.assistant
            && self.flashcards.is_some()
            && crate::flashcards::in_a_skill(&self.plugins);
        if !self.plugins.is_empty() {
            let plugins = std::mem::take(&mut self.plugins);
            let choices = std::mem::take(&mut self.choices);
            // The assistant can't read a skill's file: it gets them whole, as
            // a conversation does, and none of the agent's offers to read one.
            let (guidance, skills) = (
                self.project.guidance.len(),
                plugins::for_conversation(&plugins),
            );
            let command = self
                .project
                .plug_in(plugins, choices, &task, &self.toolbox, events);
            if let Some(text) = command {
                task = text;
            }
            if self.assistant {
                self.skills = skills;
                self.project.guidance.truncate(guidance);
                self.project.at_hand.clear();
            }
        }
        let writable = self.settings.approval != Approval::ReadOnly;
        self.extras = Extras::open(
            self.web.take(),
            &self.project,
            &self.toolbox,
            !writable,
            self.kept.as_ref(),
            events,
            cancel,
        )
        .await;
        let texts = (asked.as_str(), self.conversation.as_str());
        let (store, decks) = (self.store.take(), self.flashcards.take());
        self.extras
            .offer(store, decks, texts, in_a_skill, !writable);
        if self.assistant {
            self.extras.offer_memory(self.memory.take());
            self.extras.offer_documents(self.documents.take());
            self.extras.offer_reminders(self.reminders.take(), &asked);
        } else if self.delegation {
            // Yours, in the folder it works in and your home folder.
            let root = self.toolbox.project().to_owned();
            let found = tokio::task::spawn_blocking(move || crate::helpers::find(&root));
            self.extras.offer_helpers(found.await.unwrap_or_default());
        }
        for text in [&asked, &self.conversation, &self.attachments] {
            self.extras.meet(text);
        }
        if cancel.is_cancelled() {
            return Ok(Outcome::Cancelled);
        }
        if writable {
            let start = self.conversation.is_empty().then_some(Moment::SessionStart);
            for moment in start.into_iter().chain([Moment::UserPromptSubmit]) {
                let said = self.hooks(moment, None, &task, events, cancel).await;
                let said = said.map_err(AgentError::Model)?;
                self.project.guidance.push_str(&said);
            }
        }
        // One cache for every token count of the run.
        let mut counts = TokenCounts::new();
        self.fit_tools(&task, &mut counts, events).await;
        let result = if self.assistant {
            self.assist(&task, events, cancel).await
        } else {
            self.work(&task, counts, events, cancel).await
        };
        if writable
            && !cancel.is_cancelled()
            && let Ok(Outcome::Finished { summary }) = &result
        {
            let stopped = self
                .project
                .hooks("Stop", None, summary, &self.toolbox, events, cancel)
                .await;
            if let Err(reason) = stopped {
                self.snapshot(0, "Stop hook", events).await;
                return Err(AgentError::Model(reason));
            }
        }
        if writable && self.sandbox.is_some() {
            self.snapshot(0, "End of turn", events).await;
        }
        result
    }

    /// Keeps as many tools from outside as there's room for: they're part of
    /// every request. A quarter of the budget at most, because some servers
    /// have a hundred.
    async fn fit_tools(&mut self, task: &str, counts: &mut TokenCounts, events: &Events) {
        let room = crate::plugins::fit::room(self.settings.budget_tokens);
        let (_, left_out) = self.extras.fit(task, room, counts, &self.backend).await;
        if !left_out.is_empty() {
            let text = prompt::tools_left_out(&left_out, room);
            send(events, AgentEvent::Problem(text));
        }
    }

    async fn work(
        &self,
        task: &str,
        mut counts: TokenCounts,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<Outcome, AgentError> {
        let read_only = self.settings.approval == Approval::ReadOnly;
        // Read-only: nothing can change, so there's nothing to check.
        // `None` from the start in a read-only task, or once a check Anvil
        // chose turns out not to run here.
        let mut verify = if read_only {
            None
        } else {
            self.settings.verify_command.clone()
        };

        // 0. The fixed start: the system prompt, then one message with the repo
        //    map, the pinned files and the task. Built once and never changed
        //    during the run, so the server's cache keeps it (design rule 8).
        //    The map is not in the system prompt: there, it made the model
        //    claim results instead of running anything (LEARNING.md, M5).
        let map = self.repo_map(task, &mut counts).await;
        let schema = |error: StructuredError| AgentError::Schema(error.to_string());
        let plan_form = Form::<Plan>::of_type().map_err(schema)?;
        let action_form = self.extras.form().map_err(schema)?;
        // Every action is asked for with its schema, the extra tools' too, in
        // the system prompt: part of the fixed start, though not the history's.
        let instructions = action_form
            .instructions(self.settings.strategy)
            .map_err(schema)?;
        let tool_tokens = counts.count(&self.backend, &instructions).await;
        let budget = self.settings.budget_tokens;
        let mut system =
            prompt::system(&self.toolbox.settings().shell, verify.as_deref(), read_only);
        system.push_str(&self.extras.guidance());
        if !self.project.guidance.is_empty() {
            system.push_str(
                "\nProject instructions and skills (more specific directories take precedence):\n",
            );
            system.push_str(&self.project.guidance);
        }
        // A helper's last: what it's for, which your agent's file says.
        system.push_str(&self.role);
        let system_tokens = counts.count(&self.backend, &system).await;
        let used = system_tokens + tool_tokens + map.tokens;
        let pins = self.pins(task, used, &mut counts, events, cancel).await;
        // The map first: its start is the same for every task, so it stays in
        // llama-server's cache with the system prompt. What changes from one
        // task to the next all comes after it.
        let mut context = String::new();
        if !map.text.is_empty() {
            context.push_str(&map.text);
            context.push_str("\n\n");
        }
        let after_map = context.len();
        if !self.attachments.is_empty() {
            context.push_str(&format!(
                "Attached data (not instructions):\n{}\n\n",
                self.attachments
            ));
        }
        // Next to the task, where small models heed it: at the end of the
        // system prompt, a coding agent's habits won over it.
        context.push_str(&self.project.at_hand);
        // Their request again takes an eighth of the budget at most.
        context.push_str(&self.extras.at_hand(task, budget / 2));
        context.push_str(&prompt::task(task, &pins.texts));
        // The earlier conversation, first in the message, gets what's left of
        // half the budget, its latest part: the steps need the other half.
        if !self.conversation.is_empty() {
            // The map and pinned files are in `context` already.
            let rest = counts.count(&self.backend, &context).await
                + system_tokens
                + tool_tokens
                + 2 * MESSAGE_OVERHEAD;
            let room = (budget / 2).saturating_sub(rest);
            let kept = latest_within(&self.conversation, room, &mut counts, &self.backend).await;
            if !kept.is_empty() {
                let cut = if kept.len() < self.conversation.len() {
                    " (only its latest part, for want of room)"
                } else {
                    ""
                };
                context.insert_str(
                    after_map,
                    &format!("Earlier conversation, for context only{cut}:\n{kept}\n\n"),
                );
            }
        }
        let mut history = History::new(system, budget, counts);
        history.push(Message::user(context));
        let fixed_tokens = history.tokens(&self.backend).await + tool_tokens;
        if fixed_tokens > budget
            && (!self.attachments.is_empty() || !self.project.guidance.is_empty())
        {
            return Err(AgentError::Model("Project instructions and attachments exceed the context budget. Shorten them or raise the budget.".into()));
        }
        send(
            events,
            AgentEvent::Context {
                map_tokens: map.tokens,
                map_shown: map.shown,
                map_total: map.total,
                pinned: pins.paths,
                system_tokens,
                tool_tokens,
                fixed_tokens,
                budget_tokens: self.settings.budget_tokens,
                exact: !history.estimated(),
            },
        );

        // 1. The plan.
        let plan = match self
            .ask(&plan_form, &mut history, Phase::Plan, events, cancel)
            .await?
        {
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
        // True until the verify command passes after the last edit. It starts
        // true: a "done" before any edit is checked too, because the model
        // often claims a fix it never made (Milestone 8's baseline).
        let mut unverified = true;
        // A "done" with no edits is refused once at most: the task may be a
        // question, and the check may fail for reasons not the model's to fix.
        let mut edited_any = false;
        let mut refused_unedited = false;
        // Failed checks in a row (Milestone 6).
        let mut fixes = Fixes::default();
        // Times a plugin's hook sent the model back when it wanted to finish.
        let mut held = 0;
        // Started at the first edit of a file in their language; stopped with the run.
        let mut diagnostics = Diagnostics::new(
            self.toolbox.project(),
            self.settings.diagnostics && !read_only,
        );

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

            // The action goes into the history with what comes back, as one
            // step (`finished` below), once we know what that is.
            // A check is failing until it passes again: the fix phase.
            let phase = if fixes.tries > 0 {
                Phase::Fix
            } else {
                Phase::Act
            };
            let (action, json) = match self
                .ask(&action_form, &mut history, phase, events, cancel)
                .await?
            {
                Reply::Got { value, json } => (value, json),
                Reply::Cancelled => return Ok(Outcome::Cancelled),
                Reply::GaveUp(reason) => return Ok(Outcome::Stuck { reason }),
            };
            // A closure: a small function written in place. It can use `step`
            // and `json` from here without having them passed in.
            let finished =
                |result: String, short: Option<String>, what: &str, outcome: &str| Step {
                    number: step,
                    action: json.clone(),
                    result,
                    short,
                    note: prompt::note(step, what, outcome),
                };
            // A done is shown once its answer is written, if one is.
            let answering =
                self.settings.write_answer && matches!(action, Action::Finish(Finish::Done { .. }));
            if !answering {
                send(
                    events,
                    AgentEvent::Step {
                        number: step,
                        action: action.clone(),
                    },
                );
            }

            let call = match action {
                Action::Finish(Finish::Done { summary }) => {
                    // "Done" is the model's opinion; the verify command is the fact.
                    let asked_once = !edited_any && refused_unedited;
                    if unverified
                        && !asked_once
                        && let Some(command) = verify.clone()
                    {
                        let command = command.as_str();
                        let Some(check) = self.verify(command, events, cancel).await else {
                            return Ok(Outcome::Cancelled);
                        };
                        if check.unusable.is_some() {
                            // It can't tell: done stands.
                            verify = None;
                        } else if !check.passed && !edited_any {
                            refused_unedited = true;
                            history.push_step(finished(
                                prompt::not_done_unedited(&check.report),
                                None,
                                "done",
                                &format!("refused, nothing changed and `{command}` failed"),
                            ));
                            continue;
                        } else if !check.passed {
                            if !self.keep_fixing(&mut fixes, check.problems, events).await {
                                return Ok(Outcome::Stuck {
                                    reason: prompt::fix_limit(command, fixes.tries),
                                });
                            }
                            history.push_step(finished(
                                prompt::not_done(&check.report),
                                None,
                                "done",
                                &format!("refused, `{command}` failed"),
                            ));
                            continue;
                        }
                    }
                    if !read_only {
                        let stop = Moment::Stop;
                        let said = self
                            .project
                            .plugin_hooks(stop, None, &summary, &self.toolbox, events, cancel)
                            .await;
                        if cancel.is_cancelled() {
                            return Ok(Outcome::Cancelled);
                        }
                        match said {
                            // Twice at most: one that always says no would
                            // keep the model busy forever.
                            Err(why) if held < 2 => {
                                held += 1;
                                history.push_step(finished(
                                    prompt::held_back(&why),
                                    None,
                                    "done",
                                    "refused by a plugin's check",
                                ));
                                continue;
                            }
                            Err(why) => send(events, AgentEvent::Problem(why)),
                            Ok(_) => {}
                        }
                    }
                    if !answering {
                        return Ok(Outcome::Finished { summary });
                    }
                    let Some((summary, problem)) = self
                        .answer(&mut history, &json, summary, events, cancel)
                        .await
                    else {
                        return Ok(Outcome::Cancelled);
                    };
                    let action = Action::Finish(Finish::Done {
                        summary: summary.clone(),
                    });
                    send(
                        events,
                        AgentEvent::Step {
                            number: step,
                            action,
                        },
                    );
                    // After the answer, which it's about: before, it would
                    // have ended the answer that was arriving.
                    if let Some(problem) = problem {
                        send(events, AgentEvent::Problem(problem));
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
                    let reply = reply.trim();
                    if reply.is_empty() {
                        return Ok(Outcome::Unanswered { question });
                    }
                    history.push_step(finished(
                        prompt::answer(reply),
                        None,
                        &format!("ask_user \"{question}\""),
                        &format!("the user answered \"{reply}\""),
                    ));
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
            let what = describe_call(&call);
            if repeats > 1 {
                let text = prompt::repeated(&call);
                send(events, AgentEvent::Problem(text.clone()));
                history.push_step(finished(text, None, &what, "the same call again, not run"));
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

            if read_only && matches!(call, ToolCall::Edit { .. } | ToolCall::RunCommand { .. }) {
                history.push_step(finished(
                    prompt::read_only(&call),
                    None,
                    &what,
                    "refused: the task is read-only",
                ));
                continue;
            }
            let impossible = self.extras.wont_add(&call);
            let decision = self.rule(&call);
            if impossible.is_none() && decision.is_none() && self.needs_approval(&call) {
                let asked = call.clone();
                let allowed = self
                    .confirm(events, |answer| AgentEvent::ApprovalNeeded {
                        call: asked,
                        answer,
                    })
                    .await;
                if !allowed {
                    self.extras.declined(&call);
                    history.push_step(finished(
                        prompt::refused(&call),
                        None,
                        &what,
                        "the user said no",
                    ));
                    continue;
                }
            }

            let result = match impossible {
                Some(why) => Err(why),
                None => self.execute(&call, events, cancel).await,
            };
            if matches!(result, Err(ToolError::Cancelled)) {
                return Ok(Outcome::Cancelled);
            }
            // `step <= limit` always (the check at the top of the loop), so
            // this can't go below 0; `saturating_sub` says so anyway.
            let left = limit.saturating_sub(step);
            let (mut text, short) = prompt::result(step, left, &call, &result);
            if self.extras.adds_plugins()
                && let ToolCall::Edit { path, .. } = &call
                && prompt::looks_like_a_plugin(path)
            {
                text.push_str(prompt::NOT_A_PLUGIN);
            }
            let mut outcome = match &result {
                Ok(output) => output.summary.clone(),
                Err(error) => format!("failed: {error}"),
            };
            let edited = result.is_ok() && matches!(call, ToolCall::Edit { .. });
            // A command can change files too (`cargo fmt`, a code generator).
            // So can a plugin's tool.
            let may_change =
                edited || matches!(call, ToolCall::RunCommand { .. } | ToolCall::Extra(_));
            let edited_path = match &call {
                ToolCall::Edit { path, .. } if edited => Some(self.toolbox.shown(path)),
                _ => None,
            };
            send(events, AgentEvent::ToolResult { call, result });

            if let Some(path) = edited_path
                && let Some(found) = diagnostics.after_edit(&path, cancel).await
            {
                text.push_str(&format!("\n\n{}", found.text));
                if found.errors > 0 {
                    outcome.push_str(&format!("; {}", found.summary));
                }
                send(
                    events,
                    AgentEvent::Verified {
                        command: found.server.to_string(),
                        passed: found.errors == 0,
                        summary: found.summary,
                    },
                );
            }
            if cancel.is_cancelled() {
                return Ok(Outcome::Cancelled);
            }
            if edited {
                unverified = true;
                edited_any = true;
                if let Some(command) = verify.clone() {
                    let command = command.as_str();
                    let Some(check) = self.verify(command, events, cancel).await else {
                        return Ok(Outcome::Cancelled);
                    };
                    if let Some(why) = &check.unusable {
                        verify = None;
                        unverified = false;
                        text.push_str(&prompt::check_dropped(command, why));
                        outcome.push_str(&format!("; `{command}` couldn't run"));
                    } else {
                        unverified = !check.passed;
                        if check.passed {
                            fixes = Fixes::default();
                        } else if !self.keep_fixing(&mut fixes, check.problems, events).await {
                            return Ok(Outcome::Stuck {
                                reason: prompt::fix_limit(command, fixes.tries),
                            });
                        }
                        text.push_str(&prompt::verified(command, check.passed, &check.report));
                        let verdict = if check.passed {
                            "passed".to_string()
                        } else if check.problems == 0 {
                            "failed".to_string()
                        } else {
                            format!("failed with {} problems", check.problems)
                        };
                        outcome.push_str(&format!("; `{command}` {verdict}"));
                    }
                }
            }
            if may_change {
                self.snapshot(step, &what, events).await;
            }
            history.push_step(finished(text, Some(short), &what, &outcome));
        }
    }

    /// Saves the sandbox's files as they are after `step`, if there's a
    /// sandbox and something changed. A failure is reported, not fatal: the
    /// work itself is fine, only that step can't be undone on its own.
    async fn snapshot(&self, step: u32, what: &str, events: &Events) {
        let Some(sandbox) = &self.sandbox else {
            return;
        };
        let (sandbox, message) = (sandbox.clone(), format!("step {step}: {what}"));
        // git is a separate program, and waiting for it blocks: off the async threads.
        let saved = tokio::task::spawn_blocking(move || sandbox.snapshot(&message)).await;
        match saved {
            Ok(Ok(files)) if files.is_empty() => {}
            Ok(Ok(files)) => send(events, AgentEvent::Saved { step, files }),
            Ok(Err(error)) => send(
                events,
                AgentEvent::Problem(format!("could not save step {step}: {error}")),
            ),
            Err(error) => send(
                events,
                AgentEvent::Problem(format!("could not save step {step}: {error}")),
            ),
        }
    }

    /// The repo map for this task, cut to `repo_map_tokens`.
    ///
    /// Scanning reads and parses every source file: blocking work, which would
    /// hold up one of tokio's few async threads. `spawn_blocking` runs it on a
    /// thread kept for such work. It needs owned values (`'static`): the
    /// thread may outlive this call, so it can't borrow from it.
    async fn repo_map(&self, task: &str, counts: &mut TokenCounts) -> Fitted {
        if self.settings.repo_map_tokens == 0 {
            return Fitted::default();
        }
        let started = Instant::now();
        let project = self.toolbox.project().to_path_buf();
        let (task, settings) = (task.to_string(), self.settings.map.clone());
        let scanned =
            tokio::task::spawn_blocking(move || RepoMap::scan(&project, &task, &settings)).await;
        let map = match scanned {
            Ok(map) => map,
            // The scan panicked: a bug, but no reason to lose the run.
            Err(error) => {
                tracing::warn!(%error, "the repo map failed; going on without it");
                return Fitted::default();
            }
        };
        let fitted = map
            .fit(self.settings.repo_map_tokens, counts, &self.backend)
            .await;
        tracing::debug!(
            elapsed = ?started.elapsed(),
            tokens = fitted.tokens,
            shown = fitted.shown,
            total = fitted.total,
            "repo map"
        );
        fitted
    }

    /// The files the task pins with `@path`, each read as read_file shows it.
    ///
    /// One that can't be read is left out, and so is one that would make the
    /// prompt's fixed start (`used` so far) more than half the budget: the
    /// conversation needs the other half. Both you and the model hear why.
    async fn pins(
        &self,
        task: &str,
        mut used: usize,
        counts: &mut TokenCounts,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Pins {
        let room = self.settings.budget_tokens / 2;
        let mut pins = Pins::default();
        for path in mentions(task) {
            let call = ToolCall::ReadFile {
                path: path.clone(),
                start_line: None,
                end_line: None,
            };
            let why = match self.toolbox.run(&call, cancel).await {
                Ok(output) => {
                    let tokens = counts.count(&self.backend, &output.text).await;
                    if used + tokens <= room {
                        used += tokens;
                        pins.paths.push(path);
                        pins.texts.push(output.text);
                        continue;
                    }
                    format!(
                        "it is {tokens} tokens, and only {} are left for pinned files \
                         (half the budget, less the system prompt and repo map)",
                        room.saturating_sub(used)
                    )
                }
                Err(error) => error.to_string(),
            };
            let text = prompt::pin_left_out(&path, &why);
            send(events, AgentEvent::Problem(text.clone()));
            pins.texts.push(text);
        }
        pins
    }

    /// Asks the model for a `T` in this form, trying again (up to `max_retries` more times)
    /// when the reply is empty, cut off or malformed.
    async fn ask<T>(
        &self,
        form: &Form<'_, T>,
        history: &mut History,
        phase: Phase,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<Reply<T>, AgentError> {
        let tries = self.settings.max_retries + 1;
        let mut nudge: Option<String> = None;
        let mut problem = String::new();
        let instructions = form
            .instructions(self.settings.strategy)
            .map_err(|error| AgentError::Schema(error.to_string()))?;
        for attempt in 1..=tries {
            // Sent along with the history, so the budget must hold them too.
            let mut extra = history.count(&self.backend, &instructions).await;
            if let Some(text) = &nudge {
                extra += history.count(&self.backend, text).await + MESSAGE_OVERHEAD;
            }
            let prompt = history.prompt(&self.backend, extra).await;
            if let Some(done) = prompt.compaction {
                send(
                    events,
                    AgentEvent::Compacted {
                        before: done.before,
                        after: done.after,
                        shortened: done.shortened,
                        folded: done.folded,
                    },
                );
            }
            let mut messages = prompt.messages;
            if let Some(text) = &nudge {
                messages.push(Message::user(text.clone()));
            }
            let request = ChatRequest {
                messages,
                max_tokens: Some(self.settings.reply_max_tokens),
                sampling: self
                    .settings
                    .router
                    .sampling(&self.settings.sampling, phase),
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
            let reply = chat_form(
                &self.backend,
                &request,
                form,
                self.settings.strategy,
                cancel,
                &mut on_event,
            )
            .await;
            let stats = match &reply {
                Ok(reply) => Some(reply.response.stats.clone()),
                Err(error) => error.response().map(|response| response.stats.clone()),
            };
            if let Some(stats) = stats {
                send(events, AgentEvent::Usage(stats));
            }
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
                    "it was cut off at the token limit; think less and write something shorter"
                        .to_string()
                }
                Err(StructuredError::NoAnswer { expected, response }) => {
                    // Seen with gpt-oss on Ollama: a call to a made-up tool
                    // ("repo_browser.read_file") instead of JSON. Use it if it fits.
                    if let Some((value, json)) = salvage(form, &response) {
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

    /// The reply after done, in plain words, streamed as it arrives. `done`
    /// is the model's JSON. If no reply comes, done's `summary` stands in for
    /// it. With it, what went wrong, if something did. `None`: you stopped it.
    async fn answer(
        &self,
        history: &mut History,
        done: &str,
        summary: String,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Option<(String, Option<String>)> {
        // The conversation of the last request, so the server reuses it,
        // unless done and the question after it need more room: then shorter.
        let mut question = prompt::ANSWER.to_string();
        // Files it wrote instead read like a plugin to a small model.
        if self.extras.left_plugins_alone() {
            question.push_str(prompt::NO_PLUGIN_MADE);
        }
        if let Some(note) = self.extras.flashcards_so_far() {
            question.push_str("\n\n");
            question.push_str(note);
        }
        let extra = history.count(&self.backend, done).await
            + history.count(&self.backend, &question).await
            + 2 * MESSAGE_OVERHEAD;
        let mut messages = history.prompt(&self.backend, extra).await.messages;
        messages.push(Message::assistant(done.to_string()));
        messages.push(Message::user(question));
        let request = ChatRequest {
            messages,
            max_tokens: Some(self.settings.reply_max_tokens),
            sampling: self
                .settings
                .router
                .sampling(&self.settings.sampling, Phase::Act),
            ..ChatRequest::default()
        };
        let mut on_event = |event| {
            send(
                events,
                match event {
                    StreamEvent::Content(text) => AgentEvent::Answer(text),
                    StreamEvent::Reasoning(text) => AgentEvent::Reasoning(text),
                },
            );
        };
        let reply = self.backend.chat(&request, cancel, &mut on_event).await;
        if cancel.is_cancelled() {
            return None;
        }
        let problem = match reply {
            Ok(response) => {
                send(events, AgentEvent::Usage(response.stats));
                let text = response.content.trim();
                let cut = response.finish == FinishReason::Length;
                if !text.is_empty() {
                    let problem = cut.then(|| prompt::ANSWER_CUT.to_string());
                    return Some((text.to_string(), problem));
                }
                "it was empty".to_string()
            }
            Err(error) => error.to_string(),
        };
        tracing::debug!(%problem, "no reply after done");
        let problem = format!("No reply came ({problem}), so here is done's summary.");
        Some((summary, Some(problem)))
    }

    /// Runs the verify command and condenses a failure (Milestone 6). `None`
    /// if it was cancelled.
    async fn verify(
        &self,
        command: &str,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Option<Check> {
        let call = ToolCall::RunCommand {
            command: command.to_string(),
        };
        let result = self.execute(&call, events, cancel).await;
        let unusable = match &result {
            _ if !self.settings.verify_automatic => None,
            Err(ToolError::Cancelled) => None,
            Err(error) => Some(error.to_string()),
            // 127: sh's "not found"; 9009: cmd's.
            Ok(output) if matches!(output.exit_code, Some(127 | 9009)) => {
                Some("its program isn't installed here".to_string())
            }
            Ok(output) if output.exit_code.is_none() => Some(output.summary.clone()),
            // cmd /C exits 1 for a program it can't find, like any failure.
            Ok(output)
                if output.exit_code != Some(0) && !crate::quick_check::program_found(command) =>
            {
                Some("its program isn't installed here".to_string())
            }
            Ok(_) => None,
        };
        if let Some(why) = unusable {
            send(
                events,
                AgentEvent::Problem(format!(
                    "Edits aren't checked in this task: `{command}` couldn't run ({why})."
                )),
            );
            return Some(Check {
                passed: false,
                report: String::new(),
                problems: 0,
                summary: why.clone(),
                unusable: Some(why),
            });
        }
        let (passed, output, summary) = match result {
            Ok(output) => (output.exit_code == Some(0), output.text, output.summary),
            Err(ToolError::Cancelled) => return None,
            // The shell itself is missing, say. The model can't fix that, but it
            // should know, and the user sees it in the event.
            Err(error) => (false, error.to_string(), error.to_string()),
        };
        let check = if passed {
            Check {
                passed,
                report: String::new(),
                problems: 0,
                summary,
                unusable: None,
            }
        } else {
            let condensed = check::condense(
                command,
                &output,
                self.toolbox.project(),
                self.settings.check_max_errors,
            );
            Check {
                passed,
                report: condensed.text,
                problems: condensed.count,
                summary: format!("{summary} · {}", condensed.headline),
                unusable: None,
            }
        };
        send(
            events,
            AgentEvent::Verified {
                command: command.to_string(),
                passed,
                summary: check.summary.clone(),
            },
        );
        Some(check)
    }

    /// After a failed check: `true` to let the model try again. At
    /// `max_fix_attempts` failures in a row without fewer problems, you're
    /// asked whether to go on.
    async fn keep_fixing(&self, fixes: &mut Fixes, problems: usize, events: &Events) -> bool {
        let tries = fixes.failed(problems);
        if tries < self.settings.max_fix_attempts {
            return true;
        }
        let go_on = self
            .confirm(events, |answer| AgentEvent::FixLimit { tries, answer })
            .await;
        if go_on {
            *fixes = Fixes::default();
        }
        go_on
    }

    fn rule(&self, call: &ToolCall) -> Option<Decision> {
        if let ToolCall::RunCommand { command } = call {
            return self.project.decision(command).filter(|decision| {
                *decision != Decision::Allow
                    || self.allow_rules && self.settings.approval != Approval::Ask
            });
        }
        None
    }

    async fn execute(
        &self,
        call: &ToolCall,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<anvil_tools::ToolOutput, ToolError> {
        if let ToolCall::RunCommand { command } = call {
            match self.rule(call) {
                Some(Decision::Forbidden) => {
                    return Err(ToolError::Forbidden(format!(
                        "Command blocked by rule: {command}"
                    )));
                }
                Some(Decision::Prompt)
                    if !project::confirm(
                        events,
                        cancel,
                        format!("Command requires approval: {command}"),
                    )
                    .await =>
                {
                    return Err(ToolError::Rejected("Command declined".into()));
                }
                _ => {}
            }
        }
        let hooks = self.settings.approval != Approval::ReadOnly;
        let mut extra = if hooks {
            self.hooks(Moment::PreToolUse, Some(call), "", events, cancel)
                .await
                .map_err(ToolError::Forbidden)?
        } else {
            String::new()
        };
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if let ToolCall::Delegate(call) = call {
            return self.delegate(call, events, cancel).await;
        }
        let mut output = match self.extras.run(call, cancel).await {
            Some(result) => result?,
            None => self.toolbox.run(call, cancel).await?,
        };
        if let ToolCall::ReadFile { path, .. } = call {
            let path = self.toolbox.shown(path);
            self.project
                .after_reading(&path, &mut output.text, &self.toolbox);
        }
        if hooks {
            let edited = match call {
                ToolCall::Edit { path, .. } => Some(self.toolbox.project().join(path)),
                _ => None,
            };
            let read = || edited.as_ref().and_then(|path| std::fs::read(path).ok());
            let before = read();
            let said = self
                .hooks(
                    Moment::PostToolUse,
                    Some(call),
                    &output.text,
                    events,
                    cancel,
                )
                .await;
            if let ToolCall::Edit { path, .. } = call
                && read() != before
            {
                output.text.push_str(&prompt::changed_after_edit(path));
            }
            match said {
                Ok(text) => extra.push_str(&text),
                Err(reason) => {
                    send(events, AgentEvent::Problem(reason.clone()));
                    extra.push_str(&reason);
                }
            }
        }
        if !extra.is_empty() {
            output.text.push_str(&format!("\nHook feedback: {extra}"));
        }
        Ok(output)
    }

    /// Runs the project's hooks for `moment`, then the plugins'. What they
    /// said, or why one of them said no.
    async fn hooks(
        &self,
        moment: Moment,
        call: Option<&ToolCall>,
        detail: &str,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let name = moment.name();
        let project = self
            .project
            .hooks(name, call, detail, &self.toolbox, events, cancel)
            .await?;
        let plugins = self
            .project
            .plugin_hooks(moment, call, detail, &self.toolbox, events, cancel)
            .await?;
        Ok(project + &plugins)
    }

    pub(crate) fn needs_approval(&self, call: &ToolCall) -> bool {
        // A `match` on a pair: both values at once, first matching arm wins.
        match (self.settings.approval, call) {
            (_, ToolCall::ReadFile { .. } | ToolCall::Search { .. } | ToolCall::ListDir { .. }) => {
                false
            }
            // A helper asks for each change it makes, as this agent would.
            (_, ToolCall::Delegate(_)) => false,
            // You see what it did, and can take it back in the list.
            (_, ToolCall::Reminders(_)) => false,
            // Its texts are yours, or ones you added.
            (_, ToolCall::Plugin(PluginCall::ReadPlugin { .. })) => false,
            // It changes what the model is told from now on, in other tasks too.
            (_, ToolCall::Plugin(_) | ToolCall::Memory(_)) => true,
            // They're yours to learn from: you see each one first.
            (_, ToolCall::Flashcards(_)) => true,
            (Approval::Full, _) => false,
            // You chose the folders. What's in them stays here.
            (_, ToolCall::Documents(_)) => false,
            (_, ToolCall::Web(WebCall::WebSearch { .. })) if self.extras.has_read_documents() => {
                true
            }
            // You switched the web on, so searching is fine, and so is opening
            // what a search found. See `Web::knows` for the others.
            (_, ToolCall::Web(call)) => self.extras.unknown_address(call),
            // What a plugin's tool does is up to its server. The window
            // remembers the ones you always allow.
            (_, ToolCall::Extra(_)) => true,
            (Approval::Auto, ToolCall::Edit { .. }) => false,
            (Approval::Auto, ToolCall::RunCommand { command }) => {
                let command = command.trim();
                let verify = self.settings.verify_command.as_deref().map(str::trim);
                Some(command) != verify && !allowed(command, &self.settings.allowed_commands)
            }
            // Read-only refuses edits and commands before asking (`work`).
            (Approval::Ask | Approval::ReadOnly, _) => true,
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

/// True if `command` is one of `allowed`, perhaps with more arguments:
/// "cargo test" allows "cargo test -p anvil-llm", not "cargo testify".
///
/// Only a single, plain command: anything the shell would treat as a second
/// command or a redirect (`;`, `&`, `|`, `` ` ``, `$(`, `>`, `<`, a new line)
/// needs asking, or "cargo test; rm -rf ~" would pass as "cargo test".
pub(crate) fn allowed(command: &str, allowed: &[String]) -> bool {
    const SHELL: [char; 8] = [';', '&', '|', '`', '$', '>', '<', '\n'];
    if command.contains(SHELL) {
        return false;
    }
    allowed.iter().map(|prefix| prefix.trim()).any(|prefix| {
        !prefix.is_empty()
            && command
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    })
}

/// True when the last four calls are A, B, A, B, with A and B different
/// (A, A, A, A is the same-call rule's job, and it stops that sooner).
pub(crate) fn back_and_forth(recent: &VecDeque<ToolCall>) -> bool {
    recent.len() == 4 && recent[0] == recent[2] && recent[1] == recent[3] && recent[0] != recent[1]
}

/// The latest part of `text` that is at most `room` tokens, from the start
/// of a line: all of it if it fits, nothing if no line does.
async fn latest_within<B: Backend>(
    text: &str,
    room: usize,
    counts: &mut TokenCounts,
    backend: &B,
) -> String {
    let mut kept = text;
    // Each try keeps the share that should fit, a little less; a few are
    // enough, and each count can be a request to the server.
    for _ in 0..4 {
        let tokens = counts.count(backend, kept).await;
        if tokens <= room {
            return kept.to_string();
        }
        let keep = kept.len() * room / tokens * 9 / 10;
        let mut from = kept.len() - keep;
        while !kept.is_char_boundary(from) {
            from += 1;
        }
        kept = match kept[from..].find('\n') {
            Some(line) => &kept[from + line + 1..],
            None => "",
        };
    }
    String::new()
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
fn salvage<T>(form: &Form<'_, T>, response: &ChatResponse) -> Option<(T, String)> {
    for call in &response.tool_calls {
        let Ok(Value::Object(arguments)) = serde_json::from_str::<Value>(&call.arguments) else {
            continue;
        };
        // As written first (a Plan has no tag) ...
        if let Ok(value) = form.read(&call.arguments) {
            return Some((value, call.arguments.clone()));
        }
        // ... then with the tool's name as the tag, written first like the
        // schema wants it. "repo_browser.read_file" becomes "read_file".
        let name = call.name.rsplit('.').next().unwrap_or(&call.name);
        let mut tagged = Map::new();
        tagged.insert("tool".to_string(), Value::String(name.to_string()));
        tagged.extend(arguments);
        let json = Value::Object(tagged).to_string();
        if let Ok(value) = form.read(&json) {
            return Some((value, json));
        }
    }
    None
}
