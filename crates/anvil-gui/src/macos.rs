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

/// Anvil's icon in the menu bar, its menu, and the app menu's Quit. What you
/// choose there is read by the window in its next pass, even while it's
/// hidden.
#[cfg(target_os = "macos")]
pub mod menu_bar {
    use std::cell::OnceCell;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU8, Ordering};

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, Sel};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSStatusBar,
        NSStatusItem, NSVariableStatusItemLength,
    };
    use objc2_foundation::{NSObjectProtocol, NSString};

    /// What you chose last: 0 nothing, then [`Choice`]'s.
    static CHOSEN: AtomicU8 = AtomicU8::new(0);
    /// Wakes the window, to read it.
    static WAKE: OnceLock<egui::Context> = OnceLock::new();

    thread_local! {
        /// Menu items don't keep their target: this does, for as long as
        /// Anvil runs.
        static TARGET: OnceCell<Retained<Target>> = const { OnceCell::new() };
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Choice {
        Open = 1,
        Quit = 2,
        Activity = 3,
    }

    /// What you chose in a menu since the last time this was asked.
    pub fn chosen() -> Option<Choice> {
        match CHOSEN.swap(0, Ordering::SeqCst) {
            1 => Some(Choice::Open),
            2 => Some(Choice::Quit),
            3 => Some(Choice::Activity),
            _ => None,
        }
    }

    fn choose(choice: Choice) {
        CHOSEN.store(choice as u8, Ordering::SeqCst);
        if let Some(ctx) = WAKE.get() {
            ctx.request_repaint();
        }
    }

    define_class!(
        // SAFETY: NSObject has no rules for subclasses, and Target has no
        // Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AnvilMenuTarget"]
        struct Target;

        impl Target {
            #[unsafe(method(openAnvil:))]
            fn open_anvil(&self, _sender: Option<&AnyObject>) {
                choose(Choice::Open);
            }

            #[unsafe(method(quitAnvil:))]
            fn quit_anvil(&self, _sender: Option<&AnyObject>) {
                choose(Choice::Quit);
            }

            #[unsafe(method(showActivity:))]
            fn show_activity(&self, _sender: Option<&AnyObject>) {
                choose(Choice::Activity);
            }
        }

        unsafe impl NSObjectProtocol for Target {}
    );

    impl Target {
        fn new(main_thread: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(main_thread).set_ivars(());
            // SAFETY: NSObject's init, on a new object.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// The one target, made the first time.
    fn target(main_thread: MainThreadMarker) -> Retained<Target> {
        TARGET.with(|cell| cell.get_or_init(|| Target::new(main_thread)).clone())
    }

    /// Sets up what you choose, for `ctx`'s window. The app menu's Quit (⌘Q)
    /// ended the app at once, so nobody would ask about unsaved edits, and
    /// it would close what stays in the menu bar too: now the window reads
    /// it, and asks. Quitting from the Dock still doesn't.
    pub fn start(ctx: &egui::Context) {
        let _ = WAKE.set(ctx.clone());
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main_thread);
        let menu = app
            .mainMenu()
            .filter(|bar| bar.numberOfItems() > 0)
            .and_then(|bar| bar.itemAtIndex(0)?.submenu());
        let Some(menu) = menu else {
            return;
        };
        let target = target(main_thread);
        for index in 0..menu.numberOfItems() {
            if let Some(item) = menu.itemAtIndex(index)
                && item.action() == Some(sel!(terminate:))
            {
                // SAFETY: the target has `quitAnvil:`, and it's kept.
                unsafe {
                    item.setAction(Some(sel!(quitAnvil:)));
                    item.setTarget(Some(&target));
                }
            }
        }
    }

    /// The icon in the menu bar, while it's there.
    pub struct MenuBar {
        item: Retained<NSStatusItem>,
        /// The menu's first line: what Anvil does, or does next.
        status: Retained<NSMenuItem>,
        said: String,
    }

    impl MenuBar {
        /// Puts the icon in the menu bar. None off the main thread.
        pub fn new() -> Option<Self> {
            let main_thread = MainThreadMarker::new()?;
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            if let Some(button) = item.button(main_thread) {
                let name = NSString::from_str("hammer");
                let about = NSString::from_str("Anvil");
                let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &name,
                    Some(&about),
                );
                if let Some(image) = &image {
                    image.setTemplate(true);
                }
                button.setImage(image.as_deref());
                button.setToolTip(Some(&about));
            }
            let target = target(main_thread);
            let menu = NSMenu::new(main_thread);
            menu.setAutoenablesItems(false);
            let status = entry(main_thread, "Anvil", None, &target);
            status.setEnabled(false);
            menu.addItem(&status);
            menu.addItem(&NSMenuItem::separatorItem(main_thread));
            let open = Some(sel!(openAnvil:));
            menu.addItem(&entry(main_thread, "Open Anvil", open, &target));
            let activity = Some(sel!(showActivity:));
            menu.addItem(&entry(main_thread, "What Anvil Did…", activity, &target));
            let quit = Some(sel!(quitAnvil:));
            menu.addItem(&entry(main_thread, "Quit Anvil", quit, &target));
            item.setMenu(Some(&menu));
            Some(Self {
                item,
                status,
                said: String::new(),
            })
        }

        /// The menu's first line.
        pub fn say(&mut self, text: &str) {
            if self.said != text {
                self.status.setTitle(&NSString::from_str(text));
                self.said = text.to_string();
            }
        }
    }

    impl Drop for MenuBar {
        fn drop(&mut self) {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }

    fn entry(
        main_thread: MainThreadMarker,
        title: &str,
        action: Option<Sel>,
        target: &Target,
    ) -> Retained<NSMenuItem> {
        let none = NSString::new();
        // SAFETY: the target has each action, and it's kept.
        unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(main_thread),
                &NSString::from_str(title),
                action,
                &none,
            );
            if action.is_some() {
                item.setTarget(Some(target));
            }
            item
        }
    }

    /// In the Dock and the app switcher, and in front, while the window is
    /// shown; out of both while it's hidden, as other menu bar apps are.
    pub fn show_in_dock(shown: bool) {
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main_thread);
        if shown {
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            if objc2::available!(macos = 14.0) {
                app.activate();
            } else {
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
            }
        } else {
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            app.deactivate();
        }
    }

    /// Whether Anvil is the app in front: you clicked its notification, say.
    pub fn in_front() -> bool {
        MainThreadMarker::new()
            .is_some_and(|main_thread| NSApplication::sharedApplication(main_thread).isActive())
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

    /// Shows `text` now, under `title`. One with the same `id` is replaced.
    pub fn tell(id: &str, title: &str, text: &str) {
        let Some(center) = center() else {
            return;
        };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(text));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let content: &UNNotificationContent = &content;
        let id = NSString::from_str(&format!("anvil-{id}"));
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&id, content, None);
        center.addNotificationRequest_withCompletionHandler(&request, None);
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
