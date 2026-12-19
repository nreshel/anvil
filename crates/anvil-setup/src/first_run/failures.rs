//! The models that failed setup's check here (`ModelFailed`), kept between
//! runs of Anvil. Setup doesn't choose one of them again by itself, but you
//! still can: one that passes later is taken off the list.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use super::Purpose;

/// Where they're kept, in Anvil's folder.
const FILE: &str = "failed-checks.json";
/// Only the latest are kept.
const KEPT: usize = 100;

/// One model that failed, for one purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// The model's file name: its first file, for a model in parts.
    pub file: String,
    pub purpose: Purpose,
    /// The llama.cpp that ran it (`Assessment::runtime_for`): another one may
    /// run it right.
    pub runtime: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Failures {
    failures: Vec<Failure>,
}

/// Every failure noted here. A file that can't be read counts as none: the
/// list only keeps setup from choosing a model by itself.
pub(super) fn read(root: &Path) -> Vec<Failure> {
    fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Failures>(&bytes).ok())
        .unwrap_or_default()
        .failures
}

/// Notes that a model failed.
pub(super) fn record(root: &Path, failure: Failure) -> Result<()> {
    let mut failures = read(root);
    failures.retain(|old| *old != failure);
    failures.push(failure);
    let extra = failures.len().saturating_sub(KEPT);
    failures.drain(..extra);
    write(root, failures)
}

/// Forgets that a model failed for `purpose`: it passed.
pub(super) fn clear(root: &Path, file: &str, purpose: Purpose) -> Result<()> {
    let mut failures = read(root);
    let before = failures.len();
    failures.retain(|old| old.file != file || old.purpose != purpose);
    if failures.len() == before {
        return Ok(());
    }
    write(root, failures)
}

/// For a phone's app, which runs setup's check itself (`check`): notes how
/// it went for the model file `file`, run by the app's llama.cpp, `engine`
/// (`Device::engine`).
pub fn note_check(
    root: &Path,
    file: &str,
    purpose: Purpose,
    engine: &str,
    passed: bool,
) -> Result<()> {
    if passed {
        return clear(root, file, purpose);
    }
    record(
        root,
        Failure {
            file: file.to_owned(),
            purpose,
            runtime: engine.to_owned(),
        },
    )
}

fn write(root: &Path, failures: Vec<Failure>) -> Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(FILE);
    let unfinished = path.with_extension("json.part");
    fs::write(
        &unfinished,
        serde_json::to_vec_pretty(&Failures { failures })?,
    )?;
    fs::rename(unfinished, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(file: &str, purpose: Purpose) -> Failure {
        Failure {
            file: file.into(),
            purpose,
            runtime: "llama-b13056-bin-macos-arm64.zip".into(),
        }
    }

    #[test]
    fn a_failure_is_kept_once_until_the_model_passes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path()).is_empty());
        let chat = failure("granite-4.0-350m-Q5_K_M.gguf", Purpose::Chat);
        let coding = failure("granite-4.0-350m-Q5_K_M.gguf", Purpose::Coding);
        record(dir.path(), chat.clone()).unwrap();
        record(dir.path(), chat.clone()).unwrap();
        record(dir.path(), coding.clone()).unwrap();
        assert_eq!(read(dir.path()), [chat.clone(), coding]);
        // It passed its coding check after all.
        clear(dir.path(), &chat.file, Purpose::Coding).unwrap();
        assert_eq!(read(dir.path()), [chat]);
        // A file that's broken counts as none, and the next failure replaces it.
        fs::write(dir.path().join(FILE), "{").unwrap();
        assert!(read(dir.path()).is_empty());
        clear(dir.path(), "other.gguf", Purpose::Chat).unwrap();
        record(dir.path(), failure("a.gguf", Purpose::Chat)).unwrap();
        assert_eq!(read(dir.path()).len(), 1);
    }

    #[test]
    fn only_the_latest_failures_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..KEPT + 5 {
            record(dir.path(), failure(&format!("{i}.gguf"), Purpose::Chat)).unwrap();
        }
        let kept = read(dir.path());
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept[0].file, "5.gguf");
    }
}
