//! The natural voice that reads answers aloud: `anvil-voice`. The app
//! downloads its files as it does a model's, asks for the sound of one
//! sentence after another, and plays it.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use anvil_voice::{SAMPLE_RATE, Speaker, TERMS, VOICES, VoiceModel};

use crate::{MobileError, ModelFile, failed};

/// The quiet after a sentence, in samples: a fifth of a second.
const BREATH: usize = SAMPLE_RATE as usize / 5;

/// The voice there is to download.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NaturalVoiceInfo {
    /// Such as "Supertonic 3".
    pub name: String,
    /// All of it: what to download.
    pub files: Vec<ModelFile>,
    /// Its voices, for `NaturalSpeaker::say`: "F1" is a woman's, "M1" a man's.
    pub voices: Vec<String>,
    /// Where the terms are that whoever uses it agrees to: show them.
    pub terms: String,
}

#[uniffi::export]
pub fn natural_voice_info() -> Result<NaturalVoiceInfo, MobileError> {
    let model = VoiceModel::new().map_err(failed)?;
    Ok(NaturalVoiceInfo {
        name: model.name,
        files: model
            .files
            .into_iter()
            .map(|file| ModelFile {
                name: file.name,
                url: file.url,
                bytes: file.bytes,
                sha256: file.sha256,
            })
            .collect(),
        voices: VOICES.map(str::to_owned).into(),
        terms: TERMS.to_owned(),
    })
}

/// Whether it speaks `language`, such as "en-CA".
#[uniffi::export]
pub fn natural_voice_speaks(language: String) -> bool {
    anvil_voice::speaks(&language)
}

/// The voice, in memory: some 450 MB, until you let go of it.
#[derive(uniffi::Object)]
pub struct NaturalSpeaker(Mutex<Speaker>);

#[uniffi::export]
impl NaturalSpeaker {
    /// Loads it from `folder`, where all of its files are. Blocks for a second
    /// or so.
    #[uniffi::constructor]
    pub fn load(folder: String) -> Result<Arc<Self>, MobileError> {
        let speaker = Speaker::open(Path::new(&folder)).map_err(failed)?;
        Ok(Arc::new(Self(Mutex::new(speaker))))
    }

    /// `text`, said in `language` (such as "en-CA"): a WAV file, with a breath
    /// after it. Empty if there's nothing in it to say. Blocks: a sentence
    /// takes a fraction of the time it lasts.
    pub fn say(
        &self,
        text: String,
        language: String,
        voice: String,
    ) -> Result<Vec<u8>, MobileError> {
        let mut speaker = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut sound = speaker.say(&text, &language, &voice).map_err(failed)?;
        if sound.is_empty() {
            return Ok(Vec::new());
        }
        sound.resize(sound.len() + BREATH, 0.0);
        Ok(anvil_voice::wav(&sound))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_hears_what_to_download() {
        let info = natural_voice_info().unwrap();
        assert_eq!(info.voices.len(), 10);
        let bytes: u64 = info.files.iter().map(|file| file.bytes).sum();
        assert!((400_000_000..410_000_000).contains(&bytes), "{bytes}");
        assert!(natural_voice_speaks("fr-CA".into()));
        assert!(!natural_voice_speaks("zh-CN".into()));
    }

    #[test]
    fn without_its_files_it_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        let Err(MobileError::Failed(reason)) = NaturalSpeaker::load(path) else {
            panic!("it loaded");
        };
        assert!(reason.contains("supertonic-3-"), "{reason}");
    }
}
