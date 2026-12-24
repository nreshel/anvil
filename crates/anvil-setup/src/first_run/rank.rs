//! Which model suits this computer best, and how to run it here: how good it is,
//! less what it loses by being compressed, by a short context and by being slow.
//! Every size of a model is tried with every setting that fits.
//!
//! Speed is worked out, not measured: writing one token of a reply means reading
//! the whole model from memory once (of a mixture of experts, a small part), so
//! the memory's speed decides it. The test after the download measures it.

use super::gguf::Shape;
use super::list::{Rating, same_name};
use super::*;

/// Scratch space for the model's calculations.
const WORKSPACE: u64 = GIB / 2;
/// Contexts to try, never longer than the model learned. Without a GPU, reading
/// a longer prompt than `USEFUL` would take minutes; beyond `LONG`, only a model
/// all on the GPU reads it quickly enough.
pub(super) const CONTEXTS: [u32; 6] = [131_072, 65536, LONG, 16384, USEFUL, SMALLEST];
/// The longest context for a model that isn't all on the GPU.
const LONG: u32 = 32768;
/// Scratch space a larger batch takes beside `WORKSPACE`: mostly the logits of
/// 2048 tokens at once, for a vocabulary of up to 256K words.
const BIG_BATCH_WORKSPACE: u64 = 3 * GIB / 2;
/// That batch, in tokens (`--batch-size`, `--ubatch-size`).
#[cfg(feature = "desktop")]
pub(super) const BIG_BATCH: u32 = 2048;
/// The smallest context that leaves a chat or a task some room.
pub(super) const SMALLEST: u32 = 4096;
/// What a coding task needs: the prompt, a file or two, and the reply.
const USEFUL: u32 = 8192;
/// How much of the memory's speed a model reaches. Experts are read in small
/// pieces from all over. Measured on an RTX 5060 Ti, in tokens/s, with what comes
/// out here in brackets: gpt-oss-20b 82 to 94 (87), MiniCPM5 2B 192 (196), granite
/// 4.2 3b 157 (162).
const EFFICIENCY: f64 = 0.7;
const EXPERT_EFFICIENCY: f64 = 0.45;
/// A Mac can leave a mixture's experts in the model's file, for the processor to
/// read. The system then keeps as many in memory as there's room for, and drops
/// them when another program needs it. This much of them should have room, or
/// each token waits for the disk. Measured with gemma 4 26B (10.6 GiB) on an M3
/// Pro with 8.8 GiB free: 15.5 tokens/s, and nothing was swapped out.
const EXPERTS_AT_HAND: f64 = 0.65;
/// How fast that is beside having it all on the GPU. Measured with gemma 4 26B on
/// an M3 Pro with 10.5 to 12 GiB free: 16 to 18 tokens/s, where 22 come out here.
const APART: f64 = 0.8;
/// No model divided between the GPU and RAM goes faster than this, however little
/// it reads: at every layer, one waits for the other. Inkling 2 Mini reached 50
/// to 55 tokens/s on that computer, and Qwen4 35B 54 to 56.
const DIVIDED: f64 = 60.0;
/// What a download costs on a computer with 32 GiB of RAM, in points per GiB:
/// the wait, and the disk and memory other programs can't use. 15 points are
/// what separates one model from the next, so nobody downloads 25 GiB where 15
/// do nearly as well. A larger computer notices it less.
const PER_GIB: f64 = 1.5;
/// Points lost by taking RAM as well, or only RAM: other programs need it.
const BESIDE_GPU: f64 = 3.0;
/// Points for being here already.
const HERE: f64 = 10.0;
/// For models no list knows: those of an ordinary 8B model from 2024.
const UNKNOWN: f64 = 1190.0;

/// How a model would do on this computer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outlook {
    pub place: Place,
    /// Tokens of a reply per second, about.
    pub speed: f64,
    /// `speed` is what this model did here (`record_speed`), not an estimate.
    pub measured: bool,
    /// How to run it.
    pub setting: Setting,
    pub(super) score: f64,
}

/// What setup decides about running a model. llama.cpp divides it between GPU
/// and CPU by itself (`--fit`), experts first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    /// How many tokens it can look at.
    pub ctx: u32,
    /// How finely it remembers them.
    pub kv: Kv,
    /// Leave a mixture's experts in the file (`EXPERTS_AT_HAND`).
    pub apart: bool,
    /// Read a prompt 2048 tokens at a time rather than 512: on a GPU, a long
    /// prompt is read up to twice as fast, for `BIG_BATCH_WORKSPACE` more memory.
    pub big_batch: bool,
}

/// How the context is kept: the cache llama.cpp keeps of every token. With
/// flash attention, which Anvil always turns on, all three run on every GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kv {
    /// 16 bits a number, as the model computes it.
    Full,
    /// 8 bits: half the memory, and answers nobody can tell apart.
    Q8,
    /// 4 bits: a quarter. It forgets details of a long context sooner, so it's
    /// only worth it where it buys a much longer context or a better model.
    Q4,
}

impl Kv {
    pub const ALL: [Self; 3] = [Self::Full, Self::Q8, Self::Q4];

    /// llama.cpp's name for it (`--cache-type-k`, `--cache-type-v`).
    pub fn cache_type(self) -> Option<&'static str> {
        match self {
            Self::Full => None,
            Self::Q8 => Some("q8_0"),
            Self::Q4 => Some("q4_0"),
        }
    }

    /// The same from a settings file: what was saved earlier.
    pub fn from_cache_type(name: Option<&str>) -> Self {
        match name {
            Some("q8_0") => Self::Q8,
            Some("q4_0" | "q4_1" | "iq4_nl") => Self::Q4,
            _ => Self::Full,
        }
    }

    /// Bytes for a cache that takes `full` in 16 bits. A block of 32 numbers
    /// takes 34 bytes in 8 bits and 18 in 4, where 16 bits take 64.
    fn bytes(self, full: u64) -> u64 {
        match self {
            Self::Full => full,
            Self::Q8 => full / 64 * 34,
            Self::Q4 => full / 64 * 18,
        }
    }

    /// Points lost to it. Code has more exact details to remember.
    fn loss(self, purpose: Purpose) -> f64 {
        match (self, purpose) {
            (Self::Full, _) => 0.0,
            (Self::Q8, _) => 2.0,
            (Self::Q4, Purpose::Chat) => 10.0,
            (Self::Q4, Purpose::Coding) => 16.0,
        }
    }
}

impl Setting {
    /// What a model must at least have room for.
    const LEAST: Self = Self {
        ctx: SMALLEST,
        kv: Kv::Q4,
        apart: false,
        big_batch: false,
    };

    /// Points lost to it. A coding task reads files, and a chat is mostly short.
    /// Beyond 32K a little is won: a whole module, or a long conversation.
    fn loss(self, purpose: Purpose) -> f64 {
        let short = match (purpose, self.ctx) {
            (Purpose::Coding, 131_072..) => -8.0,
            (Purpose::Coding, 65536..) => -5.0,
            (Purpose::Chat, 65536..) => -1.0,
            (_, LONG..) => 0.0,
            (Purpose::Chat, 16384..) => 3.0,
            (Purpose::Chat, USEFUL..) => 10.0,
            (Purpose::Chat, _) => 40.0,
            (Purpose::Coding, 16384..) => 8.0,
            (Purpose::Coding, USEFUL..) => 40.0,
            (Purpose::Coding, _) => 100.0,
        };
        // Reading a long prompt sooner matters most where it's thousands of
        // tokens of files.
        let batch = match (self.big_batch, purpose) {
            (false, _) => 0.0,
            (true, Purpose::Chat) => -1.0,
            (true, Purpose::Coding) => -4.0,
        };
        short + self.kv.loss(purpose) + batch
    }

    /// Bytes beside the weights.
    pub(super) fn beside(self, shape: &Shape) -> u64 {
        let batch = if self.big_batch {
            BIG_BATCH_WORKSPACE
        } else {
            0
        };
        WORKSPACE + batch + self.kv.bytes(shape.cache(self.ctx.into()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Gpu,
    Both,
    Cpu,
}

/// What a compression costs, in points. Four bits lose little; two, most of
/// what a better model is better by. Below that, estimates: a smaller model is
/// nearly always the better use of the memory. None for a kind Anvil doesn't
/// know. The job that makes the list has the same names (`ALL_QUANTS`).
pub(super) fn loss(quant: &str) -> Option<f64> {
    Some(match quant {
        "Q8_0" | "MXFP4" => 0.0,
        "Q6_K_XL" | "Q6_K_L" | "Q6_K_M" => 1.0,
        "Q6_K" => 2.0,
        "Q6_K_S" => 3.0,
        "Q5_K_XL" | "Q5_K_L" => 4.0,
        "Q5_K_M" => 5.0,
        "Q5_K_S" => 6.0,
        "Q4_K_XL" | "Q4_K_L" => 9.0,
        "Q4_K_M" => 10.0,
        "MXFP4_MOE" => 11.0,
        "Q4_K_S" => 12.0,
        "Q4_1" => 13.0,
        "Q4_0" | "IQ4_NL" => 14.0,
        "IQ4_XS" => 15.0,
        "Q3_K_XL" => 33.0,
        "Q3_K_L" => 34.0,
        "Q3_K_M" => 35.0,
        "IQ3_M" => 40.0,
        "IQ3_S" => 47.0,
        "Q3_K_S" => 48.0,
        "IQ3_XS" => 54.0,
        "IQ3_XXS" => 60.0,
        "Q2_K_XL" => 95.0,
        "Q2_K_M" | "Q2_K_L" => 100.0,
        "Q2_K" => 105.0,
        "IQ2_M" => 110.0,
        "IQ2_S" => 125.0,
        "IQ2_XS" => 140.0,
        "IQ2_XXS" => 155.0,
        "IQ1_M" => 200.0,
        "IQ1_S" => 240.0,
        "TQ1_0" => 280.0,
        _ => return None,
    })
}

/// What an unknown compression is taken for.
const USUAL: &str = "Q4_K_M";

/// The same for a file on this computer, by the number in its header (llama.cpp's
/// `llama_ftype`).
fn loss_of_type(number: Option<u64>) -> f64 {
    let quant = match number {
        // Not compressed.
        Some(0 | 1 | 7 | 32) => "Q8_0",
        Some(38) => "MXFP4",
        Some(18) => "Q6_K",
        Some(16 | 17) => "Q5_K_M",
        Some(25 | 30) => "IQ4_XS",
        Some(11..=13 | 26 | 27) => "Q3_K_M",
        Some(22 | 23) => "IQ3_XXS",
        Some(10 | 21 | 37) => "Q2_K_M",
        Some(29) => "IQ2_M",
        Some(28) => "IQ2_S",
        Some(20) => "IQ2_XS",
        Some(19) => "IQ2_XXS",
        Some(31) => "IQ1_M",
        Some(24) => "IQ1_S",
        Some(36) => "TQ1_0",
        _ => USUAL,
    };
    loss(quant).unwrap_or_default()
}

/// Points for speed: many lost where you'd wait, a few won beyond that. In a
/// chat you read along. A coding task writes thousands of tokens you don't read,
/// so it needs more.
fn pace(speed: f64, purpose: Purpose) -> f64 {
    let comfortable = match purpose {
        Purpose::Chat => 20.0,
        Purpose::Coding => 40.0,
    };
    let doublings = (speed.max(0.01) / comfortable).log2();
    if doublings < 0.0 {
        60.0 * doublings
    } else {
        // Of two models about as good, the faster one. But no speed makes up
        // for a clearly worse one.
        5.0 * doublings.min(2.0)
    }
}

impl Candidate {
    pub(super) fn shape(&self) -> Option<&Shape> {
        match self {
            Self::Existing(model) => model.about.shape.as_ref(),
            Self::Download(model) => Some(&model.shape),
        }
    }
}

impl Assessment {
    /// RAM llama-server takes for itself, whatever the model: most of it for
    /// the graphics card, and what `install::limits` lets it remember.
    /// Measured: 1.6 to 1.7 GiB with granite 4.2 3b on the card, divided, and
    /// in RAM. Apple's chips have no card to serve: with `WORKSPACE`, 0.6 GiB
    /// there (Qwen3.5 0.8B and granite 4.2 3b), and half a GiB of earlier
    /// conversations once there are some. A phone's app runs it the same way.
    /// A phone that measured what its models took (`footprints`) uses that.
    pub(super) fn overhead(&self) -> u64 {
        if let Some(measured) = self.measured_overhead {
            return measured;
        }
        if self.unified() {
            3 * GIB / 4
        } else {
            7 * GIB / 4
        }
    }

    /// What a model must at least have room for here. Only a Mac leaves a
    /// mixture's experts in the file: a phone's system ends an app sooner.
    pub(super) fn least(&self, shape: Option<&Shape>) -> Setting {
        let apart = UNIFIED && !self.phone && shape.is_some_and(|shape| shape.expert_share > 0.0);
        Setting {
            apart,
            ..Setting::LEAST
        }
    }

    /// RAM a model needs: what doesn't fit on the GPU, and some for the server.
    /// Tables never go to the GPU.
    pub(super) fn ram_for(&self, bytes: u64, shape: Option<&Shape>, setting: Setting) -> u64 {
        let shape = shape.copied().unwrap_or_default();
        if setting.apart {
            let experts = bytes as f64 * shape.expert_share;
            let fixed = bytes - experts as u64 + setting.beside(&shape) + self.overhead();
            // Other programs get what they need from the experts' part, so
            // nothing has to be kept free beside it.
            let at_hand = (experts * EXPERTS_AT_HAND) as u64;
            return fixed.max((fixed + at_hand).saturating_sub(self.reserve()));
        }
        let tables = (shape.table_share * bytes as f64) as u64;
        let rest = (bytes + setting.beside(&shape)).saturating_sub(self.spare_vram());
        rest.max(tables) + self.overhead()
    }

    /// The least RAM a model runs with here.
    pub(super) fn least_ram(&self, candidate: &Candidate) -> u64 {
        let shape = candidate.shape();
        self.ram_for(candidate.bytes(), shape, self.least(shape))
    }

    /// The settings a model has room for here: every context, every kind of
    /// cache, with and without a larger batch, and with the experts in the file
    /// where that's possible. A phone reads a prompt too slowly for more than
    /// `LONG`, and its memory is better spent on the model than on a batch.
    pub(super) fn settings(&self, bytes: u64, shape: Option<&Shape>) -> Vec<Setting> {
        let gpu = self.unified() || self.spare_vram() > 0;
        let longest = if shape.is_none() || !gpu {
            USEFUL
        } else if self.phone {
            LONG
        } else {
            CONTEXTS[0]
        };
        let big_batch = gpu && !self.phone;
        let trained = shape.and_then(|shape| shape.trained_context);
        let mut contexts: Vec<u32> = CONTEXTS
            .into_iter()
            .filter(|ctx| *ctx <= longest)
            .map(|ctx| ctx.min(trained.unwrap_or(u32::MAX)))
            .collect();
        contexts.dedup();
        let mut settings = Vec::new();
        for ctx in contexts {
            for kv in Kv::ALL {
                for apart in [false, true] {
                    // Without a GPU there's no batch to speed up.
                    for big_batch in [false, big_batch] {
                        settings.push(Setting {
                            ctx,
                            kv,
                            apart,
                            big_batch,
                        });
                    }
                }
            }
        }
        settings.dedup();
        settings.retain(|setting| {
            (!setting.apart || self.least(shape).apart)
                && self.spare_ram() >= self.ram_for(bytes, shape, *setting)
        });
        settings
    }

    /// The best way to run a model here. Its score is what that costs.
    pub(super) fn plan(&self, bytes: u64, shape: Option<&Shape>, purpose: Purpose) -> Outlook {
        self.plan_at(bytes, shape, purpose, self.correction)
    }

    /// The same, with the estimated speed multiplied by `correction`.
    pub(super) fn plan_at(
        &self,
        bytes: u64,
        shape: Option<&Shape>,
        purpose: Purpose,
        correction: f64,
    ) -> Outlook {
        let outlook = |setting: Setting| {
            let (place, speed) = self.speed(bytes, shape, setting);
            let speed = speed * correction;
            Outlook {
                place,
                speed,
                measured: false,
                setting,
                score: pace(speed, purpose)
                    - setting.loss(purpose)
                    - if place == Place::Gpu { 0.0 } else { BESIDE_GPU },
            }
        };
        self.settings(bytes, shape)
            .into_iter()
            .map(outlook)
            // A long prompt read partly by the processor takes minutes, and
            // a batch only speeds up what's on the GPU.
            .filter(|outlook| {
                outlook.place == Place::Gpu
                    || (outlook.setting.ctx <= LONG && !outlook.setting.big_batch)
            })
            .reduce(|best, next| if next.score > best.score { next } else { best })
            .unwrap_or_else(|| outlook(self.least(shape)))
    }

    /// Where a model runs here and how fast, from its size and shape.
    pub(super) fn speed(
        &self,
        bytes: u64,
        shape: Option<&Shape>,
        setting: Setting,
    ) -> (Place, f64) {
        let shape = shape.copied().unwrap_or_default();
        let room = self.spare_vram().saturating_sub(setting.beside(&shape)) as f64;
        let bytes = bytes as f64;
        let experts = bytes * shape.expert_share;
        // Tables stay in RAM, and cost next to nothing there.
        let dense = bytes * (1.0 - shape.expert_share - shape.table_share);
        let read = |dense: f64, experts: f64, memory: f64| {
            dense / (EFFICIENCY * memory)
                + experts * shape.experts_used / (EXPERT_EFFICIENCY * memory)
        };
        // llama.cpp moves the experts to RAM first: they're read the least.
        let dense_there = dense.min(room);
        let experts_there = experts.min(room - dense_there);
        // Some models go through part of their layers more than once.
        let seconds = shape.passes
            * (read(dense_there, experts_there, self.gpu_speed)
                + read(dense - dense_there, experts - experts_there, self.ram_speed));
        if setting.apart {
            return (Place::Both, APART / seconds);
        }
        let place = if self.unified() || dense + experts <= room {
            Place::Gpu
        } else if room > GIB as f64 {
            Place::Both
        } else {
            Place::Cpu
        };
        let fastest = if place == Place::Both { DIVIDED } else { 1e6 };
        (place, (1.0 / seconds).min(fastest))
    }

    /// What the list says about a model on this computer.
    fn known(&self, model: &Local, purpose: Purpose) -> Option<f64> {
        let names = [model.about.name.as_deref(), Some(&model.name)];
        let found = names
            .into_iter()
            .flatten()
            .find_map(|name| self.list.known.get(&same_name(name)))?;
        Some(match purpose {
            Purpose::Chat => found[0],
            Purpose::Coding => found[1],
        })
    }

    /// What this model usually did here, if it ran here.
    pub(super) fn measured_speed(&self, model: &Local) -> Option<f64> {
        let file = model.path.file_name()?.to_str()?;
        self.measured.get(file).copied()
    }

    /// Corrects the estimates with what models did here (`speeds`): each
    /// model that ran here by its own speed, and every other by how far off
    /// the estimates were for those.
    pub(super) fn calibrate(&mut self) {
        self.measured = speeds::measured(&self.root);
        let ratios = self
            .local
            .iter()
            .filter_map(|model| {
                let speed = self.measured_speed(model)?;
                let shape = model.about.shape.as_ref();
                let estimate = self.plan_at(model.bytes, shape, Purpose::Chat, 1.0).speed;
                Some(speed / estimate)
            })
            .collect();
        self.correction = speeds::correction(ratios);
        if self.phone {
            self.measured_overhead = self.overhead_from(&footprints::read(&self.root));
        }
    }

    /// What llama.cpp took beside each measured model and its cache: the
    /// middle of those, within `footprints::LEAST` and `MOST`. Only
    /// measurements that took at least the model itself count: below that,
    /// the system didn't count all of its file, and they tell nothing of the rest.
    pub(super) fn overhead_from(&self, footprints: &[footprints::Footprint]) -> Option<u64> {
        let extras = footprints
            .iter()
            .filter_map(|footprint| {
                let model = self.local.iter().find(|model| {
                    model
                        .path
                        .file_name()
                        .is_some_and(|file| file.to_string_lossy() == footprint.file)
                })?;
                let shape = model.about.shape.as_ref()?;
                if footprint.bytes < model.bytes {
                    return None;
                }
                let setting = Setting {
                    ctx: footprint.ctx,
                    kv: footprint.kv(),
                    apart: false,
                    big_batch: false,
                };
                let expected = model.bytes + setting.beside(shape);
                Some(footprint.bytes as f64 - expected as f64)
            })
            .collect();
        let middle = speeds::middle_of_any(extras)?;
        let (least, most) = (footprints::LEAST as f64, footprints::MOST as f64);
        Some(middle.clamp(least, most) as u64)
    }

    pub fn outlook(&self, candidate: &Candidate, purpose: Purpose) -> Outlook {
        let (bytes, shape) = (candidate.bytes(), candidate.shape());
        let measured = match candidate {
            Candidate::Existing(model) => self.measured_speed(model),
            Candidate::Download(_) => None,
        };
        let plan = match measured {
            Some(speed) => {
                let estimate = self.plan_at(bytes, shape, purpose, 1.0).speed;
                Outlook {
                    speed,
                    measured: true,
                    ..self.plan_at(bytes, shape, purpose, speed / estimate)
                }
            }
            None => self.plan(bytes, shape, purpose),
        };
        let quality = match candidate {
            Candidate::Existing(model) => {
                HERE + self.known(model, purpose).unwrap_or(UNKNOWN)
                    - loss_of_type(model.about.file_type)
            }
            Candidate::Download(model) => {
                let gib = |bytes: u64| bytes as f64 / GIB as f64;
                let per_gib = PER_GIB * (32.0 / gib(self.ram)).clamp(0.2, 2.0);
                let lost = loss(&model.quant).or(loss(USUAL)).unwrap_or_default();
                model.rating(purpose).points - lost - per_gib * gib(candidate.bytes())
            }
        };
        Outlook {
            score: quality + plan.score,
            ..plan
        }
    }

    /// This computer with its other programs closed, all but the system's own.
    pub fn idle(&self) -> Self {
        let mut idle = self.clone();
        let most = self.idle_ram();
        idle.available = match self.closable {
            Some(apps) => most.min(self.available.saturating_add(apps)),
            None => most,
        };
        // They're closed now.
        idle.closable = self.closable.map(|_| 0);
        idle
    }

    /// The same after a restart, at best: the system alone, and nothing that
    /// starts by itself. A phone gives an app the same however many are open.
    fn idle_ram(&self) -> u64 {
        if self.phone {
            return self.available;
        }
        let system = (self.ram / 6).max(3 * GIB);
        self.available.max(self.ram.saturating_sub(system))
    }

    /// The most RAM a model could ever have here.
    pub(super) fn most_ram(&self) -> u64 {
        self.idle_ram().saturating_sub(self.reserve())
    }

    /// The model that would come first with other programs closed, and how much
    /// memory they'd have to free. Only if it's clearly better.
    pub fn out_of_reach(&self, purpose: Purpose) -> Option<(Candidate, u64)> {
        /// What separates one model from the next.
        const CLEARLY: f64 = 15.0;
        let idle = self.idle();
        let better = idle.choices(purpose).into_iter().next()?;
        let missing = self.least_ram(&better).saturating_sub(self.spare_ram());
        if missing == 0 || idle.problem(&better).is_some() {
            return None;
        }
        let first = self.choices(purpose).into_iter().next();
        if let Some(first) = first.filter(|first| self.problem(first).is_none()) {
            let gain = idle.outlook(&better, purpose).score - self.outlook(&first, purpose).score;
            if gain < CLEARLY || first.name() == better.name() {
                return None;
            }
        }
        Some((better, missing))
    }

    /// The points behind a recommendation, and who gave them, if anyone did.
    pub fn rating(&self, candidate: &Candidate, purpose: Purpose) -> Option<Rating> {
        match candidate {
            Candidate::Existing(model) => Some(Rating {
                points: self.known(model, purpose)?,
                judges: Vec::new(),
                ranked: false,
            }),
            Candidate::Download(model) => Some(model.rating(purpose).clone()),
        }
    }

    /// Every model to choose from, the best for this computer first. Not those
    /// in the list that it could never hold.
    pub fn choices(&self, purpose: Purpose) -> Vec<Candidate> {
        let idle = self.idle();
        let most = self.most_ram();
        // What doesn't run now is judged by how it would with other programs
        // closed: you can download it before you close them.
        let score = |candidate: &Candidate| {
            let now = self.problem(candidate).is_none();
            let then = idle.problem(candidate).is_none();
            let scan = if now { self } else { &idle };
            (now, then, scan.outlook(candidate, purpose).score)
        };
        let better = |a: &Candidate, b: &Candidate| {
            let (a, b) = (score(a), score(b));
            (b.0, b.1).cmp(&(a.0, a.1)).then(b.2.total_cmp(&a.2))
        };
        // Of each model in the list, the compression that suits this computer.
        let downloads = self.list.models.iter().filter_map(|model| {
            let files = model.files.iter();
            files
                .map(|files| Candidate::Download(Download::new(model, files)))
                .filter(|candidate| self.least_ram(candidate) <= most)
                .min_by(|a, b| {
                    // If none would run even then, the smallest comes closest.
                    match (idle.problem(a), idle.problem(b)) {
                        (Some(_), Some(_)) => a.bytes().cmp(&b.bytes()),
                        _ => better(a, b),
                    }
                })
        });
        let here = |candidate: &Candidate| {
            let Candidate::Download(Download { files, .. }) = candidate else {
                return false;
            };
            let same = |model: &Local| {
                model.bytes == candidate.bytes()
                    && files
                        .first()
                        .is_some_and(|file| model.path.ends_with(&file.name))
            };
            self.local.iter().any(same)
        };
        let mut choices: Vec<_> = self
            .local
            .iter()
            .cloned()
            .map(Candidate::Existing)
            .chain(downloads.filter(|candidate| !here(candidate)))
            .collect();
        choices.sort_by(better);
        choices
    }
}
