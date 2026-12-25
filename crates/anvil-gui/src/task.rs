//! One task in the sidebar: its thread, the run behind it, its sandbox.
//!
//! The run (the agent, or the demo script) works on the tokio runtime and
//! sends events. A small relay task passes them on to this side and asks
//! egui for a repaint; each frame, [`Task::poll`] takes everything that came
//! in. So a burst of 100 tokens becomes one repaint, not 100 (the plan's
//! "batch token updates once per frame", for free).

use crate::app::Draft;
use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;

use anvil_agent::{AgentError, AgentEvent, Events, Outcome, Sandbox};
use anvil_llm::CancellationToken;
use eframe::egui;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, error::TryRecvError};
use tokio::task::JoinHandle;

use crate::changes::Review;
use crate::thread::{About, Item, Pending, Status, Thread};

/// What you said to always allow.
#[derive(Debug, Clone, Default)]
pub struct Always {
    pub commands: Vec<String>,
    /// The plugins' tools, by [`anvil_tools::ExtraCall::key`].
    pub tools: BTreeSet<String>,
}

/// A turn starts at a user bubble and the sandbox revision it saw.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Turn {
    pub index: usize,
    pub files: Vec<PathBuf>,
    pub checkpoint: Option<(String, String)>,
    /// The files you had edited yourself, as the model was told.
    #[serde(default)]
    pub by_hand: Vec<String>,
    /// You said it in a conversation, and hear the answer.
    #[serde(skip)]
    pub heard: bool,
}

impl Turn {
    /// The names of the files you attached.
    pub fn attached(&self) -> impl Iterator<Item = String> + '_ {
        let name = |path: &PathBuf| path.file_name().unwrap_or_default().to_owned();
        let names = self.files.iter().map(name);
        names.map(|name| name.to_string_lossy().into_owned())
    }

    /// What the thread says about them.
    pub fn attached_notes(&self) -> impl Iterator<Item = Item> + '_ {
        self.attached()
            .map(|name| Item::Note(format!("Attached {name}")))
    }
}

#[derive(Serialize, Deserialize)]
pub struct SavedChat {
    project: PathBuf,
    sandbox: Option<String>,
    title: String,
    turns: Vec<Turn>,
    items: Vec<Item>,
    changed: Vec<String>,
    outcome: Option<Outcome>,
    error: Option<String>,
    applied: bool,
    #[serde(default)]
    by_hand: Vec<String>,
    /// What you typed here and didn't send.
    #[serde(default)]
    draft: Draft,
    #[serde(default)]
    received: Option<String>,
}

/// Each chat's number, for the phone: it stays the chat's for its life.
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct Task {
    /// Stays the same as turns are added: how a phone names the chat.
    pub id: u64,
    /// What you typed in this chat and haven't sent, while another is shown.
    pub draft: Draft,
    pub turns: Vec<Turn>,
    pub title: String,
    pub project: PathBuf,
    /// None for a sandbox an earlier run left.
    pub started: Option<std::time::Instant>,
    pub thread: Thread,
    /// The question waiting for you, if any (the agent waits too).
    pending: Option<Pending>,
    /// What you're typing in reply to a question.
    pub reply: String,
    incoming: mpsc::UnboundedReceiver<AgentEvent>,
    /// The run's events have all arrived.
    closed: bool,
    cancel: CancellationToken,
    worker: Option<JoinHandle<Result<Outcome, AgentError>>>,
    pub sandbox: Option<Sandbox>,
    /// Applied or thrown away: nothing left to review.
    pub settled: bool,
    /// Applied (so "Undo apply" can take it back).
    pub applied: bool,
    /// `--demo`: a script, not a model.
    pub demo: bool,
    /// A sandbox left by an earlier run.
    earlier: bool,
    pub review: Review,
    /// Files you edited yourself since the last turn, from the project's
    /// folder: the model hears about them with your next message.
    pub by_hand: Vec<String>,
    /// The run only reads: your files stay editable meanwhile.
    pub reads_only: bool,
    /// The folder with what a phone sent to this chat, if it sent any
    /// (`anvil_remote::Received`): deleted with the chat.
    pub received: Option<String>,
    /// The thread's drawing state (the heights of its items).
    pub view: crate::view::ThreadView,
}

impl Task {
    /// Starts `run` (an agent's `run`, or the demo's `play`) for `task`.
    pub fn start<R, F>(
        task: &str,
        project: PathBuf,
        sandbox: Option<Sandbox>,
        run: R,
        runtime: &Handle,
        ctx: &egui::Context,
    ) -> Self
    where
        R: FnOnce(Events, CancellationToken) -> F,
        F: Future<Output = Result<Outcome, AgentError>> + Send + 'static,
    {
        let (events, mut from_run) = mpsc::unbounded_channel();
        let (to_ui, incoming) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let worker = runtime.spawn(run(events, cancel.clone()));
        // The relay: wakes the window for each event. Ends when the run ends
        // (its sender is dropped), and wakes the window once more for that.
        let ctx = ctx.clone();
        runtime.spawn(async move {
            while let Some(event) = from_run.recv().await {
                if to_ui.send(event).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
            drop(to_ui);
            ctx.request_repaint();
        });
        Self {
            id: next_id(),
            turns: Vec::new(),
            title: title(task),
            project,
            started: Some(std::time::Instant::now()),
            thread: Thread::new(task),
            pending: None,
            reply: String::new(),
            incoming,
            closed: false,
            cancel,
            worker: Some(worker),
            sandbox,
            settled: false,
            applied: false,
            demo: false,
            earlier: false,
            review: Review::default(),
            by_hand: Vec::new(),
            reads_only: false,
            received: None,
            view: Default::default(),
            draft: Draft::default(),
        }
    }

    /// Where the chat works: its sandbox, or the project itself.
    pub fn root(&self) -> PathBuf {
        let sandbox = self.sandbox.as_ref();
        sandbox.map_or_else(|| self.project.clone(), Sandbox::project)
    }

    /// A sandbox left by an earlier run: there's nothing to watch, only
    /// changes to review.
    pub fn earlier(sandbox: Sandbox, project: PathBuf, steps: u32) -> Self {
        let mut task = Self::from_saved(SavedChat {
            project,
            sandbox: None,
            title: format!("Sandbox {}", sandbox.id()),
            items: vec![Item::Note(format!(
                "Earlier run with {steps} saved steps. Review the changes on the right."
            ))],
            outcome: Some(Outcome::Cancelled),
            error: None,
            changed: vec![],
            turns: vec![],
            applied: false,
            by_hand: vec![],
            draft: Draft::default(),
            received: None,
        });
        task.sandbox = Some(sandbox);
        task.earlier = true;
        task.thread.changes_stale = true;
        task
    }

    pub fn saved(&self) -> SavedChat {
        let mut turns = self.turns.clone();
        let mut items = Vec::new();
        let mut next_turn = turns.iter_mut().peekable();
        for (index, item) in self.thread.items.iter().enumerate() {
            if let Some(turn) = next_turn.next_if(|turn| turn.index == index) {
                turn.index = items.len();
            }
            if !matches!(item, Item::Thinking { .. }) {
                items.push(item.clone());
            }
        }
        SavedChat {
            project: self.project.clone(),
            sandbox: self.sandbox.as_ref().map(|s| s.id().to_owned()),
            title: self.title.clone(),
            turns,
            items,
            changed: self.thread.changed.clone(),
            outcome: self.thread.outcome.clone(),
            error: self.thread.error.clone(),
            applied: self.applied,
            by_hand: self.by_hand.clone(),
            draft: self.draft.clone(),
            received: self.received.clone(),
        }
    }

    pub fn from_saved(saved: SavedChat) -> Self {
        let (_, incoming) = mpsc::unbounded_channel();
        let sandbox = saved
            .sandbox
            .as_ref()
            .and_then(|id| Sandbox::open(&saved.project, id).ok());
        let mut thread = Thread {
            items: saved.items,
            outcome: saved.outcome,
            error: saved.error,
            changed: saved.changed,
            changes_stale: sandbox.is_some(),
            ..Thread::default()
        };
        if thread.outcome.is_none() && thread.error.is_none() {
            thread.answered(false, "");
            thread.apply(AgentEvent::Done(Outcome::Cancelled));
        }
        // Nothing runs after a restart. Chats saved by older versions can
        // still have a card that never got its result.
        thread.settle_cards();
        if saved.sandbox.is_some() && sandbox.is_none() {
            thread.items.push(Item::Note(
                "The previous sandbox is unavailable. The next turn starts from your project."
                    .into(),
            ));
        }
        Self {
            id: next_id(),
            turns: saved.turns,
            title: saved.title,
            project: saved.project,
            started: None,
            thread,
            pending: None,
            reply: String::new(),
            incoming,
            closed: true,
            cancel: CancellationToken::new(),
            worker: None,
            sandbox,
            settled: saved.applied,
            applied: saved.applied,
            demo: false,
            earlier: false,
            review: Review::default(),
            by_hand: saved.by_hand,
            reads_only: false,
            received: saved.received,
            view: Default::default(),
            draft: saved.draft,
        }
    }

    pub fn append_turn(&mut self, previous: Option<&mut Self>, mut turn: Turn) {
        if let Some(previous) = previous {
            self.id = previous.id;
            if !previous.turns.is_empty() {
                self.title = previous.title.clone();
            }
            self.turns = std::mem::take(&mut previous.turns);
            self.received = self.received.take().or(previous.received.take());
            turn.index = previous.thread.items.len();
            previous.thread.items.append(&mut self.thread.items);
            self.thread.items = std::mem::take(&mut previous.thread.items);
            if self.sandbox.is_some() == previous.sandbox.is_some() && !previous.settled {
                self.thread.changed = std::mem::take(&mut previous.thread.changed);
                self.review = std::mem::take(&mut previous.review);
                self.thread.changes_stale = previous.thread.changes_stale;
                self.earlier = previous.earlier;
            }
        }
        self.turns.push(turn);
    }

    /// Keep the most recent dialogue and tool outcomes. Internal reasoning
    /// and large tool payloads do not belong in a follow-up prompt.
    pub fn conversation(&self) -> String {
        let mut remaining = 8000;
        let mut lines = Vec::new();
        for item in self.thread.items.iter().rev() {
            let line = match item {
                Item::User(text) => format!("User: {text}"),
                Item::Reply(text) => format!("Assistant: {text}"),
                Item::Question {
                    text,
                    answer: Some(answer),
                } => format!("Assistant: {text}\nUser: {answer}"),
                Item::Card(card) => format!("Tool: {}", card.title),
                Item::End { text, ok: false } => format!("Run: {text}"),
                _ => continue,
            };
            let line: String = line.chars().take(remaining.min(3000)).collect();
            remaining -= line.chars().count();
            lines.push(line);
            if remaining == 0 {
                break;
            }
        }
        lines.reverse();
        if !self.by_hand.is_empty() {
            lines.push(format!(
                "Note: since then the user edited these files by hand: {}. Read them again before you change them, and keep the user's edits.",
                self.by_hand.join(", ")
            ));
        }
        lines.join("\n")
    }

    /// The turn that started with item `index`, and the sandbox's revision at
    /// that moment (None without a sandbox).
    fn checkpoint(&self, index: usize) -> anyhow::Result<(&Turn, Option<&str>)> {
        let turn = self
            .turns
            .iter()
            .find(|turn| turn.index == index)
            .ok_or_else(|| anyhow::anyhow!("This message has no checkpoint."))?;
        let Some(sandbox) = &self.sandbox else {
            return Ok((turn, None));
        };
        let revision = match &turn.checkpoint {
            Some((id, revision)) if id == sandbox.id() => revision,
            None => self
                .turns
                .iter()
                .find_map(|next| {
                    next.checkpoint
                        .as_ref()
                        .filter(|(id, _)| id == sandbox.id())
                        .map(|(_, revision)| revision)
                })
                .ok_or_else(|| anyhow::anyhow!("No saved revision for this sandbox."))?,
            _ => anyhow::bail!(
                "These edits were already applied or discarded. Undo the apply separately."
            ),
        };
        Ok((turn, Some(revision)))
    }

    /// Your own edits that going back to message `index` would take back.
    pub fn edits_lost(&self, index: usize) -> Vec<String> {
        let Ok((_, Some(revision))) = self.checkpoint(index) else {
            return Vec::new();
        };
        let sandbox = self.sandbox.as_ref();
        let lost = sandbox.map(|sandbox| sandbox.by_hand(Some(revision)));
        lost.and_then(Result::ok).unwrap_or_default()
    }

    pub fn rewind(&mut self, index: usize) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.running() && !self.review.unsettled(),
            "Wait for the current operation to finish."
        );
        let (turn, revision) = self.checkpoint(index)?;
        let by_hand = turn.by_hand.clone();
        if let (Some(sandbox), Some(revision)) = (&self.sandbox, revision) {
            sandbox.restore_checkpoint(revision)?;
        }
        self.by_hand = by_hand;
        self.turns.retain(|turn| turn.index < index);
        self.thread.items.truncate(index);
        self.thread.outcome = Some(Outcome::Cancelled);
        self.thread.error = None;
        self.thread.last = None;
        self.thread.budget = Default::default();
        self.thread.changed.clear();
        self.review = Review::default();
        if let Some(sandbox) = &self.sandbox {
            self.thread.changed = sandbox.changes()?.into_iter().map(|c| c.path).collect();
            self.thread.changes_stale = true;
        }
        self.view = Default::default();
        Ok(())
    }

    /// Takes in what arrived since the last frame. What's in `always` is
    /// allowed without asking. True if anything changed.
    pub fn poll(&mut self, always: &Always, runtime: &Handle) -> bool {
        let mut changed = false;
        loop {
            match self.incoming.try_recv() {
                Ok(event) => {
                    changed = true;
                    if let Some(pending) = self.thread.apply(event) {
                        self.wait_or_answer(pending, always);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
        // All events are in: what did the run end with? An error has no
        // Done event, so it's only seen here.
        if self.closed
            && let Some(worker) = self.worker.take_if(|worker| worker.is_finished())
        {
            changed = true;
            self.pending = None;
            match runtime.block_on(worker) {
                Ok(Ok(outcome)) if self.thread.outcome.is_none() => {
                    self.thread.apply(AgentEvent::Done(outcome));
                }
                Ok(Ok(_)) => {}
                Ok(Err(_)) if self.cancel.is_cancelled() => {
                    self.thread.apply(AgentEvent::Done(Outcome::Cancelled));
                }
                Ok(Err(error)) => self.thread.failed(error.to_string()),
                Err(error) => self.thread.failed(format!("the run crashed: {error}")),
            }
        }
        changed
    }

    fn wait_or_answer(&mut self, pending: Pending, always: &Always) {
        if self.cancel.is_cancelled() {
            self.thread.answered(false, "");
            return;
        }
        let allowed = match self.thread.items.last() {
            Some(Item::Approval {
                command: Some(command),
                ..
            }) if always.commands.contains(command) => Some("command"),
            Some(Item::Approval {
                about: About::Tool { key, .. },
                ..
            }) if always.tools.contains(key) => Some("tool"),
            _ => None,
        };
        match (pending, allowed) {
            (Pending::Approval(answer), Some(what)) => {
                let _ = answer.send(true);
                self.thread.answered(true, "");
                self.thread.items.push(Item::Note(format!(
                    "Allowed: you said always for this {what}."
                )));
            }
            (pending, _) => self.pending = Some(pending),
        }
    }

    /// Your answer to an approval (`yes`: allow) or a limit (`yes`: go on).
    pub fn decide(&mut self, yes: bool) {
        match self.pending.take() {
            Some(Pending::Approval(answer) | Pending::Limit(answer) | Pending::Hook(answer)) => {
                let _ = answer.send(yes);
                self.thread.answered(yes, "");
            }
            other => self.pending = other,
        }
    }

    /// Sends what's in the reply box as the answer to the model's question.
    pub fn answer(&mut self) {
        if let Some(Pending::Question(answer)) = self.pending.take() {
            let reply = std::mem::take(&mut self.reply);
            let _ = answer.send(reply.clone());
            self.thread.answered(true, &reply);
        }
    }

    /// Your answer to the model's question, from your phone.
    pub fn answer_with(&mut self, words: &str) {
        self.reply = words.to_string();
        self.answer();
    }

    /// What it waits for you to say, if anything: a yes or no, or words.
    pub fn asks_for_words(&self) -> Option<bool> {
        match self.pending {
            Some(Pending::Question(_)) => Some(true),
            Some(_) => Some(false),
            None => None,
        }
    }

    /// Stops the run. A question waiting for you is dropped: the agent reads
    /// that as "no".
    pub fn stop(&mut self) {
        self.cancel.cancel();
        if self.pending.take().is_some() {
            self.thread.answered(false, "");
        }
    }

    pub fn stopping(&self) -> bool {
        self.running() && self.cancel.is_cancelled()
    }

    pub fn running(&self) -> bool {
        self.worker.is_some()
    }

    pub fn pending_hook(&self) -> Option<&anvil_agent::HookRequest> {
        if !matches!(self.pending, Some(Pending::Hook(_))) {
            return None;
        }
        self.thread.items.iter().rev().find_map(|item| match item {
            Item::HookApproval {
                request,
                answer: None,
            } => Some(request),
            _ => None,
        })
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn status(&self) -> Status {
        self.thread.status(self.waiting(), self.to_review())
    }

    /// Changes nobody has applied or thrown away yet.
    pub fn to_review(&self) -> bool {
        let changes = self.earlier || !self.thread.changed.is_empty();
        changes && !self.settled && (self.sandbox.is_some() || self.demo)
    }
}

/// How long ago, in the fewest words: "now", "5 min", "2 h", "3 d".
pub fn ago(elapsed: std::time::Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "now".to_string(),
        1..60 => format!("{minutes} min"),
        60..1440 => format!("{} h", minutes / 60),
        _ => format!("{} d", minutes / 1440),
    }
}

/// The sidebar's name for a task: its first line, shortened.
fn title(task: &str) -> String {
    let line = task.lines().next().unwrap_or("").trim();
    match line.char_indices().nth(48) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_are_shortened() {
        assert_eq!(title("fix it\nmore"), "fix it");
        let long = "x".repeat(60);
        assert_eq!(title(&long).chars().count(), 49);
    }

    #[test]
    fn times_are_short() {
        let ago = |seconds| ago(std::time::Duration::from_secs(seconds));
        assert_eq!(ago(59), "now");
        assert_eq!(ago(60), "1 min");
        assert_eq!(ago(2 * 3600 + 5), "2 h");
        assert_eq!(ago(3 * 86400), "3 d");
    }

    /// The demo, played to the end through a real Task, with you allowing
    /// the command it asks about.
    #[test]
    fn the_demo_plays_through_a_task() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let mut task = Task::start(
            crate::demo::TASK,
            PathBuf::from("."),
            None,
            crate::demo::play,
            runtime.handle(),
            &ctx,
        );
        task.demo = true;
        let started = std::time::Instant::now();
        while task.running() {
            assert!(started.elapsed().as_secs() < 30, "the demo didn't finish");
            task.poll(&Always::default(), runtime.handle());
            if task.waiting() {
                task.decide(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(task.status(), Status::ReadyToReview);
        let cards = task
            .thread
            .items
            .iter()
            .filter(|item| matches!(item, Item::Card(_)))
            .count();
        assert_eq!(cards, 4);
        assert!(matches!(
            task.thread.items.last(),
            Some(Item::End { ok: true, .. })
        ));
        assert_eq!(task.thread.changed, [crate::demo::PATH]);
    }

    #[test]
    fn always_allowed_commands_dont_wait() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        let always = Always {
            commands: vec!["cargo clippy --all-targets -- -D warnings".to_string()],
            ..Always::default()
        };
        let mut task = Task::start(
            crate::demo::TASK,
            PathBuf::from("."),
            None,
            crate::demo::play,
            runtime.handle(),
            &ctx,
        );
        while task.running() {
            task.poll(&always, runtime.handle());
            assert!(!task.waiting(), "it asked about an always-allowed command");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let allowed = task
            .thread
            .items
            .iter()
            .any(|item| matches!(item, Item::Note(note) if note.contains("you said always")));
        assert!(allowed);
    }
}
