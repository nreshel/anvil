//! The speeds models reached here. The tuner estimates a model's speed from how
//! fast the memory is and how much of the model each token reads. How close
//! that comes differs from one device to the next: the processor, the driver,
//! how warm a phone gets. What models really did here corrects the estimates,
//! for them and for every other model.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Where they're kept, in Anvil's folder.
const FILE: &str = "speeds.json";
/// Shorter replies tell too little: the first tokens come at their own pace.
pub const FEWEST_TOKENS: u32 = 32;
/// Only the latest runs are kept.
const KEPT: usize = 100;
/// The latest runs of a model that count: it may have run slower in a hot
/// phone, or beside a busy program, but not most of the time.
const LATEST: usize = 5;
/// However far off the estimates were, others are corrected no more than
/// this, either way. One model can be an exception.
const MOST: f64 = 3.0;

/// One reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Run {
    /// The model's file name: its first file, for a model in parts.
    file: String,
    tokens: u32,
    tokens_per_second: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Runs {
    runs: Vec<Run>,
}

/// Notes how fast the model at `model` wrote a reply of `tokens` tokens.
/// Replies shorter than `FEWEST_TOKENS` aren't kept.
pub fn record_speed(root: &Path, model: &Path, tokens: u32, tokens_per_second: f64) -> Result<()> {
    let Some(file) = model.file_name() else {
        return Ok(());
    };
    if tokens < FEWEST_TOKENS || !tokens_per_second.is_finite() || tokens_per_second <= 0.0 {
        return Ok(());
    }
    let mut runs = read(root);
    runs.runs.push(Run {
        file: file.to_string_lossy().into_owned(),
        tokens,
        tokens_per_second,
    });
    let extra = runs.runs.len().saturating_sub(KEPT);
    runs.runs.drain(..extra);
    fs::create_dir_all(root)?;
    let path = root.join(FILE);
    let unfinished = path.with_extension("json.part");
    fs::write(&unfinished, serde_json::to_vec_pretty(&runs)?)?;
    fs::rename(unfinished, path)?;
    Ok(())
}

fn read(root: &Path) -> Runs {
    fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Each model's usual speed here, by file name: the middle of its latest runs.
pub(super) fn measured(root: &Path) -> BTreeMap<String, f64> {
    let mut by_file = BTreeMap::<String, Vec<f64>>::new();
    for run in read(root).runs {
        by_file
            .entry(run.file)
            .or_default()
            .push(run.tokens_per_second);
    }
    by_file
        .into_iter()
        .filter_map(|(file, speeds)| {
            let latest = &speeds[speeds.len().saturating_sub(LATEST)..];
            Some((file, middle(latest.to_vec())?))
        })
        .collect()
}

/// How much faster models run here than estimated: the middle of what each
/// measured model says. 1 with none.
pub(super) fn correction(ratios: Vec<f64>) -> f64 {
    middle(ratios).map_or(1.0, |ratio| ratio.clamp(1.0 / MOST, MOST))
}

fn middle(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| *value > 0.0);
    middle_of_any(values)
}

/// The middle value, negative ones too.
pub(super) fn middle_of_any(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|value| value.is_finite());
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_runs_of_each_model_count() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("models/Ling-3.0-tiny-Q8_0.gguf");
        for speed in [5.0, 5.0, 5.0, 28.0, 29.0, 30.0, 4.0, 31.0] {
            record_speed(dir.path(), &model, 40, speed).unwrap();
        }
        // Too short to tell.
        record_speed(dir.path(), &model, 8, 1.0).unwrap();
        let other = dir.path().join("other.gguf");
        record_speed(dir.path(), &other, 200, 12.0).unwrap();
        let measured = measured(dir.path());
        // 5, 28, 29, 30, 4, 31 without the first two: 29 in the middle.
        assert_eq!(measured["Ling-3.0-tiny-Q8_0.gguf"], 29.0);
        assert_eq!(measured["other.gguf"], 12.0);
        assert_eq!(measured.len(), 2);
    }

    #[test]
    fn only_the_latest_runs_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..KEPT + 10 {
            let model = dir.path().join(format!("{index}.gguf"));
            record_speed(dir.path(), &model, 40, 10.0).unwrap();
        }
        let measured = measured(dir.path());
        assert_eq!(measured.len(), KEPT);
        assert!(!measured.contains_key("0.gguf"));
    }

    #[test]
    fn nothing_measured_corrects_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(measured(dir.path()).is_empty());
        fs::write(dir.path().join(FILE), "not json").unwrap();
        assert!(measured(dir.path()).is_empty());
        assert_eq!(correction(Vec::new()), 1.0);
        assert_eq!(correction(vec![1.2, 1.4, 0.9]), 1.2);
        assert_eq!(correction(vec![10.0]), MOST);
    }
}
