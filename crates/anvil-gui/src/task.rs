//! One task in the sidebar: its thread, the run behind it, its sandbox.
//!
//! The run (the agent, or the demo script) works on the tokio runtime and
//! sends events. A small relay task passes them on to this side and asks
//! egui for a repaint; each frame, [`Task::poll`] takes everything that came
//! in. So a burst of 100 tokens becomes one repaint, not 100 (the plan's
//! "batch token updates once per frame", for free).

use std::future::Future;
use std::path::PathBuf;

use anvil_agent::{AgentError, AgentEvent, Events, Outcome, Sandbox};
use anvil_llm::CancellationToken;
use eframe::egui;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, error::TryRecvError};
use tokio::task::JoinHandle;

use crate::changes::Review;
use crate::thread::{Item, Pending, Status, Thread};

pub struct Task {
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
            view: Default::default(),
        }
    }

    /// A sandbox left by an earlier run: there's nothing to watch, only
    /// changes to review.
    pub fn earlier(sandbox: Sandbox, project: PathBuf, steps: u32) -> Self {
        let (_, incoming) = mpsc::unbounded_channel();
        let mut thread = Thread::new(&format!("Sandbox {}", sandbox.id()));
        thread.items.push(Item::Note(format!(
            "Left by an earlier run, with {steps} saved steps. Review its changes on the right."
        )));
        thread.outcome = Some(Outcome::Cancelled);
        thread.changes_stale = true;
        Self {
            title: format!("Sandbox {}", sandbox.id()),
            project,
            started: None,
            thread,
            pending: None,
            reply: String::new(),
            incoming,
            closed: true,
            cancel: CancellationToken::new(),
            worker: None,
            sandbox: Some(sandbox),
            settled: false,
            applied: false,
            demo: false,
            earlier: true,
            review: Review::default(),
            view: Default::default(),
        }
    }

    /// Takes in what arrived since the last frame. Commands in `always` are
    /// allowed without asking. True if anything changed.
    pub fn poll(&mut self, always: &[String], runtime: &Handle) -> bool {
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
            match runtime.block_on(worker) {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => self.thread.failed(error.to_string()),
                Err(error) => self.thread.failed(format!("the run crashed: {error}")),
            }
        }
        changed
    }

    fn wait_or_answer(&mut self, pending: Pending, always: &[String]) {
        let allowed = match self.thread.items.last() {
            Some(Item::Approval {
                command: Some(command),
                ..
            }) => always.contains(command),
            _ => false,
        };
        match pending {
            Pending::Approval(answer) if allowed => {
                let _ = answer.send(true);
                self.thread.answered(true, "");
                self.thread.items.push(Item::Note(
                    "Allowed: you said always for this command.".into(),
                ));
            }
            pending => self.pending = Some(pending),
        }
    }

    /// Your answer to an approval (`yes`: allow) or a limit (`yes`: go on).
    pub fn decide(&mut self, yes: bool) {
        match self.pending.take() {
            Some(Pending::Approval(answer) | Pending::Limit(answer)) => {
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

    /// Stops the run. A question waiting for you is dropped: the agent reads
    /// that as "no".
    pub fn stop(&mut self) {
        self.cancel.cancel();
        if self.pending.take().is_some() {
            self.thread.answered(false, "");
        }
    }

    pub fn running(&self) -> bool {
        self.worker.is_some()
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
            task.poll(&[], runtime.handle());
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
        let always = ["cargo clippy --all-targets -- -D warnings".to_string()];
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
