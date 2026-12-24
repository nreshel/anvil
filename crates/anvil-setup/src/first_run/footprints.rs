//! What models really took on a phone. The tuner adds a fixed amount for
//! llama.cpp itself beside the model and its cache (`Assessment::overhead`),
//! measured on a Mac. A phone's app measures it for itself (Measure, on its
//! Models screen): how far the memory iOS still lets the app take fell while
//! the model loaded and answered. That corrects the amount for every model.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use super::GIB;
use super::rank::Kv;

/// Where they're kept, in the app's folder.
const FILE: &str = "footprints.json";
/// Only the latest measurements are kept.
const KEPT: usize = 50;
/// However a phone measures, the amount stays between these: a measurement
/// can be thrown off by what else the app did at the time.
pub(super) const LEAST: u64 = GIB / 4;
pub(super) const MOST: u64 = 3 * GIB;

/// One measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Footprint {
    /// The model's file name: its first file, for a model in parts.
    pub file: String,
    /// The context and cache it was loaded with.
    pub ctx: u32,
    pub cache_bits: u8,
    /// Bytes the app took for it, at most.
    pub bytes: u64,
}

impl Footprint {
    pub fn kv(&self) -> Kv {
        match self.cache_bits {
            4 => Kv::Q4,
            8 => Kv::Q8,
            _ => Kv::Full,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Footprints {
    footprints: Vec<Footprint>,
}

/// Notes that the model at `model`, loaded with a context of `ctx` and a
/// cache of `cache_bits` (16, 8 or 4), took `bytes` while it answered.
pub fn record_footprint(
    root: &Path,
    model: &Path,
    ctx: u32,
    cache_bits: u8,
    bytes: u64,
) -> Result<()> {
    let Some(file) = model.file_name() else {
        return Ok(());
    };
    if bytes == 0 {
        return Ok(());
    }
    let mut kept = read_all(root);
    kept.footprints.push(Footprint {
        file: file.to_string_lossy().into_owned(),
        ctx,
        cache_bits,
        bytes,
    });
    let extra = kept.footprints.len().saturating_sub(KEPT);
    kept.footprints.drain(..extra);
    fs::create_dir_all(root)?;
    let path = root.join(FILE);
    let unfinished = path.with_extension("json.part");
    fs::write(&unfinished, serde_json::to_vec_pretty(&kept)?)?;
    fs::rename(unfinished, path)?;
    Ok(())
}

fn read_all(root: &Path) -> Footprints {
    fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Every measurement kept, oldest first.
pub(super) fn read(root: &Path) -> Vec<Footprint> {
    read_all(root).footprints
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_are_kept_and_the_oldest_go() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("models/qwen-7b.gguf");
        record_footprint(dir.path(), &model, 8192, 8, 5 * GIB).unwrap();
        // Nothing measured: nothing to keep.
        record_footprint(dir.path(), &model, 8192, 8, 0).unwrap();
        let kept = read(dir.path());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].file, "qwen-7b.gguf");
        assert_eq!(kept[0].kv(), Kv::Q8);
        for index in 0..KEPT + 5 {
            let other = dir.path().join(format!("{index}.gguf"));
            record_footprint(dir.path(), &other, 4096, 16, GIB).unwrap();
        }
        let kept = read(dir.path());
        assert_eq!(kept.len(), KEPT);
        assert!(
            kept.iter()
                .all(|footprint| footprint.file != "qwen-7b.gguf")
        );
    }

    #[test]
    fn a_damaged_file_is_as_good_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path()).is_empty());
        fs::write(dir.path().join(FILE), "not json").unwrap();
        assert!(read(dir.path()).is_empty());
    }
}
