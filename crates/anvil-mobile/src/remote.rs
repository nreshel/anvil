//! Remote mode, on the phone: Anvil on your computer, over the local network
//! or Tailscale. Its models and projects, its approvals: the chats run there,
//! and the phone shows them and answers what they ask.
//!
//! These block, as the rest of this crate does: call them off the main thread.
//! `view` waits up to half a minute for news.

use std::sync::Arc;

use anvil_remote::protocol as wire;
use anvil_remote::{Client, Computer};

use crate::cards::{Card, CardState};
use crate::{MobileError, failed, runtime};

/// A computer you paired with. Keep all of it, the key in the Keychain:
/// it's what lets this phone in.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteComputer {
    pub name: String,
    /// Where it was found, the one that answered last first.
    pub hosts: Vec<String>,
    pub port: u16,
    /// Its certificate's: a computer that shows another isn't this one.
    pub fingerprint: String,
    pub key: String,
}

impl From<Computer> for RemoteComputer {
    fn from(computer: Computer) -> Self {
        Self {
            name: computer.name,
            hosts: computer.hosts,
            port: computer.port,
            fingerprint: computer.fingerprint,
            key: computer.key,
        }
    }
}

impl From<RemoteComputer> for Computer {
    fn from(computer: RemoteComputer) -> Self {
        Self {
            name: computer.name,
            hosts: computer.hosts,
            port: computer.port,
            fingerprint: computer.fingerprint,
            key: computer.key,
        }
    }
}

/// The name of the computer a pairing link is for, to show before pairing.
/// An error says why it isn't a link to pair with.
#[uniffi::export]
pub fn remote_link_name(link: String) -> Result<String, MobileError> {
    anvil_remote::Link::parse(link.trim())
        .map(|link| link.computer)
        .map_err(failed)
}

/// Pairs with the computer the link (its QR code) is for. `phone` is this
/// phone's name, as the computer lists it.
#[uniffi::export]
pub fn remote_pair(link: String, phone: String) -> Result<RemoteComputer, MobileError> {
    let computer = runtime()?
        .block_on(Client::pair(link.trim(), &phone))
        .map_err(failed)?;
    Ok(computer.into())
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteProject {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteAbout {
    pub computer: String,
    /// Anvil's version there.
    pub version: String,
    /// Developer mode is on there: projects and the coding modes.
    pub developer: bool,
    /// The model it uses, if it has one: a name, or "Auto".
    pub model: Option<String>,
    pub projects: Vec<RemoteProject>,
    /// It takes photos and files. False: its Anvil is too old, and `send`
    /// refuses them.
    pub attachments: bool,
    /// Its model can't see pictures, so it refuses photos.
    pub blind: bool,
}

/// A photo or a file to send, whole: PNG, JPEG, WebP or UTF-8 text. The
/// computer keeps it where it chooses; `name` is what it's called there.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteAttachment {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RemoteStatus {
    Running,
    NeedsYou,
    ReadyToReview,
    Done,
    Stopped,
    Failed,
}

impl From<wire::Status> for RemoteStatus {
    fn from(status: wire::Status) -> Self {
        match status {
            wire::Status::Running => Self::Running,
            wire::Status::NeedsYou => Self::NeedsYou,
            wire::Status::ReadyToReview => Self::ReadyToReview,
            wire::Status::Done => Self::Done,
            wire::Status::Stopped => Self::Stopped,
            wire::Status::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteChat {
    pub id: u64,
    pub title: String,
    /// Its project's name; empty for a chat in Anvil's own folder.
    pub project: String,
    pub status: RemoteStatus,
}

/// "chat", "ask", "agent" or "auto".
fn mode(name: &str) -> wire::Mode {
    match name {
        "chat" => wire::Mode::Chat,
        "ask" => wire::Mode::Ask,
        "auto" => wire::Mode::Auto,
        _ => wire::Mode::Agent,
    }
}

/// One message of yours and the answer to it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteTurn {
    pub you: String,
    /// The names of the files that went with it.
    pub attached: Vec<String>,
    pub text: String,
    pub thinking: String,
    pub steps: Vec<Card>,
    /// "done", "stopped" or "failed" once it ended.
    pub outcome: Option<String>,
    /// How it ended, in words: "Stopped.", an error.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RemoteAsking {
    /// Yes or no (and maybe always).
    YesNo,
    /// An answer in words.
    Words,
    /// One of `choices`.
    Choice,
}

/// What the chat waits for you to answer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteWaiting {
    pub asking: RemoteAsking,
    pub title: String,
    pub detail: String,
    /// The yes button's words: "Run", "Allow".
    pub yes: String,
    /// It may be always allowed.
    pub always: bool,
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteChatView {
    pub id: u64,
    pub title: String,
    pub project: String,
    pub status: RemoteStatus,
    /// The index of the first of `turns`: the ones before are as you had them.
    pub from: u64,
    pub turns: Vec<RemoteTurn>,
    pub total: u64,
    pub waiting: Option<RemoteWaiting>,
    /// The files it changed, to review (`Remote::changes`).
    pub changed: Vec<String>,
    /// Its changes were applied or discarded: nothing is left to review.
    pub settled: bool,
    /// Pass it back to `view` to wait for news.
    pub revision: u64,
}

/// One file a chat changed, as it was and as it is in the chat's sandbox.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteFileDiff {
    pub path: String,
    /// "added", "modified" or "deleted".
    pub kind: String,
    pub before: String,
    pub after: String,
    /// Not text, or too large to show here: only its name.
    pub left_out: bool,
    /// Whether each part of the change is kept, as the computer's window has
    /// it: one per hunk of `diff(before, after)`, or one for a file without
    /// any.
    pub kept: Vec<bool>,
}

/// What a chat changed on the computer, to review.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteChanges {
    pub files: Vec<RemoteFileDiff>,
    /// Apply and Discard can be done now.
    pub can_settle: bool,
    /// Give it back to `apply`, with the parts you keep. None: the computer
    /// has an older Anvil, which applies all or nothing.
    pub revision: Option<String>,
}

/// A changed file, and which of its parts to apply (`RemoteFileDiff::kept`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteKept {
    pub path: String,
    pub kept: Vec<bool>,
}

fn turn(turn: wire::Turn) -> RemoteTurn {
    // The computer's thread says what you attached in a note each: here
    // they're with your message.
    let attached = &turn.attached;
    let shown = |step: &wire::Step| {
        let name = step.verb.strip_prefix("Attached ");
        step.tool != "note" || !name.is_some_and(|name| attached.iter().any(|a| a == name))
    };
    let steps = turn
        .steps
        .into_iter()
        .filter(shown)
        .map(|step| Card {
            tool: step.tool,
            verb: step.verb,
            rest: step.rest,
            meta: step.meta,
            detail: step.detail,
            state: match step.state {
                wire::StepState::Running => CardState::Running,
                wire::StepState::Waiting => CardState::Waiting,
                wire::StepState::Done => CardState::Done,
                wire::StepState::Failed => CardState::Failed,
            },
        })
        .collect();
    RemoteTurn {
        you: turn.you,
        attached: turn.attached,
        text: turn.text,
        thinking: turn.thinking,
        steps,
        outcome: turn.outcome,
        note: turn.note,
    }
}

fn view(view: wire::ChatView) -> RemoteChatView {
    RemoteChatView {
        id: view.id,
        title: view.title,
        project: view.project,
        status: view.status.into(),
        from: view.from as u64,
        turns: view.turns.into_iter().map(turn).collect(),
        total: view.total as u64,
        waiting: view.waiting.map(|waiting| RemoteWaiting {
            asking: match waiting.asking {
                wire::Asking::YesNo => RemoteAsking::YesNo,
                wire::Asking::Words => RemoteAsking::Words,
                wire::Asking::Choice => RemoteAsking::Choice,
            },
            title: waiting.title,
            detail: waiting.detail,
            yes: waiting.yes,
            always: waiting.always,
            choices: waiting.choices,
        }),
        changed: view.changed,
        settled: view.settled,
        revision: view.revision,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RemoteAnswer {
    Yes,
    Always,
    No,
    Words { text: String },
    Choice { choice: String },
}

/// A computer to use: keep one while its chats are on screen, so it goes on
/// trying the address that answered last.
#[derive(uniffi::Object)]
pub struct Remote {
    client: Client,
}

#[uniffi::export]
impl Remote {
    #[uniffi::constructor]
    pub fn new(computer: RemoteComputer) -> Result<Arc<Self>, MobileError> {
        let client = Client::new(computer.into()).map_err(failed)?;
        Ok(Arc::new(Self { client }))
    }

    /// The computer, with the address that answered last first, and those
    /// it told of since: keep it.
    pub fn computer(&self) -> RemoteComputer {
        self.client.computer().into()
    }

    pub fn about(&self) -> Result<RemoteAbout, MobileError> {
        let about = runtime()?.block_on(self.client.about()).map_err(failed)?;
        Ok(RemoteAbout {
            computer: about.computer,
            version: about.version,
            developer: about.developer,
            model: about.model,
            projects: about
                .projects
                .into_iter()
                .map(|project| RemoteProject {
                    name: project.name,
                    path: project.path,
                })
                .collect(),
            attachments: about.attachments,
            blind: about.blind,
        })
    }

    /// Its chats, the latest first.
    pub fn chats(&self) -> Result<Vec<RemoteChat>, MobileError> {
        let chats = runtime()?.block_on(self.client.chats()).map_err(failed)?;
        Ok(chats
            .into_iter()
            .map(|chat| RemoteChat {
                id: chat.id,
                title: chat.title,
                project: chat.project,
                status: chat.status.into(),
            })
            .collect())
    }

    /// Sends a message: the next turn of `chat`, or a new chat in `project`
    /// (a path from `about`). `mode`: "chat", "ask", "agent" or "auto".
    /// `attachments` go with it, 16 MiB at most. `heard`: you said it, and
    /// hear the answer, so it's to be a short one. Gives the chat's id.
    pub fn send(
        &self,
        chat: Option<u64>,
        text: String,
        mode_name: String,
        project: Option<String>,
        attachments: Vec<RemoteAttachment>,
        heard: bool,
    ) -> Result<u64, MobileError> {
        let message = wire::Message {
            chat,
            text,
            mode: mode(&mode_name),
            project,
            attachments: attachments
                .into_iter()
                .map(|file| wire::Attachment {
                    name: file.name,
                    data: file.data,
                })
                .collect(),
            heard,
        };
        let sent = runtime()?
            .block_on(self.client.send(&message))
            .map_err(failed)?;
        Ok(sent.chat)
    }

    /// The chat from turn `have` (the turns you have; 0 for all of it). With
    /// the `revision` you have, it waits for news first, half a minute at
    /// most.
    pub fn view(
        &self,
        chat: u64,
        have: u64,
        revision: Option<u64>,
    ) -> Result<RemoteChatView, MobileError> {
        let have = usize::try_from(have).unwrap_or(usize::MAX);
        let seen = runtime()?
            .block_on(self.client.view(chat, have, revision))
            .map_err(failed)?;
        Ok(view(seen))
    }

    pub fn answer(&self, chat: u64, answer: RemoteAnswer) -> Result<(), MobileError> {
        let answer = match answer {
            RemoteAnswer::Yes => wire::Answer::Yes,
            RemoteAnswer::Always => wire::Answer::Always,
            RemoteAnswer::No => wire::Answer::No,
            RemoteAnswer::Words { text } => wire::Answer::Words(text),
            RemoteAnswer::Choice { choice } => wire::Answer::Choice(choice),
        };
        runtime()?
            .block_on(self.client.answer(chat, &answer))
            .map_err(failed)
    }

    pub fn stop(&self, chat: u64) -> Result<(), MobileError> {
        runtime()?.block_on(self.client.stop(chat)).map_err(failed)
    }

    /// What the chat changed in its sandbox, file by file.
    pub fn changes(&self, chat: u64) -> Result<RemoteChanges, MobileError> {
        let changes = runtime()?
            .block_on(self.client.changes(chat))
            .map_err(failed)?;
        Ok(RemoteChanges {
            files: changes
                .files
                .into_iter()
                .map(|file| RemoteFileDiff {
                    path: file.path,
                    kind: file.kind,
                    before: file.before,
                    after: file.after,
                    left_out: file.left_out,
                    kept: file.kept,
                })
                .collect(),
            can_settle: changes.can_settle,
            revision: changes.revision,
        })
    }

    /// Applies the chat's changes to its project, as Apply in the
    /// computer's window, which then shows that chat. With the `revision`
    /// you reviewed, only the parts in `files` (every changed file) that are
    /// kept, and nothing at all if the changes aren't those any more.
    pub fn apply(
        &self,
        chat: u64,
        revision: Option<String>,
        files: Vec<RemoteKept>,
    ) -> Result<(), MobileError> {
        let choices = revision.map(|revision| wire::Choices {
            revision,
            files: files
                .into_iter()
                .map(|file| wire::Kept {
                    path: file.path,
                    kept: file.kept,
                })
                .collect(),
        });
        runtime()?
            .block_on(self.client.apply(chat, choices.as_ref()))
            .map_err(failed)
    }

    /// Throws the chat's changes away. Ask first.
    pub fn discard(&self, chat: u64) -> Result<(), MobileError> {
        runtime()?
            .block_on(self.client.discard(chat))
            .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_link_names_its_computer_and_a_wrong_one_says_why() {
        let link = anvil_remote::Link {
            computer: "Rod's Mac".into(),
            hosts: vec!["192.168.1.20".into()],
            port: anvil_remote::PORT,
            fingerprint: "ab".repeat(32),
            code: "c0de".into(),
        };
        assert_eq!(remote_link_name(link.to_url()).unwrap(), "Rod's Mac");
        assert!(remote_link_name("https://example.com".into()).is_err());
    }

    #[test]
    fn what_you_attached_is_with_your_message() {
        let note = |text: &str| wire::Step {
            tool: "note".into(),
            verb: text.into(),
            rest: String::new(),
            meta: String::new(),
            detail: String::new(),
            state: wire::StepState::Done,
        };
        let sent = wire::Turn {
            you: "What do these say?".into(),
            attached: vec!["notes.txt".into()],
            text: String::new(),
            thinking: String::new(),
            steps: vec![
                note("Sent from your phone"),
                note("Attached notes.txt"),
                note("Attached importance to it"),
            ],
            outcome: None,
            note: None,
        };
        let said = |turn: wire::Turn| {
            let steps = super::turn(turn).steps.into_iter();
            steps.map(|step| step.verb).collect::<Vec<_>>()
        };
        assert_eq!(super::turn(sent.clone()).attached, ["notes.txt"]);
        let left = ["Sent from your phone", "Attached importance to it"];
        assert_eq!(said(sent.clone()), left);
        // An older computer says it only in the note, so that stays.
        let old = wire::Turn {
            attached: Vec::new(),
            ..sent
        };
        assert_eq!(said(old).len(), 3);
    }

    #[test]
    fn a_computer_that_isnt_there_says_so() {
        let computer = RemoteComputer {
            name: "Nowhere".into(),
            hosts: vec!["127.0.0.1".into()],
            port: 9,
            fingerprint: "ab".repeat(32),
            key: "key".into(),
        };
        let remote = Remote::new(computer.clone()).unwrap();
        assert_eq!(remote.computer(), computer);
        let error = remote.chats().unwrap_err().to_string();
        assert!(error.contains("Nowhere"), "{error}");
        // Too much isn't even tried.
        let file = |bytes: usize| RemoteAttachment {
            name: "a.txt".into(),
            data: vec![b'x'; bytes],
        };
        let send = |files| remote.send(None, "Hi".into(), "chat".into(), None, files, false);
        let error = send(vec![file(17 << 20)]).unwrap_err().to_string();
        assert!(error.contains("16 MiB"), "{error}");
        let error = send(vec![file(1)]).unwrap_err().to_string();
        assert!(error.contains("Nowhere"), "{error}");
    }
}
