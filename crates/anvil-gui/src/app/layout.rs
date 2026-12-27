//! The window's parts: the sidebar, the header over the thread, the welcome
//! screen, the composer, the status bar, and where each one goes.

use std::path::PathBuf;

use crate::models::{Light, State};
use anvil_agent::Outcome;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    self, Align, Atoms, Button, Frame, Id, Key, Label, Layout, Margin, Modifiers, RichText,
    ScrollArea, Stroke, TextEdit, Ui, Vec2, Widget, vec2,
};

use anvil_setup::first_run::Purpose;

use super::{App, Mode, complete, folder_name, mention, suggest};
use crate::changes::{self, Request};
use crate::palette::{Command, Palette, keys};
use crate::status::{ServerMemory, budget_meter};
use crate::task::{Task, ago};
use crate::theme;
use crate::thread::Item;
use crate::view::{self, Click};
use crate::widgets::{self, Icon, Tone};

/// The composer's field, to give it the focus and move its cursor.
pub(super) fn composer_id() -> Id {
    Id::unique("composer field")
}

/// What the welcome screen suggests; a click puts it in the composer.
const IDEAS: [&str; 4] = [
    "Make the tests pass",
    "Explain how this project works",
    "Find a bug and fix it",
    "Add a test for ",
];
/// The same, for the everyday assistant.
const EVERYDAY_IDEAS: [&str; 4] = [
    "Help me plan my week",
    "Make a packing list for ",
    "Write an email that says ",
    "Explain simply: ",
];

/// The least the thread and the side panel can do with.
const THREAD_MIN: f32 = 420.0;
const PANEL_MIN: f32 = 320.0;
/// What the composer's buttons at the end of its row take: settings, attach,
/// talk, send, and some air.
const ACTIONS: f32 = 169.0;

/// A side panel becomes as wide as its contents were last frame. This gives
/// them the width it has now, and doesn't tell it when they need more: it keeps
/// the size you dragged it to.
fn own_width(ui: &mut Ui) -> Ui {
    let space = ui.available_rect_before_wrap();
    ui.expand_to_include_rect(space);
    ui.new_child(egui::UiBuilder::new().max_rect(space))
}

impl App {
    /// The whole window, outside in: what's drawn first takes its space
    /// first, and the thread gets what's left.
    pub(super) fn window(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        egui::Panel::bottom("status")
            .exact_size(30.0)
            .frame(
                Frame::new()
                    .fill(t.sidebar)
                    .inner_margin(Margin::symmetric(14, 0)),
            )
            .show(ui, |ui| self.status_bar(ui, ctx));

        egui::Panel::left("tasks")
            .resizable(true)
            .default_size(256.0)
            .size_range(212.0..=360.0)
            .frame(Frame::new().fill(t.sidebar).inner_margin(Margin {
                left: 10,
                right: 10,
                top: 14,
                bottom: 0,
            }))
            .show(ui, |ui| {
                let ui = &mut own_width(ui);
                self.sidebar(ui, ctx);
            });

        let on_task = self.current.is_some_and(|index| index < self.tasks.len());
        let room = ui.available_width();
        self.narrow = room < THREAD_MIN + PANEL_MIN;
        if !self.narrow && !self.on_page() && self.prefs.developer {
            let mut show = *self.panel_shown();
            egui::Panel::right("side-panel")
                .resizable(true)
                .default_size((room * 0.58).min(room - THREAD_MIN).max(PANEL_MIN))
                .size_range(PANEL_MIN..=(room - THREAD_MIN))
                .frame(Frame::new().fill(t.bg))
                .show_collapsible(ui, &mut show, |ui| {
                    let ui = &mut own_width(ui);
                    self.workspace_panel(ui);
                });
            // Dragging it shut hides it too.
            *self.panel_shown() &= show;
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ui, |ui| {
                if self.plugins.open {
                    self.plugin_page(ui);
                } else if self.flashcards.open {
                    self.flashcard_page(ui);
                } else if self.narrow && self.panel_over && self.prefs.developer {
                    self.workspace_panel(ui);
                } else if on_task {
                    self.task(ui, ctx);
                } else {
                    self.welcome(ui, ctx);
                }
            });
    }

    /// The task you're on: its header, its thread, the composer under it.
    fn task(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        egui::Panel::top("header")
            .exact_size(54.0)
            .frame(Frame::new().fill(t.bg).inner_margin(Margin {
                left: 24,
                right: 14,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| self.header(ui, ctx));
        egui::Panel::bottom("composer")
            .show_separator_line(false)
            .frame(Frame::new().fill(t.bg).inner_margin(Margin {
                left: 0,
                right: 0,
                top: 8,
                bottom: 10,
            }))
            .show(ui, |ui| {
                view::column(ui, view::COLUMN, |ui| {
                    self.news(ui);
                    self.composer(ui, ctx);
                    ui.add_space(6.0);
                    let keys = "Enter sends  ·  Shift+Enter for a new line  ·  Esc stops";
                    if self.prefs.developer {
                        hints(ui, &format!("@ pins a file  ·  {keys}"));
                    } else {
                        hints(ui, keys);
                    }
                });
            });
        self.thread(ui);
    }

    /// What's worth seeing now, above the composer.
    fn news(&mut self, ui: &mut Ui) {
        self.due_reminder(ui);
        if let Some(error) = &self.error {
            if widgets::banner(ui, Tone::Bad, error, true) {
                self.error = None;
            }
            ui.add_space(8.0);
        }
    }

    fn thread(&mut self, ui: &mut Ui) {
        let always = &mut self.prefs.always;
        let Some(task) = self.current.and_then(|index| self.tasks.get_mut(index)) else {
            return;
        };
        let finished = matches!(task.thread.outcome, Some(Outcome::Finished { .. }));
        let waiting = task.waiting();
        let click = view::show(
            ui,
            &mut task.view,
            &task.thread,
            waiting,
            finished,
            self.voice.speaks.then(|| self.voice.reading()),
            &mut task.reply,
        );
        match click {
            Some(Click::Decide(yes)) => {
                if let Some(request) = task.pending_hook() {
                    self.prefs.plugins.remember(request, yes);
                }
                task.decide(yes);
            }
            Some(Click::ReadScript(plugin, file)) => self.read_plugin_script(&plugin, &file),
            Some(Click::AlwaysAllow(command)) => {
                if !always.contains(&command) {
                    always.push(command);
                }
                task.decide(true);
            }
            Some(Click::AlwaysTool(key)) => {
                self.prefs.plugins.tools.insert(key);
                task.decide(true);
            }
            Some(Click::Answer) => task.answer(),
            Some(Click::Read(index)) => self.read_aloud(index, &ui.ctx().clone()),
            Some(Click::Edit(index)) => self.ask_restore(index, true),
            Some(Click::Restore(index)) => self.ask_restore(index, false),
            Some(Click::Switch(mode)) => {
                let ctx = ui.ctx().clone();
                self.switch_mode(mode, &ctx);
            }
            None => {}
        }
    }

    fn header(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(task) = self.current.and_then(|index| self.tasks.get(index)) else {
            return;
        };
        let (title, status) = (task.title.clone(), task.status());
        let mut command = None;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Right to left: the buttons take their width first, and the
            // title gets what's left.
            command = self.corner(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let text = theme::semibold(&title).size(14.5);
                // As wide as it is, but never over the badge.
                let badge = 130.0;
                let wide = text_width(ui, &text) + 2.0;
                let room = (ui.available_width() - badge).max(0.0);
                let size = vec2(wide.min(room), 30.0);
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(text).truncate());
                });
                let color = theme::status_color(status, ui.visuals().dark_mode);
                widgets::pill(ui, color, theme::status_name(status));
            });
        });
        if let Some(command) = command {
            self.run(command, ctx);
        }
    }

    /// The top right corner of every screen: the palette, and the button that
    /// opens the side panel. While that's closed, the button says how much
    /// waits in there. For a right-to-left layout.
    fn corner(&mut self, ui: &mut Ui) -> Option<Command> {
        let t = theme::of(ui);
        let every = format!("Every command ({})", keys('K'));
        // The side panel is for developers.
        if !self.prefs.developer {
            if widgets::icon_button(ui, Icon::Search, &every).clicked() {
                self.palette = Some(Palette::default());
            }
            return None;
        }
        let shown = *self.panel_shown();
        let (added, removed) = match self.current.and_then(|index| self.tasks.get(index)) {
            Some(task) => task.review.totals(),
            None => (0, 0),
        };
        let mut words = Atoms::new(widgets::atom(Icon::Panel, 15.0));
        if !shown && added + removed > 0 {
            let count = |text: String, color| RichText::new(text).size(12.0).color(color);
            words.push_right(count(format!("+{added}"), t.good));
            words.push_right(count(format!("−{removed}"), t.bad));
        }
        let toggle = ui
            .scope(|ui| {
                if shown {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = t.raised;
                }
                ui.add(Button::new(words))
            })
            .inner
            .on_hover_text(format!("Show or hide the side panel ({})", keys('B')));
        widgets::name_widget(&toggle, egui::Role::Button, "Side panel");
        if widgets::icon_button(ui, Icon::Search, &every).clicked() {
            self.palette = Some(Palette::default());
        }
        toggle.clicked().then_some(Command::TogglePanel)
    }

    fn sidebar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let mut command = None;
        // The foot first: it stays at the bottom, the tasks get the rest.
        egui::Panel::bottom("sidebar-foot")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                self.reminders_link(ui);
                self.flashcard_link(ui);
                self.plugin_link(ui);
                ui.horizontal(|ui| {
                    let settings = (widgets::atom(Icon::Gear, 15.0), "Settings");
                    if widgets::ghost_button(ui, settings).clicked() {
                        command = Some(Command::Settings);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let icon = if ui.visuals().dark_mode {
                            Icon::Sun
                        } else {
                            Icon::Moon
                        };
                        let name = "Switch between dark and light";
                        if widgets::icon_button(ui, icon, name).clicked() {
                            command = Some(Command::ToggleTheme);
                        }
                    });
                });
            });

        ui.horizontal(|ui| {
            ui.add_space(6.0);
            widgets::brand_mark(ui, 22.0);
            ui.label(theme::semibold("Anvil").size(16.0));
        });
        ui.add_space(12.0);
        let t = theme::of(ui);
        let shortcut = Command::NewTask.shortcut().unwrap_or_default();
        let new_task = Button::new((widgets::atom(Icon::Plus, 14.0), "New chat"))
            .shortcut_text(RichText::new(shortcut).size(11.0).color(t.text_3))
            .min_size(vec2(ui.available_width(), 36.0));
        if ui.add(new_task).clicked() {
            command = Some(Command::NewTask);
        }
        ui.add_space(16.0);
        // Chats need no project without Developer mode.
        if self.prefs.developer {
            self.project_picker(ui);
            ui.add_space(16.0);
        }
        self.task_list(ui);
        if let Some(command) = command {
            self.run(command, ctx);
        }
    }

    fn project_picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            widgets::section(ui, "Project");
        });
        let shown = self
            .prefs
            .project
            .as_deref()
            .map_or("none".to_string(), |project| self.place_name(project));
        let mut chosen = None;
        let (mut from_github, mut to_github) = (false, false);
        let picker = widgets::picker("project")
            .selected_text(shown)
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                ui.set_min_width(240.0);
                // Anvil's own folder: chats about anything.
                let own = self.prefs.project.as_ref() == Some(&self.own);
                let none = Button::selectable(own, "No project").right_text(
                    RichText::new("everyday chats")
                        .size(12.0)
                        .color(theme::of(ui).text_3),
                );
                if ui.add(none).clicked() {
                    chosen = std::fs::create_dir_all(&self.own)
                        .is_ok()
                        .then(|| self.own.clone());
                }
                for project in self.prefs.projects.iter().filter(|p| **p != self.own) {
                    let current = self.prefs.project.as_ref() == Some(project);
                    let item = Button::selectable(current, folder_name(project)).right_text(
                        RichText::new(parent_name(project))
                            .size(12.0)
                            .color(theme::of(ui).text_3),
                    );
                    if ui
                        .add(item)
                        .on_hover_text(project.display().to_string())
                        .clicked()
                    {
                        chosen = Some(project.clone());
                    }
                }
                ui.separator();
                let open = Button::selectable(
                    false,
                    (widgets::atom(Icon::FolderOpen, 15.0), "Open a folder…"),
                );
                if ui.add(open).clicked() {
                    chosen = rfd::FileDialog::new()
                        .set_title("Open project")
                        .pick_folder();
                }
                let github = Button::selectable(
                    false,
                    (widgets::atom(Icon::Globe, 15.0), "Open from GitHub…"),
                );
                from_github = ui.add(github).clicked();
                if self.project_from_github() {
                    let send = Button::selectable(
                        false,
                        (widgets::atom(Icon::ArrowUp, 15.0), "Send to GitHub…"),
                    );
                    to_github = ui.add(send).clicked();
                }
            })
            .response;
        widgets::name_widget(&picker, egui::Role::ComboBox, "Project");

        if let Some(project) = chosen {
            self.open_project(project);
        }
        if from_github {
            self.open_from_github();
        }
        if to_github {
            self.send_to_github();
        }
    }

    fn task_list(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            widgets::section(ui, "Chats");
            if !self.tasks.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(6.0);
                    let count = self.tasks.len().to_string();
                    ui.label(RichText::new(count).size(11.0).color(t.text_3));
                });
            }
        });
        // Without Developer mode, only the chats that need no project.
        let shown = |task: &&Task| self.prefs.developer || task.project == self.own;
        let count = self.tasks.iter().filter(shown).count();
        if count == 0 {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let text = if self.prefs.developer {
                    "Nothing yet. Describe a task to start one."
                } else {
                    "Nothing yet. Ask something to start one."
                };
                ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_3)).wrap());
            });
            return;
        }
        let mut projects: Vec<PathBuf> = Vec::new();
        for task in self.tasks.iter().filter(shown) {
            if !projects.contains(&task.project) {
                projects.push(task.project.clone());
            }
        }
        let mut select = None;
        let mut delete = None;
        ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            for project in &projects {
                // With one project, its name is right above already.
                let grouped = projects.len() > 1;
                let mut open = true;
                if grouped {
                    let id = ui.make_persistent_id(project);
                    open = ui.data(|data| data.get_temp(id)).unwrap_or(true);
                    let name = self.place_name(project);
                    let (header, ()) = widgets::row(ui, false, 26.0, &name, |ui| {
                        let icon = if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        };
                        widgets::icon(ui, icon, 11.0, t.text_3);
                        let text = RichText::new(&name).size(12.0).color(t.text_2);
                        ui.add(Label::new(text).truncate());
                    });
                    if header.clicked() {
                        open = !open;
                        ui.data_mut(|data| data.insert_temp(id, open));
                    }
                }
                if !open {
                    continue;
                }
                for (index, task) in self.tasks.iter().enumerate().rev() {
                    if &task.project != project {
                        continue;
                    }
                    let selected = !self.on_page() && self.current == Some(index);
                    match task_row(ui, task, selected, super::drafts::can_delete(task)) {
                        Some(RowClick::Open) => select = Some(index),
                        Some(RowClick::Delete) => delete = Some(index),
                        None => {}
                    }
                }
                ui.add_space(6.0);
            }
        });
        if delete.is_some() {
            self.deleting = delete;
        }
        {
            if select.is_some() {
                self.leave_pages();
            }
            if let Some(index) = select {
                self.select_chat(index);
            }
        }
    }

    /// The first screen: the composer in the middle, and ideas to start from.
    fn welcome(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        let mut command = None;
        egui::Panel::top("welcome-bar")
            .exact_size(54.0)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin {
                left: 24,
                right: 14,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    command = self.corner(ui);
                });
            });
        if let Some(command) = command {
            self.run(command, ctx);
        }
        let height_id = Id::unique("welcome height");
        let height: f32 = ui.data(|data| data.get_temp(height_id)).unwrap_or(330.0);
        // A little above the middle, where the eye lands.
        let above = ((ui.available_height() - height) * 0.38).max(8.0);
        ui.add_space(above);
        let top = ui.cursor().top();
        view::column(ui, 680.0, |ui| {
            if self.demo {
                let text = "Demo: a scripted run with made-up events. No model, no server.";
                widgets::banner(ui, Tone::Info, text, false);
                ui.add_space(18.0);
            } else if let Some(error) = &self.config_error {
                let can_set_up = cfg!(any(target_os = "macos", windows)) && !self.explicit_config;
                // Without a settings file there's nothing wrong, only no model yet.
                let (tone, text) = if can_set_up && self.config_path_missing {
                    let text = "Anvil needs a model on this computer before it can answer.";
                    (Tone::Info, text.to_string())
                } else {
                    (Tone::Warning, format!("No model to run: {error}"))
                };
                widgets::banner(ui, tone, &text, false);
                if can_set_up {
                    ui.add_space(8.0);
                    if widgets::primary_button(ui, "Set up a model…").clicked() {
                        self.open_model_setup(ctx);
                    }
                }
                ui.add_space(18.0);
            }
            ui.vertical_centered(|ui| {
                if self.prefs.developer {
                    ui.label(theme::semibold("What should Anvil do?").size(26.0));
                    ui.add_space(4.0);
                    let project = self
                        .prefs
                        .project
                        .as_deref()
                        .map_or("no project yet".to_string(), |p| self.place_name(p));
                    let mode = self.prefs.mode;
                    let text = format!("in `{project}`  ·  {}", mode.help());
                    ui.add(Label::new(widgets::inline_code(ui, &text, 13.5, t.text_2)).wrap());
                } else {
                    ui.label(theme::semibold("How can Anvil help?").size(26.0));
                    ui.add_space(4.0);
                    let text = "Ask a question, plan something, or get help writing. It asks \
                                before it changes anything.";
                    ui.add(Label::new(RichText::new(text).size(13.5).color(t.text_2)).wrap());
                }
            });
            ui.add_space(22.0);
            self.news(ui);
            self.composer(ui, ctx);
            ui.add_space(14.0);
            let mut idea = None;
            let ideas = if self.prefs.developer {
                IDEAS
            } else {
                EVERYDAY_IDEAS
            };
            let chips = ideas.map(|text| {
                // One that ends with a space wants you to finish it.
                let shown = match text.strip_suffix(' ') {
                    Some(start) => format!("{start}…"),
                    None => text.to_string(),
                };
                (text, RichText::new(shown).size(13.0).color(t.text_2))
            });
            // Centered by hand: a wrapping row can't be.
            let wide: f32 = chips
                .iter()
                .map(|(_, label)| text_width(ui, label) + 24.0)
                .sum();
            let wide = wide + 8.0 * (ideas.len() - 1) as f32;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                ui.spacing_mut().button_padding.x = 12.0;
                let before = (ui.available_width() - wide) / 2.0;
                if before > 8.0 {
                    ui.add_space(before - 8.0);
                }
                for (text, label) in chips {
                    let chip = Button::new(label).corner_radius(16);
                    if ui.add(chip.min_size(vec2(0.0, 32.0))).clicked() {
                        idea = Some(text);
                    }
                }
            });
            if let Some(idea) = idea {
                self.composer = idea.to_string();
                self.focus_composer = true;
                cursor_to_end(ctx, &self.composer);
            }
            ui.add_space(20.0);
            let text = "Enter sends  ·  Shift+Enter for a new line";
            let text = if self.prefs.developer {
                format!("@ pins a file  ·  {text}")
            } else {
                text.to_string()
            };
            hints(ui, &format!("{text}  ·  {} commands", keys('K')));
        });
        let used = ui.cursor().top() - top;
        if (used - height).abs() > 1.0 {
            ui.data_mut(|data| data.insert_temp(height_id, used));
            ctx.request_repaint();
        }
    }

    /// The card you type in: the text, then the mode, the model and the
    /// button that sends (or stops).
    fn composer(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        let id = composer_id();
        let focused = ctx.memory(|memory| memory.has_focus(id));
        let enter = focused
            && !self.plugins.modal_open()
            && self.model_setup.is_none()
            && !self.settings_open
            && self.palette.is_none()
            && self.restore.is_none()
            && self.ask.is_none()
            && !self.voice.asking()
            && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
        self.conversation_bar(ui, ctx);
        let slash = self.plugin_suggestions(ui);
        let found: Vec<String> = mention(&self.composer)
            .map(|partial| suggest(&self.files, partial, 6))
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect();
        if focused
            && let Some(first) = found.first()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab))
        {
            complete(&mut self.composer, first);
            cursor_to_end(ctx, &self.composer);
        }
        if !found.is_empty() {
            self.file_suggestions(ui, ctx, &found);
        }

        let border = if focused { t.text_3 } else { t.border_strong };
        Frame::new()
            .fill(t.surface)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(16)
            .shadow(theme::shadow(ui.visuals().dark_mode, 2, 12))
            .inner_margin(Margin {
                left: 16,
                right: 10,
                top: 13,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !self.attachments.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        self.attachments.retain(|file| {
                            let name = file.file_name().unwrap_or_default().to_string_lossy();
                            !ui.small_button(format!("{name}  ×"))
                                .on_hover_text("Remove attachment")
                                .clicked()
                        });
                    });
                }
                ScrollArea::vertical()
                    .max_height(240.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let hint = if self.current.is_some() {
                            "Send a follow-up…"
                        } else if self.prefs.developer {
                            "Describe a task…"
                        } else {
                            "Ask anything…"
                        };
                        let hint = RichText::new(hint).color(t.text_3);
                        let field = TextEdit::multiline(&mut self.composer)
                            .id(id)
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            // Tab then picks a suggestion instead of leaving.
                            .lock_focus(!found.is_empty() || slash)
                            .hint_text(hint)
                            .ui(ui);
                        if std::mem::take(&mut self.focus_composer) {
                            field.request_focus();
                        }
                        self.voice.edited(&self.composer);
                    });
                ui.add_space(8.0);
                // One row if it all fits, or else two. Names of models and
                // levels differ in length, so it goes by what they took when
                // they were last drawn.
                let room = ui.available_width();
                let fits = |width: f32| width + ACTIONS <= room;
                let key = egui::Id::unique("composer row");
                let last = ui.data(|data| data.get_temp(key)).unwrap_or(400.0);
                let mut width = 0.0;
                if !fits(last) {
                    let modes = ui.horizontal_wrapped(|ui| self.composer_modes(ui));
                    width += modes.response.rect.width() + ui.spacing().item_spacing.x;
                }
                ui.horizontal(|ui| {
                    let start = ui.cursor().left();
                    if fits(last) {
                        self.composer_modes(ui);
                    }
                    // Their menus stay open when the row wraps: egui names a
                    // button by what's drawn before it, unless it has a name.
                    let named = |name| egui::UiBuilder::new().scope_id(Id::unique(name));
                    ui.scope_builder(named("thinking picker"), |ui| self.thinking_picker(ui));
                    self.web_switch(ui);
                    ui.scope_builder(named("plugin picker"), |ui| self.plugin_picker(ui));
                    width += ui.min_rect().right() - start;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.composer_actions(ui, ctx)
                    });
                });
                ui.data_mut(|data| data.insert_temp(key, width));
                if fits(width) != fits(last) {
                    ctx.request_discard("the composer's row fits differently now");
                }
            });
        if enter && !self.interrupt() {
            self.send(ctx, false);
        }
    }

    fn composer_modes(&mut self, ui: &mut Ui) {
        let modes = [Mode::Chat, Mode::Ask, Mode::Agent, Mode::Auto]
            .map(|mode| (mode, mode.name(), mode.help()));
        let config = self.config.as_ref();
        let chat = config.is_some_and(|(config, _)| super::from_setup(config, Purpose::Chat));
        let choices = if chat { &modes[..] } else { &modes[1..] };
        // The assistant decides for itself without Developer mode.
        if self.prefs.developer {
            widgets::segmented(ui, &mut self.prefs.mode, choices);
        }
        self.model_picker(ui);
    }

    fn composer_actions(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        let running = self
            .current
            .and_then(|index| self.tasks.get(index))
            .is_some_and(Task::running);
        if running {
            let stop = widgets::round_button(ui, Icon::Stop, "Stop (Esc)", t.text, t.bg);
            if stop.clicked() {
                self.run(Command::Stop, ctx);
            }
        } else {
            // While you talk, it waits for your last words.
            let ready = !self.composer.trim().is_empty()
                || self.voice.listening != super::voice::Listening::Off;
            if !ready && self.voice.converses() && !self.voice.conversing() {
                let (fill, ink) = (t.accent_fill, egui::Color32::WHITE);
                let name = "Talk hands-free";
                let talk = widgets::round_button(ui, Icon::Waves, name, fill, ink);
                if talk.clicked() {
                    self.converse(ctx);
                }
                ui.add_space(2.0);
                self.rest_of_actions(ui, ctx);
                return;
            }
            let (fill, ink) = if ready {
                (t.accent_fill, egui::Color32::WHITE)
            } else {
                (t.raised, t.text_3)
            };
            let send = widgets::round_button(ui, Icon::ArrowUp, "Send", fill, ink)
                .on_hover_text("Enter to send, Shift+Enter for a new line");
            if send.clicked() && ready {
                self.send(ctx, false);
            }
        }
        ui.add_space(2.0);
        self.rest_of_actions(ui, ctx);
    }

    fn rest_of_actions(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.microphone(ui, ctx);
        if widgets::icon_button(ui, Icon::Plus, "Attach files").clicked()
            && let Some(files) = rfd::FileDialog::new()
                .set_title("Attach files")
                .pick_files()
        {
            self.add_files(files);
        }
        if ui.available_width() > 32.0
            && widgets::icon_button(ui, Icon::Sliders, "Settings").clicked()
        {
            self.run(Command::Settings, ctx);
        }
    }

    /// The files the @ being typed could mean. A click (or Tab, for the
    /// first) puts one in the text.
    fn file_suggestions(&mut self, ui: &mut Ui, ctx: &egui::Context, found: &[String]) {
        let t = theme::of(ui);
        let mut pick = None;
        Frame::new()
            .fill(t.surface)
            .stroke(Stroke::new(1.0, t.border_strong))
            .corner_radius(12)
            .inner_margin(Margin::same(5))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, path) in found.iter().enumerate() {
                    let (row, ()) = widgets::row(ui, index == 0, 30.0, path, |ui| {
                        widgets::icon(ui, Icon::File, 14.0, t.text_3);
                        ui.add(Label::new(widgets::path_text(ui, path, 13.0)).truncate());
                        if index == 0 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                widgets::kbd(ui, "Tab");
                            });
                        }
                    });
                    if row.clicked() {
                        pick = Some(path.clone());
                    }
                }
            });
        ui.add_space(6.0);
        if let Some(path) = pick {
            complete(&mut self.composer, &path);
            self.focus_composer = true;
            cursor_to_end(ctx, &self.composer);
        }
    }

    fn model_picker(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let Some((config, _)) = &self.config else {
            let text = if self.demo {
                "scripted demo"
            } else {
                "no model"
            };
            ui.label(RichText::new(text).size(12.5).color(t.text_3));
            return;
        };
        // Without a [route] there's nothing for Auto to choose between.
        let roles = self.roles().filter(|_| config.route.is_some());
        let current = self
            .prefs
            .profile
            .as_ref()
            .filter(|name| config.profiles.contains_key(*name))
            .or_else(|| roles.is_none().then_some(&config.profile));
        let shown = current.map_or("Auto model", String::as_str);
        let mut chosen = None;
        let picker = ui
            .scope(|ui| {
                // A plain word until the pointer is over it.
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                widgets.inactive.bg_stroke = Stroke::NONE;
                widgets.inactive.fg_stroke.color = t.text_2;
                widgets.hovered.bg_stroke = Stroke::NONE;
                widgets::picker("model")
                    .selected_text(RichText::new(shown).size(13.0))
                    .show_ui(ui, |ui| {
                        ui.set_min_width(280.0);
                        if let Some(roles) = roles {
                            let detail = format!("{} or {}", roles.everyday, roles.coding);
                            let item = Button::selectable(current.is_none(), "Auto model")
                                .right_text(RichText::new(detail).size(12.0).color(t.text_3));
                            let response = ui.add(item);
                            let label = format!("Auto ({} or {})", roles.everyday, roles.coding);
                            widgets::name_widget(&response, egui::Role::Button, &label);
                            if response.clicked() {
                                chosen = Some(None);
                            }
                            ui.separator();
                        }
                        for (name, profile) in &config.profiles {
                            let selected = current == Some(name);
                            let model = RichText::new(&profile.model).size(12.0).color(t.text_3);
                            let item =
                                Button::selectable(selected, name.as_str()).right_text(model);
                            let response = ui.add(item);
                            let label = format!("{name} ({})", profile.model);
                            widgets::name_widget(&response, egui::Role::Button, &label);
                            if response.clicked() {
                                chosen = Some(Some(name.clone()));
                            }
                        }
                    })
                    .response
            })
            .inner
            .on_hover_text("The model for new tasks: yours in anvil.toml, and those setup added");
        widgets::name_widget(&picker, egui::Role::ComboBox, "Model");
        if let Some(profile) = chosen {
            self.prefs.profile = profile;
        }
    }

    fn model_status(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        let Some(models) = &self.models else {
            let text = if self.demo {
                "Demo, no server"
            } else {
                "No server"
            };
            ui.label(RichText::new(text).size(12.0).color(t.text_2));
            return;
        };
        let state = models.state();
        let (light, words) = state.words();
        let color = match light {
            Light::Ready => t.good,
            Light::Busy => t.warn,
            Light::Off => t.text_3,
        };
        if light == Light::Busy {
            ui.add(egui::Spinner::new().size(11.0).color(color));
        } else {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, color);
        }
        ui.label(RichText::new(words).size(12.0).color(t.text_2));
        if let Some(error) = models.error() {
            ui.label(RichText::new("Failed").size(12.0).color(t.bad))
                .on_hover_text(error);
        }
        let idle = !self.tasks.iter().any(Task::running) && !models.busy();
        match state {
            State::Loading(_) => {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
                if ui.small_button("Stop loading").clicked() {
                    models.stop_load();
                    for task in self.tasks.iter_mut().filter(|task| task.running()) {
                        task.stop();
                    }
                }
            }
            State::Open(open) if idle => {
                let names = open
                    .iter()
                    .map(|model| model.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" and ");
                let help = format!(
                    "Close {names} and free its memory. This affects other clients using it."
                );
                if ui.small_button("Close").on_hover_text(help).clicked() {
                    self.run(Command::CloseModel, ctx);
                }
            }
            State::NoneOpen if idle => {
                if let Some(name) = self.next_profile()
                    && ui.small_button(format!("Load {name}")).clicked()
                {
                    self.run(Command::LoadModel, ctx);
                }
            }
            _ => {}
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = theme::of(ui);
        let small = |text: String| RichText::new(text).size(12.0).color(t.text_2);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.spacing_mut().button_padding = vec2(7.0, 1.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                self.model_status(ui, ctx);
            });
            if let Some(task) = self.current.and_then(|index| self.tasks.get(index)) {
                if let Some(stats) = &task.thread.last {
                    if let Some(speed) = stats.tokens_per_second {
                        ui.label(small(format!("{speed:.0} tok/s")))
                            .on_hover_text("The latest reply's generation speed");
                    }
                    if let (Some(cached), Some(prompt)) = (stats.cached_tokens, stats.prompt_tokens)
                        && prompt > 0
                    {
                        let rate = 100.0 * f64::from(cached) / f64::from(prompt);
                        ui.label(small(format!("{rate:.0}% cached"))).on_hover_text(format!(
                            "{cached} of the latest prompt's {prompt} tokens came from the KV cache"
                        ));
                    }
                }
                if task.thread.budget.total > 0 {
                    budget_meter(ui, &task.thread.budget);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.saving_battery() {
                    ui.label(small("On battery: thinking less".to_string()))
                        .on_hover_text(
                            "While this computer runs on its battery, models think as little as \
                         they allow. Switch it off in Settings → Models → Save battery.",
                        );
                }
                if let Some((used, total)) = self.gpu.memory() {
                    let gib = |mib: u32| f64::from(mib) / 1024.0;
                    ui.label(small(format!(
                        "VRAM {:.1} / {:.1} GB",
                        gib(used),
                        gib(total)
                    )))
                    .on_hover_text("GPU memory in use (nvidia-smi)");
                } else if let Some(bytes) =
                    self.server_memory.as_ref().and_then(ServerMemory::bytes)
                {
                    let gb = bytes as f64 / f64::from(1u32 << 30);
                    ui.label(small(format!("Model RAM {gb:.1} GB")))
                        .on_hover_text("Memory the model's llama-server uses now");
                }
            });
        });
    }

    pub(super) fn changes(&mut self, ui: &mut Ui) {
        let Some(task) = self.current.and_then(|index| self.tasks.get_mut(index)) else {
            return;
        };
        let has_sandbox = task.sandbox.is_some() || task.demo;
        let state = changes::State {
            running: task.running(),
            can_apply: !task.running() && has_sandbox && !task.settled,
            can_undo: task.applied,
            settled: task.settled,
            no_sandbox: !has_sandbox && !task.settled,
            edited: !task.thread.changed.is_empty(),
        };
        let split = &mut self.prefs.split_diff;
        let request = changes::panel(ui, &mut task.review, state, split);
        match request {
            Some(Request::Apply) => self.run(Command::Apply, ui.ctx()),
            Some(Request::Discard) => self.run(Command::Discard, ui.ctx()),
            Some(Request::Undo) => self.run(Command::UndoApply, ui.ctx()),
            Some(Request::Reload) => self.review(Request::Reload),
            Some(Request::Open) => self.open_change(),
            None => {}
        }
    }
}

/// A task in the sidebar: its status, its title, and when it started. True
/// if clicked.
/// What you clicked in a chat's row.
enum RowClick {
    Open,
    Delete,
}

/// A chat in the list. Its trash button shows where the pointer is, or on
/// the chat you're in, and not while it runs or applies.
fn task_row(ui: &mut Ui, task: &Task, selected: bool, can_delete: bool) -> Option<RowClick> {
    let t = theme::of(ui);
    let status = task.status();
    let mut delete = false;
    let (row, ()) = widgets::row(ui, selected, 56.0, &task.title, |ui| {
        let full = ui.max_rect();
        let trash = (selected || ui.rect_contains_pointer(full)) && can_delete;
        let mut rect = full;
        if trash {
            rect.max.x -= 30.0;
            let place = egui::Rect::from_min_size(
                egui::pos2(full.right() - 28.0, full.center().y - 14.0),
                Vec2::splat(28.0),
            );
            let name = format!("Delete {}", task.title);
            delete = widgets::at(ui, place, |ui| {
                widgets::icon_button(ui, Icon::Trash, &name).clicked()
            });
        }
        let dot = egui::Rect::from_min_size(rect.min + vec2(0.0, 13.0), Vec2::splat(12.0));
        widgets::at(ui, dot, |ui| widgets::status_dot(ui, status));
        let mut line = |top: f32, height: f32, text: RichText| {
            let place = egui::Rect::from_min_max(
                rect.min + vec2(20.0, top),
                egui::pos2(rect.right(), rect.top() + top + height),
            );
            widgets::at(ui, place, |ui| ui.add(Label::new(text).truncate()));
        };
        line(8.0, 20.0, RichText::new(&task.title).size(13.5));
        // The step it's on says more than "running" alone.
        let steps = task.thread.items.iter().rev().find_map(|item| match item {
            Item::Card(card) => Some(card.step),
            _ => None,
        });
        let mut about = theme::status_name(status).to_string();
        if task.running()
            && let Some(step) = steps
        {
            about = format!("{about} · step {step}");
        }
        if let Some(started) = task.started {
            about = format!("{about} · {}", ago(started.elapsed()));
        }
        line(30.0, 17.0, RichText::new(about).size(12.0).color(t.text_3));
    });
    if delete {
        Some(RowClick::Delete)
    } else if row.clicked() {
        Some(RowClick::Open)
    } else {
        None
    }
}

/// A line of shortcuts, small and centered.
fn hints(ui: &mut Ui, text: &str) {
    let color = theme::of(ui).text_3;
    ui.vertical_centered(|ui| {
        ui.add(Label::new(RichText::new(text).size(12.0).color(color)).truncate());
    });
}

fn text_width(ui: &Ui, text: &RichText) -> f32 {
    egui::WidgetText::from(text.clone())
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
}

/// "Documents" for `C:\Users\Rod\Documents\Anvil`.
fn parent_name(path: &std::path::Path) -> String {
    path.parent().map(folder_name).unwrap_or_default()
}

/// Puts the composer's cursor after its last letter (egui keeps it where it
/// was when the text is changed from outside).
pub(super) fn cursor_to_end(ctx: &egui::Context, text: &str) {
    let id = composer_id();
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let end = CCursor::new(text.chars().count());
    state.cursor.set_char_range(Some(CCursorRange::one(end)));
    TextEdit::store_state(ctx, id, state);
}
