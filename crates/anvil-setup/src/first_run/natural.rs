//! The natural voice on this computer (`anvil-voice`): its files, and ONNX
//! Runtime, which runs it. Downloaded once, when you ask for it in Settings,
//! into a folder of their own.

use super::*;
use anvil_llm::CancellationToken;
use anvil_voice::VoiceModel;

/// Left free on the disk after the download.
const SPARE: u64 = GIB;

/// ONNX Runtime, as its makers publish it.
#[derive(Clone, Debug, Deserialize)]
struct Engine {
    archive: Asset,
    /// Which file in the archive is the library. The rest isn't needed.
    library: String,
}

/// The voice, and where it's kept.
#[derive(Clone, Debug)]
pub struct Natural {
    root: PathBuf,
    name: String,
    files: Vec<Asset>,
    engine: Engine,
}

impl Natural {
    /// `root`: where setup keeps its models. None on a computer that ONNX
    /// Runtime isn't published for.
    pub fn new(root: PathBuf) -> Result<Option<Self>> {
        let mut engines: BTreeMap<String, Engine> =
            serde_json::from_str(include_str!("onnxruntime.json"))?;
        let here = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let Some(engine) = engines.remove(&here) else {
            return Ok(None);
        };
        let model = VoiceModel::new()?;
        let files = model.files.into_iter().map(|file| Asset {
            name: file.name,
            bytes: file.bytes,
            sha256: file.sha256,
            url: file.url,
        });
        Ok(Some(Self {
            root,
            name: model.name,
            files: files.collect(),
            engine,
        }))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What there is to download, all of it.
    pub fn bytes(&self) -> u64 {
        let files = self.files.iter().map(Asset::bytes).sum::<u64>();
        files + self.engine.archive.bytes
    }

    /// Where the voice's files are.
    pub fn dir(&self) -> PathBuf {
        self.root.join("voice")
    }

    /// ONNX Runtime. Named after its archive's checksum: another version is
    /// another file.
    pub fn library(&self) -> PathBuf {
        let end = if cfg!(windows) {
            "dll"
        } else if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let version = &self.engine.archive.sha256[..16];
        self.dir().join(format!("onnxruntime-{version}.{end}"))
    }

    /// A file gets its name only once its checksum was right.
    fn have(&self, asset: &Asset) -> bool {
        fs::metadata(self.dir().join(&asset.name)).is_ok_and(|file| file.len() == asset.bytes)
    }

    pub fn installed(&self) -> bool {
        self.library().is_file() && self.files.iter().all(|file| self.have(file))
    }

    /// Downloads what's missing. An interrupted download goes on where it was.
    pub async fn install(&self, cancel: &CancellationToken, status: impl Fn(String)) -> Result<()> {
        let _lock = probe::lock(&self.root).await?;
        let dir = self.dir();
        let engine = (!self.library().is_file()).then_some(&self.engine.archive);
        let files = self.files.iter().filter(|file| !self.have(file));
        let missing: u64 = (files.chain(engine))
            .map(|file| {
                let part = fs::metadata(dir.join(file.partial())).map_or(0, |part| part.len());
                file.bytes.saturating_sub(part)
            })
            .sum();
        speech::room(&self.root, missing + SPARE)?;
        if engine.is_some() {
            self.unpack(cancel, &status).await?;
        }
        for file in &self.files {
            if !self.have(file) {
                install::fetch(&dir, file, cancel, &status).await?;
            }
        }
        Ok(())
    }

    /// Gets ONNX Runtime, and its library out of the archive.
    async fn unpack(&self, cancel: &CancellationToken, status: &impl Fn(String)) -> Result<()> {
        let dir = self.dir();
        let archive = install::fetch(&dir, &self.engine.archive, cancel, status).await?;
        let staging = tempfile::tempdir_in(&dir)?;
        let out = tokio::process::Command::from(install::utility("tar")?)
            .kill_on_drop(true)
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(staging.path())
            .arg(&self.engine.library)
            .output()
            .await?;
        ensure!(
            out.status.success(),
            "Couldn't unpack {}: {}",
            self.engine.archive.name,
            String::from_utf8_lossy(&out.stderr)
        );
        fs::rename(staging.path().join(&self.engine.library), self.library())?;
        fs::remove_file(archive)?;
        Ok(())
    }

    /// Deletes the voice, and what's left of a download. Windows keeps the
    /// library while Anvil has it open: that one goes the next time.
    pub fn delete(&self) -> Result<()> {
        let library = self.library();
        for file in entries(&self.dir()) {
            if file != library && file.is_file() {
                fs::remove_file(file)?;
            }
        }
        if fs::remove_file(library).is_ok() {
            // Empty now, unless something else is in it: then it stays.
            let _ = fs::remove_dir(self.dir());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice of two small files and an engine, which are all here.
    fn small(root: &Path) -> Natural {
        let mut natural = Natural::new(root.to_owned()).unwrap().unwrap();
        natural.files.truncate(2);
        fs::create_dir_all(natural.dir()).unwrap();
        for file in &mut natural.files {
            file.bytes = 3;
            fs::write(root.join("voice").join(&file.name), "abc").unwrap();
        }
        fs::write(natural.library(), "engine").unwrap();
        natural
    }

    #[test]
    fn every_computers_engine_is_listed() {
        let engines: BTreeMap<String, Engine> =
            serde_json::from_str(include_str!("onnxruntime.json")).unwrap();
        for computer in [
            "macos-aarch64",
            "macos-x86_64",
            "windows-x86_64",
            "windows-aarch64",
        ] {
            let engine = &engines[computer];
            assert_eq!(engine.archive.sha256.len(), 64, "{computer}");
            assert!(engine.library.contains("/lib/"), "{computer}");
        }
    }

    #[test]
    fn a_voice_is_here_once_all_of_it_is() {
        let root = tempfile::tempdir().unwrap();
        let natural = Natural::new(root.path().to_owned()).unwrap().unwrap();
        assert!(!natural.installed());
        assert!(natural.bytes() > 400_000_000, "{}", natural.bytes());

        let natural = small(root.path());
        assert!(natural.installed());
        fs::write(natural.dir().join(&natural.files[1].name), "ab").unwrap();
        assert!(!natural.installed(), "the second file isn't whole");
        let natural = small(root.path());
        fs::remove_file(natural.library()).unwrap();
        assert!(!natural.installed(), "nothing runs it");

        let natural = small(root.path());
        // It's in none of the lists of models to chat with.
        assert!(kept(root.path()).is_empty());
        natural.delete().unwrap();
        assert!(!natural.installed() && !natural.dir().exists());
        natural.delete().unwrap();
    }

    /// The real download, checked by saying something.
    #[tokio::test]
    #[ignore = "downloads the voice, about 420 MB"]
    async fn it_downloads_and_speaks() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::env::var_os("ANVIL_TEST_SETUP_DIR")
            .map_or_else(|| temp.path().to_owned(), PathBuf::from);
        let natural = Natural::new(root).unwrap().unwrap();
        let cancel = CancellationToken::new();
        natural.install(&cancel, |s| println!("{s}")).await.unwrap();
        assert!(natural.installed());
        let library = natural.library();
        let mut speaker = anvil_voice::Speaker::open_with(&natural.dir(), Some(&library)).unwrap();
        let sound = speaker.say("Hi, I'm Anvil.", "en", "F1").unwrap();
        assert!(sound.len() > 40_000, "{}", sound.len());
        assert!(sound.iter().any(|sample| sample.abs() > 0.05));
    }
}
