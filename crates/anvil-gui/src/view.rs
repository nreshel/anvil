//! Draws a task's thread: your message, the plan, the model's reasoning,
//! one card per tool call, the questions that wait for you.
//!
//! egui is "immediate mode": every frame, the whole window is described
//! again from the app's data, and egui works out what changed. That is
//! simple (no widget objects to keep in sync), but a thread of hundreds of
//! cards would be laid out 60 times a second. So the thread is "virtualized":
//! each item's height is remembered, and items outside the visible part only
//! reserve their space instead of being drawn.

use eframe::egui::{self, RichText, Ui};

use crate::theme;
use crate::thread::{CardState, Item, Thread};

/// Remembered between frames, per task.
#[derive(Default)]
pub struct ThreadView {
    /// Each item's height (with the spacing after it); 0 until measured.
    heights: Vec<f32>,
    /// The width the heights were measured at: another width, another layout.
    width: f32,
}

/// What you clicked in the thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    /// Allow (true) or deny an approval; go on (true) or stop at a limit.
    Decide(bool),
    /// Allow, and never ask again for this command.
    AlwaysAllow(String),
    /// Send the reply box's text as the answer.
    Answer,
}

/// Extra height drawn above and below the visible part, so fast scrolling
/// doesn't show gaps.
const MARGIN: f32 = 400.0;

pub fn show(
    ui: &mut Ui,
    view: &mut ThreadView,
    thread: &Thread,
    waiting: bool,
    finished_ok: bool,
    reply: &mut String,
) -> Option<Click> {
    let mut click = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_viewport(ui, |ui, viewport| {
            let width = ui.available_width();
            if (width - view.width).abs() > 0.5 {
                view.heights.clear();
                view.width = width;
            }
            view.heights.resize(thread.items.len(), 0.0);
            let mut y = 0.0;
            for (index, item) in thread.items.iter().enumerate() {
                let height = view.heights[index];
                let visible = height == 0.0
                    || (y + height >= viewport.min.y - MARGIN && y <= viewport.max.y + MARGIN);
                if visible {
                    let top = ui.cursor().top();
                    // `push_id`: widgets inside (collapsing cards) keep their
                    // state per item, even as items are added.
                    ui.push_id(index, |ui| {
                        if let Some(clicked) = draw(ui, item, waiting, finished_ok, reply) {
                            click = Some(clicked);
                        }
                    });
                    view.heights[index] = (ui.cursor().top() - top).max(1.0);
                } else {
                    ui.add_space(height);
                }
                y += view.heights[index];
            }
        });
    click
}

fn draw(
    ui: &mut Ui,
    item: &Item,
    waiting: bool,
    finished_ok: bool,
    reply: &mut String,
) -> Option<Click> {
    let dark = ui.visuals().dark_mode;
    match item {
        Item::User(text) => {
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("You").small().weak());
                    ui.label(text);
                });
        }
        Item::Plan(steps) => {
            ui.label(RichText::new("Plan").strong());
            for step in steps {
                // The agent doesn't say which plan step it's on, so the list
                // is ticked off when the task is done (see LEARNING.md).
                let mark = if finished_ok { "☑" } else { "☐" };
                ui.label(format!("{mark} {step}"));
            }
        }
        Item::Thinking { text, live } => {
            let title = if *live { "Thinking…" } else { "Thought" };
            egui::CollapsingHeader::new(RichText::new(title).weak())
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(RichText::new(text).weak());
                });
            if *live {
                // The last line, so you see it move while it's folded.
                let last = text.lines().last().unwrap_or("");
                ui.label(RichText::new(last).weak().small());
            }
        }
        Item::Card(card) => {
            let (mark, color) = match card.state {
                CardState::Running => ("…", theme::ACCENT),
                CardState::Ok => ("✔", theme::good(dark)),
                CardState::Failed => ("✖", theme::bad(dark)),
            };
            egui::Frame::new()
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let header = format!("{} {}", icon(card.tool), card.title);
                    let id = ui.make_persistent_id("card");
                    egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        id,
                        false,
                    )
                    .show_header(ui, |ui| {
                        ui.label(header);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if card.state == CardState::Running {
                                ui.spinner();
                            } else {
                                ui.label(RichText::new(mark).color(color));
                            }
                        });
                    })
                    .body(|ui| detail(ui, &card.detail, dark));
                });
        }
        Item::Check { passed, summary } => {
            let (mark, color) = if *passed {
                ("✔ Check passed", theme::good(dark))
            } else {
                ("✖ Check failed", theme::bad(dark))
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(mark).color(color).strong());
                ui.label(RichText::new(summary).weak());
            });
        }
        Item::Note(text) => {
            ui.label(RichText::new(text).italics().weak());
        }
        Item::Approval {
            what,
            command,
            answer,
        } => {
            return card_frame(ui, |ui| {
                let mut click = None;
                match command {
                    Some(command) => {
                        ui.label(RichText::new("Run this command?").strong());
                        ui.label(RichText::new(command).code());
                    }
                    None => {
                        ui.label(RichText::new("Allow this?").strong());
                        ui.label(RichText::new(what).code());
                    }
                }
                match answer {
                    None if waiting => {
                        ui.horizontal(|ui| {
                            if ui.button("Allow once").clicked() {
                                click = Some(Click::Decide(true));
                            }
                            if let Some(command) = command
                                && ui
                                    .button("Always allow this command")
                                    .on_hover_text(
                                        "Runs without asking from now on (Settings lists them)",
                                    )
                                    .clicked()
                            {
                                click = Some(Click::AlwaysAllow(command.clone()));
                            }
                            if ui.button("Deny").clicked() {
                                click = Some(Click::Decide(false));
                            }
                        });
                    }
                    Some(true) => {
                        ui.label(RichText::new("Allowed").color(theme::good(dark)));
                    }
                    _ => {
                        ui.label(RichText::new("Denied").color(theme::bad(dark)));
                    }
                }
                click
            });
        }
        Item::Question { text, answer } => {
            return card_frame(ui, |ui| {
                let mut click = None;
                ui.label(RichText::new("The model asks").small().weak());
                inline_code(ui, text);
                match answer {
                    None if waiting => {
                        ui.horizontal(|ui| {
                            let field = ui.add(
                                egui::TextEdit::singleline(reply)
                                    .hint_text("Your answer (Enter sends; empty ends the run)")
                                    .desired_width(ui.available_width() - 70.0),
                            );
                            let entered = field.lost_focus()
                                && ui.input(|input| input.key_pressed(egui::Key::Enter));
                            if ui.button("Send").clicked() || entered {
                                click = Some(Click::Answer);
                            }
                        });
                    }
                    Some(answer) if !answer.is_empty() => {
                        ui.label(format!("You: {answer}"));
                    }
                    _ => {
                        ui.label(RichText::new("No answer").weak());
                    }
                }
                click
            });
        }
        Item::CloseModels { text, answer } => {
            return card_frame(ui, |ui| {
                let mut click = None;
                ui.label(text);
                match answer {
                    None if waiting => {
                        ui.horizontal(|ui| {
                            if ui.button("Close it").clicked() {
                                click = Some(Click::Decide(true));
                            }
                            if ui.button("Keep it open").clicked() {
                                click = Some(Click::Decide(false));
                            }
                        });
                    }
                    Some(true) => {
                        ui.label(RichText::new("You said close it").weak());
                    }
                    _ => {
                        ui.label(RichText::new("You kept it open").weak());
                    }
                }
                click
            });
        }
        Item::Limit { text, answer } => {
            return card_frame(ui, |ui| {
                let mut click = None;
                ui.label(text);
                match answer {
                    None if waiting => {
                        ui.horizontal(|ui| {
                            if ui.button("Keep going").clicked() {
                                click = Some(Click::Decide(true));
                            }
                            if ui.button("Stop").clicked() {
                                click = Some(Click::Decide(false));
                            }
                        });
                    }
                    Some(true) => {
                        ui.label(RichText::new("You said go on").weak());
                    }
                    _ => {
                        ui.label(RichText::new("You said stop").weak());
                    }
                }
                click
            });
        }
        Item::Reply(text) => {
            ui.add_space(4.0);
            inline_code(ui, text);
        }
        Item::End { text, ok } => {
            let color = if *ok {
                theme::good(dark)
            } else {
                theme::bad(dark)
            };
            ui.label(RichText::new(text).color(color).strong());
        }
    }
    None
}

/// A card that needs you: framed in the accent color.
fn card_frame(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> Option<Click>) -> Option<Click> {
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.5, theme::ACCENT))
        .corner_radius(6.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui)
        })
        .inner
}

/// A tool's result in full: monospace, scrollable, diff lines in color.
fn detail(ui: &mut Ui, text: &str, dark: bool) {
    if text.is_empty() {
        ui.label(RichText::new("(no output)").weak());
        return;
    }
    egui::ScrollArea::both()
        .max_height(260.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for line in text.lines() {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    Some(theme::good(dark))
                } else if line.starts_with('-') && !line.starts_with("---") {
                    Some(theme::bad(dark))
                } else {
                    None
                };
                let mut text = RichText::new(line).monospace();
                if let Some(color) = color {
                    text = text.color(color);
                }
                ui.add(egui::Label::new(text).extend());
            }
        });
}

/// Text with `code` in backticks shown in the code font.
pub fn inline_code(ui: &mut Ui, text: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (index, part) in text.split('`').enumerate() {
            if part.is_empty() {
                continue;
            }
            if index % 2 == 1 {
                ui.label(RichText::new(part).code());
            } else {
                ui.label(part);
            }
        }
    });
}

/// The icon in front of a tool call's card.
pub fn icon(tool: &str) -> &'static str {
    match tool {
        "read_file" => "📄",
        "list_dir" => "📂",
        "search" => "🔍",
        "edit" => "✏",
        "run_command" => "▶",
        _ => "•",
    }
}

/// A button showing only an icon, with a name for screen readers and a
/// tooltip (the plan: labels on icon-only buttons).
pub fn icon_button(ui: &mut Ui, icon: &str, name: &str) -> egui::Response {
    let response = ui.button(icon).on_hover_text(name);
    name_widget(&response, egui::Role::Button, name);
    response
}

/// Names a widget for screen readers (and tests) without showing the name.
pub fn name_widget(response: &egui::Response, role: egui::Role, name: &str) {
    let enabled = response.enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(role, enabled, name));
}
