//! Settings → Models → Tuning: how each model Anvil runs was set up. The
//! context, the cache, where its layers are, the processor's cores, and the
//! memory that adds up to. Setup chose them; Set up a model… chooses again.

use anvil_config::{BackendKind, Config};
use anvil_setup::cores;
use anvil_setup::first_run::{Tuning, gigabytes, tuning};
use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, Label, RichText, Ui};

use super::App;
use super::dialogs::{divider, setting};
use crate::{theme, widgets};

/// Each model's tuning, read from its file once while Settings is open.
pub(super) type Tunings = Vec<(String, Tuning)>;

/// The models Anvil starts itself, in the settings' order.
pub(super) fn read(config: &Config) -> Tunings {
    config
        .profiles
        .iter()
        .filter(|(_, profile)| profile.backend == BackendKind::LlamaServer)
        .filter_map(|(name, profile)| Some((name.clone(), tuning(profile, cores::here())?)))
        .collect()
}

impl App {
    /// The section, if Anvil starts any model itself.
    pub(super) fn tuning_settings(&mut self, ui: &mut Ui) {
        let Some((config, _)) = &self.config else {
            return;
        };
        let tunings = self.tuning.get_or_insert_with(|| read(config));
        if tunings.is_empty() {
            return;
        }
        let t = theme::of(ui);
        ui.add_space(16.0);
        widgets::section(ui, "Tuning");
        ui.add_space(6.0);
        for (index, (name, tuning)) in tunings.iter().enumerate() {
            if index > 0 {
                divider(ui);
            }
            let help = match tuning.memory {
                Some(bytes) => format!("About {} with its cache", gigabytes(bytes)),
                None => "Its file can't be read".to_string(),
            };
            setting(ui, name, &help, |_| {});
            ui.add_space(2.0);
            for (what, value) in &tuning.rows {
                // "Context: 32K tokens", the name dimmer, in one line.
                let mut line = LayoutJob::default();
                let font = FontId::proportional(12.0);
                let format = |color| TextFormat::simple(font.clone(), color);
                line.append(&format!("{what}:"), 12.0, format(t.text_3));
                line.append(&format!(" {value}"), 2.0, format(t.text_2));
                ui.add(Label::new(line).truncate());
            }
            ui.add_space(4.0);
        }
        ui.add_space(4.0);
        let text = "Set up a model… tunes again, for a model or this computer that changed.";
        ui.label(RichText::new(text).size(12.0).color(t.text_3));
        ui.add_space(16.0);
    }
}
