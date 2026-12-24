//! The models kept in Anvil's folder (`models` in it), for Settings → Models:
//! what each takes on disk, how fast it ran here, and deleting one. Models
//! are gigabytes each, and setup only ever adds them.
//!
//! Only Anvil's own folder: models you keep elsewhere (Hugging Face's cache,
//! a file you chose) are yours to delete.

use anyhow::{Context, Result, ensure};
use std::fs;
use std::path::{Path, PathBuf};

use super::{Local, entries, list, speeds};

/// What a file in the folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptKind {
    /// A model to chat or code with.
    Model,
    /// A file that goes with a model: its multi-token prediction file, a
    /// vision projector, an embedding model.
    Extra,
    /// A download that didn't finish, or failed its check. Setup starts it
    /// again from the beginning or from where it stopped; until then it only
    /// takes room.
    Unfinished,
}

/// A model in the folder, with all its files.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// The name in the file, or the file's.
    pub name: String,
    pub kind: KeptKind,
    /// The first is the one to load; the rest are its other parts.
    pub files: Vec<PathBuf>,
    pub bytes: u64,
    /// How fast it usually wrote here (`speeds`), if it ran here.
    pub tokens_per_second: Option<f64>,
}

impl Kept {
    /// True if `path` is one of its files.
    pub fn has(&self, path: &Path) -> bool {
        let same = |file: &PathBuf| {
            file == path
                || fs::canonicalize(file)
                    .ok()
                    .is_some_and(|file| fs::canonicalize(path).is_ok_and(|path| path == file))
        };
        self.files.iter().any(same)
    }
}

/// Everything in Anvil's models folder under `root`: models, the largest
/// first, then the files that go with them, then unfinished downloads.
pub fn kept(root: &Path) -> Vec<Kept> {
    let speeds = speeds::measured(root);
    let mut found: Vec<Kept> = Vec::new();
    for path in entries(&root.join("models")) {
        if !path.is_file() {
            continue;
        }
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lower = file.to_ascii_lowercase();
        let bytes = path.metadata().map_or(0, |meta| meta.len());
        if lower.ends_with(".part") || lower.ends_with(".damaged") {
            found.push(Kept {
                name: file,
                kind: KeptKind::Unfinished,
                files: vec![path],
                bytes,
                tokens_per_second: None,
            });
            continue;
        }
        if !lower.ends_with(".gguf") {
            continue;
        }
        // Later parts go with the first.
        if part_of(&file).is_some_and(|(_, index, _)| index > 1) {
            continue;
        }
        let mut files = vec![path.clone()];
        if let Some((prefix, _, count)) = part_of(&file) {
            let folder = path.parent().unwrap_or(Path::new(""));
            files.extend(
                (2..=count)
                    .map(|index| folder.join(format!("{prefix}-{index:05}-of-{count:05}.gguf")))
                    .filter(|part| part.is_file()),
            );
        }
        let bytes = files
            .iter()
            .map(|file| file.metadata().map_or(0, |meta| meta.len()))
            .sum();
        let stem = file.trim_end_matches(".gguf").to_owned();
        let (name, kind) = match Local::from_file(path.clone()) {
            Ok(model) => {
                let extra = model.about.helper
                    || ["mmproj", "embedding", "reranker"]
                        .iter()
                        .any(|tag| lower.contains(tag))
                    || list::is_mtp(&lower);
                let kind = if extra {
                    KeptKind::Extra
                } else {
                    KeptKind::Model
                };
                (model.about.name.clone().unwrap_or(model.name), kind)
            }
            // Not a model Anvil can read: it can still be deleted.
            Err(_) => (stem, KeptKind::Extra),
        };
        found.push(Kept {
            name,
            kind,
            files,
            bytes,
            tokens_per_second: speeds.get(&file).copied(),
        });
    }
    let order = |kind: KeptKind| match kind {
        KeptKind::Model => 0,
        KeptKind::Extra => 1,
        KeptKind::Unfinished => 2,
    };
    found.sort_by(|a, b| {
        order(a.kind)
            .cmp(&order(b.kind))
            .then(b.bytes.cmp(&a.bytes))
            .then(a.name.cmp(&b.name))
    });
    found
}

/// Deletes every file of `kept`. Only files in Anvil's models folder under
/// `root` are deleted: anything else is refused before a file goes.
pub fn delete_kept(root: &Path, kept: &Kept) -> Result<()> {
    let folder = fs::canonicalize(root.join("models")).context("Anvil's models folder")?;
    for file in &kept.files {
        let parent = file
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok());
        ensure!(
            parent.as_deref() == Some(folder.as_path()),
            "{} isn't in Anvil's models folder",
            file.display()
        );
    }
    for file in &kept.files {
        match fs::remove_file(file) {
            Ok(()) => {}
            // Gone already: that's what was asked.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("deleting {}", file.display()));
            }
        }
    }
    Ok(())
}

/// "Qwen3-30B-Q4_K_M-00002-of-00003.gguf" → ("Qwen3-30B-Q4_K_M", 2, 3).
fn part_of(file: &str) -> Option<(&str, u32, u32)> {
    let stem = file.strip_suffix(".gguf")?;
    let (rest, count) = stem.rsplit_once("-of-")?;
    let (prefix, index) = rest.rsplit_once('-')?;
    let (index, count) = (index.parse().ok()?, count.parse().ok()?);
    (index >= 1 && index <= count).then_some((prefix, index, count))
}

#[cfg(test)]
mod tests {
    use super::super::gguf;
    use super::*;

    fn model(path: &Path, name: &str) {
        fs::write(
            path,
            gguf::tests::header("qwen2", name, gguf::tests::QWEN_7B),
        )
        .unwrap();
    }

    #[test]
    fn the_folder_is_listed_by_model_with_all_its_parts() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        fs::create_dir(&models).unwrap();
        model(&models.join("small.gguf"), "");
        model(&models.join("big-00001-of-00002.gguf"), "");
        fs::write(models.join("big-00002-of-00002.gguf"), vec![0; 4096]).unwrap();
        fs::write(models.join("other.gguf.1234.part"), vec![0; 100]).unwrap();
        fs::write(models.join("broken.gguf.damaged"), vec![0; 10]).unwrap();
        fs::write(models.join("notes.txt"), "not a model").unwrap();
        let small = models.join("small.gguf");
        super::super::record_speed(dir.path(), &small, 40, 25.0).unwrap();

        let kept = kept(dir.path());
        let names: Vec<_> = kept
            .iter()
            .map(|kept| (kept.kind, kept.files.len()))
            .collect();
        assert_eq!(
            names,
            [
                (KeptKind::Model, 2),
                (KeptKind::Model, 1),
                (KeptKind::Unfinished, 1),
                (KeptKind::Unfinished, 1),
            ]
        );
        let big = &kept[0];
        assert!(big.has(&models.join("big-00002-of-00002.gguf")));
        assert!(big.bytes > 4096);
        assert_eq!(big.tokens_per_second, None);
        assert_eq!(kept[1].tokens_per_second, Some(25.0));
        assert_eq!(kept[2].bytes, 100);
    }

    #[test]
    fn deleting_takes_every_part_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        fs::create_dir(&models).unwrap();
        model(&models.join("big-00001-of-00002.gguf"), "");
        fs::write(models.join("big-00002-of-00002.gguf"), vec![0; 10]).unwrap();
        model(&models.join("small.gguf"), "");
        let big = kept(dir.path()).remove(0);
        assert_eq!(big.files.len(), 2);
        delete_kept(dir.path(), &big).unwrap();
        let left: Vec<_> = kept(dir.path())
            .into_iter()
            .map(|kept| kept.files)
            .collect();
        assert_eq!(left, [vec![models.join("small.gguf")]]);
        // Deleting it again is fine: it's gone.
        delete_kept(dir.path(), &big).unwrap();
    }

    #[test]
    fn files_outside_the_folder_are_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("models")).unwrap();
        let elsewhere = dir.path().join("yours.gguf");
        model(&elsewhere, "");
        let inside = dir.path().join("models").join("x.gguf");
        model(&inside, "");
        let sneaky = Kept {
            name: "yours".into(),
            kind: KeptKind::Model,
            files: vec![inside.clone(), elsewhere.clone()],
            bytes: 0,
            tokens_per_second: None,
        };
        assert!(delete_kept(dir.path(), &sneaky).is_err());
        assert!(elsewhere.is_file() && inside.is_file());
    }

    #[test]
    fn parts_are_read_from_their_names() {
        assert_eq!(
            part_of("Qwen3-30B-Q4_K_M-00002-of-00003.gguf"),
            Some(("Qwen3-30B-Q4_K_M", 2, 3))
        );
        assert_eq!(part_of("small.gguf"), None);
        assert_eq!(part_of("odd-00004-of-00003.gguf"), None);
    }
}
