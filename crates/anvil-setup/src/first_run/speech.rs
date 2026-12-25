//! Speech into text, on this computer: a small model that Anvil's own
//! llama.cpp runs beside the one you chat with. It's downloaded once, when you
//! first talk, and has a folder of its own: setup's list never offers it.

use super::*;
use anvil_llm::{CancellationToken, admin};
use std::net::TcpListener;
use std::time::Duration;
use tokio::process::{Child, Command};

/// Seconds without a word before the model leaves memory (1.7 GB of it). The
/// server stays, with some 0.1 GB, and loads it again by itself.
const IDLE: &str = "300";
/// How long it may take to start: the first time, all of it is read from disk.
const START: Duration = Duration::from_secs(90);
/// Left free on the disk after the download.
const SPARE: u64 = GIB;

#[derive(Deserialize)]
struct Listed {
    name: String,
    /// The model, then the file that lets it hear.
    files: [Asset; 2],
}

/// The model that listens, and where it's kept.
#[derive(Clone, Debug)]
pub struct Speech {
    root: PathBuf,
    name: String,
    files: [Asset; 2],
}

impl Speech {
    /// `root`: where setup keeps its models.
    pub fn new(root: PathBuf) -> Result<Self> {
        let Listed { name, files } = serde_json::from_str(include_str!("speech.json"))?;
        Ok(Self { root, name, files })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it takes on the disk.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(Asset::bytes).sum()
    }

    fn dir(&self) -> PathBuf {
        self.root.join("speech")
    }

    /// The files in the folder that are whole: they get their name only once
    /// their checksum was right.
    fn have(&self, asset: &Asset) -> bool {
        fs::metadata(self.dir().join(&asset.name)).is_ok_and(|file| file.len() == asset.bytes)
    }

    pub fn installed(&self) -> bool {
        self.files.iter().all(|file| self.have(file))
    }

    /// Downloads what's missing. An interrupted download goes on where it was.
    pub async fn install(&self, cancel: &CancellationToken, status: impl Fn(String)) -> Result<()> {
        let _lock = probe::lock(&self.root).await?;
        let dir = self.dir();
        let missing: u64 = self
            .files
            .iter()
            .filter(|file| !self.have(file))
            .map(|file| {
                let part = fs::metadata(dir.join(file.partial())).map_or(0, |part| part.len());
                file.bytes.saturating_sub(part)
            })
            .sum();
        room(&self.root, missing + SPARE)?;
        for file in &self.files {
            if !self.have(file) {
                install::fetch(&dir, file, cancel, &status).await?;
            }
        }
        self.runtime(cancel, &status).await?;
        Ok(())
    }

    /// Anvil's own llama.cpp, whichever program runs your models: not every
    /// version of it can listen.
    async fn runtime(
        &self,
        cancel: &CancellationToken,
        status: &impl Fn(String),
    ) -> Result<PathBuf> {
        let ours: Runtimes = serde_json::from_str(include_str!("runtimes.json"))?;
        // The one setup downloaded for your models, if it did.
        let here = [true, false].into_iter().find_map(|gpu| {
            let runtime = ours.runtimes.get(&computer::platform(gpu).ok()?)?;
            install::binary(&self.root, runtime)
        });
        if let Some(binary) = here {
            return Ok(binary);
        }
        let gpu = tokio::task::spawn_blocking(|| computer::graphics().is_some()).await?;
        let runtime = ours
            .runtimes
            .get(&computer::platform(gpu)?)
            .context("Anvil has no llama.cpp for this device")?;
        Ok(install::anvils_own(&self.root, runtime, cancel, status)
            .await?
            .path)
    }

    /// Starts listening's server: a moment, or longer the first time.
    pub async fn start(&self) -> Result<Listener> {
        ensure!(self.installed(), "The speech model isn't here any more");
        let server = self.runtime(&CancellationToken::new(), &|_| {}).await?;
        self.start_with(&server).await
    }

    async fn start_with(&self, server: &Path) -> Result<Listener> {
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let log = std::env::temp_dir().join("anvil-speech-server.log");
        let output = fs::File::create(&log)?;
        let [model, ears] = &self.files;
        let mut command = Command::from(install::quiet(server));
        command
            .kill_on_drop(true)
            .args(crate::server_subcommand(server))
            .arg("--model")
            .arg(self.dir().join(&model.name))
            .arg("--mmproj")
            .arg(self.dir().join(&ears.name))
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            // One phrase at a time, and none is asked for twice.
            .args(["--parallel", "1", "--ctx-size", "4096", "--cache-ram", "0"])
            .args(["--jinja", "--no-webui", "--sleep-idle-seconds", IDLE])
            .stderr(output.try_clone()?)
            .stdout(output);
        // A graphics card's own memory is for the model you chat with: that
        // one may fill it.
        if !UNIFIED {
            command.args(["--device", "none", "--no-mmproj-offload"]);
        }
        if let Some(threads) = crate::cores::threads_argument("", crate::cores::performance_cores())
        {
            command.args(threads);
        }
        let mut listener = Listener {
            server: command.spawn().context("Couldn't start llama.cpp")?,
            url: format!("http://127.0.0.1:{port}/v1"),
        };
        let started = tokio::time::Instant::now();
        while !admin::is_ready(&listener.url).await {
            ensure!(
                listener.running(),
                "The speech model didn't start; its log is {}",
                log.display()
            );
            ensure!(
                started.elapsed() < START,
                "The speech model takes too long to start; its log is {}",
                log.display()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(listener)
    }

    /// Deletes the model, and what's left of a download.
    pub fn delete(&self) -> Result<()> {
        let dir = self.dir();
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Fails if the disk with `root` has less than `needed` bytes free.
pub(super) fn room(root: &Path, needed: u64) -> Result<()> {
    let free = free_disk(root)?;
    ensure!(
        free >= needed,
        "It needs {:.1} GB of free disk space, and there are {:.1} GB",
        needed as f64 / GIB as f64,
        free as f64 / GIB as f64
    );
    Ok(())
}

/// The running model. It stops when this goes.
#[derive(Debug)]
pub struct Listener {
    server: Child,
    url: String,
}

impl Listener {
    /// It hasn't stopped by itself.
    pub fn running(&mut self) -> bool {
        matches!(self.server.try_wait(), Ok(None))
    }

    /// Stops it, and waits until it has let go of its files.
    pub async fn stop(mut self) {
        let _ = self.server.kill().await;
    }

    /// Where it listens, for `anvil_llm::admin::transcribe`.
    pub fn url(&self) -> &str {
        &self.url
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_here_once_both_files_are_whole() {
        let root = tempfile::tempdir().unwrap();
        let mut speech = Speech::new(root.path().to_owned()).unwrap();
        assert!(!speech.installed());
        assert!(speech.bytes() > 900 << 20, "{}", speech.bytes());
        for (file, bytes) in speech.files.iter_mut().zip([3, 2]) {
            file.bytes = bytes;
        }
        fs::create_dir(speech.dir()).unwrap();
        let [model, ears] = speech.files.clone();
        fs::write(speech.dir().join(&model.name), "abc").unwrap();
        fs::write(speech.dir().join(&ears.name), "a").unwrap();
        assert!(!speech.installed(), "the second file isn't whole");
        fs::write(speech.dir().join(&ears.name), "ab").unwrap();
        assert!(speech.installed());
        // It's in none of the lists of models to chat with.
        assert!(kept(root.path()).is_empty());
        speech.delete().unwrap();
        assert!(!speech.installed());
        speech.delete().unwrap();
    }

    /// `ANVIL_LLAMA_SERVER` and `ANVIL_SPEECH` (a folder with the model's two
    /// files, and `sample.wav`, someone talking).
    #[tokio::test]
    #[ignore = "needs llama-server and the speech model"]
    async fn it_writes_down_what_was_said() {
        let given = |name| PathBuf::from(std::env::var_os(name).unwrap());
        let folder = given("ANVIL_SPEECH");
        let speech = Speech::new(folder.parent().unwrap().to_owned()).unwrap();
        assert!(speech.installed(), "{}", speech.dir().display());
        let server = given("ANVIL_LLAMA_SERVER");
        let mut listener = speech.start_with(&server).await.unwrap();
        let sound = fs::read(folder.join("sample.wav")).unwrap();
        let text = admin::transcribe(listener.url(), sound).await.unwrap();
        println!("{text}");
        assert!(text.split_whitespace().count() > 5, "{text}");
        assert!(listener.running());
    }
}
