//! From sound to words while you talk. The model that listens takes a whole
//! recording, not a stream: so the sound is cut into phrases where you pause,
//! and a phrase you're still saying is asked about again as it grows. That
//! way words appear as you say them, and the last answer has all of them.

use std::collections::VecDeque;
use std::future::Future;
use std::time::{Duration, Instant};

use anvil_llm::CancellationToken;

use super::microphone::{Shared, lock, not_allowed};

/// What sound is looked at in, in milliseconds.
const FRAME: usize = 30;
/// Frames in `ms` milliseconds.
const fn frames(ms: usize) -> usize {
    ms / FRAME
}
/// A pause this long ends a phrase.
const PAUSE: usize = frames(780);
/// After a pause this long, all you said so far was heard whole.
const BREATH: usize = frames(240);
/// Shorter sounds aren't speech: a click, a key.
const SHORTEST: usize = frames(150);
/// Kept from before the first sound: words start softly.
const LEAD: usize = frames(300);
/// A phrase isn't longer: it's cut at the quietest place near its end.
const LONGEST: usize = frames(20_000);
/// Without a word for this long, it switches off.
const SILENCE: usize = frames(10_000);
/// In a conversation, a pause this long ends your turn, if what you said
/// sounds finished; else this much longer. The first is short enough to feel
/// like talking, and the second leaves you time to think.
const TURN: usize = frames(1600);
const THINKING: usize = frames(3200);
/// In a conversation, how long it waits for you to start.
const PATIENCE: usize = frames(30_000);
/// Words of an unfinished phrase are only worth it if they come this soon.
const SOON: f32 = 1.5;

/// A phrase, and how many of its frames had a voice in them.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub sound: Vec<f32>,
    pub voiced: usize,
}

/// Cuts sound into phrases.
pub struct Phrases {
    /// Samples in a frame.
    frame: usize,
    /// Not a whole frame yet.
    rest: Vec<f32>,
    /// The phrase now, and how loud each of its frames is.
    sound: Vec<f32>,
    levels: Vec<f32>,
    voiced: usize,
    /// Frames since the last voice.
    quiet: usize,
    /// How loud the last seconds were: the least is the room.
    recent: VecDeque<f32>,
    whole: VecDeque<Phrase>,
}

impl Phrases {
    pub fn new(rate: u32) -> Self {
        Self {
            frame: (rate as usize * FRAME / 1000).max(1),
            rest: Vec::new(),
            sound: Vec::new(),
            levels: Vec::new(),
            voiced: 0,
            quiet: 0,
            recent: VecDeque::new(),
            whole: VecDeque::new(),
        }
    }

    pub fn hear(&mut self, samples: &[f32]) {
        self.rest.extend_from_slice(samples);
        let rest = std::mem::take(&mut self.rest);
        let mut frames = rest.chunks_exact(self.frame);
        for frame in &mut frames {
            self.hear_frame(frame);
        }
        self.rest = frames.remainder().to_vec();
    }

    fn hear_frame(&mut self, frame: &[f32]) {
        let count = frame.len() as f32;
        // Some microphones' silence isn't at zero.
        let middle = frame.iter().sum::<f32>() / count;
        let power = frame.iter().map(|s| (s - middle).powi(2)).sum::<f32>();
        let level = (power / count).sqrt();
        if self.recent.len() == frames(5000) {
            self.recent.pop_front();
        }
        self.recent.push_back(level);
        let room = self.recent.iter().copied().fold(f32::MAX, f32::min);
        let voice = level > (room * 3.0).clamp(0.004, 0.03);

        self.sound.extend_from_slice(frame);
        self.levels.push(level);
        if voice {
            self.voiced += 1;
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        if self.voiced == 0 {
            self.keep_last(LEAD);
        } else if self.quiet >= PAUSE {
            self.end_phrase(self.levels.len());
        } else if self.levels.len() >= LONGEST {
            // Between two words, if there's a place like that.
            let start = LONGEST * 3 / 4;
            let quietest = (start..self.levels.len())
                .min_by(|a, b| self.levels[*a].total_cmp(&self.levels[*b]))
                .unwrap_or(start);
            self.end_phrase(quietest);
        }
    }

    /// Drops all but the last `count` frames.
    fn keep_last(&mut self, count: usize) {
        let extra = self.levels.len().saturating_sub(count);
        self.levels.drain(..extra);
        self.sound.drain(..extra * self.frame);
    }

    /// The first `count` frames are a phrase; the rest starts the next.
    fn end_phrase(&mut self, count: usize) {
        let next = self.sound.split_off(count * self.frame);
        let sound = std::mem::replace(&mut self.sound, next);
        self.levels.drain(..count);
        if self.voiced >= SHORTEST {
            let voiced = self.voiced;
            self.whole.push_back(Phrase { sound, voiced });
        }
        // What was cut off in the middle of talking has a voice in it.
        self.voiced = if self.quiet < self.levels.len() {
            self.levels.len() - self.quiet
        } else {
            0
        };
    }

    /// Nothing more comes: what's there is the last phrase.
    pub fn finish(&mut self) {
        self.end_phrase(self.levels.len());
    }

    /// The next phrase you finished.
    pub fn next(&mut self) -> Option<Phrase> {
        self.whole.pop_front()
    }

    /// Seconds of sound in the phrase you're saying, if you are.
    fn talking(&self) -> Option<f32> {
        let seconds = (self.levels.len() * FRAME) as f32 / 1000.0;
        (self.voiced >= SHORTEST).then_some(seconds)
    }
}

/// A recording as a WAV file: 16 bits, one channel. The server brings it to
/// the rate its model wants.
pub fn wav(sound: &[f32], rate: u32) -> Vec<u8> {
    let size = u32::try_from(sound.len() * 2).unwrap_or(u32::MAX - 36);
    let mut file = Vec::with_capacity(44 + sound.len() * 2);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + size).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16_u32.to_le_bytes());
    // PCM, one channel.
    file.extend_from_slice(&1_u16.to_le_bytes());
    file.extend_from_slice(&1_u16.to_le_bytes());
    file.extend_from_slice(&rate.to_le_bytes());
    file.extend_from_slice(&(rate * 2).to_le_bytes());
    file.extend_from_slice(&2_u16.to_le_bytes());
    file.extend_from_slice(&16_u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&size.to_le_bytes());
    for sample in sound {
        let sample = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        file.extend_from_slice(&sample.to_le_bytes());
    }
    file
}

/// `words` after `before`, with a space between them if there's none.
pub fn join(before: &str, words: &str) -> String {
    if words.is_empty() || before.is_empty() || before.ends_with(char::is_whitespace) {
        format!("{before}{words}")
    } else {
        format!("{before} {words}")
    }
}

/// What makes words of sound.
pub trait Ear: Send + Sync {
    /// Gets it going, if it isn't.
    fn ready(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn hear(&self, wav: Vec<u8>) -> impl Future<Output = Result<String, String>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// All you said so far.
    Words(String),
    /// The microphone is off; the last words are on their way.
    Closed,
    Finished,
    Failed(String),
}

/// When listening ends by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    /// You're silent for 10 seconds.
    Silence,
    /// You've said something and stopped talking: a conversation.
    YourTurnIsOver,
}

/// How long a pause after these words ends your turn.
fn pause_after(words: &str) -> usize {
    /// Nobody stops here.
    const HANGING: [&str; 10] = [
        "and", "or", "but", "so", "because", "the", "a", "um", "uh", "hmm",
    ];
    let words = words.trim_end();
    let sentence = words.ends_with(['.', '!', '?', '。', '！', '？', '؟', '।']);
    let last = words
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    if sentence && !words.ends_with("..") && !HANGING.contains(&last.as_str()) {
        TURN
    } else {
        THINKING
    }
}

/// Listens until you're done: until `finish`, or as `until` says.
/// `microphone` is dropped then, which switches it off.
pub async fn listen<M: Send>(
    microphone: M,
    heard: Shared,
    ear: &impl Ear,
    finish: CancellationToken,
    until: Until,
    news: impl Fn(News) + Send,
) {
    let mut microphone = Some(microphone);
    // The microphone is on already: what you say meanwhile waits in `heard`.
    if let Err(reason) = ear.ready().await {
        return news(News::Failed(reason));
    }
    let mut phrases: Option<(Phrases, u32)> = None;
    let mut kept = String::new();
    // The last answer about a phrase that wasn't whole: with how much voice
    // in it, whether that had been heard to its end, and the words.
    let mut partly: Option<(usize, bool, String)> = None;
    // Seconds of work for a second of sound.
    let mut pace: Option<f32> = None;
    let mut problem = None;
    let mut last_sound = Instant::now();
    loop {
        let (samples, rate, anything) = {
            let mut heard = lock(&heard);
            problem = problem.or(heard.failed.take());
            let samples = std::mem::take(&mut heard.samples);
            (samples, heard.rate, heard.anything)
        };
        if rate > 0 && phrases.is_none() {
            phrases = Some((Phrases::new(rate), rate));
        }
        if !samples.is_empty() {
            last_sound = Instant::now();
            if let Some((phrases, _)) = &mut phrases {
                phrases.hear(&samples);
            }
        }
        let patience = match until {
            Until::Silence => SILENCE,
            Until::YourTurnIsOver => PATIENCE,
        };
        let silent = phrases.as_ref().is_some_and(|(p, _)| p.quiet >= patience)
            || last_sound.elapsed() > Duration::from_secs(10);
        // Everything you said is written down, and nothing came since.
        let over = until == Until::YourTurnIsOver
            && kept.contains(char::is_alphanumeric)
            && phrases.as_ref().is_some_and(|(p, _)| {
                p.whole.is_empty() && p.talking().is_none() && p.quiet >= pause_after(&kept)
            });
        let done = finish.is_cancelled() || silent || over;
        if microphone.is_some() && (done || problem.is_some()) {
            microphone = None;
            if !anything && problem.is_none() && silent {
                problem = Some(not_allowed());
            }
            if let Some((phrases, _)) = &mut phrases {
                phrases.finish();
            }
            news(News::Closed);
        }

        let mut ask = None;
        if let Some((phrases, rate)) = &mut phrases {
            if let Some(phrase) = phrases.next() {
                match partly.take() {
                    // Nothing was said since.
                    Some((voiced, true, words)) if voiced == phrase.voiced => {
                        kept = join(&kept, &words);
                        news(News::Words(kept.clone()));
                        continue;
                    }
                    _ => ask = Some((phrase, true, true)),
                }
            } else if microphone.is_some()
                && let Some(seconds) = phrases.talking()
                && pace.is_none_or(|pace| pace * seconds <= SOON)
            {
                let voiced = phrases.voiced;
                let breath = phrases.quiet >= BREATH;
                let (before, to_its_end) = partly
                    .as_ref()
                    .map_or((0, false), |(voiced, end, _)| (*voiced, *end));
                let more = voiced >= before + frames(450);
                let ended = breath && (voiced > before || !to_its_end);
                if more || ended {
                    let sound = phrases.sound.clone();
                    ask = Some((Phrase { sound, voiced }, false, breath));
                }
            }
            if let Some((phrase, whole, to_its_end)) = ask {
                let seconds = phrase.sound.len() as f32 / *rate as f32;
                let start = Instant::now();
                let words = match ear.hear(wav(&phrase.sound, *rate)).await {
                    Ok(words) => words,
                    Err(reason) => return news(News::Failed(reason)),
                };
                pace = Some(start.elapsed().as_secs_f32() / seconds.max(0.1));
                let all = join(&kept, &words);
                if whole {
                    kept.clone_from(&all);
                } else {
                    partly = Some((phrase.voiced, to_its_end, words));
                }
                news(News::Words(all));
                continue;
            }
        }
        if microphone.is_none() {
            return news(problem.map_or(News::Finished, News::Failed));
        }
        tokio::select! {
            () = finish.cancelled() => {}
            () = tokio::time::sleep(Duration::from_millis(60)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::microphone::Heard;
    use super::*;
    use std::sync::{Arc, Mutex};

    const RATE: u32 = 16_000;

    /// `ms` of a tone as loud as `level`.
    fn sound(ms: usize, level: f32) -> Vec<f32> {
        (0..RATE as usize * ms / 1000)
            .map(|i| level * (i as f32 * 0.2).sin())
            .collect()
    }

    fn seconds(phrase: &Phrase) -> f32 {
        phrase.sound.len() as f32 / RATE as f32
    }

    #[test]
    fn a_pause_ends_a_phrase_and_a_click_is_none() {
        let mut phrases = Phrases::new(RATE);
        phrases.hear(&sound(2000, 0.001));
        phrases.hear(&sound(60, 0.4));
        phrases.hear(&sound(2000, 0.001));
        assert_eq!(phrases.next(), None, "a click isn't speech");
        phrases.hear(&sound(1500, 0.2));
        assert!(phrases.talking().is_some());
        // A breath within a sentence doesn't cut it.
        phrases.hear(&sound(400, 0.001));
        phrases.hear(&sound(1000, 0.2));
        assert_eq!(phrases.next(), None);
        phrases.hear(&sound(900, 0.001));
        let phrase = phrases.next().unwrap();
        assert!((3.0..4.2).contains(&seconds(&phrase)), "{phrase:?}");
        assert!(phrases.talking().is_none());
        // Without a pause, being done ends it.
        phrases.hear(&sound(600, 0.2));
        phrases.finish();
        assert!(phrases.next().is_some());
        phrases.finish();
        assert_eq!(phrases.next(), None);
    }

    #[test]
    fn a_noisy_room_isnt_talking() {
        let mut phrases = Phrases::new(RATE);
        phrases.hear(&sound(12_000, 0.02));
        // At first it can't know; then it does.
        while phrases.next().is_some() {}
        phrases.hear(&sound(3000, 0.02));
        assert_eq!(phrases.next(), None);
        assert!(phrases.quiet > frames(5000), "{}", phrases.quiet);
        phrases.hear(&sound(1000, 0.2));
        phrases.hear(&sound(1000, 0.02));
        assert!(phrases.next().is_some());
    }

    #[test]
    fn talking_on_is_cut_and_nothing_is_lost() {
        let mut phrases = Phrases::new(RATE);
        let mut said = 0;
        for _ in 0..30 {
            let words = [sound(900, 0.2), sound(120, 0.001)].concat();
            said += words.len();
            phrases.hear(&words);
        }
        phrases.finish();
        let mut heard = 0;
        let mut count = 0;
        while let Some(phrase) = phrases.next() {
            assert!(seconds(&phrase) <= 20.1);
            heard += phrase.sound.len();
            count += 1;
        }
        assert_eq!(count, 2);
        assert!(said - heard <= RATE as usize * FRAME / 1000);
    }

    #[test]
    fn a_recording_is_a_wav_file() {
        let file = wav(&[0.0, 1.0, -2.0], 48_000);
        assert_eq!(file.len(), 50);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(file[24..28], 48_000_u32.to_le_bytes());
        assert_eq!(file[40..44], 6_u32.to_le_bytes());
        assert_eq!(file[46..48], i16::MAX.to_le_bytes());
        assert_eq!(file[48..50], (-i16::MAX).to_le_bytes());
    }

    #[test]
    fn words_go_after_what_was_there() {
        assert_eq!(join("", "Hello."), "Hello.");
        assert_eq!(join("Hello.", "You."), "Hello. You.");
        assert_eq!(join("One\n", "two"), "One\ntwo");
        assert_eq!(join("One", ""), "One");
    }

    /// Says how much sound it was given, in tenths of a second.
    struct Counts {
        asked: Mutex<Vec<usize>>,
        problem: Option<&'static str>,
    }

    impl Ear for Counts {
        async fn ready(&self) -> Result<(), String> {
            Ok(())
        }
        async fn hear(&self, wav: Vec<u8>) -> Result<String, String> {
            if let Some(problem) = self.problem {
                return Err(problem.into());
            }
            let tenths = (wav.len() - 44) / 2 / (RATE as usize / 10);
            let mut asked = self.asked.lock().unwrap();
            asked.push(tenths);
            Ok(format!("words{}", asked.len()))
        }
    }

    struct Told(Arc<Mutex<Vec<News>>>);

    impl Told {
        fn new() -> (Self, impl Fn(News) + Send) {
            let all = Arc::new(Mutex::new(Vec::new()));
            let told = all.clone();
            (Self(all), move |news| told.lock().unwrap().push(news))
        }
        fn all(&self) -> Vec<News> {
            self.0.lock().unwrap().clone()
        }
    }

    fn microphone(samples: Vec<f32>) -> Shared {
        Arc::new(Mutex::new(Heard {
            rate: RATE,
            samples,
            anything: true,
            failed: None,
        }))
    }

    #[tokio::test]
    async fn what_you_said_comes_and_silence_switches_it_off() {
        let ear = Counts {
            asked: Mutex::default(),
            problem: None,
        };
        let talk = [
            sound(1000, 0.2),
            sound(1000, 0.001),
            sound(2000, 0.2),
            sound(11_000, 0.001),
        ]
        .concat();
        let (told, news) = Told::new();
        listen(
            (),
            microphone(talk),
            &ear,
            CancellationToken::new(),
            Until::Silence,
            news,
        )
        .await;
        let expected = [
            News::Closed,
            News::Words("words1".into()),
            News::Words("words1 words2".into()),
            News::Finished,
        ];
        assert_eq!(told.all(), expected);
    }

    #[tokio::test]
    async fn words_appear_as_you_say_them() {
        let ear = Counts {
            asked: Mutex::default(),
            problem: None,
        };
        let heard = microphone(sound(1000, 0.2));
        let (told, news) = Told::new();
        let finish = CancellationToken::new();
        let talking = async {
            let words = |count: usize| {
                let told = &told;
                async move {
                    for _ in 0..200 {
                        if told.all().len() >= count {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    panic!("no {count} news: {:?}", told.all());
                }
            };
            words(1).await;
            lock(&heard).samples.extend(sound(1000, 0.2));
            words(2).await;
            // A breath: it's asked once more, and that's the phrase.
            lock(&heard).samples.extend(sound(300, 0.001));
            words(3).await;
            lock(&heard).samples.extend(sound(700, 0.001));
            words(4).await;
            finish.cancel();
        };
        let (off, on) = std::sync::mpsc::channel::<()>();
        tokio::join!(
            listen(
                off,
                heard.clone(),
                &ear,
                finish.clone(),
                Until::Silence,
                news
            ),
            talking
        );
        assert!(on.recv().is_err(), "the microphone is off");
        let words = |n: usize| News::Words(format!("words{n}"));
        let expected = [
            words(1),
            words(2),
            words(3),
            words(3),
            News::Closed,
            News::Finished,
        ];
        assert_eq!(told.all(), expected);
        assert_eq!(ear.asked.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_pause_ends_your_turn_in_a_conversation() {
        /// Always the same words.
        struct Says(&'static str);
        impl Ear for Says {
            async fn ready(&self) -> Result<(), String> {
                Ok(())
            }
            async fn hear(&self, _: Vec<u8>) -> Result<String, String> {
                Ok(self.0.into())
            }
        }
        // The microphone stays open, and its sound comes at once: if the
        // turn isn't over after it, nothing ends it here.
        let over = |words: &'static str, talk: Vec<f32>| async move {
            let (told, news) = Told::new();
            let (heard, finish) = (microphone(talk), CancellationToken::new());
            let turn = Until::YourTurnIsOver;
            let ear = Says(words);
            let listening = listen((), heard, &ear, finish, turn, news);
            let ended = tokio::time::timeout(Duration::from_millis(500), listening).await;
            (ended.is_ok(), told.all())
        };
        let talk = |quiet: usize| [sound(1000, 0.2), sound(quiet, 0.001)].concat();
        let (ended, told) = over("How are you?", talk(1800)).await;
        assert!(ended);
        let expected = [
            News::Words("How are you?".into()),
            News::Closed,
            News::Finished,
        ];
        assert_eq!(told, expected);
        assert!(!over("How are you?", talk(1200)).await.0, "a short pause");
        assert!(!over("I'd like bread and.", talk(1800)).await.0);
        assert!(over("I'd like bread and.", talk(3500)).await.0);
        // You went on while the words before were written down.
        let more = [talk(1000), sound(1000, 0.2)].concat();
        assert!(!over("How are you?", more).await.0);
        // Noise without words isn't a turn, but silence ends it some time.
        assert!(!over("", talk(12_000)).await.0);
        assert!(over("", talk(31_000)).await.0);
    }

    #[test]
    fn what_sounds_unfinished_gets_more_time() {
        for finished in ["Yes.", "What's that?", "好的。"] {
            assert_eq!(pause_after(finished), TURN, "{finished}");
        }
        for not in ["I think", "Well,", "Bread and.", "Um.", "And then..."] {
            assert_eq!(pause_after(not), THINKING, "{not}");
        }
    }

    #[tokio::test]
    async fn problems_are_told() {
        let ear = Counts {
            asked: Mutex::default(),
            problem: Some("it broke"),
        };
        let (told, news) = Told::new();
        let heard = microphone(sound(1000, 0.2));
        listen(
            (),
            heard,
            &ear,
            CancellationToken::new(),
            Until::Silence,
            news,
        )
        .await;
        assert_eq!(told.all(), [News::Failed("it broke".into())]);

        // A Mac that doesn't let Anvil listen gives perfect silence.
        let (told, news) = Told::new();
        let heard = microphone(vec![0.0; RATE as usize * 11]);
        lock(&heard).anything = false;
        listen(
            (),
            heard,
            &ear,
            CancellationToken::new(),
            Until::Silence,
            news,
        )
        .await;
        assert_eq!(told.all(), [News::Closed, News::Failed(not_allowed())]);

        // Unplugged: the words before it still come.
        let ear = Counts {
            asked: Mutex::default(),
            problem: None,
        };
        let (told, news) = Told::new();
        let heard = microphone(sound(1000, 0.2));
        lock(&heard).failed = Some("gone".into());
        listen(
            (),
            heard,
            &ear,
            CancellationToken::new(),
            Until::Silence,
            news,
        )
        .await;
        let expected = [
            News::Closed,
            News::Words("words1".into()),
            News::Failed("gone".into()),
        ];
        assert_eq!(told.all(), expected);
    }
}
