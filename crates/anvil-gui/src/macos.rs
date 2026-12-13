//! What only a Mac needs.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anvil_config::Config;

/// Settings for the models in Ollama.
const OLLAMA: &str = include_str!("../../../scripts/packaging/anvil-macos.toml");

/// The settings file of an Anvil.app that's opened from Finder, where no folder
/// says which one to use. It's outside the app: a change inside would break the
/// app's signature.
#[cfg(target_os = "macos")]
pub fn settings() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if !exe.ends_with("Contents/MacOS/Anvil") {
        return None;
    }
    let dir = std::env::home_dir()?.join("Library/Application Support/Anvil");
    settings_in(&dir, anvil_setup::first_run::has_model)
}

/// The settings file in `dir`. Without one, it's written if Ollama has a model
/// it names. Otherwise there's nothing to run yet, and model setup can help with
/// that better than a file can.
fn settings_in(dir: &Path, has_model: impl Fn(&Config) -> bool) -> Option<PathBuf> {
    let path = dir.join("anvil.toml");
    if path.exists() {
        return Some(path);
    }
    let usable = Config::from_toml(OLLAMA, &path).is_ok_and(|config| has_model(&config));
    if !usable {
        return None;
    }
    if let Err(error) = install(dir, &path) {
        tracing::warn!(%error, "could not write {}", path.display());
        return None;
    }
    Some(path)
}

/// The menu's Quit (⌘Q) ends the app at once, so nobody would ask about unsaved
/// edits. Now it closes the window, as its red button does, and that asks.
/// Quitting from the Dock still doesn't.
#[cfg(target_os = "macos")]
pub fn quit_like_the_close_button() {
    use objc2::{MainThreadMarker, sel};

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(main_thread);
    let menu = app
        .mainMenu()
        .filter(|bar| bar.numberOfItems() > 0)
        .and_then(|bar| bar.itemAtIndex(0)?.submenu());
    let Some(menu) = menu else {
        return;
    };
    for index in 0..menu.numberOfItems() {
        if let Some(item) = menu.itemAtIndex(index)
            && item.action() == Some(sel!(terminate:))
        {
            // SAFETY: every window has `performClose:`, and it takes what a
            // menu item sends.
            unsafe { item.setAction(Some(sel!(performClose:))) };
        }
    }
}

/// Reminders as notifications, which macOS shows when they're due, even with
/// Anvil closed. Only an Anvil.app can have them: without a bundle, the
/// notification center would stop the program, so anything else has none.
#[cfg(target_os = "macos")]
pub mod notify {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationContent,
        UNNotificationRequest, UNNotificationSound, UNNotificationTrigger,
        UNTimeIntervalNotificationTrigger, UNUserNotificationCenter,
    };

    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        NSBundle::mainBundle().bundleIdentifier()?;
        Some(UNUserNotificationCenter::currentNotificationCenter())
    }

    fn name(id: u64) -> Retained<NSString> {
        NSString::from_str(&format!("anvil-reminder-{id}"))
    }

    /// Asks to show notifications. macOS asks the user, the first time only.
    pub fn allow() {
        let Some(center) = center() else {
            return;
        };
        let answered = RcBlock::new(|allowed: Bool, _: *mut NSError| {
            tracing::info!(allowed = allowed.as_bool(), "notifications");
        });
        let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        center.requestAuthorizationWithOptions_completionHandler(options, &answered);
    }

    /// Shows reminder `id`, which says `text`, in `seconds`. One with the
    /// same id, still to come, is replaced.
    pub fn remind(id: u64, text: &str, seconds: f64) {
        let Some(center) = center() else {
            return;
        };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str("Reminder"));
        content.setBody(&NSString::from_str(text));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let content: &UNNotificationContent = &content;
        let trigger = UNTimeIntervalNotificationTrigger::triggerWithTimeInterval_repeats(
            seconds.max(1.0),
            false,
        );
        let trigger: &UNNotificationTrigger = &trigger;
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &name(id),
            content,
            Some(trigger),
        );
        let added = RcBlock::new(|error: *mut NSError| {
            if !error.is_null() {
                tracing::warn!("macOS didn't take a reminder: are notifications off for Anvil?");
            }
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&added));
    }

    /// Takes back reminder `id`: still to come, or shown already.
    pub fn forget(id: u64) {
        let Some(center) = center() else {
            return;
        };
        let ids = NSArray::from_retained_slice(&[name(id)]);
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
    }
}

fn install(dir: &Path, path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(OLLAMA.as_bytes())?;
    match file.persist_noclobber(path) {
        // Another Anvil, opened at the same moment, was first.
        Err(error) if error.error.kind() != io::ErrorKind::AlreadyExists => Err(error.error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollamas_settings_are_written_once_and_then_yours() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("Application Support/Anvil");
        let path = settings_in(&dir, |_| true).unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.tools.shell, ["/bin/zsh", "-lc"]);
        assert_eq!(config.sandbox.dir, dir.join("sandboxes"));
        assert!(config.tools.keep_alive.is_empty());
        std::fs::write(&path, "# user changes").unwrap();
        // Yours stays, also when its models are gone.
        for has_model in [true, false] {
            assert_eq!(settings_in(&dir, |_| has_model), Some(path.clone()));
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), "# user changes");
    }

    #[test]
    fn without_ollamas_models_setup_comes_first() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("Anvil");
        assert_eq!(settings_in(&dir, |_| false), None);
        assert!(!dir.exists());
    }
}
