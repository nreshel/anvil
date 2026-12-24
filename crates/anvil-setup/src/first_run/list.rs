//! The models Anvil can offer, and how good they are.
//!
//! A job on GitHub makes this list every day from public rankings and Hugging
//! Face (scripts/model-list/build.py). Setup downloads it, and sends nothing
//! about this computer. Without a connection it uses the last one, or the one
//! that came with Anvil.
//!
//! The list comes from outside, so it decides as little as possible. Anvil
//! itself says who may supply a model, builds the address, and knows which
//! llama.cpp to run. An entry that breaks a rule is left out.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "desktop")]
use std::time::Duration;

use super::gguf::Shape;
use super::*;

/// Where the newest list is. A phone's app downloads it itself (`check_list`).
pub const LIST_URL: &str = "https://raw.githubusercontent.com/nreshel/anvil/model-list/models.json";
/// Who may supply the files. The job has the same list.
const PUBLISHERS: [&str; 3] = ["unsloth", "ggml-org", "bartowski"];
/// The list is about 230 KB.
const LARGEST_LIST: u64 = 2 << 20;
const LARGEST_MODEL: u64 = 150 * GIB;
const LARGEST_MTP: u64 = 8 * GIB;
/// The largest projectors, for models of hundreds of billions, are about 2 GiB.
const LARGEST_MMPROJ: u64 = 4 * GIB;
/// Smaller models can't do what Anvil asks: a 270 or 350 million parameter
/// one doesn't say the sky is blue, nor call a tool. The job leaves them
/// out as well; this is for lists from before it did.
const LEAST_PARAMETERS: f64 = 0.5e9;
/// How long a downloaded list is used before asking for the next one.
#[cfg(feature = "desktop")]
const FRESH: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Clone)]
pub(super) struct List {
    /// The day it was made, as 2026-12-10.
    pub built: String,
    pub models: Vec<Model>,
    /// How good a model is for chat and for coding, by `same_name`. It has many
    /// that aren't offered: you may have one of them.
    pub known: BTreeMap<String, [f64; 2]>,
}

#[derive(Clone)]
pub(super) struct Model {
    pub name: String,
    pub license: String,
    /// Where its files are described.
    pub page: String,
    pub shape: Shape,
    pub chat: Rating,
    pub coding: Rating,
    /// The same model at several compressions.
    pub files: Vec<Files>,
    /// A small file beside it that guesses the next few tokens, if it has one.
    pub mtp: Option<Asset>,
    /// The file that lets it see pictures (its projector), if it can.
    pub mmproj: Option<Asset>,
}

#[derive(Clone)]
pub(super) struct Files {
    pub quant: String,
    pub parts: Vec<Asset>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rating {
    /// On the scale of Arena's main board.
    pub points: f64,
    /// Which tests say so. None: worked out from how well it chats.
    pub judges: Vec<String>,
    /// True if those rank every model themselves. Otherwise the results are the
    /// ones its maker published, marked down for that.
    pub ranked: bool,
}

#[derive(Deserialize)]
struct Published {
    schema: u32,
    built: String,
    // One at a time, so one bad entry doesn't cost the whole list.
    models: Vec<serde_json::Value>,
    known: BTreeMap<String, [f64; 2]>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    repo: String,
    revision: String,
    license: String,
    architecture: String,
    /// Not in the oldest lists.
    #[serde(default)]
    parameters: Option<f64>,
    #[serde(flatten)]
    shape: Shape,
    chat: Rating,
    coding: Rating,
    files: Vec<EntryFiles>,
    /// The less usual compressions. Older versions of Anvil don't know them.
    #[serde(default)]
    more_files: Vec<EntryFiles>,
    #[serde(default)]
    mtp_file: Option<EntryPart>,
    #[serde(default)]
    mmproj_file: Option<EntryPart>,
}

#[derive(Deserialize)]
struct EntryFiles {
    quant: String,
    parts: Vec<EntryPart>,
}

#[derive(Deserialize)]
struct EntryPart {
    path: String,
    bytes: u64,
    sha256: String,
}

/// The newest list there is. `runnable` are the kinds of model the llama.cpp
/// that comes with Anvil can run.
#[cfg(feature = "desktop")]
pub(super) fn current(root: &Path, online: bool, runnable: &BTreeSet<String>) -> Result<List> {
    let saved = root.join("model-list.json");
    let age = |path: &Path| path.metadata().ok()?.modified().ok()?.elapsed().ok();
    if online
        && age(&saved).is_none_or(|age| age > FRESH)
        && let Err(error) = refresh(root, &saved, runnable)
    {
        tracing::info!("no new model list: {error:#}");
    }
    newest(fs::read(&saved).ok().as_deref(), runnable)
}

/// The saved list, unless the one that came with Anvil is newer: after an
/// update of Anvil, it may be.
pub(super) fn newest(saved: Option<&[u8]>, runnable: &BTreeSet<String>) -> Result<List> {
    let built_in = parse(include_bytes!("models.json"), runnable)?;
    let saved = saved.and_then(|bytes| parse(bytes, runnable).ok());
    Ok(saved
        .filter(|saved| saved.built >= built_in.built)
        .unwrap_or(built_in))
}

/// Checks a list a phone's app downloaded from `LIST_URL`, before it replaces
/// the saved one. The day it was made, if it's usable.
pub fn check_list(bytes: &[u8], runnable: &BTreeSet<String>) -> Result<String> {
    Ok(parse(bytes, runnable)?.built)
}

/// Replaces the saved list, once the new one has proved usable.
#[cfg(feature = "desktop")]
fn refresh(root: &Path, saved: &Path, runnable: &BTreeSet<String>) -> Result<()> {
    fs::create_dir_all(root)?;
    let file = tempfile::NamedTempFile::new_in(root)?;
    let output = install::utility("curl")?
        .args(["--disable", "--fail", "--silent", "--show-error"])
        .args(["--proto", "=https"])
        .args(["--connect-timeout", "5", "--max-time", "15"])
        .args(["--max-filesize", &LARGEST_LIST.to_string()])
        .arg("--output")
        .arg(file.path())
        .arg(LIST_URL)
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    parse(&fs::read(file.path())?, runnable)?;
    file.persist(saved)?;
    Ok(())
}

pub(super) fn parse(bytes: &[u8], runnable: &BTreeSet<String>) -> Result<List> {
    ensure!(bytes.len() as u64 <= LARGEST_LIST, "The list is too long");
    let list: Published = serde_json::from_slice(bytes)?;
    ensure!(list.schema == 1, "A list for another version of Anvil");
    let date = list.built.as_bytes();
    let is_date = date.len() == 10
        && date.iter().enumerate().all(|(i, byte)| match i {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    ensure!(is_date, "The list has no date");
    let models: Vec<_> = list
        .models
        .into_iter()
        .filter_map(|entry| {
            let entry: Entry = serde_json::from_value(entry).ok()?;
            let big_enough = entry
                .parameters
                .is_none_or(|parameters| parameters >= LEAST_PARAMETERS);
            (big_enough && runnable.contains(&entry.architecture)).then_some(entry)
        })
        .filter_map(checked)
        .collect();
    ensure!(!models.is_empty(), "The list has no usable model");
    let mut known = list.known;
    known.retain(|_, points| points.iter().all(|points| sensible(*points)));
    Ok(List {
        built: list.built,
        models,
        known,
    })
}

impl List {
    /// Adds what the list knows about a model you already have.
    pub fn complete(&self, local: &mut Local) {
        let names = [local.about.name.as_deref(), Some(&local.name)];
        let names: Vec<_> = names.into_iter().flatten().map(same_name).collect();
        let listed = |model: &&Model| names.contains(&same_name(&model.name));
        let Some(model) = self.models.iter().find(listed) else {
            return;
        };
        local.mtp.clone_from(&model.mtp);
        local.mmproj.clone_from(&model.mmproj);
        if let Some(shape) = &mut local.about.shape {
            shape.table_share = model.shape.table_share;
            shape.expert_share = model.shape.expert_share;
        }
    }
}

fn sensible(points: f64) -> bool {
    (500.0..2500.0).contains(&points)
}

/// None if anything in the entry isn't as it should be.
fn checked(entry: Entry) -> Option<Model> {
    let plain = |text: &str| {
        !text.is_empty()
            && text.len() <= 120
            && !text.starts_with('.')
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let hex = |text: &str, length| {
        text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    // Shown in the window.
    let readable = |text: &str| text.len() <= 80 && !text.chars().any(char::is_control);
    let (publisher, repo) = entry.repo.split_once('/')?;
    let shape = &entry.shape;
    let ok = PUBLISHERS.contains(&publisher)
        && plain(repo)
        && hex(&entry.revision, 40)
        && !entry.name.is_empty()
        && readable(&entry.name)
        && readable(&entry.license)
        && (1..1 << 30).contains(&shape.cache_per_token)
        && shape.cache_fixed < 1 << 40
        && shape.trained_context.is_some_and(|ctx| ctx >= 4096)
        && [shape.expert_share, shape.experts_used, shape.table_share]
            .iter()
            .all(|share| (0.0..=1.0).contains(share))
        && shape.expert_share + shape.table_share <= 1.0
        && (1.0..=10.0).contains(&shape.passes)
        && [&entry.chat, &entry.coding].iter().all(|rating| {
            sensible(rating.points) && rating.judges.iter().all(|judge| readable(judge))
        });
    if !ok {
        return None;
    }
    let at = format!(
        "https://huggingface.co/{}/resolve/{}",
        entry.repo, entry.revision
    );
    let asset = |part: EntryPart| {
        let name = part.path.rsplit('/').next()?.to_owned();
        let ok = part.path.split('/').all(plain)
            && name.ends_with(".gguf")
            && hex(&part.sha256, 64)
            && (1..=LARGEST_MODEL).contains(&part.bytes);
        ok.then(|| Asset {
            url: format!("{at}/{}", part.path),
            name,
            bytes: part.bytes,
            sha256: part.sha256,
        })
    };
    // Its quality must be known, or it could be taken for a good one.
    let known = |files: &EntryFiles| rank::loss(&files.quant).is_some();
    // Without it the model still runs. The name keeps it out of your models.
    let mtp = entry.mtp_file.and_then(asset);
    let mtp = mtp.filter(|file| is_mtp(&file.name) && file.bytes <= LARGEST_MTP);
    // Without it the model reads only text. Every publisher calls it
    // "mmproj-F16.gguf" or the like: here it gets its model's name too, so
    // two models' don't overwrite each other in the models folder.
    let mmproj = entry.mmproj_file.and_then(asset);
    let mmproj = mmproj
        .filter(|file| is_mmproj(&file.name) && file.bytes <= LARGEST_MMPROJ)
        .map(|mut file| {
            let rest = file.name["mmproj".len()..].trim_start_matches(['-', '_', '.']);
            file.name = format!("mmproj-{repo}-{rest}");
            file
        });
    let files: Vec<_> = entry
        .files
        .into_iter()
        .chain(entry.more_files.into_iter().filter(known))
        .filter_map(|files| {
            let parts: Option<Vec<_>> = files.parts.into_iter().map(asset).collect();
            let parts = parts.filter(|parts| (1..=32).contains(&parts.len()))?;
            let bytes: u64 = parts.iter().map(|part| part.bytes).sum();
            (readable(&files.quant) && bytes <= LARGEST_MODEL).then_some(Files {
                quant: files.quant,
                parts,
            })
        })
        .collect();
    (!files.is_empty()).then(|| Model {
        page: format!("https://huggingface.co/{}", entry.repo),
        name: entry.name,
        license: entry.license,
        shape: entry.shape,
        chat: entry.chat,
        coding: entry.coding,
        files,
        mtp,
        mmproj,
    })
}

/// True for the name of a file that lets a model see pictures.
pub(super) fn is_mmproj(name: &str) -> bool {
    name.to_lowercase().starts_with("mmproj")
}

/// True for the name of a file that only guesses ahead for another one.
pub(super) fn is_mtp(name: &str) -> bool {
    name.to_lowercase().starts_with("mtp-")
}

/// One spelling for "Qwen3-30B-A3B-Instruct-2507-Q4_K_M" and "Qwen3 30B A3B
/// 2507". The job writes `known` with the same rules (`same_name` there).
pub(super) fn same_name(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let compression = |word: &str| {
        let bits = word.strip_prefix('i').unwrap_or(word).strip_prefix('q');
        matches!(
            word,
            "ud" | "gguf" | "mxfp4" | "tq1" | "bf16" | "f16" | "f32"
        ) || bits.is_some_and(|bits| bits.len() == 1 && bits.as_bytes()[0].is_ascii_digit())
    };
    let mut words = name.split(['-', '_', ' ', '(', ')', ':']);
    let mut same = words.next().unwrap_or_default().to_owned();
    // What follows the compression isn't part of the name.
    for word in words.take_while(|word| !compression(word)) {
        if !matches!(word, "it" | "instruct" | "chat" | "latest" | "ollama") {
            same.push_str(word);
        }
    }
    same.retain(|c| c.is_ascii_alphanumeric());
    same
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn runnable() -> BTreeSet<String> {
        ["qwen35".to_owned()].into()
    }

    fn entry() -> Value {
        json!({
            "name": "Qwen3.5 9B", "repo": "unsloth/Qwen3.5-9B-GGUF", "revision": "a".repeat(40),
            "license": "apache-2.0", "architecture": "qwen35", "context": 262144,
            "cache_per_token": 32768,
            "chat": {"points": 1323, "judges": ["GPQA"], "ranked": false},
            "coding": {"points": 1336, "judges": [], "ranked": false},
            "files": [{"quant": "Q4_K_M", "parts": [
                {"path": "Q4/Qwen3.5-9B-Q4_K_M.gguf", "bytes": 5000000000u64, "sha256": "b".repeat(64)}
            ]}],
        })
    }

    fn list(models: Value) -> Result<List> {
        let list = json!({"schema": 1, "built": "2026-12-10", "models": models,
            "known": {"qwen359b": [1323, 1336], "nonsense": [1, 1e300]}});
        parse(list.to_string().as_bytes(), &runnable())
    }

    #[test]
    fn the_list_that_comes_with_anvil_is_usable() {
        let runtimes: Runtimes = serde_json::from_str(include_str!("runtimes.json")).unwrap();
        let list = parse(include_bytes!("models.json"), &runtimes.architectures).unwrap();
        let raw: Published = serde_json::from_slice(include_bytes!("models.json")).unwrap();
        // Nothing the job writes should break Anvil's rules.
        assert_eq!(list.models.len(), raw.models.len());
        assert_eq!(list.known.len(), raw.known.len());
        assert!(list.models.len() >= 15);
        for model in &list.models {
            assert!(
                list.known.contains_key(&same_name(&model.name)),
                "{}",
                model.name
            );
        }
    }

    #[test]
    fn a_model_too_small_to_work_is_left_out() {
        let sized = |parameters: Option<f64>| {
            let mut entry = entry();
            entry["parameters"] = json!(parameters);
            entry
        };
        let found = list(json!([sized(Some(3.5e8)), sized(Some(6e8)), sized(None)])).unwrap();
        assert_eq!(found.models.len(), 2);
        assert!(list(json!([sized(Some(2.7e8))])).is_err());
    }

    #[test]
    fn an_entry_becomes_a_fixed_address() {
        let list = list(json!([entry()])).unwrap();
        let asset = &list.models[0].files[0].parts[0];
        assert_eq!(asset.name, "Qwen3.5-9B-Q4_K_M.gguf");
        assert_eq!(
            asset.url,
            format!(
                "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/{}/Q4/Qwen3.5-9B-Q4_K_M.gguf",
                "a".repeat(40)
            )
        );
        assert_eq!(list.known.len(), 1);
    }

    #[test]
    fn every_known_compression_counts_and_so_does_a_file_that_guesses_ahead() {
        let part =
            |path: &str| json!({"path": path, "bytes": 3000000000u64, "sha256": "c".repeat(64)});
        let mut entry = entry();
        entry["more_files"] = json!([
            {"quant": "IQ2_M", "parts": [part("a-IQ2_M.gguf")]},
            // How good is it? Taken for a usual one, it would win.
            {"quant": "ZQ0_NEW", "parts": [part("a-ZQ0_NEW.gguf")]},
        ]);
        let one = |entry: &Value| list(json!([entry])).unwrap().models.remove(0);
        assert!(one(&entry).mtp.is_none());
        entry["mtp_file"] = part("MTP/mtp-Qwen3.5-9B-Q8_0.gguf");
        let model = one(&entry);
        let quants: Vec<_> = model.files.iter().map(|files| &files.quant).collect();
        assert_eq!(quants, ["Q4_K_M", "IQ2_M"]);
        assert!(
            model
                .mtp
                .unwrap()
                .url
                .ends_with("/MTP/mtp-Qwen3.5-9B-Q8_0.gguf")
        );
        // A bad one costs only itself.
        for path in ["mtp-../evil.gguf", "mtp-evil.exe", "another-model.gguf"] {
            entry["mtp_file"] = part(path);
            assert!(one(&entry).mtp.is_none(), "{path}");
        }
    }

    #[test]
    fn a_model_that_sees_comes_with_its_projector() {
        let part = |path: &str, bytes: u64| json!({"path": path, "bytes": bytes, "sha256": "d".repeat(64)});
        let mut entry = entry();
        let one = |entry: &Value| list(json!([entry])).unwrap().models.remove(0);
        assert!(one(&entry).mmproj.is_none());
        entry["mmproj_file"] = part("mmproj-F16.gguf", 900_000_000);
        let file = one(&entry).mmproj.unwrap();
        assert!(file.url.ends_with("/mmproj-F16.gguf"));
        // Its own name in the models folder: every model's is "mmproj-F16".
        assert_eq!(file.name, "mmproj-Qwen3.5-9B-GGUF-F16.gguf");
        assert_eq!(file.bytes, 900_000_000);
        // A bad one costs only itself: the model still reads text.
        for (path, bytes) in [
            ("mmproj-../evil.gguf", 1),
            ("mmproj-F16.exe", 1),
            ("Qwen3.5-9B-Q4_K_M.gguf", 1),
            ("mmproj-F32.gguf", 5 * GIB),
        ] {
            entry["mmproj_file"] = part(path, bytes);
            let model = one(&entry);
            assert!(model.mmproj.is_none(), "{path}");
            assert!(!model.files.is_empty());
        }
    }

    #[test]
    fn entries_that_break_a_rule_are_left_out() {
        let broken: [(&str, Value); 14] = [
            ("/repo", json!("someone/Qwen3.5-9B-GGUF")),
            ("/repo", json!("unsloth/../someone")),
            ("/repo", json!("unsloth/a?b")),
            ("/revision", json!("main")),
            ("/architecture", json!("unheard-of")),
            ("/name", json!("two\nlines")),
            ("/context", json!(12)),
            ("/cache_per_token", json!(0)),
            ("/chat/points", json!(99999)),
            ("/files/0/parts/0/path", json!("../../evil.gguf")),
            ("/files/0/parts/0/path", json!("C:\\evil.gguf")),
            ("/files/0/parts/0/path", json!("evil.exe")),
            ("/files/0/parts/0/sha256", json!("B".repeat(64))),
            ("/files/0/parts/0/bytes", json!(u64::MAX)),
        ];
        for (at, value) in broken {
            let mut bad = entry();
            *bad.pointer_mut(at).unwrap() = value;
            // Alone it leaves nothing; with a good one, the good one stays.
            assert!(list(json!([bad])).is_err(), "{at}: {bad}");
            assert_eq!(list(json!([bad, entry()])).unwrap().models.len(), 1);
        }
        assert!(parse(b"<html>", &runnable()).is_err());
        let later = json!({"schema": 2, "built": "2027-01-01", "models": [], "known": {}});
        assert!(parse(later.to_string().as_bytes(), &runnable()).is_err());
    }

    #[test]
    fn a_newer_saved_list_replaces_the_one_that_came_with_anvil() {
        let runtimes: Runtimes = serde_json::from_str(include_str!("runtimes.json")).unwrap();
        let now = |saved: &[u8]| newest(Some(saved), &runtimes.architectures).unwrap();
        let built_in = newest(None, &runtimes.architectures).unwrap().built;
        let saved = |built: &str| {
            let list = json!({"schema": 1, "built": built, "models": [entry()], "known": {}});
            list.to_string().into_bytes()
        };
        assert_eq!(now(&saved("2999-01-01")).built, "2999-01-01");
        assert_eq!(now(&saved("2020-01-01")).built, built_in);
        assert_eq!(now(b"half a li").built, built_in);
        assert_eq!(
            check_list(&saved("2999-01-01"), &runtimes.architectures).unwrap(),
            "2999-01-01"
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn the_saved_list_is_read_from_the_setup_folder() {
        let dir = tempfile::tempdir().unwrap();
        let runtimes: Runtimes = serde_json::from_str(include_str!("runtimes.json")).unwrap();
        let now = || current(dir.path(), false, &runtimes.architectures).unwrap();
        let list = json!({"schema": 1, "built": "2999-01-01", "models": [entry()], "known": {}});
        fs::write(dir.path().join("model-list.json"), list.to_string()).unwrap();
        assert_eq!(now().built, "2999-01-01");
    }

    #[test]
    fn one_model_has_one_name() {
        for name in [
            "Qwen/Qwen3-30B-A3B-Instruct-2507",
            "Qwen3 30B A3B 2507",
            "Qwen3-30B-A3B-Instruct-2507-UD-Q4_K_XL",
            "Qwen3-30B-A3B-Instruct-2507-IQ4_XS-00001-of-00002",
        ] {
            assert_eq!(same_name(name), "qwen330ba3b2507", "{name}");
        }
        // Ollama's names.
        assert_eq!(
            same_name("gpt-oss:20b (Ollama)"),
            same_name("gpt-oss-20b-MXFP4")
        );
        assert_eq!(same_name("qwen4:35b-a3b-q4_K_M"), "qwen435ba3b");
        assert_ne!(same_name("Qwen3.5-4B"), same_name("Qwen3.5-9B"));
    }
}
