//! Signing in to a tool server on the web: the button, the wait while you're
//! in the browser, and what to fill in for a service that only takes apps it
//! knows. In the setup steps, and on a plugin's page.

use std::sync::{Arc, OnceLock};

use anvil_agent::sign_in::COME_BACK;
use anvil_agent::{App as Registered, Connection, Keeper, McpError, sign_in};
use eframe::egui::{self, Button, Label, OpenUrl, RichText, TextEdit, Ui};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::theme;
use crate::widgets;

/// One sign-in, from its button on.
#[derive(Default)]
pub(super) struct SignIn {
    waiting: Option<Waiting>,
    pub(super) failed: Option<McpError>,
    /// Anvil's client ID there, and its secret, if you had to register it.
    pub(super) id: String,
    pub(super) secret: String,
}

/// Dropped, it stops waiting for the browser.
struct Waiting {
    /// The page in your browser, once it's known.
    page: Arc<OnceLock<String>>,
    done: oneshot::Receiver<Result<(), McpError>>,
}

impl SignIn {
    /// Opens the sign-in page of the server at `connection`, and keeps what
    /// comes back in `keeper`. `connection` may ask the system's key store,
    /// so it runs away from the window's thread.
    pub(super) fn start(
        &mut self,
        handle: &Handle,
        ctx: &egui::Context,
        connection: impl FnOnce() -> Result<Connection, McpError> + Send + 'static,
        keeper: Keeper,
    ) {
        let filled = |text: &str| Some(text.trim().to_string()).filter(|text| !text.is_empty());
        let app = filled(&self.id).map(|id| Registered {
            id,
            secret: filled(&self.secret),
        });
        let page = Arc::new(OnceLock::new());
        let (mut tell, done) = oneshot::channel();
        self.waiting = Some(Waiting {
            page: page.clone(),
            done,
        });
        self.failed = None;
        let ctx = ctx.clone();
        handle.spawn(async move {
            let signing_in = async {
                let connection = tokio::task::spawn_blocking(connection).await;
                let url = match connection.map_err(|e| McpError::NotSignedIn(e.to_string()))?? {
                    Connection::Http { url, .. } => url,
                    Connection::Command { .. } => return Err(McpError::NoSignIn),
                };
                let open = |address: &str| {
                    let _ = page.set(address.to_string());
                    ctx.open_url(OpenUrl::new_tab(address));
                    ctx.request_repaint();
                };
                sign_in(&url, app, &keeper, open).await
            };
            let result = tokio::select! {
                result = signing_in => result,
                // You cancelled it, or closed the window it was in.
                () = tell.closed() => return,
            };
            let _ = tell.send(result);
            ctx.request_repaint();
        });
    }

    /// True, once: you signed in.
    pub(super) fn poll(&mut self) -> bool {
        let Some(waiting) = &mut self.waiting else {
            return false;
        };
        let result = match waiting.done.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(_) => Err(McpError::NotSignedIn("it stopped unexpectedly".into())),
        };
        self.waiting = None;
        self.failed = result.err();
        self.failed.is_none()
    }

    /// The page that's open in your browser for it.
    #[cfg(test)]
    pub(super) fn page(&self) -> Option<&str> {
        let page = self.waiting.as_ref()?.page.get()?;
        Some(page)
    }

    /// True: start it now.
    pub(super) fn show(&mut self, ui: &mut Ui) -> bool {
        let t = theme::of(ui);
        let quiet = |text: &str| RichText::new(text).size(13.0).color(t.text_2);
        if let Some(waiting) = &self.waiting {
            let mut cancel = false;
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                match waiting.page.get() {
                    None => {
                        ui.label("Asking where to sign in…");
                    }
                    Some(page) => {
                        // Whose page it is, so you know before you type there.
                        ui.label(format!(
                            "Finish signing in at {} in your browser.",
                            site(page)
                        ));
                        if ui.button("Open the page again").clicked() {
                            ui.ctx().open_url(OpenUrl::new_tab(page));
                        }
                    }
                }
                cancel = ui.button("Cancel sign-in").clicked();
            });
            if cancel {
                self.waiting = None;
            }
            return false;
        }
        let needs_app = self.failed == Some(McpError::NeedsApp);
        match &self.failed {
            None => {}
            Some(McpError::NeedsApp) => {
                let text = "This service only takes apps that are registered with it, and Anvil \
                            isn't. You can register it yourself, in the service's settings for \
                            developers, as an app for a computer (\"desktop\" or \"native\"). \
                            This is the address it comes back to:";
                ui.add(Label::new(quiet(text)).wrap());
                widgets::code_line(ui, COME_BACK);
                ui.horizontal_wrapped(|ui| {
                    for (value, name, secret) in [
                        (&mut self.id, "Client ID", false),
                        (&mut self.secret, "Client secret, if it has one", true),
                    ] {
                        let field = TextEdit::singleline(value).password(secret);
                        let field = ui.add(field.hint_text(name).desired_width(210.0));
                        let role = if secret {
                            egui::Role::PasswordInput
                        } else {
                            egui::Role::TextInput
                        };
                        widgets::name_widget(&field, role, name);
                    }
                });
            }
            Some(why) => {
                let text = format!("You aren't signed in: {why}.");
                let text = RichText::new(text).size(13.0).color(t.bad);
                ui.add(Label::new(text).selectable(true).wrap());
            }
        }
        let ready = !needs_app || !self.id.trim().is_empty();
        ui.add_enabled(ready, Button::new("Sign in with your browser"))
            .on_hover_text(
                "Opens the service's own page. Anvil doesn't see your password; it gets a token, \
                 which goes to the system's key store.",
            )
            .clicked()
    }
}

/// `accounts.example.com`, of a page's address.
fn site(page: &str) -> &str {
    let rest = page.split_once("://").map_or(page, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}
