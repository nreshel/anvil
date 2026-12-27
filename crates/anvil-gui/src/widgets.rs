//! The window's building blocks: icons, buttons, pills, banners, code blocks.
//!
//! The icons are drawn with lines, not taken from a font: they stay sharp at
//! any size and look the same everywhere. egui's buttons take "atoms" (text,
//! images, or a paint function), so an icon goes into a button like a word.

use anvil_sandbox::ChangeKind;
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Atom, Button, Color32, CornerRadius, Frame, IntoAtoms, Label, Layout, Margin,
    Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};

use crate::theme::{self, Tokens};
use crate::thread::Status;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Two cards, one behind the other.
    Cards,
    Plug,
    Plus,
    Minus,
    Check,
    Cross,
    ChevronDown,
    ChevronRight,
    ChevronsRight,
    ArrowUp,
    Stop,
    Gear,
    Reload,
    Undo,
    Terminal,
    File,
    Folder,
    FolderOpen,
    Search,
    Pencil,
    Panel,
    Sun,
    Moon,
    Warning,
    Info,
    Bullet,
    Trash,
    Server,
    Sliders,
    Box,
    Globe,
    Gauge,
    Microphone,
    Speaker,
    Bell,
    /// Sound: a conversation.
    Waves,
}

/// Draws `icon` inside `rect` (a square), in `color`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let size = rect.width().min(rect.height());
    let rect = Rect::from_center_size(rect.center(), Vec2::splat(size));
    let stroke = Stroke::new((size / 16.0 * 1.5).max(1.1), color);
    // Coordinates from 0 to 1, y downwards.
    let at = |(x, y): (f32, f32)| pos2(rect.left() + x * size, rect.top() + y * size);
    let points = |list: &[(f32, f32)]| -> Vec<Pos2> { list.iter().copied().map(at).collect() };
    let line = |list: &[(f32, f32)]| {
        painter.add(Shape::line(points(list), stroke));
    };
    let closed = |list: &[(f32, f32)]| {
        painter.add(Shape::closed_line(points(list), stroke));
    };
    // Points on a circle, from angle `from` to `to` (degrees, clockwise, 0 to
    // the right).
    let arc = |(cx, cy): (f32, f32), r: f32, from: f32, to: f32| -> Vec<(f32, f32)> {
        let steps = 18;
        (0..=steps)
            .map(|step| {
                let angle = (from + (to - from) * step as f32 / steps as f32).to_radians();
                (cx + r * angle.cos(), cy + r * angle.sin())
            })
            .collect()
    };
    let circle = |center: (f32, f32), r: f32| {
        painter.circle_stroke(at(center), r * size, stroke);
    };
    let dot = |center: (f32, f32), r: f32| {
        painter.circle_filled(at(center), r * size, color);
    };
    // Short lines around a center: a sun's rays, a gear's teeth.
    let rays = |count: usize, inner: f32, outer: f32, width: f32| {
        for ray in 0..count {
            let angle = std::f32::consts::TAU * ray as f32 / count as f32;
            let (sin, cos) = angle.sin_cos();
            let end = |r: f32| at((0.5 + r * cos, 0.5 + r * sin));
            painter.line_segment([end(inner), end(outer)], Stroke::new(width * size, color));
        }
    };
    match icon {
        Icon::Cards => {
            closed(&[(0.1, 0.34), (0.72, 0.34), (0.72, 0.84), (0.1, 0.84)]);
            line(&[(0.28, 0.16), (0.9, 0.16), (0.9, 0.66)]);
        }
        Icon::Plug => {
            line(&[(0.37, 0.09), (0.37, 0.33)]);
            line(&[(0.64, 0.09), (0.64, 0.33)]);
            closed(&[
                (0.23, 0.33),
                (0.78, 0.33),
                (0.75, 0.54),
                (0.62, 0.68),
                (0.4, 0.68),
                (0.25, 0.54),
            ]);
            line(&[(0.51, 0.68), (0.51, 0.82), (0.42, 0.91), (0.24, 0.91)]);
        }
        Icon::Plus => {
            line(&[(0.5, 0.16), (0.5, 0.84)]);
            line(&[(0.16, 0.5), (0.84, 0.5)]);
        }
        Icon::Minus => line(&[(0.2, 0.5), (0.8, 0.5)]),
        Icon::Check => line(&[(0.16, 0.54), (0.4, 0.76), (0.84, 0.26)]),
        Icon::Cross => {
            line(&[(0.22, 0.22), (0.78, 0.78)]);
            line(&[(0.78, 0.22), (0.22, 0.78)]);
        }
        Icon::ChevronDown => line(&[(0.22, 0.38), (0.5, 0.65), (0.78, 0.38)]),
        Icon::ChevronRight => line(&[(0.38, 0.22), (0.65, 0.5), (0.38, 0.78)]),
        Icon::ChevronsRight => {
            line(&[(0.24, 0.26), (0.46, 0.5), (0.24, 0.74)]);
            line(&[(0.54, 0.26), (0.76, 0.5), (0.54, 0.74)]);
        }
        Icon::ArrowUp => {
            line(&[(0.5, 0.84), (0.5, 0.18)]);
            line(&[(0.22, 0.46), (0.5, 0.18), (0.78, 0.46)]);
        }
        Icon::Stop => {
            let square = Rect::from_min_max(at((0.24, 0.24)), at((0.76, 0.76)));
            painter.rect_filled(square, size * 0.1, color);
        }
        Icon::Gear => {
            circle((0.5, 0.5), 0.14);
            circle((0.5, 0.5), 0.3);
            rays(8, 0.3, 0.42, 0.11);
        }
        Icon::Reload => {
            let end = 322.0_f32;
            line(&arc((0.5, 0.5), 0.33, 20.0, end));
            // The arrow's head, along the circle's direction at its end.
            let angle = end.to_radians();
            let tip = (0.5 + 0.33 * angle.cos(), 0.5 + 0.33 * angle.sin());
            line(&[
                (tip.0 - 0.02, tip.1 - 0.24),
                tip,
                (tip.0 - 0.24, tip.1 + 0.02),
            ]);
        }
        Icon::Undo => {
            line(&[(0.2, 0.38), (0.62, 0.38)]);
            line(&arc((0.62, 0.59), 0.21, -90.0, 90.0));
            line(&[(0.62, 0.8), (0.36, 0.8)]);
            line(&[(0.38, 0.2), (0.2, 0.38), (0.38, 0.56)]);
        }
        Icon::Terminal => {
            line(&[(0.18, 0.28), (0.42, 0.5), (0.18, 0.72)]);
            line(&[(0.5, 0.74), (0.84, 0.74)]);
        }
        Icon::File => {
            closed(&[
                (0.24, 0.1),
                (0.58, 0.1),
                (0.78, 0.3),
                (0.78, 0.9),
                (0.24, 0.9),
            ]);
            line(&[(0.58, 0.1), (0.58, 0.3), (0.78, 0.3)]);
        }
        Icon::Folder => closed(&[
            (0.1, 0.24),
            (0.4, 0.24),
            (0.5, 0.36),
            (0.9, 0.36),
            (0.9, 0.8),
            (0.1, 0.8),
        ]),
        Icon::FolderOpen => {
            line(&[
                (0.1, 0.78),
                (0.1, 0.24),
                (0.38, 0.24),
                (0.48, 0.36),
                (0.8, 0.36),
                (0.8, 0.48),
            ]);
            closed(&[(0.22, 0.48), (0.94, 0.48), (0.8, 0.8), (0.1, 0.8)]);
        }
        Icon::Search => {
            circle((0.44, 0.44), 0.27);
            line(&[(0.64, 0.64), (0.86, 0.86)]);
        }
        Icon::Pencil => {
            closed(&[
                (0.16, 0.84),
                (0.22, 0.62),
                (0.66, 0.18),
                (0.82, 0.34),
                (0.38, 0.78),
            ]);
            line(&[(0.56, 0.28), (0.72, 0.44)]);
        }
        Icon::Panel => {
            let frame = Rect::from_min_max(at((0.1, 0.18)), at((0.9, 0.82)));
            painter.rect_stroke(frame, size * 0.1, stroke, egui::StrokeKind::Middle);
            line(&[(0.6, 0.18), (0.6, 0.82)]);
        }
        Icon::Sun => {
            circle((0.5, 0.5), 0.18);
            rays(8, 0.32, 0.43, 0.09);
        }
        Icon::Moon => {
            // Two arcs: the moon's left edge, and the shadow's.
            let mut outline = arc((0.48, 0.5), 0.36, 60.0, 300.0);
            outline.extend(arc((0.74, 0.5), 0.33, 250.0, 110.0));
            closed(&outline);
        }
        Icon::Warning => {
            closed(&[(0.5, 0.14), (0.9, 0.84), (0.1, 0.84)]);
            line(&[(0.5, 0.4), (0.5, 0.6)]);
            dot((0.5, 0.72), 0.05);
        }
        Icon::Info => {
            circle((0.5, 0.5), 0.38);
            line(&[(0.5, 0.46), (0.5, 0.7)]);
            dot((0.5, 0.32), 0.05);
        }
        Icon::Bullet => dot((0.5, 0.5), 0.2),
        Icon::Trash => {
            line(&[(0.16, 0.26), (0.84, 0.26)]);
            line(&[(0.38, 0.26), (0.4, 0.14), (0.6, 0.14), (0.62, 0.26)]);
            line(&[(0.26, 0.26), (0.32, 0.88), (0.68, 0.88), (0.74, 0.26)]);
        }
        Icon::Server => {
            for (top, bottom) in [(0.16, 0.46), (0.54, 0.84)] {
                let frame = Rect::from_min_max(at((0.12, top)), at((0.88, bottom)));
                painter.rect_stroke(frame, size * 0.08, stroke, egui::StrokeKind::Middle);
                dot((0.28, (top + bottom) / 2.0), 0.05);
            }
        }
        Icon::Sliders => {
            for (y, x) in [(0.28, 0.64), (0.72, 0.36)] {
                line(&[(0.12, y), (0.88, y)]);
                painter.circle(at((x, y)), 0.1 * size, color, Stroke::NONE);
            }
        }
        Icon::Globe => {
            circle((0.5, 0.5), 0.39);
            line(&[(0.11, 0.5), (0.89, 0.5)]);
            // A circle seen at an angle: the two middle meridians.
            let meridian: Vec<_> = arc((0.5, 0.5), 0.39, 0.0, 360.0)
                .into_iter()
                .map(|(x, y)| (0.5 + (x - 0.5) * 0.45, y))
                .collect();
            line(&meridian);
        }
        // A dial, with its needle up and to the right.
        Icon::Gauge => {
            line(&arc((0.5, 0.58), 0.4, 150.0, 390.0));
            line(&[(0.5, 0.6), (0.69, 0.39)]);
            dot((0.5, 0.6), 0.07);
        }
        Icon::Microphone => {
            let body = Rect::from_min_max(at((0.36, 0.08)), at((0.64, 0.58)));
            painter.rect_stroke(body, size * 0.14, stroke, egui::StrokeKind::Middle);
            line(&arc((0.5, 0.45), 0.3, 0.0, 180.0));
            line(&[(0.5, 0.75), (0.5, 0.92)]);
            line(&[(0.34, 0.92), (0.66, 0.92)]);
        }
        Icon::Speaker => {
            closed(&[
                (0.1, 0.38),
                (0.26, 0.38),
                (0.48, 0.18),
                (0.48, 0.82),
                (0.26, 0.62),
                (0.1, 0.62),
            ]);
            line(&arc((0.5, 0.5), 0.17, -45.0, 45.0));
            line(&arc((0.5, 0.5), 0.36, -45.0, 45.0));
        }
        Icon::Bell => {
            let mut bell = vec![(0.14, 0.72), (0.26, 0.56)];
            bell.extend(arc((0.5, 0.38), 0.24, 180.0, 360.0));
            bell.extend([(0.74, 0.56), (0.86, 0.72)]);
            closed(&bell);
            line(&arc((0.5, 0.74), 0.13, 20.0, 160.0));
        }
        Icon::Waves => {
            for (x, half) in [
                (0.1, 0.1),
                (0.3, 0.28),
                (0.5, 0.42),
                (0.7, 0.22),
                (0.9, 0.1),
            ] {
                line(&[(x, 0.5 - half), (x, 0.5 + half)]);
            }
        }
        // A parcel: the copy your sandboxed chat works in.
        Icon::Box => {
            closed(&[
                (0.5, 0.1),
                (0.86, 0.29),
                (0.86, 0.71),
                (0.5, 0.9),
                (0.14, 0.71),
                (0.14, 0.29),
            ]);
            line(&[(0.14, 0.29), (0.5, 0.48), (0.86, 0.29)]);
            line(&[(0.5, 0.48), (0.5, 0.9)]);
        }
    }
}

/// An icon for inside a button, in the button's text color.
pub fn atom(icon: Icon, size: f32) -> Atom<'static> {
    Atom::paint(Vec2::splat(size), move |ui, args| {
        paint_icon(ui.painter(), args.rect, icon, args.fallback_text_color);
    })
}

/// An icon on its own.
/// Text you can select. While a selection is on, text out of sight takes
/// part too: egui drops a selection as soon as it can't see where it starts
/// or ends (so scrolling lost it, and shift+click had nothing to extend),
/// and copies only the text it sees. So the text is laid out as if in sight,
/// then made unseen and unclickable where it isn't.
pub fn text(ui: &mut Ui, label: egui::Label) -> Response {
    // A scope either way: egui names widgets by their place, and a selection
    // holds on to those names.
    let shown = ui.clip_rect();
    if !crate::view::selecting(ui.ctx()) {
        return ui.scope(|ui| ui.add(label)).inner;
    }
    let layer = ui.layer_id();
    let first = ui
        .ctx()
        .graphics_mut(|layers| layers.entry(layer).next_idx());
    let response = ui
        .scope(|ui| {
            let all = egui::Rect::from_x_y_ranges(shown.x_range(), -1e7..=1e7);
            ui.set_clip_rect(all);
            ui.add(label)
        })
        .inner;
    if !shown.contains_rect(response.rect) {
        // Clickable only where it's seen (the last registration counts).
        ui.interact(response.rect, response.id, Sense::hover());
        ui.ctx().graphics_mut(|layers| {
            let list = layers.entry(layer);
            for index in first.0..list.next_idx().0 {
                list.mutate_shape(egui::layers::ShapeIdx(index), |shape| {
                    shape.clip_rect = shape.clip_rect.intersect(shown);
                });
            }
        });
    }
    response
}

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui.painter(), rect, icon, color);
    response
}

/// Draws `add` at `rect`, left to right, centered vertically. The space must
/// be taken already.
pub fn at<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    add(&mut child)
}

/// The anvil of Anvil's mark, from 0 to 1. Three convex shapes: egui fills
/// those without surprises.
const ANVIL: [&[(f32, f32)]; 3] = [
    &[
        (0.14, 0.32),
        (0.84, 0.32),
        (0.84, 0.4),
        (0.62, 0.52),
        (0.36, 0.52),
    ],
    &[(0.42, 0.5), (0.58, 0.5), (0.58, 0.64), (0.42, 0.64)],
    &[(0.37, 0.62), (0.63, 0.62), (0.74, 0.74), (0.26, 0.74)],
];
/// How round the mark's corners are.
const MARK_RADIUS: f32 = 0.28;

/// Anvil's mark: an anvil on the accent color.
pub fn brand_mark(ui: &mut Ui, size: f32) {
    let t = theme::of(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, size * MARK_RADIUS, t.accent_fill);
    for shape in ANVIL {
        let points = shape
            .iter()
            .map(|(x, y)| rect.min + vec2(x * size, y * size))
            .collect();
        painter.add(Shape::convex_polygon(points, Color32::WHITE, Stroke::NONE));
    }
}

/// The same mark as a picture, for the title bar and the taskbar. Those want
/// pixels, so each one is worked out here: 4 x 4 points are tested inside it,
/// and how many hit gives a smooth edge.
pub fn brand_icon(size: u32) -> egui::IconData {
    const POINTS: u32 = 4;
    let fill = theme::tokens(true).accent_fill;
    let on_mark = |x: f32, y: f32| {
        // The distance to the nearest corner's center; 0 along the sides.
        let past = |v: f32| (MARK_RADIUS - v.min(1.0 - v)).max(0.0);
        past(x).hypot(past(y)) <= MARK_RADIUS
    };
    let on_anvil = |x: f32, y: f32| {
        ANVIL.iter().any(|shape| {
            // Inside a convex shape, every edge has the point on its right.
            (0..shape.len()).all(|i| {
                let ((ax, ay), (bx, by)) = (shape[i], shape[(i + 1) % shape.len()]);
                (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= 0.0
            })
        })
    };
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let (mut mark, mut anvil) = (0, 0);
            for point in 0..POINTS * POINTS {
                let at = |pixel: u32, step: u32| {
                    (pixel as f32 + (step as f32 + 0.5) / POINTS as f32) / size as f32
                };
                let (x, y) = (at(column, point % POINTS), at(row, point / POINTS));
                if on_mark(x, y) {
                    mark += 1;
                    anvil += u32::from(on_anvil(x, y));
                }
            }
            let white = anvil as f32 / mark.max(1) as f32;
            let color = fill.lerp_to_gamma(Color32::WHITE, white);
            let alpha = (mark * 255 / (POINTS * POINTS)) as u8;
            rgba.extend([color.r(), color.g(), color.b(), alpha]);
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Names a widget for screen readers (and tests) without showing the name.
pub fn name_widget(response: &Response, role: egui::Role, name: &str) {
    let enabled = response.enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(role, enabled, name));
}

/// Draws `add` with the buttons' colors changed: no frame until the pointer
/// is over them, and muted text at rest.
fn quiet<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = theme::of(ui);
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.fg_stroke.color = t.text_2;
        widgets.hovered.bg_stroke = Stroke::NONE;
        widgets.open.bg_stroke = Stroke::NONE;
        add(ui)
    })
    .inner
}

/// A button showing only an icon, with a name for screen readers and a
/// tooltip.
pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    let response = quiet(ui, |ui| {
        ui.add(
            Button::new(atom(icon, 16.0))
                .frame_when_inactive(false)
                .min_size(Vec2::splat(30.0)),
        )
    })
    .on_hover_text(name);
    name_widget(&response, egui::Role::Button, name);
    response
}

/// A button without a frame until the pointer is over it.
pub fn ghost_button<'a>(ui: &mut Ui, atoms: impl IntoAtoms<'a>) -> Response {
    quiet(ui, |ui| {
        ui.add(Button::new(atoms).frame_when_inactive(false))
    })
}

/// A tab of the side panel: an icon, its name if `words`, and a badge if
/// something waits there. Its name for screen readers is always there.
pub fn tab(
    ui: &mut Ui,
    icon: Icon,
    name: &str,
    words: bool,
    count: usize,
    selected: bool,
) -> Response {
    let t = theme::of(ui);
    let label = measure(ui, name, 13.5, Color32::PLACEHOLDER);
    let badge = measure(ui, &count.to_string(), 11.0, Color32::WHITE);
    let badge_width = (badge.size().x + 11.0).max(18.0);
    let mut wide = 11.0 + 15.0 + 11.0;
    if words {
        wide += 7.0 + label.size().x;
    }
    if count > 0 {
        wide += 7.0 + badge_width;
    }
    let (rect, response) = ui.allocate_exact_size(vec2(wide, 32.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, name));
    let painter = ui.painter();
    let (fill, ink) = match (selected, response.hovered()) {
        (true, _) => (t.raised, t.text),
        (false, true) => (t.hover, t.text),
        (false, false) => (Color32::TRANSPARENT, t.text_2),
    };
    painter.rect_filled(rect, 8.0, fill);
    if response.has_focus() {
        let ring = Stroke::new(1.5, t.accent);
        painter.rect_stroke(rect, 8.0, ring, egui::StrokeKind::Inside);
    }
    let middle = rect.center().y;
    let mut x = rect.left() + 11.0;
    let place = Rect::from_center_size(pos2(x + 7.5, middle), Vec2::splat(15.0));
    paint_icon(painter, place, icon, ink);
    x += 15.0;
    if words {
        x += 7.0;
        let at = pos2(x, middle - label.size().y / 2.0);
        x += label.size().x;
        painter.galley(at, label, ink);
    }
    if count > 0 {
        let place = Rect::from_min_size(pos2(x + 7.0, middle - 8.5), vec2(badge_width, 17.0));
        painter.rect_filled(place, 8.5, t.accent_fill);
        painter.galley(place.center() - badge.size() / 2.0, badge, Color32::WHITE);
    }
    response
}

/// An open file's tab: its name, the folder it's in if `folder` isn't empty,
/// and a cross that closes it. Unsaved, the cross is a dot until the pointer
/// is there. Returns the tab's response, and true if the cross was clicked.
pub fn file_tab(
    ui: &mut Ui,
    name: &str,
    folder: &str,
    selected: bool,
    unsaved: bool,
) -> (Response, bool) {
    let t = theme::of(ui);
    let label = measure(ui, name, 13.0, Color32::PLACEHOLDER);
    let place = measure(ui, folder, 11.5, t.text_3);
    let mut wide = 13.0 + label.size().x + 6.0 + 18.0 + 7.0;
    if !folder.is_empty() {
        wide += 6.0 + place.size().x;
    }
    let (rect, tab) = ui.allocate_exact_size(vec2(wide, ui.available_height()), Sense::click());
    let state = if unsaved { ", not saved" } else { "" };
    let title = format!("{name}{state}");
    tab.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, &title));

    let cross = Rect::from_center_size(
        pos2(rect.right() - 16.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let close = ui.interact(cross, tab.id.with("close"), Sense::click());
    name_widget(&close, egui::Role::Button, &format!("Close {name}"));
    let over = tab.hovered() || close.hovered();

    let painter = ui.painter();
    let (fill, ink) = match (selected, over) {
        (true, _) => (t.code, t.text),
        (false, true) => (t.hover, t.text),
        (false, false) => (Color32::TRANSPARENT, t.text_2),
    };
    painter.rect_filled(rect, 0.0, fill);
    painter.vline(rect.right(), rect.y_range(), Stroke::new(1.0, t.border));
    if selected {
        let top = Rect::from_min_size(rect.min, vec2(rect.width(), 2.0));
        painter.rect_filled(top, 0.0, t.accent_fill);
    }
    if tab.has_focus() {
        let ring = Stroke::new(1.5, t.accent);
        painter.rect_stroke(rect.shrink(1.0), 4.0, ring, egui::StrokeKind::Inside);
    }
    let middle = rect.center().y;
    let mut at = pos2(rect.left() + 13.0, middle - label.size().y / 2.0);
    let end = at.x + label.size().x;
    painter.galley(at, label, ink);
    if !folder.is_empty() {
        at = pos2(end + 6.0, middle - place.size().y / 2.0);
        painter.galley(at, place, t.text_3);
    }
    if close.hovered() || close.has_focus() {
        painter.rect_filled(cross, 5.0, t.raised);
        paint_icon(painter, cross.shrink(4.0), Icon::Cross, t.text);
    } else if unsaved {
        painter.circle_filled(cross.center(), 4.0, t.accent);
    } else if selected || over {
        paint_icon(painter, cross.shrink(4.5), Icon::Cross, t.text_3);
    }
    (tab, close.on_hover_text("Close").clicked())
}

/// An icon that's on or off, like a switch: in the accent color when on.
pub fn toggle(ui: &mut Ui, icon: Icon, on: bool, name: &str) -> Response {
    let t = theme::of(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let over = response.hovered() || response.has_focus();
    let (fill, ink) = match (on, over) {
        (true, false) => (t.accent_soft, t.accent),
        (true, true) => (t.accent.gamma_multiply(0.24), t.accent),
        (false, false) => (Color32::TRANSPARENT, t.text_2),
        (false, true) => (t.raised, t.text),
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    paint_icon(ui.painter(), rect.shrink(7.0), icon, ink);
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, on, name));
    response
}

/// A small labelled button on a tint of `color`.
pub fn chip(ui: &mut Ui, icon: Icon, color: Color32, name: &str) -> Response {
    let t = theme::of(ui);
    let room = (ui.available_width() - 38.0).max(0.0);
    let label = egui::WidgetText::from(RichText::new(name).size(12.5).color(t.text)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        room,
        egui::TextStyle::Body,
    );
    let size = vec2(label.size().x + 37.0, 27.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    name_widget(&response, egui::Role::Button, name);
    let strong = if response.hovered() || response.has_focus() {
        0.24
    } else {
        0.14
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 7.0, color.gamma_multiply(strong));
    let place =
        Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), Vec2::splat(14.0));
    paint_icon(painter, place, icon, color);
    let at = pos2(rect.left() + 28.0, rect.center().y - label.size().y / 2.0);
    painter.galley(at, label, t.text);
    response
}

/// The main action: filled with the accent color.
pub fn primary_button<'a>(ui: &mut Ui, atoms: impl IntoAtoms<'a>) -> Response {
    let t = theme::of(ui);
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for (state, fill) in [
            (&mut widgets.inactive, t.accent_fill),
            (&mut widgets.hovered, t.accent_fill_hover),
            (&mut widgets.active, t.accent_fill_hover),
        ] {
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, fill);
            state.fg_stroke.color = Color32::WHITE;
        }
        // The keyboard's focus shows as a ring in the text's color.
        widgets.active.bg_stroke = Stroke::new(1.5, t.text);
        ui.add(Button::new(atoms))
    })
    .inner
}

/// The round button that sends or stops: an icon on a filled circle.
pub fn round_button(ui: &mut Ui, icon: Icon, name: &str, fill: Color32, ink: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    name_widget(&response, egui::Role::Button, name);
    let hovered = response.hovered() || response.has_focus();
    let fill = if hovered {
        fill.gamma_multiply(0.88)
    } else {
        fill
    };
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 16.0, fill);
    if response.has_focus() {
        painter.circle_stroke(rect.center(), 17.5, Stroke::new(1.5, theme::of(ui).accent));
    }
    paint_icon(painter, rect.shrink(8.5), icon, ink);
    response.on_hover_text(name)
}

/// Text measured on one line, to place or size things by hand.
fn measure(ui: &Ui, text: &str, size: f32, color: Color32) -> std::sync::Arc<egui::Galley> {
    let font = egui::FontId::proportional(size);
    ui.painter().layout_no_wrap(text.to_string(), font, color)
}

/// A keycap: the shortcut that does the same.
pub fn kbd(ui: &mut Ui, keys: &str) -> Response {
    let t = theme::of(ui);
    let galley = measure(ui, keys, 11.0, t.text_3);
    let size = galley.size() + vec2(10.0, 5.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    let line = Stroke::new(1.0, t.border_strong);
    painter.rect_stroke(rect, 5.0, line, egui::StrokeKind::Inside);
    painter.galley(rect.min + vec2(5.0, 2.5), galley, t.text_3);
    response
}

/// A change as a letter, its color, and the word for it.
pub fn change(t: &Tokens, kind: ChangeKind) -> (&'static str, Color32, &'static str) {
    match kind {
        ChangeKind::Added => ("A", t.good, "Added"),
        ChangeKind::Modified => ("M", t.warn, "Modified"),
        ChangeKind::Deleted => ("D", t.bad, "Deleted"),
    }
}

/// The small heading over a group: "TASKS".
pub fn section(ui: &mut Ui, title: &str) -> Response {
    let color = theme::of(ui).text_3;
    ui.add(
        Label::new(
            theme::semibold(title.to_uppercase())
                .size(11.0)
                .extra_letter_spacing(0.6)
                .color(color),
        )
        .truncate(),
    )
}

/// A status in words, on a tint of its color.
pub fn pill(ui: &mut Ui, color: Color32, text: &str) -> Response {
    let galley = measure(ui, text, 12.0, color);
    let size = vec2(galley.size().x + 31.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, color.gamma_multiply(0.15));
    let middle = rect.left_center();
    painter.circle_filled(middle + vec2(13.0, 0.0), 3.5, color);
    let at = middle + vec2(21.0, -galley.size().y / 2.0);
    painter.galley(at, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, text));
    response
}

/// The dot in front of a task: a spinner while it runs.
pub fn status_dot(ui: &mut Ui, status: Status) {
    let color = theme::status_color(status, ui.visuals().dark_mode);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    if status == Status::Running {
        egui::Spinner::new().color(color).paint_at(ui, rect);
    } else {
        ui.painter().circle_filled(rect.center(), 4.0, color);
    }
}

/// One of a few options, side by side in a track. True if it changed.
///
/// Sized by hand: in a right-to-left layout, egui would turn the order
/// around and stretch the track.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let t = theme::of(ui);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, name, _)| measure(ui, name, 12.5, t.text).size().x + 20.0)
        .collect();
    let size = vec2(widths.iter().sum::<f32>() + 4.0, 28.0);
    let (track, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(track, 8.0, t.raised);
    let mut changed = false;
    let mut x = track.left() + 2.0;
    for ((option, name, help), width) in options.iter().zip(widths) {
        let rect = Rect::from_min_size(pos2(x, track.top() + 2.0), vec2(width, 24.0));
        x += width;
        let selected = value == option;
        let id = ui.scope_id().with(("segment", *name));
        let mut response = ui.interact(rect, id, Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, name)
        });
        let painter = ui.painter();
        if selected {
            // The chosen one stands out of the track like a raised key.
            let key = if ui.visuals().dark_mode {
                t.border_strong
            } else {
                t.bg
            };
            painter.rect_filled(rect, 6.0, key);
        }
        if response.has_focus() {
            let ring = Stroke::new(1.5, t.accent);
            painter.rect_stroke(rect, 6.0, ring, egui::StrokeKind::Inside);
        }
        let color = if selected || response.hovered() {
            t.text
        } else {
            t.text_2
        };
        let galley = measure(ui, name, 12.5, color);
        ui.painter()
            .galley(rect.center() - galley.size() / 2.0, galley, color);
        if !help.is_empty() {
            response = response.on_hover_text(*help);
        }
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    changed
}

/// On or off. The knob slides: `animate_bool` gives a number that moves from
/// 0 to 1 over the next frames.
pub fn switch(ui: &mut Ui, on: &mut bool, name: &str) -> Response {
    let t = theme::of(ui);
    let (rect, mut response) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let now = *on;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, now, name));
    let slide = ui.ctx().animate_bool(response.id, now);
    let painter = ui.painter();
    let fill = t.border_strong.lerp_to_gamma(t.accent_fill, slide);
    painter.rect_filled(rect, 11.0, fill);
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), slide);
    painter.circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    if response.has_focus() {
        let ring = Stroke::new(1.5, t.accent);
        painter.rect_stroke(rect.expand(3.0), 14.0, ring, egui::StrokeKind::Inside);
    }
    response
}

/// A slider that stops only at `titles`, from the least to the most. `at` is
/// the one it's on (None: not known). Gives back the one you moved it to.
pub fn stops(ui: &mut Ui, name: &str, titles: &[&str], at: Option<usize>) -> Option<usize> {
    let t = theme::of(ui);
    let last = titles.len().checked_sub(1)?;
    let mut now = at.unwrap_or(0).min(last);
    let before = now;
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().slider_width = ui.available_width();
            ui.spacing_mut().slider_rail_height = 6.0;
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = t.accent_fill;
            visuals.widgets.inactive.bg_fill = t.border_strong;
            ui.add(
                egui::Slider::new(&mut now, 0..=last)
                    .step_by(1.0)
                    .show_value(false)
                    .handle_shape(egui::style::HandleShape::Circle)
                    .trailing_fill(at.is_some()),
            )
        })
        .inner;
    // Where it stops. The handle's center stays this far from the ends.
    let rect = response.rect;
    let ends = rect.x_range().shrink(rect.height() / 2.5);
    let place = |stop: usize| {
        let x = egui::lerp(ends, stop as f32 / last.max(1) as f32);
        pos2(x, rect.center().y)
    };
    let painter = ui.painter();
    for stop in (0..=last).filter(|stop| *stop != now) {
        let color = if stop < now { Color32::WHITE } else { t.text_3 };
        painter.circle_filled(place(stop), 1.5, color);
    }
    // White, like the knob of a switch.
    let radius = 9.0;
    let edge = if response.has_focus() {
        Stroke::new(2.0, t.accent)
    } else {
        Stroke::new(1.0, t.border_strong)
    };
    painter.circle(place(now), radius, Color32::WHITE, edge);
    name_widget(&response, egui::Role::Slider, name);
    let title = titles.get(now).copied().unwrap_or_default();
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_value(title);
    });
    let chose = response.changed() || (at.is_none() && response.clicked());
    (now != before || chose).then_some(now)
}

/// A picker (a button that opens a list), with a chevron like the window's
/// other icons.
pub fn picker(id: &str) -> egui::ComboBox<'_> {
    egui::ComboBox::from_id_salt(id).icon(|ui, rect, visuals, _is_open| {
        let rect = Rect::from_center_size(rect.center(), Vec2::splat(12.0));
        paint_icon(
            ui.painter(),
            rect,
            Icon::ChevronDown,
            visuals.fg_stroke.color,
        );
    })
}

/// A card: a rounded box a step lighter than the main area.
pub fn card(t: &Tokens) -> Frame {
    Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(14, 12))
}

/// A command or a file name in a box of its own.
pub fn code_line(ui: &mut Ui, code: &str) {
    let t = theme::of(ui);
    Frame::new()
        .fill(t.code)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            text(
                ui,
                Label::new(RichText::new(code).monospace())
                    .selectable(true)
                    .wrap(),
            );
        });
}

/// What kind of news a banner is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Warning,
    Bad,
}

/// News across the column, with a button that dismisses it if `close`.
/// True if you dismissed it.
pub fn banner(ui: &mut Ui, tone: Tone, text: &str, close: bool) -> bool {
    let t = theme::of(ui);
    let (color, icon_kind) = match tone {
        Tone::Info => (t.info, Icon::Info),
        Tone::Good => (t.good, Icon::Check),
        Tone::Warning => (t.warn, Icon::Warning),
        Tone::Bad => (t.bad, Icon::Warning),
    };
    let mut dismissed = false;
    Frame::new()
        .fill(color.gamma_multiply(0.09))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(12, 5))
        .show(ui, |ui| {
            let wide = ui.available_width();
            let button = if close { 34.0 } else { 0.0 };
            let font = egui::FontId::proportional(13.0);
            let galley =
                ui.painter()
                    .layout(text.to_string(), font.clone(), t.text, wide - 25.0 - button);
            let height = galley.size().y.max(26.0);
            let (rect, _) = ui.allocate_exact_size(vec2(wide, height), Sense::hover());
            let at_icon = Rect::from_center_size(
                pos2(rect.left() + 8.0, rect.top() + 13.0),
                Vec2::splat(15.0),
            );
            paint_icon(ui.painter(), at_icon, icon_kind, color);
            let words = Rect::from_min_size(
                pos2(rect.left() + 25.0, rect.center().y - galley.size().y / 2.0),
                galley.size() + vec2(1.0, 0.0),
            );
            at(ui, words, |ui| {
                let text = RichText::new(text).font(font).color(t.text);
                self::text(ui, Label::new(text).selectable(true).wrap())
            });
            if close {
                let place = Rect::from_min_size(
                    pos2(rect.right() - 28.0, rect.top() - 2.0),
                    Vec2::splat(30.0),
                );
                dismissed = at(ui, place, |ui| {
                    icon_button(ui, Icon::Cross, "Dismiss").clicked()
                });
            }
        });
    dismissed
}

/// Text with `code` in backticks shown as chips in the code font.
pub fn inline_code(ui: &Ui, text: &str, size: f32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let style = ui.style();
    for (index, part) in text.split('`').enumerate() {
        if part.is_empty() {
            continue;
        }
        let part = if index % 2 == 1 {
            RichText::new(part)
                .code()
                .size(size - 1.0)
                .color(theme::of(ui).text)
        } else {
            RichText::new(part).size(size).color(color)
        };
        part.append_to(&mut job, style, egui::FontSelection::Default, Align::Center);
    }
    job
}

/// A path with its folders muted and its name clear, as one piece of text.
pub fn path_text(ui: &Ui, path: &str, size: f32) -> LayoutJob {
    let t = theme::of(ui);
    let (folders, name) = match path.rfind('/') {
        Some(at) => path.split_at(at + 1),
        None => ("", path),
    };
    let mut job = LayoutJob::default();
    for (part, color) in [(folders, t.text_3), (name, t.text)] {
        if !part.is_empty() {
            RichText::new(part).size(size).color(color).append_to(
                &mut job,
                ui.style(),
                egui::FontSelection::Default,
                Align::Center,
            );
        }
    }
    job
}

/// A clickable row across the full width, with rounded corners: tasks,
/// palette commands, files. `contents` are drawn left to right, centered.
pub fn row<R>(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    name: &str,
    contents: impl FnOnce(&mut Ui) -> R,
) -> (Response, R) {
    let t = theme::of(ui);
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let name = name.to_string();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &name));
    let fill = if selected {
        t.raised
    } else if response.hovered() {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.5, t.accent),
            egui::StrokeKind::Inside,
        );
    }
    // The parent already advanced by the full row height. A scope_builder
    // would advance it a second time to the shorter inner content rectangle.
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(9.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let inner = contents(&mut child);
    (response, inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_an_anvil_on_a_rounded_square() {
        let icon = brand_icon(64);
        let pixel = |x: usize, y: usize| {
            let at = (y * 64 + x) * 4;
            [0, 1, 2, 3].map(|channel| icon.rgba[at + channel])
        };
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        assert_eq!(pixel(0, 0)[3], 0, "the corner is see-through");
        assert_eq!(pixel(32, 26), [255; 4], "the anvil is white");
        let fill = theme::tokens(true).accent_fill;
        assert_eq!(pixel(32, 6), [fill.r(), fill.g(), fill.b(), 255]);
    }
}
