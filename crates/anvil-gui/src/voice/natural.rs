//! Answers read aloud in a natural voice, made on this computer
//! (`anvil-voice`), once you downloaded it. What it can't say, the system's
//! own voice says (`aloud`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use anvil_setup::first_run::Natural;
use anvil_voice::{SAMPLE_RATE, Speaker, VOICES};

use super::aloud::{self, Passage, Reader, State};

/// Sentences made ahead: enough that nothing is waited for between them.
const AHEAD: usize = 2;
/// The quiet after each, in samples.
const BREATH: usize = SAMPLE_RATE as usize / 5;
/// It leaves memory (some 450 MB) after this long without a word.
const PATIENCE: Duration = Duration::from_secs(90);
/// How often it looks for what's next, or whether it should stop.
const LOOK: Duration = Duration::from_millis(15);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The voice, on this computer: here or to be downloaded.
pub struct Mouth {
    pub files: Natural,
    speaker: Mutex<Option<Speaker>>,
    /// Which of `VOICES` you chose. Empty: the computer's own instead.
    chosen: Mutex<String>,
    /// Counts the answers it read.
    times: AtomicU64,
    /// Why the computer's own voice took over, the last time.
    trouble: Mutex<Option<String>>,
}

impl Mouth {
    pub fn new(files: Natural) -> Self {
        Self {
            files,
            speaker: Mutex::new(None),
            chosen: Mutex::new(VOICES[0].into()),
            times: AtomicU64::new(0),
            trouble: Mutex::new(None),
        }
    }

    /// Settings kept from another version may name a voice there isn't.
    pub fn choose(&self, voice: &str) {
        let known = voice.is_empty() || VOICES.contains(&voice);
        *lock(&self.chosen) = if known { voice } else { VOICES[0] }.into();
    }

    pub fn chosen(&self) -> String {
        lock(&self.chosen).clone()
    }

    /// Whether it's the one that reads.
    pub fn reads(&self) -> bool {
        !lock(&self.chosen).is_empty() && self.files.installed()
    }

    pub fn trouble(&self) -> Option<String> {
        lock(&self.trouble).clone()
    }

    /// The sound of a sentence. The first one also loads the voice.
    fn say(&self, text: &str, language: &str, voice: &str) -> Result<Vec<f32>, String> {
        let mut speaker = lock(&self.speaker);
        if speaker.is_none() {
            let library = self.files.library();
            let opened = Speaker::open_with(&self.files.dir(), Some(&library));
            *speaker = Some(opened.map_err(|error| error.to_string())?);
        }
        let Some(speaker) = speaker.as_mut() else {
            return Ok(Vec::new());
        };
        let sound = speaker.say(text, language, voice);
        sound.map_err(|error| error.to_string())
    }

    /// Gives its memory back, once it's done with a sentence it's making.
    pub fn close(&self) {
        *lock(&self.speaker) = None;
    }

    /// The same, if nothing else is read soon.
    fn rest(self: &Arc<Self>) {
        let mouth = self.clone();
        let times = self.times.load(Ordering::Relaxed);
        std::thread::spawn(move || {
            std::thread::sleep(PATIENCE);
            if mouth.times.load(Ordering::Relaxed) == times {
                mouth.close();
            }
        });
    }
}

/// Reads one answer in the natural voice.
pub fn reader(mouth: Arc<Mouth>, changed: impl Fn() + Send + 'static) -> Reader {
    Reader::with(
        move |passages, state, said| {
            mouth.times.fetch_add(1, Ordering::Relaxed);
            let voice = mouth.chosen();
            let quiet = lock(state).quiet.clone();
            let read = read(
                &|text, language| mouth.say(text, language, &voice),
                &|| device::open(quiet.clone()),
                passages,
                state,
                said,
            );
            mouth.rest();
            let trouble = match read {
                Read::All => None,
                Read::Until(rest, trouble) => {
                    let mut rest = rest.into_iter().chain(passages.iter());
                    lock(&mouth.trouble).clone_from(&trouble);
                    return aloud::speak(&mut rest, state, said);
                }
            };
            *lock(&mouth.trouble) = trouble;
            Ok(())
        },
        changed,
    )
}

/// How far it got.
enum Read {
    /// To the end, or until it was stopped.
    All,
    /// To these, which it can't say, and why if something is wrong.
    Until(VecDeque<Passage>, Option<String>),
}

/// Where the sound goes.
trait Out {
    fn play(&mut self, sound: Vec<f32>);
    /// How many it has played to their end.
    fn played(&self) -> usize;
    fn problem(&self) -> Option<String>;
}

/// Makes the sound of a sentence in a language.
type Say<'a> = dyn Fn(&str, &str) -> Result<Vec<f32>, String> + 'a;

/// Says passages as they come, each made while the one before plays.
fn read<O: Out>(
    say: &Say<'_>,
    open: &dyn Fn() -> Result<O, String>,
    passages: &mpsc::Receiver<Passage>,
    state: &Mutex<State>,
    said: &dyn Fn(),
) -> Read {
    let mut waiting = VecDeque::new();
    let mut out: Option<O> = None;
    // Given to `out`, and those it's done with.
    let (mut given, mut told) = (0, 0);
    // It can't go on, once what it made was heard.
    let mut stuck: Option<Option<String>> = None;
    loop {
        if lock(state).stopped {
            return Read::All;
        }
        if let Some(out) = &out {
            while told < out.played() {
                told += 1;
                said();
            }
            if let Some(problem) = out.problem() {
                // What was cut off is lost; the rest isn't.
                (told..given).for_each(|_| said());
                return Read::Until(waiting, Some(problem));
            }
        }
        if told == given
            && let Some(trouble) = stuck
        {
            return Read::Until(waiting, trouble);
        }
        waiting.extend(passages.try_iter());
        let next = waiting.front().filter(|_| stuck.is_none());
        let Some((text, language)) = next.filter(|_| given - told < AHEAD) else {
            std::thread::sleep(LOOK);
            continue;
        };
        let language = language.unwrap_or("en");
        if !anvil_voice::speaks(language) {
            stuck = Some(None);
            continue;
        }
        let made = say(text, language).and_then(|mut sound| {
            if out.is_none() {
                out = Some(open()?);
            }
            sound.resize(sound.len() + BREATH, 0.0);
            if let Some(out) = &mut out {
                out.play(sound);
            }
            Ok(())
        });
        match made {
            Ok(()) => {
                waiting.pop_front();
                given += 1;
            }
            Err(problem) => {
                tracing::error!(%problem, "the natural voice failed");
                stuck = Some(Some(problem));
            }
        }
    }
}

/// Sound on its way to the loudspeakers.
#[derive(Default)]
struct Queue {
    sounds: VecDeque<Vec<f32>>,
    /// How much of the first one has played.
    at: usize,
    played: usize,
    problem: Option<String>,
}

impl Queue {
    /// The next sample: silence if there's nothing to play.
    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    fn next(&mut self) -> f32 {
        while let Some(sound) = self.sounds.front() {
            if let Some(sample) = sound.get(self.at) {
                self.at += 1;
                return *sample;
            }
            self.sounds.pop_front();
            self.at = 0;
            self.played += 1;
        }
        0.0
    }
}

/// The loudspeakers or headphones, open. Dropping it closes them.
struct Loudspeaker {
    queue: Arc<Mutex<Queue>>,
    /// Samples per second it wants.
    rate: u32,
    _stream: device::Stream,
}

impl Out for Loudspeaker {
    fn play(&mut self, sound: Vec<f32>) {
        let sound = resampled(sound, SAMPLE_RATE, self.rate);
        lock(&self.queue).sounds.push_back(sound);
    }

    fn played(&self) -> usize {
        lock(&self.queue).played
    }

    fn problem(&self) -> Option<String> {
        lock(&self.queue).problem.clone()
    }
}

/// `sound` at another number of samples per second. Each new sample is made
/// of the old ones around it, weighed so that nothing is heard that wasn't
/// there (a windowed sinc).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn resampled(sound: Vec<f32>, from: u32, to: u32) -> Vec<f32> {
    /// Old samples on each side, at the lower of both rates.
    const REACH: f64 = 12.0;
    if from == to || to == 0 || sound.is_empty() {
        return sound;
    }
    let step = f64::from(from) / f64::from(to);
    // Fewer samples can't hold the highest tones: they're left out.
    let scale = step.recip().min(1.0);
    let reach = REACH / scale;
    let count = (sound.len() as f64 / step) as usize;
    (0..count)
        .map(|index| {
            let at = index as f64 * step;
            let first = (at - reach).ceil().max(0.0) as usize;
            let last = ((at + reach) as usize).min(sound.len() - 1);
            let (mut sum, mut weights) = (0.0, 0.0);
            for (offset, sample) in sound[first..=last].iter().enumerate() {
                let away = (first + offset) as f64 - at;
                let turn = std::f64::consts::PI * away * scale;
                let sinc = if turn.abs() < 1e-9 {
                    1.0
                } else {
                    turn.sin() / turn
                };
                let window = (std::f64::consts::FRAC_PI_2 * away / reach).cos().powi(2);
                sum += f64::from(*sample) * sinc * window;
                weights += sinc * window;
            }
            // At the ends there's less around it.
            (sum / if weights.abs() < 0.5 { 1.0 } else { weights }) as f32
        })
        .collect()
}

#[cfg(any(windows, target_os = "macos"))]
mod device {
    use super::{Arc, AtomicBool, Loudspeaker, Mutex, Ordering, Queue, lock};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};

    pub use cpal::Stream;

    fn said(error: &cpal::Error) -> String {
        format!("the sound doesn't work: {error}")
    }

    /// Opens what the system plays sound with. `quiet`: silence from now on.
    pub fn open(quiet: Arc<AtomicBool>) -> Result<Loudspeaker, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("there's nothing to play sound with")?;
        let config = device.default_output_config().map_err(|e| said(&e))?;
        let format = config.sample_format();
        let config: cpal::StreamConfig = config.into();
        let rate = config.sample_rate;
        let queue = Arc::new(Mutex::new(Queue::default()));
        let sound = queue.clone();
        let stream = match format {
            SampleFormat::F32 => stream::<f32>(&device, config, sound, quiet),
            SampleFormat::I16 => stream::<i16>(&device, config, sound, quiet),
            SampleFormat::I32 => stream::<i32>(&device, config, sound, quiet),
            SampleFormat::U8 => stream::<u8>(&device, config, sound, quiet),
            other => return Err(format!("sound as {other} isn't supported")),
        }
        .map_err(|e| said(&e))?;
        stream.play().map_err(|e| said(&e))?;
        Ok(Loudspeaker {
            queue,
            rate,
            _stream: stream,
        })
    }

    fn stream<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        queue: Arc<Mutex<Queue>>,
        quiet: Arc<AtomicBool>,
    ) -> Result<Stream, cpal::Error> {
        let channels = usize::from(config.channels).max(1);
        let problem = queue.clone();
        device.build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                let mut queue = lock(&queue);
                let quiet = quiet.load(Ordering::Relaxed);
                for frame in data.chunks_mut(channels) {
                    let sample = if quiet { 0.0 } else { queue.next() };
                    frame.fill(T::from_sample(sample));
                }
            },
            move |error: cpal::Error| match error.kind() {
                // It goes on after these.
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                    tracing::debug!(%error, "loudspeaker");
                }
                _ => lock(&problem).problem = Some(said(&error)),
            },
            None,
        )
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod device {
    use super::{Arc, AtomicBool, Loudspeaker};

    /// There's never one.
    pub struct Stream;

    pub fn open(_: Arc<AtomicBool>) -> Result<Loudspeaker, String> {
        Err("Anvil can read aloud on Windows and macOS".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Plays at once, or holds on to what it gets.
    struct Pretend(Arc<Mutex<Vec<usize>>>, bool);

    impl Out for Pretend {
        fn play(&mut self, sound: Vec<f32>) {
            lock(&self.0).push(sound.len());
        }
        fn played(&self) -> usize {
            if self.1 { 0 } else { lock(&self.0).len() }
        }
        fn problem(&self) -> Option<String> {
            None
        }
    }

    fn passage(text: &str, language: Option<&'static str>) -> Passage {
        (text.into(), language)
    }

    /// Reads these, then says how far it got: what it said, how often it told
    /// that something was said, and what's left.
    fn reads(passages: &[Passage]) -> (usize, usize, Vec<Passage>, Option<String>) {
        let (tell, next) = mpsc::channel();
        for passage in passages {
            tell.send(passage.clone()).unwrap();
        }
        let state = Mutex::new(State::default());
        let played = Arc::new(Mutex::new(Vec::new()));
        let told = std::cell::Cell::new(0);
        let read = read(
            &|text, _| match text {
                "Fail." => Err("no memory".into()),
                _ => Ok(vec![0.5; 10]),
            },
            &|| Ok(Pretend(played.clone(), false)),
            &next,
            &state,
            &|| {
                told.set(told.get() + 1);
                if told.get() == passages.len() {
                    lock(&state).stopped = true;
                }
            },
        );
        let (rest, trouble) = match read {
            Read::All => (Vec::new(), None),
            Read::Until(rest, trouble) => (rest.into(), trouble),
        };
        let played = lock(&played).clone();
        assert!(played.iter().all(|length| *length == 10 + BREATH));
        (played.len(), told.get(), rest, trouble)
    }

    #[test]
    fn it_says_one_after_another() {
        let all = ["One.", "Two.", "Three.", "Four."].map(|text| passage(text, None));
        assert_eq!(reads(&all), (4, 4, Vec::new(), None));
    }

    #[test]
    fn what_it_cannot_say_another_voice_does_and_nothing_twice() {
        let all = [
            passage("One.", Some("en")),
            passage("Fail.", None),
            passage("Three.", None),
        ];
        let trouble = Some("no memory".to_string());
        assert_eq!(reads(&all), (1, 1, all[1..].to_vec(), trouble));
        // A language it doesn't speak is no trouble.
        let all = [passage("One.", None), passage("שלום", Some("he"))];
        assert_eq!(reads(&all), (1, 1, all[1..].to_vec(), None));
    }

    #[test]
    fn it_stops_at_once_and_makes_only_a_little_ahead() {
        let (tell, next) = mpsc::channel();
        for _ in 0..10 {
            tell.send(passage("A sentence.", None)).unwrap();
        }
        let state = Arc::new(Mutex::new(State::default()));
        let made = Arc::new(Mutex::new(Vec::new()));
        let (shared, played) = (state.clone(), made.clone());
        let reading = std::thread::spawn(move || {
            let open = || Ok(Pretend(played.clone(), true));
            let read = read(&|_, _| Ok(vec![0.5; 10]), &open, &next, &shared, &|| {});
            matches!(read, Read::All)
        });
        let start = Instant::now();
        while lock(&made).len() < AHEAD {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(LOOK * 4);
        assert_eq!(lock(&made).len(), AHEAD);
        lock(&state).stopped = true;
        assert!(reading.join().unwrap());
    }

    #[test]
    fn sounds_play_in_order_then_silence() {
        let mut queue = Queue::default();
        assert_eq!((queue.next(), queue.played), (0.0, 0));
        queue.sounds.extend([vec![0.1, 0.2], vec![], vec![0.3]]);
        let heard: Vec<f32> = (0..3).map(|_| queue.next()).collect();
        assert_eq!(heard, [0.1, 0.2, 0.3]);
        // The last one is over once something after it is asked for.
        assert_eq!(queue.played, 2);
        assert_eq!((queue.next(), queue.played), (0.0, 3));
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn another_rate_sounds_the_same() {
        let tone = |rate: u32, pitch: f32| -> Vec<f32> {
            let step = std::f32::consts::TAU * pitch / rate as f32;
            (0..rate / 4).map(|n| (n as f32 * step).sin()).collect()
        };
        for to in [48_000, 96_000, 24_000, 16_000] {
            let made = resampled(tone(SAMPLE_RATE, 440.0), SAMPLE_RATE, to);
            let right = tone(to, 440.0);
            assert!(made.len().abs_diff(right.len()) <= 1, "{to}");
            let inside = 200..right.len() - 200;
            let off = made[inside.clone()].iter().zip(&right[inside]);
            let most = off.fold(0.0_f32, |most, (a, b)| most.max((a - b).abs()));
            assert!(most < 0.01, "{to}: {most}");
        }
        // Too high for the lower rate: gone, not another tone.
        let high = resampled(tone(SAMPLE_RATE, 12_000.0), SAMPLE_RATE, 16_000);
        let loudest = high[200..high.len() - 200].iter();
        let loudest = loudest.fold(0.0_f32, |most, x| most.max(x.abs()));
        assert!(loudest < 0.02, "{loudest}");
        assert_eq!(resampled(vec![0.5], 44_100, 44_100), [0.5]);
    }

    /// On a computer with loudspeakers: `ANVIL_TEST_SETUP_DIR` has the voice.
    #[test]
    #[ignore = "needs the voice, and plays sound"]
    fn you_hear_it() {
        let root = std::env::var_os("ANVIL_TEST_SETUP_DIR").unwrap();
        let files = Natural::new(root.into()).unwrap().unwrap();
        let mouth = Arc::new(Mouth::new(files));
        assert!(mouth.reads());
        let reader = reader(mouth.clone(), || {});
        reader.say("Hi, I'm Anvil.", Some("en"));
        reader.say("This is how I sound when I read an answer to you.", None);
        while !reader.done() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!((reader.problem(), mouth.trouble()), (None, None));
    }
}
