//! Your email and calendars, for the assistant: the account it reads, with
//! its app password in the key store, and whether macOS lets Anvil see your
//! calendars. Their part of Settings.

use anvil_agent::calendar::{self, Access};
use anvil_agent::{MAIL_PASSWORD, Mail, keys, password_page, server_for};
use eframe::egui::{self, Margin, RichText, TextEdit, Ui};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::App;
use super::dialogs::{divider, setting};
use crate::theme;
use crate::widgets;

/// Where macOS lets you allow Anvil to see your calendars.
const PRIVACY: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// you@gmail.com. Empty: no account, and drafts open in your mail app.
    pub address: String,
    /// Where it's read. Empty: Anvil's guess from the address.
    pub server: String,
    /// An app password is in the key store. Kept here so Settings needn't
    /// read the key store, which may ask you first.
    pub password_saved: bool,
}

impl Preferences {
    /// The account, as the assistant uses it.
    pub fn mail(&self) -> Mail {
        Mail::new(&self.address, &self.server)
    }
}

/// What Settings shows while you set up your email.
#[derive(Default)]
pub struct Setup {
    /// The app password, as you type it. Saving moves it to the key store.
    password: String,
    /// What the last check said.
    checked: Option<Result<String, String>>,
    /// The check that's running.
    checking: Option<oneshot::Receiver<Result<String, String>>>,
}

impl App {
    /// The email account and the calendars, in Settings.
    pub(super) fn email_settings(&mut self, ui: &mut Ui) {
        self.poll_email_check();
        let t = theme::of(ui);
        widgets::section(ui, "Email and calendar");
        ui.add_space(6.0);
        let email = &mut self.prefs.email;
        let before = email.address.clone();
        let help = "The account the assistant reads";
        setting(ui, "Your email", help, |ui| {
            let hint = RichText::new("you@gmail.com").color(t.text_3);
            let field = ui.add(
                TextEdit::singleline(&mut email.address)
                    .hint_text(hint)
                    .margin(Margin::symmetric(9, 6))
                    .desired_width(250.0),
            );
            widgets::name_widget(&field, egui::Role::TextInput, "Your email");
        });
        if email.address != before {
            self.email_setup.checked = None;
        }
        let address = email.address.trim().to_string();
        if !address.is_empty() {
            let guess = server_for(&address);
            if guess.is_none() || !email.server.is_empty() {
                divider(ui);
                let help = "Its IMAP server: your email's help pages say which";
                setting(ui, "Email server", help, |ui| {
                    let hint = RichText::new(guess.unwrap_or("imap.example.com")).color(t.text_3);
                    let field = ui.add(
                        TextEdit::singleline(&mut email.server)
                            .hint_text(hint)
                            .margin(Margin::symmetric(9, 6))
                            .desired_width(250.0),
                    );
                    widgets::name_widget(&field, egui::Role::TextInput, "Email server");
                });
            }
            divider(ui);
            self.app_password(ui);
        }
        divider(ui);
        calendars(ui);
    }

    /// The app password: a field and Save, or Saved, Check and Remove.
    fn app_password(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let mail = self.prefs.email.mail();
        let page = password_page(mail.server());
        let help = if mail.is_gmail() {
            "Google needs 2-Step Verification on first"
        } else {
            "From your account's security settings"
        };
        let (mut save, mut check, mut remove) = (false, false, false);
        let setup = &mut self.email_setup;
        if self.prefs.email.password_saved {
            setting(ui, "App password", help, |ui| {
                remove = widgets::ghost_button(ui, "Remove").clicked();
                let checking = setup.checking.is_some();
                let label = if checking { "Checking…" } else { "Check" };
                check = ui
                    .add_enabled(!checking, egui::Button::new(label))
                    .on_hover_text("Signs in, and counts what's in your inbox")
                    .clicked();
                ui.label(RichText::new("Saved").color(t.good));
            });
        } else {
            setting(ui, "App password", help, |ui| {
                save = widgets::primary_button(ui, "Save").clicked();
                let field = ui.add(
                    TextEdit::singleline(&mut setup.password)
                        .password(true)
                        .margin(Margin::symmetric(9, 6))
                        .desired_width(180.0),
                );
                widgets::name_widget(&field, egui::Role::TextInput, "App password");
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                save |= entered;
            });
            ui.horizontal(|ui| {
                if let Some(page) = page {
                    ui.hyperlink_to(RichText::new("Make an app password").size(12.5), page);
                    ui.label(RichText::new("·").size(12.5).color(t.text_3));
                }
                let kept = "It stays in your Keychain, never in a file.";
                ui.label(RichText::new(kept).size(12.5).color(t.text_3));
            });
        }
        match &setup.checked {
            Some(Ok(words)) => {
                ui.label(RichText::new(words).size(12.5).color(t.good));
            }
            Some(Err(words)) => {
                ui.add(egui::Label::new(RichText::new(words).size(12.5).color(t.bad)).wrap());
            }
            None => {}
        }

        if save && !setup.password.trim().is_empty() {
            match keys::save_own(MAIL_PASSWORD, setup.password.trim()) {
                Ok(()) => {
                    setup.password.clear();
                    self.prefs.email.password_saved = true;
                    check = true;
                }
                Err(error) => {
                    self.error = Some(format!("Anvil couldn't keep the app password: {error}"));
                }
            }
        }
        if remove {
            keys::forget_own(MAIL_PASSWORD);
            self.prefs.email.password_saved = false;
            self.email_setup.checked = None;
        }
        if check {
            self.check_email(ui.ctx());
        }
    }

    /// Signs in to your email, away from the window's thread.
    fn check_email(&mut self, ctx: &egui::Context) {
        let mail = self.prefs.email.mail();
        let (done, checking) = oneshot::channel();
        self.email_setup.checked = None;
        self.email_setup.checking = Some(checking);
        let ctx = ctx.clone();
        self.handle.spawn(async move {
            let _ = done.send(mail.check().await);
            ctx.request_repaint();
        });
    }

    /// Takes the check's answer, once it's there.
    fn poll_email_check(&mut self) {
        let setup = &mut self.email_setup;
        let Some(checking) = &mut setup.checking else {
            return;
        };
        let answer = match checking.try_recv() {
            Ok(answer) => answer,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => Err("The check stopped unexpectedly.".into()),
        };
        setup.checking = None;
        setup.checked = Some(answer);
    }
}

/// Whether Anvil may see your calendars, and where to change that.
fn calendars(ui: &mut Ui) {
    let (help, refused) = match calendar::access() {
        Access::Allowed => ("Anvil sees the calendars in the Calendar app.", false),
        Access::NotAsked => ("macOS asks you the first time the assistant looks.", false),
        Access::Refused => (
            "Not allowed: switch Anvil on in Privacy & Security, under Calendars.",
            true,
        ),
        Access::Unavailable => ("On a Mac, when Anvil runs as the app.", false),
    };
    setting(ui, "Calendars", help, |ui| {
        if refused && ui.button("Open Privacy & Security").clicked() {
            let opened = open::that_detached(PRIVACY);
            if let Err(error) = opened {
                tracing::warn!(%error, "System Settings didn't open");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ui_tests::{demo, frames, picture, wait_for};
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn settings_keeps_your_email_and_its_app_password_in_the_key_store() {
        keys::keep_in_memory();
        keys::forget_own(MAIL_PASSWORD);
        let project = tempfile::tempdir().unwrap();
        let mut h = demo(project.path());
        h.state_mut().set_developer(false);
        h.state_mut().settings_open = true;
        frames(&mut h, 3);
        let field = |h: &mut egui_kittest::Harness<'_, App>, name: &str| {
            h.get_by_role_and_label(Role::TextInput, name).click();
            frames(h, 1);
        };
        h.get_by_role_and_label(Role::TextInput, "Your email")
            .scroll_to_me();
        field(&mut h, "Your email");
        h.get_by_role_and_label(Role::TextInput, "Your email")
            .type_text("you@gmail.com");
        frames(&mut h, 3);
        // Gmail: Anvil knows its server, and where app passwords are made.
        assert!(
            h.query_by_role_and_label(Role::TextInput, "Email server")
                .is_none()
        );
        h.get_by_label("Make an app password");
        h.get_by_label_contains("2-Step Verification");
        picture(&mut h, "email-settings");

        // One Anvil doesn't know: it asks for the server. This one is on this
        // computer, where no email server is.
        h.state_mut().prefs.email.address = "me@work.example".into();
        frames(&mut h, 3);
        assert!(h.query_by_label("Make an app password").is_none());
        field(&mut h, "Email server");
        h.get_by_role_and_label(Role::TextInput, "Email server")
            .type_text("127.0.0.1");
        field(&mut h, "App password");
        h.get_by_role_and_label(Role::TextInput, "App password")
            .type_text("abcd efgh");
        frames(&mut h, 2);
        h.get_by_label("Save").click();
        frames(&mut h, 3);
        assert!(h.state().prefs.email.password_saved);
        assert_eq!(keys::get_own(MAIL_PASSWORD).as_deref(), Some("abcd efgh"));
        // Saving checks it at once, and says why Anvil couldn't get in.
        wait_for(&mut h, "the check", |h| {
            h.state().email_setup.checking.is_none()
        });
        frames(&mut h, 2);
        let checked = h.state().email_setup.checked.clone().unwrap();
        assert!(checked.unwrap_err().contains("127.0.0.1"));
        h.get_by_label("Saved");
        h.get_by_label("Remove").click();
        frames(&mut h, 3);
        assert!(!h.state().prefs.email.password_saved);
        assert_eq!(keys::get_own(MAIL_PASSWORD), None);
        // In a test, Anvil isn't running as the app: macOS can't ask.
        h.get_by_label_contains("when Anvil runs as the app");
    }
}
