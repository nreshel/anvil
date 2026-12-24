//! What you typed and didn't send stays with its chat (and the New chat
//! screen keeps its own), and chats can be deleted.

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::App;
use super::dialogs::{Answer, confirm};

/// A message you haven't sent yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    pub files: Vec<std::path::PathBuf>,
}

impl App {
    /// The composer holds the draft of the chat that was shown. When you
    /// open another one (or New chat), it keeps that one's and gets this
    /// one's.
    pub(super) fn sync_drafts(&mut self, ctx: &egui::Context) {
        if self.switch_draft() {
            super::layout::cursor_to_end(ctx, &self.composer);
        }
    }

    /// Swaps the drafts if the chat shown changed; true if it did.
    pub(super) fn switch_draft(&mut self) -> bool {
        if self.current == self.shown {
            return false;
        }
        // Listening writes in the composer, and reading was for the chat you
        // left.
        self.voice.stop();
        self.stash_draft();
        self.shown = self.current;
        let draft = match self.shown.and_then(|index| self.tasks.get_mut(index)) {
            Some(task) => std::mem::take(&mut task.draft),
            None => std::mem::take(&mut self.new_draft),
        };
        self.composer = draft.text;
        self.attachments = draft.files;
        true
    }

    /// Puts what the composer holds with the chat it belongs to.
    pub(super) fn stash_draft(&mut self) {
        let draft = Draft {
            text: self.composer.clone(),
            files: self.attachments.clone(),
        };
        match self.shown.and_then(|index| self.tasks.get_mut(index)) {
            Some(task) => task.draft = draft,
            None => self.new_draft = draft,
        }
    }

    /// Asks before deleting the chat you picked, then deletes it.
    pub(super) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(index) = self.deleting else {
            return;
        };
        let Some(task) = self.tasks.get(index).filter(|task| can_delete(task)) else {
            self.deleting = None;
            return;
        };
        let mut text = format!("\"{}\" and everything in it will be gone.", task.title);
        if task.received.is_some() {
            text.push_str(" So will the photos and files your phone sent to it.");
        }
        if task.sandbox.is_some() && !task.settled {
            text.push_str(
                " The changes in its sandbox that you haven't applied are thrown away too.",
            );
        }
        let Some(answer) = confirm(ctx, "Delete this chat?", &text, "Delete", None, true) else {
            return;
        };
        self.deleting = None;
        if answer == Answer::Yes {
            self.delete_chat(index);
        }
    }

    /// Removes a chat, and its sandbox if it has one. Every place that
    /// points at a chat by its place in the list moves along.
    pub(super) fn delete_chat(&mut self, index: usize) {
        if !self.tasks.get(index).is_some_and(can_delete) {
            return;
        }
        self.stash_draft();
        let task = self.tasks.remove(index);
        if let Some(folder) = &task.received {
            self.remote.received().forget(folder);
        }
        if let Some(models) = &self.models {
            models.forget_prompts();
        }
        // Later chats move up one.
        let moved = |at: Option<usize>| match at {
            Some(at) if at == index => None,
            Some(at) if at > index => Some(at - 1),
            at => at,
        };
        if self.current == Some(index) {
            self.leave_chat();
        }
        self.current = moved(self.current);
        // The composer held the deleted chat's draft: show New chat's now.
        if self.shown == Some(index) {
            self.voice.stop();
            let draft = std::mem::take(&mut self.new_draft);
            (self.composer, self.attachments) = (draft.text, draft.files);
        }
        self.shown = moved(self.shown);
        self.restore = self.restore.take().and_then(|mut restore| {
            restore.chat = moved(Some(restore.chat))?;
            Some(restore)
        });
        self.after = self
            .after
            .take()
            .and_then(|(at, after)| Some((moved(Some(at))?, after)));
        if let Some(sandbox) = task.sandbox.clone() {
            self.leave_sandbox(&sandbox.project(), &task.project);
            if !task.settled {
                let (servers, handle) = (self.servers.clone(), self.handle.clone());
                self.handle.spawn_blocking(move || {
                    handle.block_on(servers.close_in(&sandbox.project()));
                    if let Err(error) = sandbox.discard() {
                        tracing::warn!(%error, "the deleted chat's sandbox stays");
                    }
                });
            }
        }
    }
}

/// Not while it runs, or while its changes are being applied.
pub(super) fn can_delete(task: &crate::task::Task) -> bool {
    !task.running() && !task.review.busy()
}
