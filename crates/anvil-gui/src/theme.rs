//! Anvil's look: neutral charcoal (or paper white), one accent color (the
//! warm orange of hot metal) for what you act on, Inter for text and
//! JetBrains Mono for code.
//!
//! Every color comes from [`Tokens`], a small set of named roles ("surface",
//! "border", "text_2") with one value per theme. Drawing code asks for a role
//! rather than a color, so dark and light stay in step.

use std::sync::Arc;

use eframe::egui::epaint::text::VariationCoords;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin,
    RichText, Shadow, Stroke, TextStyle, Theme, ThemePreference, Ui, Vec2, Visuals,
};
use serde::{Deserialize, Serialize};

use crate::code::Paint;
use crate::thread::Status;

/// The one accent color, for painting (the status meter, spinners).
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

/// The colors, by role. `Copy`, so `let t = theme::of(ui);` is all a drawing
/// function needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    /// The main area.
    pub bg: Color32,
    /// The sidebar and the status bar: a step darker.
    pub sidebar: Color32,
    /// Cards, the composer.
    pub surface: Color32,
    /// Your messages, selected rows, chips.
    pub raised: Color32,
    /// Under the pointer.
    pub hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    /// Behind code: command output, the diff.
    pub code: Color32,
    pub text: Color32,
    /// Secondary text.
    pub text_2: Color32,
    /// Hints, line numbers, times.
    pub text_3: Color32,
    /// The accent as text or an outline.
    pub accent: Color32,
    /// The accent behind white text (a button): dark enough to read it.
    pub accent_fill: Color32,
    pub accent_fill_hover: Color32,
    /// A tint of the accent, behind what needs you.
    pub accent_soft: Color32,
    pub good: Color32,
    pub bad: Color32,
    pub warn: Color32,
    pub info: Color32,
    /// Behind removed and added lines, and behind the parts that changed.
    pub removed: Color32,
    pub removed_strong: Color32,
    pub added: Color32,
    pub added_strong: Color32,
    /// The editor's code colors. Comments use `text_3`.
    pub keyword: Color32,
    pub type_name: Color32,
    pub function: Color32,
    pub string: Color32,
    pub number: Color32,
}

impl Tokens {
    /// The color of a piece of code.
    pub fn paint(&self, paint: Paint) -> Color32 {
        match paint {
            Paint::Comment => self.text_3,
            Paint::Keyword => self.keyword,
            Paint::Type => self.type_name,
            Paint::Function => self.function,
            Paint::Text => self.string,
            Paint::Number => self.number,
        }
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn tokens(dark: bool) -> Tokens {
    let tint = |color: Color32, alpha: u8| {
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
    };
    if dark {
        let (good, bad) = (rgb(0x5CC97B), rgb(0xF26D6D));
        Tokens {
            bg: rgb(0x171717),
            sidebar: rgb(0x111111),
            surface: rgb(0x1E1E1E),
            raised: rgb(0x272727),
            hover: rgb(0x2B2B2B),
            border: rgb(0x2C2C2C),
            border_strong: rgb(0x3B3B3B),
            code: rgb(0x101010),
            text: rgb(0xECECEC),
            text_2: rgb(0xA6A6A6),
            text_3: rgb(0x7D7D7D),
            accent: ACCENT,
            accent_fill: rgb(0xD96A1E),
            accent_fill_hover: rgb(0xE87A2E),
            accent_soft: tint(ACCENT, 26),
            good,
            bad,
            warn: rgb(0xF2C94C),
            info: rgb(0x5AA4F5),
            removed: tint(bad, 34),
            removed_strong: tint(bad, 84),
            added: tint(good, 34),
            added_strong: tint(good, 84),
            keyword: rgb(0xD19AD6),
            type_name: rgb(0x74B5EA),
            function: rgb(0xE3C278),
            string: rgb(0x9CCB8A),
            number: rgb(0xE79A7B),
        }
    } else {
        let (good, bad) = (rgb(0x1E8A43), rgb(0xC62F2F));
        Tokens {
            bg: rgb(0xFFFFFF),
            sidebar: rgb(0xF6F6F5),
            surface: rgb(0xFBFBFA),
            raised: rgb(0xF0F0EE),
            hover: rgb(0xEBEBE9),
            border: rgb(0xE6E6E3),
            border_strong: rgb(0xD3D3CF),
            code: rgb(0xF7F7F5),
            text: rgb(0x1B1B1B),
            text_2: rgb(0x555555),
            text_3: rgb(0x767676),
            accent: rgb(0xC9590F),
            accent_fill: rgb(0xCC5D12),
            accent_fill_hover: rgb(0xB94F08),
            accent_soft: tint(ACCENT, 22),
            good,
            bad,
            warn: rgb(0xA07000),
            info: rgb(0x2F74D0),
            removed: tint(rgb(0xE04040), 30),
            removed_strong: tint(rgb(0xE04040), 74),
            added: tint(rgb(0x30A050), 32),
            added_strong: tint(rgb(0x30A050), 80),
            keyword: rgb(0x8A3A99),
            type_name: rgb(0x1D67B5),
            function: rgb(0x7A5A00),
            string: rgb(0x1F7A3D),
            number: rgb(0xB3431A),
        }
    }
}

/// The tokens of the theme `ui` is drawn in.
pub fn of(ui: &Ui) -> Tokens {
    tokens(ui.visuals().dark_mode)
}

// The fonts, compiled into the program (`include_bytes!`), so the window
// looks the same on every machine. Both are variable fonts: one file holds
// every weight, and "wght" picks one.
const INTER: &[u8] = include_bytes!("../fonts/InterVariable.ttf");
const JETBRAINS_MONO: &[u8] = include_bytes!("../fonts/JetBrainsMono-Variable.ttf");

/// The family for titles and names: Inter, semibold.
pub fn semibold_family() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// `text` in semibold (egui's `strong` only changes the color).
pub fn semibold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(semibold_family())
}

/// The system's Japanese font, for text Anvil's own fonts have no letters for:
/// without it they'd be empty boxes. It also has most Chinese characters.
const JAPANESE: [&str; 5] = [
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "C:/Windows/Fonts/YuGothM.ttc",
    "C:/Windows/Fonts/msgothic.ttc",
    // Linux, where Anvil is only developed and tested: Noto's, or IPA's.
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
];

/// `fonts` with the system's Japanese font after all others, if there is one.
fn with_japanese(mut fonts: FontDefinitions) -> FontDefinitions {
    let Some(data) = JAPANESE.iter().find_map(|path| std::fs::read(path).ok()) else {
        return fonts;
    };
    let name = "Japanese";
    let data = Arc::new(FontData::from_owned(data));
    fonts.font_data.insert(name.into(), data);
    for family in fonts.families.values_mut() {
        family.push(name.into());
    }
    fonts
}

/// The fonts that come with Anvil: the same on every computer.
pub fn fonts() -> FontDefinitions {
    let weight = |data: &'static [u8], weight: f32| {
        Arc::new(FontData::from_static(data).tweak(FontTweak {
            coords: VariationCoords::new([(b"wght", weight)]),
            ..FontTweak::default()
        }))
    };
    // Starts from egui's fonts: they stay as fallbacks for symbols.
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("Inter".into(), weight(INTER, 400.0));
    fonts
        .font_data
        .insert("Inter SemiBold".into(), weight(INTER, 600.0));
    fonts
        .font_data
        .insert("JetBrains Mono".into(), weight(JETBRAINS_MONO, 400.0));
    let fallbacks = fonts.families[&FontFamily::Proportional].clone();
    if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
        family.insert(0, "Inter".into());
    }
    if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
        family.insert(0, "JetBrains Mono".into());
    }
    let mut semibold = vec!["Inter SemiBold".to_string()];
    semibold.extend(fallbacks);
    fonts.families.insert(semibold_family(), semibold);
    fonts
}

/// Sets up the fonts and both themes once; `choose` switches between them.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(with_japanese(fonts()));
    ctx.set_visuals_of(Theme::Dark, visuals(Visuals::dark()));
    ctx.set_visuals_of(Theme::Light, visuals(Visuals::light()));
    ctx.all_styles_mut(|style| {
        use FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Body, FontId::new(14.0, Proportional)),
            (TextStyle::Button, FontId::new(13.5, Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, Monospace)),
            (TextStyle::Heading, FontId::new(18.0, semibold_family())),
        ]
        .into();
        let spacing = &mut style.spacing;
        spacing.item_spacing = Vec2::new(8.0, 6.0);
        spacing.button_padding = Vec2::new(11.0, 5.0);
        spacing.interact_size.y = 30.0;
        spacing.menu_margin = Margin::same(6);
        spacing.window_margin = Margin::same(18);
        spacing.icon_width = 16.0;
        spacing.icon_width_inner = 9.0;
        spacing.combo_width = 60.0;
        // Thin bars that float over the content, wider under the pointer.
        let mut scroll = egui::style::ScrollStyle::floating();
        scroll.bar_width = 8.0;
        scroll.floating_width = 4.0;
        scroll.foreground_color = false;
        spacing.scroll = scroll;
        style.animation_time = 0.12;
        // Labels don't select by dragging unless they say so: most of them
        // sit on rows you click.
        style.interaction.selectable_labels = false;
    });
}

pub fn choose(ctx: &egui::Context, choice: Choice) {
    ctx.set_theme(match choice {
        Choice::System => ThemePreference::System,
        Choice::Dark => ThemePreference::Dark,
        Choice::Light => ThemePreference::Light,
    });
}

/// Radius of buttons, cards and fields.
pub const RADIUS: u8 = 8;

fn visuals(mut visuals: Visuals) -> Visuals {
    let t = tokens(visuals.dark_mode);
    let radius = CornerRadius::same(RADIUS);

    visuals.panel_fill = t.bg;
    visuals.window_fill = t.surface;
    visuals.window_stroke = Stroke::new(1.0, t.border_strong);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.window_shadow = shadow(visuals.dark_mode, 10, 34);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.popup_shadow = shadow(visuals.dark_mode, 6, 20);
    visuals.faint_bg_color = t.surface;
    visuals.extreme_bg_color = t.code;
    visuals.text_edit_bg_color = Some(t.code);
    visuals.weak_text_color = Some(t.text_2);
    visuals.hyperlink_color = t.accent;
    visuals.error_fg_color = t.bad;
    visuals.warn_fg_color = t.warn;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(
        ACCENT.r(),
        ACCENT.g(),
        ACCENT.b(),
        if visuals.dark_mode { 70 } else { 50 },
    );
    visuals.selection.stroke = Stroke::new(1.0, t.text);
    visuals.code.bg_color = t.raised;
    visuals.code.corner_radius = CornerRadius::same(5);
    visuals.code.margin = Margin::symmetric(5, 0);

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = t.surface;
    widgets.noninteractive.weak_bg_fill = t.surface;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    widgets.noninteractive.corner_radius = radius;

    widgets.inactive.bg_fill = t.raised;
    widgets.inactive.weak_bg_fill = t.surface;
    widgets.inactive.bg_stroke = Stroke::new(1.0, t.border_strong);
    widgets.inactive.fg_stroke = Stroke::new(1.0, t.text);

    widgets.hovered.bg_fill = t.hover;
    widgets.hovered.weak_bg_fill = t.hover;
    widgets.hovered.bg_stroke = Stroke::new(1.0, t.text_3);
    widgets.hovered.fg_stroke = Stroke::new(1.5, t.text);

    // Pressed, or with the keyboard's focus: the focus must be easy to see
    // (accessibility), so it gets a clear accent ring.
    widgets.active.bg_fill = t.hover;
    widgets.active.weak_bg_fill = t.hover;
    widgets.active.bg_stroke = Stroke::new(1.5, t.accent);
    widgets.active.fg_stroke = Stroke::new(1.5, t.text);

    widgets.open.bg_fill = t.raised;
    widgets.open.weak_bg_fill = t.raised;
    widgets.open.bg_stroke = Stroke::new(1.0, t.border_strong);
    widgets.open.fg_stroke = Stroke::new(1.0, t.text);

    for state in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.corner_radius = radius;
        // Widgets don't grow under the pointer; only their colors change.
        state.expansion = 0.0;
    }
    visuals
}

pub fn shadow(dark: bool, y: i8, blur: u8) -> Shadow {
    Shadow {
        offset: [0, y],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 32 }),
    }
}

/// The badge color of a status.
pub fn status_color(status: Status, dark: bool) -> Color32 {
    let t = tokens(dark);
    match status {
        Status::Running => t.accent,
        Status::NeedsYou => t.warn,
        Status::ReadyToReview => t.info,
        Status::Done => t.good,
        Status::Failed => t.bad,
    }
}

pub fn status_name(status: Status) -> &'static str {
    match status {
        Status::Running => "Running",
        Status::NeedsYou => "Needs you",
        Status::ReadyToReview => "Ready to review",
        Status::Done => "Done",
        Status::Failed => "Stopped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast between two opaque colors.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let linear = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.040_45 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for dark in [true, false] {
            let t = tokens(dark);
            for background in [t.bg, t.sidebar, t.surface] {
                assert!(contrast(t.text, background) > 12.0, "dark: {dark}");
                assert!(contrast(t.text_2, background) > 5.0, "dark: {dark}");
                // Hints, at 12 points: at least 3.5 to 1.
                assert!(contrast(t.text_3, background) > 3.5, "dark: {dark}");
            }
            use Paint::{Function, Keyword, Number, Text, Type};
            for paint in [Keyword, Type, Function, Text, Number] {
                let color = t.paint(paint);
                assert!(contrast(color, t.code) > 4.5, "{paint:?}, dark: {dark}");
            }
            assert!(
                contrast(Color32::WHITE, t.accent_fill) > 3.4,
                "dark: {dark}"
            );
        }
    }
}
