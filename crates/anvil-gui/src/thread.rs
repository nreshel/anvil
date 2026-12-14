//! One task's thread: what the center pane shows, built from agent events.
//!
//! This is the GUI's model, kept apart from the drawing: `Thread::apply`
//! folds each [`AgentEvent`] into a list of [`Item`]s and a few numbers, and
//! the drawing code only reads them. So the thread's behaviour is tested here
//! without a window (and the fake events of `--demo` go through the same path
//! as the real ones).

use anvil_agent::{
    Action, AgentEvent, Finish, HookRequest, Outcome, ServerNews, arguments, describe_call,
};
use anvil_llm::Stats;
use anvil_setup::SWITCH_MODE;
use anvil_tools::{
    CalendarCall, ExtraCall, FileCall, MailCall, MemoryCall, NoteCall, PluginCall, ToolCall,
    WebCall,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::app::Mode;

/// One thing in the thread, top to bottom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Item {
    /// Your task.
    User(String),
    /// The model's plan.
    Plan(Vec<String>),
    /// The model's reasoning; `live` while it's still streaming in.
    Thinking { text: String, live: bool },
    /// A tool call.
    Card(Card),
    /// The verify command's result.
    Check { passed: bool, summary: String },
    /// Something worth knowing: a refused "done", a compaction, a retry.
    Note(String),
    /// The agent asks to run something; `answer` once you've said.
    Approval {
        what: String,
        command: Option<String>,
        answer: Option<bool>,
        // Chats saved before there were tools from outside don't have it.
        #[serde(default)]
        about: About,
    },
    HookApproval {
        request: HookRequest,
        answer: Option<bool>,
    },
    /// The model asks you something; `answer` once you've replied.
    Question {
        text: String,
        answer: Option<String>,
    },
    /// Another model has to be closed first: may it?
    CloseModels { text: String, answer: Option<bool> },
    /// The agent stopped and asks whether to go on (step or fix limit).
    Limit { text: String, answer: Option<bool> },
    /// Chat mode can't do what you asked: switch to one that can? `answer`:
    /// the mode you chose.
    SwitchMode { answer: Option<Mode> },
    /// The model's closing summary.
    Reply(String),
    /// How the run ended.
    End { text: String, ok: bool },
}

/// What an approval is about, if it isn't an edit or a command.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum About {
    #[default]
    Project,
    /// A plugin's tool. `key` is what "always allow" remembers.
    Tool {
        title: String,
        plugin: String,
        key: String,
    },
    /// A web page, at an address nobody mentioned.
    Page,
    /// A new plugin for Anvil. What's asked about is its whole skill.
    Plugin { name: String, description: String },
    /// Something the assistant would remember about you. What's asked
    /// about is the fact.
    Memory,
    /// A file of yours the assistant would read. What's asked about is its
    /// path.
    File,
    /// An event the assistant would add to your calendar. What's asked about
    /// is the event: what, when and where, a line each.
    Event,
    /// An email of yours the assistant would read. What's asked about is
    /// who it's from and what about.
    Email,
    /// A draft the assistant would open, for you to send. What's asked about
    /// is the draft: who to, the subject, then the email.
    Draft,
    /// Something the assistant would do on its own, at set times. What's
    /// asked about is the task, then when.
    Schedule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub step: u32,
    pub tool: String,
    /// "edit src/lib.rs" while it runs; "Edited src/lib.rs +1 -1" after.
    pub title: String,
    /// The result in full (a diff, a command's output, an error).
    pub detail: String,
    pub state: CardState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardState {
    Running,
    Ok,
    Failed,
}

/// An event that waits for your answer: the sending end of its channel,
/// kept by the app until you click.
#[derive(Debug)]
pub enum Pending {
    Approval(oneshot::Sender<bool>),
    Hook(oneshot::Sender<bool>),
    Question(oneshot::Sender<String>),
    /// Any other yes or no: go on after a limit, close a model.
    Limit(oneshot::Sender<bool>),
}

/// The prompt's parts, from the Context event and the latest reply: what the
/// status bar's budget meter shows.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Budget {
    pub system: usize,
    /// Web search and the plugins' tools.
    pub tools: usize,
    pub map: usize,
    /// Pinned files and the task.
    pub files: usize,
    /// The steps so far (the latest prompt, less the fixed start).
    pub history: usize,
    pub total: usize,
}

/// Where a run stands: the sidebar's badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    NeedsYou,
    /// Finished with changes you haven't applied yet.
    ReadyToReview,
    Done,
    Failed,
}

#[derive(Debug, Default)]
pub struct Thread {
    pub items: Vec<Item>,
    /// The latest model reply's numbers (tokens/s, cache hits).
    pub last: Option<Stats>,
    pub budget: Budget,
    /// Files the sandbox saved changes to, in the order first seen.
    pub changed: Vec<String>,
    /// Plugins the model added that still have to be switched on.
    pub plugins: Vec<String>,
    /// Set by a new snapshot: the Changes panel should reload.
    pub changes_stale: bool,
    pub outcome: Option<Outcome>,
    /// An error that ended the run (no server, ...).
    pub error: Option<String>,
    /// Chat mode: the model answers in plain words, shown as they arrive.
    pub plain: bool,
    /// The last item is an answer that's still arriving.
    pub answering: bool,
}

impl Thread {
    pub fn new(task: &str) -> Self {
        Self {
            items: vec![Item::User(task.to_string())],
            ..Self::default()
        }
    }

    /// Adds `event` to the thread. An event that waits for you gives back
    /// its answer channel.
    pub fn apply(&mut self, event: AgentEvent) -> Option<Pending> {
        // Any event but more reasoning ends the reasoning that was streaming.
        let streaming = matches!(
            event,
            AgentEvent::Reasoning(_)
                | AgentEvent::Token(_)
                | AgentEvent::Answer(_)
                | AgentEvent::Usage(_)
        );
        if !streaming {
            self.end_thinking();
        }
        // An answer ends with its done. Anything else first: Auto found that
        // words weren't enough, and the agent takes over.
        let its_end = matches!(
            event,
            AgentEvent::Step {
                action: Action::Finish(Finish::Done { .. }),
                ..
            }
        );
        if self.answering && !streaming && !its_end {
            self.hand_over();
        }
        // A call that never got a result was not run (the same call again, a
        // no): its card shouldn't spin on.
        if matches!(event, AgentEvent::Step { .. }) {
            self.settle_cards();
        }
        match event {
            AgentEvent::Model(news) => self.items.push(Item::Note(news.to_string())),
            AgentEvent::Server(news) => self.server(news),
            AgentEvent::HookApproval { request, answer } => {
                self.items.push(Item::HookApproval {
                    request,
                    answer: None,
                });
                return Some(Pending::Hook(answer));
            }
            AgentEvent::SkillUsed { skill, plugin } => self
                .items
                .push(Item::Note(format!("Using {skill} from {plugin}"))),
            AgentEvent::HookRan {
                plugin,
                command,
                said,
                problem,
            } => {
                let detail = [problem.as_deref().unwrap_or_default(), said.trim()]
                    .into_iter()
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.items.push(Item::Card(Card {
                    step: 0,
                    tool: "hook".into(),
                    title: format!("{plugin} · {command}"),
                    detail,
                    state: if problem.is_some() {
                        CardState::Failed
                    } else {
                        CardState::Ok
                    },
                }));
            }
            AgentEvent::Confirm { text, answer } => {
                self.items.push(Item::Approval {
                    what: text,
                    command: None,
                    answer: None,
                    about: About::Project,
                });
                return Some(Pending::Approval(answer));
            }
            AgentEvent::CloseModels {
                open,
                to_load,
                answer,
            } => {
                self.items.push(Item::CloseModels {
                    text: format!(
                        "{} is open, and {to_load} needs its memory. If something else uses it \
                         (Codex, Claude Code), that would stop. Close it?",
                        open.join(" and ")
                    ),
                    answer: None,
                });
                return Some(Pending::Limit(answer));
            }
            AgentEvent::Context {
                map_tokens,
                fixed_tokens,
                budget_tokens,
                system_tokens,
                tool_tokens,
                ..
            } => {
                self.budget = Budget {
                    system: system_tokens,
                    tools: tool_tokens,
                    map: map_tokens,
                    files: fixed_tokens.saturating_sub(system_tokens + tool_tokens + map_tokens),
                    history: 0,
                    total: budget_tokens,
                };
            }
            AgentEvent::Compacted { before, after, .. } => {
                self.items.push(Item::Note(format!(
                    "Old steps were shortened to fit the budget ({before} to {after} tokens)."
                )));
            }
            AgentEvent::Usage(stats) => {
                if let Some(prompt) = stats.prompt_tokens {
                    let Budget {
                        system,
                        tools,
                        map,
                        files,
                        ..
                    } = self.budget;
                    let fixed = system + tools + map + files;
                    self.budget.history = (prompt as usize).saturating_sub(fixed);
                }
                self.last = Some(stats);
            }
            AgentEvent::Reasoning(text) => match self.items.last_mut() {
                Some(Item::Thinking {
                    text: so_far,
                    live: true,
                }) => so_far.push_str(&text),
                _ => self.items.push(Item::Thinking { text, live: true }),
            },
            AgentEvent::Token(text) if self.plain => self.arrive(text),
            AgentEvent::Answer(text) => self.arrive(text),
            // The reply's JSON: the cards show what it means.
            AgentEvent::Token(_) => {}
            AgentEvent::Plan(steps) => self.items.push(Item::Plan(steps)),
            AgentEvent::Step { number, action } => match action {
                Action::Tool(call) => self.items.push(Item::Card(Card {
                    step: number,
                    tool: call.name().into(),
                    title: match &call {
                        ToolCall::Extra(extra) => format!("{} {}", extra.name, used(extra)),
                        ToolCall::Web(WebCall::WebSearch { query }) => {
                            format!("{} {}", call.name(), code(query))
                        }
                        ToolCall::Note(note) => note_title(note),
                        ToolCall::File(file) => file_title(file),
                        ToolCall::Calendar(calendar) => calendar_title(calendar),
                        ToolCall::Mail(mail) => mail_title(mail),
                        _ => describe_call(&call),
                    },
                    detail: String::new(),
                    state: CardState::Running,
                })),
                Action::Finish(Finish::Done { summary }) => {
                    // It's on screen already if it arrived word by word.
                    if std::mem::take(&mut self.answering) {
                        self.items.pop();
                    }
                    let (text, switch) = match switch_wanted(&summary) {
                        Some(text) if self.plain => (text, true),
                        _ => (summary.as_str(), false),
                    };
                    if !text.trim().is_empty() {
                        self.items.push(Item::Reply(text.to_string()));
                    }
                    if switch {
                        self.items.push(Item::SwitchMode { answer: None });
                    }
                }
                // The Question event that follows shows it.
                Action::Finish(Finish::AskUser { .. }) => {}
            },
            AgentEvent::ApprovalNeeded { call, answer } => {
                let (what, about) = match &call {
                    ToolCall::Extra(extra) => (
                        all_arguments(extra),
                        About::Tool {
                            title: extra.title.clone(),
                            plugin: extra.plugin.clone(),
                            key: extra.key.clone(),
                        },
                    ),
                    ToolCall::Web(WebCall::WebRead { url, .. }) => (url.clone(), About::Page),
                    ToolCall::Memory(MemoryCall::Remember { fact }) => {
                        (fact.clone(), About::Memory)
                    }
                    ToolCall::File(FileCall::ReadDocument { path }) => (path.clone(), About::File),
                    ToolCall::Calendar(CalendarCall::AddEvent {
                        title,
                        start,
                        end,
                        place,
                    }) => {
                        let when = anvil_agent::calendar::when(start, end.as_deref());
                        let mut what = format!("{title}\n{when}");
                        if let Some(place) = place {
                            what.push_str(&format!("\nat {place}"));
                        }
                        (what, About::Event)
                    }
                    ToolCall::Note(NoteCall::ScheduleTask {
                        task,
                        repeat,
                        time,
                        date,
                        days,
                    }) => {
                        let when =
                            anvil_agent::schedules::when(*repeat, time, date.as_deref(), days);
                        (format!("{task}\n{when}"), About::Schedule)
                    }
                    ToolCall::Mail(MailCall::ReadEmail { id, about }) => {
                        let what = about.clone().unwrap_or_else(|| format!("Email {id}"));
                        (what, About::Email)
                    }
                    ToolCall::Mail(MailCall::DraftEmail { to, subject, body }) => (
                        format!("To: {to}\nSubject: {subject}\n\n{body}"),
                        About::Draft,
                    ),
                    ToolCall::Plugin(PluginCall::AddPlugin {
                        name,
                        description,
                        instructions,
                    }) => (
                        instructions.clone(),
                        About::Plugin {
                            name: name.clone(),
                            description: description.clone(),
                        },
                    ),
                    _ => (describe_call(&call), About::Project),
                };
                let command = match call {
                    ToolCall::RunCommand { command } => Some(command),
                    _ => None,
                };
                self.items.push(Item::Approval {
                    what,
                    command,
                    answer: None,
                    about,
                });
                return Some(Pending::Approval(answer));
            }
            AgentEvent::ToolResult { call, result } => {
                if let ToolCall::Edit { path, .. } = &call
                    && result.is_ok()
                    && !self.changed.contains(path)
                {
                    self.changed.push(path.clone());
                }
                if let ToolCall::Plugin(PluginCall::AddPlugin { name, .. }) = &call
                    && result.is_ok()
                {
                    self.plugins.push(name.clone());
                }
                if let Some(card) = self.running_card() {
                    match result {
                        Ok(output) => {
                            card.state = if output.exit_code.is_none_or(|code| code == 0) {
                                CardState::Ok
                            } else {
                                CardState::Failed
                            };
                            card.title = finished(&call, output.summary);
                            card.detail = output.text;
                            if let ToolCall::Edit {
                                search, replace, ..
                            } = &call
                                && search.is_empty()
                            {
                                for line in replace.lines() {
                                    card.detail.push_str("\n+");
                                    card.detail.push_str(line);
                                }
                            }
                        }
                        Err(error) => {
                            card.state = CardState::Failed;
                            card.title = format!("{}: {error}", card.title);
                        }
                    }
                }
            }
            AgentEvent::Verified {
                passed, summary, ..
            } => self.items.push(Item::Check { passed, summary }),
            AgentEvent::Saved { files, .. } => {
                for file in files {
                    if !self.changed.contains(&file) {
                        self.changed.push(file);
                    }
                }
                self.changes_stale = true;
            }
            AgentEvent::Problem(text) => self.items.push(Item::Note(text)),
            AgentEvent::Question { question, answer } => {
                self.items.push(Item::Question {
                    text: question,
                    answer: None,
                });
                return Some(Pending::Question(answer));
            }
            AgentEvent::StepLimit { steps, answer } => {
                self.items.push(Item::Limit {
                    text: format!("{steps} steps used. Keep going?"),
                    answer: None,
                });
                return Some(Pending::Limit(answer));
            }
            AgentEvent::FixLimit { tries, answer } => {
                self.items.push(Item::Limit {
                    text: format!(
                        "The check failed {tries} times in a row without fewer problems. \
                         Let the model keep trying?"
                    ),
                    answer: None,
                });
                return Some(Pending::Limit(answer));
            }
            AgentEvent::Done(outcome) => {
                self.settle_cards();
                let (text, ok) = ending(&outcome);
                // In a conversation, an answer is its own ending.
                if !(self.plain && ok) {
                    self.items.push(Item::End { text, ok });
                }
                self.outcome = Some(outcome);
            }
        }
        None
    }

    /// More of the answer that's arriving.
    fn arrive(&mut self, text: String) {
        match self.items.last_mut() {
            Some(Item::Reply(so_far)) if self.answering => so_far.push_str(&text),
            _ => {
                self.end_thinking();
                self.items.push(Item::Reply(text));
                self.answering = true;
            }
        }
    }

    /// The answer that was arriving isn't one: it only said what Agent would
    /// do, which the agent now does. Anything else it said stays.
    fn hand_over(&mut self) {
        self.answering = false;
        let Some(Item::Reply(text)) = self.items.last_mut() else {
            return;
        };
        if switch_wanted(text).is_some() {
            self.items.pop();
        }
    }

    /// One line per tool server: that it starts, and then how that went.
    fn server(&mut self, news: ServerNews) {
        let starting = |server: &String| {
            let server = server.clone();
            ServerNews::Starting { server }.to_string()
        };
        let before = match &news {
            ServerNews::Starting { .. } => None,
            ServerNews::Ready { server, .. } | ServerNews::Failed { server, .. } => {
                Some(starting(server))
            }
        };
        let text = match &news {
            // What it brings, while that fits on a line.
            ServerNews::Ready { tools, .. } if (1..=4).contains(&tools.len()) => {
                format!("{news} ({})", tools.join(", "))
            }
            _ => news.to_string(),
        };
        let line = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Note(note) if Some(&*note) == before.as_ref() => Some(note),
            _ => None,
        });
        match line {
            Some(line) => *line = text,
            None => self.items.push(Item::Note(text)),
        }
    }

    /// Records your answer in the item that asked (the latest unanswered one).
    pub fn answered(&mut self, yes: bool, reply: &str) {
        for item in self.items.iter_mut().rev() {
            match item {
                Item::Approval { answer, .. }
                | Item::HookApproval { answer, .. }
                | Item::CloseModels { answer, .. }
                | Item::Limit { answer, .. }
                    if answer.is_none() =>
                {
                    *answer = Some(yes);
                    return;
                }
                Item::Question { answer, .. } if answer.is_none() => {
                    *answer = Some(reply.to_string());
                    return;
                }
                _ => {}
            }
        }
    }

    /// The run ended with an error instead of an outcome.
    pub fn failed(&mut self, error: String) {
        self.end_thinking();
        self.items.push(Item::End {
            text: format!("Error: {error}"),
            ok: false,
        });
        self.error = Some(error);
    }

    /// The badge. `waiting`: an answer is pending. `to_review`: there are
    /// changes nobody has applied or thrown away yet.
    pub fn status(&self, waiting: bool, to_review: bool) -> Status {
        if waiting {
            return Status::NeedsYou;
        }
        if self.error.is_some() {
            return Status::Failed;
        }
        match &self.outcome {
            None => Status::Running,
            Some(Outcome::Finished { .. } | Outcome::Cancelled) if to_review => {
                Status::ReadyToReview
            }
            Some(Outcome::Finished { .. }) => Status::Done,
            Some(_) => Status::Failed,
        }
    }

    /// Cards still running when the next step comes, or the end: not run.
    pub fn settle_cards(&mut self) {
        for item in &mut self.items {
            if let Item::Card(card) = item
                && card.state == CardState::Running
            {
                card.state = CardState::Failed;
                card.title.push_str(": not run");
            }
        }
    }

    fn running_card(&mut self) -> Option<&mut Card> {
        self.items.iter_mut().rev().find_map(|item| match item {
            Item::Card(card) if card.state == CardState::Running => Some(card),
            _ => None,
        })
    }

    fn end_thinking(&mut self) {
        if let Some(Item::Thinking { live, .. }) = self.items.last_mut() {
            *live = false;
        }
    }
}

/// The reply without the line that asks for another mode, if it ends with that.
/// Small models like to dress it up, as `[switch to Agent]` or in bold.
pub(crate) fn switch_wanted(reply: &str) -> Option<&str> {
    let end = reply.trim_end_matches(|c: char| c.is_whitespace() || "`*.".contains(c));
    let start = end.len().checked_sub(SWITCH_MODE.len())?;
    let mark = end.get(start..)?;
    mark.eq_ignore_ascii_case(SWITCH_MODE)
        .then(|| end[..start].trim_end_matches(|c: char| c.is_whitespace() || "`*".contains(c)))
}

/// A reply that's still arriving, without the start of that line.
pub fn arriving(reply: &str) -> &str {
    if let Some(text) = switch_wanted(reply) {
        return text;
    }
    let Some(at) = reply.rfind('[') else {
        return reply;
    };
    let mark = SWITCH_MODE.get(..reply.len() - at);
    if mark.is_some_and(|mark| reply[at..].eq_ignore_ascii_case(mark)) {
        reply[..at].trim_end_matches(['`', '*'])
    } else {
        reply
    }
}

/// Marks `text` as code for the title of a card.
fn code(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

/// A plugin's tool and what it was given: "Get time `city: Delft`".
/// What the assistant does with your notes, while it does it.
/// What the assistant does with your calendars, while it does it.
fn calendar_title(call: &CalendarCall) -> String {
    match call {
        CalendarCall::CheckCalendar { from, to: None } => {
            format!("Looking at your calendar: {}", code(from))
        }
        CalendarCall::CheckCalendar { from, to: Some(to) } => {
            format!("Looking at your calendar: {} to {}", code(from), code(to))
        }
        CalendarCall::AddEvent { title, .. } => format!("Adding {} to your calendar", code(title)),
    }
}

/// What the assistant does with your email, while it does it.
fn mail_title(call: &MailCall) -> String {
    match call {
        MailCall::FindEmail { query: None } => "Looking at your inbox".to_string(),
        MailCall::FindEmail { query: Some(query) } => {
            format!("Looking through your email: {}", code(query))
        }
        MailCall::ReadEmail { .. } => "Reading an email".to_string(),
        MailCall::DraftEmail { to, .. } => format!("Writing to {}", code(to)),
    }
}

/// What the assistant does with your files, while it does it.
fn file_title(call: &FileCall) -> String {
    match call {
        FileCall::FindFiles { query } => format!("Looking for files: {}", code(query)),
        FileCall::ReadDocument { path } => format!("Reading {}", code(path)),
    }
}

/// What the assistant does with your notes, while it does it.
fn note_title(call: &NoteCall) -> String {
    match call {
        NoteCall::AddToList { list, items } => {
            format!("Adding to {}: {}", code(list), items.join(", "))
        }
        NoteCall::CheckOff { list, items } => {
            format!("Ticking off on {}: {}", code(list), items.join(", "))
        }
        NoteCall::WriteNote { title, .. } => format!("Writing in {}", code(title)),
        NoteCall::ReadNotes { title: Some(title) } => format!("Reading {}", code(title)),
        NoteCall::ReadNotes { title: None } => "Reading the names of your notes".into(),
        NoteCall::SetReminder { text, at } => format!("Setting a reminder for {at}: {text}"),
        NoteCall::ScheduleTask { task, .. } => format!("Scheduling {}", code(task)),
    }
}

fn used(call: &ExtraCall) -> String {
    match arguments(call).as_str() {
        "" => call.title.clone(),
        given => format!("{} {}", call.title, code(given)),
    }
}

/// Everything a plugin's tool is given, not shortened: you decide on it.
fn all_arguments(call: &ExtraCall) -> String {
    let each = call.arguments.iter().map(|(name, value)| {
        let value = value.as_str().map_or(value.to_string(), str::to_string);
        format!("{name}: {value}")
    });
    each.collect::<Vec<_>>().join("\n")
}

/// A finished call's title. The tools' own summaries say what they did; from
/// outside comes only what they found, so this adds what was asked.
fn finished(call: &ToolCall, summary: String) -> String {
    match call {
        ToolCall::Extra(call) => format!("Used {}", used(call)),
        ToolCall::Memory(MemoryCall::Remember { fact }) => format!("Remembered {}", code(fact)),
        ToolCall::Web(WebCall::WebSearch { query }) => {
            let found = summary.trim_start_matches("Found ");
            format!("Searched the web for {}: {found}", code(query))
        }
        ToolCall::Web(WebCall::WebRead { url, .. }) => {
            let page = url.trim_start_matches("https://");
            let read = summary.trim_start_matches("Read ");
            let length = read.split_once(" of ").map_or(read, |(length, _)| length);
            format!("Read {}: {length}", code(page))
        }
        _ => summary,
    }
}

/// How a run ended, in words, and whether that's good.
pub fn ending(outcome: &Outcome) -> (String, bool) {
    match outcome {
        Outcome::Finished { .. } => ("Done.".to_string(), true),
        Outcome::Unanswered { .. } => ("Stopped: the question had no answer.".to_string(), false),
        Outcome::StepLimit { steps } => (format!("Stopped after {steps} steps."), false),
        Outcome::Stuck { reason } => (format!("Stuck: {reason}."), false),
        Outcome::Cancelled => ("Stopped.".to_string(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(summary: &str) -> AgentEvent {
        let summary = summary.to_string();
        let action = Action::Finish(Finish::Done { summary });
        AgentEvent::Step { number: 1, action }
    }

    fn replies(thread: &Thread) -> Vec<&str> {
        let items = thread.items.iter();
        items
            .filter_map(|item| match item {
                Item::Reply(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_chat_answer_is_shown_as_it_arrives_and_once() {
        let mut thread = Thread::new("What colour is grass?");
        thread.plain = true;
        thread.apply(AgentEvent::Reasoning("Easy.".into()));
        thread.apply(AgentEvent::Token("It is".into()));
        assert_eq!(replies(&thread), ["It is"]);
        assert!(matches!(
            thread.items[1],
            Item::Thinking { live: false, .. }
        ));
        thread.apply(AgentEvent::Token(" green.".into()));
        assert_eq!(replies(&thread), ["It is green."]);
        thread.apply(done("It is green."));
        assert_eq!(replies(&thread), ["It is green."]);
        // Nothing after it: no "Done. No files were edited."
        let summary = "It is green.".into();
        thread.apply(AgentEvent::Done(Outcome::Finished { summary }));
        assert!(matches!(thread.items.last(), Some(Item::Reply(_))));
        assert_eq!(thread.status(false, false), Status::Done);
    }

    #[test]
    fn an_agents_answer_arrives_after_its_steps() {
        let mut thread = Thread::new("Translate: hi");
        thread.apply(AgentEvent::Plan(vec!["translate".into()]));
        // The reply's JSON isn't shown; the answer is, as it arrives.
        thread.apply(AgentEvent::Token("{\"tool\": \"done\"".into()));
        thread.apply(AgentEvent::Answer("## Translation".into()));
        thread.apply(AgentEvent::Usage(Stats::default()));
        thread.apply(AgentEvent::Answer("\nKonnichiwa".into()));
        assert_eq!(replies(&thread), ["## Translation\nKonnichiwa"]);
        assert!(thread.answering);
        thread.apply(done("## Translation\nKonnichiwa"));
        assert_eq!(replies(&thread), ["## Translation\nKonnichiwa"]);
        assert!(!thread.answering);
        let summary = "## Translation\nKonnichiwa".into();
        thread.apply(AgentEvent::Done(Outcome::Finished { summary }));
        assert!(matches!(
            thread.items.last(),
            Some(Item::End { ok: true, .. })
        ));
    }

    #[test]
    fn auto_hands_a_message_over_when_words_are_not_enough() {
        let mut thread = Thread::new("Rename a.py to b.py");
        thread.apply(AgentEvent::Answer(
            "Agent would rename a.py to b.py.\n".into(),
        ));
        thread.apply(AgentEvent::Answer(SWITCH_MODE.into()));
        thread.apply(AgentEvent::Usage(Stats::default()));
        // The agent takes over: what Chat said it would do goes.
        thread.apply(AgentEvent::Plan(vec!["rename".into()]));
        assert!(replies(&thread).is_empty());
        assert!(!thread.answering);
        thread.apply(AgentEvent::Step {
            number: 1,
            action: Action::Tool(ToolCall::ListDir {
                path: ".".into(),
                depth: None,
            }),
        });
        thread.apply(done("Renamed it."));
        // The step stays; the answer comes after it.
        assert!(
            matches!(thread.items[2], Item::Card(_)),
            "{:?}",
            thread.items
        );
        assert_eq!(replies(&thread), ["Renamed it."]);
        // An answer that's cut short by something else keeps what it said.
        let mut thread = Thread::new("hi");
        thread.apply(AgentEvent::Answer("Hello".into()));
        thread.apply(AgentEvent::Problem("oops".into()));
        assert_eq!(replies(&thread), ["Hello"]);
        assert!(!thread.answering);
    }

    /// The same call again isn't run: its card stops spinning at the next
    /// step, or at the end.
    #[test]
    fn a_call_that_was_not_run_does_not_spin_on() {
        let mut thread = Thread::new("Make a skill");
        let create = ToolCall::Edit {
            path: "plugins/SKILL.md".into(),
            search: String::new(),
            replace: "# Skill".into(),
        };
        let step = |number| AgentEvent::Step {
            number,
            action: Action::Tool(create.clone()),
        };
        thread.apply(step(1));
        thread.apply(step(2));
        thread.apply(AgentEvent::Done(Outcome::Stuck {
            reason: "the same call".into(),
        }));
        let cards: Vec<_> = thread
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Card(card) => Some((card.state, card.title.as_str())),
                _ => None,
            })
            .collect();
        let not_run = (CardState::Failed, "edit: create plugins/SKILL.md: not run");
        assert_eq!(cards, [not_run, not_run]);
    }

    fn notes(thread: &Thread) -> Vec<&str> {
        let items = thread.items.iter();
        items
            .filter_map(|item| match item {
                Item::Note(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tool_server_gets_one_line_that_says_how_it_went() {
        let mut thread = Thread::new("What time is it?");
        for server in ["clock", "docs"] {
            let server = server.into();
            thread.apply(AgentEvent::Server(ServerNews::Starting { server }));
        }
        assert_eq!(notes(&thread), ["Starting clock…", "Starting docs…"]);
        thread.apply(AgentEvent::Server(ServerNews::Failed {
            server: "docs".into(),
            why: "it didn't answer".into(),
        }));
        thread.apply(AgentEvent::Server(ServerNews::Ready {
            server: "clock".into(),
            tools: vec!["Get time".into()],
        }));
        assert_eq!(
            notes(&thread),
            [
                "clock is ready: 1 tool (Get time)",
                "docs can't be used: it didn't answer."
            ]
        );
    }

    #[test]
    fn calls_from_outside_say_what_was_asked() {
        let extra = ToolCall::Extra(ExtraCall {
            name: "clock__get_time".into(),
            plugin: "time".into(),
            title: "Get time".into(),
            arguments: [("city".to_string(), "Delft".into())].into_iter().collect(),
            key: "time/clock/get_time 123".into(),
        });
        let search = ToolCall::Web(WebCall::WebSearch {
            query: "egui `Ui`".into(),
        });
        let read = ToolCall::Web(WebCall::WebRead {
            url: "https://docs.rs/egui".into(),
            start: None,
        });
        let finished = |call: &ToolCall, summary: &str| finished(call, summary.into());
        assert_eq!(finished(&extra, "12:00"), "Used Get time `city: Delft`");
        assert_eq!(
            finished(&search, "Found 6 pages"),
            "Searched the web for `egui 'Ui'`: 6 pages"
        );
        assert_eq!(
            finished(&read, "Read 900 characters of docs.rs"),
            "Read `docs.rs/egui`: 900 characters"
        );

        let mut thread = Thread::new("What time is it?");
        let (answer, _reply) = oneshot::channel();
        thread.apply(AgentEvent::ApprovalNeeded {
            call: extra,
            answer,
        });
        let Some(Item::Approval { what, about, .. }) = thread.items.last() else {
            panic!("it asks");
        };
        assert_eq!(what, "city: Delft");
        assert!(matches!(about, About::Tool { plugin, .. } if plugin == "time"));
    }

    #[test]
    fn a_chat_offers_the_mode_that_can_do_it() {
        for said in [
            "I'd fix the loop.\n\n[switch to Agent]",
            "I'd fix the loop.\n`[Switch to agent]`\n",
            "I'd fix the loop. **[switch to Agent]**.",
        ] {
            let mut thread = Thread::new("Fix it");
            thread.plain = true;
            thread.apply(AgentEvent::Token(said.into()));
            thread.apply(done(said));
            assert_eq!(replies(&thread), ["I'd fix the loop."], "{said}");
            let last = thread.items.last();
            assert_eq!(last, Some(&Item::SwitchMode { answer: None }));
            // While it arrives, no piece of that line shows.
            for (end, _) in said.char_indices().skip("I'd fix the loop.".len()) {
                let shown = arriving(&said[..end]);
                assert_eq!(
                    shown.trim_end_matches(['`', '*']).trim(),
                    "I'd fix the loop."
                );
            }
        }
        // Only at the end, and only in a conversation.
        for (said, plain) in [
            ("Write [switch to Agent] to switch.", true),
            ("See a[s", true),
            ("[switch to Agent]", false),
        ] {
            let mut thread = Thread::new("?");
            thread.plain = plain;
            thread.apply(done(said));
            assert_eq!(replies(&thread), [said]);
        }
        assert_eq!(arriving("let x = a[1]; é[à"), "let x = a[1]; é[à");
    }

    #[test]
    fn an_agents_json_is_not_shown() {
        let mut thread = Thread::new("Fix it");
        thread.apply(AgentEvent::Token("{\"tool\":".into()));
        assert!(replies(&thread).is_empty());
        thread.apply(done("Fixed."));
        assert_eq!(replies(&thread), ["Fixed."]);
    }
}
