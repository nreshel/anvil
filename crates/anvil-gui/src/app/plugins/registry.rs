//! Searching the MCP Registry from the Plugins page: a public list of
//! thousands of tool servers. Only when you press the button, with what you
//! typed in the search box; a server it finds is set up like a suggested one.

use anvil_agent::registry::{self, Found};
use eframe::egui::{self, Button, Label, RichText, Ui};
use tokio::sync::oneshot;

use crate::app::App;
use crate::theme;
use crate::widgets;

/// A search of the registry, and what it found.
#[derive(Default)]
pub(super) struct Search {
    /// What was searched for. Empty: nothing yet.
    pub text: String,
    pub found: Found,
    pub error: Option<String>,
    asking: Option<oneshot::Receiver<Result<Found, String>>>,
    /// The answer that's coming adds to what was found ("More results").
    more: bool,
}

impl App {
    /// Asks the registry for `text`, away from the window's thread. `after`:
    /// the next results of the last search.
    fn search_registry(&mut self, ctx: &egui::Context, text: String, after: Option<String>) {
        let search = &mut self.plugins.registry;
        let (done, asking) = oneshot::channel();
        search.more = after.is_some();
        if !search.more {
            search.found = Found::default();
        }
        search.text.clone_from(&text);
        search.error = None;
        search.asking = Some(asking);
        let ctx = ctx.clone();
        self.handle.spawn(async move {
            let _ = done.send(registry::search(&text, after).await);
            ctx.request_repaint();
        });
    }

    /// Takes the registry's answer, once it's there.
    pub(super) fn poll_registry(&mut self) {
        let search = &mut self.plugins.registry;
        let Some(asking) = &mut search.asking else {
            return;
        };
        let answer = match asking.try_recv() {
            Ok(answer) => answer,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => Err("the search stopped unexpectedly".into()),
        };
        search.asking = None;
        match answer {
            Ok(found) if search.more => {
                let known = |name: &str| search.found.listed.iter().any(|l| l.name == name);
                let new: Vec<_> = found
                    .listed
                    .into_iter()
                    .filter(|l| !known(&l.name))
                    .collect();
                search.found.listed.extend(new);
                search.found.cannot += found.cannot;
                search.found.next = found.next;
            }
            Ok(found) => search.found = found,
            Err(why) => search.error = Some(why),
        }
    }

    /// The registry's part of the Plugins page.
    pub(super) fn registry_servers(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
        widgets::section(ui, "More from the MCP Registry");
        ui.add_space(4.0);
        let text = "A public list of thousands of tool servers. Anyone can add one, so each \
                    says who published it.";
        ui.add(Label::new(quiet(text)).wrap());
        ui.add_space(6.0);
        let typed = self.plugins.search.trim().to_string();
        let searching = self.plugins.registry.asking.is_some();
        if searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Searching the MCP Registry…");
            });
        } else if typed.is_empty() {
            let text = "Type what you're looking for in Search plugins, then search the registry.";
            ui.add(Label::new(quiet(text)).wrap());
        } else if typed != self.plugins.registry.text || self.plugins.registry.error.is_some() {
            let button = ui.button(format!("Search the MCP Registry for “{typed}”"));
            let text =
                format!("Sends “{typed}” to registry.modelcontextprotocol.io, nothing else.");
            ui.add(Label::new(quiet(&text)).wrap());
            if button.clicked() {
                self.search_registry(ui.ctx(), typed, None);
            }
        }
        let search = &self.plugins.registry;
        if let Some(why) = &search.error {
            let text = format!("The search didn't work: {why}.");
            ui.add(Label::new(RichText::new(text).size(13.0).color(t.bad)).wrap());
        }
        if search.text.is_empty() || (searching && !search.more) {
            ui.add_space(10.0);
            return;
        }
        let (listed, cannot, next) = (
            search.found.listed.clone(),
            search.found.cannot,
            search.found.next.clone(),
        );
        let asked = search.text.clone();
        ui.add_space(6.0);
        if listed.is_empty() && search.error.is_none() {
            let text = format!("Nothing it lists for “{asked}” can be set up by Anvil.");
            ui.add(Label::new(quiet(&text)).wrap());
        } else if !listed.is_empty() {
            ui.label(theme::semibold(format!("For “{asked}”")));
            ui.add_space(8.0);
        }
        let cols = ((ui.available_width() / 255.0) as usize).clamp(1, 3);
        for row in listed.chunks(cols) {
            ui.columns(cols, |columns| {
                for (ui, listed) in columns.iter_mut().zip(row) {
                    self.catalog_card(ui, &listed.entry, Some(&listed.by));
                }
            });
            ui.add_space(10.0);
        }
        if cannot > 0 {
            let s = if cannot == 1 { "" } else { "s" };
            let text = format!(
                "It found {cannot} more server{s} Anvil can't set up yet: they run in Docker, \
                 need .NET, or connect in a way Anvil doesn't speak."
            );
            ui.add(Label::new(quiet(&text)).wrap());
        }
        if let Some(next) = next {
            let idle = !searching;
            if ui.add_enabled(idle, Button::new("More results")).clicked() {
                self.search_registry(ui.ctx(), asked, Some(next));
            }
        }
        ui.add_space(10.0);
    }
}
