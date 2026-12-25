//! Reads text aloud in a natural voice, on this device: Supertonic 3, a small
//! model that speaks 31 languages. Text goes in, sound comes out; playing it
//! is up to whoever asks.
//!
//! Four networks work together, run by ONNX Runtime: one says how long the
//! text takes to say, one reads it, one turns noise into speech in a few
//! steps, and the last makes the sound. This follows the model's own code
//! (github.com/supertone-inc/supertonic, MIT).

mod spoken;
mod text;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use ort::environment::{Environment, EnvironmentBuilder};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use serde::Deserialize;

/// Samples per second of what `Speaker::say` makes.
pub const SAMPLE_RATE: u32 = 44_100;
/// The terms the voice comes with. They forbid harmful uses, and ask that
/// whoever uses it is told.
pub const TERMS: &str = "https://huggingface.co/Supertone/supertonic-3/blob/main/LICENSE";

/// Samples that one step of the third network's sound stands for.
const STEP: usize = 512 * 6;
/// Numbers in each of those.
const DEPTH: usize = 24 * 6;
/// Steps from noise to speech: more is a little better, and slower.
const STEPS: u8 = 8;
/// How fast it talks. Its makers' own choice.
const SPEED: f32 = 1.05;
/// Quiet between two pieces of a long text, in seconds.
const PAUSE: f32 = 0.3;
/// No piece takes longer than this to say: beyond it, something is wrong.
const LONGEST: f32 = 90.0;

#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error("The voice's file {0} can't be read: {1}")]
    File(String, String),
    #[error("The voice doesn't speak {0:?}")]
    Language(String),
    #[error("There's no voice called {0:?}")]
    Voice(String),
    #[error("The voice failed: {0}")]
    Failed(String),
}

impl<T> From<ort::Error<T>> for VoiceError {
    fn from(error: ort::Error<T>) -> Self {
        Self::Failed(error.to_string())
    }
}

/// A file to download, and how to know it arrived whole.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub name: String,
    pub bytes: u64,
    pub url: String,
    pub sha256: String,
}

/// The model, and the files it's made of.
#[derive(Debug, Clone, Deserialize)]
pub struct VoiceModel {
    pub name: String,
    pub files: Vec<Asset>,
}

impl VoiceModel {
    /// The one Anvil uses.
    pub fn new() -> Result<Self, VoiceError> {
        serde_json::from_str(include_str!("supertonic.json"))
            .map_err(|error| VoiceError::File("supertonic.json".into(), error.to_string()))
    }
}

/// Its voices: five women, five men.
pub const VOICES: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "M1", "M2", "M3", "M4", "M5"];

/// How people read one of `VOICES`: "Woman 1" for "F1".
pub fn called(voice: &str) -> String {
    let (who, number) = match voice.strip_prefix('F') {
        Some(number) => ("Woman", number),
        None => ("Man", voice.trim_start_matches('M')),
    };
    format!("{who} {number}")
}

/// Whether it speaks `language`, such as "en-CA".
pub fn speaks(language: &str) -> bool {
    text::code(language).is_some()
}

/// One of its voices, as the networks take it.
struct Style {
    /// For how long it takes to say something.
    pace: Tensor<f32>,
    /// For how it sounds.
    sound: Tensor<f32>,
}

/// The voice, ready to speak. It takes some 450 MB of memory while it's there.
pub struct Speaker {
    folder: PathBuf,
    /// The model's number for each character, by its Unicode value. -1: none.
    letters: Vec<i64>,
    pace: Session,
    reader: Session,
    shaper: Session,
    sounder: Session,
    styles: HashMap<String, Style>,
}

impl Speaker {
    /// Loads it from the files of `VoiceModel`, all in `folder`. Takes a second
    /// or so.
    pub fn open(folder: &Path) -> Result<Self, VoiceError> {
        Self::open_with(folder, None)
    }

    /// `library`: ONNX Runtime, on a computer. The first one is used until
    /// Anvil ends.
    pub fn open_with(folder: &Path, library: Option<&Path>) -> Result<Self, VoiceError> {
        let letters = read(folder, "unicode_indexer.json")?;
        let runtime = runtime(library)?;
        let session = |name| session(&runtime, folder, name);
        Ok(Self {
            letters,
            pace: session("duration_predictor.onnx")?,
            reader: session("text_encoder.onnx")?,
            shaper: session("vector_estimator.onnx")?,
            sounder: session("vocoder.onnx")?,
            styles: HashMap::new(),
            folder: folder.to_owned(),
        })
    }

    /// Says `text` in `language` (such as "en-CA"), with one of `VOICES`:
    /// samples from -1 to 1, `SAMPLE_RATE` of them a second. None if there's
    /// nothing in it to say.
    pub fn say(&mut self, text: &str, language: &str, voice: &str) -> Result<Vec<f32>, VoiceError> {
        let code = text::code(language).ok_or_else(|| VoiceError::Language(language.to_owned()))?;
        if !VOICES.contains(&voice) {
            return Err(VoiceError::Voice(voice.to_owned()));
        }
        if !self.styles.contains_key(voice) {
            let style = style(&self.folder, voice)?;
            self.styles.insert(voice.to_owned(), style);
        }
        let mut sound = Vec::new();
        for piece in text::pieces(text, code) {
            if !sound.is_empty() {
                sound.resize(sound.len() + samples(PAUSE), 0.0);
            }
            sound.extend(self.piece(&text::prepare(&piece, code), voice)?);
        }
        Ok(sound)
    }

    fn piece(&mut self, text: &str, voice: &str) -> Result<Vec<f32>, VoiceError> {
        let style = self
            .styles
            .get(voice)
            .ok_or_else(|| VoiceError::Voice(voice.to_owned()))?;
        // What it has no letter for isn't said.
        let ids: Vec<i64> = text
            .chars()
            .filter_map(|c| self.letters.get(c as usize).copied())
            .filter(|id| *id >= 0)
            .collect();
        let length = ids.len();
        let ids = Tensor::from_array(([1, length], ids))?;
        // Its masks say which of several texts' ends are padding. There's one.
        let all_text = Tensor::from_array(([1, 1, length], vec![1.0_f32; length]))?;

        let seconds = {
            let out = self.pace.run(ort::inputs! {
                "text_ids" => &ids, "style_dp" => &style.pace, "text_mask" => &all_text,
            })?;
            let (_, seconds) = out[0].try_extract_tensor::<f32>()?;
            seconds.first().copied().unwrap_or_default() / SPEED
        };
        if !(0.0..=LONGEST).contains(&seconds) {
            return Err(VoiceError::Failed(format!(
                "{seconds} s for {length} letters"
            )));
        }
        let wanted = samples(seconds);
        let steps = wanted.div_ceil(STEP).max(1);

        let read = {
            let mut out = self.reader.run(ort::inputs! {
                "text_ids" => &ids, "style_ttl" => &style.sound, "text_mask" => &all_text,
            })?;
            out.remove("text_emb")
                .ok_or_else(|| VoiceError::Failed("no text_emb".into()))?
        };

        // The same noise each time: the same text sounds the same.
        let mut shape = Tensor::from_array(([1, DEPTH, steps], noise(DEPTH * steps)))?.into_dyn();
        let all_sound = Tensor::from_array(([1, 1, steps], vec![1.0_f32; steps]))?;
        let total = Tensor::from_array(([1], vec![f32::from(STEPS)]))?;
        for step in 0..STEPS {
            let now = Tensor::from_array(([1], vec![f32::from(step)]))?;
            let mut out = self.shaper.run(ort::inputs! {
                "noisy_latent" => &shape, "text_emb" => &read, "style_ttl" => &style.sound,
                "text_mask" => &all_text, "latent_mask" => &all_sound,
                "current_step" => &now, "total_step" => &total,
            })?;
            shape = out
                .remove("denoised_latent")
                .ok_or_else(|| VoiceError::Failed("no denoised_latent".into()))?;
        }

        let out = self.sounder.run(ort::inputs! { "latent" => &shape })?;
        let (_, sound) = out[0].try_extract_tensor::<f32>()?;
        Ok(sound.iter().take(wanted).copied().collect())
    }
}

/// `seconds` as a number of samples.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn samples(seconds: f32) -> usize {
    (f64::from(seconds) * f64::from(SAMPLE_RATE)) as usize
}

fn named(name: &str) -> String {
    format!("supertonic-3-{name}")
}

fn read<T: serde::de::DeserializeOwned>(folder: &Path, name: &str) -> Result<T, VoiceError> {
    let name = named(name);
    std::fs::read(folder.join(&name))
        .map_err(|error| error.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))
        .map_err(|error| VoiceError::File(name, error))
}

/// ONNX Runtime, telling its makers nothing. There may only ever be one in a
/// process, so it stays when a voice goes: the next one needs it. Without a
/// voice it takes next to no memory.
fn runtime(library: Option<&Path>) -> Result<Environment, VoiceError> {
    static RUNTIME: Mutex<Option<Environment>> = Mutex::new(None);
    let mut kept = RUNTIME.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(runtime) = &*kept {
        return Ok(runtime.clone());
    }
    let runtime = load(library)?.with_telemetry(false).build()?;
    *kept = Some(runtime.clone());
    Ok(runtime)
}

/// On an iPhone it's in the app.
#[cfg(target_os = "ios")]
#[allow(clippy::unnecessary_wraps)]
fn load(_: Option<&Path>) -> Result<EnvironmentBuilder, VoiceError> {
    Ok(ort::init())
}

/// Elsewhere it's a library of its own: `library`, or the one that
/// `ORT_DYLIB_PATH` names.
#[cfg(not(target_os = "ios"))]
fn load(library: Option<&Path>) -> Result<EnvironmentBuilder, VoiceError> {
    let library = library
        .map(Path::to_owned)
        .or_else(|| std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from))
        .ok_or_else(|| VoiceError::Failed("ORT_DYLIB_PATH isn't set".into()))?;
    ort::init_from(library).map_err(|error| VoiceError::Failed(error.to_string()))
}

fn session(runtime: &Environment, folder: &Path, name: &str) -> Result<Session, VoiceError> {
    // Two threads: the chat's model needs the processor too.
    Ok(Session::builder(runtime)?
        .with_optimization_level(GraphOptimizationLevel::All)?
        .with_intra_threads(2)?
        // Each text has another length, so what it keeps for the next is
        // seldom of use, and takes memory.
        .with_memory_pattern(false)?
        .commit_from_file(folder.join(named(name)))?)
}

fn style(folder: &Path, voice: &str) -> Result<Style, VoiceError> {
    #[derive(Deserialize)]
    struct Part {
        dims: Vec<usize>,
        data: serde_json::Value,
    }
    #[derive(Deserialize)]
    struct Kept {
        style_dp: Part,
        style_ttl: Part,
    }
    /// Its numbers, out of lists of lists of lists.
    #[allow(clippy::cast_possible_truncation)]
    fn flat(value: &serde_json::Value, into: &mut Vec<f32>) {
        match value {
            serde_json::Value::Array(values) => values.iter().for_each(|value| flat(value, into)),
            value => into.extend(value.as_f64().map(|number| number as f32)),
        }
    }
    let tensor = |part: Part| -> Result<Tensor<f32>, VoiceError> {
        let mut data = Vec::new();
        flat(&part.data, &mut data);
        Ok(Tensor::from_array((part.dims, data))?)
    };
    let kept: Kept = read(folder, &format!("{voice}.json"))?;
    Ok(Style {
        pace: tensor(kept.style_dp)?,
        sound: tensor(kept.style_ttl)?,
    })
}

/// `count` random numbers around 0, most of them between -1 and 1 (a normal
/// distribution). What speech is made from.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn noise(count: usize) -> Vec<f32> {
    // SplitMix64, and Box and Muller's way from even to normal.
    let mut state = 0x5EED_u64;
    let mut even = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        // Above 0, up to 1.
        (((z ^ (z >> 31)) >> 11) + 1) as f64 / (1_u64 << 53) as f64
    };
    (0..count)
        .map(|_| {
            let (far, turn) = (even(), even());
            ((-2.0 * far.ln()).sqrt() * (std::f64::consts::TAU * turn).cos()) as f32
        })
        .collect()
}

/// `sound` as a WAV file: what players take.
#[allow(clippy::cast_possible_truncation)]
pub fn wav(sound: &[f32]) -> Vec<u8> {
    let bytes = u32::try_from(sound.len() * 2).unwrap_or(u32::MAX - 36);
    let mut wav = Vec::with_capacity(44 + sound.len() * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    // Plain samples, one channel.
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(SAMPLE_RATE.to_le_bytes());
    wav.extend((SAMPLE_RATE * 2).to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for sample in sound {
        wav.extend(((sample.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_files_are_listed() {
        let model = VoiceModel::new().unwrap();
        assert_eq!(model.files.len(), 5 + VOICES.len());
        for file in &model.files {
            assert!(file.name.starts_with("supertonic-3-"), "{}", file.name);
            assert_eq!(file.sha256.len(), 64);
            // Always the same files, whatever is published later.
            assert!(!file.url.contains("/main/"), "{}", file.url);
        }
        for voice in VOICES {
            let name = named(&format!("{voice}.json"));
            assert!(model.files.iter().any(|file| file.name == name), "{name}");
        }
        assert_eq!((&*called("F2"), &*called("M5")), ("Woman 2", "Man 5"));
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_noise_is_normal() {
        let noise = noise(20_000);
        let mean = noise.iter().sum::<f32>() / noise.len() as f32;
        let spread = noise.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / noise.len() as f32;
        assert!(mean.abs() < 0.03, "{mean}");
        assert!((spread - 1.0).abs() < 0.05, "{spread}");
    }

    #[test]
    fn sound_becomes_a_wav_file() {
        let wav = wav(&[0.0, 1.0, -2.0]);
        assert_eq!(wav.len(), 50);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav[40..44], 6_u32.to_le_bytes());
        assert_eq!(wav[46..48], 32_767_i16.to_le_bytes());
        assert_eq!(wav[48..], (-32_767_i16).to_le_bytes());
    }

    #[test]
    fn without_its_files_it_says_which() {
        let folder = std::env::temp_dir().join("anvil-no-voice-here");
        let Err(error) = Speaker::open(&folder) else {
            panic!("it opened");
        };
        assert!(
            error
                .to_string()
                .contains("supertonic-3-unicode_indexer.json"),
            "{error}"
        );
    }

    /// Says a few sentences with the real model. `ANVIL_VOICE`: the folder with
    /// its files; `ORT_DYLIB_PATH`: ONNX Runtime; `ANVIL_VOICE_OUT`: where the
    /// WAV files go, to listen to.
    #[test]
    #[ignore = "needs the voice and ONNX Runtime"]
    #[allow(clippy::cast_precision_loss)]
    fn it_speaks() {
        let folder = PathBuf::from(std::env::var("ANVIL_VOICE").unwrap());
        let out = std::env::var("ANVIL_VOICE_OUT").ok().map(PathBuf::from);
        let started = std::time::Instant::now();
        let mut speaker = Speaker::open(&folder).unwrap();
        println!("opened in {:.2?}", started.elapsed());
        for (index, (language, voice, text)) in [
            ("en-CA", "F1", "Hi there! I'm Anvil, and I run entirely on your phone — so nothing you say ever leaves it."),
            ("en", "M1", "The meeting starts at 3:45 pm on March 21st, and it should take about 90 minutes."),
            ("es-MX", "F1", "La reunión empieza a las tres y media, y debería durar unos noventa minutos."),
            ("fr", "M2", "Bonjour ! Je fonctionne entièrement sur votre téléphone."),
            ("de", "F2", "Das ist eine gute Frage. Lass mich kurz darüber nachdenken."),
            ("ko", "F3", "안녕하세요. 오늘 날씨가 정말 좋네요."),
            ("ja", "F1", "こんにちは。私はあなたの電話の中だけで動いています。"),
            ("en", "F1", "Yes."),
        ]
        .into_iter()
        .enumerate()
        {
            let started = std::time::Instant::now();
            let sound = speaker.say(text, language, voice).unwrap();
            let seconds = sound.len() as f32 / SAMPLE_RATE as f32;
            let loudest = sound.iter().fold(0.0_f32, |most, x| most.max(x.abs()));
            println!("{index} {language}: {seconds:.2} s in {:.2?}, loudest {loudest:.2}", started.elapsed());
            assert!(seconds > 0.2 && loudest > 0.05);
            if let Some(out) = &out {
                std::fs::write(out.join(format!("rust{index}-{language}.wav")), wav(&sound)).unwrap();
            }
        }
        assert!(speaker.say(" … ", "en", "F1").unwrap().is_empty());
        assert!(speaker.say("你好", "zh", "F1").is_err());
        assert!(speaker.say("Hi", "en", "F9").is_err());
        // It leaves memory when it's quiet for a while, and comes back.
        let hi = speaker.say("Hi.", "en", "F1").unwrap();
        drop(speaker);
        let mut speaker = Speaker::open(&folder).unwrap();
        assert!(speaker.say("Hi.", "en", "F1").unwrap() == hi);
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            println!(
                "{}",
                status
                    .lines()
                    .filter(|l| l.starts_with("VmHWM") || l.starts_with("VmRSS"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
}
