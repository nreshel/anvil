//! First launch and Settings use the same hardware assessment, installer and calibration.
mod gguf;
mod install;
mod list;
mod probe;
mod rank;
#[cfg(test)]
mod tests;

use crate::models::free_ram;
use anvil_config::{BackendKind, Config, Profile};
use anyhow::{Context, Result, ensure};
pub use list::Rating;
use list::{Files, List, Model};
pub use probe::{Verified, configure, download};
pub use rank::{Kv, Outlook, Place, Setting};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use sysinfo::{Disks, Gpus, System};
pub const GIB: u64 = 1 << 30;

/// Apple silicon: the GPU uses the same memory as everything else.
const UNIFIED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

/// Bytes per second, where there's too little free memory to measure it.
const SLOW_RAM: f64 = 20e9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    Chat,
    Coding,
}

impl Purpose {
    pub fn title(self) -> &'static str {
        match self {
            Self::Chat => "General chat",
            Self::Coding => "Coding",
        }
    }
    /// The profile setup saves for it.
    pub fn key(self) -> &'static str {
        match self {
            Self::Chat => "local-chat",
            Self::Coding => "local-coding",
        }
    }
}

#[derive(Clone, Deserialize, Debug)]
pub struct Asset {
    pub name: String,
    bytes: u64,
    sha256: String,
    url: String,
}

impl Asset {
    /// The name it has until it's whole. With part of the checksum, so that a
    /// new version of the file doesn't continue an old one's download.
    fn partial(&self) -> String {
        format!("{}.{}.part", self.name, &self.sha256[..8])
    }
    fn remaining(&self, dir: &Path) -> u64 {
        let len = |name: &str| fs::metadata(dir.join(name)).map_or(0, |m| m.len());
        if len(&self.name) == self.bytes {
            return 0;
        }
        let partial = len(&self.partial());
        if partial > self.bytes {
            self.bytes
        } else {
            self.bytes - partial
        }
    }
}

/// A model from the list, at the compression that suits this computer.
#[derive(Clone)]
pub struct Download {
    pub name: String,
    pub quant: String,
    pub license: String,
    /// Where its files are described.
    pub page: String,
    files: Vec<Asset>,
    /// A small extra file that makes its replies faster, if it has one.
    mtp: Option<Asset>,
    shape: gguf::Shape,
    chat: Rating,
    coding: Rating,
}

impl Download {
    fn new(model: &Model, files: &Files) -> Self {
        Self {
            name: model.name.clone(),
            quant: files.quant.clone(),
            license: model.license.clone(),
            page: model.page.clone(),
            files: files.parts.clone(),
            mtp: model.mtp.clone(),
            shape: model.shape,
            chat: model.chat.clone(),
            coding: model.coding.clone(),
        }
    }
    /// Who made the files, such as "unsloth".
    pub fn publisher(&self) -> &str {
        self.page.rsplit('/').nth(1).unwrap_or_default()
    }
    fn rating(&self, purpose: Purpose) -> &Rating {
        match purpose {
            Purpose::Chat => &self.chat,
            Purpose::Coding => &self.coding,
        }
    }
}

/// The llama.cpp that Anvil installs. Reviewed and updated with Anvil, never
/// from outside: this decides which program runs.
#[derive(Deserialize)]
struct Runtimes {
    /// Such as "b13056".
    release: String,
    /// The kinds of model it can run.
    architectures: BTreeSet<String>,
    runtimes: BTreeMap<String, Asset>,
}

#[derive(Debug, Clone)]
pub struct Local {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// The profile that already uses this file, with the settings you chose.
    settings: Option<Box<Profile>>,
    /// What the list has for it, as in `Download`.
    mtp: Option<Asset>,
    about: gguf::About,
}

impl Local {
    fn from_file(path: PathBuf) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let name = path
            .file_stem()
            .context("Choose a model file")?
            .to_string_lossy()
            .into_owned();
        ensure!(
            !name.contains("-of-") || name.contains("-00001-of-"),
            "Select the first model shard"
        );
        let mut magic = [0; 4];
        fs::File::open(&path)?.read_exact(&mut magic)?;
        ensure!(&magic == b"GGUF", "This file is not a GGUF model");
        let mut bytes = path.metadata()?.len();
        if let Some((prefix, count)) = name.rsplit_once("-00001-of-") {
            let count: u32 = count.parse().context("Invalid shard count")?;
            ensure!((1..=1024).contains(&count), "Unsupported shard count");
            for index in 2..=count {
                let shard = path.with_file_name(format!("{prefix}-{index:05}-of-{count:05}.gguf"));
                bytes += shard
                    .metadata()
                    .with_context(|| format!("Missing shard {}", shard.display()))?
                    .len();
            }
        }
        Ok(Self {
            about: gguf::about(&path).unwrap_or_default(),
            name,
            path,
            bytes,
            settings: None,
            mtp: None,
        })
    }
}

#[derive(Clone)]
pub enum Candidate {
    Existing(Local),
    Download(Download),
}
impl Candidate {
    pub fn name(&self) -> &str {
        match self {
            Self::Existing(m) => &m.name,
            Self::Download(m) => &m.name,
        }
    }
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Existing(m) => m.bytes,
            Self::Download(m) => m.files.iter().map(|a| a.bytes).sum(),
        }
    }
    pub fn existing(&self) -> bool {
        matches!(self, Self::Existing(_))
    }
    /// True for a mixture of experts: a token reads only a small part of it, so
    /// it's fast for its size.
    pub fn experts(&self) -> bool {
        self.shape().is_some_and(|shape| shape.expert_share > 0.0)
    }
    /// The file that guesses ahead for it, if that's a file of its own.
    fn mtp_file(&self) -> Option<&Asset> {
        match self {
            Self::Existing(m) => m.mtp.as_ref(),
            Self::Download(m) => m.mtp.as_ref(),
        }
        .filter(|_| !self.shape().is_some_and(|shape| shape.mtp))
    }
    /// True if it can guess several tokens ahead (multi-token prediction).
    pub fn mtp(&self) -> bool {
        self.mtp_file().is_some() || self.shape().is_some_and(|shape| shape.mtp)
    }
    /// True if the file has no chat template, and your settings don't name one.
    /// More free memory wouldn't help then.
    pub fn needs_another_copy(&self) -> bool {
        matches!(self, Self::Existing(model) if model.about.no_template
            && !model.settings.as_ref().is_some_and(|s| s.chat_template_file.is_some()))
    }
}

/// What keeps a model from running here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obstacle {
    /// The file has no chat template (`Candidate::needs_another_copy`).
    Copy,
    /// This much memory, which other programs could free. A model can be
    /// downloaded before they do (`download`).
    Memory(u64),
    /// This much memory, and the apps you have open don't use that much
    /// (`Assessment::closable`). After a restart it might be there.
    Scarce(u64),
    /// More memory than this computer could free.
    TooLarge,
    Disk,
}

impl Obstacle {
    /// The memory a model lacks, if that's all it lacks.
    pub fn missing(self) -> Option<u64> {
        match self {
            Self::Memory(missing) | Self::Scarce(missing) => Some(missing),
            Self::Copy | Self::TooLarge | Self::Disk => None,
        }
    }
}

#[derive(Clone)]
pub struct Assessment {
    pub cpu: String,
    pub gpu: String,
    pub ram: u64,
    pub available: u64,
    /// What the apps you have open use, so closing them would free it. `None`
    /// where Anvil can't tell: then it assumes what's usual.
    pub closable: Option<u64>,
    pub vram: u64,
    /// Bytes per second the GPU reads from its own memory, and the rest of the
    /// computer from RAM.
    gpu_speed: f64,
    ram_speed: f64,
    pub disk: u64,
    pub local: Vec<Local>,
    list: List,
    runtime: Asset,
    pub installed_runtime: Option<PathBuf>,
    /// False if it's older than Anvil's, so it may not know the newest models.
    installed_is_current: bool,
    /// What you chose, if you did.
    pub use_installed_runtime: Option<bool>,
    pub root: PathBuf,
}

pub fn home() -> Result<PathBuf> {
    Ok(std::env::home_dir()
        .context("Home folder unavailable")?
        .join(".anvil")
        .join("model-setup"))
}

pub fn free_disk(path: &Path) -> Result<u64> {
    Disks::new_with_refreshed_list()?
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(|disk| disk.available_space())
        .context("Couldn't measure free space on the model drive")
}

/// A graphics card, and its memory in bytes.
#[derive(Debug, PartialEq)]
struct Graphics {
    name: String,
    free: u64,
    total: u64,
}

/// The GPU with the most free memory of its own.
fn graphics() -> Option<Graphics> {
    // nvidia-smi sees what every program uses. Windows tells a program only
    // what it uses itself, so elsewhere a model another program has open on
    // the GPU goes unnoticed until the trial.
    nvidia().or_else(|| {
        let gpus = Gpus::new_with_refreshed_list().ok()?;
        let gpu = gpus.iter().max_by_key(|gpu| gpu.total_memory())?;
        let free = match (gpu.total_memory(), gpu.used_memory()) {
            (Some(total), Some(used)) => total.saturating_sub(used),
            _ => 0,
        };
        Some(Graphics {
            name: gpu.model().unwrap_or("GPU").to_owned(),
            free,
            total: gpu.total_memory().unwrap_or(0),
        })
    })
}

fn nvidia() -> Option<Graphics> {
    let mut command = std::process::Command::new("nvidia-smi");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .args([
            "--query-gpu=memory.free,memory.total,name",
            "--format=csv,noheader,nounits",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    nvidia_free(&String::from_utf8_lossy(&output.stdout))
}

/// "14577, 16311, NVIDIA GeForce RTX 5060 Ti": MiB free, MiB in all and the
/// name, a line per GPU.
fn nvidia_free(text: &str) -> Option<Graphics> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ',').map(str::trim);
            let mut memory = || Some(parts.next()?.parse::<u64>().ok()? << 20);
            let (free, total) = (memory()?, memory()?);
            Some(Graphics {
                name: parts.next()?.to_owned(),
                free,
                total,
            })
        })
        .max_by_key(|gpu| gpu.free)
}

/// How fast a graphics card reads its memory. No system says, but cards with
/// more memory have faster memory: most read all of it 28 times a second (an
/// RTX 5060 Ti) to 55 times. The low end, so that the estimate is careful.
fn gpu_speed(total: u64) -> f64 {
    28.0 * total.max(GIB) as f64
}

/// How fast this computer reads its RAM, in bytes per second: measured, in
/// about a twentieth of a second.
fn ram_speed() -> f64 {
    /// Larger than the processor's own memory, which is far faster.
    const PIECE: usize = 32 << 20;
    const TIMES: usize = 4;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let start = std::sync::Barrier::new(threads);
    let copy = || {
        let (from, mut to) = (vec![1_u8; PIECE], vec![0_u8; PIECE]);
        start.wait();
        let clock = std::time::Instant::now();
        for _ in 0..TIMES {
            to.copy_from_slice(std::hint::black_box(&from));
            std::hint::black_box(&mut to);
        }
        // Every byte is read and written.
        (2 * TIMES * PIECE) as f64 / clock.elapsed().as_secs_f64().max(1e-6)
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(copy)).collect();
        threads.into_iter().filter_map(|t| t.join().ok()).sum()
    })
}

/// How hard the model in a file can think; `None` if the file can't be read.
pub(crate) fn template_thinking(model: &Path) -> Option<anvil_llm::Thinking> {
    Some(gguf::about(model)?.thinking)
}

/// True if one of `config`'s models is on this computer, with something to
/// run it: whoever opens Anvil then needs no setup.
pub fn has_model(config: &Config) -> bool {
    config
        .profiles
        .values()
        .any(|profile| match profile.backend {
            BackendKind::LlamaServer => {
                profile.model_path.as_ref().is_some_and(|p| p.is_file())
                    && find_runtime(Some(config)).is_some()
            }
            BackendKind::Ollama => {
                let manifests = |dir: PathBuf| ollama_manifests(&dir, &profile.model);
                ollama_dir()
                    .map(manifests)
                    .is_some_and(|files| files.iter().any(|file| file.is_file()))
            }
        })
}

impl Assessment {
    /// `online`: look for a newer model list. Nothing else goes out, and
    /// nothing about this computer does.
    pub fn scan(root: PathBuf, config: Option<&Config>, online: bool) -> Result<Self> {
        let mut system = System::new()?;
        system.refresh_memory();
        system.refresh_cpu_all();
        let cpu = system
            .cpus()
            .first()
            .map_or("CPU", |c| c.brand())
            .to_owned();
        let gpu = graphics();
        let ours: Runtimes = serde_json::from_str(include_str!("runtimes.json"))?;
        let list = list::current(&root, online, &ours.architectures)?;
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => anyhow::bail!("Unsupported processor: {other}"),
        };
        let platform = match std::env::consts::OS {
            "macos" if arch == "arm64" => "macos-arm64-metal".into(),
            "macos" => "macos-x64-cpu".into(),
            "windows" => format!(
                "win-{arch}-{}",
                if gpu.is_some() { "vulkan" } else { "cpu" }
            ),
            other => anyhow::bail!("Model setup is available on Windows and macOS ({other})"),
        };

        let mut local = Vec::new();
        if let Some(config) = config {
            local.extend(configured(config));
        }
        collect_ggufs(&root.join("models"), 0, &mut local);
        for cache in hub_caches() {
            collect_ggufs(&cache, 0, &mut local);
            for repo in entries(&cache) {
                if repo
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("models--"))
                {
                    for snapshot in entries(&repo.join("snapshots")) {
                        collect_ggufs(&snapshot, 1, &mut local);
                    }
                }
            }
        }
        if let Some(dir) = ollama_dir() {
            local.extend(ollama_models(&dir));
        }
        if let Some(user) = std::env::home_dir() {
            // LM Studio stores models under <publisher>/<repository>/<file>.
            for root in [
                user.join(".lmstudio/models"),
                user.join(".cache/lm-studio/models"),
            ] {
                collect_ggufs(&root, 2, &mut local);
            }
        }
        let mut seen = BTreeSet::new();
        local.retain(|m| !m.about.helper && seen.insert(m.path.clone()));
        for model in &mut local {
            list.complete(model);
        }
        let gpu = gpu.unwrap_or_else(|| Graphics {
            name: "No GPU identified".to_owned(),
            free: 0,
            total: 0,
        });
        let installed_runtime = find_runtime(config);
        let ours_is = ours.release.trim_start_matches('b').parse().ok();
        let available = free_ram(&system);
        Ok(Self {
            installed_is_current: installed_runtime
                .as_deref()
                .is_some_and(|server| install::build_of(server) >= ours_is),
            installed_runtime,
            use_installed_runtime: None,
            cpu,
            gpu: gpu.name,
            ram: system.total_memory(),
            available,
            closable: None,
            vram: gpu.free,
            gpu_speed: gpu_speed(gpu.total),
            // Measuring takes half a GiB for a moment.
            ram_speed: if available > 3 * GIB {
                ram_speed()
            } else {
                SLOW_RAM
            },
            disk: free_disk(&root)?,
            runtime: ours
                .runtimes
                .get(&platform)
                .context("No runtime for this platform")?
                .clone(),
            root,
            local,
            list,
        })
    }
    /// A model file you chose, to be set up like any other.
    pub fn model_at(&self, path: PathBuf) -> Result<Candidate> {
        let mut model = Local::from_file(path)?;
        self.list.complete(&mut model);
        Ok(Candidate::Existing(model))
    }

    /// The same computer, measured again: other programs come and go while
    /// you choose, and during a long download.
    pub fn measured_again(mut self) -> Result<Self> {
        let mut system = System::new()?;
        system.refresh_memory();
        self.available = free_ram(&system);
        self.vram = graphics().map_or(0, |gpu| gpu.free);
        self.disk = free_disk(&self.root)?;
        Ok(self)
    }

    /// RAM to keep free, for other programs to grow. A little more than the test
    /// after loading insists on (`probe::TIGHT`).
    fn reserve(&self) -> u64 {
        (self.ram / 10).max(3 * GIB / 2)
    }

    /// RAM a model may use.
    fn spare_ram(&self) -> u64 {
        self.available.saturating_sub(self.reserve())
    }

    /// Graphics memory a model may use, with some left for the screen and
    /// other programs. 0 where the GPU shares the computer's RAM.
    fn spare_vram(&self) -> u64 {
        if UNIFIED {
            0
        } else {
            self.vram.saturating_sub(GIB)
        }
    }

    /// The installed llama.cpp, if this model should run with it. Yours for the
    /// models you have; for a download only if it's as new as Anvil's.
    pub fn selected_runtime(&self, candidate: &Candidate) -> Option<&Path> {
        let usual = candidate.existing() || self.installed_is_current;
        self.installed_runtime
            .as_deref()
            .filter(|_| self.use_installed_runtime.unwrap_or(usual))
    }
    /// The day the list of models was made.
    pub fn list_date(&self) -> &str {
        &self.list.built
    }
    pub fn runtime_release(&self) -> String {
        self.runtime
            .url
            .rsplit_once('/')
            .map_or_else(String::new, |(version, _)| {
                version.replace("/download/", "/tag/")
            })
    }
    pub fn download_bytes(&self, c: &Candidate) -> u64 {
        self.needed_bytes(c) + self.mtp_bytes(c)
    }
    /// The file that makes it faster, unless the disk has no room for that too:
    /// the model runs without it.
    fn mtp_to_get<'a>(&self, c: &'a Candidate) -> Option<&'a Asset> {
        let file = c.mtp_file()?;
        let bytes = file.remaining(&self.root.join("models"));
        (self.disk >= self.needed_bytes(c) + bytes + GIB).then_some(file)
    }
    /// How much of a download that file is.
    pub fn mtp_bytes(&self, c: &Candidate) -> u64 {
        self.mtp_to_get(c)
            .map_or(0, |file| file.remaining(&self.root.join("models")))
    }
    fn needed_bytes(&self, c: &Candidate) -> u64 {
        let runtime = if self.selected_runtime(c).is_some()
            || install::binary(&self.root, &self.runtime).is_some()
        {
            0
        } else {
            self.runtime.remaining(&self.root)
        };
        runtime
            + match c {
                Candidate::Existing(_) => 0,
                Candidate::Download(m) => m
                    .files
                    .iter()
                    .map(|a| a.remaining(&self.root.join("models")))
                    .sum(),
            }
    }
    /// True for a model Anvil downloaded that never passed its test: setup was
    /// left there, most likely for want of memory.
    pub fn unfinished(&self, c: &Candidate) -> bool {
        matches!(c, Candidate::Existing(model)
            if model.settings.is_none() && model.path.starts_with(self.root.join("models")))
    }

    pub fn obstacle(&self, c: &Candidate) -> Option<Obstacle> {
        if c.needs_another_copy() {
            return Some(Obstacle::Copy);
        }
        let needed = self.least_ram(c);
        let missing = needed.saturating_sub(self.spare_ram());
        // Memory comes last: it doesn't keep you from downloading the model.
        if needed > self.most_ram() {
            Some(Obstacle::TooLarge)
        } else if self.disk < self.needed_bytes(c) + GIB {
            Some(Obstacle::Disk)
        } else if self.closable.is_some_and(|apps| missing > apps) {
            Some(Obstacle::Scarce(missing))
        } else if missing > 0 {
            Some(Obstacle::Memory(missing))
        } else {
            None
        }
    }

    pub fn problem(&self, c: &Candidate) -> Option<&'static str> {
        Some(match self.obstacle(c)? {
            Obstacle::Copy => {
                "This file has no chat template, so llama.cpp can't talk to it. Choose another \
                 copy or model."
            }
            Obstacle::Memory(_) => {
                "Too little free memory. Close other apps or choose a smaller model."
            }
            Obstacle::Scarce(_) => {
                "Too little memory, even with your open apps closed. It might fit after a \
                 restart. A smaller model is the safer choice."
            }
            Obstacle::TooLarge => {
                "This model needs more memory than this computer could free. Choose a smaller \
                 one."
            }
            Obstacle::Disk => "Too little free disk space for installation.",
        })
    }
}

/// The models in your settings file, with the settings they run with.
fn configured(config: &Config) -> Vec<Local> {
    let ours = |name: &str| {
        [Purpose::Chat, Purpose::Coding]
            .iter()
            .any(|p| p.key() == name)
    };
    // A file can be in two profiles. Yours come first: the profiles an earlier
    // setup wrote are only measurements, and this setup measures again.
    let (measured, yours): (Vec<_>, Vec<_>) =
        config.profiles.iter().partition(|(name, _)| ours(name));
    yours
        .into_iter()
        .chain(measured)
        .filter(|(_, profile)| profile.backend == BackendKind::LlamaServer)
        .filter_map(|(name, profile)| {
            let mut model = Local::from_file(profile.model_path.clone()?).ok()?;
            model.name.clone_from(&profile.model);
            let mut settings = profile.clone();
            settings.chat_template_file.take_if(|file| !file.is_file());
            if ours(name) {
                settings.ctx_size = None;
                settings.temperature = None;
                settings.top_p = None;
            }
            model.settings = Some(Box::new(settings));
            Some(model)
        })
        .collect()
}

fn find_runtime(config: Option<&Config>) -> Option<PathBuf> {
    let names = if cfg!(windows) {
        ["llama-server.exe", "llama.exe"]
    } else {
        ["llama-server", "llama"]
    };
    let configured = config.map(|c| c.server.binary.clone()).filter(|p| {
        p.is_absolute()
            && p.file_name()
                .is_some_and(|file| names.iter().any(|name| file.eq_ignore_ascii_case(name)))
    });
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .collect();
    // Finder does not inherit the PATH configured in a login shell.
    if cfg!(target_os = "macos") {
        if let Some(user) = std::env::home_dir() {
            dirs.push(user.join(".local/bin"));
        }
        dirs.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
    }
    configured
        .into_iter()
        .chain(
            dirs.into_iter()
                .flat_map(|dir| names.map(|name| dir.join(name))),
        )
        .find(|p| p.is_file())
}

fn hub_caches() -> std::collections::BTreeSet<PathBuf> {
    let env = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    [
        env("LLAMA_CACHE"),
        env("HF_HUB_CACHE"),
        env("HUGGINGFACE_HUB_CACHE"),
        env("HF_HOME").map(|p| p.join("hub")),
        env("XDG_CACHE_HOME").map(|p| p.join("huggingface/hub")),
        std::env::home_dir().map(|p| p.join(".cache/huggingface/hub")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn collect_ggufs(dir: &Path, depth: usize, local: &mut Vec<Local>) {
    for file in entries(dir) {
        if depth > 0 && file.is_dir() {
            collect_ggufs(&file, depth - 1, local);
        } else if file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
            && let Ok(model) = Local::from_file(file)
        {
            let name = model.name.to_ascii_lowercase();
            if !["mmproj", "embedding", "reranker"]
                .iter()
                .any(|tag| name.contains(tag))
                && !list::is_mtp(&name)
            {
                local.push(model);
            }
        }
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect()
}

fn ollama_dir() -> Option<PathBuf> {
    std::env::var_os("OLLAMA_MODELS")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".ollama/models")))
}

/// The folders Ollama describes its models in, and the one in them for those
/// from its own library. Newer versions put a new model only in the first.
const OLLAMA_MANIFESTS: [(&str, &str); 2] = [
    ("manifests-v2", "ollama.com"),
    ("manifests", "registry.ollama.ai"),
];

/// Where Ollama may keep the description of `model` ("gpt-oss:20b", "me/mine").
fn ollama_manifests(dir: &Path, model: &str) -> [PathBuf; 2] {
    let (name, tag) = model.rsplit_once(':').unwrap_or((model, "latest"));
    let owner = if name.contains('/') { "" } else { "library" };
    OLLAMA_MANIFESTS.map(|(folder, registry)| {
        let registry = dir.join(folder).join(registry);
        registry.join(owner).join(name).join(tag)
    })
}

/// Every model Ollama has: <registry>/<owner>/<model>/<tag>.
fn ollama_models(dir: &Path) -> Vec<Local> {
    let inside = |dirs: Vec<PathBuf>| dirs.iter().flat_map(|dir| entries(dir)).collect();
    let mut found: Vec<PathBuf> = OLLAMA_MANIFESTS.map(|(folder, _)| dir.join(folder)).into();
    for _ in 0..4 {
        found = inside(found);
    }
    found
        .iter()
        .filter_map(|manifest| ollama_model(dir, manifest))
        .collect()
}

fn ollama_model(root: &Path, manifest: &Path) -> Option<Local> {
    if !manifest.is_file() || manifest.metadata().ok()?.len() > 256 * 1024 {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&fs::read(manifest).ok()?).ok()?;
    let layer = json["layers"]
        .as_array()?
        .iter()
        .find(|l| l["mediaType"] == "application/vnd.ollama.image.model")?;
    let digest = layer["digest"].as_str()?.strip_prefix("sha256:")?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut m = Local::from_file(root.join("blobs").join(format!("sha256-{digest}"))).ok()?;
    m.name = format!(
        "{}:{} (Ollama)",
        manifest.parent()?.file_name()?.to_str()?,
        manifest.file_name()?.to_str()?
    );
    Some(m)
}
