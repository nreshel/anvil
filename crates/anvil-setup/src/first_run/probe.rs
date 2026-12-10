use std::io::Write;
use std::net::TcpListener;
use std::time::Duration;

use super::*;
use crate::models::{Host, Machine};
use crate::{Build, client_for, profile_strategy, sampling_for, tool_settings};
use anvil_agent::Action;
use anvil_config::{RouteConfig, StructuredOutput};
use anvil_llm::{CancellationToken, ChatRequest, Message, Stats, chat_json};
use anvil_tools::{ToolCall, Toolbox};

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
    /// With this much context; llama.cpp divides the model between GPU and CPU.
    Automatic { ctx: u32 },
    /// Without the GPU: for drivers that can't run it.
    CpuOnly { ctx: u32 },
}

/// The smallest context that leaves a chat or a task some room.
const SMALLEST: u32 = 4096;
/// What a coding task needs: the prompt, a file or two, and the reply.
const USEFUL: u32 = 8192;

/// What to try, the best first.
pub(super) fn trials(scan: &Assessment, model: &Local) -> Vec<Trial> {
    let yours = model.settings.as_ref().and_then(|s| s.ctx_size).is_some();
    let ctx = context_for(scan, model);
    let mut trials = Vec::new();
    if yours {
        trials.push(Trial::Yours);
    }
    trials.push(Trial::Automatic { ctx });
    if ctx > SMALLEST {
        trials.push(Trial::Automatic { ctx: SMALLEST });
    }
    if scan.spare_ram() >= model.bytes + GIB {
        trials.push(Trial::CpuOnly {
            ctx: ctx.min(SMALLEST),
        });
    }
    trials
}

/// The longest useful context whose cache fits beside the weights.
fn context_for(scan: &Assessment, model: &Local) -> u32 {
    /// Scratch space for the model's calculations.
    const WORKSPACE: u64 = GIB / 2;
    let shape = gguf::shape(&model.path);
    let cache = |ctx: u32| shape.map(|shape| shape.cache_per_token * u64::from(ctx));
    let on_gpu = model.bytes <= scan.spare_vram();
    // What's left once the weights are loaded, where they are loaded.
    let room = if on_gpu {
        scan.spare_vram() - model.bytes
    } else {
        let in_ram = model.bytes.saturating_sub(scan.spare_vram());
        scan.spare_ram().saturating_sub(in_ram)
    };
    let room = room.saturating_sub(WORKSPACE);
    let fits = |ctx: u32| cache(ctx).is_some_and(|cache| cache <= room);
    let ctx = if (on_gpu || UNIFIED) && fits(32768) {
        32768
    } else if (on_gpu || UNIFIED) && fits(16384) {
        16384
    } else if on_gpu || shape.is_none() || fits(USEFUL) {
        // On a full GPU, llama.cpp moves a layer to the CPU to make room. On a
        // CPU, a longer prompt would take minutes to read.
        USEFUL
    } else {
        SMALLEST
    };
    let trained = shape.and_then(|shape| shape.trained_context);
    ctx.min(trained.unwrap_or(u32::MAX))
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
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        plan_reasoning_effort: None,
        fix_reasoning_effort: None,
        structured_output: StructuredOutput::Schema,
        min_free_ram_gb: None,
        load_timeout_secs: None,
    });
    profile.model.clone_from(&model.name);
    profile.model_path = Some(model.path.clone());
    profile.temperature = profile.temperature.or(Some(match purpose {
        Purpose::Chat => 0.6,
        Purpose::Coding => 0.2,
    }));
    profile.top_p = profile.top_p.or(Some(0.9));
    profile.load_timeout_secs = profile.load_timeout_secs.or(Some(60));
    if let Trial::Automatic { ctx } | Trial::CpuOnly { ctx } = trial {
        profile.ctx_size = Some(ctx);
        profile.gpu_layers = matches!(trial, Trial::CpuOnly { .. }).then_some(0);
        profile.cache_type_k = None;
        profile.cache_type_v = None;
    }
    // Rounded up to a tenth, so the file is pleasant to read.
    profile.min_free_ram_gb = Some((ram_needed as f64 / GIB as f64 * 10.0).ceil() / 10.0);
    profile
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
    bin: &Path,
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
    }
    config.sandbox.dir = root.join("sandboxes");
    config.server.binary = bin.into();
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
    // Both models share these limits, so the smaller context sets them.
    let smallest = config.profiles.values().filter_map(|p| p.ctx_size).min();
    let smallest = smallest.unwrap_or(SMALLEST);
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
    Ok(config)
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
    if purpose == Purpose::Chat {
        let request = crate::conversation_request(
            profile,
            config.agent.reply_max_tokens,
            vec![Message::user(
                "What color is the clear daytime sky on Earth? Answer in one word.",
            )],
        )?;
        let reply = anvil_llm::Backend::chat(&client, &request, cancel, &mut |_| {}).await?;
        ensure!(
            reply.content.to_lowercase().contains("blue"),
            "The model did not answer a simple question correctly"
        );
        return Ok(reply.stats);
    }
    let fixture = tempfile::tempdir()?;
    let toolbox = Toolbox::new(fixture.path(), tool_settings(&config.tools, Build::Main))?;
    let path = fixture.path().join("sum.py");
    fs::write(&path, "def add(a, b):\n    return a - b\n")?;
    let mut request = ChatRequest {
        messages: vec![
            Message::system("Use exactly one Anvil tool per reply."),
            Message::user("Read sum.py using read_file so you can fix the addition bug."),
        ],
        sampling: sampling_for(profile, None, None, None)?,
        // Reasoning counts too, so a short limit would fail a good model.
        max_tokens: Some(config.agent.reply_max_tokens),
        ..Default::default()
    };
    let strategy = profile_strategy(profile);
    let read = chat_json::<Action, _>(&client, &request, strategy, cancel, &mut |_| {}).await?;
    let Action::Tool(call @ ToolCall::ReadFile { .. }) = read.value else {
        anyhow::bail!("Coding check: model did not choose read_file");
    };
    ensure!(
        matches!(&call, ToolCall::ReadFile{path,..} if path=="sum.py"),
        "Coding check: wrong file"
    );
    let output = toolbox.run(&call, cancel).await?;
    request.messages.push(Message::assistant(read.json));
    request.messages.push(Message::user(format!("Tool result:\n{}\nUse edit on sum.py to replace a - b with a + b. Preserve the rest of the file.",output.text)));
    let edit = chat_json::<Action, _>(&client, &request, strategy, cancel, &mut |_| {}).await?;
    let Action::Tool(call @ ToolCall::Edit { .. }) = edit.value else {
        anyhow::bail!("Coding check: model did not choose edit");
    };
    ensure!(
        matches!(&call, ToolCall::Edit{path,..} if path=="sum.py"),
        "Coding check: wrong edit target"
    );
    toolbox.run(&call, cancel).await?;
    ensure!(
        fs::read_to_string(path)?.trim_end() == "def add(a, b):\n    return a + b",
        "Coding check: edit did not pass the fixture check"
    );
    Ok(edit.response.stats)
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

async fn run(
    config: &Config,
    purpose: Purpose,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<Stats> {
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
    let stats = tokio::time::timeout(Duration::from_secs(90), exercise(config, purpose, cancel))
        .await
        .context("Model test timed out")??;
    let mut sys = System::new()?;
    sys.refresh_memory();
    ensure!(
        sys.available_memory() >= (sys.total_memory() / 12).max(GIB),
        "Too little memory remained during the test"
    );
    Ok(stats)
}

/// `scan` as the computer is now. It runs a program, so not on an async thread.
async fn measured_again(scan: &Assessment) -> Result<Assessment> {
    let scan = scan.clone();
    tokio::task::spawn_blocking(move || scan.measured_again()).await?
}

/// Keep partial downloads across retries. Publish the config only after a successful trial.
pub async fn configure(
    scan: &Assessment,
    candidate: &Candidate,
    purpose: Purpose,
    cancel: &CancellationToken,
    status: impl Fn(String),
) -> Result<Verified> {
    fs::create_dir_all(&scan.root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(scan.root.join("setup.lock"))?;
    lock.try_lock()
        .context("Another Anvil setup is already running")?;
    ensure!(!cancel.is_cancelled(), "Setup cancelled");
    // What the window showed first, then how it is now.
    for look in [scan, &measured_again(scan).await?] {
        if let Some(problem) = look.problem(candidate) {
            anyhow::bail!("{problem}");
        }
    }
    let (binary, model) = tokio::select! {
        result = install::prepare(scan,candidate,cancel,&status) => result?,
        () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
    };
    // A download can take an hour: measure again before loading.
    let now = measured_again(scan).await?;
    ensure!(
        now.spare_ram() >= now.ram_for(model.bytes),
        "Free memory changed during installation. Close other apps and retry."
    );
    let mut failure = String::new();
    for trial in trials(&now, &model) {
        let ram = match trial {
            Trial::CpuOnly { .. } => model.bytes + GIB,
            Trial::Yours | Trial::Automatic { .. } => now.ram_for(model.bytes),
        };
        let profile = profile(&model, trial, purpose, ram);
        let ctx = profile.ctx_size.unwrap_or_default();
        let config = configuration(&scan.root, &binary, profile, purpose)?;
        status(match trial {
            Trial::Yours => format!("Loading {} with your settings", model.name),
            Trial::Automatic { ctx } => {
                format!("Loading {} with a {ctx} token context", model.name)
            }
            Trial::CpuOnly { .. } => format!("Loading {} without the GPU", model.name),
        });
        let result = tokio::select! {
            result = run(&config,purpose,cancel,&status) => result,
            () = cancel.cancelled() => anyhow::bail!("Setup cancelled"),
        };
        match result {
            Ok(stats) => {
                ensure!(!cancel.is_cancelled(), "Setup cancelled");
                let path = save(&scan.root, &config)?;
                let speed = stats
                    .tokens_per_second
                    .map(|s| format!(" · {s:.1} tokens/s"))
                    .unwrap_or_default();
                let latency = stats
                    .time_to_first_token
                    .map(|t| format!(" · first token in {} ms", t.as_millis()))
                    .unwrap_or_default();
                let summary = format!(
                    "{} passed the {} check · {ctx} token context{speed}{latency}",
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
            Err(error) => {
                failure = format!("{error:#}");
                status(format!("Trial failed: {failure}"));
            }
        }
    }
    let runtime_hint = if scan.selected_runtime().is_some() {
        " You can also turn off “Use installed llama.cpp” to try the catalog runtime."
    } else {
        ""
    };
    anyhow::bail!(
        "Model setup failed: {failure}. Try a smaller model or another model for this purpose.{runtime_hint}"
    )
}
