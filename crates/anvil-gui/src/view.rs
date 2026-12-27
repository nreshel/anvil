//! Draws a task's thread, in one centered column: your message, the plan,
//! the model's reasoning, the tool calls as one list you can open, the
//! questions that wait for you, the answer.
//!
//! egui is "immediate mode": every frame, the whole window is described
//! again from the app's data, and egui works out what changed. That is
//! simple (no widget objects to keep in sync), but a thread of hundreds of
//! cards would be laid out 60 times a second. So the thread is "virtualized":
//! each item's height is remembered, and items outside the visible part only
//! reserve their space instead of being drawn.

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Label, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, pos2, vec2,
};

use anvil_agent::Wants;

use crate::app::Mode;
use crate::theme;
use crate::thread::{self, About, Card, CardState, Item, Thread};
use crate::widgets::{self, Icon};

/// The widest the thread and the composer get: long lines are hard to read.
pub const COLUMN: f32 = 760.0;

/// Remembered between frames, per task.
#[derive(Default)]
pub struct ThreadView {
    /// Each item's height (with the space after it); 0 until measured.
    heights: Vec<f32>,
    /// The width the heights were measured at: another width, another layout.
    width: f32,
}

/// What you clicked in the thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    /// Read this answer aloud, or stop.
    Read(usize),
    Edit(usize),
    Restore(usize),
    /// Allow (true) or deny an approval; go on (true) or stop at a limit.
    Decide(bool),
    /// Allow, and never ask again for this command.
    AlwaysAllow(String),
    /// The same for a plugin's tool, by its key.
    AlwaysTool(String),
    ReadScript(String, String),
    /// Send the reply box's text as the answer.
    Answer,
    /// Do what you asked in this mode instead, or stay in Chat.
    Switch(Mode),
}

/// Extra height drawn above and below the visible part, so fast scrolling
/// doesn't show gaps.
const MARGIN: f32 = 400.0;

/// `add` in a centered column at most `max` wide, with a gutter at each side.
pub fn column<R>(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let outer = ui.available_rect_before_wrap();
    let width = (outer.width() - 48.0).clamp(0.0, max);
    let left = outer.left() + (outer.width() - width) / 2.0;
    let rect = Rect::from_min_size(pos2(left, outer.top()), vec2(width, outer.height()));
    ui.scope_builder(UiBuilder::new().max_rect(rect), add).inner
}

pub fn show(
    ui: &mut Ui,
    view: &mut ThreadView,
    thread: &Thread,
    waiting: bool,
    finished_ok: bool,
    // Answers can be read aloud, and which one is now.
    reading: Option<Option<usize>>,
    reply: &mut String,
) -> Option<Click> {
    let mut click = None;
    let edited = edited(thread);
    let selecting = selecting(ui.ctx());
    ScrollArea::vertical()
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_viewport(ui, |ui, viewport| {
            if selecting {
                scroll_while_selecting(ui);
            }
            column(ui, COLUMN, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.available_width();
                if (width - view.width).abs() > 0.5 {
                    view.heights.clear();
                    view.width = width;
                }
                view.heights.resize(thread.items.len(), 0.0);
                ui.add_space(20.0);
                let mut y = 20.0;
                for (index, item) in thread.items.iter().enumerate() {
                    let before = index.checked_sub(1).and_then(|i| thread.items.get(i));
                    let after = thread.items.get(index + 1);
                    let height = view.heights[index];
                    let visible = height == 0.0
                        || (y + height >= viewport.min.y - MARGIN && y <= viewport.max.y + MARGIN);
                    // While you select text, every message is laid out: its
                    // text out of sight takes part unseen (`widgets::text`).
                    if visible || selecting {
                        let top = ui.cursor().top();
                        // `push_id`: widgets inside (cards you opened) keep
                        // their state per item, even as items are added.
                        ui.push_id(index, |ui| {
                            let place = Place {
                                first: !before.is_some_and(in_list),
                                last: !after.is_some_and(in_list),
                                held: waiting
                                    && matches!(after, Some(Item::Approval { answer: None, .. })),
                            };
                            if let Item::SwitchMode { answer } = item {
                                // You can still answer until you write something else.
                                let open = after.is_none() && answer.is_none();
                                if let Some(clicked) = switch_mode(ui, *answer, open) {
                                    click = Some(clicked);
                                }
                            } else if let Item::Reply(text) = item
                                && thread.answering
                                && after.is_none()
                            {
                                markdown(ui, thread::arriving(text));
                            } else if let Some(clicked) =
                                draw(ui, item, place, waiting, finished_ok, edited, reply)
                            {
                                click = Some(clicked);
                            }
                            let written = !(thread.answering && after.is_none());
                            if let (Item::Reply(_), Some(now), true) = (item, reading, written) {
                                let (icon, name) = if now == Some(index) {
                                    (Icon::Stop, "Stop reading")
                                } else {
                                    (Icon::Speaker, "Read aloud")
                                };
                                if widgets::icon_button(ui, icon, name).clicked() {
                                    click = Some(Click::Read(index));
                                }
                            }
                            if matches!(item, Item::User(_))
                                && (thread.outcome.is_some() || thread.error.is_some())
                            {
                                // Its own height: else it takes all that's left of a short chat.
                                let row = vec2(ui.available_width(), 30.0);
                                let layout = Layout::right_to_left(Align::Center);
                                ui.allocate_ui_with_layout(row, layout, |ui| {
                                    if widgets::icon_button(ui, Icon::Pencil, "Edit message")
                                        .clicked()
                                    {
                                        click = Some(Click::Edit(index));
                                    }
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Undo,
                                        "Restore before this message",
                                    )
                                    .clicked()
                                    {
                                        click = Some(Click::Restore(index));
                                    }
                                });
                            }
                        });
                        ui.add_space(gap(item, after));
                        view.heights[index] = (ui.cursor().top() - top).max(1.0);
                    } else {
                        // A scope all the same: egui names widgets by their
                        // place among their siblings, and a selection holds
                        // on to those names.
                        ui.push_id(index, |ui| ui.add_space(height));
                    }
                    y += view.heights[index];
                }
                ui.add_space(12.0);
            });
        });
    click
}

/// Whether you're selecting text (or have some selected).
pub fn selecting(ctx: &egui::Context) -> bool {
    ctx.with_plugin(|state: &mut egui::text_selection::LabelSelectionState| state.has_selection())
        .unwrap_or(false)
}

/// Dragging a selection past the top or bottom of the thread scrolls it,
/// faster the farther you go.
fn scroll_while_selecting(ui: &Ui) {
    let shown = ui.clip_rect();
    let (pos, dragging, dt) = ui.input(|input| {
        let pointer = &input.pointer;
        let started_here = pointer.press_origin().is_some_and(|at| shown.contains(at));
        (
            pointer.interact_pos(),
            pointer.primary_down() && started_here,
            input.stable_dt.min(0.1),
        )
    });
    let Some(pos) = pos.filter(|_| dragging) else {
        return;
    };
    let past = if pos.y < shown.top() {
        shown.top() - pos.y
    } else if pos.y > shown.bottom() {
        shown.bottom() - pos.y
    } else {
        return;
    };
    let speed = (past.abs() * 12.0).clamp(240.0, 2400.0);
    ui.scroll_with_delta(vec2(0.0, past.signum() * speed * dt));
    ui.ctx().request_repaint();
}

/// True if one of the agent's edits went through.
fn edited(thread: &Thread) -> bool {
    thread.items.iter().any(|item| {
        matches!(item, Item::Card(card) if card.tool == "edit" && card.state == CardState::Ok)
    })
}

/// The space after `item`. Tool calls in a row make one list.
fn gap(item: &Item, after: Option<&Item>) -> f32 {
    match (item, after) {
        (_, None) => 0.0,
        (a, Some(b)) if in_list(a) && in_list(b) => 0.0,
        (Item::User(_), _) | (_, Some(Item::Reply(_) | Item::End { .. })) => 18.0,
        (Item::Reply(_), _) => 18.0,
        _ => 12.0,
    }
}

/// True for the items drawn as rows of one list: tool calls and checks.
fn in_list(item: &Item) -> bool {
    matches!(item, Item::Card(_) | Item::Check { .. })
}

/// Where a row stands in its list: the first has the top corners round, the
/// last the bottom ones.
#[derive(Debug, Clone, Copy)]
struct Place {
    first: bool,
    last: bool,
    /// Its approval card is right below: it hasn't started yet.
    held: bool,
}

fn draw(
    ui: &mut Ui,
    item: &Item,
    place: Place,
    waiting: bool,
    finished_ok: bool,
    edited: bool,
    reply: &mut String,
) -> Option<Click> {
    let t = theme::of(ui);
    match item {
        Item::User(text) => bubble(ui, text),
        Item::Plan(steps) => plan(ui, steps, finished_ok),
        Item::Thinking { text, live } => thinking(ui, text, *live),
        Item::Card(card) => tool_call(ui, card, place),
        Item::Check { passed, summary } => check(ui, *passed, summary, place),
        Item::Note(text) => {
            ui.horizontal_top(|ui| {
                ui.add_space(2.0);
                widgets::icon(ui, Icon::Info, 15.0, t.text_3);
                let text = RichText::new(text).size(13.0).color(t.text_2);
                widgets::text(ui, Label::new(text).selectable(true).wrap());
            });
        }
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
            let (asked, what) = (what, short);
            return match answer {
                None if waiting && *about != About::Project => {
                    ask_frame(ui, |ui| outside(ui, asked, about))
                }
                None if waiting => ask_frame(ui, |ui| approval(ui, what, command.is_some())),
                Some(true) if matches!(about, About::Plugin { .. }) => {
                    let text = format!("You added the plugin `{what}`");
                    answered(ui, Icon::Check, t.good, &text)
                }
                Some(true) if let About::PluginPart { new, .. } = about => {
                    let did = if *new { "added" } else { "changed" };
                    answered(ui, Icon::Check, t.good, &format!("You {did} {what}"))
                }
                Some(true) if matches!(about, About::Flashcards { .. }) => {
                    answered(ui, Icon::Check, t.good, &format!("You added {what}"))
                }
                Some(true) if *about == About::Memory => {
                    answered(ui, Icon::Check, t.good, &format!("Anvil remembers: {what}"))
                }
                Some(true) => answered(ui, Icon::Check, t.good, &format!("You allowed `{what}`")),
                _ => answered(ui, Icon::Cross, t.bad, &format!("You said no to `{what}`")),
            };
        }
        Item::HookApproval { request, answer } => {
            return match answer {
                None if waiting => hook_approval(ui, request),
                Some(true) => answered(
                    ui,
                    Icon::Check,
                    t.good,
                    &format!("Allowed {} · {}", request.plugin, request.command),
                ),
                _ => answered(
                    ui,
                    Icon::Stop,
                    t.text_3,
                    &format!("Skipped {} · {}", request.plugin, request.command),
                ),
            };
        }
        Item::Question { text, answer } => match answer {
            None if waiting => return ask_frame(ui, |ui| question(ui, text, reply)),
            Some(answer) if !answer.is_empty() => {
                markdown(ui, text);
                ui.add_space(12.0);
                bubble(ui, answer);
            }
            _ => {
                markdown(ui, text);
                ui.add_space(6.0);
                return answered(ui, Icon::Cross, t.text_3, "You didn't answer");
            }
        },
        Item::CloseModels { text, answer } => {
            return match answer {
                None if waiting => ask_frame(ui, |ui| {
                    ui.add(Label::new(RichText::new(text).size(14.0)).wrap());
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, "Keep it open").clicked() {
                            return Some(Click::Decide(false));
                        }
                        ui.button("Close it")
                            .clicked()
                            .then_some(Click::Decide(true))
                    })
                    .inner
                }),
                Some(true) => answered(ui, Icon::Check, t.good, "You approved closing the model"),
                _ => answered(ui, Icon::Stop, t.text_3, "The model stayed open"),
            };
        }
        Item::Limit { text, answer } => {
            return match answer {
                None if waiting => ask_frame(ui, |ui| {
                    ui.add(Label::new(RichText::new(text).size(14.0)).wrap());
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, "Keep going").clicked() {
                            return Some(Click::Decide(true));
                        }
                        ui.button("Stop").clicked().then_some(Click::Decide(false))
                    })
                    .inner
                }),
                Some(true) => answered(ui, Icon::Check, t.good, "You said to keep going"),
                _ => answered(ui, Icon::Stop, t.text_3, "You said to stop"),
            };
        }
        Item::Reply(text) => markdown(ui, text),
        // `show` draws it: it depends on what comes after.
        Item::SwitchMode { .. } => {}
        // A model can say it fixed something without touching a file: the
        // ending tells you, and isn't green then.
        Item::End { text, ok: true } if !edited => {
            let text = format!("{text} No files were edited.");
            end(ui, &text, t.text_2, true);
        }
        Item::End { text, ok } => end(ui, text, if *ok { t.good } else { t.bad }, *ok),
    }
    None
}

/// Your words, in a bubble on the right.
fn bubble(ui: &mut Ui, text: &str) {
    let t = theme::of(ui);
    let pad = vec2(14.0, 9.0);
    let max = ui.available_width() * 0.82 - 2.0 * pad.x;
    let font = FontId::proportional(14.0);
    let galley = ui
        .painter()
        .layout(text.to_string(), font.clone(), t.text, max);
    let size = galley.size() + 2.0 * pad;
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
    let rect = Rect::from_min_size(pos2(line.right() - size.x, line.top()), size);
    let corners = CornerRadius {
        nw: 16,
        ne: 16,
        sw: 16,
        se: 5,
    };
    ui.painter().rect_filled(rect, corners, t.raised);
    let label = Label::new(RichText::new(text).font(font))
        .selectable(true)
        .wrap();
    // A point wider than the text measured, so rounding can't wrap it again.
    let inside = rect.shrink2(pad).expand2(vec2(1.0, 0.0));
    widgets::at(ui, inside, |ui| widgets::text(ui, label));
}

fn plan(ui: &mut Ui, steps: &[String], done: bool) {
    let t = theme::of(ui);
    widgets::card(&t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            widgets::section(ui, "Plan");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (text, color) = match (done, steps.len()) {
                    (true, _) => ("Done".to_string(), t.good),
                    (false, 1) => ("1 step".to_string(), t.text_3),
                    (false, n) => (format!("{n} steps"), t.text_3),
                };
                ui.label(RichText::new(text).size(12.0).color(color));
            });
        });
        ui.add_space(6.0);
        for step in steps {
            // From the top: the mark goes with the first line of a long step.
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                // The agent doesn't say which step it's on, so the list is
                // ticked off when the task is done (see LEARNING.md).
                if done {
                    ui.painter()
                        .circle_filled(rect.center(), 7.5, t.good.gamma_multiply(0.18));
                    widgets::paint_icon(ui.painter(), rect.shrink(3.5), Icon::Check, t.good);
                } else {
                    ui.painter().circle_stroke(
                        rect.center(),
                        6.5,
                        Stroke::new(1.5, t.border_strong),
                    );
                }
                let text = RichText::new(step).size(13.5).color(t.text_2);
                widgets::text(ui, Label::new(text).selectable(true).wrap());
            });
            ui.add_space(5.0);
        }
    });
}

/// The model's reasoning: one muted line, the rest on a click.
fn thinking(ui: &mut Ui, text: &str, live: bool) {
    let t = theme::of(ui);
    let (response, mut open) = open_state(ui, false, 26.0, "Reasoning");
    let rect = response.rect;
    let mut inside = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let color = if response.hovered() {
        t.text_2
    } else {
        t.text_3
    };
    if live {
        inside.add(egui::Spinner::new().size(13.0).color(t.accent));
    } else {
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        widgets::icon(&mut inside, chevron, 13.0, color);
    }
    let title = if live { "Thinking" } else { "Thought" };
    inside.label(RichText::new(title).size(13.0).color(t.text_2));
    if !open {
        // While it streams, its last line: you see it move.
        let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let shown = if live {
            lines.next_back()
        } else {
            lines.next()
        };
        let shown = line_of(shown.unwrap_or_default()).text;
        let preview = inline(&inside, shown, &mut Marks::default(), 13.0, color, color);
        inside.add(Label::new(preview).truncate());
    }
    if response.clicked() {
        open = toggle(ui, open);
    }
    if open {
        ui.add_space(4.0);
        let shown = egui::Frame::new()
            .inner_margin(Margin {
                left: 20,
                right: 0,
                top: 2,
                bottom: 2,
            })
            .show(ui, |ui| formatted(ui, text, 13.0, t.text_2));
        // A line down the left side, like a quote.
        let edge = shown.response.rect;
        ui.painter().vline(
            edge.left() + 6.0,
            edge.y_range(),
            Stroke::new(2.0, t.border),
        );
    }
}

/// A clickable line whose open state is remembered (until the window
/// closes): the response, and whether it's open now.
fn open_state(ui: &mut Ui, default: bool, height: f32, name: &str) -> (egui::Response, bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let id = ui.scope_id().with("open");
    let response = ui.interact(rect, id, Sense::click());
    let open = ui.data(|data| data.get_temp(id)).unwrap_or(default);
    let name = name.to_string();
    response.widget_info(move || {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, name.clone());
        info.selected = Some(open);
        info
    });
    (response, open)
}

fn toggle(ui: &Ui, open: bool) -> bool {
    ui.data_mut(|data| data.insert_temp(ui.scope_id().with("open"), !open));
    !open
}

/// A tool call as a row of the list, and what it returned below it when
/// open. A failed one opens by itself: that's the output you want to see.
fn tool_call(ui: &mut Ui, card: &Card, place: Place) {
    let t = theme::of(ui);
    let mut head = headline(card);
    let held = place.held && card.state == CardState::Running;
    if held {
        head.verb = wanted(&card.tool).to_string();
    }
    let can_open = !card.detail.is_empty();
    let failed = card.state == CardState::Failed;
    list_row(
        ui,
        place,
        can_open && failed,
        can_open,
        |ui, open| {
            widgets::icon(ui, tool_icon(&card.tool), 15.0, t.text_3);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if can_open {
                    let chevron = if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    widgets::icon(ui, chevron, 12.0, t.text_3);
                }
                match card.state {
                    CardState::Running if held => {
                        widgets::icon(ui, Icon::Bullet, 14.0, t.warn);
                    }
                    CardState::Running => {
                        ui.add(egui::Spinner::new().size(14.0).color(t.accent));
                    }
                    CardState::Ok => {
                        widgets::icon(ui, Icon::Check, 14.0, t.good);
                    }
                    CardState::Failed => {
                        widgets::icon(ui, Icon::Cross, 14.0, t.bad);
                    }
                }
                if !head.meta.is_empty() {
                    ui.label(RichText::new(&head.meta).size(12.0).color(t.text_3));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let job = title(ui, &head.verb, t.text, &head.rest);
                    ui.add(Label::new(job).truncate());
                });
            });
        },
        |ui| {
            if let Some(error) = &head.error {
                let text = RichText::new(error).size(13.0).color(t.bad);
                widgets::text(ui, Label::new(text).selectable(true).wrap());
            } else {
                output(ui, &card.detail);
            }
        },
    );
}

fn check(ui: &mut Ui, passed: bool, summary: &str, place: Place) {
    let t = theme::of(ui);
    let (icon, color, text) = if passed {
        (Icon::Check, t.good, "Check passed")
    } else {
        (Icon::Cross, t.bad, "Check failed")
    };
    let (what, meta) = split_meta(summary.split_once(' ').map_or(summary, |(_, rest)| rest));
    list_row(
        ui,
        place,
        false,
        false,
        |ui, _| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 8.0, color.gamma_multiply(0.18));
            widgets::paint_icon(ui.painter(), rect.shrink(3.0), icon, color);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !meta.is_empty() {
                    ui.label(RichText::new(&meta).size(12.0).color(t.text_3));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let job = title(ui, text, color, &what);
                    ui.add(Label::new(job).truncate());
                });
            });
        },
        |_| {},
    );
}

/// One row of a list of tool calls. A list is drawn row by row (each row is
/// one item of the thread), so each row draws its own part of the outline:
/// round corners at the ends only, and an edge shared with the row above.
fn list_row(
    ui: &mut Ui,
    place: Place,
    open_by_default: bool,
    can_open: bool,
    header: impl FnOnce(&mut Ui, bool),
    body: impl FnOnce(&mut Ui),
) {
    let t = theme::of(ui);
    let (response, mut open) = open_state(ui, open_by_default, 38.0, "Tool call");
    let rect = response.rect;
    let top = if place.first {
        rect.top()
    } else {
        rect.top() - 1.0
    };
    let round = |on: bool| if on { 10 } else { 0 };
    let corners = |bottom: bool| CornerRadius {
        nw: round(place.first),
        ne: round(place.first),
        sw: round(bottom),
        se: round(bottom),
    };
    open &= can_open;
    if can_open && response.hovered() {
        let fill = corners(place.last && !open);
        ui.painter().rect_filled(rect, fill, t.surface);
    }
    let mut inside = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(12.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    inside.spacing_mut().item_spacing.x = 10.0;
    header(&mut inside, open);
    if can_open && response.clicked() {
        open = toggle(ui, open);
    }
    if open {
        let frame = egui::Frame::new()
            .fill(t.code)
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: round(place.last),
                se: round(place.last),
            })
            .inner_margin(Margin::symmetric(14, 10));
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
        let line = shown.response.rect;
        ui.painter()
            .hline(line.x_range(), line.top(), Stroke::new(1.0, t.border));
    }
    let bottom = ui.cursor().top();
    let outline = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), bottom));
    ui.painter().rect_stroke(
        outline,
        corners(place.last),
        Stroke::new(1.0, t.border),
        StrokeKind::Inside,
    );
}

/// A row's title: the verb in semibold, the rest with its code and counts.
fn title(ui: &Ui, verb: &str, color: Color32, rest: &str) -> LayoutJob {
    let t = theme::of(ui);
    let mut job = LayoutJob::default();
    let style = ui.style();
    let mut add = |text: RichText| {
        text.append_to(&mut job, style, egui::FontSelection::Default, Align::Center);
    };
    add(theme::semibold(format!("{verb} ")).size(13.5).color(color));
    for (kind, part) in spans(rest) {
        let part = RichText::new(part).size(13.5);
        add(match kind {
            Span::Text => part.color(t.text_2),
            Span::Code => part.code().size(12.5).color(t.text),
            Span::Added => part.color(t.good),
            Span::Removed => part.color(t.bad),
        });
    }
    job
}

/// A card's title, taken apart: "Ran `cargo test`: exit 101 in 2.1 s" is
/// "Ran", "`cargo test`" and "exit 101 · 2.1 s".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Headline {
    pub verb: String,
    pub rest: String,
    /// For the right-hand side.
    pub meta: String,
    /// Why the call didn't run at all.
    pub error: Option<String>,
}

pub(crate) fn headline(card: &Card) -> Headline {
    // While it runs (and if it couldn't), the title is the call as the agent
    // describes it: "edit src/lib.rs". After, it's the tool's summary.
    if let Some(rest) = card.title.strip_prefix(&card.tool) {
        let rest = rest.trim_start_matches(':').trim_start();
        let (create, rest) = match rest.strip_prefix("create ") {
            Some(path) if card.tool == "edit" => (true, path),
            _ => (false, rest),
        };
        let failed = card.state == CardState::Failed;
        let (rest, error) = if failed {
            match split_colon(rest) {
                Some((what, error)) => (what, Some(error.to_string())),
                None => (rest, None),
            }
        } else {
            (rest, None)
        };
        let verb = match (card.tool.as_str(), create, failed) {
            ("read_file", _, false) => "Reading",
            ("read_file", _, true) => "Couldn't read",
            ("list_dir", _, false) => "Listing",
            ("list_dir", _, true) => "Couldn't list",
            ("search", _, false) => "Searching",
            ("search", _, true) => "Couldn't search",
            ("edit", true, false) => "Creating",
            ("edit", true, true) => "Couldn't create",
            ("edit", false, false) => "Editing",
            ("edit", false, true) => "Couldn't edit",
            ("run_command", _, false) => "Running",
            ("run_command", _, true) => "Couldn't run",
            ("web_search", _, false) => "Searching the web for",
            ("web_search", _, true) => "Couldn't search the web for",
            ("search_documents", _, false) => "Searching your documents for",
            ("search_documents", _, true) => "Couldn't search your documents for",
            ("read_document", _, false) => "Reading",
            ("read_document", _, true) => "Couldn't read",
            ("web_read", _, false) => "Opening",
            ("web_read", _, true) => "Couldn't open",
            ("add_reminder", _, false) => "Adding",
            ("add_reminder", _, true) => "Couldn't add",
            ("list_reminders", _, false) => "Looking at your reminders",
            ("list_reminders", _, true) => "Couldn't look at your reminders",
            ("change_reminder", _, false) => "Changing reminder",
            ("change_reminder", _, true) => "Couldn't change reminder",
            ("add_flashcards", _, false) => "Adding",
            ("add_flashcards", _, true) => "Couldn't add",
            ("add_plugin", _, false) => "Adding plugin",
            ("add_plugin", _, true) => "Couldn't add plugin",
            ("read_plugin", _, false) => "Reading plugin",
            ("read_plugin", _, true) => "Couldn't read plugin",
            ("change_plugin", _, false) => "Changing plugin",
            ("change_plugin", _, true) => "Couldn't change plugin",
            // A plugin's tool.
            (_, _, false) => "Using",
            (_, _, true) => "Couldn't use",
        };
        return Headline {
            verb: verb.to_string(),
            rest: rest.to_string(),
            meta: String::new(),
            error,
        };
    }
    let (verb, rest) = card.title.split_once(' ').unwrap_or((&card.title, ""));
    let (rest, meta) = split_meta(rest);
    Headline {
        verb: verb.to_string(),
        rest,
        meta,
        error: None,
    }
}

/// The verb of a call that waits for your approval.
fn wanted(tool: &str) -> &'static str {
    match tool {
        "run_command" => "Wants to run",
        "edit" => "Wants to edit",
        "web_read" => "Wants to open",
        "web_search" => "Wants to search the web for",
        "add_flashcards" => "Wants to add",
        "add_plugin" => "Wants to add plugin",
        "change_plugin" => "Wants to change plugin",
        "remember" => "Wants to remember",
        _ => "Wants to use",
    }
}

/// The details a summary ends with, for the right-hand side of its row.
fn split_meta(rest: &str) -> (String, String) {
    if let Some((what, meta)) = split_colon(rest) {
        return (what.to_string(), meta.replacen(" in ", " · ", 1));
    }
    if let Some((what, lines)) = rest.split_once(", lines ") {
        return (what.to_string(), format!("lines {lines}"));
    }
    (rest.to_string(), String::new())
}

/// Splits at the first ": " that isn't inside `code`.
fn split_colon(text: &str) -> Option<(&str, &str)> {
    let mut code = false;
    for (at, letter) in text.char_indices() {
        match letter {
            '`' => code = !code,
            ':' if !code && text[at..].starts_with(": ") => {
                return Some((&text[..at], &text[at + 2..]));
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    Text,
    Code,
    Added,
    Removed,
}

/// `code`, and line counts (+3, -1), apart from the text around them.
fn spans(text: &str) -> Vec<(Span, String)> {
    let mut found: Vec<(Span, String)> = Vec::new();
    for (index, part) in text.split('`').enumerate() {
        if part.is_empty() {
            continue;
        }
        if index % 2 == 1 {
            found.push((Span::Code, part.to_string()));
            continue;
        }
        for word in part.split_inclusive(' ') {
            let bare = word.trim_end();
            let count = |sign: char| {
                bare.strip_prefix(sign)
                    .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            };
            if count('+') {
                found.push((Span::Added, word.to_string()));
            } else if count('-') {
                found.push((Span::Removed, word.replacen('-', "−", 1)));
            } else if let Some((Span::Text, last)) = found.last_mut() {
                last.push_str(word);
            } else {
                found.push((Span::Text, word.to_string()));
            }
        }
    }
    found
}

pub fn tool_icon(tool: &str) -> Icon {
    match tool {
        "read_file" | "read_document" => Icon::File,
        "list_dir" => Icon::Folder,
        "search" | "search_documents" => Icon::Search,
        "edit" => Icon::Pencil,
        "run_command" => Icon::Terminal,
        "web_search" | "web_read" => Icon::Globe,
        "add_reminder" | "list_reminders" | "change_reminder" => Icon::Bell,
        "hook" | "add_plugin" | "read_plugin" | "change_plugin" => Icon::Plug,
        "add_flashcards" => Icon::Cards,
        // "github__create_issue"
        tool if tool.contains("__") => Icon::Plug,
        _ => Icon::Bullet,
    }
}

/// A tool's result: monospace, scrollable, diff lines in color. Only the
/// visible lines are laid out.
fn output(ui: &mut Ui, text: &str) {
    let t = theme::of(ui);
    let font = FontId::monospace(12.0);
    let height = ui.fonts_mut(|fonts| fonts.row_height(&font));
    let lines: Vec<&str> = text.lines().collect();
    ui.spacing_mut().item_spacing.y = 3.0;
    ScrollArea::both()
        .max_height(280.0)
        .auto_shrink([false, true])
        .show_rows(ui, height, lines.len(), |ui, range| {
            for line in &lines[range] {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    t.good
                } else if line.starts_with('-') && !line.starts_with("---") {
                    t.bad
                } else if line.starts_with("@@") {
                    t.info
                } else {
                    t.text_2
                };
                // An empty line still takes a row.
                let line = if line.is_empty() { " " } else { line };
                let text = RichText::new(line.replace('\t', "    "))
                    .font(font.clone())
                    .color(color);
                widgets::text(ui, Label::new(text).selectable(true).extend());
            }
        });
}

/// A card that waits for you: outlined and tinted in the accent color.
fn ask_frame(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> Option<Click>) -> Option<Click> {
    let t = theme::of(ui);
    egui::Frame::new()
        .fill(t.accent_soft)
        .stroke(Stroke::new(1.0, t.accent))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui)
        })
        .inner
}

/// Chat can't do it: offers the modes that can.
fn switch_mode(ui: &mut Ui, answer: Option<Mode>, open: bool) -> Option<Click> {
    let t = theme::of(ui);
    if open {
        return ask_frame(ui, |ui| {
            ui.label(theme::semibold("Switch to Agent?").size(14.5));
            ui.add_space(4.0);
            let about = "Chat only talks. Agent works in your project, and asks before it runs a \
                         command. Auto doesn't ask for the commands you allow. Your message is \
                         sent again for you.";
            let about = RichText::new(about).size(13.5).color(t.text_2);
            ui.add(Label::new(about).wrap());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_button(ui, "Switch to Agent").clicked() {
                    return Some(Click::Switch(Mode::Agent));
                }
                if ui.button("Use Auto").clicked() {
                    return Some(Click::Switch(Mode::Auto));
                }
                ui.button("Stay in Chat")
                    .clicked()
                    .then_some(Click::Switch(Mode::Chat))
            })
            .inner
        });
    }
    match answer {
        Some(mode) if mode != Mode::Chat => {
            let text = format!("You switched to {}", mode.name());
            answered(ui, Icon::Check, t.good, &text)
        }
        _ => answered(ui, Icon::Info, t.text_3, "You stayed in Chat"),
    }
}

fn hook_approval(ui: &mut Ui, request: &anvil_agent::HookRequest) -> Option<Click> {
    let t = theme::of(ui);
    let mut action = None;
    Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.border_strong))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(20, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let plugin = &request.plugin;
            let (heading, kind, about) = match request.wants {
                Wants::Hook => (
                    format!("Allow {plugin} to run {}?", request.when),
                    "hook",
                    "",
                ),
                Wants::Server => (
                    format!("Allow {plugin} to start this program?"),
                    "program",
                    "It gives the model more tools. It runs on your computer with your rights, \
                     outside the sandbox, until the task ends. ",
                ),
                Wants::Site => (
                    format!("Allow {plugin} to connect to this site?"),
                    "address",
                    "It gives the model more tools. What the model asks them goes there. ",
                ),
            };
            ui.add(Label::new(theme::semibold(heading).size(17.0)).wrap());
            ui.add_space(6.0);
            let note = if request.changed {
                format!("{about}This {kind} changed since your last approval.")
            } else {
                format!("{about}Anvil will ask again if this {kind} changes.")
            };
            ui.add(Label::new(RichText::new(note).size(13.5).color(t.text_2)).wrap());
            ui.add_space(14.0);
            widgets::code_line(ui, &request.command);
            if !request.given.is_empty() {
                ui.add_space(6.0);
                let names: Vec<_> = request
                    .given
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect();
                let text = format!("It gets {}", names.join(", "));
                let text = widgets::inline_code(ui, &text, 13.0, t.text_2);
                ui.add(Label::new(text).wrap());
            }
            if let Some(script) = &request.script {
                ui.add_space(5.0);
                if ui.link("Read script").on_hover_text(script).clicked() {
                    action = Some(Click::ReadScript(request.plugin.clone(), script.clone()));
                }
            }
            ui.add_space(16.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(9.0, 8.0);
                ui.spacing_mut().button_padding = vec2(13.0, 7.0);
                let allow = match request.wants {
                    Wants::Hook => "Allow hook",
                    Wants::Server => "Allow program",
                    Wants::Site => "Allow connection",
                };
                if widgets::primary_button(ui, allow).clicked() {
                    action = Some(Click::Decide(true));
                }
                if ui.button("Don’t allow").clicked() {
                    action = Some(Click::Decide(false));
                }
            });
        });
    action
}

fn approval(ui: &mut Ui, what: &str, is_command: bool) -> Option<Click> {
    let t = theme::of(ui);
    let mut click = None;
    ui.horizontal(|ui| {
        widgets::icon(
            ui,
            if is_command {
                Icon::Terminal
            } else {
                Icon::Pencil
            },
            16.0,
            t.accent,
        );
        let title = if is_command {
            "Run this command?"
        } else {
            "Allow this?"
        };
        ui.label(theme::semibold(title).size(14.5));
    });
    ui.add_space(10.0);
    widgets::code_line(ui, what);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        // Next to a wide side panel, there's only room for the short name.
        let always = if ui.available_width() > 385.0 {
            "Always allow this command"
        } else {
            "Always allow"
        };
        if widgets::primary_button(ui, "Allow once").clicked() {
            click = Some(Click::Decide(true));
        }
        if is_command
            && ui
                .button(always)
                .on_hover_text("Runs without asking from now on (Settings lists them)")
                .clicked()
        {
            click = Some(Click::AlwaysAllow(what.to_string()));
        }
        if widgets::ghost_button(ui, "Deny").clicked() {
            click = Some(Click::Decide(false));
        }
        // Where there's room.
        if ui.available_width() > 150.0 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = RichText::new("The agent waits for you")
                    .size(12.0)
                    .color(t.text_3);
                ui.label(hint);
            });
        }
    });
    click
}

/// May the model use a plugin's tool, open a page nobody mentioned, or add a
/// plugin?
fn outside(ui: &mut Ui, what: &str, about: &About) -> Option<Click> {
    let t = theme::of(ui);
    let mut click = None;
    let (icon, title, note) = match about {
        About::Tool { title, plugin, .. } => (
            Icon::Plug,
            format!("Use {title} from {plugin}?"),
            if what.is_empty() {
                "It's given nothing."
            } else {
                "It's given this:"
            },
        ),
        About::Memory => (
            Icon::Info,
            "Remember this about you?".to_string(),
            "Anvil keeps it for your next chats. You can change or remove it any time in \
             Settings, under About you.",
        ),
        About::Plugin { name, .. } => (
            Icon::Plug,
            format!("Add the plugin {name} to Anvil?"),
            "From your next message on, the model follows this when it fits, in this project. Check \
             that you want it to do what it says. Anvil always asks before it adds one.",
        ),
        About::WebSearch => (
            Icon::Globe,
            "Search the web for this?".to_string(),
            "For this answer, Anvil read some of your documents. The search engine sees these \
             words, so check that nothing private is in there.",
        ),
        About::Flashcards { title, .. } => (
            Icon::Cards,
            title.clone(),
            "Check that they're right: a model gets a word wrong now and then. You can correct or \
             delete a card later, under Flashcards.",
        ),
        About::PluginPart { title, new, .. } => (
            Icon::Plug,
            title.clone(),
            if *new {
                "It works from your next message on, wherever the plugin is on. Check that you \
                 want what it says."
            } else {
                "This is what's different: lines with - go, lines with + come. It works from \
                 your next message on, wherever the plugin is on."
            },
        ),
        _ => (
            Icon::Globe,
            "Open this page?".to_string(),
            "The address isn't from you or a search result. The site sees all of it, so check \
             that nothing private is in there.",
        ),
    };
    ui.horizontal(|ui| {
        widgets::icon(ui, icon, 16.0, t.accent);
        ui.add(Label::new(theme::semibold(title).size(14.5)).truncate());
    });
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new(note).size(13.0).color(t.text_2)).wrap());
    if let About::Plugin { description, .. } = about {
        ui.add_space(8.0);
        ui.add(Label::new(theme::semibold(description).size(13.0)).wrap());
    }
    if !what.is_empty() {
        ui.add_space(8.0);
        ScrollArea::vertical()
            .id_salt("what it's given")
            .max_height(220.0)
            .show(ui, |ui| {
                if matches!(about, About::Flashcards { .. }) {
                    let cards = Label::new(RichText::new(what).size(14.0));
                    widgets::text(ui, cards.selectable(true).wrap());
                } else {
                    widgets::code_line(ui, what);
                }
            });
    }
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let yes = match about {
            About::Plugin { .. } => "Add plugin",
            About::PluginPart { new: true, .. } => "Add it",
            About::PluginPart { new: false, .. } => "Change it",
            About::Flashcards { .. } => "Add them",
            About::Memory => "Remember",
            About::WebSearch => "Search",
            _ => "Allow once",
        };
        if widgets::primary_button(ui, yes).clicked() {
            click = Some(Click::Decide(true));
        }
        if let About::Tool { key, .. } = about
            && ui
                .button("Always allow this tool")
                .on_hover_text(
                    "Never asks for this tool again, whatever it's given (Settings lists them)",
                )
                .clicked()
        {
            click = Some(Click::AlwaysTool(key.clone()));
        }
        if widgets::ghost_button(ui, "Deny").clicked() {
            click = Some(Click::Decide(false));
        }
    });
    click
}

fn question(ui: &mut Ui, text: &str, reply: &mut String) -> Option<Click> {
    let t = theme::of(ui);
    let mut click = None;
    ui.horizontal(|ui| {
        widgets::icon(ui, Icon::Info, 16.0, t.accent);
        ui.label(theme::semibold("The model asks").size(14.5));
    });
    ui.add_space(8.0);
    markdown(ui, text);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let field = ui.add(
            TextEdit::singleline(reply)
                .hint_text("Your answer (empty ends the run)")
                .margin(Margin::symmetric(10, 6))
                .desired_width((ui.available_width() - 76.0).max(60.0)),
        );
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if widgets::primary_button(ui, "Send").clicked() || entered {
            click = Some(Click::Answer);
        }
    });
    click
}

/// What you decided, as one muted line.
fn answered(ui: &mut Ui, icon: Icon, color: Color32, text: &str) -> Option<Click> {
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        widgets::icon(ui, icon, 14.0, color);
        let job = widgets::inline_code(ui, text, 13.0, theme::of(ui).text_2);
        ui.add(Label::new(job).truncate());
    });
    None
}

/// How the run ended, between two lines.
fn end(ui: &mut Ui, text: &str, color: Color32, ok: bool) {
    let t = theme::of(ui);
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    // Long endings (an error) are cut here and shown whole on hover.
    let width = galley.size().x.min(rect.width() - 60.0).max(0.0);
    let start = rect.center().x - (width + 20.0) / 2.0;
    let icon = Rect::from_center_size(pos2(start + 7.0, rect.center().y), Vec2::splat(13.0));
    widgets::paint_icon(
        ui.painter(),
        icon,
        if ok { Icon::Check } else { Icon::Cross },
        color,
    );
    let words = Rect::from_min_size(pos2(start + 20.0, rect.top()), vec2(width, rect.height()));
    ui.painter().with_clip_rect(words).galley(
        words.left_center() - vec2(0.0, galley.size().y / 2.0),
        galley,
        color,
    );
    let line = Stroke::new(1.0, t.border);
    let y = rect.center().y;
    ui.painter().hline(rect.left()..=(start - 12.0), y, line);
    ui.painter()
        .hline((words.right() + 12.0)..=rect.right(), y, line);
    response.on_hover_text(text);
}

/// A piece of a line: text as it is, or a link.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Link { text: &'a str, address: &'a str },
}

/// Takes the links out of a line: `[text](https://...)` and bare addresses,
/// not those in `code`. Only web addresses: another kind could start a
/// program.
pub(crate) fn links(line: &str) -> Vec<Piece<'_>> {
    let web = |text: &str| text.starts_with("https://") || text.starts_with("http://");
    let mut pieces = Vec::new();
    // Where the text since the last link starts.
    let mut start = 0;
    let mut at = 0;
    let mut code = false;
    while let Some(letter) = line[at..].chars().next() {
        let rest = &line[at..];
        code ^= letter == '`';
        let found = if code {
            None
        } else if letter == '['
            && let Some((text, after)) = rest[1..].split_once("](")
            && !text.contains(['[', ']'])
            && web(after)
            && let Some((address, _)) = after.split_once(')')
            && !address.contains(char::is_whitespace)
        {
            Some((text, address, text.len() + address.len() + 4))
        } else if web(rest) {
            let end =
                rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '*'));
            let address = &rest[..end.unwrap_or(rest.len())];
            // The full stop after it isn't part of it; a bracket only if it
            // was opened in there.
            let mut address = address.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if address.ends_with(')') && !address.contains('(') {
                address = address.trim_end_matches([')', '.', ',']);
            }
            Some((address, address, address.len()))
        } else {
            None
        };
        match found {
            Some((text, address, length)) => {
                if start < at {
                    pieces.push(Piece::Text(&line[start..at]));
                }
                pieces.push(Piece::Link { text, address });
                at += length;
                start = at;
            }
            None => at += letter.len_utf8(),
        }
    }
    if start < line.len() {
        pieces.push(Piece::Text(&line[start..]));
    }
    pieces
}

/// One paragraph or list item, with its links.
fn paragraph(ui: &mut Ui, line: &str, size: f32, color: Color32) {
    let t = theme::of(ui);
    let mut marks = Marks::default();
    let pieces = links(line);
    if let [Piece::Text(text)] = pieces.as_slice() {
        let job = inline(ui, text, &mut marks, size, color, t.text);
        widgets::text(ui, Label::new(job).selectable(true).wrap());
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        // Rows as high as their text, not as a button.
        ui.spacing_mut().interact_size.y = 0.0;
        for piece in pieces {
            match piece {
                Piece::Text(part) => {
                    let job = inline(ui, part, &mut marks, size, color, t.text);
                    widgets::text(ui, Label::new(job).selectable(true).wrap());
                }
                Piece::Link { text, address } => {
                    let shown = RichText::new(plain(text)).size(size).color(t.accent);
                    // The name is the model's; this is where it goes.
                    ui.hyperlink_to(shown, address).on_hover_text(address);
                }
            }
        }
    });
}

/// The model's answers come as Markdown: this draws the parts models use
/// (paragraphs, headings, lists, bold, italic, code, links), and shows the rest
/// as it is.
pub fn markdown(ui: &mut Ui, text: &str) {
    formatted(ui, text, 14.0, theme::of(ui).text);
}

/// `markdown` in another size and color: its thinking is smaller and muted.
fn formatted(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    let t = theme::of(ui);
    let mut fence: Option<String> = None;
    for line in text.lines() {
        if let Some(code) = &mut fence {
            if line.trim_start().starts_with("```") {
                widgets::code_line(ui, code.trim_end());
                ui.add_space(8.0);
                fence = None;
            } else {
                code.push_str(line);
                code.push('\n');
            }
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            fence = Some(String::new());
            continue;
        }
        if trimmed.is_empty() {
            ui.add_space(8.0);
            continue;
        }
        let Line { mark, text } = line_of(trimmed);
        if mark == Mark::Heading {
            ui.add_space(4.0);
            ui.label(theme::semibold(plain(text)).size(size + 1.5).color(color));
            ui.add_space(4.0);
            continue;
        }
        let indent = ((line.len() - trimmed.len()) / 2) as f32 * size;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            match mark {
                Mark::Bullet => {
                    ui.add_space(6.0 + indent);
                    let (rect, _) = ui.allocate_exact_size(vec2(6.0, 20.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 2.0, t.text_2);
                }
                Mark::Number(number) => {
                    ui.add_space(indent);
                    ui.label(RichText::new(number).size(size).color(color));
                }
                Mark::None | Mark::Heading => {}
            }
            ui.vertical(|ui| paragraph(ui, text, size, color));
        });
        ui.add_space(3.0);
    }
    // A fence the model never closed.
    if let Some(code) = fence {
        widgets::code_line(ui, code.trim_end());
    }
}

/// What a line starts with, and the rest of it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line<'a> {
    pub mark: Mark<'a>,
    pub text: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Mark<'a> {
    None,
    Heading,
    Bullet,
    /// "2."
    Number(&'a str),
}

pub(crate) fn line_of(line: &str) -> Line<'_> {
    let line = line.trim();
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let (mark, text) = if let Some(heading) = line.strip_prefix('#') {
        (Mark::Heading, heading.trim_start_matches('#'))
    } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        (Mark::Bullet, item)
    } else if (1..=3).contains(&digits) && line[digits..].starts_with(". ") {
        (Mark::Number(&line[..=digits]), &line[digits + 1..])
    } else {
        (Mark::None, line)
    };
    let text = text.trim();
    Line { mark, text }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    Bold,
    Italic,
    Code,
}

/// What's open at some point in a line. A link can stand between the two ends.
#[derive(Debug, Clone, Copy, Default)]
struct Marks {
    bold: bool,
    italic: bool,
}

/// One line's text in pieces, without the marks that say how each looks. Bold
/// that isn't closed goes on to the end: the rest may still be on its way.
fn looks(text: &str, marks: &mut Marks) -> Vec<(Look, String)> {
    let mut found: Vec<(Look, String)> = Vec::new();
    let mut add = |look, text: &str| match found.last_mut() {
        Some((last, all)) if *last == look => all.push_str(text),
        _ if text.is_empty() => {}
        _ => found.push((look, text.to_string())),
    };
    let Marks { bold, italic } = marks;
    let mut before = ' ';
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let look = match (*bold, *italic) {
            (true, _) => Look::Bold,
            (_, true) => Look::Italic,
            _ => Look::Plain,
        };
        if let Some(code) = rest.strip_prefix('`')
            && let Some(end) = code.find('`')
        {
            add(Look::Code, &code[..end]);
            rest = &code[end + 1..];
            before = '`';
            continue;
        }
        if let Some(after) = rest.strip_prefix("**") {
            // "2 ** 3" is a sum.
            let space = !*bold && after.starts_with(' ') && before == ' ';
            if !space {
                *bold = !*bold;
                rest = after;
                continue;
            }
            add(look, "**");
            rest = after;
            before = '*';
            continue;
        }
        if let Some(after) = rest.strip_prefix('*') {
            let follows = after.chars().next().unwrap_or(' ');
            let closes = *italic && before != ' ' && !follows.is_alphanumeric();
            // Only with its other end in sight: "*.rs" is a file name.
            let opens =
                !*italic && !before.is_alphanumeric() && !follows.is_whitespace() && closing(after);
            if closes || opens {
                *italic = opens;
                rest = after;
                continue;
            }
        }
        let size = next.len_utf8();
        add(look, &rest[..size]);
        rest = &rest[size..];
        before = next;
    }
    found
}

/// Whether a single `*` in `text` can end italics.
fn closing(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (1..chars.len()).any(|at| {
        let next = chars.get(at + 1).copied().unwrap_or(' ');
        chars[at] == '*'
            && chars[at - 1] != '*'
            && !chars[at - 1].is_whitespace()
            && next != '*'
            && !next.is_alphanumeric()
    })
}

/// The text without any marks, for where it has one look anyway.
pub(crate) fn plain(text: &str) -> String {
    let pieces = looks(text, &mut Marks::default()).into_iter();
    pieces.map(|(_, text)| text).collect()
}

/// One line of Markdown as text to draw. Bold and code are in `strong`.
fn inline(
    ui: &Ui,
    text: &str,
    marks: &mut Marks,
    size: f32,
    color: Color32,
    strong: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (look, part) in looks(text, marks) {
        let part = match look {
            Look::Plain => RichText::new(part).size(size).color(color),
            Look::Italic => RichText::new(part).size(size).color(color).italics(),
            Look::Bold => theme::semibold(part).size(size).color(strong),
            Look::Code => RichText::new(part).code().size(size - 1.0).color(strong),
        };
        part.append_to(
            &mut job,
            ui.style(),
            egui::FontSelection::Default,
            Align::Center,
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marks_of_markdown_dont_show() {
        use Look::{Bold, Code, Italic, Plain};
        let shown = |text: &str| -> Vec<(Look, String)> { looks(text, &mut Marks::default()) };
        let is = |text: &str, parts: &[(Look, &str)]| {
            let parts: Vec<_> = parts.iter().map(|(l, s)| (*l, s.to_string())).collect();
            assert_eq!(shown(text), parts, "{text}");
        };
        is("**User:** \"hi\"", &[(Bold, "User:"), (Plain, " \"hi\"")]);
        is(
            "is *me* now.",
            &[(Plain, "is "), (Italic, "me"), (Plain, " now.")],
        );
        is("run `a ** b`", &[(Plain, "run "), (Code, "a ** b")]);
        // Still being written.
        is("so **the pla", &[(Plain, "so "), (Bold, "the pla")]);
        // Not marks at all.
        for text in ["2 * 3 * 4", "2 ** 3", "all *.rs files", "a ` b", "é * x"] {
            is(text, &[(Plain, text)]);
        }
        assert_eq!(plain("**Plan** for `x`"), "Plan for x");
        // Bold with a link in it ends where it ends.
        let mut marks = Marks::default();
        assert_eq!(looks("**See ", &mut marks), [(Bold, "See ".to_string())]);
        let rest = [(Plain, " first".to_string())];
        assert_eq!(looks("** first", &mut marks), rest);

        let line = |text| {
            let line = line_of(text);
            (line.mark, line.text)
        };
        assert_eq!(
            line("1.  **Analyze:**"),
            (Mark::Number("1."), "**Analyze:**")
        );
        assert_eq!(line("    *   **User:** x"), (Mark::Bullet, "**User:** x"));
        assert_eq!(line("## Plan"), (Mark::Heading, "Plan"));
        assert_eq!(line("**Bold** first"), (Mark::None, "**Bold** first"));
        assert_eq!(line("2026 was"), (Mark::None, "2026 was"));
    }

    #[test]
    fn only_an_edit_that_went_through_counts() {
        let mut thread = Thread::new("fix it");
        assert!(!edited(&thread));
        for (tool, state) in [("read_file", CardState::Ok), ("edit", CardState::Failed)] {
            thread.items.push(Item::Card(card(tool, "", state)));
        }
        assert!(!edited(&thread));
        thread
            .items
            .push(Item::Card(card("edit", "", CardState::Ok)));
        assert!(edited(&thread));
    }

    fn card(tool: &'static str, title: &str, state: CardState) -> Card {
        Card {
            step: 1,
            tool: tool.into(),
            title: title.to_string(),
            detail: String::new(),
            state,
        }
    }

    fn parts(tool: &'static str, title: &str, state: CardState) -> [String; 3] {
        let head = headline(&card(tool, title, state));
        [head.verb, head.rest, head.meta]
    }

    #[test]
    fn finished_calls_show_their_numbers_on_the_right() {
        use CardState::{Failed, Ok};
        assert_eq!(
            parts("run_command", "Ran `cargo test`: exit 101 in 2.1 s", Failed),
            ["Ran", "`cargo test`", "exit 101 · 2.1 s"]
        );
        assert_eq!(
            parts("read_file", "Read src/lib.rs, lines 1-9 of 9", Ok),
            ["Read", "src/lib.rs", "lines 1-9 of 9"]
        );
        assert_eq!(
            parts("search", "Searched `a: b` in src: 3 matches", Ok),
            ["Searched", "`a: b` in src", "3 matches"]
        );
        assert_eq!(
            parts("edit", "Edited src/lib.rs +1 -1", Ok),
            ["Edited", "src/lib.rs +1 -1", ""]
        );
    }

    #[test]
    fn running_and_failed_calls_are_worded_for_people() {
        use CardState::{Failed, Running};
        assert_eq!(
            parts("run_command", "run_command `cargo test`", Running),
            ["Running", "`cargo test`", ""]
        );
        assert_eq!(
            parts("edit", "edit: create src/new.rs", Running),
            ["Creating", "src/new.rs", ""]
        );
        let failed = headline(&card("edit", "edit src/lib.rs: no such text", Failed));
        assert_eq!(failed.verb, "Couldn't edit");
        assert_eq!(failed.rest, "src/lib.rs");
        assert_eq!(failed.error.as_deref(), Some("no such text"));
    }

    #[test]
    fn calls_from_outside_are_worded_for_people() {
        use CardState::{Failed, Ok, Running};
        assert_eq!(
            parts("web_search", "web_search `egui 0.38`", Running),
            ["Searching the web for", "`egui 0.38`", ""]
        );
        assert_eq!(
            parts("web_search", "Searched the web for `a: b`: 6 pages", Ok),
            ["Searched", "the web for `a: b`", "6 pages"]
        );
        assert_eq!(
            parts("clock__now", "clock__now Get time `city: Delft`", Running),
            ["Using", "Get time `city: Delft`", ""]
        );
        let title = "clock__now Get time `city: Delft`: the server is gone";
        let failed = headline(&card("clock__now", title, Failed));
        assert_eq!(failed.verb, "Couldn't use");
        assert_eq!(failed.rest, "Get time `city: Delft`");
        assert_eq!(failed.error.as_deref(), Some("the server is gone"));
    }

    #[test]
    fn links_go_where_they_say_and_only_to_the_web() {
        use Piece::{Link, Text};
        assert_eq!(
            links("No links, `https://a.example` here."),
            [Text("No links, `https://a.example` here.")]
        );
        assert_eq!(
            links("See [the docs](https://docs.rs/egui) (or https://a.example/x)."),
            [
                Text("See "),
                Link {
                    text: "the docs",
                    address: "https://docs.rs/egui"
                },
                Text(" (or "),
                Link {
                    text: "https://a.example/x",
                    address: "https://a.example/x"
                },
                Text(")."),
            ]
        );
        for line in ["[run](file:///C:/x.exe)", "[a](b)", "é [ü", "[x]("] {
            assert_eq!(links(line), [Text(line)], "{line}");
        }
    }

    #[test]
    fn counts_and_code_stand_out_in_a_title() {
        let found = spans("src/a-b.rs +12 -3 and `x -1`");
        let kinds: Vec<(Span, &str)> = found.iter().map(|(k, s)| (*k, s.as_str())).collect();
        assert_eq!(
            kinds,
            [
                (Span::Text, "src/a-b.rs "),
                (Span::Added, "+12 "),
                (Span::Removed, "−3 "),
                (Span::Text, "and "),
                (Span::Code, "x -1"),
            ]
        );
    }
}
