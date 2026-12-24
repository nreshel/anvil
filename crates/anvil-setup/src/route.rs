//! Per-task routing: which model works on a task, and making sure it's the one
//! that's open before the agent starts.
//!
//! ```text
//!   you chose a model ───────────────────────────────► that one
//!   read-only task ──────────────────────────────────► everyday (or what's open)
//!   the coding model is open ────────────────────────► coding
//!   the everyday model is open ─► it sorts the task ─► coding or everyday
//!   nothing is open ─────────────────────────────────► coding: one load, not two
//!
//!   then, if it isn't open: is it still on this computer? ─► enough RAM?
//!                           ─► ask ─► close the others ─► load
//! ```
//!
//! If Anvil chose a model that was deleted, the other one does the task.
//!
//! A switch reads 14 to 36 GB from the drive, so everything here avoids one
//! that isn't needed, and never tries a failed load again.

use std::time::{Duration, Instant};

use anvil_agent::{AgentEvent, Events, ModelNews, Sorted, TaskKind};
use anvil_config::{BackendKind, Config, RouteConfig};
use anvil_llm::CancellationToken;
use tokio::sync::oneshot;

use crate::models::{Machine, OpenModel, available_ram};

/// Sorting a task takes about a second. Much longer means the model is busy
/// with something else; then the task stays on it.
const SORT_LIMIT: Duration = Duration::from_secs(30);

/// Who decides which model works on a task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Pick {
    /// Anvil does.
    #[default]
    Auto,
    Everyday,
    Coding,
    /// You named a profile.
    Profile(String),
}

/// A task that needs its model.
pub struct Request<'a> {
    pub task: &'a str,
    pub pick: Pick,
    /// The task can't change anything: the everyday model will do.
    pub read_only: bool,
    /// Close other models without asking.
    pub close: bool,
    /// It comes with pictures: a model that sees them is chosen if there is one.
    pub images: bool,
}

/// Why a task has no model to run on.
#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    #[error("there is no profile named '{0}' in anvil.toml")]
    NoProfile(String),
    #[error("{profile} isn't on this computer: {what}. Choose another model, or download it again")]
    Missing { profile: String, what: String },
    #[error("{open} stays open, as you said, and {profile} doesn't fit next to it")]
    Kept { open: String, profile: String },
    #[error(
        "{profile} needs {needs} GiB of free RAM to load, and there would be {}: \
         close some programs and try again", available_ram(*.free)
    )]
    Ram {
        profile: String,
        needs: f64,
        free: f64,
    },
    #[error("could not close {name}: {reason}")]
    Close { name: String, reason: String },
    #[error("could not load {profile}: {reason}")]
    Load { profile: String, reason: String },
    #[error(
        "{profile} wasn't ready after {secs} s, so its load was stopped: the drive is probably \
         stalling. Give it a few minutes before you try again"
    )]
    Slow { profile: String, secs: u64 },
}

/// Picks the model for a task and opens it, and returns its profile's name.
/// `None`: cancelled. Everything it does is also sent to `events`.
pub async fn prepare(
    machine: &impl Machine,
    config: &Config,
    roles: &RouteConfig,
    request: &Request<'_>,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<String>, RouteError> {
    let open = machine.open().await;
    let (mut profile, mut why) = match &request.pick {
        Pick::Auto => choose(machine, roles, &open, request, cancel).await,
        Pick::Everyday => (roles.everyday.clone(), "you chose everyday".to_string()),
        Pick::Coding => (roles.coding.clone(), "you chose coding".to_string()),
        Pick::Profile(name) => (name.clone(), "you chose it".to_string()),
    };
    // Pictures go to the model that sees them, unless you chose one yourself.
    if request.images
        && !matches!(request.pick, Pick::Profile(_))
        && sees(config, &profile) == Some(false)
    {
        let other = if profile == roles.coding {
            &roles.everyday
        } else {
            &roles.coding
        };
        if sees(config, other) == Some(true) {
            why = format!("{profile} can't see pictures");
            profile.clone_from(other);
        }
    }
    // Checked before anything is closed for it. What's open is there.
    if !is_open(&open, &profile)
        && let Some(what) = machine.missing(&profile).await
    {
        let other = if profile == roles.coding {
            &roles.everyday
        } else {
            &roles.coding
        };
        let instead = request.pick == Pick::Auto
            && *other != profile
            && (is_open(&open, other) || machine.missing(other).await.is_none());
        if !instead {
            return Err(RouteError::Missing { profile, what });
        }
        why = format!("{profile} isn't on this computer: {what}");
        profile.clone_from(other);
    }
    if cancel.is_cancelled() {
        return Ok(None);
    }
    news(
        events,
        ModelNews::Chosen {
            profile: profile.clone(),
            why,
        },
    );
    match switch(
        machine,
        config,
        &profile,
        &open,
        request.close,
        events,
        cancel,
    )
    .await
    {
        Ok(true) => Ok(Some(profile)),
        Ok(false) => Ok(None),
        // Nothing was closed yet, and the choice was Anvil's: the model that's
        // open can do the task too.
        Err(error @ (RouteError::Kept { .. } | RouteError::Ram { .. }))
            if request.pick == Pick::Auto =>
        {
            let ready = open.iter().filter(|model| model.ready);
            let Some(stay) = ready.filter_map(|model| model.profile.clone()).next() else {
                return Err(error);
            };
            news(
                events,
                ModelNews::Chosen {
                    profile: stay.clone(),
                    why: format!("staying on it: {error}"),
                },
            );
            Ok(Some(stay))
        }
        Err(error) => Err(error),
    }
}

/// Whether the model of a profile can see pictures. True with its projector
/// file; false when Anvil starts it without one; None when Anvil can't tell,
/// such as when Ollama or a server of your own runs it.
pub fn sees(config: &Config, profile: &str) -> Option<bool> {
    let profile = config.profiles.get(profile)?;
    if profile
        .mmproj_file
        .as_ref()
        .is_some_and(|file| file.is_file())
    {
        return Some(true);
    }
    let yours = config
        .server
        .extra_args
        .split_whitespace()
        .any(|arg| arg.starts_with("--mmproj") || arg.starts_with("-mm"));
    let ours = profile.backend == BackendKind::LlamaServer && profile.model_path.is_some();
    (ours && !yours).then_some(false)
}

fn is_open(open: &[OpenModel], name: &str) -> bool {
    open.iter()
        .any(|model| model.profile.as_deref() == Some(name))
}

/// Anvil's choice, and why.
async fn choose(
    machine: &impl Machine,
    roles: &RouteConfig,
    open: &[OpenModel],
    request: &Request<'_>,
    cancel: &CancellationToken,
) -> (String, String) {
    let is_open = |name: &str| is_open(open, name);
    let everyday = |why: String| (roles.everyday.clone(), why);
    let coding = |why: String| (roles.coding.clone(), why);
    if request.read_only {
        return if is_open(&roles.coding) && !is_open(&roles.everyday) {
            coding("a read-only task, and it's open already".into())
        } else {
            everyday("a read-only task".into())
        };
    }
    if is_open(&roles.coding) {
        return coding("it's open already".into());
    }
    if !is_open(&roles.everyday) {
        return coding("the task may change files, and neither model is open yet".into());
    }
    let sorting = machine.sort(&roles.everyday, request.task, cancel);
    match tokio::time::timeout(SORT_LIMIT, sorting).await {
        Ok(Ok(Sorted { kind, reason })) => match kind {
            TaskKind::Coding => coding(format!("a coding task: {reason}")),
            TaskKind::Everyday => everyday(format!("an everyday task: {reason}")),
        },
        // Not worth a switch: the everyday model can code too, only less well.
        Ok(Err(error)) => everyday(format!("the task couldn't be sorted: {error}")),
        Err(_) => everyday("sorting the task took too long".into()),
    }
}

/// Makes `name` the model that's open. False: cancelled.
async fn switch(
    machine: &impl Machine,
    config: &Config,
    name: &str,
    open: &[OpenModel],
    close: bool,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<bool, RouteError> {
    let Ok((_, profile)) = config.profile(Some(name)) else {
        return Err(RouteError::NoProfile(name.to_string()));
    };
    let limit = profile.load_timeout();
    let slow = || RouteError::Slow {
        profile: name.to_string(),
        secs: limit.as_secs(),
    };
    if let Some(model) = open.iter().find(|m| m.profile.as_deref() == Some(name)) {
        if model.ready {
            return Ok(true);
        }
        // Something else is loading it already: wait for that.
        return tokio::select! {
            biased;
            () = cancel.cancelled() => Ok(false),
            ready = tokio::time::timeout(limit, until_ready(machine, name)) => match ready {
                Ok(()) => Ok(true),
                Err(_) => Err(slow()),
            },
        };
    }

    // 1. Enough RAM? Asked before anything is closed, so a "no" costs nothing.
    if let Some(needs) = profile.min_free_ram_gb
        && let Some(free) = machine.free_ram_gb(open).await
        && free < needs
    {
        return Err(RouteError::Ram {
            profile: name.to_string(),
            needs,
            free,
        });
    }

    // 2. Close what's open, after asking: something else may be using it.
    let others: Vec<String> = open
        .iter()
        .filter(|model| !model.ours)
        .map(|model| model.name.clone())
        .collect();
    if !others.is_empty() && !close {
        let (answer, answered) = oneshot::channel();
        let _ = events.send(AgentEvent::CloseModels {
            open: others.clone(),
            to_load: name.to_string(),
            answer,
        });
        let yes = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(false),
            // Nobody to answer counts as no.
            answer = answered => answer.unwrap_or(false),
        };
        if !yes {
            return Err(RouteError::Kept {
                open: others.join(", "),
                profile: name.to_string(),
            });
        }
    }
    for model in open {
        news(
            events,
            ModelNews::Closing {
                name: model.name.clone(),
            },
        );
        machine
            .close(model)
            .await
            .map_err(|reason| RouteError::Close {
                name: model.name.clone(),
                reason,
            })?;
    }
    if cancel.is_cancelled() {
        return Ok(false);
    }

    // The preflight included estimated reclaimable memory. Check what was
    // actually freed before loading. The previous model is already gone.
    if !open.is_empty()
        && let Some(needs) = profile.min_free_ram_gb
        && let Some(free) = machine.free_ram_gb(&[]).await
        && free < needs
    {
        return Err(RouteError::Load {
            profile: name.into(),
            reason: format!(
                "only {} free after closing models, need {needs} GiB",
                available_ram(free)
            ),
        });
    }

    // 3. Load, with a limit. `select!` drops the futures that lose, and
    //    dropping `load` is what stops it; `stop_load` cleans up after it.
    news(
        events,
        ModelNews::Loading {
            profile: name.to_string(),
            limit,
        },
    );
    let started = Instant::now();
    let loaded = tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        loaded = tokio::time::timeout(limit, machine.load(name)) => Some(loaded),
    };
    match loaded {
        Some(Ok(Ok(()))) => {
            news(
                events,
                ModelNews::Ready {
                    profile: name.to_string(),
                    took: started.elapsed(),
                },
            );
            Ok(true)
        }
        Some(Ok(Err(reason))) => Err(RouteError::Load {
            profile: name.to_string(),
            reason,
        }),
        Some(Err(_)) => {
            machine.stop_load(name).await;
            Err(slow())
        }
        None => {
            machine.stop_load(name).await;
            Ok(false)
        }
    }
}

async fn until_ready(machine: &impl Machine, name: &str) {
    loop {
        let open = machine.open().await;
        let ready = open
            .iter()
            .any(|model| model.ready && model.profile.as_deref() == Some(name));
        if ready {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Nobody listening is fine: the choice still stands.
fn news(events: &Events, news: ModelNews) {
    let _ = events.send(AgentEvent::Model(news));
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use tokio::sync::mpsc;

    use super::*;
    use crate::models::Place;

    /// A computer that only writes down what it's told to do.
    struct Fake {
        open: Mutex<Vec<OpenModel>>,
        free: f64,
        reclaimed: f64,
        /// How it sorts every task.
        sorts: Result<TaskKind, String>,
        /// Profiles whose model was deleted.
        deleted: Vec<&'static str>,
        /// How long a load takes.
        load: Duration,
        log: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(open: &[&str]) -> Self {
            Self {
                open: Mutex::new(open.iter().map(|name| model(name)).collect()),
                free: 30.0,
                reclaimed: 0.0,
                sorts: Ok(TaskKind::Coding),
                deleted: Vec::new(),
                load: Duration::from_secs(29),
                log: Mutex::default(),
            }
        }

        fn did(&self, what: String) {
            self.log.lock().unwrap().push(what);
        }
    }

    fn model(name: &str) -> OpenModel {
        OpenModel {
            profile: (name != "stranger").then(|| name.to_string()),
            name: name.to_string(),
            place: Place::LlamaServer { external: None },
            ready: true,
            ours: false,
        }
    }

    impl Machine for Fake {
        async fn open(&self) -> Vec<OpenModel> {
            self.open.lock().unwrap().clone()
        }
        async fn close(&self, model: &OpenModel) -> Result<(), String> {
            self.did(format!("close {}", model.name));
            self.open.lock().unwrap().retain(|open| open != model);
            Ok(())
        }
        async fn missing(&self, profile: &str) -> Option<String> {
            let gone = self.deleted.contains(&profile);
            gone.then(|| "it was deleted".to_string())
        }
        async fn load(&self, profile: &str) -> Result<(), String> {
            self.did(format!("load {profile}"));
            tokio::time::sleep(self.load).await;
            self.open.lock().unwrap().push(model(profile));
            Ok(())
        }
        async fn stop_load(&self, profile: &str) {
            self.did(format!("stop {profile}"));
        }
        async fn free_ram_gb(&self, closing: &[OpenModel]) -> Option<f64> {
            Some(
                self.free
                    + if closing.is_empty() {
                        0.0
                    } else {
                        self.reclaimed
                    },
            )
        }
        async fn sort(
            &self,
            profile: &str,
            _task: &str,
            _cancel: &CancellationToken,
        ) -> Result<Sorted, String> {
            self.did(format!("sort with {profile}"));
            self.sorts.clone().map(|kind| Sorted {
                reason: "because".into(),
                kind,
            })
        }
    }

    const EVERYDAY: &str = "gpt-oss-20b";
    const CODING: &str = "qwen4";

    /// What a test sets; everything else is a plain task that may edit.
    #[derive(Default)]
    struct Ask {
        pick: Pick,
        read_only: bool,
        close: bool,
        /// Your answer when asked to close a model. None: you don't answer.
        answer: Option<bool>,
        cancel_after: Option<Duration>,
        /// The task comes with pictures, and this model sees them.
        images: Option<Option<&'static str>>,
    }

    /// Runs `prepare` with this repository's own anvil.toml. Returns its result, what
    /// was done to the machine, and what was said on the way.
    async fn prepare_on(
        machine: &Fake,
        ask: Ask,
    ) -> (Result<Option<String>, String>, Vec<String>, Vec<String>) {
        let mut config =
            Config::from_toml(include_str!("../../../anvil.toml"), Path::new(".")).unwrap();
        // Kept until the end.
        let projector = tempfile::NamedTempFile::new().unwrap();
        if let Some(Some(seeing)) = ask.images {
            config.profiles.get_mut(seeing).unwrap().mmproj_file = Some(projector.path().into());
        }
        let roles = RouteConfig {
            everyday: EVERYDAY.into(),
            coding: CODING.into(),
        };
        let request = Request {
            task: "the task",
            pick: ask.pick,
            read_only: ask.read_only,
            close: ask.close,
            images: ask.images.is_some(),
        };
        let cancel = CancellationToken::new();
        let (events, mut incoming) = mpsc::unbounded_channel();
        let work = async {
            let result = prepare(machine, &config, &roles, &request, &events, &cancel).await;
            drop(events);
            result.map_err(|error| error.to_string())
        };
        let listen = async {
            let mut said = Vec::new();
            while let Some(event) = incoming.recv().await {
                match event {
                    AgentEvent::Model(news) => said.push(news.to_string()),
                    AgentEvent::CloseModels { open, answer, .. } => {
                        said.push(format!("close {}?", open.join(", ")));
                        if let Some(yes) = ask.answer {
                            let _ = answer.send(yes);
                        }
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            said
        };
        let stop = async {
            if let Some(after) = ask.cancel_after {
                tokio::time::sleep(after).await;
                cancel.cancel();
            }
        };
        let (result, said, ()) = tokio::join!(work, listen, stop);
        let did = machine.log.lock().unwrap().clone();
        (result, did, said)
    }

    // `start_paused`: tokio's clock jumps ahead whenever everything waits, so a
    // 29-second load takes no time at all.

    #[tokio::test(start_paused = true)]
    async fn pictures_go_to_the_model_that_sees_them_unless_you_chose_one() {
        let ask = |pick: Pick, seeing| Ask {
            pick,
            images: Some(seeing),
            ..Ask::default()
        };
        // The everyday model is open, and only the coding one sees.
        let machine = Fake::new(&[EVERYDAY, CODING]);
        let (result, _, said) = prepare_on(&machine, ask(Pick::Everyday, Some(CODING))).await;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert_eq!(said[0], "Model: qwen4 (gpt-oss-20b can't see pictures)");
        // You chose it.
        let chosen = Pick::Profile(EVERYDAY.into());
        let (result, _, _) = prepare_on(&machine, ask(chosen, Some(CODING))).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
        // Neither sees: the one it would be.
        let (result, _, _) = prepare_on(&machine, ask(Pick::Everyday, None)).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
    }

    #[test]
    fn a_model_anvil_starts_sees_with_its_projector() {
        let mut config =
            Config::from_toml(include_str!("../../../anvil.toml"), Path::new(".")).unwrap();
        assert_eq!(sees(&config, EVERYDAY), Some(false));
        // Ollama runs it: Anvil can't tell.
        assert_eq!(sees(&config, CODING), None);
        let projector = tempfile::NamedTempFile::new().unwrap();
        config.profiles.get_mut(EVERYDAY).unwrap().mmproj_file = Some(projector.path().into());
        assert_eq!(sees(&config, EVERYDAY), Some(true));
        drop(projector);
        assert_eq!(sees(&config, EVERYDAY), Some(false));
        config.server.extra_args.push_str(" --mmproj-auto");
        assert_eq!(sees(&config, EVERYDAY), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_coding_task_switches_after_asking() {
        let machine = Fake::new(&[EVERYDAY]);
        let yes = Ask {
            answer: Some(true),
            ..Ask::default()
        };
        let (result, did, said) = prepare_on(&machine, yes).await;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert_eq!(
            did,
            ["sort with gpt-oss-20b", "close gpt-oss-20b", "load qwen4"]
        );
        assert_eq!(
            said,
            [
                "Model: qwen4 (a coding task: because)",
                "close gpt-oss-20b?",
                "Closing gpt-oss-20b…",
                "Loading qwen4… (stopped if it isn't ready after 60 s)",
                "qwen4 is ready after 0 s", // std's clock isn't paused
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_everyday_task_stays_where_it_is() {
        let mut machine = Fake::new(&[EVERYDAY]);
        machine.sorts = Ok(TaskKind::Everyday);
        let (result, did, _) = prepare_on(&machine, Ask::default()).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
        assert_eq!(did, ["sort with gpt-oss-20b"]);

        // A task it can't sort is no reason to switch.
        machine.sorts = Err("no answer".into());
        let (result, _, said) = prepare_on(&machine, Ask::default()).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
        assert!(
            said[0].contains("couldn't be sorted: no answer"),
            "{said:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_coding_model_keeps_every_task_once_its_open() {
        for read_only in [false, true] {
            let machine = Fake::new(&[CODING]);
            let ask = Ask {
                read_only,
                ..Ask::default()
            };
            let (result, did, _) = prepare_on(&machine, ask).await;
            assert_eq!(result, Ok(Some(CODING.into())));
            assert!(did.is_empty(), "{did:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn with_nothing_open_there_is_one_load() {
        let machine = Fake::new(&[]);
        let (result, did, _) = prepare_on(&machine, Ask::default()).await;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert_eq!(did, ["load qwen4"]);

        let machine = Fake::new(&[]);
        let ask = Ask {
            read_only: true,
            ..Ask::default()
        };
        let (result, did, _) = prepare_on(&machine, ask).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
        assert_eq!(did, ["load gpt-oss-20b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn saying_no_keeps_the_open_model_and_uses_it() {
        // No answer at all is a no too.
        for answer in [Some(false), None] {
            let machine = Fake::new(&[EVERYDAY]);
            let ask = Ask {
                answer,
                ..Ask::default()
            };
            let (result, did, said) = prepare_on(&machine, ask).await;
            assert_eq!(result, Ok(Some(EVERYDAY.into())));
            assert_eq!(did, ["sort with gpt-oss-20b"]);
            let last = said.last().unwrap();
            assert!(last.contains("gpt-oss-20b (staying on it"), "{last}");
        }
        // But not if you chose the model: then the task doesn't start.
        let machine = Fake::new(&[EVERYDAY]);
        let ask = Ask {
            pick: Pick::Profile(CODING.into()),
            answer: Some(false),
            ..Ask::default()
        };
        let (result, did, _) = prepare_on(&machine, ask).await;
        assert!(result.unwrap_err().contains("stays open, as you said"));
        assert!(did.is_empty(), "{did:?}");
        // Nor if what's open is no model of Anvil's.
        let machine = Fake::new(&["stranger"]);
        let ask = Ask {
            answer: Some(false),
            ..Ask::default()
        };
        assert!(prepare_on(&machine, ask).await.0.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn your_choice_is_used_and_never_sorted() {
        for (pick, want) in [
            (Pick::Everyday, EVERYDAY),
            (Pick::Coding, CODING),
            (Pick::Profile("gpt-oss-ollama".into()), "gpt-oss-ollama"),
        ] {
            let machine = Fake::new(&["stranger"]);
            let ask = Ask {
                pick,
                close: true, // --close-models: nobody is asked
                ..Ask::default()
            };
            let (result, did, said) = prepare_on(&machine, ask).await;
            assert_eq!(result, Ok(Some(want.into())));
            assert_eq!(did, ["close stranger".to_string(), format!("load {want}")]);
            assert!(!said.iter().any(|line| line.ends_with('?')), "{said:?}");
        }
        let machine = Fake::new(&[]);
        let ask = Ask {
            pick: Pick::Profile("gone".into()),
            ..Ask::default()
        };
        let error = prepare_on(&machine, ask).await.0.unwrap_err();
        assert!(error.contains("no profile named 'gone'"), "{error}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_deleted_model_is_replaced_by_the_other_one() {
        // Nothing open, then with the everyday model open: that one stays.
        for (open, did_want) in [
            (&[][..], "load gpt-oss-20b"),
            (&[EVERYDAY][..], "sort with gpt-oss-20b"),
        ] {
            let mut machine = Fake::new(open);
            machine.deleted = vec![CODING];
            let (result, did, said) = prepare_on(&machine, Ask::default()).await;
            assert_eq!(result, Ok(Some(EVERYDAY.into())));
            assert_eq!(did, [did_want]);
            assert_eq!(
                said[0],
                "Model: gpt-oss-20b (qwen4 isn't on this computer: it was deleted)"
            );
        }
        // The other way round.
        let mut machine = Fake::new(&[]);
        machine.deleted = vec![EVERYDAY];
        let read_only = Ask {
            read_only: true,
            ..Ask::default()
        };
        let (result, did, _) = prepare_on(&machine, read_only).await;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert_eq!(did, ["load qwen4"]);

        // You chose it, or neither is there: say so, and close nothing.
        for (pick, deleted) in [
            (Pick::Coding, vec![CODING]),
            (Pick::Profile(CODING.into()), vec![CODING]),
            (Pick::Auto, vec![CODING, EVERYDAY]),
        ] {
            let mut machine = Fake::new(&["stranger"]);
            machine.deleted = deleted;
            let ask = Ask {
                pick,
                close: true,
                ..Ask::default()
            };
            let (result, did, _) = prepare_on(&machine, ask).await;
            let error = result.unwrap_err();
            assert!(error.contains("qwen4 isn't on this computer"), "{error}");
            assert!(did.is_empty(), "{did:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn our_own_server_is_closed_without_asking() {
        let machine = Fake::new(&[EVERYDAY]);
        machine.open.lock().unwrap()[0].ours = true;
        let (result, did, _) = prepare_on(&machine, Ask::default()).await;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert_eq!(did[1..], ["close gpt-oss-20b", "load qwen4"]);
    }

    #[tokio::test(start_paused = true)]
    async fn too_little_ram_closes_nothing() {
        // anvil.toml wants 21 GB free for qwen4.
        let mut machine = Fake::new(&[EVERYDAY]);
        machine.free = 19.5;
        let (result, did, said) = prepare_on(&machine, Ask::default()).await;
        assert_eq!(result, Ok(Some(EVERYDAY.into())));
        assert_eq!(did, ["sort with gpt-oss-20b"]);
        let last = said.last().unwrap();
        assert!(last.contains("needs 21 GiB of free RAM"), "{last}");
        assert!(last.contains("19.50 GiB"), "{last}");

        // With nothing open there's nothing to stay on.
        let mut machine = Fake::new(&[]);
        machine.free = 19.5;
        let (result, did, _) = prepare_on(&machine, Ask::default()).await;
        assert!(result.unwrap_err().contains("close some programs"));
        assert!(did.is_empty(), "{did:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_optimistic_ram_estimate_cannot_start_a_load() {
        let mut machine = Fake::new(&[EVERYDAY]);
        machine.free = 19.5;
        machine.reclaimed = 3.0;
        let ask = Ask {
            answer: Some(true),
            ..Ask::default()
        };
        let (result, did, _) = prepare_on(&machine, ask).await;
        assert!(result.unwrap_err().contains("19.50 GiB free after closing"));
        assert_eq!(did, ["sort with gpt-oss-20b", "close gpt-oss-20b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_load_is_stopped_and_not_tried_again() {
        let mut machine = Fake::new(&[]);
        machine.load = Duration::from_secs(600);
        let (result, did, _) = prepare_on(&machine, Ask::default()).await;
        let error = result.unwrap_err();
        assert!(error.contains("wasn't ready after 60 s"), "{error}");
        assert_eq!(did, ["load qwen4", "stop qwen4"]);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_stops_the_load() {
        let machine = Fake::new(&[]);
        let ask = Ask {
            cancel_after: Some(Duration::from_secs(10)),
            ..Ask::default()
        };
        let (result, did, _) = prepare_on(&machine, ask).await;
        assert_eq!(result, Ok(None));
        assert_eq!(did, ["load qwen4", "stop qwen4"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_load_someone_else_started_is_waited_for() {
        let machine = Fake::new(&[CODING]);
        machine.open.lock().unwrap()[0].ready = false;
        let (result, did, _) = tokio::join!(prepare_on(&machine, Ask::default()), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            machine.open.lock().unwrap()[0].ready = true;
        })
        .0;
        assert_eq!(result, Ok(Some(CODING.into())));
        assert!(did.is_empty(), "{did:?}");
    }
}
