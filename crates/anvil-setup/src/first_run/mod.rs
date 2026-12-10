//! First launch and Settings use the same hardware assessment, installer and calibration.
mod gguf;
mod install;
mod probe;
#[cfg(test)]
mod tests;

use anvil_config::{BackendKind, Config, Profile};
use anyhow::{Context, Result, ensure};
pub use probe::{Verified, configure};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use sysinfo::{Disks, Gpus, System};
pub const GIB: u64 = 1 << 30;

/// Apple silicon: the GPU uses the same memory as everything else.
const UNIFIED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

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
    fn remaining(&self, dir: &Path) -> u64 {
        let len = |name: &str| fs::metadata(dir.join(name)).map_or(0, |m| m.len());
        if len(&self.name) == self.bytes {
            return 0;
        }
        let partial = len(&format!("{}.part", self.name));
        if partial > self.bytes {
            self.bytes
        } else {
            self.bytes - partial
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct Download {
    pub name: String,
    purpose: Purpose,
    files: Vec<Asset>,
}

#[derive(Deserialize)]
struct Catalog {
    models: Vec<Download>,
    runtimes: BTreeMap<String, Asset>,
}

#[derive(Debug, Clone)]
pub struct Local {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// The profile that already uses this file, with the settings you chose.
    settings: Option<Box<Profile>>,
}

impl Local {
    pub fn from_file(path: PathBuf) -> Result<Self> {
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
            name,
            path,
            bytes,
            settings: None,
        })
    }
}

#[derive(Clone)]
pub enum Candidate {
    Existing(Local),
    Catalog(Download),
}
impl Candidate {
    pub fn name(&self) -> &str {
        match self {
            Self::Existing(m) => &m.name,
            Self::Catalog(m) => &m.name,
        }
    }
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Existing(m) => m.bytes,
            Self::Catalog(m) => m.files.iter().map(|a| a.bytes).sum(),
        }
    }
    pub fn publisher_page(&self) -> Option<String> {
        let Self::Catalog(model) = self else {
            return None;
        };
        let (repo, file) = model.files.first()?.url.split_once("/resolve/")?;
        Some(format!("{repo}/tree/{}", file.split_once('/')?.0))
    }
    pub fn existing(&self) -> bool {
        matches!(self, Self::Existing(_))
    }
}

#[derive(Clone)]
pub struct Assessment {
    pub cpu: String,
    pub gpu: String,
    pub ram: u64,
    pub available: u64,
    pub vram: u64,
    pub disk: u64,
    pub local: Vec<Local>,
    models: Vec<Download>,
    runtime: Asset,
    pub installed_runtime: Option<PathBuf>,
    pub use_installed_runtime: bool,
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

/// The GPU with the most free memory of its own: its name, and the bytes free.
fn graphics() -> Option<(String, u64)> {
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
        Some((gpu.model().unwrap_or("GPU").to_owned(), free))
    })
}

fn nvidia() -> Option<(String, u64)> {
    let mut command = std::process::Command::new("nvidia-smi");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .args([
            "--query-gpu=memory.free,name",
            "--format=csv,noheader,nounits",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    nvidia_free(&String::from_utf8_lossy(&output.stdout))
}

/// "14577, NVIDIA GeForce RTX 5060 Ti": MiB free and the name, a line per GPU.
fn nvidia_free(text: &str) -> Option<(String, u64)> {
    text.lines()
        .filter_map(|line| {
            let (free, name) = line.split_once(',')?;
            let free: u64 = free.trim().parse().ok()?;
            Some((name.trim().to_owned(), free << 20))
        })
        .max_by_key(|(_, free)| *free)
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
                ollama_dir().is_some_and(|dir| ollama_manifest(&dir, &profile.model).is_file())
            }
        })
}

impl Assessment {
    pub fn scan(root: PathBuf, config: Option<&Config>) -> Result<Self> {
        let mut system = System::new()?;
        system.refresh_memory();
        system.refresh_cpu_all();
        let cpu = system
            .cpus()
            .first()
            .map_or("CPU", |c| c.brand())
            .to_owned();
        let gpu = graphics();
        let catalog: Catalog = serde_json::from_str(include_str!("catalog.json"))?;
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
            for registry in entries(&dir.join("manifests")) {
                for owner in entries(&registry) {
                    for model in entries(&owner) {
                        for tag in entries(&model) {
                            if let Some(model) = ollama_model(&dir, &tag) {
                                local.push(model);
                            }
                        }
                    }
                }
            }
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
        let mut seen = std::collections::BTreeSet::new();
        local.retain(|m| seen.insert(m.path.clone()));
        let (gpu, vram) = gpu.unwrap_or_else(|| ("No GPU identified".to_owned(), 0));
        Ok(Self {
            installed_runtime: find_runtime(config),
            use_installed_runtime: true,
            cpu,
            gpu,
            ram: system.total_memory(),
            available: system.available_memory(),
            vram,
            disk: free_disk(&root)?,
            runtime: catalog
                .runtimes
                .get(&platform)
                .context("No runtime for this platform")?
                .clone(),
            root,
            local,
            models: catalog.models,
        })
    }
    /// The same computer, measured again: other programs come and go while
    /// you choose, and during a long download.
    fn measured_again(mut self) -> Result<Self> {
        let mut system = System::new()?;
        system.refresh_memory();
        self.available = system.available_memory();
        self.vram = graphics().map_or(0, |(_, free)| free);
        self.disk = free_disk(&self.root)?;
        Ok(self)
    }

    /// RAM a model may use, with some left for the rest of the computer.
    fn spare_ram(&self) -> u64 {
        self.available.saturating_sub((self.ram / 5).max(2 * GIB))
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

    /// RAM a model of this size needs: the weights that don't fit on the GPU,
    /// and some to work with.
    fn ram_for(&self, bytes: u64) -> u64 {
        bytes.saturating_sub(self.spare_vram()) + GIB
    }

    pub fn choices(&self, purpose: Purpose) -> Vec<Candidate> {
        let mut choices: Vec<_> = self
            .local
            .iter()
            .cloned()
            .map(Candidate::Existing)
            .collect();
        choices.extend(
            self.models
                .iter()
                .filter(|m| m.purpose == purpose)
                .cloned()
                .map(Candidate::Catalog),
        );
        // Prefer a suitable installed model, then the largest that fits comfortably on the accelerator.
        choices.sort_by_key(|c| {
            let fast = if UNIFIED {
                self.available / 2
            } else {
                self.spare_vram()
            };
            let name = c.name().to_ascii_lowercase();
            let coding_model = name.contains("coder") || name.contains("coding");
            let general_model = name.contains("instruct") || name.contains("chat");
            let specialty = match purpose {
                Purpose::Chat => coding_model,
                Purpose::Coding => general_model && !coding_model,
            };
            (
                self.problem(c).is_some(),
                c.bytes() > fast.max(2 * GIB),
                specialty,
                !c.existing(),
                std::cmp::Reverse(c.bytes()),
            )
        });
        choices
    }
    pub fn selected_runtime(&self) -> Option<&Path> {
        self.installed_runtime
            .as_deref()
            .filter(|_| self.use_installed_runtime)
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
        let runtime = if self.selected_runtime().is_some()
            || install::binary(&self.root, &self.runtime).is_some()
        {
            0
        } else {
            self.runtime.remaining(&self.root)
        };
        runtime
            + match c {
                Candidate::Existing(_) => 0,
                Candidate::Catalog(m) => m
                    .files
                    .iter()
                    .map(|a| a.remaining(&self.root.join("models")))
                    .sum(),
            }
    }
    /// Where a model would run here, which decides how fast it is.
    pub fn fit(&self, c: &Candidate) -> &'static str {
        if UNIFIED {
            "runs on the GPU"
        } else if c.bytes() <= self.spare_vram() {
            "fits on the GPU"
        } else if self.vram > 2 * GIB {
            "shared by GPU and CPU, so slower"
        } else {
            "runs on the CPU, so slower"
        }
    }
    pub fn problem(&self, c: &Candidate) -> Option<&'static str> {
        if self.spare_ram() < self.ram_for(c.bytes()) {
            Some("Too little free memory. Close other apps or choose a smaller model.")
        } else if self.disk < self.download_bytes(c) + GIB {
            Some("Too little free disk space for installation.")
        } else {
            None
        }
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

/// Where Ollama keeps the description of `model` ("gpt-oss:20b", "me/mine").
fn ollama_manifest(dir: &Path, model: &str) -> PathBuf {
    let (name, tag) = model.rsplit_once(':').unwrap_or((model, "latest"));
    let owner = if name.contains('/') { "" } else { "library" };
    let registry = dir.join("manifests/registry.ollama.ai");
    registry.join(owner).join(name).join(tag)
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
