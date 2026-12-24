use std::io::Write;
use std::net::TcpListener;
use std::time::Duration;

use super::*;
use crate::models::{Host, Machine, free_ram};
use crate::{Build, client_for, profile_strategy, sampling_for, tool_settings};
use anvil_config::{RouteConfig, StructuredOutput};
use anvil_llm::{CancellationToken, LlmError, Message, Stats, StructuredError};
use sysinfo::System;

pub struct Verified {
    pub config: Config,
    pub path: PathBuf,
    pub summary: String,
}

/// One way to run the model. Setup keeps the first that works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trial {
    /// As your settings file already runs it.
    Yours,
    /// Like this; llama.cpp divides the model between GPU and CPU.
    Automatic(Setting),
    /// Without the GPU: for drivers that can't run it.
    CpuOnly { ctx: u32 },
}

/// Little memory, and nothing a driver might not know.
const SAFE: Setting = Setting {
    ctx: rank::SMALLEST,
    kv: Kv::Full,
    apart: false,
    big_batch: false,
};

/// RAM a model needs when nothing of it goes to the GPU.
fn ram_without_gpu(scan: &Assessment, model: &Local) -> u64 {
    let mut scan = scan.clone();
    scan.vram = 0;
    scan.ram_for(model.bytes, model.about.shape.as_ref(), SAFE)
}

/// What to try, the best first. Not several to keep the fastest: on an RTX 5060
/// Ti they were within 6% of each other, and each has to load the model again.
pub(super) fn trials(
    scan: &Assessment,
    model: &Local,
    purpose: Purpose,
    ahead: Option<&Ahead>,
) -> Vec<Trial> {
    let yours = model.settings.as_ref().and_then(|s| s.ctx_size).is_some();
    let shape = model.about.shape.as_ref();
    let mut setting = scan.plan(model.bytes, shape, purpose).setting;
    // Room for guessing ahead is worth a smaller cache or batch, but not a
    // shorter context, nor a cache in 4 bits.
    if let Some(ahead) = ahead {
        let fits =
            |setting| scan.spare_ram() >= scan.ram_for(model.bytes + ahead.ram, shape, setting);
        let smaller = [
            Setting {
                big_batch: false,
                ..setting
            },
            Setting {
                kv: setting.kv.max(Kv::Q8),
                big_batch: false,
                ..setting
            },
        ];
        if !fits(setting)
            && let Some(smaller) = smaller.into_iter().find(|smaller| fits(*smaller))
        {
            setting = smaller;
        }
    }
    let mut trials = Vec::new();
    if yours {
        trials.push(Trial::Yours);
    }
    trials.push(Trial::Automatic(setting));
    let safe = Setting {
        apart: setting.apart,
        ..SAFE
    };
    if setting != safe {
        trials.push(Trial::Automatic(safe));
    }
    if scan.spare_ram() >= ram_without_gpu(scan, model) {
        trials.push(Trial::CpuOnly {
            ctx: setting.ctx.min(SAFE.ctx),
        });
    }
    trials
}

/// The profile to test, and to save if it passes. `url` comes with the port.
pub(super) fn profile(model: &Local, trial: Trial, purpose: Purpose, ram_needed: u64) -> Profile {
    let mut profile = model.settings.as_deref().cloned().unwrap_or(Profile {
        backend: BackendKind::LlamaServer,
        base_url: String::new(),
        model: String::new(),
        model_path: None,
        chat_template_file: None,
        ctx_size: None,
        gpu_layers: None,
        cache_type_k: None,
        cache_type_v: None,
        experts_in_file: None,
        batch_size: None,
        ubatch_size: None,
        mtp_tokens: None,
        mtp_file: None,
        mmproj_file: None,
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        plan_reasoning_effort: None,
        fix_reasoning_effort: None,
        structured_output: StructuredOutput::Schema,
        min_free_ram_gb: None,
        load_timeout_secs: None,
        from_setup: false,
    });
    profile.model.clone_from(&model.name);
    profile.model_path = Some(model.path.clone());
    // Its maker knows best, if the file says.
    if !model.about.brings_sampling {
        profile.temperature = profile.temperature.or(Some(match purpose {
            Purpose::Chat => 0.6,
            Purpose::Coding => 0.2,
        }));
        profile.top_p = profile.top_p.or(Some(0.9));
    }
    // Thinking comes out of the reply's tokens: leave room for the answer.
    let low = model.about.thinking.levels.iter().any(|word| word == "low");
    if low && profile.reasoning_effort.is_none() {
        profile.reasoning_effort = Some("low".into());
    }
    profile.load_timeout_secs = profile.load_timeout_secs.or(Some(60));
    let (ctx, gpu_layers, tuned) = match trial {
        Trial::Yours => (profile.ctx_size, profile.gpu_layers, None),
        Trial::Automatic(setting) => (Some(setting.ctx), None, Some(setting)),
        Trial::CpuOnly { ctx } => (Some(ctx), Some(0), Some(SAFE)),
    };
    if trial != Trial::Yours {
        let apart = matches!(trial, Trial::Automatic(Setting { apart: true, .. }));
        profile.experts_in_file = apart.then_some(true);
    }
    (profile.ctx_size, profile.gpu_layers) = (ctx, gpu_layers);
    if let Some(setting) = tuned {
        // Tried again once the model runs (`Ahead`).
        (profile.mtp_tokens, profile.mtp_file) = (None, None);
        let kind = setting.kv.cache_type().map(str::to_owned);
        (profile.cache_type_k, profile.cache_type_v) = (kind.clone(), kind);
        let batch = setting.big_batch.then_some(rank::BIG_BATCH);
        (profile.batch_size, profile.ubatch_size) = (batch, batch);
    }
    profile.min_free_ram_gb = Some(rounded_gb(ram_needed));
    profile
}

/// What a model's projector takes beside its file: room for llama.cpp's
/// buffer that turns a picture into tokens.
const SEEING: u64 = GIB / 4;

/// Multi-token prediction: a few small layers guess the next tokens, and the
/// model checks them all at once. The answers stay the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ahead {
    /// The file with those layers, if the model doesn't have them itself.
    pub(super) file: Option<PathBuf>,
    /// The memory that takes.
    pub(super) ram: u64,
}

impl Ahead {
    /// Tokens to guess. With gemma 4 12B on an M3 Pro, in tokens/s for a chat,
    /// code and a story: 19, 19 and 19 without, 29, 33 and 27 with two, 31, 38
    /// and 29 with three, 32, 40 and 29 with four. More guesses are more often
    /// wrong, which costs other computers more. Three is llama.cpp's own choice.
    const TOKENS: u32 = 3;
    /// What it takes beside the file. Measured there: 40 MiB.
    const BESIDE: u64 = GIB / 8;
    /// Faster by less than this isn't worth the memory, and may be chance.
    const WORTH: f64 = 1.1;

    /// None if this model can't, or this llama.cpp.
    pub(super) fn of(prepared: &install::Prepared) -> Option<Self> {
        let built_in = prepared.model.about.shape.is_some_and(|shape| shape.mtp);
        let file = prepared.mtp_file.clone().filter(|_| !built_in);
        if !prepared.runtime.mtp || !(built_in || file.is_some()) {
            return None;
        }
        let bytes = |file: &PathBuf| fs::metadata(file).map_or(0, |file| file.len());
        Some(Self {
            ram: file.as_ref().map_or(0, bytes) + Self::BESIDE,
            file,
        })
    }

    /// The same settings, guessing ahead.
    pub(super) fn added_to(&self, config: &Config) -> Config {
        let mut config = config.clone();
        if let Some(profile) = config.profiles.get_mut(&config.profile) {
            profile.mtp_tokens = Some(Self::TOKENS);
            profile.mtp_file.clone_from(&self.file);
            let more = self.ram as f64 / GIB as f64;
            profile.min_free_ram_gb = profile
                .min_free_ram_gb
                .map(|gb| ((gb + more) * 10.0).ceil() / 10.0);
        }
        config
    }

    pub(super) fn worth_it(without: f64, with: f64) -> bool {
        with >= Self::WORTH * without
    }
}

/// A port for this Anvil's own server, so a test never closes a model someone
/// else has open. Not one the system picks: those come from the range it hands
/// out to any program, so another could have it the next time Anvil starts.
fn free_port() -> Result<u16> {
    (18080..18180)
        .find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .context("No free port for the model's server between 18080 and 18179")
}

/// The settings file with `profile` added for `purpose`.
pub(super) fn configuration(
    root: &Path,
    runtime: &install::Runtime,
    profile: Profile,
    purpose: Purpose,
) -> Result<Config> {
    // A file an update or an edit broke must not stop the setup that would
    // repair it: `save` keeps a copy, and this one starts afresh.
    let mut config = match Config::load(&root.join("anvil.toml")) {
        Ok(config) => config,
        Err(_) => toml::from_str(include_str!("defaults.toml"))?,
    };
    if cfg!(windows) {
        config.tools.shell = vec![
            "powershell.exe".into(),
            "-NoProfile".into(),
            "-Command".into(),
        ];
    } else if cfg!(target_os = "macos") {
        // An app opened from Finder doesn't have your PATH: cargo, node and
        // what Homebrew installs are missing. A login shell sets it up.
        config.tools.shell = vec!["/bin/zsh".into(), "-lc".into()];
    }
    config.sandbox.dir = root.join("sandboxes");
    config.server.binary.clone_from(&runtime.path);
    config.server.extra_args.clone_from(&runtime.options);
    config.server.port = free_port()?;
    config.server.host = "127.0.0.1".into();
    // The other purpose's model may have been deleted since.
    let there = |profile: &Profile| profile.model_path.as_ref().is_none_or(|p| p.is_file());
    config.profiles.retain(|_, profile| there(profile));
    config.profile = purpose.key().into();
    config.profiles.insert(config.profile.clone(), profile);
    let url = format!("http://127.0.0.1:{}/v1", config.server.port);
    for profile in config.profiles.values_mut() {
        profile.base_url.clone_from(&url);
    }
    limits(&mut config);
    Ok(config)
}

/// RAM in GB rounded up to a tenth, so the file is pleasant to read.
pub(super) fn rounded_gb(bytes: u64) -> f64 {
    (bytes as f64 / GIB as f64 * 10.0).ceil() / 10.0
}

/// The limits both models share: the smaller context sets them.
pub(super) fn limits(config: &mut Config) {
    let smallest = config.profiles.values().filter_map(|p| p.ctx_size).min();
    let smallest = smallest.unwrap_or(rank::SMALLEST);
    config.agent.reply_max_tokens = (smallest / 4).clamp(1024, 4096);
    // Past 16K, reading the prompt costs more than the extra history is worth.
    config.context.budget_tokens = smallest
        .saturating_sub(config.agent.reply_max_tokens)
        .min(16384);
    config.context.repo_map_tokens = (config.context.budget_tokens / 8).min(1536);
    config.route = (config.profiles.len() == 2).then(|| RouteConfig {
        everyday: Purpose::Chat.key().into(),
        coding: Purpose::Coding.key().into(),
    });
}

/// Writes the settings file in one step, so a crash leaves the old one whole.
pub(super) fn save(root: &Path, config: &Config) -> Result<PathBuf> {
    let path = root.join("anvil.toml");
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(toml::to_string_pretty(config)?.as_bytes())?;
    file.as_file().sync_all()?;
    Config::load(file.path())?;
    if path.exists() && Config::load(&path).is_err() {
        fs::rename(&path, root.join("anvil.unreadable.toml"))?;
    }
    file.persist(&path)?;
    Ok(path)
}

struct Server(Host);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.stop_started();
    }
}

async fn exercise(config: &Config, purpose: Purpose, cancel: &CancellationToken) -> Result<Stats> {
    let (_, profile) = config.profile(None)?;
    let client = client_for(profile)?;
    // The question goes at its end.
    let chat = crate::conversation_request(profile, config.agent.reply_max_tokens, Vec::new())?;
    let asking = check::Asking {
        chat,
        sampling: sampling_for(profile, None, None, None)?,
        max_tokens: config.agent.reply_max_tokens,
        strategy: profile_strategy(profile),
        tools: tool_settings(&config.tools, Build::Main),
    };
    let fixture = tempfile::tempdir()?;
    check::check(&client, purpose, asking, fixture.path(), cancel).await
}

/// How fast it writes a longer reply, in tokens per second. The answers in
/// `exercise` are too short to tell. None if that can't be measured.
async fn pace(config: &Config, purpose: Purpose, cancel: &CancellationToken) -> Option<f64> {
    const TOKENS: u32 = 200;
    let (_, profile) = config.profile(None).ok()?;
    let question = match purpose {
        Purpose::Chat => "Explain in a few short paragraphs how a refrigerator works.",
        Purpose::Coding => {
            "Write a Python class for a shopping cart: add and remove items, count them, and \
             total their prices. Include type hints and docstrings."
        }
    };
    let request = crate::conversation_request(profile, TOKENS, vec![Message::user(question)]);
    let (client, request) = (client_for(profile).ok()?, request.ok()?);
    let mut ignore = |_| {};
    let reply = anvil_llm::Backend::chat(&client, &request, cancel, &mut ignore);
    let reply = tokio::time::timeout(Duration::from_secs(120), reply).await;
    reply.ok()?.ok()?.stats.tokens_per_second
}

/// The drive couldn't deliver the model in time. Other settings would read the
/// same file again, and that's the last thing a struggling drive needs.
#[derive(Debug, thiserror::Error)]
#[error(
    "{model} wasn't ready after {} seconds, so Anvil stopped loading it. The drive may be \
     busy or slow. Try again in a few minutes, or choose a smaller model.",
    .limit.as_secs()
)]
struct SlowLoad {
    model: String,
    limit: Duration,
}

/// The model runs, but its answers are wrong. Less context won't change that.
#[derive(Debug, thiserror::Error)]
#[error("{0:#}")]
struct WrongAnswers(anyhow::Error);

/// False if the server failed rather than the model.
pub(super) fn answered(error: &anyhow::Error) -> bool {
    let request = error.downcast_ref::<StructuredError>();
    !error.is::<LlmError>() && !matches!(request, Some(StructuredError::Llm(_)))
}

/// Less free memory than this part of it all, and other programs start to
/// stall.
const TIGHT: u64 = 12;

/// Loads the model and tests it. Returns the settings that passed. `timed`:
/// also measures its speed well enough to compare.
async fn run(
    mut config: Config,
    purpose: Purpose,
    timed: bool,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<(Config, Stats)> {
    let server = Server(Host::with_log(
        config.clone(),
        config.sandbox.dir.with_file_name("setup-server.log"),
    ));
    let (_, profile) = config.profile(None)?;
    let limit = profile.load_timeout();
    tokio::time::timeout(limit, server.0.load(&config.profile))
        .await
        .map_err(|_| SlowLoad {
            model: profile.model.clone(),
            limit,
        })?
        .map_err(anyhow::Error::msg)?;
    status(
        match purpose {
            Purpose::Chat => "Checking a chat reply",
            Purpose::Coding => "Testing a read and edit in a temporary project",
        }
        .into(),
    );
    // Models differ in how they're best asked for a tool call, and none is
    // right every time. Another try costs seconds, another load a minute.
    let usual = profile.structured_output;
    let other = match (purpose, usual) {
        (Purpose::Chat, _) => usual,
        (Purpose::Coding, StructuredOutput::Schema) => StructuredOutput::Tools,
        (Purpose::Coding, StructuredOutput::Tools) => StructuredOutput::Schema,
    };
    let mut wrong = anyhow::anyhow!("The model gave no answer");
    for way in [usual, other] {
        if let Some(profile) = config.profiles.get_mut(&config.profile) {
            profile.structured_output = way;
        }
        let check = exercise(&config, purpose, cancel);
        let check = tokio::time::timeout(Duration::from_secs(90), check).await;
        match check.context("Model test timed out")? {
            Ok(mut stats) => {
                let mut sys = System::new()?;
                sys.refresh_memory();
                ensure!(
                    free_ram(&sys) >= (sys.total_memory() / TIGHT).max(GIB),
                    "Too little memory remained during the test"
                );
                if timed {
                    status("Timing a longer reply".into());
                    stats.tokens_per_second = pace(&config, purpose, cancel).await;
                }
                return Ok((config, stats));
            }
            Err(error) if answered(&error) && !cancel.is_cancelled() => wrong = error,
            Err(error) => return Err(error),
        }
    }
    Err(WrongAnswers(wrong).into())
}

/// `scan` as the computer is now. It runs a program, so not on an async thread.
async fn measured_again(scan: &Assessment) -> Result<Assessment> {
    let scan = scan.clone();
    tokio::task::spawn_blocking(move || scan.measured_again()).await?
}

/// One setup at a time, until this is dropped. A program that another thread
/// is starting holds a copy of every open file until it runs, a lock a setup
/// just let go of too: so it tries for a little while before saying another
/// setup is running.
pub(super) async fn lock(root: &Path) -> Result<fs::File> {
    const TRIES: u32 = 20;
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("setup.lock"))?;
    for _ in 1..TRIES {
        if lock.try_lock().is_ok() {
            return Ok(lock);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    lock.try_lock()
        .context("Another Anvil setup is already running")?;
    Ok(lock)
}

/// Downloads a model, and llama.cpp if it's missing, to be tested later: for one
/// that needs other programs closed first. Returns the model's file.
pub async fn download(
    scan: &Assessment,
    candidate: &Candidate,
    cancel: &CancellationToken,
    status: impl Fn(String),
) -> Result<PathBuf> {
    let _lock = lock(&scan.root).await?;
    ensure!(!cancel.is_cancelled(), "Setup cancelled");
    for look in [scan, &measured_again(scan).await?] {
        let obstacle = look.obstacle(candidate);
        if obstacle.is_some_and(|obstacle| obstacle.missing().is_none())
            && let Some(problem) = look.problem(candidate)
        {
            anyhow::bail!("{problem}");
        }
    }
    tokio::select! {
        result = install::prepare(scan, candidate, cancel, &status) => Ok(result?.model.path),
        () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
    }
}

/// Keep partial downloads across retries. Publish the config only after a successful trial.
pub async fn configure(
    scan: &Assessment,
    candidate: &Candidate,
    purpose: Purpose,
    cancel: &CancellationToken,
    status: impl Fn(String),
) -> Result<Verified> {
    let _lock = lock(&scan.root).await?;
    ensure!(!cancel.is_cancelled(), "Setup cancelled");
    // What the window showed first, then how it is now.
    for look in [scan, &measured_again(scan).await?] {
        if let Some(problem) = look.problem(candidate) {
            anyhow::bail!("{problem}");
        }
    }
    let prepared = tokio::select! {
        result = install::prepare(scan,candidate,cancel,&status) => result?,
        () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
    };
    let ahead = Ahead::of(&prepared);
    let install::Prepared {
        runtime,
        model,
        mmproj_file,
        ..
    } = prepared;
    // A download can take an hour: measure again before loading.
    let now = measured_again(scan).await?;
    if let Some(problem) = now.problem(&Candidate::Existing(model.clone())) {
        anyhow::bail!("{problem}");
    }
    let mut failure = String::new();
    let mut answers_wrong = false;
    // The file that lets it see pictures. If the model doesn't load with it,
    // the same way is tried again without: it still reads text.
    let mut sight = mmproj_file;
    let mut sight_lost = false;
    let trials = trials(&now, &model, purpose, ahead.as_ref());
    let mut next = 0;
    while let Some(&trial) = trials.get(next) {
        next += 1;
        if answers_wrong && matches!(trial, Trial::Automatic(_)) {
            continue;
        }
        let seeing = sight.as_ref().map_or(0, |file| {
            fs::metadata(file).map_or(0, |file| file.len()) + SEEING
        });
        let ram = seeing
            + match trial {
                Trial::CpuOnly { .. } => ram_without_gpu(&now, &model),
                Trial::Yours => now.least_ram(&Candidate::Existing(model.clone())),
                Trial::Automatic(setting) => {
                    now.ram_for(model.bytes, model.about.shape.as_ref(), setting)
                }
            };
        // Anvil checks this before every later load, as setup just did.
        let mut profile = profile(&model, trial, purpose, ram + now.reserve());
        if sight.is_some() || sight_lost {
            profile.mmproj_file.clone_from(&sight);
        }
        let ctx = profile.ctx_size.unwrap_or_default();
        // Your own settings may already have it, and then it isn't compared.
        let ahead = ahead
            .as_ref()
            .filter(|_| !matches!(trial, Trial::CpuOnly { .. }) && profile.mtp_tokens.is_none());
        let lacking = ahead.map_or(0, |ahead| (ram + ahead.ram).saturating_sub(now.spare_ram()));
        let ahead = ahead.filter(|_| lacking == 0);
        let config = configuration(&scan.root, &runtime, profile, purpose)?;
        status(match trial {
            Trial::Yours => format!("Loading {} with your settings", model.name),
            Trial::Automatic(Setting { ctx, kv, .. }) => {
                let kept = match kv {
                    Kv::Full => "",
                    Kv::Q8 => ", kept in 8 bits",
                    Kv::Q4 => ", kept in 4 bits",
                };
                format!("Loading {} with a {ctx} token context{kept}", model.name)
            }
            Trial::CpuOnly { .. } => format!("Loading {} without the GPU", model.name),
        });
        let result = tokio::select! {
            result = run(config, purpose, ahead.is_some(), cancel, &status) => result,
            () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
        };
        match result {
            Ok((mut config, mut stats)) => {
                ensure!(!cancel.is_cancelled(), "Setup cancelled");
                // Without MTP, as the tuner estimates it: corrects its later
                // estimates here. A note it couldn't keep changes nothing.
                if let (Some(tokens), Some(speed)) =
                    (stats.generated_tokens, stats.tokens_per_second)
                {
                    let _ = record_speed(&scan.root, &model.path, tokens, speed);
                }
                let mut compared = if lacking > 0 {
                    let mib = lacking.div_ceil(1 << 20);
                    format!(" · MTP could be faster, but needs {mib} MiB more free memory")
                } else {
                    String::new()
                };
                if let (Some(ahead), Some(without)) = (ahead, stats.tokens_per_second) {
                    status(format!(
                        "Trying {} with MTP, for faster replies",
                        model.name
                    ));
                    let with = tokio::select! {
                        result = run(ahead.added_to(&config), purpose, true, cancel, &status) => result,
                        () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
                    };
                    // If it fails, the model still passed without it.
                    match with {
                        Ok((faster, with))
                            if with
                                .tokens_per_second
                                .is_some_and(|with| Ahead::worth_it(without, with)) =>
                        {
                            (config, stats) = (faster, with);
                            compared = format!(" with MTP, {without:.1} without");
                        }
                        Ok(_) => status("MTP isn't faster here".into()),
                        Err(error) => status(format!("MTP doesn't work here: {error:#}")),
                    }
                }
                let path = save(&scan.root, &config)?;
                // It passed after all: setup may choose it again.
                if let Some(file) = candidate.file_name() {
                    let _ = failures::clear(&scan.root, file, purpose);
                }
                let speed = stats
                    .tokens_per_second
                    .map(|s| format!(" · {s:.1} tokens/s{compared}"))
                    .unwrap_or_default();
                let latency = stats
                    .time_to_first_token
                    .map(|t| format!(" · first token in {} ms", t.as_millis()))
                    .unwrap_or_default();
                let sees = if sight.is_some() {
                    " · sees pictures"
                } else {
                    ""
                };
                let summary = format!(
                    "{} passed the {} check · {ctx} token context{speed}{latency}{sees}",
                    model.name,
                    purpose.title().to_lowercase()
                );
                return Ok(Verified {
                    config,
                    path,
                    summary,
                });
            }
            Err(error) if error.is::<SlowLoad>() => return Err(error),
            Err(error) if sight.is_some() => {
                status(format!(
                    "{} doesn't load with its picture file ({error:#}). Trying it without.",
                    model.name
                ));
                (sight, sight_lost) = (None, true);
                next -= 1;
            }
            Err(error) => {
                // Your own settings may have been the reason.
                answers_wrong = trial != Trial::Yours && error.is::<WrongAnswers>();
                failure = format!("{error:#}");
                status(format!("Trial failed: {failure}"));
            }
        }
    }
    let runtime_hint = if scan.selected_runtime(candidate).is_some() {
        " You can also turn off “Use installed llama.cpp” to try Anvil's own copy."
    } else {
        ""
    };
    // Setup won't choose it by itself again, here, with this llama.cpp. A
    // note it couldn't keep changes nothing.
    if let Some(failed) = scan.failure(candidate, purpose) {
        let _ = failures::record(&scan.root, failed);
    }
    Err(ModelFailed {
        failure,
        runtime_hint,
    }
    .into())
}

/// The model was here, and no way of running it passed its check. That's the
/// model's doing, or this computer's with it: another model may well pass. Not
/// for a cancelled setup, a failed download or a slow drive (`SlowLoad`).
#[derive(Debug, thiserror::Error)]
#[error(
    "Model setup failed: {failure}. Try a smaller model or another model for this purpose.\
     {runtime_hint}"
)]
pub struct ModelFailed {
    pub(super) failure: String,
    pub(super) runtime_hint: &'static str,
}

#[cfg(test)]
mod lock_tests {
    use super::lock;

    #[tokio::test]
    async fn a_setup_waits_for_a_lock_let_go_of_a_moment_later() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock(dir.path()).await.unwrap();
        // As a program being started holds it, until it runs.
        let release = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            drop(held);
        });
        assert!(lock(dir.path()).await.is_ok());
        release.await.unwrap();
    }

    #[tokio::test]
    async fn a_second_setup_is_told_another_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let _held = lock(dir.path()).await.unwrap();
        let error = lock(dir.path()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Another Anvil setup is already running"),
            "{error:#}"
        );
    }
}
