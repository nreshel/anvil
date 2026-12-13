//! The side panel: Changes, Files, Terminal and Setup, one tab each. It
//! follows the selected chat: its changes, its sandbox's files.
//!
//! Here: the panel's frame, the Terminal tab, and the dialog that goes back
//! to an earlier message. Files and Setup are in `files`, Changes in
//! `crate::changes`.

use super::App;
use super::dialogs::{Answer, confirm, list};
use super::files::Desk;
use crate::changes::Request;
use crate::terminal::Terminal;
use crate::theme;
use crate::thread::Item;
use crate::widgets::{self, Icon};
use eframe::egui::{self, Align, Frame, Label, Layout, Margin, RichText, ScrollArea, Ui};
use std::path::{Path, PathBuf};

/// The side panel's tabs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    Changes,
    Files,
    Terminal,
    Setup,
}

impl Panel {
    pub const ALL: [Panel; 4] = [Panel::Changes, Panel::Files, Panel::Terminal, Panel::Setup];

    fn name(self) -> &'static str {
        match self {
            Panel::Changes => "Changes",
            Panel::Files => "Files",
            Panel::Terminal => "Terminal",
            Panel::Setup => "Setup",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Panel::Changes => Icon::Check,
            Panel::Files => Icon::FolderOpen,
            Panel::Terminal => Icon::Terminal,
            Panel::Setup => Icon::Sliders,
        }
    }

    fn help(self) -> &'static str {
        match self {
            Panel::Changes => "What this chat changed, to review and apply",
            Panel::Files => "The project's files",
            Panel::Terminal => "A shell, and the commands Anvil ran",
            Panel::Setup => "Instructions, skills, rules and hooks",
        }
    }
}

/// A panel narrower than this shows only icons for the tabs you're not on.
const TIGHT: f32 = 470.0;

#[derive(Default)]
pub(super) struct Workspace {
    pub panel: Panel,
    /// The panel is open on the New chat screen.
    pub on_new_chat: bool,
    /// What the Files and Setup tabs show, one for each place.
    pub desks: Vec<Desk>,
    pub terminal: Option<Terminal>,
    commands: bool,
    /// Why the shell didn't start.
    problem: Option<String>,
}

impl Workspace {
    /// The desk for `root`, if it was ever shown.
    pub fn at(&mut self, root: &Path, setup: bool) -> Option<&mut Desk> {
        let desks = &mut self.desks;
        desks
            .iter_mut()
            .find(|desk| desk.root == root && desk.setup == setup)
    }

    /// Another project: the shell worked in the old one.
    pub fn close_terminal(&mut self) {
        self.terminal = None;
        self.problem = None;
    }
}

impl App {
    pub(super) fn add_files(&mut self, files: Vec<PathBuf>) {
        for path in files {
            if path.is_file() && !self.attachments.contains(&path) {
                self.attachments.push(path);
            }
        }
        self.focus_composer = true;
    }

    pub(super) fn accept_drops(&mut self, ctx: &egui::Context) {
        let files: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_owned())
                .collect()
        });
        if !files.is_empty() {
            self.add_files(files);
        }
    }

    /// Opens or closes the side panel, on the tab it was on.
    pub(super) fn toggle_panel(&mut self) {
        self.plugins.open = false;
        self.notes_page.open = false;
        let show = !*self.panel_shown();
        *self.panel_shown() = show;
        // A new chat has no changes: its files say more.
        if show && self.current.is_none() && self.workspace.panel == Panel::Changes {
            self.workspace.panel = Panel::Files;
        }
    }

    /// Opens the side panel on `panel`.
    pub(super) fn show_panel(&mut self, panel: Panel) {
        self.plugins.open = false;
        self.notes_page.open = false;
        *self.panel_shown() = true;
        self.workspace.panel = panel;
    }

    /// The strip at the top of the side panel: its tabs, and the button that
    /// closes it.
    fn panel_tabs(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let tight = ui.available_width() < TIGHT;
        let on = self.workspace.panel;
        let task = self.current.and_then(|index| self.tasks.get(index));
        let waiting = task
            .filter(|task| task.to_review())
            .map_or(0, |task| task.review.files.len());
        let busy = task.is_some_and(|task| task.review.busy());
        let reviewing = on == Panel::Changes
            && task.is_some_and(|task| !task.settled && (task.sandbox.is_some() || task.demo));
        let mut chosen = None;
        let (mut hide, mut reload) = (false, false);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            hide = widgets::icon_button(ui, Icon::ChevronsRight, "Hide the side panel").clicked();
            if reviewing && busy {
                ui.add_space(7.0);
                ui.add(egui::Spinner::new().size(15.0).color(t.accent));
                ui.add_space(8.0);
            } else if reviewing {
                reload = widgets::icon_button(ui, Icon::Reload, "Reload the changes").clicked();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                for panel in Panel::ALL {
                    let count = if panel == Panel::Changes { waiting } else { 0 };
                    let words = !tight || panel == on;
                    if widgets::tab(ui, panel.icon(), panel.name(), words, count, panel == on)
                        .on_hover_text(panel.help())
                        .clicked()
                    {
                        chosen = Some(panel);
                    }
                }
            });
        });
        if let Some(panel) = chosen {
            self.show_panel(panel);
        }
        if hide {
            *self.panel_shown() = false;
        }
        if reload {
            self.review(Request::Reload);
        }
    }

    pub(super) fn workspace_panel(&mut self, ui: &mut Ui) {
        egui::Panel::top("panel-tabs")
            .exact_size(54.0)
            .frame(Frame::new().inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| self.panel_tabs(ui));
        let panel = self.workspace.panel;
        let Some(project) = self.prefs.project.clone() else {
            hint(
                ui,
                Icon::FolderOpen,
                "No project",
                "Open a folder on the left first.",
            );
            return;
        };
        let task = self.current.and_then(|i| self.tasks.get(i));
        if panel == Panel::Changes
            && let Some(task) = task
            && (task.sandbox.is_some()
                || task.demo
                || task.settled
                || task.thread.changed.is_empty())
        {
            self.changes(ui);
            return;
        }
        if matches!(panel, Panel::Files | Panel::Setup) {
            self.files_tab(ui, panel == Panel::Setup);
            return;
        }
        let root = task
            .and_then(|t| t.sandbox.as_ref())
            .map_or_else(|| project.clone(), |s| s.project());
        Frame::new().inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let w = &mut self.workspace;
            if let Some(problem) = &w.problem {
                ui.colored_label(theme::of(ui).bad, problem);
            }
            match panel {
                // Drawn above.
                Panel::Files | Panel::Setup => {}
                Panel::Terminal => {
                    ui.horizontal(|ui| {
                        let views = [
                            (false, "Shell", ""),
                            (true, "Agent commands", "What Anvil ran in this chat"),
                        ];
                        widgets::segmented(ui, &mut w.commands, &views);
                        if w.commands {
                            return;
                        }
                        let Some(term) = &w.terminal else {
                            return;
                        };
                        let (mut add, mut end) = (false, false);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            end = ui.button("End").on_hover_text("Close this shell").clicked();
                            // What's left of the row, beside the two views.
                            let short = ui.available_width() < 170.0;
                            let words = if short { "Add" } else { "Add output to chat" };
                            let words = (widgets::atom(Icon::Plus, 13.0), words);
                            let button = ui.button(words);
                            let help = "Puts the shell's output in your message";
                            add = button.on_hover_text(help).clicked();
                        });
                        if add {
                            self.composer.push_str(&format!(
                                "
Terminal output:
{}
",
                                term.contents()
                            ));
                            self.focus_composer = true;
                        }
                        if end {
                            w.terminal = None;
                        }
                    });
                    ui.add_space(4.0);
                    if w.commands {
                        ScrollArea::vertical()
                            .id_salt("agent-commands")
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                let mut empty = true;
                                for item in task.into_iter().flat_map(|task| &task.thread.items) {
                                    match item {
                                        Item::Card(card) if card.tool == "run_command" => {
                                            ui.monospace(&card.title);
                                            ui.monospace(&card.detail);
                                        }
                                        Item::Check { summary, .. } => {
                                            ui.monospace(summary);
                                        }
                                        _ => continue,
                                    }
                                    empty = false;
                                    ui.separator();
                                }
                                if empty {
                                    ui.weak(
                                        "Commands the agent runs in this chat will appear here.",
                                    );
                                }
                            });
                        return;
                    }
                    if let Some(term) = &mut w.terminal {
                        if term.root != root {
                            ui.label(
                                "This shell started in another folder. End it to start one here.",
                            );
                        }
                        term.show(ui);
                    } else {
                        let folder = root.display().to_string();
                        hint(ui, Icon::Terminal, "No shell open", &folder);
                        ui.add_space(12.0);
                        let start =
                            ui.vertical_centered(|ui| ui.button("Start terminal").clicked());
                        if start.inner {
                            match Terminal::open(&root, ui.ctx().clone()) {
                                Ok(term) => {
                                    w.terminal = Some(term);
                                    w.problem = None;
                                }
                                Err(e) => w.problem = Some(e.to_string()),
                            }
                        }
                    }
                }
                Panel::Changes => {
                    if let Some(task) = task {
                        ui.weak("Edits made directly in your project");
                        ScrollArea::vertical().show(ui, |ui| {
                            for (index, item) in task.thread.items.iter().enumerate().rev() {
                                if let Item::Card(card) = item
                                    && card.tool == "edit"
                                    && card.state == crate::thread::CardState::Ok
                                {
                                    ui.push_id(index, |ui| {
                                        ui.collapsing(&card.title, |ui| {
                                            ui.monospace(&card.detail);
                                        });
                                    });
                                }
                            }
                        });
                    } else {
                        hint(
                            ui,
                            Panel::Changes.icon(),
                            "No chat open",
                            "What a chat changes shows up here, to review and apply.",
                        );
                    }
                }
            }
        });
    }

    /// Asks before going back to an earlier message.
    pub(super) fn restore_dialog(&mut self, ctx: &egui::Context) {
        let Some(restore) = &self.restore else {
            return;
        };
        let (chat, index, edit) = (restore.chat, restore.index, restore.edit);
        let task = self.tasks.get(chat);
        let item = task.and_then(|task| task.thread.items.get(index));
        let Some((task, Item::User(text))) = task.zip(item) else {
            self.restore = None;
            return;
        };
        let message = text.clone();
        let mut about =
            "This removes the selected message and all later turns from this chat. ".to_string();
        about.push_str(if task.sandbox.is_some() {
            "Pending sandbox edits will return to the state before this message."
        } else {
            "Only the conversation will rewind. Direct or applied project edits stay in place."
        });
        if !restore.edits_lost.is_empty() {
            about.push_str(&format!(
                "\n\nIt also takes back what you edited yourself since then, in {}.",
                list(&restore.edits_lost)
            ));
        }
        let (title, yes) = if edit {
            ("Edit this message?", "Restore and edit")
        } else {
            ("Restore this point?", "Restore chat")
        };
        let Some(answer) = confirm(ctx, title, &about, yes, None, false) else {
            return;
        };
        self.restore = None;
        let Some(task) = self.tasks.get_mut(chat) else {
            return;
        };
        if answer != Answer::Yes {
            return;
        }
        let turn = task.turns.iter().find(|turn| turn.index == index);
        let files = turn.map(|turn| turn.files.clone()).unwrap_or_default();
        let root = task.root();
        match task.rewind(index) {
            Ok(()) => {
                self.composer = if edit { message } else { String::new() };
                self.attachments = if edit { files } else { Vec::new() };
                self.focus_composer = true;
                self.error = None;
                if let Some(desk) = self.workspace.at(&root, false) {
                    desk.stale = true;
                }
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

/// What an empty tab says: an icon, what's missing, what to do.
pub(super) fn hint(ui: &mut Ui, icon: Icon, title: &str, text: &str) {
    let t = theme::of(ui);
    ui.add_space(ui.available_height() * 0.28);
    ui.vertical_centered(|ui| {
        widgets::icon(ui, icon, 28.0, t.border_strong);
        ui.add_space(10.0);
        ui.label(theme::semibold(title).size(14.0).color(t.text_2));
        ui.add_space(2.0);
        ui.set_max_width(270.0);
        ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_3)).wrap());
    });
}
