//! The tools that tool servers give the model, and whether they fit the
//! model you use: the meter on the Plugins page, the switches on a plugin's
//! page, and the badges on the suggested servers.

use std::collections::BTreeSet;
use std::path::Path;

use anvil_agent::fit::{Fit, Load, Room};
use anvil_agent::{Plugin, Standing, ToolInfo, ToolServer};
use eframe::egui::{Label, RichText, Sense, Ui, vec2};

use crate::app::App;
use crate::theme;
use crate::widgets::{self, Tone};

/// The model a task would use now: what it has for tools, and its name.
pub(super) struct Model {
    pub room: Room,
    pub name: String,
}

impl App {
    /// The model a task would use now. None without one.
    pub(super) fn tool_model(&self) -> Option<Model> {
        let (config, _) = self.config.as_ref()?;
        let profile_name = self.next_profile()?;
        let profile = config.profiles.get(&profile_name)?;
        let budget = usize::try_from(config.context_for(profile).budget_tokens).ok()?;
        // The file's name often says the size when the name it's served by
        // doesn't.
        let file = profile.model_path.as_deref().and_then(Path::file_stem);
        let file = file.map(|stem| stem.to_string_lossy().into_owned());
        let file = file.unwrap_or_default();
        let room = Room::new(budget, &format!("{} {file}", profile.model));
        let name = [profile.model.trim(), file.trim(), &profile_name]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default()
            .to_string();
        Some(Model { room, name })
    }

    /// The tools that are on here, as their servers had them when they were
    /// last tried, and how many of those servers weren't tried yet. Servers
    /// you blocked don't count.
    pub(super) fn tools_on_here(&self) -> (Load, usize) {
        let mut load = Load::default();
        let mut untried = 0;
        let installed = self.plugins.installed.clone();
        for plugin in installed.iter().filter(|p| self.enabled(&p.name)) {
            for server in &plugin.servers {
                let choice = self.prefs.plugins.choices.get(&plugin.server_key(server));
                if Plugin::standing(&server.fingerprint, choice) == Standing::Denied {
                    continue;
                }
                if server.tools.is_empty() {
                    untried += 1;
                } else {
                    load = load + server.tools_on().collect();
                }
            }
        }
        (load, untried)
    }

    /// The meter at the top of the Plugins page, once some tools are on.
    pub(super) fn tools_meter(&self, ui: &mut Ui) {
        let (load, untried) = self.tools_on_here();
        if load.tools == 0 && untried == 0 {
            return;
        }
        let Some(model) = self.tool_model() else {
            return;
        };
        meter(ui, &model, load, "");
        if untried > 0 {
            let (s, isn_t) = if untried == 1 {
                ("", "isn't")
            } else {
                ("s", "aren't")
            };
            let text = format!(
                "{untried} tool server{s} {isn_t} counted yet: open its plugin and press Try it."
            );
            let text = RichText::new(text).size(13.0).color(theme::of(ui).text_2);
            ui.add(Label::new(text).wrap());
        }
        ui.add_space(14.0);
    }

    /// The switches for a server's tools, on its plugin's page.
    pub(super) fn tool_switches(&mut self, ui: &mut Ui, plugin: &Plugin, server: &ToolServer) {
        let t = theme::of(ui);
        if server.tools.is_empty() {
            let text = "Try it to see its tools and switch off the ones you don't need.";
            ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_2)).wrap());
            return;
        }
        let on: Load = server.tools_on().collect();
        let text = format!(
            "{} of {} tools on, about {} tokens of every message.",
            on.tools,
            server.tools.len(),
            on.tokens
        );
        ui.label(RichText::new(text).size(13.0).color(t.text_2));
        let mut off = server.off.clone();
        if !tool_list(ui, &server.tools, &mut off) {
            return;
        }
        let Some(store) = &self.plugins.store else {
            return;
        };
        match store.switch_off(&plugin.name, &server.spec.name, &off) {
            Ok(_) => self.plugins.refresh(),
            Err(error) => self.plugins.notice = Some((Tone::Bad, error.to_string())),
        }
    }

    /// How a server from the list would fit, as a badge. Nothing without a
    /// model, or when its page doesn't say how many tools it has.
    pub(super) fn fit_badge(&self, ui: &mut Ui, load: Option<Load>) {
        let (Some(model), Some(load)) = (self.tool_model(), load) else {
            return;
        };
        let t = theme::of(ui);
        let (on, _) = self.tools_on_here();
        let (color, text) = match model.room.fit(load, on) {
            Fit::Fits => (t.good, "Fits this model"),
            Fit::Crowded => (t.warn, "Fits with fewer tools on"),
            Fit::TooMany => (t.warn, "Too many for this model"),
        };
        let handled = match model.room.tools {
            Some(most) => format!(" and handles about {most} tools well"),
            None => String::new(),
        };
        let help = format!(
            "About {} tools, {} tokens. {} has {} tokens for tools{handled}. With it, {} tools \
             would be on. You can switch tools off once it's added.",
            load.tools,
            load.tokens,
            model.name,
            model.room.tokens,
            on.tools + load.tools,
        );
        widgets::pill(ui, color, text).on_hover_text(help);
    }
}

/// A switch for each tool. `off` holds the ones switched off. True: you
/// changed it.
pub(super) fn tool_list(ui: &mut Ui, tools: &[ToolInfo], off: &mut BTreeSet<String>) -> bool {
    let t = theme::of(ui);
    let before = off.clone();
    if tools.len() > 5 {
        ui.horizontal(|ui| {
            if ui.small_button("All on").clicked() {
                off.clear();
            }
            if ui.small_button("All off").clicked() {
                off.extend(tools.iter().map(|tool| tool.name.clone()));
            }
        });
    }
    for tool in tools {
        ui.horizontal(|ui| {
            let mut on = !off.contains(&tool.name);
            let switch = ui.checkbox(&mut on, &tool.title);
            let switch = match tool.description.trim() {
                "" => switch,
                about => switch.on_hover_text(about),
            };
            if switch.changed() {
                if on {
                    off.remove(&tool.name);
                } else {
                    off.insert(tool.name.clone());
                }
            }
            let tokens = format!("{} tokens", tool.tokens);
            ui.label(RichText::new(tokens).small().color(t.text_3));
        });
    }
    *off != before
}

/// What the tools on take, against what `model` has for them: a line and a
/// bar, and a warning if it may have too many. `lead` comes first.
pub(super) fn meter(ui: &mut Ui, model: &Model, load: Load, lead: &str) {
    let t = theme::of(ui);
    let s = if load.tools == 1 { "" } else { "s" };
    let text = format!(
        "{lead}{} tool{s} on, about {} of the {} tokens {} has for tools.",
        load.tools, load.tokens, model.room.tokens, model.name
    );
    ui.add(Label::new(RichText::new(text).size(13.0)).wrap());
    let fits = model.room.holds(load);
    let width = ui.available_width().min(420.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, t.border);
    let share = (load.tokens as f32 / model.room.tokens.max(1) as f32).clamp(0.0, 1.0);
    let mut used = rect;
    used.set_width(width * share);
    painter.rect_filled(used, 3.0, if fits { t.accent } else { t.warn });
    ui.add_space(4.0);
    let warn = |ui: &mut Ui, text: String| {
        ui.add(Label::new(RichText::new(text).size(13.0).color(t.warn)).wrap());
    };
    if let Some(most) = model.room.tools
        && load.tools > most
    {
        warn(
            ui,
            format!(
                "A model this size handles about {most} tools well. With more, it may pick the \
                 wrong one: switch off the ones you don't need."
            ),
        );
    }
    if load.tokens > model.room.tokens {
        warn(
            ui,
            "That's more than fits: each task leaves out the tools it needs least.".into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn the_meter_warns_when_the_model_has_too_many() {
        let model = Model {
            room: Room {
                tokens: 4000,
                tools: Some(10),
            },
            name: "Qwen3.5-9B".into(),
        };
        let shown = |load: Load| {
            let mut harness = egui_kittest::Harness::new_ui(|ui| meter(ui, &model, load, ""));
            harness.run();
            let text = |part: &str| harness.query_by_label_contains(part).is_some();
            (
                text("tools on, about"),
                text("handles about 10 tools"),
                text("more than fits"),
            )
        };
        let load = |tools, tokens| Load { tools, tokens };
        assert_eq!(shown(load(4, 900)), (true, false, false));
        assert_eq!(shown(load(12, 1500)), (true, true, false));
        assert_eq!(shown(load(3, 5000)), (true, false, true));
    }

    #[test]
    fn a_switch_changes_which_tools_are_off() {
        let tools: Vec<ToolInfo> = (1..=6)
            .map(|n| ToolInfo {
                name: format!("tool_{n}"),
                title: format!("Tool {n}"),
                description: String::new(),
                tokens: 100,
            })
            .collect();
        let mut off = BTreeSet::new();
        let mut changed = false;
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            changed |= tool_list(ui, &tools, &mut off);
        });
        harness.run();
        harness.get_by_label("Tool 2").click();
        harness.run();
        drop(harness);
        assert!(changed);
        assert_eq!(off, BTreeSet::from(["tool_2".to_string()]));
    }
}
