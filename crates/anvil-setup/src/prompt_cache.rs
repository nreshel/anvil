//! What a model has read, kept in a file while the model is closed.
//!
//! llama-server keeps the last prompt's cache in memory, so a chat or a task
//! that starts the same is only read from its first difference. Closing the
//! model lost that, and with one model open at a time, that's at every switch.
//! So llama-server writes the cache to a file before Anvil closes it, and
//! reads it back after the next load. A long prompt is back in a fraction of a
//! second, not read again for many.
//!
//! One file per profile, in `~/.anvil/prompt-cache/`. A file from another
//! model or other settings would be refused, or worse, be wrong, so the name
//! holds a hash of all that must match. It holds the size too: llama-server
//! crashes on a file that was cut short.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anvil_config::{Profile, ServerConfig};
use anvil_llm::{LlmError, admin};

/// The largest are a few GB on a fast disk.
const SAVE_LIMIT: Duration = Duration::from_secs(20);
const RESTORE_LIMIT: Duration = Duration::from_secs(30);
/// Reading this many tokens again takes no time worth a file.
const MIN_TOKENS: u64 = 512;
/// A cache can take several GB: only where that's no trouble.
const MIN_FREE_DISK: u64 = 10 << 30;
/// Files of models you no longer use go away after this.
const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A save that never finished: another Anvil's may still be going on.
const UNFINISHED_FOR: Duration = Duration::from_secs(60 * 60);

/// The one folder on this computer. `None`: no home folder.
pub(crate) fn folder() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".anvil").join("prompt-cache"))
}

/// Deletes every kept cache.
pub(crate) fn clear(folder: &Path) {
    remove(folder, |_, _| true);
}

/// Where one profile's cache goes, as long as nothing about it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    folder: PathBuf,
    /// The profile's part of the file's name.
    profile: String,
    hash: u64,
}

/// How restoring went.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Restored {
    /// So many tokens needn't be read again.
    Tokens(u64),
    /// There was no file, or llama-server refused it. Nothing changed.
    Nothing,
    /// llama-server stopped answering: it has to be started again. The file
    /// is gone, so that won't happen twice.
    Broke,
}

impl Slot {
    /// For the llama-server that `binary` and `args` start. `None` if its
    /// cache isn't kept.
    pub(crate) fn new(
        folder: &Path,
        name: &str,
        profile: &Profile,
        server: &ServerConfig,
        binary: &Path,
        args: &[String],
    ) -> Option<Self> {
        let kept = server.keep_prompt
            // With more slots, the project's prompt may be in any of them.
            && server.parallel == 1
            // The model's draft part has a cache of its own, which isn't saved.
            && profile.mtp_tokens.is_none()
            // Yours to manage.
            && !crate::settings::mentions(&server.extra_args, "--slot-save-path");
        if !kept {
            return None;
        }
        let mut hash = DefaultHasher::new();
        args.hash(&mut hash);
        // The model's file, and any other: another version under the same name
        // is another model.
        for file in std::iter::once(binary).chain(args.iter().map(Path::new)) {
            if let Ok(about) = fs::metadata(file)
                && about.is_file()
            {
                (about.len(), about.modified().ok()).hash(&mut hash);
            }
        }
        let safe = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
        let mut plain: String = name.chars().map(safe).take(40).collect();
        if plain != name {
            // "a b" and "a_b" aren't the same profile.
            let mut own = DefaultHasher::new();
            name.hash(&mut own);
            plain.push_str(&format!("_{:x}", own.finish()));
        }
        Some(Self {
            folder: folder.to_path_buf(),
            profile: plain,
            hash: hash.finish(),
        })
    }

    /// What llama-server needs to be told, with the folder made. `None` if it
    /// can't be made: llama-server wouldn't start without it.
    pub(crate) fn arguments(&self) -> Option<[String; 2]> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        // Your chats' words are in there.
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&self.folder).ok()?;
        Some(["--slot-save-path".into(), self.folder.to_str()?.to_string()])
    }

    /// Saves what the model at `url` has read. It's worth a try, no more:
    /// whatever goes wrong, the prompt is just read again.
    pub(crate) async fn save(&self, url: &str) {
        // Can't tell: then it's not worth the risk either.
        if crate::first_run::free_disk(&self.folder).unwrap_or(0) < MIN_FREE_DISK {
            return;
        }
        let part = format!("{}-{:016x}.part", self.profile, self.hash);
        let path = self.folder.join(&part);
        let saved = tokio::time::timeout(SAVE_LIMIT, admin::save_prompt_cache(url, &part)).await;
        let kept = match saved {
            Ok(Ok(saved)) => {
                let whole = fs::metadata(&path).is_ok_and(|file| file.len() == saved.bytes);
                (whole && saved.tokens >= MIN_TOKENS).then_some(saved)
            }
            // Pictures, on most versions: "not supported by multimodal".
            Ok(Err(error)) => {
                tracing::debug!(%error, "the prompt's cache wasn't saved");
                None
            }
            Err(_) => {
                tracing::debug!("saving the prompt's cache took too long");
                None
            }
        };
        let Some(saved) = kept else {
            // An older file may still start the same as the next prompt.
            let _ = fs::remove_file(&path);
            return;
        };
        self.forget();
        let whole = self.folder.join(self.file_name(saved.bytes));
        if let Err(error) = fs::rename(&path, whole) {
            tracing::debug!(%error, "the prompt's cache wasn't kept");
            let _ = fs::remove_file(&path);
        }
        tidy(&self.folder);
    }

    /// Gives the model at `url`, just loaded, what it had read before.
    pub(crate) async fn restore(&self, url: &str) -> Restored {
        let Some(file) = self.find() else {
            return Restored::Nothing;
        };
        let asked = admin::restore_prompt_cache(url, &file);
        let error = match tokio::time::timeout(RESTORE_LIMIT, asked).await {
            Ok(Ok(tokens)) => return Restored::Tokens(tokens),
            Ok(Err(error)) => Some(error),
            Err(_) => None,
        };
        tracing::debug!(?error, file, "the prompt's cache wasn't restored");
        let _ = fs::remove_file(self.folder.join(&file));
        match error {
            // It said no, and goes on.
            Some(LlmError::Http { .. } | LlmError::BadResponse(_)) => Restored::Nothing,
            _ => Restored::Broke,
        }
    }

    fn file_name(&self, bytes: u64) -> String {
        format!("{}-{:016x}-{bytes}.bin", self.profile, self.hash)
    }

    /// The whole file for just this model and these settings.
    fn find(&self) -> Option<String> {
        let files = fs::read_dir(&self.folder).ok()?;
        files.flatten().find_map(|file| {
            let name = file.file_name().into_string().ok()?;
            (name == self.file_name(file.metadata().ok()?.len())).then_some(name)
        })
    }

    /// Deletes this profile's files, those with other settings too.
    fn forget(&self) {
        remove(&self.folder, |name, _| {
            // The hash and the size have no "-" in them.
            name.strip_suffix(".bin")
                .and_then(|name| name.rsplitn(3, '-').nth(2))
                .is_some_and(|profile| profile == self.profile)
        });
    }
}

/// Deletes what's old, and saves that never finished.
fn tidy(folder: &Path) {
    remove(folder, |name, age| {
        let limit = if name.ends_with(".part") {
            UNFINISHED_FOR
        } else {
            KEPT_FOR
        };
        age > limit
    });
}

/// Deletes the caches that `which` is true for, given the name and age. Other
/// files in the folder aren't ours.
fn remove(folder: &Path, which: impl Fn(&str, Duration) -> bool) {
    let now = SystemTime::now();
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let Some(name) = name.to_str() else { continue };
        let changed = file.metadata().and_then(|about| about.modified());
        let age = changed.map(|then| now.duration_since(then).unwrap_or_default());
        if (name.ends_with(".bin") || name.ends_with(".part"))
            && which(name, age.unwrap_or_default())
            && let Err(error) = fs::remove_file(file.path())
        {
            tracing::debug!(%error, name, "a prompt's cache wasn't deleted");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_config::Config;
    use std::io::{Read, Write};

    fn config() -> Config {
        Config::from_toml(include_str!("../../../anvil.toml"), Path::new(".")).unwrap()
    }

    fn slot_of(folder: &Path, config: &Config, name: &str, args: &[&str]) -> Option<Slot> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let profile = &config.profiles["gpt-oss-20b"];
        let binary = Path::new("no/llama-server");
        Slot::new(folder, name, profile, &config.server, binary, &args)
    }

    fn names(folder: &Path) -> Vec<String> {
        let files = fs::read_dir(folder).unwrap().flatten();
        let mut names: Vec<_> = files
            .map(|file| file.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Answers each request with the next of `replies`, or, for `None`, hangs
    /// up as a crashed server does. A save writes `written` bytes first.
    fn server(folder: &Path, written: usize, replies: Vec<Option<(u16, String)>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let folder = folder.to_path_buf();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = String::new();
                while !request.ends_with('}') {
                    let mut buffer = [0; 1024];
                    let read = stream.read(&mut buffer).unwrap();
                    request.push_str(std::str::from_utf8(&buffer[..read]).unwrap());
                }
                if request.contains("action=save") {
                    let (_, body) = request.split_once("\r\n\r\n").unwrap();
                    let body: serde_json::Value = serde_json::from_str(body).unwrap();
                    let file = folder.join(body["filename"].as_str().unwrap());
                    fs::write(file, vec![1; written]).unwrap();
                }
                if let Some((status, body)) = reply {
                    let length = body.len();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\nContent-Length: {length}\r\n\
                         Connection: close\r\n\r\n{body}"
                    );
                }
            }
        });
        url
    }

    fn saved(tokens: u64, bytes: u64) -> Option<(u16, String)> {
        let body = format!(r#"{{"n_saved":{tokens},"n_written":{bytes}}}"#);
        Some((200, body))
    }

    #[test]
    fn another_model_or_setting_is_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = config();
        let model = dir.path().join("m.gguf");
        fs::write(&model, "one").unwrap();
        let model = model.to_str().unwrap();
        let slot = |args: &[&str]| slot_of(dir.path(), &config, "small", args).unwrap();
        let first = slot(&["--model", model, "--ctx-size", "8192"]);
        assert_eq!(first, slot(&["--model", model, "--ctx-size", "8192"]));
        assert_ne!(first, slot(&["--model", model, "--ctx-size", "4096"]));
        // A newer file of the model, under the same name.
        fs::write(model, "newer").unwrap();
        assert_ne!(first, slot(&["--model", model, "--ctx-size", "8192"]));
        // Names that look alike once they're file names.
        let named = |name| slot_of(dir.path(), &config, name, &[]).unwrap().profile;
        assert_eq!(named("small"), "small");
        assert_ne!(named("a b"), named("a_b"));
        assert_ne!(named("a-b"), named("a_b"));
    }

    #[test]
    fn some_servers_prompts_arent_kept() {
        let dir = tempfile::tempdir().unwrap();
        let kept = |change: fn(&mut Config)| {
            let mut config = config();
            change(&mut config);
            slot_of(dir.path(), &config, "small", &[]).is_some()
        };
        assert!(kept(|_| ()));
        assert!(!kept(|config| config.server.keep_prompt = false));
        assert!(!kept(|config| config.server.parallel = 2));
        assert!(!kept(
            |config| config.server.extra_args = "--slot-save-path x".into()
        ));
        assert!(!kept(|config| {
            config.profiles.get_mut("gpt-oss-20b").unwrap().mtp_tokens = Some(3);
        }));
    }

    #[tokio::test]
    async fn a_whole_save_replaces_the_last_and_is_restored() {
        let dir = tempfile::tempdir().unwrap();
        // No room here means nothing is saved, which is right, but no test.
        if crate::first_run::free_disk(dir.path()).unwrap_or(0) < MIN_FREE_DISK {
            return;
        }
        let config = config();
        let slot = slot_of(dir.path(), &config, "small", &["--ctx-size", "8192"]).unwrap();
        for old in ["small-0123-5.bin", "small-er-0123-5.bin", "notes.txt"] {
            fs::write(dir.path().join(old), "12345").unwrap();
        }
        let restored = Some((200, r#"{"n_restored":3000}"#.to_string()));
        let url = server(dir.path(), 100, vec![saved(3000, 100), restored]);
        slot.save(&url).await;
        let file = slot.file_name(100);
        // Another profile's stays, and what isn't ours.
        assert_eq!(names(dir.path()), {
            let mut left = vec!["notes.txt".to_string(), "small-er-0123-5.bin".into()];
            left.push(file.clone());
            left.sort();
            left
        });
        assert_eq!(slot.restore(&url).await, Restored::Tokens(3000));

        // Cut short, a short prompt, or refused: the last one stays.
        let refused = Some((501, "not supported by multimodal".to_string()));
        let url = server(
            dir.path(),
            60,
            vec![saved(3000, 100), saved(9, 60), refused],
        );
        for _ in 0..3 {
            slot.save(&url).await;
            assert!(names(dir.path()).contains(&file));
            assert_eq!(names(dir.path()).len(), 3);
        }

        clear(dir.path());
        assert_eq!(names(dir.path()), ["notes.txt"]);
    }

    #[tokio::test]
    async fn a_bad_file_is_tried_once_at_most() {
        let dir = tempfile::tempdir().unwrap();
        let config = config();
        let slot = slot_of(dir.path(), &config, "small", &[]).unwrap();
        let nowhere = "http://127.0.0.1:9/v1";
        assert_eq!(slot.restore(nowhere).await, Restored::Nothing);
        // Cut short since: it isn't even tried, as llama-server would crash.
        let file = dir.path().join(slot.file_name(100));
        fs::write(&file, [1; 50]).unwrap();
        assert_eq!(slot.restore(nowhere).await, Restored::Nothing);

        let refused = Some((400, "Unable to restore slot".to_string()));
        let url = server(dir.path(), 0, vec![refused, None]);
        for outcome in [Restored::Nothing, Restored::Broke] {
            fs::write(&file, [1; 100]).unwrap();
            assert_eq!(slot.restore(&url).await, outcome);
            assert!(!file.exists());
        }
    }
}
