//! First launch and Settings use the same hardware assessment, installer and calibration.
//!
//! On a computer, `Assessment::scan` finds out what it has, and llama-server runs
//! the model (`install`, `probe`). A phone tells its own (`Assessment::device`),
//! and its app runs the model itself: only the list and the tuner are shared.
pub mod check;
#[cfg(feature = "desktop")]
mod computer;
#[cfg(test)]
mod device_tests;
mod failures;
mod footprints;
mod gguf;
#[cfg(feature = "desktop")]
mod install;
mod kept;
mod list;
#[cfg(feature = "desktop")]
mod natural;
mod news;
#[cfg(feature = "desktop")]
mod probe;
mod rank;
#[cfg(feature = "desktop")]
mod speech;
mod speeds;
#[cfg(test)]
#[cfg(feature = "desktop")]
mod tests;
#[cfg(feature = "desktop")]
mod tuning;

use anvil_config::Profile;
#[cfg(feature = "desktop")]
use anvil_config::{BackendKind, Config};
use anyhow::{Context, Result, ensure};
#[cfg(feature = "desktop")]
pub use computer::{free_disk, has_model, home};
pub use failures::note_check;
pub use footprints::record_footprint;
#[cfg(feature = "desktop")]
pub use kept::{Found, elsewhere};
pub use kept::{Kept, KeptKind, delete_kept, kept};
use list::{Files, List, Model};
pub use list::{LIST_URL, Rating, check_list};
#[cfg(feature = "desktop")]
pub use natural::Natural;
pub use news::Update;
#[cfg(feature = "desktop")]
pub use probe::{ModelFailed, Verified, configure, download};
pub use rank::{Kv, Outlook, Place, Setting};
use serde::{Deserialize, Serialize};
#[cfg(feature = "desktop")]
pub use speech::{Listener, Speech};
pub use speeds::{FEWEST_TOKENS, record_speed};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(feature = "desktop")]
pub use tuning::{Estimate, setting_of, tune};
pub const GIB: u64 = 1 << 30;

/// Apple silicon, and phones: the GPU uses the same memory as everything else.
const UNIFIED: bool = cfg!(any(
    all(target_os = "macos", target_arch = "aarch64"),
    target_os = "ios",
    target_os = "android"
));

/// Bytes per second, where there's too little free memory to measure it.
const SLOW_RAM: f64 = 20e9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Where to download it from.
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    /// Its checksum, in hex: a download that doesn't have it is no good.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The name it has until it's whole. With part of the checksum, so that a
    /// new version of the file doesn't continue an old one's download.
    pub fn partial(&self) -> String {
        format!("{}.{}.part", self.name, &self.sha256[..8])
    }
    pub fn remaining(&self, dir: &Path) -> u64 {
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
    /// The file that lets it see pictures, if it can.
    mmproj: Option<Asset>,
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
            mmproj: model.mmproj.clone(),
            shape: model.shape,
            chat: model.chat.clone(),
            coding: model.coding.clone(),
        }
    }
    /// The files to download, the first of them the one to load.
    pub fn files(&self) -> &[Asset] {
        &self.files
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
#[cfg(any(test, feature = "desktop"))]
#[cfg_attr(
    not(feature = "desktop"),
    allow(dead_code, reason = "tests read the kinds")
)]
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
    mmproj: Option<Asset>,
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
            mmproj: None,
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
    /// The name of its file (of a model in parts, the first): the same before
    /// the download and after it.
    pub fn file_name(&self) -> Option<&str> {
        match self {
            Self::Existing(m) => m.path.file_name()?.to_str(),
            Self::Download(m) => m.files.first().map(|file| file.name.as_str()),
        }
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
    /// The file that lets it see pictures, if it can.
    pub fn mmproj_file(&self) -> Option<&Asset> {
        match self {
            Self::Existing(m) => m.mmproj.as_ref(),
            Self::Download(m) => m.mmproj.as_ref(),
        }
    }
    /// True if it can see pictures, with the file the list has for it.
    pub fn sees(&self) -> bool {
        self.mmproj_file().is_some()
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
    /// What models usually did here, by file name (`speeds`).
    measured: BTreeMap<String, f64>,
    /// How much faster than estimated other models ran here.
    correction: f64,
    /// What llama.cpp took beside the model and its cache, as a phone
    /// measured it (`footprints`). None: not measured, so `overhead` assumes.
    measured_overhead: Option<u64>,
    /// The models that failed their check here (`failures`).
    failed: Vec<failures::Failure>,
    /// A phone's llama.cpp, which is in its app (`Device::engine`).
    engine: String,
    pub disk: u64,
    pub local: Vec<Local>,
    list: List,
    /// The llama.cpp to install. None on a phone, whose app has it built in.
    runtime: Option<Asset>,
    pub installed_runtime: Option<PathBuf>,
    /// False if it's older than Anvil's, so it may not know the newest models.
    installed_is_current: bool,
    /// What you chose, if you did.
    pub use_installed_runtime: Option<bool>,
    pub root: PathBuf,
    /// A phone or tablet (`Device`).
    pub phone: bool,
}

/// A phone or tablet, as its app sees it.
#[derive(Debug, Clone)]
pub struct Device {
    /// Such as "iPhone 16 Pro".
    pub name: String,
    /// Such as "Apple A18 Pro".
    pub chip: String,
    pub ram: u64,
    /// What the system still lets the app take: on iOS,
    /// `os_proc_available_memory`. The system ends an app that takes more, so
    /// this is all a model gets, however many other apps are closed.
    pub available: u64,
    /// Free space where models are kept.
    pub disk: u64,
    /// The llama.cpp built into the app, such as its version and build: a
    /// model that failed setup's check may pass with another (`failures`).
    pub engine: String,
    /// How fast it reads its memory, in bytes per second, if the app knows.
    /// Otherwise measured.
    pub memory_speed: Option<f64>,
}

/// How fast this computer reads its RAM, in bytes per second: measured, in
/// about a twentieth of a second.
pub fn ram_speed() -> f64 {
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
#[cfg(feature = "desktop")]
pub(crate) fn template_thinking(model: &Path) -> Option<anvil_llm::Thinking> {
    Some(gguf::about(model)?.thinking)
}

impl Assessment {
    /// A phone or tablet. `root` is where the app keeps the list and models
    /// (`models` in it), `list` a newer list than the one built in, if the app
    /// downloaded one (`LIST_URL`), and `runnable` the kinds of model its
    /// llama.cpp can run.
    pub fn device(
        device: Device,
        root: PathBuf,
        list: Option<&[u8]>,
        runnable: &BTreeSet<String>,
    ) -> Result<Self> {
        let list = list::newest(list, runnable)?;
        let mut local = Vec::new();
        collect_ggufs(&root.join("models"), 0, &mut local);
        local.retain(|model| !model.about.helper);
        for model in &mut local {
            list.complete(model);
        }
        // Measuring takes half a GiB for a moment.
        let ram_speed = device.memory_speed.unwrap_or_else(|| {
            if device.available > 3 * GIB {
                ram_speed()
            } else {
                SLOW_RAM
            }
        });
        let mut scan = Self {
            cpu: device.chip,
            gpu: device.name,
            ram: device.ram,
            available: device.available,
            // Closing other apps gives this one no more.
            closable: Some(0),
            vram: 0,
            gpu_speed: ram_speed,
            ram_speed,
            measured: BTreeMap::new(),
            correction: 1.0,
            measured_overhead: None,
            failed: failures::read(&root),
            engine: device.engine,
            disk: device.disk,
            local,
            list,
            runtime: None,
            installed_runtime: None,
            installed_is_current: false,
            use_installed_runtime: None,
            root,
            phone: true,
        };
        scan.calibrate();
        Ok(scan)
    }

    /// A model file you chose, to be set up like any other.
    pub fn model_at(&self, path: PathBuf) -> Result<Candidate> {
        let mut model = Local::from_file(path)?;
        self.list.complete(&mut model);
        Ok(Candidate::Existing(model))
    }

    /// RAM to keep free, for other programs to grow. A little more than the test
    /// after loading insists on (`probe::TIGHT`). On a phone, for the app itself.
    pub(super) fn reserve(&self) -> u64 {
        if self.phone {
            GIB / 2
        } else {
            (self.ram / 10).max(3 * GIB / 2)
        }
    }

    /// True where the GPU shares the memory of everything else.
    pub(super) fn unified(&self) -> bool {
        UNIFIED || self.phone
    }

    /// RAM a model may use.
    pub(super) fn spare_ram(&self) -> u64 {
        self.available.saturating_sub(self.reserve())
    }

    /// Graphics memory a model may use, with some left for the screen and
    /// other programs. 0 where the GPU shares the computer's RAM.
    pub(super) fn spare_vram(&self) -> u64 {
        if self.unified() {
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
            .as_ref()
            .and_then(|runtime| runtime.url.rsplit_once('/'))
            .map_or_else(String::new, |(version, _)| {
                version.replace("/download/", "/tag/")
            })
    }
    pub fn download_bytes(&self, c: &Candidate) -> u64 {
        self.needed_bytes(c) + self.mtp_bytes(c) + self.mmproj_bytes(c)
    }
    /// The file that lets it see pictures, unless the disk has no room for that
    /// too: the model reads text without it.
    pub fn mmproj_to_get<'a>(&self, c: &'a Candidate) -> Option<&'a Asset> {
        let file = c.mmproj_file()?;
        let bytes = file.remaining(&self.root.join("models"));
        (self.disk >= self.needed_bytes(c) + bytes + GIB).then_some(file)
    }
    /// How much of a download that file is.
    pub fn mmproj_bytes(&self, c: &Candidate) -> u64 {
        self.mmproj_to_get(c)
            .map_or(0, |file| file.remaining(&self.root.join("models")))
    }
    /// The file that makes it faster, unless the disk has no room for that too:
    /// the model runs without it. A phone's app doesn't use it.
    fn mtp_to_get<'a>(&self, c: &'a Candidate) -> Option<&'a Asset> {
        let file = c.mtp_file().filter(|_| !self.phone)?;
        let bytes = file.remaining(&self.root.join("models"));
        (self.disk >= self.needed_bytes(c) + bytes + GIB).then_some(file)
    }
    /// How much of a download that file is.
    pub fn mtp_bytes(&self, c: &Candidate) -> u64 {
        self.mtp_to_get(c)
            .map_or(0, |file| file.remaining(&self.root.join("models")))
    }
    fn needed_bytes(&self, c: &Candidate) -> u64 {
        self.runtime_bytes(c)
            + match c {
                Candidate::Existing(_) => 0,
                Candidate::Download(m) => m
                    .files
                    .iter()
                    .map(|a| a.remaining(&self.root.join("models")))
                    .sum(),
            }
    }
    /// What's left to download of llama.cpp, if this model needs it.
    #[cfg(feature = "desktop")]
    fn runtime_bytes(&self, c: &Candidate) -> u64 {
        match &self.runtime {
            Some(runtime)
                if self.selected_runtime(c).is_none()
                    && install::binary(&self.root, runtime).is_none() =>
            {
                runtime.remaining(&self.root)
            }
            _ => 0,
        }
    }
    #[cfg(not(feature = "desktop"))]
    fn runtime_bytes(&self, _: &Candidate) -> u64 {
        0
    }

    /// True for a model Anvil downloaded that never passed its test: setup was
    /// left there, most likely for want of memory.
    /// The llama.cpp that runs this model: the one you installed, or Anvil's.
    fn runtime_for(&self, c: &Candidate) -> String {
        match (self.selected_runtime(c), &self.runtime) {
            (Some(path), _) => path.display().to_string(),
            (None, Some(ours)) => ours.name.clone(),
            (None, None) => self.engine.clone(),
        }
    }
    /// True if the model failed its check here for `purpose`, with the same
    /// llama.cpp. Setup then doesn't choose it by itself.
    pub fn failed(&self, c: &Candidate, purpose: Purpose) -> bool {
        let Some(file) = c.file_name() else {
            return false;
        };
        let runtime = self.runtime_for(c);
        let same =
            |f: &failures::Failure| f.file == file && f.purpose == purpose && f.runtime == runtime;
        self.failed.iter().any(same)
    }
    /// How a failure of this model is kept, if it has a file.
    fn failure(&self, c: &Candidate, purpose: Purpose) -> Option<failures::Failure> {
        Some(failures::Failure {
            file: c.file_name()?.to_owned(),
            purpose,
            runtime: self.runtime_for(c),
        })
    }
    /// Takes in a failure `configure` just saved, for a scan still in use. A
    /// new scan reads it from the disk.
    pub fn note_failed(&mut self, c: &Candidate, purpose: Purpose) {
        if let Some(failure) = self.failure(c, purpose)
            && !self.failed.contains(&failure)
        {
            self.failed.push(failure);
        }
    }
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
            Obstacle::TooLarge if self.phone => {
                "This model needs more memory than this device gives an app. Choose a smaller \
                 one."
            }
            Obstacle::TooLarge => {
                "This model needs more memory than this computer could free. Choose a smaller \
                 one."
            }
            Obstacle::Disk => "Too little free disk space for installation.",
        })
    }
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
