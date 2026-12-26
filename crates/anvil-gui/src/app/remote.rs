//! Remote mode, on the computer: your phone's chats run here as the
//! window's own. They're in its list, they use its models, projects and
//! sandbox, and an approval can be answered from either.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anvil_agent::{Outcome, Wants};
use anvil_remote::protocol as wire;
use anvil_remote::{Call, Desk, Phone, Received, Server};
use anvil_setup::route::{Pick, sees};
use eframe::egui::{
    self, Align, Color32, ColorImage, Frame, Label, Layout, RichText, TextureHandle,
    TextureOptions, Ui, vec2,
};
use serde::{Deserialize, Serialize};

use super::dialogs::{modal, setting};
use super::{App, Mode, folder_name};
use crate::attachments::Attachments;
use crate::task::{Task, Turn};
use crate::thread::{About, CardState, Item, Status};
use crate::view::headline;
use crate::{models, theme, widgets};

/// How long a QR code is good for: the server's own limit, less a moment.
const QR_LIFE: Duration = Duration::from_secs(9 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Phones you paired may use Anvil here.
    pub on: bool,
    pub port: u16,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            on: false,
            port: anvil_remote::PORT,
        }
    }
}

/// The server while phones are allowed, and the pairing on screen.
pub(super) struct Remote {
    /// Where the certificate and the paired phones are kept.
    pub dir: PathBuf,
    server: Option<Server>,
    desk: Option<Desk>,
    /// Why it isn't listening, if it should be.
    pub problem: Option<String>,
    /// The QR code on screen.
    pairing: Option<Pairing>,
    /// This computer's name, as phones show it.
    pub computer: String,
}

struct Pairing {
    link: String,
    image: ColorImage,
    texture: Option<TextureHandle>,
    made: Instant,
    /// The phones there were: one more, and it paired.
    phones: usize,
}

impl Remote {
    pub fn new() -> Self {
        let dir = std::env::home_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join(".anvil")
            .join("remote");
        Self {
            dir,
            server: None,
            desk: None,
            problem: None,
            pairing: None,
            computer: computer_name(),
        }
    }

    #[cfg(test)]
    pub fn server(&self) -> Option<&Server> {
        self.server.as_ref()
    }

    /// The photos and files phones sent, a folder for each chat.
    pub fn received(&self) -> Received {
        Received::new(self.dir.join("received"))
    }

    /// A chat changed: phones waiting for news get it.
    pub fn changed(&self) {
        if let Some(desk) = &self.desk {
            desk.changed();
        }
    }
}

/// What phones call this computer: its name in System Settings on a Mac.
fn computer_name() -> String {
    let asked = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|name| !name.is_empty())
    };
    let name = if cfg!(target_os = "macos") {
        asked("scutil", &["--get", "ComputerName"])
    } else {
        None
    };
    name.or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| asked("hostname", &[]))
        .unwrap_or_else(|| "This computer".to_string())
}

/// A QR code as an image, four modules of white around it.
fn qr_image(text: &str) -> Option<ColorImage> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let (width, colors) = (code.width(), code.to_colors());
    let (scale, quiet) = (6, 4);
    let side = (width + 2 * quiet) * scale;
    let mut pixels = vec![Color32::WHITE; side * side];
    for (index, color) in colors.iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let (x, y) = (index % width + quiet, index / width + quiet);
        for dy in 0..scale {
            let row = (y * scale + dy) * side;
            for dx in 0..scale {
                pixels[row + x * scale + dx] = Color32::BLACK;
            }
        }
    }
    Some(ColorImage::new([side, side], pixels))
}

fn wire_mode(mode: wire::Mode) -> Mode {
    match mode {
        wire::Mode::Chat => Mode::Chat,
        wire::Mode::Ask => Mode::Ask,
        wire::Mode::Agent => Mode::Agent,
        wire::Mode::Auto => Mode::Auto,
    }
}

/// The largest file sent to a phone to review, before and after together.
const LARGEST_DIFF: usize = 512 << 10;

fn file_diff(file: crate::changes::FileChange) -> wire::FileDiff {
    let kind = match file.kind {
        anvil_sandbox::ChangeKind::Added => "added",
        anvil_sandbox::ChangeKind::Modified => "modified",
        anvil_sandbox::ChangeKind::Deleted => "deleted",
    };
    let left_out = file.binary || file.old.len() + file.new.len() > LARGEST_DIFF;
    let (before, after) = if left_out {
        (String::new(), String::new())
    } else {
        (file.old, file.new)
    };
    wire::FileDiff {
        kept: file.accepted,
        path: file.path,
        kind: kind.into(),
        before,
        after,
        left_out,
    }
}

fn status(task: &Task) -> wire::Status {
    match task.status() {
        Status::Running => wire::Status::Running,
        Status::NeedsYou => wire::Status::NeedsYou,
        Status::ReadyToReview => wire::Status::ReadyToReview,
        Status::Failed => wire::Status::Failed,
        Status::Done if matches!(task.thread.outcome, Some(Outcome::Cancelled)) => {
            wire::Status::Stopped
        }
        Status::Done => wire::Status::Done,
    }
}

fn step(tool: &str, verb: &str, rest: &str, detail: &str, state: wire::StepState) -> wire::Step {
    wire::Step {
        tool: tool.to_string(),
        verb: verb.to_string(),
        rest: rest.to_string(),
        meta: String::new(),
        detail: detail.to_string(),
        state,
    }
}

fn yes_no(title: &str, detail: &str, yes: &str, always: bool) -> wire::Waiting {
    wire::Waiting {
        asking: wire::Asking::YesNo,
        title: title.to_string(),
        detail: detail.to_string(),
        yes: yes.to_string(),
        always,
        choices: Vec::new(),
    }
}

/// An approval, worded as the window words it.
fn approval(what: &str, command: Option<&String>, about: &About) -> wire::Waiting {
    match about {
        About::Tool { title, plugin, .. } => {
            yes_no(&format!("Use {title} from {plugin}?"), what, "Use", true)
        }
        About::Memory => yes_no("Remember this about you?", what, "Remember", false),
        About::Plugin { name, description } => yes_no(
            &format!("Add the plugin {name} to Anvil?"),
            description,
            "Add",
            false,
        ),
        About::PluginPart { title, new, .. } => {
            yes_no(title, what, if *new { "Add" } else { "Change" }, false)
        }
        About::Flashcards { title, .. } => yes_no(title, what, "Add", false),
        About::WebSearch => yes_no("Search the web for this?", what, "Search", false),
        About::Page => yes_no("Open this page?", what, "Open", false),
        About::Project => match command {
            Some(command) => yes_no("Run this command?", command, "Run", true),
            None => yes_no("Allow this?", what, "Allow", false),
        },
    }
}

/// The chat as the phone shows its own: your message, then the answer.
pub(super) fn turns(task: &Task) -> (Vec<wire::Turn>, Option<wire::Waiting>) {
    let waiting_now = task.waiting();
    let mut turns: Vec<wire::Turn> = Vec::new();
    let mut waiting = None;
    let last = task.thread.items.len().saturating_sub(1);
    for (index, item) in task.thread.items.iter().enumerate() {
        if let Item::User(text) = item {
            let sent = task.turns.iter().find(|turn| turn.index == index);
            turns.push(wire::Turn {
                you: text.clone(),
                attached: sent.into_iter().flat_map(Turn::attached).collect(),
                text: String::new(),
                thinking: String::new(),
                steps: Vec::new(),
                outcome: None,
                note: None,
            });
            continue;
        }
        if turns.is_empty() {
            turns.push(wire::Turn {
                you: String::new(),
                attached: Vec::new(),
                text: String::new(),
                thinking: String::new(),
                steps: Vec::new(),
                outcome: None,
                note: None,
            });
        }
        let Some(turn) = turns.last_mut() else {
            continue;
        };
        use wire::StepState::{Done, Failed, Running, Waiting};
        match item {
            Item::User(_) => {}
            Item::Plan(steps) => {
                let mut plan = step("plan", "Plan", "", &steps.join("\n"), Done);
                plan.meta = match steps.len() {
                    1 => "1 step".into(),
                    n => format!("{n} steps"),
                };
                turn.steps.push(plan);
            }
            Item::Thinking { text, .. } => {
                if !turn.thinking.is_empty() {
                    turn.thinking.push_str("\n\n");
                }
                turn.thinking.push_str(text);
            }
            Item::Card(card) => {
                let words = headline(card);
                let detail = match words.error {
                    Some(error) if card.detail.is_empty() => error,
                    Some(error) => format!("{error}\n\n{}", card.detail),
                    None => card.detail.clone(),
                };
                let state = match card.state {
                    CardState::Running => Running,
                    CardState::Ok => Done,
                    CardState::Failed => Failed,
                };
                let mut shown = step(&card.tool, &words.verb, &words.rest, &detail, state);
                shown.meta = words.meta;
                turn.steps.push(shown);
            }
            Item::Check { passed, summary } => {
                let (verb, state) = if *passed {
                    ("Checks passed", Done)
                } else {
                    ("Checks failed", Failed)
                };
                turn.steps.push(step("check", verb, "", summary, state));
            }
            Item::Note(text) => turn.steps.push(step("note", text, "", "", Done)),
            Item::Approval {
                what,
                command,
                answer,
                about,
            } => {
                let short = match about {
                    About::Tool { title, .. } => title,
                    About::Plugin { name, .. } => name,
                    About::PluginPart { part, .. } => part,
                    About::Flashcards { cards, .. } => cards,
                    _ => command.as_ref().unwrap_or(what),
                };
                let short = format!("`{short}`");
                match answer {
                    None if waiting_now => {
                        turn.steps
                            .push(step("approval", "Wants", &short, what, Waiting));
                        waiting = Some(approval(what, command.as_ref(), about));
                    }
                    None => turn
                        .steps
                        .push(step("approval", "Not answered:", &short, "", Failed)),
                    Some(true) => {
                        turn.steps
                            .push(step("approval", "You allowed", &short, "", Done))
                    }
                    Some(false) => {
                        turn.steps
                            .push(step("approval", "You said no to", &short, "", Failed));
                    }
                }
            }
            Item::HookApproval { request, answer } => {
                let what = format!("{} · {}", request.plugin, request.command);
                match answer {
                    None if waiting_now => {
                        let plugin = &request.plugin;
                        let title = match request.wants {
                            Wants::Hook => format!("Allow {plugin} to run {}?", request.when),
                            Wants::Server => format!("Allow {plugin} to start this program?"),
                            Wants::Site => format!("Allow {plugin} to connect to this site?"),
                        };
                        waiting = Some(yes_no(&title, &request.command, "Allow", false));
                    }
                    Some(true) => turn.steps.push(step("hook", "Allowed", &what, "", Done)),
                    _ => turn.steps.push(step("hook", "Skipped", &what, "", Failed)),
                }
            }
            Item::Question { text, answer } => match answer {
                None if waiting_now => {
                    waiting = Some(wire::Waiting {
                        asking: wire::Asking::Words,
                        title: text.clone(),
                        detail: String::new(),
                        yes: "Answer".into(),
                        always: false,
                        choices: Vec::new(),
                    });
                }
                Some(answer) if !answer.is_empty() => {
                    let detail = format!("{text}\n\nYou said: {answer}");
                    turn.steps
                        .push(step("question", "It asked you", "", &detail, Done));
                }
                _ => turn
                    .steps
                    .push(step("question", "You didn't answer", "", text, Failed)),
            },
            Item::CloseModels { text, answer } => match answer {
                None if waiting_now => waiting = Some(yes_no(text, "", "Close it", false)),
                Some(true) => {
                    turn.steps
                        .push(step("note", "You approved closing the model", "", "", Done))
                }
                _ => turn
                    .steps
                    .push(step("note", "The model stayed open", "", "", Done)),
            },
            Item::Limit { text, answer } => match answer {
                None if waiting_now => waiting = Some(yes_no(text, "", "Keep going", false)),
                Some(true) => turn
                    .steps
                    .push(step("note", "You said to keep going", "", "", Done)),
                _ => turn
                    .steps
                    .push(step("note", "You said to stop", "", "", Done)),
            },
            Item::SwitchMode { answer } => match answer {
                None if index == last => {
                    waiting = Some(wire::Waiting {
                        asking: wire::Asking::Choice,
                        title: "Switch to Agent?".into(),
                        detail: "Chat only talks. Agent works in the project, and asks before it \
                                 runs a command. Auto doesn't ask for the commands you allow. \
                                 Your message is sent again for you."
                            .into(),
                        yes: "Agent".into(),
                        always: false,
                        choices: vec!["Agent".into(), "Auto".into(), "Chat".into()],
                    });
                }
                Some(mode) => {
                    let said = format!("You chose {}", mode.name());
                    turn.steps.push(step("note", &said, "", "", Done));
                }
                None => {}
            },
            Item::Reply(text) => {
                if !turn.text.is_empty() {
                    turn.text.push_str("\n\n");
                }
                turn.text.push_str(text);
            }
            Item::End { text, ok } => {
                turn.outcome = Some(
                    match (ok, text.as_str()) {
                        (true, _) => "done",
                        (false, "Stopped.") => "stopped",
                        (false, _) => "failed",
                    }
                    .to_string(),
                );
                turn.note = Some(text.clone());
            }
        }
    }
    (turns, waiting)
}

impl App {
    /// Starts or stops listening, as Settings says.
    pub(super) fn sync_remote(&mut self, ctx: &egui::Context) {
        if !self.prefs.remote.on {
            if self.remote.server.is_some() {
                self.remote.server = None;
                self.remote.desk = None;
                self.remote.pairing = None;
            }
            self.remote.problem = None;
            return;
        }
        if self.remote.server.is_some() || self.remote.problem.is_some() {
            return;
        }
        let wake = ctx.clone();
        match Server::start(
            &self.remote.dir,
            self.prefs.remote.port,
            &self.remote.computer,
            move || wake.request_repaint(),
            &self.handle,
        ) {
            Ok((server, desk)) => {
                self.remote.server = Some(server);
                self.remote.desk = Some(desk);
            }
            Err(error) => self.remote.problem = Some(error.to_string()),
        }
    }

    /// Answers what the phones asked since the last frame.
    pub(super) fn serve_remote(&mut self, ctx: &egui::Context) {
        let mut calls = Vec::new();
        if let Some(desk) = &mut self.remote.desk {
            while let Some(call) = desk.take() {
                calls.push(call);
            }
        }
        if calls.is_empty() {
            return;
        }
        for call in calls {
            match call {
                Call::About(reply) => {
                    let _ = reply.send(self.remote_about());
                }
                Call::Chats(reply) => {
                    let _ = reply.send(self.remote_chats());
                }
                Call::Send(message, reply) => {
                    let _ = reply.send(self.remote_send(message, ctx));
                }
                Call::View { chat, have, reply } => {
                    let task = self.chat_for_phone(chat).map(|index| &self.tasks[index]);
                    let _ = reply.send(task.map(|task| self.remote_view(task, have)));
                }
                Call::Answer {
                    chat,
                    answer,
                    reply,
                } => {
                    let _ = reply.send(self.remote_answer(chat, answer, ctx));
                }
                Call::Changes { chat, reply } => self.remote_changes(chat, reply),
                Call::Apply {
                    chat,
                    choices: Some(choices),
                    reply,
                } => self.remote_apply(chat, choices, reply),
                Call::Apply { chat, reply, .. } => {
                    let _ = reply.send(self.remote_settle(chat, true));
                }
                Call::Discard { chat, reply } => {
                    let _ = reply.send(self.remote_settle(chat, false));
                }
                Call::Stop { chat, reply } => {
                    let index = self.chat_for_phone(chat);
                    let stopped = match index.map(|index| &mut self.tasks[index]) {
                        Some(task) if task.running() => {
                            task.stop();
                            Ok(())
                        }
                        Some(_) => Err("It isn't running.".to_string()),
                        None => Err("That chat isn't on the computer any more.".to_string()),
                    };
                    let _ = reply.send(stopped);
                }
            }
        }
        self.remote.changed();
        ctx.request_repaint();
    }

    /// Without Developer mode the window shows only the assistant's chats,
    /// and so does the phone.
    fn phone_sees(&self, task: &Task) -> bool {
        self.prefs.developer || task.project == self.own
    }

    fn chat_for_phone(&self, chat: u64) -> Option<usize> {
        self.tasks
            .iter()
            .position(|task| task.id == chat && self.phone_sees(task))
    }

    fn remote_about(&self) -> wire::About {
        let projects = self
            .prefs
            .projects
            .iter()
            .filter(|project| **project != self.own && project.is_dir())
            .map(|project| wire::Project {
                name: folder_name(project),
                path: project.display().to_string(),
            })
            .collect();
        wire::About {
            protocol: wire::VERSION,
            computer: self.remote.computer.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            developer: self.prefs.developer,
            model: self
                .config
                .as_ref()
                .map(|_| self.prefs.profile.clone().unwrap_or_else(|| "Auto".into())),
            projects: if self.prefs.developer {
                projects
            } else {
                Vec::new()
            },
            // The server adds where it can be reached.
            hosts: Vec::new(),
            attachments: true,
            blind: self.blind(Mode::Chat).is_some() && self.blind(Mode::Agent).is_some(),
        }
    }

    fn project_name(&self, project: &Path) -> String {
        if project == self.own {
            String::new()
        } else {
            folder_name(project)
        }
    }

    fn remote_chats(&self) -> Vec<wire::ChatSummary> {
        self.tasks
            .iter()
            .rev()
            .filter(|task| self.phone_sees(task))
            .map(|task| wire::ChatSummary {
                id: task.id,
                title: task.title.clone(),
                project: self.project_name(&task.project),
                status: status(task),
            })
            .collect()
    }

    fn remote_view(&self, task: &Task, have: usize) -> wire::ChatView {
        let (turns, waiting) = turns(task);
        let status = status(task);
        let changed = task.thread.changed.clone();
        let mut hasher = DefaultHasher::new();
        serde_json::to_string(&(&turns, &waiting, status, &changed, &task.title))
            .unwrap_or_default()
            .hash(&mut hasher);
        let total = turns.len();
        let from = have.saturating_sub(1).min(total);
        wire::ChatView {
            id: task.id,
            title: task.title.clone(),
            project: self.project_name(&task.project),
            status,
            from,
            turns: turns[from..].to_vec(),
            total,
            waiting,
            changed,
            settled: task.settled,
            revision: hasher.finish(),
        }
    }

    /// What the chat changed, read from its sandbox in the background and
    /// sent from there.
    fn remote_changes(&self, chat: u64, reply: anvil_remote::Reply<Result<wire::Changes, String>>) {
        let Some(task) = self.chat_for_phone(chat).map(|index| &self.tasks[index]) else {
            let _ = reply.send(Err("That chat isn't on the computer any more.".into()));
            return;
        };
        let Some(sandbox) = task.sandbox.clone().filter(|_| !task.settled) else {
            let _ = reply.send(Ok(wire::Changes {
                files: Vec::new(),
                can_settle: false,
                revision: None,
            }));
            return;
        };
        let can_settle = !task.running();
        // What you rejected in the window is rejected on the phone too.
        let before = task.review.files.clone();
        self.handle.spawn_blocking(move || {
            let changes = crate::changes::changed_files(&sandbox, &before)
                .map(|(revision, files)| wire::Changes {
                    files: files.into_iter().map(file_diff).collect(),
                    can_settle,
                    revision: Some(revision),
                })
                .map_err(|error| format!("Its changes can't be read: {error}"));
            let _ = reply.send(changes);
        });
    }

    /// Applies the parts a phone kept. The phone hears once it's done, or why
    /// it isn't.
    fn remote_apply(
        &mut self,
        chat: u64,
        choices: wire::Choices,
        reply: anvil_remote::Reply<Result<(), String>>,
    ) {
        let index = match self.ready_to_settle(chat) {
            Ok(index) => index,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let refused = if !choices.files.iter().any(|file| file.kept.contains(&true)) {
            Some("You rejected every change: discard them instead.")
        } else if !self.unsaved_here(false).is_empty() {
            Some("There are unsaved edits on the computer: save or close them there first.")
        } else if self.tasks[index].review.unsettled() {
            Some("Anvil is still busy with its changes: try again in a moment.")
        } else {
            None
        };
        if let Some(why) = refused {
            let _ = reply.send(Err(why.into()));
            return;
        }
        let (handle, servers) = (self.handle.clone(), self.servers.clone());
        let task = &mut self.tasks[index];
        let Some(sandbox) = &task.sandbox else {
            return;
        };
        let files = choices.files.into_iter();
        let chosen = files.map(|file| (file.path, file.kept)).collect();
        let done = move |result| {
            let _ = reply.send(result);
        };
        task.review
            .apply_chosen(sandbox, &servers, &handle, (choices.revision, chosen), done);
    }

    /// The chat, shown in the window, if its changes can be applied or
    /// discarded now; otherwise why not. What happens is seen there too.
    fn ready_to_settle(&mut self, chat: u64) -> Result<usize, String> {
        let index = self
            .chat_for_phone(chat)
            .ok_or("That chat isn't on the computer any more.")?;
        let task = &self.tasks[index];
        if task.settled {
            return Err("Its changes were applied or discarded already.".into());
        }
        if task.sandbox.is_none() {
            return Err("It changed nothing to apply.".into());
        }
        if task.running() {
            return Err("It's still working: wait until it's done.".into());
        }
        if task.review.busy() {
            return Err("Anvil is still busy with its changes: try again in a moment.".into());
        }
        if self.ask.is_some() || self.restore.is_some() {
            return Err("Anvil on the computer is asking something: answer it there first.".into());
        }
        if !self.select_chat(index) {
            return Err("Its project can't be opened on the computer.".into());
        }
        Ok(index)
    }

    /// Applies or discards the chat's changes as the window's buttons do:
    /// anything the window has to ask (unsaved edits) is asked there.
    fn remote_settle(&mut self, chat: u64, apply: bool) -> Result<(), String> {
        self.ready_to_settle(chat)?;
        if apply {
            self.apply();
            if self.ask.is_some() {
                return Err(
                    "There are unsaved edits on the computer: answer there whether to keep them."
                        .into(),
                );
            }
        } else {
            self.review(crate::changes::Request::Discard);
        }
        Ok(())
    }

    /// Where a phone's new chat works.
    fn remote_project(&self, path: Option<&str>) -> Result<PathBuf, String> {
        let own = || {
            self.own_folder()
                .ok_or_else(|| "Anvil couldn't make its folder on the computer.".to_string())
        };
        if !self.prefs.developer {
            return own();
        }
        match path {
            None => match self
                .prefs
                .project
                .clone()
                .filter(|project| project.is_dir())
            {
                Some(project) => Ok(project),
                None => own(),
            },
            Some(path) => {
                let path = PathBuf::from(path);
                let known = path == self.own || self.prefs.projects.contains(&path);
                if known && path.is_dir() {
                    Ok(path)
                } else {
                    Err("That project isn't open on the computer: open it there first.".into())
                }
            }
        }
    }

    /// The model a message in `mode` would go to, if it can't see pictures.
    /// None if one that can would get it (`anvil_setup::route::prepare`
    /// chooses so), or if Anvil can't tell.
    fn blind(&self, mode: Mode) -> Option<String> {
        let (config, _) = self.config.as_ref()?;
        let cant = |name: &str| sees(config, name) == Some(false);
        let chosen = models::pick(config, self.prefs.profile.as_deref());
        let (first, other) = match (chosen, self.roles()) {
            (Pick::Profile(name), _) => return cant(&name).then_some(name),
            (_, None) => {
                let name = config.profile.clone();
                return cant(&name).then_some(name);
            }
            (_, Some(roles)) if mode == Mode::Chat || !self.prefs.developer => {
                (roles.everyday, roles.coding)
            }
            (_, Some(roles)) => (roles.coding, roles.everyday),
        };
        (cant(&first) && sees(config, &other) != Some(true)).then_some(first)
    }

    /// A phone's message: a new chat, or the next turn of one. What comes
    /// with it is kept in a folder of the chat's, and then it's a message
    /// with files like any other.
    fn remote_send(
        &mut self,
        message: wire::Message,
        ctx: &egui::Context,
    ) -> Result<wire::Sent, String> {
        if message.attachments.is_empty() {
            return self.remote_start(&message, Vec::new(), None, ctx);
        }
        let received = self.remote.received();
        let chat = message.chat.and_then(|id| self.chat_for_phone(id));
        let folder = chat.and_then(|index| self.tasks[index].received.as_deref());
        let (folder, files) = received
            .keep(folder, &message.attachments)
            .map_err(|error| format!("The computer couldn't keep what you sent: {error}"))?;
        let started = self.remote_start(&message, files.clone(), Some(folder), ctx);
        if started.is_err() {
            received.take_back(&files);
        }
        started
    }

    /// The demo's chats aren't kept when it closes: nor is what a phone sent
    /// to them.
    pub(super) fn forget_demo_files(&self) {
        let folders = self.tasks.iter().filter_map(|task| task.received.as_ref());
        for folder in folders.filter(|_| self.demo) {
            self.remote.received().forget(folder);
        }
    }

    /// Starts a phone's message with `files`, as one typed here would. What
    /// a phone sent to the chat is in `received`.
    fn remote_start(
        &mut self,
        message: &wire::Message,
        files: Vec<PathBuf>,
        received: Option<String>,
        ctx: &egui::Context,
    ) -> Result<wire::Sent, String> {
        let text = message.text.trim().to_string();
        if text.is_empty() {
            return Err("Say something first.".into());
        }
        if self.tasks.iter().any(Task::running) {
            return Err(
                "Anvil is working on another chat on the computer: wait for it, or stop it.".into(),
            );
        }
        if self.models.as_ref().is_some_and(super::Models::busy) {
            return Err(
                "A model is loading or closing on the computer: try again in a moment.".into(),
            );
        }
        let prior = match message.chat {
            Some(id) => Some(
                self.chat_for_phone(id)
                    .ok_or("That chat isn't on the computer any more.")?,
            ),
            None => None,
        };
        if let Some(index) = prior
            && self.tasks[index].review.unsettled()
        {
            return Err(
                "Its changes are being saved on the computer: try again in a moment.".into(),
            );
        }
        let project = match prior {
            Some(index) => self.tasks[index].project.clone(),
            None => self.remote_project(message.project.as_deref())?,
        };
        let mode = wire_mode(message.mode);
        if !files.is_empty() {
            let attached = Attachments::read(&files).map_err(|error| format!("{error:#}"))?;
            if !attached.images.is_empty()
                && let Some(model) = self.blind(mode)
            {
                return Err(format!(
                    "{model} on the computer can't see pictures. Choose a model there that can \
                     (Settings → Models says “Sees pictures”), or send this without the picture."
                ));
            }
        }
        let mut turn = Turn {
            files,
            by_hand: prior
                .map(|index| self.tasks[index].by_hand.clone())
                .unwrap_or_default(),
            heard: message.heard,
            ..Turn::default()
        };
        let mut task = if self.demo {
            let mut task = Task::start(&text, project, None, crate::demo::play, &self.handle, ctx);
            task.demo = true;
            task
        } else {
            self.start_agent(&text, project, ctx, &mut turn, prior, mode)
                .map_err(|error| format!("{error:#}"))?
        };
        task.thread
            .items
            .push(Item::Note("Sent from your phone".into()));
        task.thread.items.extend(turn.attached_notes());
        task.received = received;
        let previous = prior.and_then(|index| self.tasks.get_mut(index));
        task.append_turn(previous, turn);
        let id = task.id;
        match prior {
            Some(index) => self.tasks[index] = task,
            None => self.tasks.push(task),
        }
        Ok(wire::Sent { chat: id })
    }

    fn remote_answer(
        &mut self,
        chat: u64,
        answer: wire::Answer,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let index = self
            .chat_for_phone(chat)
            .ok_or("That chat isn't on the computer any more.")?;
        // Chat couldn't do it: which mode should?
        if let Some(Item::SwitchMode { answer: None }) = self.tasks[index].thread.items.last() {
            let wire::Answer::Choice(choice) = answer else {
                return Err("Choose a mode.".into());
            };
            let mode = match choice.as_str() {
                "Agent" => wire::Mode::Agent,
                "Auto" => wire::Mode::Auto,
                _ => wire::Mode::Chat,
            };
            let task = &mut self.tasks[index];
            // What you attached goes again too.
            let files = task.turns.last().map(|turn| turn.files.clone());
            let heard = task.turns.last().is_some_and(|turn| turn.heard);
            let asked = task.thread.items.iter().rev().find_map(|item| match item {
                Item::User(text) => Some(text.clone()),
                _ => None,
            });
            if let Some(Item::SwitchMode { answer }) = task.thread.items.last_mut() {
                *answer = Some(wire_mode(mode));
            }
            if let (Some(asked), false) = (asked, mode == wire::Mode::Chat) {
                let again = wire::Message {
                    chat: Some(chat),
                    text: asked,
                    mode,
                    project: None,
                    attachments: Vec::new(),
                    heard,
                };
                self.remote_start(&again, files.unwrap_or_default(), None, ctx)?;
            }
            return Ok(());
        }
        let task = &mut self.tasks[index];
        let words = match task.asks_for_words() {
            None => return Err("It isn't waiting for an answer any more.".into()),
            Some(words) => words,
        };
        match (words, &answer) {
            (true, wire::Answer::Words(text)) => task.answer_with(text),
            (true, wire::Answer::No) => task.answer_with(""),
            (true, _) => return Err("It asked you something: answer in words.".into()),
            (false, wire::Answer::Yes | wire::Answer::No | wire::Answer::Always) => {
                let yes = !matches!(answer, wire::Answer::No);
                if let Some(request) = task.pending_hook() {
                    self.prefs.plugins.remember(request, yes);
                }
                if matches!(answer, wire::Answer::Always) {
                    let asked = task.thread.items.iter().rev().find_map(|item| match item {
                        Item::Approval {
                            answer: None,
                            command,
                            about,
                            ..
                        } => Some((command.clone(), about.clone())),
                        _ => None,
                    });
                    match asked {
                        Some((Some(command), _)) if !self.prefs.always.contains(&command) => {
                            self.prefs.always.push(command);
                        }
                        Some((_, About::Tool { key, .. })) => {
                            self.prefs.plugins.tools.insert(key);
                        }
                        _ => {}
                    }
                }
                task.decide(yes);
            }
            (false, _) => return Err("It asks for a yes or a no.".into()),
        }
        Ok(())
    }

    /// Settings: phones, and pairing one.
    pub(super) fn remote_settings(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        widgets::section(ui, "Your phone");
        ui.add_space(6.0);
        let help =
            "Chat with this computer's models, and work in its projects, from Anvil on your phone";
        setting(ui, "Use Anvil from your phone", help, |ui| {
            widgets::switch(ui, &mut self.prefs.remote.on, "Use Anvil from your phone");
        });
        if !self.prefs.remote.on {
            return;
        }
        if let Some(problem) = &self.remote.problem {
            let text = RichText::new(problem).size(12.5).color(t.bad);
            ui.add(Label::new(text).wrap());
        }
        let Some(server) = &self.remote.server else {
            return;
        };
        let phones = server.phones();
        let mut forget = None;
        for phone in &phones {
            setting(ui, &phone.name, "Paired", |ui| {
                if ui.button("Forget").clicked() {
                    forget = Some(phone.clone());
                }
            });
        }
        let help = format!(
            "Then your phone finds this computer at home, or anywhere over Tailscale (port {}).",
            server.port()
        );
        let mut pair = false;
        setting(ui, "Pair a phone", &help, |ui| {
            pair = ui.button("Show QR code…").clicked();
        });
        if let Some(phone) = forget {
            self.forget_phone(&phone);
        }
        if pair {
            self.show_pairing(ui.ctx());
        }
    }

    fn forget_phone(&mut self, phone: &Phone) {
        if let Some(server) = &self.remote.server
            && let Err(error) = server.forget(phone)
        {
            self.error = Some(error.to_string());
        }
    }

    pub(super) fn show_pairing(&mut self, ctx: &egui::Context) {
        let Some(server) = &self.remote.server else {
            return;
        };
        match server.pairing() {
            Ok(link) => {
                let link = link.to_url();
                let Some(image) = qr_image(&link) else {
                    self.error = Some("The QR code couldn't be made.".into());
                    return;
                };
                self.remote.pairing = Some(Pairing {
                    link,
                    image,
                    texture: None,
                    made: Instant::now(),
                    phones: server.phones().len(),
                });
                self.settings_open = false;
                ctx.request_repaint();
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// The QR code, until a phone pairs or you close it.
    pub(super) fn pairing_dialog(&mut self, ctx: &egui::Context) {
        let Some(server) = &self.remote.server else {
            self.remote.pairing = None;
            return;
        };
        let phones = server.phones();
        let Some(pairing) = &mut self.remote.pairing else {
            return;
        };
        let paired = (phones.len() > pairing.phones)
            .then(|| phones.last().cloned())
            .flatten();
        let old = pairing.made.elapsed() > QR_LIFE;
        let texture = pairing
            .texture
            .get_or_insert_with(|| {
                ctx.load_texture("pairing", pairing.image.clone(), TextureOptions::NEAREST)
            })
            .clone();
        let link = pairing.link.clone();
        let (mut close, mut again) = (false, false);
        let shown = modal(ctx, "pair a phone", None).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(420.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.label(theme::semibold("Pair a phone").size(16.0));
                ui.add_space(6.0);
                let words = match &paired {
                    Some(phone) => format!(
                        "{} is paired. It can use Anvil here while this switch is on in Settings.",
                        phone.name
                    ),
                    None => "Scan this with your iPhone's camera, or in Anvil on your phone: Your \
                             computer, Pair. It works once, for ten minutes."
                        .to_string(),
                };
                ui.add(Label::new(RichText::new(words).size(13.0).color(t.text_2)).wrap());
                ui.add_space(14.0);
                if paired.is_none() {
                    ui.vertical_centered(|ui| {
                        if old {
                            ui.label(RichText::new("This code ran out.").color(t.text_3));
                            again = ui.button("Show a new one").clicked();
                        } else {
                            ui.add(
                                egui::Image::new(&texture).fit_to_exact_size(vec2(240.0, 240.0)),
                            );
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Copy the link").clicked() {
                            ui.ctx().copy_text(link.clone());
                        }
                        let hint = "To paste on the phone instead of scanning";
                        ui.label(RichText::new(hint).size(12.0).color(t.text_3));
                    });
                }
                ui.add_space(16.0);
                let size = vec2(ui.available_width(), 30.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    close = widgets::primary_button(
                        ui,
                        if paired.is_some() { "Done" } else { "Close" },
                    )
                    .clicked();
                });
            });
        });
        if paired.is_none() && !old {
            // It closes by itself once the phone has paired.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if again {
            self.show_pairing(ctx);
        } else if close || shown.should_close() {
            if let Some(server) = &self.remote.server {
                server.end_pairing();
            }
            self.remote.pairing = None;
        }
    }
}
