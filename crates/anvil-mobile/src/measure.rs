//! Measure: what a model really takes on this device, and how fast it reads
//! and writes. The tuner estimates both (`anvil_setup::first_run`); what this
//! measures corrects the estimates, for this model and for the others: its
//! speed through `record_speed`, its memory through `record_footprint`.
//!
//! The app unloads the model it uses first: two in memory at once would
//! measure neither, and could take more than iOS lets the app have.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anvil_engine::LocalEngine;
use anvil_llm::{Backend, ChatRequest, ChatResponse, Message, Sampling};
use anvil_setup::first_run;

use crate::{LoadSettings, MobileError, Stop, failed, runtime};

/// What Measure found.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModelMeasurement {
    /// The model's file name.
    pub file: String,
    /// Bytes of it on disk.
    pub model_bytes: u64,
    /// As it was loaded.
    pub context: u32,
    pub cache_bits: u8,
    pub load_seconds: f64,
    /// The most the app took for it: how far what iOS still lets the app
    /// take fell, from before the load to the lowest while it answered.
    /// None where that can't be read (the simulator, a computer).
    pub memory_taken: Option<u64>,
    /// The long prompt it read, and how fast.
    pub prompt_tokens: u32,
    pub prompt_tokens_per_second: Option<f64>,
    /// The reply it wrote, and how fast.
    pub generated_tokens: u32,
    pub tokens_per_second: Option<f64>,
    /// From asking to the first word of that reply.
    pub seconds_to_first_token: Option<f64>,
}

/// How often what the app may take is looked at while it measures.
const EVERY: Duration = Duration::from_millis(50);
/// The longest prompt it reads: enough to tell its speed, quick on a phone.
const LONGEST_PROMPT: u32 = 1536;
/// The reply it writes: long enough that its first tokens don't decide.
const REPLY_TOKENS: u32 = 160;

/// Loads the model at `path` with `settings`, reads a long prompt, writes a
/// reply, and says what that took. Takes from several seconds to a minute.
/// Unload the model in use first. For a model in the app's folder (`models`
/// in it), what it found is kept, so `recommend` uses it.
#[uniffi::export]
pub fn measure(
    path: String,
    settings: LoadSettings,
    stop: Arc<Stop>,
) -> Result<ModelMeasurement, MobileError> {
    measure_with(Path::new(&path), settings, &stop, available)
}

/// The same, with `available` telling how much the app may still take.
pub(crate) fn measure_with(
    path: &Path,
    settings: LoadSettings,
    stop: &Stop,
    available: fn() -> Option<u64>,
) -> Result<ModelMeasurement, MobileError> {
    let watch = Watch::start(available);
    let started = Instant::now();
    let model = crate::Model::load(path.to_string_lossy().into_owned(), settings)?;
    let load_seconds = started.elapsed().as_secs_f64();
    stop.on(&model.engine);
    let engine = &model.engine;
    let context = engine.info().context;

    let read = ask(engine, prompt_of(prompt_length(context)), 1, stop)?;
    let Some(read) = read else {
        return Err(MobileError::Failed("Stopped".into()));
    };
    let wrote = ask(engine, count_to(), REPLY_TOKENS, stop)?;
    let Some(wrote) = wrote else {
        return Err(MobileError::Failed("Stopped".into()));
    };
    let memory_taken = watch.finish();
    drop(model);

    let file = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let measurement = ModelMeasurement {
        file,
        model_bytes: model_bytes(path),
        context,
        cache_bits: settings.cache_bits,
        load_seconds,
        memory_taken,
        prompt_tokens: read.stats.prompt_tokens.unwrap_or(0),
        prompt_tokens_per_second: prompt_speed(&read),
        generated_tokens: wrote.stats.generated_tokens.unwrap_or(0),
        tokens_per_second: wrote.stats.tokens_per_second,
        seconds_to_first_token: wrote.stats.time_to_first_token.map(|t| t.as_secs_f64()),
    };
    keep(path, &measurement);
    Ok(measurement)
}

/// Asks `engine` one question, at most `max_tokens` back. None: stopped.
fn ask(
    engine: &LocalEngine,
    question: String,
    max_tokens: u32,
    stop: &Stop,
) -> Result<Option<ChatResponse>, MobileError> {
    let request = ChatRequest {
        messages: vec![Message::user(question)],
        max_tokens: Some(max_tokens),
        // The same reply each time, as far as the model allows.
        sampling: Sampling {
            temperature: Some(0.0),
            ..Sampling::default()
        },
        ..ChatRequest::default()
    };
    let response = runtime()?
        .block_on(engine.chat(&request, &stop.token, &mut |_| {}))
        .map_err(failed)?;
    Ok((!stop.token.is_cancelled()).then_some(response))
}

/// How fast it read the prompt: the whole request, less the reply's part.
fn prompt_speed(response: &ChatResponse) -> Option<f64> {
    let stats = &response.stats;
    let read = stats.prompt_tokens? - stats.cached_tokens.unwrap_or(0);
    let writing = match (stats.generated_tokens, stats.tokens_per_second) {
        (Some(tokens), Some(speed)) if speed > 0.0 => f64::from(tokens) / speed,
        _ => 0.0,
    };
    let seconds = stats.elapsed.as_secs_f64() - writing;
    (read > 0 && seconds > 0.0).then(|| f64::from(read) / seconds)
}

/// About half the context, up to `LONGEST_PROMPT` tokens.
fn prompt_length(context: u32) -> u32 {
    (context / 2).clamp(64, LONGEST_PROMPT)
}

/// A prompt of about `tokens` tokens: numbered lines, so nothing in it
/// repeats exactly. About 12 tokens a line.
fn prompt_of(tokens: u32) -> String {
    let mut text = String::from("Here are some notes. Reply with OK.\n");
    for line in 1..=tokens / 12 {
        text.push_str(&format!("Note {line}: the river runs past the old mill.\n"));
    }
    text
}

fn count_to() -> String {
    "Count from 1 to 200 in words, separated by commas, and nothing else.".into()
}

/// Bytes of the model on disk, all its parts.
fn model_bytes(path: &Path) -> u64 {
    let Some(name) = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return 0;
    };
    let first = path.metadata().map_or(0, |meta| meta.len());
    let Some((prefix, count)) = name
        .strip_suffix(".gguf")
        .and_then(|stem| stem.rsplit_once("-00001-of-"))
    else {
        return first;
    };
    let Ok(count) = count.parse::<u32>() else {
        return first;
    };
    let folder = path.parent().unwrap_or(Path::new(""));
    let rest: u64 = (2..=count)
        .filter_map(|index| {
            let part = folder.join(format!("{prefix}-{index:05}-of-{count:05}.gguf"));
            part.metadata().ok().map(|meta| meta.len())
        })
        .sum();
    first + rest
}

/// Keeps what it found, for a model in the app's own folder.
fn keep(path: &Path, measurement: &ModelMeasurement) {
    let Some(folder) = crate::app_folder(path) else {
        return;
    };
    // A note it couldn't keep changes nothing.
    if let Some(speed) = measurement.tokens_per_second {
        let _ = first_run::record_speed(&folder, path, measurement.generated_tokens, speed);
    }
    if let Some(taken) = measurement.memory_taken {
        let bits = measurement.cache_bits;
        let _ = first_run::record_footprint(&folder, path, measurement.context, bits, taken);
    }
}

/// Watches what the app may still take, in the background, from now on.
struct Watch {
    before: Option<u64>,
    lowest: Arc<AtomicU64>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn start(available: fn() -> Option<u64>) -> Self {
        let before = available();
        let lowest = Arc::new(AtomicU64::new(before.unwrap_or(u64::MAX)));
        let done = Arc::new(AtomicBool::new(false));
        let thread = before.map(|_| {
            let (lowest, done) = (Arc::clone(&lowest), Arc::clone(&done));
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    if let Some(now) = available() {
                        lowest.fetch_min(now, Ordering::Relaxed);
                    }
                    std::thread::sleep(EVERY);
                }
            })
        });
        Self {
            before,
            lowest,
            done,
            thread,
        }
    }

    /// The most that was taken since `start`.
    fn finish(mut self) -> Option<u64> {
        self.stop();
        let before = self.before?;
        Some(before.saturating_sub(self.lowest.load(Ordering::Relaxed)))
    }

    fn stop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What iOS still lets this app take (`os_proc_available_memory`). None
/// elsewhere, and in the simulator, which says 0.
fn available() -> Option<u64> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn os_proc_available_memory() -> usize;
        }
        // SAFETY: it takes nothing and only reads the process's limit.
        let available = unsafe { os_proc_available_memory() } as u64;
        (available > 0).then_some(available)
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_prompt_fits_the_context() {
        assert_eq!(prompt_length(4096), LONGEST_PROMPT);
        assert_eq!(prompt_length(2048), 1024);
        assert_eq!(prompt_length(16), 64);
        let prompt = prompt_of(1200);
        assert_eq!(prompt.lines().count(), 1 + 100);
        assert!(prompt.contains("Note 100:"));
    }

    #[test]
    fn the_prompt_speed_leaves_out_the_reply() {
        let response = ChatResponse {
            content: "OK".into(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            finish: anvil_llm::FinishReason::Length,
            stats: anvil_llm::Stats {
                prompt_tokens: Some(1100),
                cached_tokens: Some(100),
                generated_tokens: Some(1),
                tokens_per_second: Some(2.0),
                time_to_first_token: None,
                elapsed: Duration::from_millis(2500),
            },
        };
        // 1000 tokens read in 2.5 s, less the half second of the reply.
        assert_eq!(prompt_speed(&response), Some(500.0));
    }

    #[test]
    fn every_part_of_a_model_counts() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("big-00001-of-00002.gguf");
        std::fs::write(&first, [0; 10]).unwrap();
        std::fs::write(dir.path().join("big-00002-of-00002.gguf"), [0; 5]).unwrap();
        assert_eq!(model_bytes(&first), 15);
        let single = dir.path().join("small.gguf");
        std::fs::write(&single, [0; 7]).unwrap();
        assert_eq!(model_bytes(&single), 7);
    }

    /// What the app may take falls by 3 GiB while the model is loaded, and
    /// comes back after.
    #[test]
    fn the_most_taken_is_what_counts() {
        use std::sync::atomic::AtomicU64;
        static NOW: AtomicU64 = AtomicU64::new(8 << 30);
        let available = || Some(NOW.load(Ordering::Relaxed));
        let watch = Watch::start(available);
        NOW.store(5 << 30, Ordering::Relaxed);
        std::thread::sleep(EVERY * 4);
        NOW.store(6 << 30, Ordering::Relaxed);
        std::thread::sleep(EVERY * 2);
        assert_eq!(watch.finish(), Some(3 << 30));
        // Nothing to read: nothing to say.
        assert_eq!(Watch::start(|| None).finish(), None);
    }

    /// ANVIL_TEST_MODEL: a small GGUF model. What it measures is kept for
    /// the tuner, and a pretend phone says how much it took.
    #[test]
    #[ignore = "runs a model: set ANVIL_TEST_MODEL to a small GGUF file"]
    fn measuring_a_model_keeps_its_speed_and_memory() {
        let Some(model) = std::env::var_os("ANVIL_TEST_MODEL") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        std::fs::create_dir(&models).unwrap();
        let path = models.join(Path::new(&model).file_name().unwrap());
        std::fs::copy(&model, &path).unwrap();
        let settings = LoadSettings {
            context: 2048,
            cache_bits: 8,
        };
        // A phone with 6 GiB for the app, of which the model takes 1.
        static CALLS: AtomicU64 = AtomicU64::new(0);
        let available = || {
            let first = CALLS.fetch_add(1, Ordering::Relaxed) == 0;
            Some(if first { 6 << 30 } else { 5 << 30 })
        };
        let measured = measure_with(&path, settings, &Stop::default(), available).unwrap();
        eprintln!("{measured:#?}");
        assert_eq!(measured.context, 2048);
        assert_eq!(measured.memory_taken, Some(1 << 30));
        assert!(measured.prompt_tokens >= 512, "{}", measured.prompt_tokens);
        assert!(measured.prompt_tokens_per_second.unwrap() > 0.0);
        assert!(measured.generated_tokens >= first_run::FEWEST_TOKENS);
        assert!(measured.tokens_per_second.unwrap() > 0.0);
        let speeds = std::fs::read_to_string(dir.path().join("speeds.json")).unwrap();
        assert!(speeds.contains(&measured.file));
        let kept = std::fs::read_to_string(dir.path().join("footprints.json")).unwrap();
        assert!(kept.contains(&format!("{}", 1u64 << 30)));
    }
}
