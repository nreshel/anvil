//! The models kept in Anvil's folder (`models` in it), for Settings → Models:
//! what each takes on disk, how fast it ran here, and deleting one. Models
//! are gigabytes each, and setup only ever adds them.
//!
//! Only Anvil's own folder is deleted from: models you keep elsewhere
//! (Hugging Face's cache, Ollama, LM Studio, a file you chose) are listed
//! (`elsewhere`), and are yours to delete.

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
    /// A model's files that help it, in the folder: the one that lets it see
    /// pictures (its projector), the one that guesses ahead (MTP). They go
    /// with it, unless another model here uses them too.
    pub extras: Vec<PathBuf>,
    /// Its files and its extras.
    pub bytes: u64,
    /// How fast it usually wrote here (`speeds`), if it ran here.
    pub tokens_per_second: Option<f64>,
    /// It has its projector here: it sees pictures.
    pub sees: bool,
}

impl Kept {
    /// True if `path` is one of its files, or of its extras.
    pub fn has(&self, path: &Path) -> bool {
        let same = |file: &PathBuf| {
            file == path
                || fs::canonicalize(file)
                    .ok()
                    .is_some_and(|file| fs::canonicalize(path).is_ok_and(|path| path == file))
        };
        self.files.iter().chain(&self.extras).any(same)
    }
}

/// Everything in Anvil's models folder under `root`: models, the largest
/// first, then the files that go with them, then unfinished downloads.
pub fn kept(root: &Path) -> Vec<Kept> {
    let speeds = speeds::measured(root);
    let list = listed(root);
    let mut found: Vec<Kept> = Vec::new();
    // Each model's file, and the names of the files the list says help it.
    let mut helpers: Vec<(PathBuf, String, bool)> = Vec::new();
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
                extras: Vec::new(),
                sees: false,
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
            Ok(mut model) => {
                if let Some(list) = &list {
                    list.complete(&mut model);
                }
                let helps = [(&model.mmproj, true), (&model.mtp, false)];
                for (asset, sees) in helps {
                    if let Some(asset) = asset {
                        helpers.push((path.clone(), asset.name.clone(), sees));
                    }
                }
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
            extras: Vec::new(),
            sees: false,
        });
    }
    attach_extras(&mut found, &helpers);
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

/// Moves the extras that help a model into its line: those the list names
/// for it, and a projector named after it ("mmproj-Qwen3.5-9B-GGUF-F16.gguf"
/// for "Qwen3.5-9B-Q4_K_M.gguf"). One that helps several stays with each.
fn attach_extras(found: &mut Vec<Kept>, helpers: &[(PathBuf, String, bool)]) {
    let file_name = |path: &PathBuf| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let extras: Vec<(PathBuf, u64)> = found
        .iter()
        .filter(|kept| kept.kind == KeptKind::Extra && kept.files.len() == 1)
        .map(|kept| (kept.files[0].clone(), kept.bytes))
        .collect();
    let mut attached = Vec::new();
    for model in found.iter_mut().filter(|kept| kept.kind == KeptKind::Model) {
        let stem = file_name(&model.files[0]).to_lowercase();
        for (extra, bytes) in &extras {
            let name = file_name(extra);
            let listed = helpers
                .iter()
                .find(|(path, helper, _)| *path == model.files[0] && *helper == name);
            let named = list::is_mmproj(&name)
                && projector_base(&name).is_some_and(|base| stem.starts_with(&base));
            if listed.is_some() || named {
                model.extras.push(extra.clone());
                model.bytes += bytes;
                model.sees |= listed.map_or(named, |(_, _, sees)| *sees);
                attached.push(extra.clone());
            }
        }
    }
    found.retain(|kept| kept.kind != KeptKind::Extra || !attached.contains(&kept.files[0]));
}

/// "mmproj-Qwen3.5-9B-GGUF-F16.gguf" → "qwen3.5-9b-": the start of its
/// model's file names. None for a projector that doesn't say whose it is.
fn projector_base(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    let rest = lower.strip_prefix("mmproj-")?;
    let (repo, _) = rest.split_once("-gguf")?;
    (!repo.is_empty()).then(|| format!("{repo}-"))
}

/// The model list setup has, to know which files help which model. Only a
/// computer has setup's runtime list.
fn listed(root: &Path) -> Option<list::List> {
    #[cfg(feature = "desktop")]
    {
        let runtimes: super::Runtimes = serde_json::from_str(include_str!("runtimes.json")).ok()?;
        let saved = fs::read(root.join("model-list.json")).ok();
        list::newest(saved.as_deref(), &runtimes.architectures).ok()
    }
    #[cfg(not(feature = "desktop"))]
    {
        let _ = root;
        None
    }
}

/// Deletes every file of `kept`, and its extras that no other model in the
/// folder uses. Only files in Anvil's models folder under `root` are
/// deleted: anything else is refused before a file goes.
pub fn delete_kept(root: &Path, kept: &Kept) -> Result<()> {
    let folder = fs::canonicalize(root.join("models")).context("Anvil's models folder")?;
    let others: Vec<PathBuf> = self::kept(root)
        .into_iter()
        .filter(|other| other.files != kept.files)
        .flat_map(|other| other.extras)
        .collect();
    let extras = kept.extras.iter().filter(|extra| !others.contains(extra));
    let files: Vec<&PathBuf> = kept.files.iter().chain(extras).collect();
    for file in &files {
        let parent = file
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok());
        ensure!(
            parent.as_deref() == Some(folder.as_path()),
            "{} isn't in Anvil's models folder",
            file.display()
        );
    }
    for file in files {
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

/// A model on this computer outside Anvil's folder: listed, never deleted
/// here.
#[cfg(feature = "desktop")]
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub name: String,
    pub path: PathBuf,
    /// All its parts.
    pub bytes: u64,
    /// Who keeps it: "Ollama", "LM Studio", "Hugging Face", or "Your file".
    pub place: &'static str,
    pub tokens_per_second: Option<f64>,
}

/// The models setup would find outside Anvil's folder: the files your
/// settings name, and those of Hugging Face, Ollama and LM Studio. The
/// largest first. Reads a few MB of each, so not on the window's thread.
#[cfg(feature = "desktop")]
pub fn elsewhere(root: &Path, config: Option<&anvil_config::Config>) -> Vec<Found> {
    use super::computer::{hub_caches, lm_studio, ollama_dir, on_disk};
    let anvil = root.join("models");
    let anvil = fs::canonicalize(&anvil).unwrap_or(anvil);
    let speeds = speeds::measured(root);
    let (ollama, hub, lm) = (ollama_dir(), hub_caches(), lm_studio());
    let mut found: Vec<Found> = on_disk(root, config)
        .into_iter()
        .filter(|local| {
            let real = fs::canonicalize(&local.path).unwrap_or_else(|_| local.path.clone());
            !real.starts_with(&anvil)
        })
        .map(|local| {
            let path = &local.path;
            let place = if ollama.as_ref().is_some_and(|dir| path.starts_with(dir)) {
                "Ollama"
            } else if hub.iter().any(|dir| path.starts_with(dir)) {
                "Hugging Face"
            } else if lm.iter().any(|dir| path.starts_with(dir)) {
                "LM Studio"
            } else {
                "Your file"
            };
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            Found {
                tokens_per_second: file.and_then(|file| speeds.get(&file).copied()),
                name: local.name,
                bytes: local.bytes,
                path: local.path,
                place,
            }
        })
        .collect();
    found.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
    found
}

/// "Qwen3-30B-Q4_K_M-00002-of-00003.gguf" → ("Qwen3-30B-Q4_K_M", 2, 3).
pub(super) fn part_of(file: &str) -> Option<(&str, u32, u32)> {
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
            extras: Vec::new(),
            sees: false,
        };
        assert!(delete_kept(dir.path(), &sneaky).is_err());
        assert!(elsewhere.is_file() && inside.is_file());
    }

    #[test]
    fn a_projector_goes_with_its_models_and_last_of_all() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        fs::create_dir(&models).unwrap();
        model(&models.join("Qwen3.5-9B-Q4_K_M.gguf"), "");
        model(&models.join("Qwen3.5-9B-Q8_0.gguf"), "");
        let projector = models.join("mmproj-Qwen3.5-9B-GGUF-F16.gguf");
        model(&projector, "");
        // Whose it is can't be told: it stays a line of its own.
        model(&models.join("mmproj-F16.gguf"), "");

        let kept = kept(dir.path());
        let lines: Vec<_> = kept
            .iter()
            .map(|kept| (kept.kind, kept.extras.len(), kept.sees))
            .collect();
        assert_eq!(
            lines,
            [
                (KeptKind::Model, 1, true),
                (KeptKind::Model, 1, true),
                (KeptKind::Extra, 0, false),
            ]
        );
        let size = |path: &Path| path.metadata().unwrap().len();
        let q8 = kept
            .iter()
            .find(|k| k.files[0].ends_with("Qwen3.5-9B-Q8_0.gguf"))
            .unwrap();
        assert_eq!(q8.bytes, size(&q8.files[0]) + size(&projector));
        assert!(q8.has(&projector));

        // The other one still needs it.
        delete_kept(dir.path(), q8).unwrap();
        assert!(projector.is_file());
        let q4 = self::kept(dir.path()).remove(0);
        assert!(q4.files[0].ends_with("Qwen3.5-9B-Q4_K_M.gguf"));
        delete_kept(dir.path(), &q4).unwrap();
        assert!(!projector.exists());
        assert!(models.join("mmproj-F16.gguf").is_file());
    }

    #[test]
    #[cfg(feature = "desktop")]
    fn models_elsewhere_are_listed_with_who_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("setup");
        fs::create_dir_all(root.join("models")).unwrap();
        let ours = root.join("models/ours.gguf");
        model(&ours, "");
        let yours = dir.path().join("yours.gguf");
        model(&yours, "");
        super::super::record_speed(&root, &yours, 40, 31.0).unwrap();
        let mut text = include_str!("defaults.toml").to_owned();
        for (name, path) in [("mine", &yours), ("chat", &ours)] {
            text += &format!(
                "\n[profiles.{name}]\nbackend = \"llama-server\"\n\
                 base_url = \"http://127.0.0.1:8080/v1\"\nmodel = \"{name}\"\n\
                 model_path = {path:?}\n"
            );
        }
        let config: anvil_config::Config = toml::from_str(&text).unwrap();

        let found = elsewhere(&root, Some(&config));
        let yours_found: Vec<_> = found.iter().filter(|found| found.path == yours).collect();
        assert_eq!(yours_found.len(), 1);
        assert_eq!(yours_found[0].place, "Your file");
        assert_eq!(yours_found[0].tokens_per_second, Some(31.0));
        assert!(yours_found[0].bytes > 0);
        // Anvil's own are in the other list.
        assert!(found.iter().all(|found| found.path != ours));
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
