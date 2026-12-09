//! Anvil's look: egui's dark and light themes, with one accent color (the
//! warm orange of hot metal), a denser layout, and the colors of the status
//! badges and the diff.

use eframe::egui::{self, Color32, Stroke, Theme, ThemePreference, Visuals};
use serde::{Deserialize, Serialize};

use crate::thread::Status;

/// The one accent color.
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x7A, 0x2E);

/// Which theme, kept between runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Choice {
    /// Follows the system's setting.
    #[default]
    System,
    Dark,
    Light,
}

impl Choice {
    pub fn name(self) -> &'static str {
        match self {
            Choice::System => "System",
            Choice::Dark => "Dark",
            Choice::Light => "Light",
        }
    }
}

/// Sets up both themes once; `choose` switches between them.
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Dark, visuals(Visuals::dark()));
    ctx.set_visuals_of(Theme::Light, visuals(Visuals::light()));
    ctx.all_styles_mut(|style| {
        // Dense but readable.
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.interact_size.y = 22.0;
    });
}

pub fn choose(ctx: &egui::Context, choice: Choice) {
    ctx.set_theme(match choice {
        Choice::System => ThemePreference::System,
        Choice::Dark => ThemePreference::Dark,
        Choice::Light => ThemePreference::Light,
    });
}

fn visuals(mut visuals: Visuals) -> Visuals {
    visuals.selection.bg_fill = ACCENT.linear_multiply(if visuals.dark_mode { 0.55 } else { 0.35 });
    visuals.selection.stroke = Stroke::new(
        1.0,
        if visuals.dark_mode {
            Color32::WHITE
        } else {
            Color32::BLACK
        },
    );
    visuals.hyperlink_color = ACCENT;
    // Keyboard focus must be easy to see (accessibility): a clear accent ring.
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.linear_multiply(0.8));
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, ACCENT);
    visuals
}

/// The badge color of a status.
pub fn status_color(status: Status, dark: bool) -> Color32 {
    match status {
        Status::Running => ACCENT,
        Status::NeedsYou => {
            if dark {
                Color32::from_rgb(0xF2, 0xC9, 0x4C)
            } else {
                Color32::from_rgb(0xB5, 0x84, 0x00)
            }
        }
        Status::ReadyToReview => Color32::from_rgb(0x4C, 0x9A, 0xF2),
        Status::Done => good(dark),
        Status::Failed => bad(dark),
    }
}

pub fn status_name(status: Status) -> &'static str {
    match status {
        Status::Running => "running",
        Status::NeedsYou => "needs you",
        Status::ReadyToReview => "ready to review",
        Status::Done => "done",
        Status::Failed => "failed",
    }
}

pub fn good(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x5C, 0xC9, 0x7B)
    } else {
        Color32::from_rgb(0x1E, 0x84, 0x3E)
    }
}

pub fn bad(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0xF2, 0x6D, 0x6D)
    } else {
        Color32::from_rgb(0xC0, 0x2B, 0x2B)
    }
}

/// Behind removed lines in the diff.
pub fn removed_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0xF2, 0x6D, 0x6D, 40)
    } else {
        Color32::from_rgba_unmultiplied(0xE0, 0x40, 0x40, 36)
    }
}

/// Behind added lines in the diff.
pub fn added_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0x5C, 0xC9, 0x7B, 40)
    } else {
        Color32::from_rgba_unmultiplied(0x30, 0xA0, 0x50, 36)
    }
}
