//! The thinking slider next to the model picker: how hard each model thinks.
//! It only has the levels that model offers (`anvil_setup::thinking`).

use std::collections::BTreeMap;

use anvil_agent::Settings;
use anvil_config::{BackendKind, Config, Profile};
use anvil_setup::thinking::{self, Offer, title};
use eframe::egui::{self, RichText, Stroke, Ui};

use super::{App, Prefs};
use crate::theme;
use crate::widgets::{self, Icon};

/// The level you chose, by profile. A profile that isn't in it thinks as
/// anvil.toml says.
pub type Levels = BTreeMap<String, String>;

/// Gives a task the level you chose for its model.
pub(super) async fn apply(
    settings: &mut Settings,
    (name, profile): (&str, &Profile),
    levels: &Levels,
    known: Option<Offer>,
) {
    if let Some(level) = levels.get(name) {
        let offer = match known {
            Some(offer) => Some(offer),
            None => thinking::offer(profile).await,
        };
        thinking::apply(settings, profile, offer.as_ref(), level);
    }
}

/// One setting for every model became one for each.
pub(super) fn move_old_setting(prefs: &mut Prefs, config: &Config) {
    let Some(old) = prefs.reasoning_effort.take() else {
        return;
    };
    for name in config.profiles.keys().filter(|_| !old.is_empty()) {
        let level = prefs.thinking.entry(name.clone());
        level.or_insert_with(|| old.clone());
    }
}

/// How a model thinks when you don't choose, if that's known.
fn usual<'a>(profile: &'a Profile, offer: Option<&'a Offer>) -> Option<&'a str> {
    let Some(offer) = offer else {
        return profile.reasoning_effort.as_deref();
    };
    let has = |level: &&String| offer.thinking.levels.contains(level);
    let file = profile.reasoning_effort.as_ref().filter(has);
    file.or(offer.thinking.default.as_ref()).map(String::as_str)
}

/// One model in the slider's popup.
struct Row {
    name: String,
    /// What Auto uses it for; None if you picked the model yourself.
    role: Option<&'static str>,
    /// None: can't be told now.
    offer: Option<Offer>,
    /// The level you chose, if the model has it.
    chosen: Option<String>,
    usual: Option<String>,
    in_ollama: bool,
}

impl Row {
    fn now(&self) -> Option<&str> {
        self.chosen.as_deref().or(self.usual.as_deref())
    }

    fn has_levels(&self) -> bool {
        let levels = self.offer.as_ref().map(|offer| &offer.thinking.levels);
        levels.is_some_and(|levels| !levels.is_empty())
    }
}

impl App {
    /// The models your next message can go to: the one you picked, or the two
    /// Auto picks from.
    fn thinking_rows(&self) -> Vec<Row> {
        let Some((config, _)) = &self.config else {
            return Vec::new();
        };
        let picked = self.prefs.profile.as_ref();
        let picked = picked.filter(|name| config.profiles.contains_key(*name));
        let names = match (picked, self.roles().filter(|_| config.route.is_some())) {
            (Some(name), _) => vec![(name.clone(), None)],
            (None, None) => vec![(config.profile.clone(), None)],
            (None, Some(roles)) if roles.everyday == roles.coding => vec![(roles.coding, None)],
            (None, Some(roles)) => vec![
                (roles.everyday, Some("Everyday")),
                (roles.coding, Some("Coding")),
            ],
        };
        let row = |(name, role): (String, _)| {
            let profile = config.profiles.get(&name)?;
            let offer = self.offers.of(&name);
            let chosen = self.prefs.thinking.get(&name).filter(|level| {
                let levels = offer.as_ref().map(|offer| &offer.thinking.levels);
                levels.is_none_or(|levels| levels.contains(level))
            });
            Some(Row {
                role,
                chosen: chosen.cloned(),
                usual: usual(profile, offer.as_ref()).map(str::to_string),
                in_ollama: profile.backend == BackendKind::Ollama,
                offer,
                name,
            })
        };
        names.into_iter().filter_map(row).collect()
    }

    /// Nothing at all for a model that always thinks the same way.
    pub(super) fn thinking_picker(&mut self, ui: &mut Ui) {
        let rows = self.thinking_rows();
        let shown: Vec<&str> = rows
            .iter()
            .filter(|row| row.offer.is_none() || row.has_levels())
            .filter_map(Row::now)
            .map(title)
            .collect();
        let text = match shown[..] {
            [] if rows.iter().any(Row::has_levels) => "Thinking".to_string(),
            [] => return,
            [first, second] if first != second => format!("{first} / {second}"),
            [first, ..] => first.to_string(),
        };
        let t = theme::of(ui);
        let button = ui
            .scope(|ui| {
                // A plain word until the pointer is over it, like the model.
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                widgets.inactive.bg_stroke = Stroke::NONE;
                widgets.inactive.fg_stroke.color = t.text_2;
                widgets.hovered.bg_stroke = Stroke::NONE;
                let config = egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                let words = RichText::new(&text).size(13.0);
                let button = egui::Button::new((widgets::atom(Icon::Gauge, 14.0), words))
                    .wrap_mode(egui::TextWrapMode::Extend);
                egui::containers::menu::MenuButton::from_button(button)
                    .config(config)
                    .ui(ui, |ui| self.thinking_rows_ui(ui, &rows))
                    .0
            })
            .inner;
        let name = format!("Thinking: {text}");
        widgets::name_widget(&button, egui::Role::Button, &name);
        button.on_hover_text("How hard the model thinks before it answers");
    }

    fn thinking_rows_ui(&mut self, ui: &mut Ui, rows: &[Row]) {
        let t = theme::of(ui);
        // A menu stretches what's in it, text too. This isn't a list of items.
        let plain = egui::Layout::top_down(egui::Align::Min);
        egui::Frame::new().inner_margin(8).show(ui, |ui| {
            ui.set_width(290.0);
            ui.with_layout(plain, |ui| {
                for row in rows {
                    self.thinking_row(ui, row);
                    ui.add_space(8.0);
                }
                let hint = "More thinking is slower, but better at hard tasks. Your choice \
                            counts from your next message on.";
                ui.label(RichText::new(hint).size(12.0).color(t.text_3));
            });
        });
    }

    fn thinking_row(&mut self, ui: &mut Ui, row: &Row) {
        let t = theme::of(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new(&row.name).strong());
            if let Some(role) = row.role {
                ui.label(RichText::new(role).size(12.0).color(t.text_3));
            }
            let end = egui::Layout::right_to_left(egui::Align::Center);
            ui.with_layout(end, |ui| {
                if !row.has_levels() {
                    return;
                }
                ui.label(row.now().map_or("Not set", title));
                if row.chosen.is_some() {
                    let usual = row.usual.as_deref().map_or("its own", title);
                    let help = format!("Back to the usual: {usual}");
                    if widgets::icon_button(ui, Icon::Undo, &help).clicked() {
                        self.prefs.thinking.remove(&row.name);
                    }
                }
            });
        });
        let quiet = |text: &str| RichText::new(text).size(12.5).color(t.text_2);
        let Some(offer) = &row.offer else {
            let why = if row.in_ollama {
                "Its levels show here once Ollama is running."
            } else {
                "Its levels can't be read from its model file."
            };
            ui.label(quiet(why));
            return;
        };
        let levels = &offer.thinking.levels;
        if levels.is_empty() {
            ui.label(quiet("This model always thinks the same way."));
            return;
        }
        let titles: Vec<&str> = levels.iter().map(|level| title(level)).collect();
        let now = row.now();
        let at = levels.iter().position(|level| now == Some(level.as_str()));
        let name = format!("How hard {} thinks", row.name);
        if let Some(level) = widgets::stops(ui, &name, &titles, at).and_then(|at| levels.get(at)) {
            let levels = &mut self.prefs.thinking;
            levels.insert(row.name.clone(), level.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ui_tests::{demo_with_config, frames, picture};
    use anvil_llm::Thinking;
    use egui_kittest::kittest::Queryable;

    fn offer(levels: &[&str], default: &str) -> Offer {
        Offer {
            thinking: Thinking {
                levels: levels.iter().map(|level| level.to_string()).collect(),
                default: Some(default.to_string()),
            },
            context: Some(131_072),
        }
    }

    const QWEN: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

    #[test]
    fn each_model_has_a_slider_with_its_own_levels() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo_with_config(project.path());
        let gpt = offer(&["low", "medium", "high"], "medium");
        h.state_mut().offers.set("gpt-oss-20b", gpt);
        h.state_mut().offers.set("qwen4", offer(&QWEN, "high"));
        frames(&mut h, 3);
        // Auto: both models. anvil.toml has both on low.
        h.get_by_label("Thinking: Low").click();
        frames(&mut h, 4);
        picture(&mut h, "thinking-auto");
        let slider = |name: &str| format!("How hard {name} thinks");
        h.get_by_label(&slider("gpt-oss-20b")).focus();
        frames(&mut h, 2);
        for _ in 0..5 {
            h.key_press(egui::Key::ArrowRight);
            frames(&mut h, 2);
        }
        // Not past the last one it has.
        assert_eq!(h.state().prefs.thinking["gpt-oss-20b"], "high");
        assert!(!h.state().prefs.thinking.contains_key("qwen4"));
        h.get_by_label("Thinking: High / Low");

        // Clicking the rail's far end picks the most the other one has.
        let rail = h.get_by_label(&slider("qwen4")).rect();
        let end = egui::pos2(rail.right() - 6.0, rail.center().y);
        h.event(egui::Event::PointerMoved(end));
        frames(&mut h, 2);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            frames(&mut h, 2);
        }
        assert_eq!(h.state().prefs.thinking["qwen4"], "max");
        picture(&mut h, "thinking-chosen");

        // Kept for next time, each with its own.
        let json = serde_json::to_string(&h.state().prefs).unwrap();
        let restored: Prefs = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.thinking, h.state().prefs.thinking);

        // Back to anvil.toml's.
        let undo = h.get_all_by_label("Back to the usual: Low").next();
        undo.unwrap().click();
        frames(&mut h, 3);
        assert!(!h.state().prefs.thinking.contains_key("gpt-oss-20b"));

        // It fits in a narrow window too, on a row of its own.
        h.state_mut()
            .prefs
            .thinking
            .insert("gpt-oss-20b".into(), "high".into());
        for (width, name) in [(700.0, "thinking-narrow"), (1280.0, "thinking-wide")] {
            h.set_size(egui::vec2(width, 620.0));
            frames(&mut h, 6);
            picture(&mut h, name);
            let send = h.get_by_label("Send").rect();
            let plugins = h.get_by_label("Chat plugins").rect();
            let thinking = h.get_by_label("Thinking: High / Max").rect();
            assert!(thinking.right() < plugins.left() && plugins.right() < send.left());
            assert!(thinking.height() < 32.0, "{thinking:?}");
            let model = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model");
            let one_row = (model.rect().center().y - thinking.center().y).abs() < 3.0;
            assert_eq!(one_row, width > 1000.0);
        }
    }

    #[test]
    fn the_slider_follows_the_model_you_pick() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo_with_config(project.path());
        h.state_mut().prefs.profile = Some("qwen4".into());
        h.state_mut()
            .offers
            .set("qwen4", offer(&["off", "on"], "on"));
        frames(&mut h, 3);
        // anvil.toml says low, and this one has no low: it does as it does.
        h.get_by_label("Thinking: On").click();
        frames(&mut h, 4);
        picture(&mut h, "thinking-switch");
        h.get_by_label("How hard qwen4 thinks").focus();
        frames(&mut h, 2);
        h.key_press(egui::Key::ArrowLeft);
        frames(&mut h, 3);
        assert_eq!(h.state().prefs.thinking["qwen4"], "off");
        h.get_by_label("Thinking: Off");
        // A choice it doesn't have (any more) isn't shown as one.
        h.state_mut()
            .offers
            .set("qwen4", offer(&["low", "high"], "high"));
        frames(&mut h, 3);
        h.get_by_label("Thinking: Low");
        // No levels, no slider.
        h.state_mut().offers.set("qwen4", Offer::default());
        frames(&mut h, 3);
        assert!(h.query_by_label_contains("Thinking:").is_none());
    }

    #[test]
    fn levels_that_cant_be_read_say_why() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo_with_config(project.path());
        h.state_mut().prefs.profile = Some("qwen4".into());
        frames(&mut h, 3);
        h.get_by_label("Thinking: Low").click();
        frames(&mut h, 4);
        h.get_by_label("Its levels show here once Ollama is running.");
    }

    #[test]
    fn the_old_setting_becomes_one_for_each_model() {
        let text = include_str!("../../../../anvil.toml");
        let config = Config::from_toml(text, std::path::Path::new(".")).unwrap();
        // As saved before there were sliders.
        let mut prefs: Prefs = serde_json::from_str(r#"{"reasoning_effort":"high"}"#).unwrap();
        prefs.thinking.insert("qwen4".into(), "max".into());
        move_old_setting(&mut prefs, &config);
        assert_eq!(prefs.reasoning_effort, None);
        assert_eq!(prefs.thinking["gpt-oss-20b"], "high");
        assert_eq!(prefs.thinking["qwen4"], "max");
    }

    #[tokio::test]
    async fn a_task_thinks_as_hard_as_you_chose_for_its_model() {
        let text = include_str!("../../../../anvil.toml");
        let config = Config::from_toml(text, std::path::Path::new(".")).unwrap();
        let mut levels = Levels::new();
        levels.insert("qwen4".into(), "high".into());
        let after = async |name: &str| {
            let profile = &config.profiles[name];
            let mut settings = anvil_setup::agent_settings(&config, profile, None).unwrap();
            let known = Some(offer(&QWEN, "high"));
            apply(&mut settings, (name, profile), &levels, known).await;
            (
                settings.sampling.reasoning_effort.unwrap(),
                settings.reply_max_tokens,
            )
        };
        assert_eq!(after("qwen4").await, ("high".to_string(), 16_384));
        assert_eq!(after("gpt-oss-20b").await, ("low".to_string(), 4096));
    }
}
