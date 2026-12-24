//! The models, as the window sees them: which one is open, loading or closing
//! one from the status bar, and which one a task gets.
//!
//! The work is `anvil_setup`'s ([`Host`] and `route`); this file watches it
//! for the status bar, and turns the window's settings into a [`Pick`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anvil_config::{Config, RouteConfig};
use anvil_llm::CancellationToken;
use anvil_setup::models::{Host, Loading, Machine, OpenModel};
use anvil_setup::route::{Pick, Request, prepare};
use anvil_setup::thinking::{self, Offer};
use eframe::egui;
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc};

/// What the status bar shows about the models.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Not looked yet (the first second or two).
    Looking,
    NoneOpen,
    Open(Vec<OpenModel>),
    Loading(Loading),
    Closing,
}

/// The dot in front of the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Off,
    Busy,
    Ready,
}

impl State {
    /// The state in a few words, and its dot.
    pub fn words(&self) -> (Light, String) {
        match self {
            Self::Looking => (Light::Off, "Looking for models…".into()),
            Self::NoneOpen => (Light::Off, "No model open".into()),
            Self::Closing => (Light::Busy, "Closing the model…".into()),
            Self::Loading(load) => {
                let (so_far, limit) = (load.since.elapsed().as_secs(), load.limit.as_secs());
                let profile = &load.profile;
                (
                    Light::Busy,
                    format!("{profile} loading, {so_far} s of at most {limit} s"),
                )
            }
            Self::Open(models) => {
                let names: Vec<&str> = models
                    .iter()
                    .map(|model| model.profile.as_deref().unwrap_or(&model.name))
                    .collect();
                let names = names.join(" + ");
                if models.iter().all(|model| model.ready) {
                    (Light::Ready, format!("{names} ready"))
                } else {
                    (Light::Busy, format!("{names} loading"))
                }
            }
        }
    }
}

/// How hard each model can think, by profile. Only looked up for the models
/// the window asks about: for a model file that means reading a few MB.
#[derive(Debug, Clone, Default)]
pub struct Offers {
    /// `None`: asked for, but not known yet.
    known: Arc<Mutex<BTreeMap<String, Option<Offer>>>>,
    asked: Arc<Notify>,
}

impl Offers {
    /// What `profile`'s model offers. `None` if that isn't known (yet): the
    /// window is drawn again when it is.
    pub fn of(&self, profile: &str) -> Option<Offer> {
        let mut known = lock(&self.known);
        if let Some(offer) = known.get(profile) {
            return offer.clone();
        }
        known.insert(profile.to_string(), None);
        self.asked.notify_one();
        None
    }

    pub fn set(&self, profile: &str, offer: Offer) {
        lock(&self.known).insert(profile.to_string(), Some(offer));
    }

    /// Looks up what was asked for. True if something new is known.
    async fn look_up(&self, config: &Config) -> bool {
        let missing: Vec<String> = lock(&self.known)
            .iter()
            .filter(|(_, offer)| offer.is_none())
            .map(|(name, _)| name.clone())
            .collect();
        let mut found = false;
        for name in missing {
            if let Some(profile) = config.profiles.get(&name)
                && let Some(offer) = thinking::offer(profile).await
            {
                self.set(&name, offer);
                found = true;
            }
        }
        found
    }
}

/// Watches the models, and loads or closes one when you click.
pub struct Models {
    host: Host,
    seen: Arc<Mutex<Seen>>,
    watcher: tokio::task::JoinHandle<()>,
    /// Stops the load you started from the status bar.
    cancel: CancellationToken,
    runtime: Handle,
    ctx: egui::Context,
}

#[derive(Debug, Default)]
struct Seen {
    open: Option<Vec<OpenModel>>,
    /// A load or close you clicked is going on.
    busy: bool,
    closing: bool,
    error: Option<String>,
}

impl Models {
    /// Starts watching, every 2 seconds. What the models offer goes in `offers`.
    pub fn watch(config: Config, offers: Offers, runtime: &Handle, ctx: &egui::Context) -> Self {
        let host = Host::new(config);
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (watched, shown, waker) = (host.clone(), Arc::clone(&seen), ctx.clone());
        let watcher = runtime.spawn(async move {
            loop {
                let open = Some(watched.open().await);
                let changed = {
                    let mut seen = lock(&shown);
                    let changed = seen.open != open;
                    seen.open = open;
                    changed
                };
                if changed {
                    waker.request_repaint();
                }
                if offers.look_up(watched.config()).await {
                    waker.request_repaint();
                }
                // Sooner if the window asks about another model.
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                    () = offers.asked.notified() => {}
                }
            }
        });
        Self {
            host,
            seen,
            watcher,
            cancel: CancellationToken::new(),
            runtime: runtime.clone(),
            ctx: ctx.clone(),
        }
    }

    /// The same computer, for a run to prepare its model on: the status bar
    /// then shows that load too.
    pub fn host(&self) -> Host {
        self.host.clone()
    }

    pub fn state(&self) -> State {
        if let Some(load) = self.host.loading() {
            return State::Loading(load);
        }
        let seen = lock(&self.seen);
        match &seen.open {
            _ if seen.closing => State::Closing,
            None => State::Looking,
            Some(open) if open.is_empty() => State::NoneOpen,
            Some(open) => State::Open(open.clone()),
        }
    }

    /// Why the latest load or close you clicked didn't work.
    pub fn error(&self) -> Option<String> {
        lock(&self.seen).error.clone()
    }

    /// A load or close you clicked is going on.
    pub fn busy(&self) -> bool {
        lock(&self.seen).busy
    }

    /// Loads `profile`'s model. Close the open one first: whoever else uses it
    /// would lose it, so that's a click of its own.
    pub fn load(&mut self, profile: &str) {
        if !self.begin(false) {
            return;
        }
        self.cancel = CancellationToken::new();
        let (host, cancel) = (self.host.clone(), self.cancel.clone());
        let profile = profile.to_string();
        self.finish_with(async move {
            let roles = RouteConfig {
                everyday: profile.clone(),
                coding: profile.clone(),
            };
            let request = Request {
                task: "",
                pick: Pick::Profile(profile),
                read_only: false,
                close: false,
                images: false,
            };
            // Nobody listens: the status bar watches the host instead.
            let (events, _) = mpsc::unbounded_channel();
            prepare(&host, host.config(), &roles, &request, &events, &cancel)
                .await
                .map(drop)
                .map_err(|error| error.to_string())
        });
    }

    /// Stops the load you started here. (A task's own load stops with it.)
    pub fn stop_load(&self) {
        self.cancel.cancel();
    }

    /// Closes the llama-server this window started, if it did. The next task
    /// opens its model again.
    pub fn stop_ours(&self) {
        self.host.stop_started();
    }

    /// Keeps what the llama-server this window started has read, for when
    /// it's opened again.
    pub async fn keep_prompt(&self) {
        self.host.keep_prompt().await;
    }

    /// Deletes what's kept of the models' prompts: a deleted chat's words are
    /// in there.
    pub fn forget_prompts(&self) {
        self.host.forget_prompts();
    }

    /// Closes every open model.
    pub fn close(&mut self) {
        let State::Open(open) = self.state() else {
            return;
        };
        if !self.begin(true) {
            return;
        }
        let host = self.host.clone();
        self.finish_with(async move {
            for model in &open {
                host.close(model)
                    .await
                    .map_err(|error| format!("could not close {}: {error}", model.name))?;
            }
            Ok(())
        });
    }

    /// False if something else is going on already.
    fn begin(&self, closing: bool) -> bool {
        let mut seen = lock(&self.seen);
        if seen.busy {
            return false;
        }
        seen.busy = true;
        seen.closing = closing;
        seen.error = None;
        true
    }

    /// Runs `work` in the background, then looks again at once.
    fn finish_with(&self, work: impl Future<Output = Result<(), String>> + Send + 'static) {
        let (host, seen, ctx) = (self.host.clone(), Arc::clone(&self.seen), self.ctx.clone());
        self.runtime.spawn(async move {
            let result = work.await;
            let open = host.open().await;
            *lock(&seen) = Seen {
                open: Some(open),
                error: result.err(),
                ..Seen::default()
            };
            ctx.request_repaint();
        });
    }
}

impl Drop for Models {
    /// Closing the window stops a llama-server it started: an idle server
    /// holds most of the GPU's memory.
    fn drop(&mut self) {
        self.watcher.abort();
        self.host.stop_started();
    }
}

/// The two models Auto picks from: anvil.toml's `[route]`, with your settings
/// on top. `None` without that section: then nothing is picked for you.
pub fn roles(config: &Config, everyday: Option<&str>, coding: Option<&str>) -> Option<RouteConfig> {
    let route = config.route.as_ref()?;
    // A profile that's gone from anvil.toml counts as not set.
    let known = |name: Option<&str>, default: &str| {
        let name = name.filter(|name| config.profiles.contains_key(*name));
        name.unwrap_or(default).to_string()
    };
    Some(RouteConfig {
        everyday: known(everyday, &route.everyday),
        coding: known(coding, &route.coding),
    })
}

/// Who picks the model: the profile you chose in the picker, or Auto.
pub fn pick(config: &Config, profile: Option<&str>) -> Pick {
    match profile.filter(|name| config.profiles.contains_key(*name)) {
        Some(name) => Pick::Profile(name.to_string()),
        None => Pick::Auto,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use anvil_setup::models::Place;

    use super::*;

    fn config() -> Config {
        Config::from_toml(include_str!("../../../anvil.toml"), Path::new(".")).unwrap()
    }

    #[test]
    fn the_state_is_said_in_a_few_words() {
        let model = |profile: Option<&str>, ready| OpenModel {
            profile: profile.map(str::to_string),
            name: "gemma:2b (Ollama)".into(),
            place: Place::LlamaServer { external: None },
            ready,
            ours: false,
        };
        let open = |models: Vec<OpenModel>| State::Open(models).words();
        assert_eq!(
            open(vec![model(Some("qwen4"), true)]),
            (Light::Ready, "qwen4 ready".into())
        );
        assert_eq!(
            open(vec![model(None, true)]),
            (Light::Ready, "gemma:2b (Ollama) ready".into())
        );
        assert_eq!(open(vec![model(Some("qwen4"), false)]).0, Light::Busy);
        let loading = State::Loading(Loading {
            profile: "qwen4".into(),
            since: Instant::now(),
            limit: Duration::from_secs(60),
        });
        assert_eq!(
            loading.words(),
            (Light::Busy, "qwen4 loading, 0 s of at most 60 s".into())
        );
    }

    #[test]
    fn your_settings_come_before_anvil_toml() {
        let mut config = config();
        let both = |config: &Config, everyday, coding| {
            roles(config, everyday, coding).map(|roles| (roles.everyday, roles.coding))
        };
        let names = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(both(&config, None, None), names("gpt-oss-20b", "qwen4"));
        assert_eq!(
            both(&config, Some("gpt-oss-ollama"), Some("gone")),
            names("gpt-oss-ollama", "qwen4")
        );
        assert_eq!(pick(&config, None), Pick::Auto);
        assert_eq!(pick(&config, Some("gone")), Pick::Auto);
        assert_eq!(
            pick(&config, Some("qwen4")),
            Pick::Profile("qwen4".to_string())
        );
        config.route = None;
        assert_eq!(both(&config, Some("qwen4"), None), None);
    }
}
