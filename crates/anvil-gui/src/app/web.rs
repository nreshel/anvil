//! Web search: the globe next to the composer, and its part of Settings.

use std::collections::BTreeMap;

use anvil_agent::{Provider, Web};
use eframe::egui::{Margin, RichText, TextEdit, Ui};
use serde::{Deserialize, Serialize};

use super::{App, Ask};
use crate::theme;
use crate::widgets::{self, Icon};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// The model may look things up, from your next message on.
    pub on: bool,
    /// You have read where your searches go.
    pub explained: bool,
    pub provider: Provider,
    /// Your own keys, by provider. Without one it's free, with a limit.
    pub keys: BTreeMap<Provider, String>,
}

impl Preferences {
    /// What the model searches with; None if it's off.
    pub fn search(&self) -> Option<Web> {
        let own = self.keys.get(&self.provider).map(|key| key.trim());
        let own = own.filter(|key| !key.is_empty()).map(str::to_string);
        let key = own.or_else(|| self.provider.key_from_env());
        self.on.then(|| Web::new(self.provider, key))
    }
}

impl App {
    /// The globe: on or off. The first time, it says where searches go.
    pub(super) fn web_switch(&mut self, ui: &mut Ui) {
        let web = &mut self.prefs.web;
        let site = web.provider.site();
        let help = if web.on {
            format!("Web search is on: the model can look things up with {site}")
        } else {
            "Web search is off: the model only knows what it learned and what's here".to_string()
        };
        let button = widgets::toggle(ui, Icon::Globe, web.on, "Web search").on_hover_text(help);
        if button.clicked() {
            if web.on || web.explained {
                web.on = !web.on;
            } else {
                self.ask = Some(Ask::Web);
            }
        }
    }

    /// What you should know before the first search.
    pub(super) fn web_text(&self) -> String {
        let provider = self.prefs.web.provider;
        format!(
            "The model then decides itself when to look something up. Its search words and the \
             pages it opens go to {} ({}), a company outside your computer. It's told to leave \
             your code and names out of them, but a model can get that wrong.\n\nThe globe \
             switches it off again. Settings has another search service, and a place for a key \
             of your own.",
            provider.name(),
            provider.site()
        )
    }

    pub(super) fn web_settings(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let web = &mut self.prefs.web;
        widgets::section(ui, "Web search");
        ui.add_space(6.0);
        let help = "Gets the model's searches when the globe by your message is on.";
        super::dialogs::setting(ui, "Search service", help, |ui| {
            let choices = Provider::ALL.map(|one| (one, one.name(), one.site()));
            widgets::segmented(ui, &mut web.provider, &choices);
        });
        super::dialogs::divider(ui);
        let name = web.provider.name();
        let help = "For more searches. Kept here as plain text.";
        super::dialogs::setting(ui, "Your own key", help, |ui| {
            let key = web.keys.entry(web.provider).or_default();
            let hint = RichText::new("None: free, with a limit").color(t.text_3);
            let field = ui.add(
                TextEdit::singleline(key)
                    .password(true)
                    .hint_text(hint)
                    .margin(Margin::symmetric(9, 6))
                    .desired_width(250.0),
            );
            widgets::name_widget(
                &field,
                eframe::egui::Role::TextInput,
                &format!("{name} key"),
            );
        });
        web.keys.retain(|_, key| !key.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ui_tests::{demo, frames, picture};
    use egui_kittest::kittest::Queryable;

    #[test]
    fn the_globe_says_where_searches_go_before_the_first_one() {
        let project = tempfile::tempdir().unwrap();
        let mut h = demo(project.path());
        frames(&mut h, 3);
        assert!(h.state().prefs.web.search().is_none());
        h.get_by_label("Web search").click();
        frames(&mut h, 3);
        h.get_by_label("Let the model search the web?");
        h.get_by_label_contains("exa.ai");
        picture(&mut h, "web-search-question");
        h.get_by_label("Cancel").click();
        frames(&mut h, 3);
        assert!(!h.state().prefs.web.on);
        h.get_by_label("Web search").click();
        frames(&mut h, 3);
        h.get_by_label("Switch on").click();
        frames(&mut h, 3);
        assert_eq!(
            h.state().prefs.web.search().unwrap().provider(),
            Provider::Exa
        );
        picture(&mut h, "web-search-on");
        // Off and on again: it doesn't explain it twice.
        for on in [false, true] {
            h.get_by_label("Web search").click();
            frames(&mut h, 3);
            assert_eq!(h.state().prefs.web.on, on);
            assert!(h.state().ask.is_none());
        }
        h.state_mut().settings_open = true;
        frames(&mut h, 3);
        h.get_by_label("Parallel").scroll_to_me();
        frames(&mut h, 3);
        h.get_by_label("Parallel").click();
        frames(&mut h, 3);
        assert_eq!(h.state().prefs.web.provider, Provider::Parallel);
        picture(&mut h, "web-search-settings");
        // An empty key isn't kept.
        assert!(h.state().prefs.web.keys.is_empty());
        let json = serde_json::to_string(&h.state().prefs).unwrap();
        let restored: crate::app::Prefs = serde_json::from_str(&json).unwrap();
        assert!(restored.web.on && restored.web.explained);
    }
}
