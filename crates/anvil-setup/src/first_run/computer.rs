//! What setup finds out about a computer: its memory, its graphics card, the
//! llama.cpp and the models already on it. A phone tells its own (`Device`).

use super::*;
use crate::models::free_ram;
use sysinfo::{Disks, Gpus, System};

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

/// Which of `runtimes.json`'s builds of llama.cpp runs here.
pub(super) fn platform(gpu: bool) -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => anyhow::bail!("Unsupported processor: {other}"),
    };
    Ok(match std::env::consts::OS {
        "macos" if arch == "arm64" => "macos-arm64-metal".into(),
        "macos" => "macos-x64-cpu".into(),
        "windows" => format!("win-{arch}-{}", if gpu { "vulkan" } else { "cpu" }),
        other => anyhow::bail!("Model setup is available on Windows and macOS ({other})"),
    })
}

/// A graphics card, and its memory in bytes.
#[derive(Debug, PartialEq)]
pub(super) struct Graphics {
    pub(super) name: String,
    pub(super) free: u64,
    pub(super) total: u64,
}

/// The GPU with the most free memory of its own.
pub(super) fn graphics() -> Option<Graphics> {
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

pub(super) fn nvidia() -> Option<Graphics> {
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
pub(super) fn nvidia_free(text: &str) -> Option<Graphics> {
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
pub(super) fn gpu_speed(total: u64) -> f64 {
    28.0 * total.max(GIB) as f64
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
        let platform = platform(gpu.is_some())?;

        let mut local = on_disk(&root, config);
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
        let mut scan = Self {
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
            measured: BTreeMap::new(),
            correction: 1.0,
            measured_overhead: None,
            failed: failures::read(&root),
            engine: String::new(),
            disk: free_disk(&root)?,
            runtime: Some(
                ours.runtimes
                    .get(&platform)
                    .context("No runtime for this platform")?
                    .clone(),
            ),
            root,
            local,
            list,
            phone: false,
        };
        scan.calibrate();
        Ok(scan)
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
}

/// The models on this computer: yours in your settings file, Anvil's, and
/// those of Hugging Face, Ollama and LM Studio. Each file once, the first
/// time it's found.
pub(super) fn on_disk(root: &Path, config: Option<&Config>) -> Vec<Local> {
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
    for root in lm_studio() {
        // LM Studio stores models under <publisher>/<repository>/<file>.
        collect_ggufs(&root, 2, &mut local);
    }
    let mut seen = BTreeSet::new();
    local.retain(|m| !m.about.helper && seen.insert(m.path.clone()));
    local
}

/// Where LM Studio keeps its models.
pub(super) fn lm_studio() -> Vec<PathBuf> {
    std::env::home_dir().map_or_else(Vec::new, |user| {
        vec![
            user.join(".lmstudio/models"),
            user.join(".cache/lm-studio/models"),
        ]
    })
}

/// The models in your settings file, with the settings they run with.
pub(super) fn configured(config: &Config) -> Vec<Local> {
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

pub(super) fn find_runtime(config: Option<&Config>) -> Option<PathBuf> {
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

pub(super) fn hub_caches() -> std::collections::BTreeSet<PathBuf> {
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

pub(super) fn ollama_dir() -> Option<PathBuf> {
    std::env::var_os("OLLAMA_MODELS")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".ollama/models")))
}

/// The folders Ollama describes its models in, and the one in them for those
/// from its own library. Newer versions put a new model only in the first.
pub(super) const OLLAMA_MANIFESTS: [(&str, &str); 2] = [
    ("manifests-v2", "ollama.com"),
    ("manifests", "registry.ollama.ai"),
];

/// Where Ollama may keep the description of `model` ("gpt-oss:20b", "me/mine").
pub(super) fn ollama_manifests(dir: &Path, model: &str) -> [PathBuf; 2] {
    let (name, tag) = model.rsplit_once(':').unwrap_or((model, "latest"));
    let owner = if name.contains('/') { "" } else { "library" };
    OLLAMA_MANIFESTS.map(|(folder, registry)| {
        let registry = dir.join(folder).join(registry);
        registry.join(owner).join(name).join(tag)
    })
}

/// Every model Ollama has: <registry>/<owner>/<model>/<tag>.
pub(super) fn ollama_models(dir: &Path) -> Vec<Local> {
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

pub(super) fn ollama_model(root: &Path, manifest: &Path) -> Option<Local> {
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
