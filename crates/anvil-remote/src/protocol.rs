//! What the phone and the computer say to each other, as JSON. A chat comes
//! in the shape the phone's own chats have: your message, then Anvil's answer
//! with its steps, thinking and how it ended.

use serde::{Deserialize, Serialize};

pub use crate::attachments::Attachment;

/// This version of the protocol. A phone or computer that speaks another one
/// says so instead of misreading the other.
pub const VERSION: u32 = 1;

/// The computer, as the phone shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub protocol: u32,
    /// Such as "Rod's MacBook Pro".
    pub computer: String,
    /// Anvil's version there.
    pub version: String,
    /// Developer mode is on there: Ask, Agent and projects. Without it, chats
    /// are with the everyday assistant.
    pub developer: bool,
    /// The model it chats with, if one is set up.
    pub model: Option<String>,
    /// Its projects, the latest first.
    pub projects: Vec<Project>,
    /// Where it can be reached now: its addresses on your networks, its name
    /// on Tailscale if it has one, and a name it answers to on the local
    /// network whatever its address (`server::local_name`). The phone keeps them for when an address
    /// changes. Empty from an older Anvil.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// It takes photos and files with a message ([`Message::attachments`]).
    /// False from an older Anvil, which would leave them out without a word:
    /// `Client::send` doesn't send them there.
    #[serde(default)]
    pub attachments: bool,
    /// The model it chats with can't see pictures, so it refuses them.
    #[serde(default)]
    pub blind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    /// Where it is on the computer.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    /// It waits for your answer.
    NeedsYou,
    /// It changed files, for you to review.
    ReadyToReview,
    Done,
    Stopped,
    Failed,
}

/// One chat in the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSummary {
    pub id: u64,
    pub title: String,
    /// The project's name; empty for the everyday assistant's.
    pub project: String,
    pub status: Status,
}

/// As on the computer: Chat talks; Ask reads the project; Agent changes it;
/// Auto picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Chat,
    Ask,
    Agent,
    Auto,
}

/// A message from the phone: a new chat, or the next turn of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The chat it continues; None for a new one.
    pub chat: Option<u64>,
    pub text: String,
    pub mode: Mode,
    /// Where to work, as `Project::path`; None for the one open there.
    pub project: Option<String>,
    /// Photos and files that go with it. None from an older phone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// You said it in a conversation, and hear the answer: a short one, to
    /// listen to. An older Anvil ignores it, and answers as usual.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub chat: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Running,
    /// It waits for your yes.
    Waiting,
    Done,
    Failed,
}

/// One step of an answer: "Read `src/lib.rs`", and what came of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// "read_file", "run_command", "plan", "note", a plugin's tool.
    pub tool: String,
    /// "Read", "Ran", "Wants to run".
    pub verb: String,
    /// What, with `code` between backticks.
    pub rest: String,
    /// For the right: "lines 1-9 of 9", "exit 0 · 2.1 s".
    pub meta: String,
    /// The result in full, to open.
    pub detail: String,
    pub state: StepState,
}

/// Your message and Anvil's answer to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub you: String,
    /// The names of the files that went with your message. Empty from an
    /// older Anvil, which only has a "note" step for each.
    #[serde(default)]
    pub attached: Vec<String>,
    /// The answer in words, as it's written.
    pub text: String,
    pub thinking: String,
    pub steps: Vec<Step>,
    /// How it ended: "done", "stopped" or "failed"; None while it works.
    pub outcome: Option<String>,
    /// Why it failed or stopped, if it says.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asking {
    /// Yes or no: run this command, edit this file, go on after the limit.
    YesNo,
    /// Words: the model asks you something.
    Words,
    /// One of `choices`.
    Choice,
}

/// What the chat waits for you to say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub asking: Asking,
    /// "Run `cargo test`?"
    pub title: String,
    pub detail: String,
    /// The yes button's word: "Run", "Edit", "Keep going".
    pub yes: String,
    /// "Always allow" means something here: a command or a plugin's tool.
    pub always: bool,
    pub choices: Vec<String>,
}

/// A chat as it is now. `turns` are the chat's from `from` on: the phone
/// asks from the turns it has, and the last of those may have grown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatView {
    pub id: u64,
    pub title: String,
    pub project: String,
    pub status: Status,
    pub from: usize,
    pub turns: Vec<Turn>,
    /// How many turns there are in all.
    pub total: usize,
    pub waiting: Option<Waiting>,
    /// Files it changed, to review ([`Changes`]).
    pub changed: Vec<String>,
    /// Its changes were applied or discarded: nothing is left to review.
    #[serde(default)]
    pub settled: bool,
    /// Changes when anything in the chat does: the phone waits for a new one.
    pub revision: u64,
}

/// What a chat changed in its sandbox, to review before it reaches the
/// project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub files: Vec<FileDiff>,
    /// Whether Apply and Discard can be done now: not while it runs, nor once
    /// it was settled.
    pub can_settle: bool,
    /// Which state of the sandbox `files` shows: [`Choices`] name it. None
    /// from an Anvil that applies all or nothing. It would ignore choices
    /// and apply everything, so don't offer them then.
    #[serde(default)]
    pub revision: Option<String>,
}

/// What to apply of a chat's changes, as reviewed on the phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    /// [`Changes::revision`]. If the sandbox changed since, nothing is
    /// applied: you haven't seen what's there now.
    pub revision: String,
    /// Every changed file.
    pub files: Vec<Kept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
    /// As [`FileDiff::kept`], with your choices.
    pub kept: Vec<bool>,
}

/// One changed file: as it was, and as the chat left it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// From the project's top folder.
    pub path: String,
    /// "added", "modified" or "deleted".
    pub kind: String,
    /// Empty for an added file.
    pub before: String,
    /// Empty for a deleted file.
    pub after: String,
    /// Not text, or too large to send: only its name.
    pub left_out: bool,
    /// Whether each part of the change is kept, as chosen in the window so
    /// far: one per hunk (3 lines around each), or one for a file without
    /// any. Empty from an older Anvil.
    #[serde(default)]
    pub kept: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Yes,
    /// Yes, and don't ask again for this command or tool.
    Always,
    No,
    Words(String),
    Choice(String),
}

/// The phone's first words, with the one-time code from the QR code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub code: String,
    /// Such as "Rod's iPhone": the computer lists it.
    pub phone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    /// What the phone signs in with from now on.
    pub key: String,
    pub computer: String,
}

/// What went wrong, in words to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub error: String,
}
