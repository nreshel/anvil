//! The models on this computer: which is open, closing it, loading another.
//!
//! The GPU holds one model at a time, so using another means closing the one
//! that's open. [`Machine`] is what that takes; [`Host`] does it for real, and
//! the tests in route.rs use a fake, so no test ever loads a model.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_agent::Sorted;
use anvil_config::{BackendKind, Config, Profile, ServerConfig};
use anvil_llm::{CancellationToken, Health, LlmError, admin};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::prompt_cache::{self, Restored, Slot};
use crate::{client_for, profile_strategy, sampling_for, server_command};

/// How long a closed model may take to let go of its memory.
const CLOSE_LIMIT: Duration = Duration::from_secs(15);

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Round down so a failed preflight never displays 20.999 GiB as 21 GiB.
pub fn available_ram(gib: f64) -> String {
    let hundredths = (gib * 100.0).floor();
    format!("{:.2} GiB", hundredths / 100.0)
}

/// Bytes of RAM a model could still get. On a Mac, sysinfo counts the memory
/// other programs are using as available, all but the system's own: there it's
/// what Activity Monitor doesn't count as used.
pub(crate) fn free_ram(system: &System) -> u64 {
    if cfg!(target_os = "macos") {
        system.total_memory().saturating_sub(system.used_memory())
    } else {
        system.available_memory()
    }
}

/// A model that's open (or still loading).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenModel {
    /// Its profile in anvil.toml, if it has one.
    pub profile: Option<String>,
    /// For you to recognise it: "gpt-oss-20b (llama-server)".
    pub name: String,
    pub place: Place,
    /// False while it's loading.
    pub ready: bool,
    /// This Anvil started it, so nobody has to be asked before it's closed.
    pub ours: bool,
}

/// Where a model is open.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// In the llama-server of `[server]`, or the one for setup's models.
    LlamaServer { external: Option<ServerId> },
    Ollama {
        base_url: String,
        model: String,
        /// Bytes of it in RAM (the rest is on the GPU).
        ram: u64,
    },
}

/// The instance the user was asked about, even if the port is reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerId {
    pid: Pid,
    started: u64,
}

impl ServerId {
    fn of(process: &sysinfo::Process) -> Self {
        Self {
            pid: process.pid(),
            started: process.start_time(),
        }
    }
}

/// What switching models needs from the computer.
///
/// The methods are written `-> impl Future + Send` rather than `async fn`, like
/// `anvil_llm::Backend`: the window runs the switch on another thread.
pub trait Machine: Sync {
    /// The models open now, whoever opened them.
    fn open(&self) -> impl Future<Output = Vec<OpenModel>> + Send;

    /// Closes `model`, and returns once its memory is free.
    fn close(&self, model: &OpenModel) -> impl Future<Output = Result<(), String>> + Send;

    /// What's missing, if a profile's model isn't on this computer (any more).
    /// `None`: it's there, or there's no telling.
    fn missing(&self, profile: &str) -> impl Future<Output = Option<String>> + Send;

    /// Loads a profile's model, and returns once it's ready. To stop a load,
    /// drop the future and call [`Machine::stop_load`].
    fn load(&self, profile: &str) -> impl Future<Output = Result<(), String>> + Send;

    /// Cleans up after a load that was dropped halfway.
    fn stop_load(&self, profile: &str) -> impl Future<Output = ()> + Send;

    /// Free RAM in GB once `closing` are closed. `None`: can't tell.
    fn free_ram_gb(&self, closing: &[OpenModel]) -> impl Future<Output = Option<f64>> + Send;

    /// Asks a profile's (open) model which kind of task this is.
    fn sort(
        &self,
        profile: &str,
        task: &str,
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<Sorted, String>> + Send;
}

/// A load going on, for the window's status bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Loading {
    pub profile: String,
    pub since: Instant,
    pub limit: Duration,
}

/// This computer. Clones share everything: the window's status bar and a run
/// look at the same [`Host`].
#[derive(Clone)]
pub struct Host {
    config: Arc<Config>,
    /// The llama-server we started, if we did.
    started: Arc<Mutex<Option<Started>>>,
    loading: Arc<Mutex<Option<Loading>>>,
    /// Where a llama-server we start writes its log.
    log: PathBuf,
    /// Where what the models have read is kept while they're closed. `None`:
    /// it isn't.
    prompts: Option<PathBuf>,
}

struct Started {
    profile: String,
    child: Child,
    /// Where to keep what it has read, when it's closed.
    slot: Option<Slot>,
}

/// How to start llama-server for a profile, and where its prompts are kept.
struct Launch {
    binary: PathBuf,
    args: Vec<String>,
    slot: Option<Slot>,
}

/// Says a load is going on for as long as it lives. The load's future owns
/// it, so dropping the future (a stopped load) takes the message down too.
struct LoadingMark(Arc<Mutex<Option<Loading>>>);

impl Drop for LoadingMark {
    fn drop(&mut self) {
        *lock(&self.0) = None;
    }
}

impl Host {
    pub fn new(config: Config) -> Self {
        let log = std::env::temp_dir().join("anvil-llama-server.log");
        Self {
            prompts: prompt_cache::folder(),
            ..Self::with_log(config, log)
        }
    }

    /// For setup's checks: what the models read there isn't kept.
    pub(crate) fn with_log(config: Config, log: PathBuf) -> Self {
        Self {
            config: Arc::new(config),
            started: Arc::default(),
            loading: Arc::default(),
            log,
            prompts: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The load going on now, if any.
    pub fn loading(&self) -> Option<Loading> {
        lock(&self.loading).clone()
    }

    /// Where a llama-server we start writes its log.
    pub fn log(&self) -> &Path {
        &self.log
    }

    /// Keeps what the llama-server we started has read, for its next load.
    /// Takes a moment, so it's for when a model is closed, not for when its
    /// file or settings are about to change.
    pub async fn keep_prompt(&self) {
        let slot = lock(&self.started).as_ref().and_then(|started| {
            let profile = self.config.profiles.get(&started.profile)?;
            Some((started.slot.clone()?, self.config.server_for(profile).url()))
        });
        if let Some((slot, url)) = slot
            && anvil_llm::health(&url).await == Health::Ready
        {
            slot.save(&url).await;
        }
    }

    /// Deletes what's kept of the models' prompts, and what the open one has
    /// read isn't kept either: a chat you delete is gone from here too.
    pub fn forget_prompts(&self) {
        if let Some(started) = lock(&self.started).as_mut() {
            started.slot = None;
        }
        if let Some(folder) = &self.prompts {
            prompt_cache::clear(folder);
        }
    }

    /// Stops the llama-server we started, if we did.
    pub fn stop_started(&self) {
        if let Some(mut started) = lock(&self.started).take() {
            let _ = started.child.kill();
            let _ = started.child.wait();
        }
    }

    /// The profile of the llama-server we started, while it runs.
    fn started_profile(&self) -> Option<String> {
        let mut started = lock(&self.started);
        match started.as_mut()?.child.try_wait() {
            Ok(None) => started.as_ref().map(|started| started.profile.clone()),
            // It ended by itself: forget it.
            _ => {
                *started = None;
                None
            }
        }
    }

    async fn in_llama_server(&self, server: &ServerConfig) -> Option<OpenModel> {
        let url = server.url();
        let health = anvil_llm::health(&url).await;
        let started = self
            .started_profile()
            .filter(|name| runs_in(&self.config, name, server));
        if health == Health::Down && started.is_none() {
            return None;
        }
        let ours = started.is_some();
        let file = match &started {
            Some(_) => None,
            None => admin::llama_server_model(&url).await,
        };
        let profile = started.or_else(|| profile_of_file(&self.config, server, file.as_deref()?));
        let name = match (&profile, file) {
            (Some(profile), _) => profile.clone(),
            (None, Some(file)) => file_name(&file),
            (None, None) => format!("an unknown model on {url}"),
        };
        let external = if ours {
            None
        } else {
            let server = server.clone();
            blocking(move || server_process(&server, ServerId::of))
                .await
                .ok()
        };
        Some(OpenModel {
            profile,
            name: format!("{name} (llama-server)"),
            place: Place::LlamaServer { external },
            ready: health == Health::Ready,
            ours,
        })
    }

    async fn in_ollama(&self) -> Vec<OpenModel> {
        // Usually one address, but each profile has its own base_url.
        let urls: BTreeSet<&str> = self
            .config
            .profiles
            .values()
            .filter(|profile| profile.backend == BackendKind::Ollama)
            .map(|profile| profile.base_url.as_str())
            .collect();
        let mut open = Vec::new();
        for url in urls {
            // Not running: nothing is open there.
            for model in admin::ollama_open(url).await.unwrap_or_default() {
                open.push(OpenModel {
                    profile: profile_of_tag(&self.config, url, &model.name),
                    name: format!("{} (Ollama)", model.name),
                    ready: true,
                    ours: false,
                    place: Place::Ollama {
                        base_url: url.to_string(),
                        ram: model.ram(),
                        model: model.name,
                    },
                });
            }
        }
        open
    }

    async fn close_llama_server(
        &self,
        model: &OpenModel,
        external: Option<ServerId>,
    ) -> Result<(), String> {
        if model.ours {
            self.keep_prompt().await;
            self.stop_started();
            return Ok(());
        }
        let id = external.ok_or("Couldn't identify the server process. Close it manually.")?;
        if let Some(name) = &model.profile {
            self.keep_other_prompt(name, id).await;
        }
        let servers = self.servers();
        let stopped = blocking(move || {
            let stop = |process: &sysinfo::Process| ServerId::of(process) == id && process.kill();
            let mut stopped = Ok(false);
            for server in &servers {
                stopped = server_process(server, stop);
                if stopped == Ok(true) {
                    break;
                }
            }
            stopped
        })
        .await?;
        if !stopped {
            return Err("The server changed or couldn't be stopped. Check its status.".into());
        }
        self.until("llama-server didn't stop", move || {
            processes(|_| true, ServerId::of).is_ok_and(|left| !left.contains(&id))
        })
        .await
    }

    async fn close_in_ollama(&self, base_url: &str, model: &str) -> Result<(), String> {
        // Ollama answers at once, but the model's own process, and the GPU
        // memory with it, goes a few seconds later. A llama-server started
        // before that finds the GPU still full.
        let servers = self.servers();
        let count = move || {
            let ours = servers.iter().map(|server| server.binary.as_path());
            let runner = |exe: &Path| {
                ours.clone().any(|own| exe.file_stem() == own.file_stem())
                    && !ours.clone().any(|own| same_file(exe, own))
            };
            processes(runner, |_| ()).map_or(0, |found| found.len())
        };
        let before = blocking(count.clone()).await;
        admin::ollama_unload(base_url, model).await.map_err(say)?;
        self.until("Ollama didn't close it", move || {
            count() < before || before == 0
        })
        .await
    }

    /// Yours and setup's, if it's another.
    /// Bytes the llama-servers of anvil.toml hold in RAM now; None if none
    /// runs. Looks at every process: call it off the window's thread.
    pub fn server_memory(&self) -> Option<u64> {
        let total: u64 = self
            .servers()
            .iter()
            .filter_map(|server| server_process(server, sysinfo::Process::memory).ok())
            .sum();
        (total > 0).then_some(total)
    }

    fn servers(&self) -> Vec<ServerConfig> {
        let servers = [Some(&self.config.server), self.config.second_server()];
        servers.into_iter().flatten().cloned().collect()
    }

    /// Checks `done` a few times a second, for at most [`CLOSE_LIMIT`].
    async fn until(
        &self,
        otherwise: &str,
        done: impl Fn() -> bool + Clone + Send + 'static,
    ) -> Result<(), String> {
        let start = Instant::now();
        while !blocking(done.clone()).await {
            if start.elapsed() > CLOSE_LIMIT {
                return Err(format!("{otherwise} within {} s", CLOSE_LIMIT.as_secs()));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    /// Keeps what a llama-server that another Anvil started (`anvil run`, say)
    /// has read. Only if it was started just as we'd start it: else there's no
    /// telling what its cache goes with.
    async fn keep_other_prompt(&self, name: &str, id: ServerId) {
        let Some(profile) = self.config.profiles.get(name) else {
            return;
        };
        let Ok(launch) = self.launch(name, profile) else {
            return;
        };
        let Some(slot) = launch.slot else {
            return;
        };
        let server = self.config.server_for(profile).clone();
        let url = server.url();
        let same = blocking(move || {
            server_process(&server, |process| {
                ServerId::of(process) == id
                    && process
                        .cmd()
                        .get(1..)
                        .is_some_and(|args| args.iter().eq(launch.args.iter().map(OsStr::new)))
            })
        })
        .await;
        if same == Ok(true) {
            slot.save(&url).await;
        }
    }

    fn launch(&self, name: &str, profile: &Profile) -> Result<Launch, String> {
        let (binary, mut args) = server_command(&self.config, name, profile).map_err(say)?;
        let server = self.config.server_for(profile);
        let mut slot = self
            .prompts
            .as_ref()
            .and_then(|folder| Slot::new(folder, name, profile, server, &binary, &args));
        match slot.as_ref().and_then(Slot::arguments) {
            Some(more) => args.extend(more),
            None => slot = None,
        }
        Ok(Launch { binary, args, slot })
    }

    /// Starts llama-server for `profile`, and waits until it's ready, with
    /// what it had read when it was last closed.
    async fn load_llama_server(&self, name: &str, profile: &Profile) -> Result<(), String> {
        let launch = self.launch(name, profile)?;
        self.start_and_wait(name, profile, &launch).await?;
        let Some(slot) = &launch.slot else {
            return Ok(());
        };
        match slot.restore(&self.config.server_for(profile).url()).await {
            Restored::Tokens(tokens) => {
                tracing::debug!(tokens, profile = name, "the prompt's cache is back");
                Ok(())
            }
            Restored::Nothing => Ok(()),
            // The file is gone now, so this time there's nothing to restore.
            Restored::Broke => {
                self.stop_started();
                self.start_and_wait(name, profile, &launch).await
            }
        }
    }

    async fn start_and_wait(
        &self,
        name: &str,
        profile: &Profile,
        launch: &Launch,
    ) -> Result<(), String> {
        let child = start_server(&launch.binary, &launch.args, &self.log)
            .map_err(|error| format!("could not start {}: {error}", launch.binary.display()))?;
        *lock(&self.started) = Some(Started {
            profile: name.to_string(),
            child,
            slot: launch.slot.clone(),
        });
        let url = self.config.server_for(profile).url();
        loop {
            if self.started_profile().is_none() {
                return Err(format!(
                    "llama-server stopped while loading; its log is {}",
                    self.log.display()
                ));
            }
            if anvil_llm::health(&url).await == Health::Ready {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

impl Machine for Host {
    async fn open(&self) -> Vec<OpenModel> {
        let second = async {
            match self.config.second_server() {
                Some(server) => self.in_llama_server(server).await,
                None => None,
            }
        };
        // All at once: on Windows, a server that isn't there takes a second
        // or two to say so.
        let (first, second, ollama) = tokio::join!(
            self.in_llama_server(&self.config.server),
            second,
            self.in_ollama()
        );
        first.into_iter().chain(second).chain(ollama).collect()
    }

    async fn close(&self, model: &OpenModel) -> Result<(), String> {
        match &model.place {
            Place::LlamaServer { external } => self.close_llama_server(model, *external).await,
            Place::Ollama {
                base_url, model, ..
            } => self.close_in_ollama(base_url, model).await,
        }
    }

    async fn missing(&self, name: &str) -> Option<String> {
        let (_, profile) = self.config.profile(Some(name)).ok()?;
        match profile.backend {
            BackendKind::LlamaServer => {
                let path = profile.model_path.as_ref()?;
                (!path.is_file()).then(|| format!("there is no file {}", path.display()))
            }
            BackendKind::Ollama => {
                // Not running: then we can't tell, and the load says so.
                let models = admin::ollama_models(&profile.base_url).await.ok()?;
                let there = models.iter().any(|model| same_tag(model, &profile.model));
                (!there).then(|| format!("Ollama has no model {}", profile.model))
            }
        }
    }

    async fn load(&self, name: &str) -> Result<(), String> {
        let (_, profile) = self.config.profile(Some(name)).map_err(say)?;
        *lock(&self.loading) = Some(Loading {
            profile: name.to_string(),
            since: Instant::now(),
            limit: profile.load_timeout(),
        });
        let _mark = LoadingMark(Arc::clone(&self.loading));
        match profile.backend {
            BackendKind::LlamaServer => self.load_llama_server(name, profile).await,
            BackendKind::Ollama => admin::ollama_load(&profile.base_url, &profile.model)
                .await
                .map_err(|error| match error {
                    LlmError::Connect { .. } => {
                        "Ollama isn't running: start the Ollama app".to_string()
                    }
                    other => say(other),
                }),
        }
    }

    async fn stop_load(&self, name: &str) {
        let Ok((_, profile)) = self.config.profile(Some(name)) else {
            return;
        };
        match profile.backend {
            BackendKind::LlamaServer => self.stop_started(),
            // The connection is closed, so Ollama stops loading by itself. If
            // the model made it just before that, close it again.
            BackendKind::Ollama => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let open = admin::ollama_open(&profile.base_url).await;
                let made_it = open
                    .unwrap_or_default()
                    .iter()
                    .any(|open| same_tag(&open.name, &profile.model));
                if made_it
                    && let Err(error) =
                        admin::ollama_unload(&profile.base_url, &profile.model).await
                {
                    tracing::warn!(%error, profile = name, "could not close a stopped load");
                }
            }
        }
    }

    async fn free_ram_gb(&self, closing: &[OpenModel]) -> Option<f64> {
        let in_ollama: u64 = closing
            .iter()
            .map(|model| match &model.place {
                Place::Ollama { ram, .. } => *ram,
                Place::LlamaServer { .. } => 0,
            })
            .sum();
        let server = closing
            .iter()
            .any(|model| matches!(model.place, Place::LlamaServer { .. }));
        let servers = if server { self.servers() } else { Vec::new() };
        let (free, in_server) = blocking(move || {
            let mut system = System::new().ok()?;
            system.refresh_memory();
            let memory = |server| server_process(server, sysinfo::Process::memory);
            let in_server: u64 = servers.iter().filter_map(|s| memory(s).ok()).sum();
            Some((free_ram(&system), in_server))
        })
        .await?;
        // sysinfo says 0 on a system it doesn't know.
        (free > 0).then(|| (free + in_ollama + in_server) as f64 / GIB)
    }

    async fn sort(
        &self,
        name: &str,
        task: &str,
        cancel: &CancellationToken,
    ) -> Result<Sorted, String> {
        let (_, profile) = self.config.profile(Some(name)).map_err(say)?;
        let client = client_for(profile).map_err(say)?;
        let sampling = sampling_for(profile, None, None, None).map_err(say)?;
        anvil_agent::sort(&client, task, profile_strategy(profile), sampling, cancel)
            .await
            .map_err(say)
    }
}

/// Starts llama-server so that it outlives us: `anvil run` ends, but the next
/// one should find the model still loaded.
fn start_server(binary: &Path, args: &[String], log: &Path) -> std::io::Result<Child> {
    let log = File::create(log)?;
    let errors = log.try_clone()?;
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(errors);
    // Away from our terminal: Ctrl+C there stops Anvil, not the server.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}

/// Match the launch arguments used by Anvil and the PowerShell launcher.
/// Never act on a different instance of the same executable.
///
/// `without_tasks`: on Linux, each thread would count as a process of its own,
/// and one server would look like several.
fn server_process<T>(
    server: &ServerConfig,
    action: impl FnOnce(&sysinfo::Process) -> T,
) -> Result<T, String> {
    let mut system = System::new().map_err(say)?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_exe(UpdateKind::Always)
            .with_memory(),
    );
    let candidates: Vec<_> = system
        .processes()
        .values()
        .filter(|p| p.exe().is_some_and(|exe| same_file(exe, &server.binary)))
        .map(sysinfo::Process::pid)
        .collect();
    if candidates.is_empty() {
        return Err("No matching llama-server process.".into());
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&candidates),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    let mut matching = candidates
        .iter()
        .filter_map(|pid| system.process(*pid))
        .filter(|p| {
            p.exe().is_some_and(|exe| same_file(exe, &server.binary))
                && matches_endpoint(p.cmd(), &server.host, server.port)
        });
    let process = matching
        .next()
        .ok_or("Can't identify the configured llama-server. Close it manually.")?;
    if matching.next().is_some() {
        return Err("Several servers match. Close the intended one manually.".into());
    }
    Ok(action(process))
}

fn matches_endpoint(args: &[std::ffi::OsString], host: &str, port: u16) -> bool {
    let unique = |flag: &str, expected: &str| {
        let mut values = args.windows(2).filter(|pair| pair[0] == flag);
        values.next().is_some_and(|pair| pair[1] == expected) && values.next().is_none()
    };
    unique("--host", host) && unique("--port", &port.to_string())
}

/// Runs `each` on every process whose program `is` true for.
fn processes<T>(
    is: impl Fn(&Path) -> bool,
    each: impl Fn(&sysinfo::Process) -> T,
) -> Result<Vec<T>, sysinfo::Error> {
    let mut system = System::new()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_exe(UpdateKind::Always)
            .with_memory(),
    );
    let me = Pid::from_u32(std::process::id());
    Ok(system
        .processes()
        .iter()
        .filter(|(pid, process)| **pid != me && process.exe().is_some_and(&is))
        .map(|(_, process)| each(process))
        .collect())
}

/// True if both paths lead to the same file, however they're written.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Whether this is the llama-server that runs a profile's model.
fn runs_in(config: &Config, profile: &str, server: &ServerConfig) -> bool {
    let profile = config.profiles.get(profile);
    profile.is_some_and(|profile| config.server_for(profile).url() == server.url())
}

/// The profile that loads this model file in this llama-server. Only the names
/// are compared: the server may say the path in another way than anvil.toml.
fn profile_of_file(config: &Config, server: &ServerConfig, file: &str) -> Option<String> {
    let wanted = file_name(file);
    config
        .profiles
        .iter()
        .find(|(name, profile)| {
            let path = profile.model_path.as_ref();
            path.is_some_and(|path| file_name(&path.to_string_lossy()) == wanted)
                && runs_in(config, name, server)
        })
        .map(|(name, _)| name.clone())
}

/// The Ollama profile for this model tag on that server.
fn profile_of_tag(config: &Config, url: &str, tag: &str) -> Option<String> {
    config
        .profiles
        .iter()
        .find(|(_, profile)| {
            profile.backend == BackendKind::Ollama
                && profile.base_url == url
                && same_tag(&profile.model, tag)
        })
        .map(|(name, _)| name.clone())
}

/// Ollama's "m" is short for "m:latest".
fn same_tag(a: &str, b: &str) -> bool {
    a.trim_end_matches(":latest") == b.trim_end_matches(":latest")
}

/// The last part of a path with / or \ between the folders.
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// Runs `work` on a thread for blocking work. Listing processes takes a
/// moment, and the async threads have other things to do.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(work).await {
        Ok(value) => value,
        // It panicked: carry the panic on here, as if it had been a plain call.
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

fn say(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A poisoned lock still holds a usable value: nothing is left half-done
/// while it's held.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = include_str!("../../../anvil.toml");

    fn config() -> Config {
        Config::from_toml(CONFIG, Path::new(".")).unwrap()
    }

    #[test]
    fn memory_in_use_isnt_free() {
        let mut system = System::new().unwrap();
        system.refresh_memory();
        let (free, used) = (free_ram(&system), system.used_memory());
        assert!(free > 0 && used > 0);
        assert!(free + used <= system.total_memory(), "{free} + {used}");
    }

    #[test]
    fn open_models_are_matched_to_their_profiles() {
        let config = config();
        // The same file, its path written another way.
        let of = |file| profile_of_file(&config, &config.server, file);
        assert_eq!(
            of("C:/llm/models/gpt-oss-20b-MXFP4.gguf").as_deref(),
            Some("gpt-oss-20b")
        );
        assert_eq!(of(r"C:\other.gguf"), None);

        let ollama = "http://127.0.0.1:11434/v1";
        let of = |tag| profile_of_tag(&config, ollama, tag);
        assert_eq!(of("qwen4-tuned-128k:latest").as_deref(), Some("qwen4"));
        assert_eq!(of("gpt-oss:20b").as_deref(), Some("gpt-oss-ollama"));
        assert_eq!(of("gemma:2b"), None);
        assert!(same_tag("m", "m:latest") && !same_tag("m:1b", "m:2b"));
    }

    /// Answers like a llama-server with this model open, until the test ends.
    fn fake_server(model: &str) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = format!(r#"{{"model_path":"{model}"}}"#);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 4096]);
                let length = body.len();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n");
                let _ = write!(stream, "{head}Connection: close\r\n\r\n{body}");
            }
        });
        port
    }

    #[tokio::test]
    async fn both_servers_are_watched_yours_and_setups() {
        let mut yours = config();
        yours.profiles.retain(|name, _| name == "gpt-oss-20b");
        let mut setup = yours.clone();
        yours.server.port = fake_server("C:/llm/models/gpt-oss-20b-MXFP4.gguf");
        setup.server.port = fake_server("/models/added.gguf");
        // Nobody's program, so no process here is taken for it.
        yours.server.binary = "no/llama-server".into();
        setup.server.binary = "no/llama-server".into();
        setup.server.extra_args = "--cache-ram 512".into();
        let mut added = setup.profiles.remove("gpt-oss-20b").unwrap();
        added.model_path = None;
        setup.profiles.insert("local-coding".into(), added);
        let mut all = yours.with_setup(&setup);
        let file = Some("C:/else/added.gguf".into());
        all.profiles.get_mut("local-coding").unwrap().model_path = file;

        let open = Host::new(all.clone()).open().await;
        let open: Vec<_> = open
            .iter()
            .map(|m| (m.profile.as_deref(), m.ours))
            .collect();
        assert_eq!(
            open,
            [(Some("gpt-oss-20b"), false), (Some("local-coding"), false)]
        );
        // The same file in your server isn't setup's model.
        assert_eq!(profile_of_file(&all, &all.server, "added.gguf"), None);

        let line = |name: &str| {
            let (_, args) = server_command(&all, name, &all.profiles[name]).unwrap();
            args.join(" ")
        };
        let (own, added) = (line("gpt-oss-20b"), line("local-coding"));
        assert!(
            added.contains(&format!("--port {}", setup.server.port)),
            "{added}"
        );
        assert!(added.ends_with("--cache-ram 512"), "{added}");
        assert!(
            own.contains(&format!("--port {}", yours.server.port)),
            "{own}"
        );
        assert!(!own.contains("--cache-ram 512"), "{own}");
    }

    #[test]
    fn memory_below_a_limit_stays_below_it_on_screen() {
        assert_eq!(available_ram(20.9999), "20.99 GiB");
        assert_eq!(available_ram(21.0), "21.00 GiB");
    }

    #[test]
    fn only_the_configured_server_matches() {
        let matches = |line: &str| {
            let args: Vec<_> = line
                .split_whitespace()
                .map(std::ffi::OsString::from)
                .collect();
            matches_endpoint(&args, "127.0.0.1", 8080)
        };
        assert!(matches("--host 127.0.0.1 --port 8080"));
        assert!(!matches("--host 127.0.0.1 --port 8081"));
        assert!(!matches("--host 0.0.0.0 --port 8080"));
        assert!(!matches("--host 127.0.0.1 --port 8080 --port 8081"));
        assert!(!matches("--port 8080"));
    }

    #[test]
    fn a_program_is_found_by_its_file_not_its_name() {
        let me = std::env::current_exe().unwrap();
        assert!(same_file(&me, &me));
        // Same name in another folder, as with Ollama's llama-server.exe.
        let other = tempfile::tempdir().unwrap();
        let twin = other.path().join(me.file_name().unwrap());
        std::fs::write(&twin, "").unwrap();
        assert!(!same_file(&me, &twin));
        assert!(!same_file(&me, Path::new("not/there")));
    }

    #[tokio::test]
    async fn free_ram_is_known_here() {
        let free = Host::new(config()).free_ram_gb(&[]).await.unwrap();
        assert!(free > 0.0 && free < 10_000.0, "{free}");
        // Closing a model counts its part in RAM as free.
        let model = OpenModel {
            profile: None,
            name: "m".into(),
            place: Place::Ollama {
                base_url: String::new(),
                model: "m".into(),
                ram: 1 << 40, // 1024 GB, so other programs' changes don't matter
            },
            ready: true,
            ours: false,
        };
        let after = Host::new(config()).free_ram_gb(&[model]).await.unwrap();
        assert!(after > free + 900.0, "{after} after, {free} before");
    }

    /// Closes and loads a real model. With a llama-server and a small model:
    /// `ANVIL_LLAMA_SERVER=… ANVIL_MODEL=… cargo test -p anvil-setup -- --ignored
    /// a_reloaded_model`
    #[tokio::test]
    #[ignore = "needs llama-server and a model"]
    async fn a_reloaded_model_still_knows_what_it_read() {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
        let mut config = config();
        config.server.binary = var("ANVIL_LLAMA_SERVER");
        config.server.port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|free| free.local_addr())
            .unwrap()
            .port();
        let mut profile = config.profiles.remove("gpt-oss-20b").unwrap();
        profile.model_path = Some(var("ANVIL_MODEL"));
        profile.ctx_size = Some(8192);
        profile.gpu_layers = None;
        profile.chat_template_file = None;
        profile.base_url = config.server.url();
        let url = profile.base_url.clone();
        config.profiles.clear();
        config.profiles.insert("small".into(), profile);
        config.profile = "small".into();

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("prompts");
        let host = |log: &str| Host {
            prompts: Some(folder.clone()),
            ..Host::with_log(config.clone(), dir.path().join(log))
        };
        let files = || -> Vec<PathBuf> {
            let files = std::fs::read_dir(&folder).unwrap();
            files.map(|file| file.unwrap().path()).collect()
        };
        let rules: String = (0..150)
            .map(|n| format!("Rule {n}: keep function {} short. ", n * 7))
            .collect();
        // How many tokens of the prompt had to be read.
        let read = async |question: &str| {
            let client = client_for(&config.profiles["small"]).unwrap();
            let request = anvil_llm::ChatRequest {
                messages: vec![
                    anvil_llm::Message::system(&rules),
                    anvil_llm::Message::user(question),
                ],
                max_tokens: Some(4),
                ..Default::default()
            };
            let cancel = CancellationToken::new();
            let reply = anvil_llm::Backend::chat(&client, &request, &cancel, &mut |_| ()).await;
            let stats = reply.unwrap().stats;
            stats.prompt_tokens.unwrap() - stats.cached_tokens.unwrap_or(0)
        };
        let open = async |host: &Host| host.open().await.remove(0);

        let first = host("first.log");
        first.load("small").await.unwrap();
        let cold = read("Say hello.").await;
        assert!(cold > 1000, "{cold}");
        first.close(&open(&first).await).await.unwrap();
        assert_eq!(anvil_llm::health(&url).await, Health::Down);
        assert_eq!(files().len(), 1);

        // Another task after the reload: only its own words are read.
        first.load("small").await.unwrap();
        let warm = read("Name a colour.").await;
        assert!(warm < 50, "{warm} of {cold} read again");

        // Another Anvil closes it: it was started the same, so it's kept too.
        std::fs::remove_file(&files()[0]).unwrap();
        let second = host("second.log");
        let theirs = open(&second).await;
        assert!(!theirs.ours);
        // The server is the first one's child: it's gone once that looks.
        let closing = second.close(&theirs);
        let looking = async {
            loop {
                first.started_profile();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            closed = closing => closed.unwrap(),
            () = looking => {}
        }
        assert_eq!(files().len(), 1);

        // A damaged file of the right size: llama-server goes down with it,
        // and the model loads all the same.
        let file = files().remove(0);
        let mut bytes = std::fs::read(&file).unwrap();
        let half = bytes.len() / 2;
        bytes[64..half].fill(0xff);
        std::fs::write(&file, &bytes).unwrap();
        first.load("small").await.unwrap();
        assert_eq!(files().len(), 0);
        assert!(read("Say hello.").await > 1000);

        // Forgotten: nothing is kept of what it just read.
        first.forget_prompts();
        first.close(&open(&first).await).await.unwrap();
        assert_eq!(files().len(), 0);
    }

    #[test]
    fn a_dropped_load_takes_its_message_down() {
        let host = Host::new(config());
        *lock(&host.loading) = Some(Loading {
            profile: "qwen4".into(),
            since: Instant::now(),
            limit: Duration::from_secs(60),
        });
        let mark = LoadingMark(Arc::clone(&host.loading));
        assert!(host.loading().is_some());
        drop(mark);
        assert_eq!(host.loading(), None);
    }
}
