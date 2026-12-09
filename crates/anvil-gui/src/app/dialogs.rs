//! The dialogs over the window: the command palette (Ctrl+K) and Settings.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, DragValue, Frame, Id, Key, Label, Layout, Margin, Modal,
    RichText, ScrollArea, Stroke, TextEdit, Ui, vec2,
};

use super::App;
use crate::palette;
use crate::theme::{self, Choice};
use crate::widgets::{self, Icon};

/// A dialog's window: a rounded box with a shadow over a dimmed window.
/// `top`: that far from the top, else in the middle.
fn modal(ctx: &egui::Context, name: &str, top: Option<f32>) -> Modal {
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

impl App {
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

            let found = palette::matching(&palette.query);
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
                                        widgets::kbd(ui, keys);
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
        let t = theme::of(ui);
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
            divider(ui);
            setting(ui, "Coding model", "Code changes and tests", |ui| {
                role_picker(ui, "Coding model", &mut prefs.coding, &route.coding, config);
            });
            ui.add_space(14.0);
        }
        widgets::section(ui, "Agent");
        ui.add_space(6.0);
        let help = "How long the model thinks before it acts.";
        setting(ui, "Reasoning effort", help, |ui| {
            let shown = prefs
                .reasoning_effort
                .clone()
                .unwrap_or("The profile's".into());
            let picker = widgets::picker("effort")
                .selected_text(shown)
                .width(130.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut prefs.reasoning_effort, None, "The profile's");
                    for effort in anvil_config::REASONING_EFFORTS {
                        ui.selectable_value(
                            &mut prefs.reasoning_effort,
                            Some(effort.to_string()),
                            effort,
                        );
                    }
                })
                .response;
            widgets::name_widget(&picker, egui::Role::ComboBox, "Reasoning effort");
        });
        divider(ui);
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
        let default = defaults
            .map(|(_, verify)| verify.as_str())
            .filter(|verify| !verify.is_empty())
            .unwrap_or("none");
        let help = "Run after each edit; the model fixes what fails.";
        setting(ui, "Verify command", help, |ui| {
            let hint = RichText::new(format!("anvil.toml: {default}")).color(t.text_3);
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
        widgets::section(ui, "Commands that never ask");
        ui.add_space(6.0);
        let mut remove = None;
        for (index, command) in prefs.always.iter().enumerate() {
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
            prefs.always.remove(index);
        }
        if prefs.always.is_empty() {
            let text = "None. \"Always allow\" on a command's card adds it here.";
            ui.label(RichText::new(text).size(13.0).color(t.text_3));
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
}

/// A setting: its name and what it does on the left, its control on the
/// right.
fn setting(ui: &mut Ui, name: &str, help: &str, control: impl FnOnce(&mut Ui)) {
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

fn divider(ui: &mut Ui) {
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
