//! The tuning panel's side of the tuner: how setup runs a model, what another
//! setting would take and give here, and saving the one you choose.

use std::path::PathBuf;

use anvil_config::{Config, Profile};
use anyhow::{Context, Result};

use super::probe;
use super::rank::{self, Kv, Place, Setting};
use super::{Assessment, Candidate, Purpose};

/// What a setting would take and give here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub place: Place,
    /// Tokens of a reply a second, about.
    pub speed: f64,
    /// RAM it takes, llama.cpp's own included.
    pub ram: u64,
    /// The graphics card's memory it takes. Zero where the GPU shares the RAM.
    pub gpu: u64,
    /// The RAM there is for it now.
    pub spare_ram: u64,
    /// There's room for it now.
    pub fits: bool,
}

/// How a setup profile runs its model, as the tuner names it. None if it
/// doesn't say (no context).
pub fn setting_of(profile: &Profile) -> Option<Setting> {
    Some(Setting {
        ctx: profile.ctx_size?,
        kv: Kv::from_cache_type(profile.cache_type_k.as_deref()),
        apart: profile.experts_in_file == Some(true),
        big_batch: profile
            .batch_size
            .is_some_and(|batch| batch >= rank::BIG_BATCH),
    })
}

impl Assessment {
    /// What running `candidate` with `setting` would take and give here.
    pub fn estimate(&self, candidate: &Candidate, setting: Setting) -> Estimate {
        let (bytes, shape) = (candidate.bytes(), candidate.shape());
        let (place, speed) = self.speed(bytes, shape, setting);
        // A model that ran here: what it did, scaled to this setting.
        let measured = match candidate {
            Candidate::Existing(model) => self.measured_speed(model),
            Candidate::Download(_) => None,
        };
        let speed = match measured {
            Some(measured) => {
                let usual = self.plan_at(bytes, shape, Purpose::Chat, 1.0);
                let (_, usual_speed) = self.speed(bytes, shape, usual.setting);
                measured * speed / usual_speed.max(f64::EPSILON)
            }
            None => speed * self.correction,
        };
        let ram = self.ram_for(bytes, shape, setting);
        let whole = bytes + setting.beside(&shape.copied().unwrap_or_default());
        let gpu = if setting.apart {
            0
        } else {
            whole.min(self.spare_vram())
        };
        Estimate {
            place,
            speed,
            ram,
            gpu,
            spare_ram: self.spare_ram(),
            fits: self.spare_ram() >= ram,
        }
    }

    /// The contexts a model can be given, the longest first: never longer than
    /// it learned.
    pub fn contexts(&self, candidate: &Candidate) -> Vec<u32> {
        let trained = candidate.shape().and_then(|shape| shape.trained_context);
        let mut contexts: Vec<u32> = rank::CONTEXTS
            .into_iter()
            .map(|ctx| ctx.min(trained.unwrap_or(u32::MAX)))
            .collect();
        contexts.dedup();
        contexts
    }

    /// Whether a larger batch can speed up its prompts here: only on a GPU,
    /// and not on a phone.
    pub fn can_batch(&self) -> bool {
        (self.unified() || self.spare_vram() > 0) && !self.phone
    }

    /// Whether a mixture's experts can stay in its file here (a Mac's).
    pub fn can_keep_apart(&self, candidate: &Candidate) -> bool {
        self.least(candidate.shape()).apart
    }

    /// The setting setup would choose for it now.
    pub fn best_setting(&self, candidate: &Candidate, purpose: Purpose) -> Setting {
        self.outlook(candidate, purpose).setting
    }
}

/// Saves `setting` for setup's model for `purpose`, in setup's settings file
/// in `root`, with the limits that go with its context. Gives the file.
pub fn tune(scan: &Assessment, purpose: Purpose, setting: Setting) -> Result<PathBuf> {
    let root = &scan.root;
    let path = root.join("anvil.toml");
    let mut config = Config::load(&path)?;
    let profile = config
        .profiles
        .get_mut(purpose.key())
        .with_context(|| format!("Setup has no {} model", purpose.title()))?;
    let model = profile
        .model_path
        .clone()
        .context("Setup's settings don't say which file the model is")?;
    let candidate = scan.model_at(model)?;
    apply(profile, setting);
    let needs = scan.ram_for(candidate.bytes(), candidate.shape(), setting) + scan.reserve();
    profile.min_free_ram_gb = Some(probe::rounded_gb(needs));
    probe::limits(&mut config);
    probe::save(root, &config)
}

/// Writes `setting` into a profile as setup does.
fn apply(profile: &mut Profile, setting: Setting) {
    profile.ctx_size = Some(setting.ctx);
    let kind = setting.kv.cache_type().map(str::to_owned);
    (profile.cache_type_k, profile.cache_type_v) = (kind.clone(), kind);
    let batch = setting.big_batch.then_some(rank::BIG_BATCH);
    (profile.batch_size, profile.ubatch_size) = (batch, batch);
    profile.experts_in_file = setting.apart.then_some(true);
}
