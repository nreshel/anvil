//! The Files and Setup tabs: a folder's files on the left, the ones you have
//! open on the right.
//!
//! Each place has its own [`Desk`]: your project, each chat's sandbox, and
//! what Anvil reads in a project (Setup). A desk outlives a switch to another
//! chat, so text you haven't saved is still there when you come back.
//!
//! Your edits and the agent's never mix: while it works in a folder, the
//! files there are read-only, and what you save in a sandbox becomes a
//! snapshot of its own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anvil_sandbox::ChangeKind;
use eframe::egui::{
    self, Align, CentralPanel, Frame, Id, Key, Label, Layout, Margin, RichText, ScrollArea,
    TextEdit, Ui,
};
use tokio::runtime::Handle;
use tokio::sync::oneshot::{self, error::TryRecvError};

use super::workspace::{Panel, hint};
use super::{App, Ask, suggest};
use crate::changes::FileChange;
use crate::editor::{self, Document, News, Saved};
use crate::palette::keys;
use crate::theme;
use crate::tree::{self, Entry, Row, Tree};
use crate::widgets::{self, Icon, Tone};

/// A panel narrower than this shows the tree or the code, not both.
const BOTH: f32 = 540.0;
/// How often an open desk looks at the disk again.
const LOOK: Duration = Duration::from_secs(2);

/// What Anvil reads in a project, and what a new one starts from.
const SETUP: [(&str, &str, &str); 4] = [
    (
        "AGENTS.md",
        "# Project instructions\n\n",
        "Instructions: how you want work done in this project",
    ),
    (
        ".codex/rules/default.rules",
        "# Example: ask before pushing\nprefix_rule(pattern = [\"git\", \"push\"], decision = \"prompt\")\n",
        "Rules: which commands may run, ask first, or never run",
    ),
    (
        ".codex/hooks.json",
        "{\n  \"hooks\": {\n    \"PreToolUse\": [],\n    \"PostToolUse\": []\n  }\n}\n",
        "Hooks: your own commands around the agent's tools",
    ),
    (
        ".codex/config.toml",
        "# Anvil reads [hooks] and project instructions.\n",
        "Settings: hooks and where the instructions are",
    ),
];

/// The "Go to file" field, to give it the focus.
pub(super) fn find_id() -> Id {
    Id::unique("go to file")
}

/// A place whose files you look at, and the ones you have open there.
#[derive(Default)]
pub(super) struct Desk {
    pub root: PathBuf,
    pub project: PathBuf,
    /// Lists what Anvil reads, not the folders.
    pub setup: bool,
    pub open: Vec<Document>,
    pub current: Option<PathBuf>,
    tree: Tree,
    /// What you typed in "Go to file", and the result the arrows are on.
    pub find: String,
    picked: usize,
    all: Option<Vec<String>>,
    /// In a narrow panel: the tree is in front of the code.
    pub tree_over: bool,
    outline_shut: bool,
    skill: String,
    reads: Vec<(PathBuf, bool)>,
    pub notice: Option<String>,
    job: Option<oneshot::Receiver<Look>>,
    looked: Option<Instant>,
    /// Look at the disk again without waiting for [`LOOK`].
    pub stale: bool,
    want_all: bool,
    /// When it was last shown: a new desk starts from the latest one.
    used: Option<Instant>,
}

/// What's on the disk, read in the background.
struct Look {
    folders: Vec<(PathBuf, Option<Vec<Entry>>)>,
    /// With the version of the document the text was read for.
    texts: Vec<(PathBuf, u64, Option<String>)>,
    all: Option<Vec<String>>,
    reads: Vec<(PathBuf, bool)>,
}

/// What the desk needs to know about the rest of the window.
struct Place<'a> {
    /// A chat's sandbox, not your project.
    sandbox: bool,
    /// Why the files can't be edited now.
    locked: Option<&'static str>,
    /// What the chat changed, by path.
    changes: HashMap<PathBuf, &'a FileChange>,
}

/// What a click asks of the app.
enum Act {
    Save(PathBuf),
    Close(PathBuf),
    Attach(PathBuf),
    SeeChanges(PathBuf),
}

impl Desk {
    /// `from`: the desk you were on, whose open files and folders this one
    /// starts with.
    fn new(root: &Path, project: &Path, setup: bool, from: Option<&Self>) -> Self {
        let mut desk = Self {
            root: root.to_path_buf(),
            project: project.to_path_buf(),
            setup,
            stale: true,
            ..Self::default()
        };
        if let Some(from) = from {
            let here = |path: &PathBuf| Some(root.join(path.strip_prefix(&from.root).ok()?));
            desk.tree.open = from.tree.open.iter().filter_map(here).collect();
            desk.tree_over = from.tree_over;
            desk.outline_shut = from.outline_shut;
            desk.take_tabs(from);
        }
        desk
    }

    /// Opens the files that are open in `from`, where they exist here too.
    fn take_tabs(&mut self, from: &Self) {
        for theirs in &from.open {
            let Ok(relative) = theirs.path.strip_prefix(&from.root) else {
                continue;
            };
            let path = self.root.join(relative);
            if self.document(&path).is_none()
                && let Ok(mut document) = Document::open(path, None)
            {
                document.go_to_quietly(theirs.line);
                self.open.push(document);
            }
        }
        let current = from.current.as_ref();
        let current = current
            .and_then(|path| path.strip_prefix(&from.root).ok())
            .map(|relative| self.root.join(relative))
            .filter(|path| self.document(path).is_some());
        if current.is_some() {
            self.current = current;
        }
    }

    /// Whether this desk shows the folder `files`, or with `setup` what's read
    /// in `reads`.
    fn is_at(&self, files: &Option<PathBuf>, reads: &Option<PathBuf>, setup: bool) -> bool {
        let place = if self.setup { reads } else { files };
        (setup || !self.setup) && place.as_ref() == Some(&self.root)
    }

    pub fn document(&mut self, path: &Path) -> Option<&mut Document> {
        self.open.iter_mut().find(|open| open.path == path)
    }

    pub fn current(&mut self) -> Option<&mut Document> {
        let path = self.current.clone()?;
        self.document(&path)
    }

    /// Shows a file, in a new tab unless it's open already.
    pub fn show_file(&mut self, path: &Path, template: Option<&str>) {
        self.notice = None;
        if self.document(path).is_none() {
            match Document::open(path.to_path_buf(), template) {
                Ok(document) => self.open.push(document),
                Err(error) => {
                    self.notice = Some(format!("{}: {error:#}", name(path)));
                    return;
                }
            }
        }
        self.tree.reveal(&self.root, path);
        self.current = Some(path.to_path_buf());
        self.tree_over = false;
        self.stale = true;
    }

    /// Closes a tab; the one next to it comes to the front.
    pub fn close(&mut self, path: &Path) {
        let Some(at) = self.open.iter().position(|open| open.path == path) else {
            return;
        };
        self.open.remove(at);
        if self.current.as_deref() == Some(path) {
            let next = self.open.get(at).or_else(|| self.open.last());
            self.current = next.map(|open| open.path.clone());
        }
    }

    /// Reads the folders and the open files again, in the background.
    fn look(&mut self, runtime: &Handle, ctx: &egui::Context) {
        let due = self.stale || self.looked.is_none_or(|at| at.elapsed() > LOOK);
        if self.job.is_some() || !due {
            return;
        }
        self.stale = false;
        let want_all = std::mem::take(&mut self.want_all);
        let (root, setup) = (self.root.clone(), self.setup);
        let folders = if setup {
            Vec::new()
        } else {
            self.tree.visible(&root)
        };
        let open = self.open.iter();
        let open: Vec<_> = open.map(|open| (open.path.clone(), open.version)).collect();
        let (done, job) = oneshot::channel();
        let ctx = ctx.clone();
        runtime.spawn_blocking(move || {
            let mut texts = Vec::new();
            for (path, version) in open {
                // Not readable right now: keep what we have.
                if let Ok(text) = editor::read(&path) {
                    texts.push((path, version, text));
                }
            }
            let folders = folders.into_iter().map(|folder| {
                let entries = tree::look(&folder).ok();
                (folder, entries)
            });
            let look = Look {
                folders: folders.collect(),
                texts,
                all: want_all.then(|| tree::all_files(&root, 50_000)),
                reads: if setup { reads(&root) } else { Vec::new() },
            };
            let _ = done.send(look);
            ctx.request_repaint();
        });
        self.job = Some(job);
    }

    /// Takes in what the last look found.
    pub fn poll(&mut self) {
        let Some(job) = &mut self.job else {
            return;
        };
        let look = match job.try_recv() {
            Ok(look) => look,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => {
                self.job = None;
                return;
            }
        };
        self.job = None;
        self.looked = Some(Instant::now());
        for (folder, entries) in look.folders {
            if let Some(entries) = entries {
                self.tree.folders.insert(folder, entries);
            } else {
                // Deleted or renamed.
                self.tree.folders.remove(&folder);
                self.tree.open.remove(&folder);
            }
        }
        for (path, version, text) in look.texts {
            let there = match self.document(&path) {
                // Saved or reloaded meanwhile: this is old news.
                Some(open) if open.version == version => open.look(text),
                _ => true,
            };
            if !there {
                self.close(&path);
            }
        }
        if look.all.is_some() {
            self.all = look.all;
        }
        self.reads = look.reads;
    }

    /// Draws the tab.
    fn show(&mut self, ui: &mut Ui, place: &Place<'_>) -> Option<Act> {
        let t = theme::of(ui);
        let room = ui.available_width();
        let narrow = room < BOTH;
        if narrow && (self.tree_over || self.current.is_none()) {
            CentralPanel::default()
                .frame(Frame::new().fill(t.sidebar))
                .show(ui, |ui| self.column(ui, place, narrow));
            return None;
        }
        if !narrow {
            egui::Panel::left("file-tree")
                .resizable(true)
                .default_size(212.0)
                .size_range(170.0..=(room - 320.0))
                .frame(Frame::new().fill(t.sidebar))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    self.column(ui, place, narrow);
                });
        }
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ui, |ui| self.editor(ui, place, narrow))
            .inner
    }

    /// The left column: where you are, Go to file, the tree, the outline.
    fn column(&mut self, ui: &mut Ui, place: &Place<'_>, narrow: bool) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let gutter = Margin::symmetric(10, 0);
        ui.add_space(9.0);
        Frame::new().inner_margin(gutter).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if narrow && self.current.is_some() {
                        let back = widgets::icon_button(ui, Icon::ChevronRight, "Back to the file");
                        if back.clicked() {
                            self.tree_over = false;
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        location(ui, place.sandbox);
                    });
                });
            });
        });
        if self.setup {
            ui.add_space(12.0);
            Frame::new()
                .inner_margin(Margin::symmetric(16, 0))
                .show(ui, |ui| widgets::section(ui, "What Anvil reads"));
            ui.add_space(6.0);
            self.setup_list(ui);
            return;
        }

        ui.add_space(8.0);
        let chosen = Frame::new()
            .inner_margin(gutter)
            .show(ui, |ui| self.find_field(ui))
            .inner;
        ui.add_space(7.0);
        self.outline(ui);
        let list = Frame::new().inner_margin(Margin::symmetric(6, 0));
        list.show(ui, |ui| {
            if self.find.is_empty() {
                self.folders(ui, place);
            } else {
                self.found(ui, chosen);
            }
        });
    }

    /// "Go to file". True: Enter was pressed, open the chosen one.
    fn find_field(&mut self, ui: &mut Ui) -> bool {
        let t = theme::of(ui);
        let id = find_id();
        if ui.memory(|memory| memory.has_focus(id)) {
            let (down, up) = ui.input_mut(|input| {
                (
                    input.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                    input.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                )
            });
            if down {
                self.picked += 1;
            }
            if up {
                self.picked = self.picked.saturating_sub(1);
            }
        }
        let field = ui
            .add(
                TextEdit::singleline(&mut self.find)
                    .id(id)
                    .prefix(widgets::atom(Icon::Search, 13.0))
                    .hint_text(RichText::new("Go to file").color(t.text_3))
                    .margin(Margin::symmetric(8, 6))
                    .desired_width(ui.available_width()),
            )
            .on_hover_text(format!("Find a file by its name ({})", keys('P')));
        ui.ctx()
            .accesskit_node_builder(id, |node| node.set_label("Go to file"));
        if field.gained_focus() {
            self.want_all = true;
            self.stale = true;
        }
        if field.changed() {
            self.picked = 0;
        }
        field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
    }

    fn folders(&mut self, ui: &mut Ui, place: &Place<'_>) {
        let changes = place.changes.iter();
        let changes: HashMap<PathBuf, ChangeKind> = changes
            .map(|(path, change)| (path.clone(), change.kind))
            .collect();
        let rows = self.tree.rows(&self.root, &changes);
        let Some(index) = tree::show(ui, "tree", &rows, self.current.as_deref()) else {
            return;
        };
        let row = &rows[index];
        if row.folder.is_some() {
            self.tree.toggle(&row.path);
            self.stale = true;
        } else {
            self.show_file(&row.path, None);
        }
    }

    /// The files whose path has what you typed in it.
    fn found(&mut self, ui: &mut Ui, enter: bool) {
        let t = theme::of(ui);
        let found = suggest(self.all.as_deref().unwrap_or_default(), &self.find, 200);
        if found.is_empty() {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                let text = match &self.all {
                    Some(_) => "No file by that name",
                    None => "Looking…",
                };
                ui.label(RichText::new(text).size(13.0).color(t.text_3));
            });
            return;
        }
        let rows: Vec<Row> = found
            .into_iter()
            .map(|path| Row {
                path: self.root.join(path),
                name: path.to_string(),
                ..Row::default()
            })
            .collect();
        self.picked = self.picked.min(rows.len() - 1);
        let picked = rows[self.picked].path.clone();
        let clicked = tree::show(ui, "found", &rows, Some(&picked));
        if let Some(index) = clicked.or(enter.then_some(self.picked)) {
            self.show_file(&rows[index].path, None);
            if self.notice.is_none() {
                self.find.clear();
            }
        }
    }

    /// The current file's functions, types or headings, at the bottom of the
    /// column.
    fn outline(&mut self, ui: &mut Ui) {
        let shut = self.outline_shut;
        let room = ui.available_height() * 0.38;
        let Some(document) = self.current() else {
            return;
        };
        let entries = document.outline().to_vec();
        if entries.is_empty() {
            return;
        }
        let t = theme::of(ui);
        let (head, high) = (32.0, 24.0);
        let list = if shut {
            0.0
        } else {
            (entries.len() as f32 * high).min(room - head).max(high) + 6.0
        };
        // The last one that starts above the cursor.
        let line = document.line;
        let here = entries.iter().rposition(|entry| entry.line <= line);
        let (mut toggled, mut go) = (false, None);
        egui::Panel::bottom("outline")
            .resizable(false)
            .exact_size(head + list)
            .frame(Frame::new().inner_margin(Margin::symmetric(6, 0)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let (row, ()) = widgets::row(ui, false, head, "Outline", |ui| {
                    widgets::section(ui, "Outline");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let icon = if shut {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        };
                        widgets::icon(ui, icon, 10.0, t.text_3);
                    });
                });
                toggled = row.clicked();
                if shut {
                    return;
                }
                ScrollArea::vertical()
                    .id_salt("outline")
                    .max_height(list - 6.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, high, entries.len(), |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for index in range {
                            let entry = &entries[index];
                            let on = here == Some(index);
                            let (row, ()) = widgets::row(ui, on, high, &entry.name, |ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                ui.add_space(entry.depth as f32 * 12.0);
                                let mark = RichText::new(entry.mark).monospace().size(11.0);
                                let size = egui::vec2(11.0, high);
                                ui.add_sized(size, Label::new(mark.color(t.paint(entry.paint))));
                                let color = if on { t.text } else { t.text_2 };
                                let name = RichText::new(&entry.name).size(12.5).color(color);
                                ui.add(Label::new(name).truncate());
                            });
                            if row.clicked() {
                                go = Some(entry.line);
                            }
                        }
                    });
            });
        if let Some(line) = go {
            document.go_to(line);
            self.tree_over = false;
        }
        self.outline_shut ^= toggled;
    }

    /// Setup's list: the files Anvil reads, there or not, and a new skill.
    fn setup_list(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        egui::Panel::bottom("new-skill")
            .resizable(false)
            .exact_size(94.0)
            .frame(Frame::new().inner_margin(Margin::symmetric(10, 10)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;
                let mut add = false;
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        add = ui.button("Add skill").clicked();
                        let name = ui.add(
                            TextEdit::singleline(&mut self.skill)
                                .desired_width(ui.available_width())
                                .margin(Margin::symmetric(8, 5))
                                .hint_text(RichText::new("skill-name").color(t.text_3)),
                        );
                        add |= name.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                    });
                });
                let text = "Write $skill-name in a message to have Anvil follow it.";
                ui.add(Label::new(RichText::new(text).size(12.0).color(t.text_3)).wrap());
                if add {
                    self.new_skill();
                }
            });
        let rows: Vec<Row> = self
            .reads
            .iter()
            .map(|(path, there)| {
                let name = relative(&self.root, path);
                let known = SETUP.iter().find(|(file, ..)| *file == name);
                let help = known.map_or("", |(_, _, help)| help);
                let state = if *there { "" } else { "\nNot there yet" };
                Row {
                    path: path.clone(),
                    faint: !there,
                    help: Some(format!("{name}\n{help}{state}").replace("\n\n", "\n")),
                    name,
                    ..Row::default()
                }
            })
            .collect();
        let list = Frame::new().inner_margin(Margin::symmetric(6, 0));
        let clicked = list
            .show(ui, |ui| {
                tree::show(ui, "reads", &rows, self.current.as_deref())
            })
            .inner;
        if let Some(row) = clicked.map(|index| &rows[index]) {
            let known = SETUP.iter().find(|(file, ..)| *file == row.name);
            let template = known.map_or("", |(_, template, _)| template);
            self.show_file(&row.path, Some(template));
        }
    }

    fn new_skill(&mut self) {
        let name = self.skill.trim().to_string();
        let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if name.is_empty() || !name.chars().all(fine) {
            self.notice =
                Some("Name the skill with letters, numbers, hyphens or underscores.".into());
            // The message is over the code.
            self.tree_over = false;
            return;
        }
        let template =
            format!("---\nname: {name}\ndescription: Describe when to use this skill.\n---\n\n");
        let folder = self.root.join(".agents/skills").join(&name);
        self.show_file(&folder.join("SKILL.md"), Some(&template));
        self.skill.clear();
    }

    /// The right side: the open files as tabs, and the one in front.
    fn editor(&mut self, ui: &mut Ui, place: &Place<'_>, narrow: bool) -> Option<Act> {
        let t = theme::of(ui);
        if let Some(notice) = &self.notice {
            let mut close = false;
            egui::Panel::top("files-notice")
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    close = widgets::banner(ui, Tone::Warning, notice, true);
                });
            if close {
                self.notice = None;
            }
        }
        if self.open.is_empty() {
            let (title, text) = if self.setup {
                (
                    "Pick a file on the left",
                    "Faint ones aren't there yet: open one, write, and save. Anvil reads them on your next message.".to_string(),
                )
            } else {
                let keys = keys('P');
                (
                    "No file open",
                    format!("Choose one in the tree, or press {keys} and type its name."),
                )
            };
            hint(ui, Icon::File, title, &text);
            return None;
        }
        let mut act = None;
        egui::Panel::top("file-tabs")
            .exact_size(36.0)
            .frame(Frame::new().fill(t.surface))
            .show(ui, |ui| act = self.tabs(ui));

        let root = self.root.clone();
        let setup = self.setup;
        let mut show_tree = false;
        let document = self.current()?;
        let path = document.path.clone();
        let change = place.changes.get(&path).copied();

        egui::Panel::bottom("file-footer")
            .exact_size(40.0)
            .frame(Frame::new().fill(t.bg).inner_margin(Margin {
                left: 14,
                right: 10,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                if footer(ui, document, place) {
                    act = Some(Act::Save(path.clone()));
                }
            });
        egui::Panel::top("file-path")
            .exact_size(36.0)
            .show_separator_line(false)
            .frame(Frame::new().fill(t.code).inner_margin(Margin {
                left: if narrow { 6 } else { 14 },
                right: 8,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let words = ui.available_width() > 400.0;
                    let button = |ui: &mut Ui, icon, name: &str| {
                        let atom = widgets::atom(icon, 13.0);
                        let button = if words {
                            widgets::ghost_button(ui, (atom, name))
                        } else {
                            widgets::ghost_button(ui, atom)
                        };
                        widgets::name_widget(&button, egui::Role::Button, name);
                        button
                    };
                    let attach = button(ui, Icon::Plus, "Attach")
                        .on_hover_text("Attach this file to your message");
                    if attach.clicked() {
                        act = Some(Act::Attach(path.clone()));
                    }
                    if change.is_some()
                        && button(ui, Icon::Check, "See changes")
                            .on_hover_text("What this chat changed in this file")
                            .clicked()
                    {
                        act = Some(Act::SeeChanges(path.clone()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if narrow {
                            show_tree =
                                widgets::icon_button(ui, Icon::Folder, "Show files").clicked();
                            ui.add_space(4.0);
                        }
                        let shown = relative(&root, &path);
                        ui.add(Label::new(widgets::path_text(ui, &shown, 12.5)).truncate())
                            .on_hover_text(path.display().to_string());
                    });
                });
            });

        let mut drop = false;
        if place.locked.is_some() || document.news.is_some() {
            egui::Panel::top("file-news")
                .show_separator_line(false)
                .frame(Frame::new().fill(t.code).inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 0,
                    bottom: 8,
                }))
                .show(ui, |ui| {
                    if let Some(why) = place.locked {
                        widgets::banner(ui, Tone::Info, why, false);
                    }
                    drop = news(ui, document);
                });
        }
        if drop {
            self.close(&path);
            return act;
        }

        let against = change.filter(|_| !setup).map(|change| change.old.as_str());
        document.refresh(ui.visuals().dark_mode, against);
        document.show(ui, place.locked.is_none());
        self.tree_over |= show_tree;
        act
    }

    /// The open files, one tab each.
    fn tabs(&mut self, ui: &mut Ui) -> Option<Act> {
        let mut act = None;
        let mut front = None;
        ui.spacing_mut().item_spacing.x = 0.0;
        ScrollArea::horizontal()
            .id_salt("file-tabs")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    for open in &self.open {
                        let name = open.name();
                        // Two of the same name: their folders tell them apart.
                        let twins = self.open.iter().filter(|other| other.name() == name);
                        let folder = if twins.count() > 1 {
                            open.path.parent().map(self::name).unwrap_or_default()
                        } else {
                            String::new()
                        };
                        let on = self.current.as_ref() == Some(&open.path);
                        let dot = open.unsaved();
                        let (tab, closed) = widgets::file_tab(ui, &name, &folder, on, dot);
                        if closed || tab.middle_clicked() {
                            act = Some(Act::Close(open.path.clone()));
                        } else if tab.clicked() {
                            front = Some(open.path.clone());
                        }
                        // A file just opened may be out of sight.
                        let shown = Id::unique("tab in front");
                        let last = ui.data(|data| data.get_temp::<PathBuf>(shown));
                        if on && last.as_ref() != Some(&open.path) {
                            tab.scroll_to_me(None);
                            ui.data_mut(|data| data.insert_temp(shown, open.path.clone()));
                        }
                    }
                });
            });
        if front.is_some() {
            self.current = front;
            self.stale = true;
        }
        act
    }
}

/// Says whose files these are; a click (or the pointer) explains it.
fn location(ui: &mut Ui, sandbox: bool) {
    let t = theme::of(ui);
    let (icon, color, name, help) = if sandbox {
        (
            Icon::Box,
            t.info,
            "This chat's sandbox",
            "Anvil works on a copy of your project in this chat. What you edit here goes into that copy too. It all reaches your project when you apply the changes.",
        )
    } else {
        (
            Icon::Folder,
            t.good,
            "Your project",
            "These are your project's own files: saving one changes it right away. Once a chat works in a sandbox, its copy shows here instead.",
        )
    };
    let chip = widgets::chip(ui, icon, color, name);
    egui::Popup::from_toggle_button_response(&chip)
        .frame(Frame::popup(ui.style()).inner_margin(12))
        .show(|ui| {
            ui.set_max_width(260.0);
            ui.label(RichText::new(help).size(13.0));
        });
    chip.on_hover_text("What this is");
}

/// What happened to the file on disk, and what to do about it. True: close
/// its tab.
fn news(ui: &mut Ui, document: &mut Document) -> bool {
    let Some(news) = &document.news else {
        return false;
    };
    let gone = *news == News::Deleted;
    let (text, other) = if gone {
        (
            "This file was deleted on disk. Your text is still here.",
            "Close it",
        )
    } else {
        (
            "This file changed on disk, and you have unsaved edits in it.",
            "Load the new version",
        )
    };
    widgets::banner(ui, Tone::Warning, text, false);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let help = "Saving then replaces what's on disk";
        if ui.button("Keep mine").on_hover_text(help).clicked() {
            document.keep_mine();
        }
        if ui.button(other).clicked() {
            if gone {
                return true;
            }
            document.take_theirs();
        }
        false
    })
    .inner
}

/// The line under the code: is it saved, and where would that go? True:
/// save it.
fn footer(ui: &mut Ui, document: &mut Document, place: &Place<'_>) -> bool {
    let t = theme::of(ui);
    let mut save = false;
    let faint = |text: &str| RichText::new(text).size(12.5).color(t.text_3);
    let (unsaved, new) = (document.unsaved(), document.new_file());
    let room = ui.available_width();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if place.locked.is_none() && (unsaved || new) {
            save = widgets::primary_button(ui, "Save")
                .on_hover_text(keys('S'))
                .clicked();
            if unsaved
                && ui
                    .button("Revert")
                    .on_hover_text("Back to the saved text")
                    .clicked()
            {
                document.revert();
            }
        }
        if room > 420.0 {
            ui.label(faint(document.language.name()));
            ui.label(faint("·"));
        }
        ui.label(faint(&format!("Line {}", document.line)));
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = match (unsaved || new, place.sandbox) {
                _ if place.locked.is_some() && !unsaved => "Read only for now",
                (true, true) => "Saves to the sandbox, next to Anvil's changes",
                (true, false) => "Saves to your project",
                (false, true) if document.saved => "Saved in the sandbox",
                (false, false) if document.saved => "Saved in your project",
                (false, _) => "No unsaved edits",
            };
            if unsaved || new {
                let state = if new { "Not there yet" } else { "Not saved" };
                ui.label(RichText::new(state).size(12.5).color(t.text));
            }
            ui.add(Label::new(faint(text)).truncate());
        });
    });
    save
}

/// The files Anvil reads in `project`, and whether each is there.
fn reads(project: &Path) -> Vec<(PathBuf, bool)> {
    let known = SETUP.iter().map(|(file, ..)| {
        let path = project.join(file);
        let there = path.is_file();
        (path, there)
    });
    let found = anvil_agent::project_files(project);
    known
        .chain(found.into_iter().map(|path| (path, true)))
        .collect()
}

/// A path below `root`, with `/` between folders.
pub(super) fn relative(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    path.to_string_lossy().replace('\\', "/")
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

impl App {
    /// Where the Files tab (or Setup) looks: the chat's sandbox, or the
    /// project. Setup is always the project's own.
    fn place(&self, setup: bool) -> Option<PathBuf> {
        let task = self.current.and_then(|index| self.tasks.get(index));
        task.filter(|_| !setup)
            .and_then(|task| task.sandbox.as_ref())
            .map(|sandbox| sandbox.project())
            .or_else(|| self.prefs.project.clone())
    }

    /// The desk for the Files tab or for Setup, made if this is the first
    /// time it shows.
    pub(super) fn desk(&mut self, setup: bool) -> Option<&mut Desk> {
        let root = self.place(setup)?;
        let project = self.prefs.project.clone()?;
        let desks = &mut self.workspace.desks;
        let at = desks
            .iter()
            .position(|desk| desk.root == root && desk.setup == setup);
        let at = at.unwrap_or_else(|| {
            let from = desks
                .iter()
                .filter(|desk| !setup && !desk.setup && desk.project == project)
                .max_by_key(|desk| desk.used);
            let desk = Desk::new(&root, &project, setup, from);
            desks.push(desk);
            desks.len() - 1
        });
        let desk = desks.get_mut(at)?;
        desk.used = Some(Instant::now());
        Some(desk)
    }

    /// Why files under `root` can't be edited now.
    fn locked(&self, root: &Path) -> Option<&'static str> {
        self.tasks.iter().find_map(|task| {
            let here = task.root() == root;
            if here && task.running() && !task.reads_only {
                Some("Anvil is working in these files. You can edit when it stops.")
            } else if task.review.settling() && (here || task.project == root) {
                Some("The changes are being applied. You can edit in a moment.")
            } else {
                None
            }
        })
    }

    /// Draws the Files tab, or Setup.
    pub(super) fn files_tab(&mut self, ui: &mut Ui, setup: bool) {
        let Some(root) = self.place(setup) else {
            return;
        };
        let locked = self.locked(&root);
        let handle = self.handle.clone();
        if let Some(desk) = self.desk(setup) {
            desk.look(&handle, ui.ctx());
        }
        let task = self.current.and_then(|index| self.tasks.get(index));
        let task = task.filter(|_| !setup);
        let sandbox = task.and_then(|task| task.sandbox.as_ref());
        // Changes are listed from the repository's top folder.
        let top = sandbox.map_or(root.as_path(), |sandbox| sandbox.root());
        let changes = task
            .filter(|task| !task.settled)
            .map(|task| task.review.files.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|change| (join(top, &change.path), change))
            .collect();
        let place = Place {
            sandbox: sandbox.is_some(),
            locked,
            changes,
        };
        let desks = self.workspace.desks.iter_mut();
        let act = desks
            .filter(|desk| desk.root == root && desk.setup == setup)
            .find_map(|desk| desk.show(ui, &place));
        match act {
            Some(Act::Save(path)) => {
                self.save_file(&root, setup, &path);
            }
            Some(Act::Close(path)) => self.close_file(&root, setup, &path),
            Some(Act::Attach(path)) => self.add_files(vec![path]),
            Some(Act::SeeChanges(path)) => {
                let selected = relative(&self.top(&root), &path);
                if let Some(task) = self.current_task() {
                    task.review.selected = Some(selected);
                }
                self.show_panel(Panel::Changes);
            }
            None => {}
        }
    }

    /// The top folder of the repository the current chat's changes are in.
    fn top(&self, root: &Path) -> PathBuf {
        let task = self.current.and_then(|index| self.tasks.get(index));
        let sandbox = task.and_then(|task| task.sandbox.as_ref());
        sandbox.map_or(root, |sandbox| sandbox.root()).to_path_buf()
    }

    /// Opens a changed file in the Files tab, at its first change.
    pub(super) fn open_change(&mut self) {
        let Some(root) = self.place(false) else {
            return;
        };
        let top = self.top(&root);
        let review = self.current_task().map(|task| &task.review);
        let Some((path, line)) = review.and_then(|review| {
            let selected = review.selected.as_ref()?;
            let file = review.files.iter().find(|file| &file.path == selected)?;
            let lines = file.hunks.iter().flat_map(|hunk| &hunk.lines);
            let first = lines
                .filter(|line| line.kind != crate::diff::Kind::Same)
                .find_map(|line| line.new);
            Some((join(&top, &file.path), first.unwrap_or(1)))
        }) else {
            return;
        };
        self.show_panel(Panel::Files);
        if let Some(desk) = self.desk(false) {
            desk.show_file(&path, None);
            if let Some(document) = desk.current() {
                document.go_to(line);
            }
        }
    }

    fn close_file(&mut self, root: &Path, setup: bool, path: &Path) {
        let Some(desk) = self.workspace.at(root, setup) else {
            return;
        };
        if desk.document(path).is_some_and(|open| open.unsaved()) {
            self.ask = Some(Ask::Close(root.to_path_buf(), setup, path.to_path_buf()));
        } else {
            desk.close(path);
        }
    }

    /// Ctrl+S: saves the file in front, if the panel shows one.
    pub(super) fn save_current(&mut self) {
        let setup = match self.workspace.panel {
            Panel::Files => false,
            Panel::Setup => true,
            Panel::Changes | Panel::Terminal => return,
        };
        if !*self.panel_shown() {
            return;
        }
        if let Some(root) = self.place(setup)
            && let Some(desk) = self.workspace.at(&root, setup)
            && let Some(document) = desk.current()
            && (document.unsaved() || document.new_file())
        {
            let path = document.path.clone();
            self.save_file(&root, setup, &path);
        }
    }

    /// Ctrl+P: the panel on Files, the cursor in "Go to file".
    pub(super) fn go_to_file(&mut self, ctx: &egui::Context) {
        self.show_panel(Panel::Files);
        if let Some(desk) = self.desk(false) {
            desk.tree_over = true;
            desk.want_all = true;
            desk.stale = true;
        }
        ctx.memory_mut(|memory| memory.request_focus(find_id()));
    }

    /// Saves one open file. False: it isn't saved, and its tab says why.
    pub(super) fn save_file(&mut self, root: &Path, setup: bool, path: &Path) -> bool {
        let locked = self.locked(root);
        let Some(desk) = self.workspace.at(root, setup) else {
            return false;
        };
        if let Some(why) = locked {
            desk.notice = Some(format!("Not saved. {why}"));
            return false;
        }
        let Some(document) = desk.document(path) else {
            return false;
        };
        let created = document.new_file();
        match document.save(root) {
            Ok(Saved::Yes) => {
                desk.notice = None;
                desk.stale = true;
            }
            // The tab says so, with what to do about it.
            Ok(Saved::ChangedOnDisk) => return false,
            Err(error) => {
                desk.notice = Some(format!("{} isn't saved: {error:#}", name(path)));
                return false;
            }
        }
        if !setup {
            self.edited_by_hand(root, path);
        }
        if created && self.prefs.project.as_deref() == Some(root) {
            self.list_files();
        }
        true
    }

    /// Notes your edit for the chat that works in `root`: a sandbox saves it
    /// as its own snapshot, and the model hears about it with your next
    /// message.
    fn edited_by_hand(&mut self, root: &Path, path: &Path) {
        let current = self.current;
        let mut tasks = self.tasks.iter_mut().enumerate();
        let Some((_, task)) = tasks.find(|(index, task)| {
            // Chats without a sandbox share the project: only the one you're
            // in is told.
            !task.demo && task.root() == root && (task.sandbox.is_some() || current == Some(*index))
        }) else {
            return;
        };
        let name = relative(root, path);
        if !task.by_hand.contains(&name) {
            task.by_hand.push(name);
        }
        if let Some(sandbox) = &task.sandbox {
            let from_top = relative(sandbox.root(), path);
            task.review.saved_by_hand(&from_top);
            if !task.thread.changed.contains(&from_top) {
                task.thread.changed.push(from_top);
            }
        }
    }

    /// The files with unsaved edits, on the desks `on` picks.
    pub(super) fn unsaved(&self, on: impl Fn(&Desk) -> bool) -> Vec<String> {
        let desks = self.workspace.desks.iter().filter(|desk| on(desk));
        desks
            .flat_map(|desk| desk.open.iter().map(|open| (&desk.root, open)))
            .filter(|(_, open)| open.unsaved())
            .map(|(root, open)| relative(root, &open.path))
            .collect()
    }

    /// The unsaved edits in the files the current chat works on, and with
    /// `setup` also those in the instructions it reads.
    pub(super) fn unsaved_here(&self, setup: bool) -> Vec<String> {
        let (files, reads) = (self.place(false), self.place(true));
        self.unsaved(|desk| desk.is_at(&files, &reads, setup))
    }

    /// Saves every unsaved file on the desks `on` picks. False: one of them
    /// couldn't be saved; the error says which.
    pub(super) fn save_all(&mut self, on: impl Fn(&Desk) -> bool) -> bool {
        let mut files = Vec::new();
        for desk in self.workspace.desks.iter().filter(|desk| on(desk)) {
            for open in desk.open.iter().filter(|open| open.unsaved()) {
                files.push((desk.root.clone(), desk.setup, open.path.clone()));
            }
        }
        for (root, setup, path) in files {
            if self.save_file(&root, setup, &path) {
                continue;
            }
            if let Some(desk) = self.workspace.at(&root, setup) {
                desk.current = Some(path.clone());
                desk.tree_over = false;
            }
            self.show_panel(if setup { Panel::Setup } else { Panel::Files });
            self.error = Some(format!(
                "{} couldn't be saved: its tab says why.",
                relative(&root, &path)
            ));
            return false;
        }
        true
    }

    /// The same, for what [`App::unsaved_here`] lists.
    pub(super) fn save_here(&mut self, setup: bool) -> bool {
        let (files, reads) = (self.place(false), self.place(true));
        self.save_all(|desk| desk.is_at(&files, &reads, setup))
    }

    /// A sandbox is gone (applied or discarded): its open files stay open, in
    /// your project.
    pub(super) fn leave_sandbox(&mut self, sandbox: &Path, project: &Path) {
        let desks = &mut self.workspace.desks;
        let Some(at) = desks.iter().position(|desk| desk.root == sandbox) else {
            return;
        };
        let left = desks.remove(at);
        let there = |desk: &&mut Desk| desk.root == project && !desk.setup;
        match desks.iter_mut().find(there) {
            Some(desk) => {
                desk.take_tabs(&left);
                desk.stale = true;
            }
            None => desks.push(Desk::new(project, project, false, Some(&left))),
        }
    }
}

/// A path as git writes it, below `top`.
fn join(top: &Path, path: &str) -> PathBuf {
    path.split('/')
        .fold(top.to_path_buf(), |top, part| top.join(part))
}
