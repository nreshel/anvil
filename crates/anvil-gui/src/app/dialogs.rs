//! The dialogs over the window: the command palette (Ctrl+K), Settings, and
//! the questions before something you can't take back.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, DragValue, Frame, Id, Key, Label, Layout, Margin, Modal,
    RichText, ScrollArea, Stroke, TextEdit, Ui, vec2,
};

use super::{After, App, Ask, folder_name};
use crate::changes::Request;
use crate::palette;
use crate::theme::{self, Choice};
use crate::widgets::{self, Icon};

/// A dialog's window: a rounded box with a shadow over a dimmed window.
/// `top`: that far from the top, else in the middle.
pub(super) fn modal(ctx: &egui::Context, name: &str, top: Option<f32>) -> Modal {
    let dark = ctx.theme() == egui::Theme::Dark;
    let t = theme::tokens(dark);
    let id = Id::unique(name);
    // A new area is measured once inside its default size: as tall as the
    // window, or long contents would be cut at egui's 400 points.
    let mut area = Modal::default_area(id).default_size(ctx.content_rect().size());
    if let Some(top) = top {
        area = area.anchor(Align2::CENTER_TOP, vec2(0.0, top));
    }
    Modal::new(id)
        .area(area)
        .backdrop_color(Color32::from_black_alpha(if dark { 140 } else { 70 }))
        .frame(
            Frame::new()
                .fill(t.surface)
                .stroke(Stroke::new(1.0, t.border_strong))
                .corner_radius(14)
                .shadow(theme::shadow(dark, 10, 34)),
        )
}

/// What you chose in a [`confirm`] dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Yes,
    /// The other way to go on: "Don't save".
    No,
    Cancel,
}

/// A question with up to three answers; `None` until you give one. Enter says
/// yes, but not to something that can't be taken back (`danger`).
pub(super) fn confirm(
    ctx: &egui::Context,
    title: &str,
    text: &str,
    yes: &str,
    no: Option<&str>,
    danger: bool,
) -> Option<Answer> {
    let mut answer = None;
    let modal = modal(ctx, "confirm", None).show(ctx, |ui| {
        let t = theme::of(ui);
        ui.set_width(430.0);
        Frame::new().inner_margin(24).show(ui, |ui| {
            ui.label(theme::semibold(title).size(16.0));
            ui.add_space(8.0);
            let text = RichText::new(text).size(13.5).color(t.text_2);
            ui.add(Label::new(text).wrap());
            ui.add_space(18.0);
            let size = vec2(ui.available_width(), 32.0);
            let layout = Layout::right_to_left(Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                let mut buttons = vec![(widgets::primary_button(ui, yes), Answer::Yes)];
                if let Some(no) = no {
                    buttons.push((ui.button(no), Answer::No));
                }
                buttons.push((ui.button("Cancel"), Answer::Cancel));
                // The keyboard is in here, not in what's behind the dialog.
                if !buttons.iter().any(|(button, _)| button.has_focus()) {
                    let first = if danger { buttons.len() - 1 } else { 0 };
                    buttons[first].0.request_focus();
                }
                let clicked = buttons.iter().find(|(button, _)| button.clicked());
                answer = clicked.map(|(_, answer)| *answer);
            });
        });
    });
    if answer.is_none() && modal.should_close() {
        answer = Some(Answer::Cancel);
    }
    answer
}

/// "a.rs", "a.rs and b.rs", "a.rs, b.rs and 3 more".
pub(super) fn list(files: &[String]) -> String {
    match files {
        [] => "no files".to_string(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

impl App {
    /// The question in `ask`, and what your answer does.
    pub(super) fn ask_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.ask.clone() else {
            return;
        };
        let save_first = "Save your edits first?";
        let (title, text, yes, no) = match &ask {
            Ask::Close(root, _, path) => (
                save_first,
                format!(
                    "{} has edits you haven't saved. Closing it throws them away.",
                    super::files::relative(root, path)
                ),
                "Save",
                Some("Don't save"),
            ),
            Ask::Apply => (
                save_first,
                format!(
                    "You have unsaved edits in {}. Only what's saved is applied.",
                    list(&self.unsaved_here(false))
                ),
                "Save and apply",
                None,
            ),
            Ask::Discard => (
                "Discard this chat's changes?",
                self.discard_text(),
                "Discard",
                None,
            ),
            Ask::Send => {
                let files = list(&self.unsaved_here(true));
                let mut text =
                    format!("You have unsaved edits in {files}. Anvil only sees what's saved.");
                if self.current.is_none() {
                    text.push_str(
                        " Without them, they stay open in your project's files: New chat takes you back there.",
                    );
                }
                (save_first, text, "Save and send", Some("Send without them"))
            }
            Ask::Web => (
                "Let the model search the web?",
                self.web_text(),
                "Switch on",
                None,
            ),
            Ask::Quit => (
                "Save your edits before you close Anvil?",
                format!(
                    "You have unsaved edits in {}.",
                    list(&{
                        let mut files = self.unsaved(|_| true);
                        files.extend(self.plugins.dirty_file().map(str::to_owned));
                        files
                    })
                ),
                "Save all and close",
                Some("Close without saving"),
            ),
        };
        let danger = ask == Ask::Discard;
        let Some(answer) = confirm(ctx, title, &text, yes, no, danger) else {
            return;
        };
        self.ask = None;
        match (ask, answer) {
            (_, Answer::Cancel) => {}
            (Ask::Close(root, setup, path), answer) => {
                let close = answer == Answer::No || self.save_file(&root, setup, &path);
                if close && let Some(desk) = self.workspace.at(&root, setup) {
                    desk.close(&path);
                }
            }
            (Ask::Apply, _) => {
                // Your edits get their snapshot first: `go_on` applies then.
                if self.save_here(false) {
                    self.after = self.current.map(|index| (index, After::Apply));
                }
            }
            (Ask::Discard, _) => self.review(Request::Discard),
            (Ask::Web, _) => {
                self.prefs.web.on = true;
                self.prefs.web.explained = true;
                self.focus_composer = true;
            }
            (Ask::Send, Answer::No) => self.send(ctx, true),
            (Ask::Send, _) => {
                if self.save_here(true) {
                    self.send(ctx, false);
                }
            }
            (Ask::Quit, answer) => {
                if answer == Answer::No || (self.plugins.save_file() && self.save_all(|_| true)) {
                    self.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// What goes away with the current chat's sandbox.
    fn discard_text(&self) -> String {
        let task = self.current.and_then(|index| self.tasks.get(index));
        let Some(task) = task else {
            return String::new();
        };
        let mut text = format!(
            "The sandbox and everything in it goes away, and that can't be undone. {} stays as it is.",
            folder_name(&task.project)
        );
        let root = task.root();
        let files = task.review.files.iter().filter(|file| file.by_hand);
        let mut yours: Vec<String> = files.map(|file| file.path.clone()).collect();
        yours.extend(self.unsaved(|desk| !desk.setup && desk.root == root));
        yours.sort();
        yours.dedup();
        if !yours.is_empty() {
            let yours = list(&yours);
            text.push_str(&format!("\n\nThat includes your own edits in {yours}."));
        }
        text
    }

    pub(super) fn palette(&mut self, ctx: &egui::Context) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        let mut chosen = None;
        let modal = modal(ctx, "palette", Some(90.0)).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(560.0);
            // After that, an area gets the height it had last frame. Filter
            // the list and it shrinks; this lets it grow again.
            ui.set_max_height((ctx.content_rect().height() - 180.0).max(200.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            Frame::new()
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        widgets::icon(ui, Icon::Search, 17.0, t.text_3);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            widgets::kbd(ui, "Esc");
                            let field = ui.add(
                                TextEdit::singleline(&mut palette.query)
                                    .hint_text(RichText::new("Type a command…").color(t.text_3))
                                    .font(egui::FontId::proportional(15.0))
                                    .frame(Frame::NONE)
                                    .margin(Margin::ZERO)
                                    .align(Align2::LEFT_CENTER)
                                    .desired_width(ui.available_width()),
                            );
                            field.request_focus();
                            if field.changed() {
                                palette.selected = 0;
                            }
                        });
                    });
                });
            line(ui);

            let mut found = palette::matching(&palette.query);
            if !self.prefs.developer {
                found.retain(|(command, _)| !command.for_developers());
            }
            let (up, down, enter) = ui.input(|input| {
                (
                    input.key_pressed(Key::ArrowUp),
                    input.key_pressed(Key::ArrowDown),
                    input.key_pressed(Key::Enter),
                )
            });
            if down {
                palette.selected += 1;
            }
            if up {
                palette.selected = palette.selected.saturating_sub(1);
            }
            palette.selected = palette.selected.min(found.len().saturating_sub(1));

            ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 8,
                        right: 8,
                        top: 4,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        let mut group = "";
                        for (index, (command, name)) in found.iter().enumerate() {
                            if command.group() != group {
                                group = command.group();
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(10.0);
                                    widgets::section(ui, group);
                                });
                                ui.add_space(4.0);
                            }
                            let selected = index == palette.selected;
                            let (row, ()) = widgets::row(ui, selected, 36.0, name, |ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                let color = if selected { t.accent } else { t.text_3 };
                                widgets::icon(ui, command.icon(), 15.0, color);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if let Some(keys) = command.shortcut() {
                                        widgets::kbd(ui, &keys);
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(Label::new(*name).truncate());
                                    });
                                });
                            });
                            if selected && (up || down) {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                chosen = Some(*command);
                            }
                        }
                        if found.is_empty() {
                            ui.add_space(14.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("No command by that name").color(t.text_3));
                            });
                            ui.add_space(10.0);
                        }
                    });
            });
            if enter {
                chosen = found.get(palette.selected).map(|(command, _)| *command);
            }
        });
        if chosen.is_some() || modal.should_close() {
            self.palette = None;
        }
        if let Some(command) = chosen {
            self.run(command, ctx);
        }
    }

    pub(super) fn settings(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            // Read again next time: the assistant may have added to it, and
            // setup may have downloaded a model.
            self.about_you = None;
            self.kept_models = None;
            self.kept_error = None;
            self.elsewhere = None;
            return;
        }
        let config_path: Option<PathBuf> = self.config.as_ref().map(|(_, path)| path.clone());
        let defaults = self
            .config
            .as_ref()
            .map(|(config, _)| (config.agent.max_steps, config.agent.verify_command.clone()));
        let mut close = false;
        let modal = modal(ctx, "settings", None).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(600.0);
            let room = (ctx.content_rect().height() - 120.0).max(200.0);
            ui.set_max_height(room);
            Frame::new()
                .inner_margin(Margin {
                    left: 24,
                    right: 14,
                    top: 16,
                    bottom: 12,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::semibold("Settings").size(17.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            close = widgets::icon_button(ui, Icon::Cross, "Close").clicked();
                        });
                    });
                });
            line(ui);
            ScrollArea::vertical().show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 24,
                        right: 24,
                        top: 16,
                        bottom: 20,
                    })
                    .show(ui, |ui| {
                        self.settings_rows(ui, ctx, config_path.as_deref(), defaults.as_ref());
                        ui.add_space(4.0);
                        let text = "Changes apply to the tasks you start from now on.";
                        ui.label(RichText::new(text).size(12.0).color(t.text_3));
                    });
            });
        });
        if close || modal.should_close() {
            self.settings_open = false;
        }
    }

    fn settings_rows(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        config_path: Option<&Path>,
        defaults: Option<&(u32, String)>,
    ) {
        let sets_up = cfg!(any(target_os = "macos", windows)) && !self.demo;
        if sets_up || self.models_root.is_some() {
            widgets::section(ui, "Models");
            ui.add_space(6.0);
        }
        if sets_up {
            setting(
                ui,
                "Local model setup",
                "Find, tune and test a model on this computer",
                |ui| {
                    let enabled = !self.explicit_config
                        && !self.tasks.iter().any(super::Task::running)
                        && !self.models.as_ref().is_some_and(super::Models::busy);
                    if ui
                        .add_enabled(enabled, egui::Button::new("Set up a model…"))
                        .on_disabled_hover_text(if self.explicit_config {
                            "Restart without --config to use local model setup."
                        } else {
                            "Wait for the current task or model load to finish."
                        })
                        .clicked()
                    {
                        self.settings_open = false;
                        self.open_model_setup(ctx);
                    }
                },
            );
            divider(ui);
            let help = "On battery, models think as little as they allow";
            setting(ui, "Save battery", help, |ui| {
                widgets::switch(ui, &mut self.prefs.save_battery, "Save battery");
            });
            divider(ui);
        }
        if sets_up {
            self.tuning_settings(ui, ctx);
        }
        if self.models_root.is_some() {
            self.check_model_news(ctx);
            self.better_models_settings(ui, ctx);
            self.kept_models_settings(ui, ctx);
            self.kept_models_error(ui);
        }
        if sets_up || self.models_root.is_some() {
            ui.add_space(16.0);
        }
        let prefs = &mut self.prefs;
        widgets::section(ui, "Appearance");
        ui.add_space(6.0);
        setting(ui, "Theme", "", |ui| {
            let choices = [Choice::System, Choice::Dark, Choice::Light]
                .map(|choice| (choice, choice.name(), ""));
            if widgets::segmented(ui, &mut prefs.theme, &choices) {
                theme::choose(ctx, prefs.theme);
            }
        });

        ui.add_space(14.0);
        widgets::section(ui, "Developer mode");
        ui.add_space(6.0);
        let mut on = self.prefs.developer;
        let help = "Projects, the coding modes, a sandbox to review, files and a terminal";
        setting(ui, "Developer mode", help, |ui| {
            widgets::switch(ui, &mut on, "Developer mode");
        });
        if on != self.prefs.developer {
            self.set_developer(on);
        }
        // Only the assistant reads it.
        if !self.prefs.developer {
            ui.add_space(14.0);
            self.about_you_settings(ui);
            ui.add_space(14.0);
            self.documents_settings(ui);
        }
        let prefs = &mut self.prefs;

        ui.add_space(14.0);
        if let Some((config, _)) = &self.config
            && let Some(route) = &config.route
        {
            widgets::section(ui, "Auto model");
            ui.add_space(6.0);
            setting(ui, "Everyday model", "Questions and everyday tasks", |ui| {
                role_picker(
                    ui,
                    "Everyday model",
                    &mut prefs.everyday,
                    &route.everyday,
                    config,
                );
            });
            if prefs.developer {
                divider(ui);
                setting(ui, "Coding model", "Code changes and tests", |ui| {
                    role_picker(ui, "Coding model", &mut prefs.coding, &route.coding, config);
                });
            }
            ui.add_space(14.0);
        }
        if prefs.developer {
            self.agent_settings(ui, defaults);
        }
        self.web_settings(ui);
        self.voice_settings(ui);

        let prefs = &mut self.prefs;
        if prefs.developer {
            commands_that_never_ask(ui, &mut prefs.always);
        }
        if !prefs.plugins.tools.is_empty() {
            ui.add_space(14.0);
            widgets::section(ui, "Plugin tools that never ask");
            ui.add_space(6.0);
        }
        prefs.plugins.tools.retain(|key| {
            let mut keep = true;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Trash, "Ask about this tool again").clicked()
                    {
                        keep = false;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // "time/clock/get_time", without the hash behind it.
                        let name = key.rsplit_once(' ').map_or(key.as_str(), |(name, _)| name);
                        let text = RichText::new(name).monospace();
                        ui.add(Label::new(text).truncate());
                    });
                });
            });
            keep
        });
        ui.add_space(14.0);
        self.remote_settings(ui);

        if !self.prefs.developer {
            ui.add_space(10.0);
            return;
        }
        ui.add_space(14.0);
        widgets::section(ui, "Configuration");
        ui.add_space(6.0);
        let help = config_path.map_or("Not found".to_string(), |path| path.display().to_string());
        setting(ui, "anvil.toml", &help, |ui| {
            if let Some(path) = config_path
                && ui.button("Open").clicked()
            {
                super::open_file(path);
            }
        });
        ui.add_space(10.0);
    }

    /// What the assistant knows about you: whether it may, and the note
    /// itself, saved as you type.
    fn about_you_settings(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        widgets::section(ui, "About you");
        ui.add_space(6.0);
        let help = "Anvil reads this in every chat, and asks before it adds to it";
        setting(ui, "Memory", help, |ui| {
            widgets::switch(ui, &mut self.prefs.remember, "Memory");
        });
        let Some(memory) = self.memory.clone() else {
            return;
        };
        if !self.prefs.remember {
            return;
        }
        ui.add_space(6.0);
        let text = self.about_you.get_or_insert_with(|| memory.read());
        let hint = "Nothing yet. Write what Anvil should know about you, or tell it in a chat.";
        let field = ui.add(
            TextEdit::multiline(text)
                .hint_text(RichText::new(hint).color(t.text_3))
                .desired_rows(5)
                .desired_width(ui.available_width())
                .margin(Margin::symmetric(9, 6)),
        );
        widgets::name_widget(&field, egui::Role::MultilineTextInput, "About you");
        let saved = if field.changed() {
            memory.write(text)
        } else {
            Ok(())
        };
        if let Err(error) = saved {
            self.error = Some(format!(
                "Anvil couldn't save what it knows about you: {error}"
            ));
        }
    }

    /// The coding agent's settings, for Developer mode.
    fn agent_settings(&mut self, ui: &mut Ui, defaults: Option<&(u32, String)>) {
        let t = theme::of(ui);
        let prefs = &mut self.prefs;
        widgets::section(ui, "Agent");
        ui.add_space(6.0);
        let default = defaults.map_or(30, |(steps, _)| *steps);
        let help = format!("The agent stops and asks after this many. anvil.toml says {default}.");
        setting(ui, "Steps before asking", &help, |ui| {
            let mut steps = prefs.max_steps.unwrap_or(default);
            let field = ui
                .add(DragValue::new(&mut steps).range(1..=500))
                .on_hover_text("Drag, or click to type");
            if field.changed() {
                prefs.max_steps = Some(steps);
            }
            if prefs.max_steps.is_some()
                && widgets::icon_button(ui, Icon::Undo, "Back to anvil.toml's").clicked()
            {
                prefs.max_steps = None;
            }
        });
        divider(ui);
        // Without one of yours, Anvil's choice for the project, in a sandbox.
        let default = defaults
            .map(|(_, verify)| verify.as_str())
            .filter(|verify| !verify.is_empty())
            .map_or_else(
                || AUTOMATIC.to_string(),
                |verify| format!("anvil.toml: {verify}"),
            );
        let help = "After each edit; the model fixes what fails. none: off";
        setting(ui, "Verify command", help, |ui| {
            let hint = RichText::new(default).color(t.text_3);
            ui.add(
                TextEdit::singleline(&mut prefs.verify)
                    .hint_text(hint)
                    .font(egui::TextStyle::Monospace)
                    .margin(Margin::symmetric(9, 6))
                    .desired_width(250.0),
            );
        });
        divider(ui);
        let help = "Works on a copy (a git worktree) that you review, then apply.";
        setting(ui, "Sandbox", help, |ui| {
            widgets::switch(ui, &mut prefs.sandbox, "Sandbox");
        });

        ui.add_space(14.0);
    }
}

/// What an empty Verify command means without one in anvil.toml.
const AUTOMATIC: &str = "The project's own";

/// The commands you said always to allow, each with a way to take it back.
fn commands_that_never_ask(ui: &mut Ui, always: &mut Vec<String>) {
    let t = theme::of(ui);
    ui.add_space(14.0);
    widgets::section(ui, "Commands that never ask");
    ui.add_space(6.0);
    let mut remove = None;
    for (index, command) in always.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Trash, "Ask about this one again").clicked() {
                    remove = Some(index);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = RichText::new(command).monospace();
                    ui.add(Label::new(text).truncate());
                });
            });
        });
    }
    if let Some(index) = remove {
        always.remove(index);
    }
    if always.is_empty() {
        let text = "None. \"Always allow\" on a command's card adds it here.";
        ui.label(RichText::new(text).size(13.0).color(t.text_3));
    }

    ui.add_space(14.0);
}

/// A setting: its name and what it does on the left, its control on the
/// right.
pub(super) fn setting(ui: &mut Ui, name: &str, help: &str, control: impl FnOnce(&mut Ui)) {
    let t = theme::of(ui);
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            control(ui);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                if help.is_empty() {
                    ui.add_space(8.5);
                }
                ui.label(RichText::new(name).size(14.0));
                if !help.is_empty() {
                    let text = RichText::new(help).size(12.0).color(t.text_3);
                    ui.add(Label::new(text).truncate());
                }
            });
        });
    });
}

/// A thin line across the dialog.
fn line(ui: &mut Ui) {
    let t = theme::of(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, t.border));
}

pub(super) fn divider(ui: &mut Ui) {
    ui.add_space(5.0);
    line(ui);
    ui.add_space(5.0);
}

/// Picks one of Auto's two models; `None` keeps anvil.toml's.
fn role_picker(
    ui: &mut Ui,
    label: &str,
    choice: &mut Option<String>,
    default: &str,
    config: &anvil_config::Config,
) {
    let keep = format!("{default} (anvil.toml)");
    let picker = widgets::picker(label)
        .selected_text(
            choice
                .as_ref()
                .filter(|name| config.profiles.contains_key(*name))
                .unwrap_or(&keep),
        )
        .show_ui(ui, |ui| {
            ui.selectable_value(choice, None, keep);
            for name in config.profiles.keys() {
                ui.selectable_value(choice, Some(name.clone()), name);
            }
        })
        .response
        .on_hover_text("One of the two models Auto picks from");
    widgets::name_widget(&picker, egui::Role::ComboBox, label);
}
