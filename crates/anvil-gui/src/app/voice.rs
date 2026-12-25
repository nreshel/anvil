//! Talking with Anvil in the window: the microphone in the composer, the
//! model that listens and its download, and answers read aloud. That works as
//! on the iPhone (`Voice` in ios/Anvil/Voice.swift). Here, both also go on by
//! themselves: a conversation.

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use anvil_llm::{CancellationToken, admin};
use anvil_setup::first_run::{GIB, Listener, Natural, Speech};
use eframe::egui::{self, Align, Frame, Label, Layout, RichText, Ui, vec2};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::dialogs::{self, divider, setting};
use super::{App, layout};
use crate::task::Task;
use crate::theme;
use crate::thread::{self, Item, Thread};
use crate::voice::aloud::{self, Reader};
use crate::voice::listening::{self, Ear, News, Until};
use crate::voice::microphone::{Microphone, Shared};
use crate::voice::natural::{self, Mouth};
use crate::voice::spoken;
use crate::widgets::{self, Icon};

/// When an answer is read without your asking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Aloud {
    Never,
    /// If you spoke the message.
    #[default]
    Spoken,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Listening {
    Off,
    On,
    /// The microphone is off; the last words are on their way.
    Finishing,
}

/// The model that listens, started when you first talk.
struct Ears {
    speech: Speech,
    running: tokio::sync::Mutex<Option<Listener>>,
}

impl Ears {
    async fn url(&self) -> Result<String, String> {
        let mut running = self.running.lock().await;
        if let Some(listener) = running.as_mut()
            && listener.running()
        {
            return Ok(listener.url().to_string());
        }
        let listener = self.speech.start().await.map_err(|e| format!("{e:#}"))?;
        let url = listener.url().to_string();
        *running = Some(listener);
        Ok(url)
    }

    async fn stop(&self) {
        if let Some(listener) = self.running.lock().await.take() {
            listener.stop().await;
        }
    }
}

impl Ear for Ears {
    async fn ready(&self) -> Result<(), String> {
        self.url().await.map(|_| ())
    }

    async fn hear(&self, wav: Vec<u8>) -> Result<String, String> {
        let url = self.url().await?;
        admin::transcribe(&url, wav)
            .await
            .map_err(|error| format!("Couldn't turn what you said into text: {error}"))
    }
}

/// The model that listens, or the voice, on its way here.
struct Installing {
    progress: Arc<Mutex<String>>,
    result: mpsc::Receiver<Result<(), String>>,
    cancel: CancellationToken,
}

impl Drop for Installing {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What there is to download.
#[derive(Clone)]
enum Thing {
    Ears(Box<Speech>),
    Voice(Arc<Mouth>),
}

impl Thing {
    async fn install(
        &self,
        cancel: &CancellationToken,
        status: impl Fn(String),
    ) -> anyhow::Result<()> {
        match self {
            Self::Ears(speech) => speech.install(cancel, status).await,
            Self::Voice(mouth) => mouth.files.install(cancel, status).await,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Ears(_) => "Talk to Anvil",
            Self::Voice(_) => "A natural voice",
        }
    }

    fn about(&self) -> String {
        match self {
            Self::Ears(speech) => format!(
                "Anvil writes down what you say on this computer: your voice never leaves it. That \
                 takes a small model, {}, which it downloads once ({}). While you talk, it uses \
                 about 2 GB of memory.",
                speech.name(),
                gb(speech.bytes())
            ),
            Self::Voice(mouth) => format!(
                "Answers read aloud sound like a person, not a machine. The voice, {}, is made on \
                 this computer: what it reads isn't sent to anyone. Anvil downloads it once ({}). \
                 While it reads, it uses about 0.5 GB of memory.",
                mouth.files.name(),
                gb(mouth.files.bytes())
            ),
        }
    }
}

/// Asking to download it, or doing so.
struct Offer {
    thing: Thing,
    installing: Option<Installing>,
    problem: Option<String>,
    then: Then,
}

/// What you wanted to do when the download was offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Nothing,
    Listen,
    Converse,
    /// Hear the voice.
    Sample,
}

/// Talking hands-free: it sends when you stop talking, reads the answer, and
/// listens again.
#[derive(Default)]
struct Conversation {
    /// The message it's sending: anything else in the composer, you typed.
    sending: Option<String>,
    /// It says that you're needed at the screen.
    notice: Option<Reader>,
}

/// Whose turn it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnNow {
    Yours,
    /// Your last words are written down, or the answer is on its way.
    Working,
    Speaking,
    /// It asks something that takes a click.
    NeedsYou,
}

/// Words that end a conversation, if you say nothing else.
fn is_goodbye(words: &str) -> bool {
    let words = words.to_lowercase();
    let words = words.split(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let words = words.join(" ");
    let words = words.strip_suffix(" anvil").unwrap_or(&words);
    [
        "stop",
        "stop listening",
        "goodbye",
        "bye",
        "bye bye",
        "end the conversation",
    ]
    .contains(&words)
}

/// An answer being read aloud.
struct Reading {
    /// Which of the chat's items.
    index: usize,
    said: Vec<String>,
    /// It's written, and all of it handed over.
    whole: bool,
    reader: Reader,
}

pub(super) struct Voice {
    /// None where Anvil can't listen.
    ears: Option<Arc<Ears>>,
    offer: Option<Offer>,
    pub(super) listening: Listening,
    task: Option<JoinHandle<()>>,
    finish: CancellationToken,
    /// Of this listening only: what comes late from the one before is lost.
    news: Option<mpsc::Receiver<News>>,
    /// What was in the composer, and what listening last put there.
    before: Option<String>,
    written: Option<String>,
    /// The message in the composer has words you said.
    dictated: bool,
    /// You sent it before the last words were there: it goes when they are.
    send_then: bool,
    /// The message is sent and its answer is to be read: the first one from
    /// this item on.
    expecting: Option<usize>,
    reading: Option<Reading>,
    conversation: Option<Conversation>,
    pub(super) speaks: bool,
    /// None where there is none.
    natural: Option<Arc<Mouth>>,
    /// Says a sentence, for you to hear the voice you chose.
    sample: Option<Reader>,
    /// Makes a reader; tests have one without a sound. The natural voice
    /// comes first, if it's here.
    pub(super) reader: fn(&egui::Context) -> Reader,
    /// Each time it listens, tests get this instead of a microphone.
    #[cfg(test)]
    told: Option<mpsc::Sender<mpsc::Sender<News>>>,
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

/// The voice you have if you don't choose one.
pub(super) fn usual() -> String {
    anvil_voice::VOICES[0].into()
}

impl Voice {
    /// `root`: where setup keeps its models, on a computer that has them.
    pub(super) fn new(root: Option<std::path::PathBuf>) -> Self {
        let natural = root.clone().and_then(|root| match Natural::new(root) {
            Ok(files) => files.map(|files| Arc::new(Mouth::new(files))),
            Err(error) => {
                tracing::error!(%error, "no natural voice");
                None
            }
        });
        let speech = root.and_then(|root| match Speech::new(root) {
            Ok(speech) => Some(speech),
            Err(error) => {
                tracing::error!(%error, "no speech model");
                None
            }
        });
        Self {
            ears: speech.map(|speech| {
                Arc::new(Ears {
                    speech,
                    running: tokio::sync::Mutex::new(None),
                })
            }),
            offer: None,
            listening: Listening::Off,
            task: None,
            finish: CancellationToken::new(),
            news: None,
            before: None,
            written: None,
            dictated: false,
            send_then: false,
            expecting: None,
            reading: None,
            conversation: None,
            speaks: aloud::available(),
            natural,
            sample: None,
            reader: |ctx| {
                let ctx = ctx.clone();
                Reader::new(move || ctx.request_repaint())
            },
            #[cfg(test)]
            told: None,
        }
    }

    /// Which natural voice reads: one of `anvil_voice::VOICES`, or "".
    pub(super) fn choose(&self, voice: &str) {
        if let Some(natural) = &self.natural {
            natural.choose(voice);
        }
    }

    fn new_reader(&self, ctx: &egui::Context) -> Reader {
        match &self.natural {
            Some(mouth) if mouth.reads() => {
                let ctx = ctx.clone();
                natural::reader(mouth.clone(), move || ctx.request_repaint())
            }
            _ => (self.reader)(ctx),
        }
    }

    /// Says a sentence in the voice you chose.
    fn say_hello(&mut self, ctx: &egui::Context) {
        self.stop();
        let reader = self.new_reader(ctx);
        reader.say("Hi, I'm Anvil.", Some("en"));
        reader.say(
            "This is how I sound when I read an answer to you.",
            Some("en"),
        );
        self.sample = Some(reader);
    }

    /// Whether Anvil can listen here.
    pub(super) fn listens(&self) -> bool {
        self.ears.is_some()
    }

    /// Whether it can listen and answer by itself.
    pub(super) fn converses(&self) -> bool {
        self.listens() && self.speaks
    }

    pub(super) fn conversing(&self) -> bool {
        self.conversation.is_some()
    }

    /// Its dialog is open.
    pub(super) fn asking(&self) -> bool {
        self.offer.is_some()
    }

    /// Which of the chat's answers is being read aloud.
    pub(super) fn reading(&self) -> Option<usize> {
        self.reading.as_ref().map(|reading| reading.index)
    }

    fn listen(&mut self, handle: &Handle, ctx: &egui::Context) {
        let Some(ears) = self.ears.clone() else {
            return;
        };
        self.stop_listening();
        self.stop_reading();
        let (tell, news) = mpsc::channel();
        #[cfg(test)]
        if let Some(told) = &self.told {
            let _ = told.send(tell);
            return self.hear_from(news);
        }
        self.finish = CancellationToken::new();
        let (finish, ctx) = (self.finish.clone(), ctx.clone());
        let heard = Shared::default();
        let until = if self.conversing() {
            Until::YourTurnIsOver
        } else {
            Until::Silence
        };
        // On from now: the model may still have to load.
        let microphone = Microphone::open(heard.clone());
        self.task = Some(handle.spawn(async move {
            listening::listen(
                microphone,
                heard,
                ears.as_ref(),
                finish,
                until,
                move |news| {
                    let _ = tell.send(news);
                    ctx.request_repaint();
                },
            )
            .await;
        }));
        self.hear_from(news);
    }

    pub(super) fn hear_from(&mut self, news: mpsc::Receiver<News>) {
        self.news = Some(news);
        self.listening = Listening::On;
        (self.before, self.written) = (None, None);
        self.send_then = false;
    }

    /// You're done talking: the last words still come.
    fn finish_listening(&mut self) {
        self.finish.cancel();
        if self.listening == Listening::On {
            self.listening = Listening::Finishing;
        }
    }

    /// Stops at once: the composer keeps what's in it.
    pub(super) fn stop_listening(&mut self) {
        self.finish.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.news = None;
        self.listening = Listening::Off;
        self.send_then = false;
        (self.before, self.written) = (None, None);
    }

    pub(super) fn stop_reading(&mut self) {
        self.expecting = None;
        self.reading = None;
        self.sample = None;
    }

    /// Both: you left the chat, or Anvil. False if there was nothing to stop.
    pub(super) fn stop(&mut self) -> bool {
        let busy = self.listening != Listening::Off || self.reading.is_some() || self.conversing();
        self.conversation = None;
        self.stop_listening();
        self.stop_reading();
        busy
    }

    /// Before a message goes: whether it has to wait for the last words.
    /// Sending again doesn't wait.
    pub(super) fn hold(&mut self) -> bool {
        if self.listening == Listening::Off || self.send_then {
            self.stop_listening();
            return false;
        }
        self.finish_listening();
        self.send_then = true;
        true
    }

    /// The composer changed. If it was you, typing, that's the message now.
    pub(super) fn edited(&mut self, text: &str) {
        if self.listening != Listening::Off
            && let Some(written) = &self.written
            && text != written
        {
            self.stop_listening();
            self.conversation = None;
        }
        // Typed while it answers: what you wrote isn't its to send.
        if self.listening == Listening::Off
            && !text.trim().is_empty()
            && let Some(conversation) = &self.conversation
            && conversation.sending.as_deref() != Some(text)
        {
            self.conversation = None;
        }
        if text.is_empty() {
            self.dictated = false;
        }
    }

    /// A message is on its way, and its answer comes at item `from` or
    /// later: it's read aloud if that's what you chose.
    pub(super) fn sent(&mut self, aloud: Aloud, from: usize) {
        // Sent again in another mode: still the message you spoke.
        let spoken = std::mem::take(&mut self.dictated) || self.expecting.is_some();
        self.stop_listening();
        self.stop_reading();
        if let Some(conversation) = &mut self.conversation {
            conversation.sending = None;
        }
        let read =
            aloud == Aloud::Always || (aloud == Aloud::Spoken && spoken) || self.conversing();
        self.expecting = (read && self.speaks).then_some(from);
    }

    fn begin(&mut self, index: usize, ctx: &egui::Context) {
        self.stop_reading();
        self.reading = Some(Reading {
            index,
            said: Vec::new(),
            whole: false,
            reader: self.new_reader(ctx),
        });
    }

    /// Reads an answer you asked to hear, or stops reading it.
    fn read(&mut self, index: usize, ctx: &egui::Context) {
        let same = self.reading() == Some(index);
        self.conversation = None;
        self.stop_listening();
        self.stop_reading();
        if !same {
            self.begin(index, ctx);
        }
    }

    /// Reads on, as the answer is written. Gives back what went wrong.
    fn follow(&mut self, thread: Option<&Thread>, ctx: &egui::Context) -> Option<String> {
        if self.expecting.is_none() && self.reading.is_none() {
            return None;
        }
        let Some(thread) = thread else {
            self.stop_reading();
            return None;
        };
        if let Some(from) = self.expecting {
            let mut items = thread.items.iter().enumerate().skip(from);
            match items.find(|(_, item)| matches!(item, Item::Reply(_))) {
                Some((index, _)) => self.begin(index, ctx),
                // It ended without an answer. If Chat couldn't, another mode
                // may, once you say so.
                None if thread.error.is_some()
                    || (thread.outcome.is_some()
                        && !matches!(thread.items.last(), Some(Item::SwitchMode { .. }))) =>
                {
                    self.expecting = None;
                }
                None => {}
            }
        }
        let reading = self.reading.as_mut()?;
        let index = reading.index;
        let Some(Item::Reply(text)) = thread.items.get(index) else {
            // Words weren't enough: the agent's answer comes later. Or you
            // went back to an earlier message.
            let more = thread.outcome.is_none() && thread.error.is_none();
            self.stop_reading();
            self.expecting = (more && index <= thread.items.len()).then_some(index);
            return None;
        };
        let writing = thread.answering && index + 1 == thread.items.len();
        if !reading.whole {
            let text = if writing {
                thread::arriving(text)
            } else {
                text
            };
            let passages = spoken::passages(text, !writing);
            let new = spoken::new_in(&passages, &reading.said);
            reading.said.extend(new.iter().cloned());
            if !new.is_empty() {
                let language = spoken::language(&reading.said.join(" "));
                for passage in new {
                    reading.reader.say(&passage, language);
                }
            }
            reading.whole = !writing;
        }
        let problem = reading.reader.problem();
        if problem.is_some() || (reading.whole && reading.reader.done()) {
            self.reading = None;
        }
        problem
    }

    /// Nothing goes on after the window: also not the model that listens.
    pub(super) fn quit(&mut self, runtime: &tokio::runtime::Runtime) {
        self.stop();
        self.offer = None;
        if let Some(ears) = self.ears.take() {
            let wait = Duration::from_secs(2);
            let _ = runtime.block_on(async { tokio::time::timeout(wait, ears.stop()).await });
        }
    }
}

impl App {
    /// Takes in what was heard, and reads on.
    pub(super) fn poll_voice(&mut self, ctx: &egui::Context) {
        while let Some(news) = self
            .voice
            .news
            .as_ref()
            .and_then(|news| news.try_recv().ok())
        {
            match news {
                News::Words(words) => {
                    if words.is_empty() {
                        continue;
                    }
                    let before = self
                        .voice
                        .before
                        .get_or_insert_with(|| self.composer.clone());
                    let now = listening::join(before, &words);
                    if self.voice.written.as_ref() != Some(&now) {
                        self.composer.clone_from(&now);
                        self.voice.written = Some(now);
                        self.voice.dictated = true;
                        layout::cursor_to_end(ctx, &self.composer);
                    }
                }
                News::Closed => self.voice.listening = Listening::Finishing,
                News::Finished => {
                    let send = self.voice.send_then;
                    let (before, written) = (self.voice.before.take(), self.voice.written.take());
                    self.voice.stop_listening();
                    if self.voice.conversing() {
                        self.your_turn_is_over(before, written, send, ctx);
                    } else if send {
                        self.send(ctx, false);
                    }
                }
                News::Failed(problem) => {
                    self.voice.conversation = None;
                    self.voice.stop_listening();
                    self.error = Some(problem);
                }
            }
        }
        let thread = self
            .current
            .and_then(|index| self.tasks.get(index))
            .map(|task| &task.thread);
        if let Some(problem) = self.voice.follow(thread, ctx) {
            self.voice.conversation = None;
            self.error = Some(problem);
        }
        self.keep_talking(ctx);
    }

    /// In a conversation: sends what you said. If you said nothing, or
    /// goodbye, that was it.
    fn your_turn_is_over(
        &mut self,
        before: Option<String>,
        written: Option<String>,
        send: bool,
        ctx: &egui::Context,
    ) {
        let before = before.unwrap_or_default();
        let said = written.as_deref().map(|text| text.strip_prefix(&before));
        let said = said.flatten().unwrap_or_default();
        if is_goodbye(said) {
            self.composer = before;
            self.voice.dictated = false;
            self.voice.conversation = None;
        } else if !said.trim().is_empty() || send {
            if let Some(conversation) = &mut self.voice.conversation {
                conversation.sending = Some(self.composer.clone());
            }
            self.send(ctx, false);
        } else {
            self.voice.conversation = None;
        }
    }

    /// Whose turn it is, in a conversation.
    fn turn_now(&self) -> Option<TurnNow> {
        self.voice.conversation.as_ref()?;
        let task = self.current.and_then(|index| self.tasks.get(index));
        let last = task.and_then(|task| task.thread.items.last());
        Some(if self.voice.listening == Listening::On {
            TurnNow::Yours
        } else if self.voice.reading.is_some() {
            TurnNow::Speaking
        } else if task.is_some_and(Task::waiting)
            || matches!(last, Some(Item::SwitchMode { answer: None }))
        {
            TurnNow::NeedsYou
        } else if self.voice.listening == Listening::Finishing
            || self.after.is_some()
            || task.is_some_and(Task::running)
        {
            TurnNow::Working
        } else {
            TurnNow::Yours
        })
    }

    /// Goes on with the conversation: it listens again once the answer was
    /// read, and says so if it needs you at the screen.
    fn keep_talking(&mut self, ctx: &egui::Context) {
        let Some(turn) = self.turn_now() else {
            return;
        };
        // Only once it needs you: a natural voice is loaded for it.
        let notice = self.voice.conversation.as_ref().map(|c| &c.notice);
        let notice = (turn == TurnNow::NeedsYou && matches!(notice, Some(None)))
            .then(|| self.voice.new_reader(ctx));
        let Some(conversation) = &mut self.voice.conversation else {
            return;
        };
        if turn != TurnNow::NeedsYou {
            conversation.notice = None;
        }
        if let Some(notice) = notice {
            notice.say("I need you at the screen.", Some("en"));
            conversation.notice = Some(notice);
        }
        match turn {
            TurnNow::Yours if self.voice.listening == Listening::Off => {
                let task = self.current.and_then(|index| self.tasks.get(index));
                let failed = task.is_some_and(|task| task.thread.error.is_some());
                // It wasn't sent, or there's no answer: the window says why.
                if failed || !self.composer.trim().is_empty() {
                    self.voice.conversation = None;
                } else {
                    self.voice.listen(&self.handle, ctx);
                }
            }
            _ => {}
        }
    }

    /// Cuts the answer short: it's your turn. False if there's nothing to cut
    /// short.
    pub(super) fn interrupt(&mut self) -> bool {
        let turn = self.turn_now();
        let working = turn == Some(TurnNow::Working) && self.voice.listening == Listening::Off;
        if turn != Some(TurnNow::Speaking) && !working {
            return false;
        }
        self.voice.stop_reading();
        self.after = None;
        if let Some(task) = self.current_task()
            && task.running()
        {
            task.stop();
        }
        true
    }

    /// Above the composer in a conversation: whose turn it is.
    pub(super) fn conversation_bar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(turn) = self.turn_now() else {
            return;
        };
        let t = theme::of(ui);
        let (title, detail) = match turn {
            TurnNow::Yours => ("Listening", "Stop talking, and it's sent"),
            TurnNow::Working => ("Working on it", ""),
            TurnNow::Speaking => ("Speaking", "Then it's your turn"),
            TurnNow::NeedsYou => ("Your choice", "Click what it should do, above"),
        };
        let can_interrupt = matches!(turn, TurnNow::Speaking | TurnNow::Working)
            && self.voice.listening == Listening::Off;
        let (mut interrupt, mut end) = (false, false);
        Frame::new()
            .fill(t.raised)
            .corner_radius(12)
            .inner_margin(egui::Margin::symmetric(14, 7))
            .show(ui, |ui| {
                let size = vec2(ui.available_width(), 26.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    end = ui
                        .button("End")
                        .on_hover_text("End the conversation (Esc)")
                        .clicked();
                    if can_interrupt {
                        interrupt = ui
                            .button("Interrupt")
                            .on_hover_text("Stop the answer and talk (Enter)")
                            .clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let color = if turn == TurnNow::Yours {
                            t.accent
                        } else {
                            t.text_3
                        };
                        widgets::icon(ui, Icon::Waves, 16.0, color);
                        ui.label(theme::semibold(title).size(13.0));
                        let detail = RichText::new(detail).size(12.5).color(t.text_3);
                        ui.add(Label::new(detail).truncate());
                    });
                });
            });
        ui.add_space(8.0);
        if end {
            self.voice.stop();
            ctx.request_repaint();
        } else if interrupt {
            self.interrupt();
            self.focus_composer = true;
            ctx.request_repaint();
        }
    }

    /// The microphone in the composer. Click it again when you're done.
    pub(super) fn microphone(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        // A conversation switches it on and off by itself.
        if !self.voice.listens() || self.voice.conversing() {
            return;
        }
        let t = theme::of(ui);
        match self.voice.listening {
            Listening::Off => {
                let button = widgets::icon_button(ui, Icon::Microphone, "Talk");
                if button.clicked() {
                    self.talk(ctx);
                }
            }
            Listening::On => {
                let ink = egui::Color32::WHITE;
                let button = widgets::round_button(
                    ui,
                    Icon::Microphone,
                    "Stop listening",
                    t.accent_fill,
                    ink,
                );
                if button.clicked() {
                    self.voice.finish_listening();
                    self.focus_composer = true;
                }
            }
            Listening::Finishing => {
                ui.add(egui::Spinner::new().size(16.0).color(t.text_3))
                    .on_hover_text("Writing down your last words");
            }
        }
    }

    fn talk(&mut self, ctx: &egui::Context) {
        let Some(ears) = &self.voice.ears else {
            return;
        };
        if ears.speech.installed() {
            self.error = None;
            self.voice.listen(&self.handle, ctx);
        } else {
            self.offer_speech(Then::Listen);
        }
    }

    /// Starts a conversation.
    pub(super) fn converse(&mut self, ctx: &egui::Context) {
        let Some(ears) = &self.voice.ears else {
            return;
        };
        if ears.speech.installed() {
            self.error = None;
            self.voice.conversation = Some(Conversation::default());
            self.voice.listen(&self.handle, ctx);
            // Enter interrupts.
            self.focus_composer = true;
        } else {
            self.offer_speech(Then::Converse);
        }
    }

    fn offer_speech(&mut self, then: Then) {
        if let Some(ears) = &self.voice.ears {
            self.offer(Thing::Ears(Box::new(ears.speech.clone())), then);
        }
    }

    fn offer(&mut self, thing: Thing, then: Then) {
        self.voice.stop_reading();
        self.voice.offer = Some(Offer {
            thing,
            installing: None,
            problem: None,
            then,
        });
    }

    /// The download of the model that listens, or of the voice: asks, and shows
    /// how far it is.
    pub(super) fn speech_dialog(&mut self, ctx: &egui::Context) {
        let Some(offer) = &mut self.voice.offer else {
            return;
        };
        let finished = offer
            .installing
            .as_ref()
            .and_then(|installing| installing.result.try_recv().ok());
        match finished {
            Some(Ok(())) => {
                let then = offer.then;
                self.voice.offer = None;
                match then {
                    Then::Nothing => {}
                    Then::Listen => self.talk(ctx),
                    Then::Converse => self.converse(ctx),
                    Then::Sample => {
                        // You got it to hear it, whatever you chose before.
                        if self.prefs.voice.is_empty() {
                            self.prefs.voice = usual();
                            self.voice.choose(&self.prefs.voice);
                        }
                        self.voice.say_hello(ctx);
                    }
                }
                return;
            }
            Some(Err(problem)) => {
                offer.installing = None;
                offer.problem = Some(problem);
            }
            None => {}
        }
        let (mut download, mut close) = (false, false);
        let modal = dialogs::modal(ctx, "speech", None).show(ctx, |ui| {
            let t = theme::of(ui);
            ui.set_width(430.0);
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.label(theme::semibold(offer.thing.title()).size(16.0));
                ui.add_space(8.0);
                let text = RichText::new(offer.thing.about()).size(13.5);
                ui.add(Label::new(text.color(t.text_2)).wrap());
                if let Thing::Voice(_) = offer.thing {
                    ui.add_space(8.0);
                    let text = "By downloading it you agree to its terms. They forbid harmful uses, \
                                such as pretending to be someone else.";
                    ui.add(Label::new(RichText::new(text).size(12.5).color(t.text_3)).wrap());
                    ui.hyperlink_to(RichText::new("Read the terms").size(12.5), anvil_voice::TERMS);
                }
                if let Some(problem) = &offer.problem {
                    ui.add_space(10.0);
                    ui.add(Label::new(RichText::new(problem).size(13.0).color(t.bad)).wrap());
                }
                if let Some(installing) = &offer.installing {
                    let progress = installing.progress.lock();
                    let progress = progress.unwrap_or_else(PoisonError::into_inner).clone();
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add(Label::new(RichText::new(progress).size(13.0)).truncate());
                    });
                    ctx.request_repaint_after(Duration::from_millis(300));
                }
                ui.add_space(18.0);
                let size = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    if offer.installing.is_none() {
                        let name = if offer.problem.is_some() {
                            "Try again"
                        } else {
                            "Download"
                        };
                        download = widgets::primary_button(ui, name).clicked();
                    }
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        // A click beside it doesn't end a download.
        close |= modal.should_close() && offer.installing.is_none();
        if close {
            self.voice.offer = None;
        } else if download {
            offer.problem = None;
            offer.installing = Some(install(offer.thing.clone(), &self.handle, ctx));
        }
    }

    pub(super) fn voice_settings(&mut self, ui: &mut Ui) {
        if !self.voice.speaks && !self.voice.listens() {
            return;
        }
        ui.add_space(14.0);
        widgets::section(ui, "Voice");
        ui.add_space(6.0);
        if self.voice.speaks {
            setting(ui, "Read answers aloud", "", |ui| {
                let choices = [
                    (Aloud::Never, "Never", ""),
                    (
                        Aloud::Spoken,
                        "When I talk",
                        "Answers to messages you spoke",
                    ),
                    (Aloud::Always, "Always", ""),
                ];
                widgets::segmented(ui, &mut self.prefs.aloud, &choices);
            });
            if let Some(mouth) = self.voice.natural.clone() {
                divider(ui);
                self.natural_settings(ui, &mouth);
            }
        }
        let Some(ears) = self.voice.ears.clone() else {
            return;
        };
        if self.voice.speaks {
            divider(ui);
        }
        let (name, size) = (ears.speech.name(), gb(ears.speech.bytes()));
        let installed = ears.speech.installed();
        let help = if installed {
            format!("{name} · {size} on this computer")
        } else {
            format!("Turns what you say into text, here · {size} to download")
        };
        let (mut delete, mut download) = (false, false);
        setting(ui, "Listening", &help, |ui| {
            if installed {
                delete =
                    widgets::icon_button(ui, Icon::Trash, "Delete the listening model").clicked();
            } else {
                download = ui.button("Download").clicked();
            }
        });
        if download {
            self.offer_speech(Then::Nothing);
        }
        if delete {
            self.voice.stop();
            let ctx = ui.ctx().clone();
            self.handle.spawn(async move {
                // Windows keeps a file that's in use.
                ears.stop().await;
                if let Err(error) = ears.speech.delete() {
                    tracing::error!(%error, "couldn't delete the speech model");
                }
                ctx.request_repaint();
            });
        }
    }

    /// The natural voice: getting it, choosing one, hearing it.
    fn natural_settings(&mut self, ui: &mut Ui, mouth: &Arc<Mouth>) {
        const NAME: &str = "Voice";
        let ctx = ui.ctx().clone();
        let size = gb(mouth.files.bytes());
        if !mouth.files.installed() {
            let help = format!("Sounds like a person, not a machine · {size} to download");
            let mut get = false;
            setting(ui, "Natural voice", &help, |ui| {
                get = ui.button("Get it…").clicked();
            });
            if get {
                self.offer(Thing::Voice(mouth.clone()), Then::Sample);
            }
            return;
        }
        let help = match mouth.trouble() {
            Some(trouble) => format!("Last time this computer's own voice read: {trouble}"),
            None => format!("{} · {size} on this computer", mouth.files.name()),
        };
        let called = |voice: &str| match voice {
            "" => "This computer's own".to_string(),
            voice => anvil_voice::called(voice),
        };
        let mut chosen = mouth.chosen();
        let (mut hear, mut delete) = (false, false);
        setting(ui, NAME, &help, |ui| {
            delete = widgets::icon_button(ui, Icon::Trash, "Delete the natural voice").clicked();
            hear = ui.button("Hear it").clicked();
            let picker = widgets::picker(NAME)
                .selected_text(called(&chosen))
                // All of them, without scrolling.
                .height(400.0)
                .show_ui(ui, |ui| {
                    for voice in anvil_voice::VOICES.into_iter().chain([""]) {
                        ui.selectable_value(&mut chosen, voice.into(), called(voice));
                    }
                })
                .response;
            widgets::name_widget(&picker, egui::Role::ComboBox, NAME);
        });
        if chosen != mouth.chosen() {
            mouth.choose(&chosen);
            self.prefs.voice = chosen;
            hear = true;
        }
        if delete {
            self.voice.stop();
            let mouth = mouth.clone();
            // It may have to finish a sentence first.
            self.handle.spawn_blocking(move || {
                mouth.close();
                if let Err(error) = mouth.files.delete() {
                    tracing::error!(%error, "couldn't delete the natural voice");
                }
                ctx.request_repaint();
            });
        } else if hear {
            self.voice.say_hello(&ctx);
        }
    }

    /// The speaker under an answer.
    pub(super) fn read_aloud(&mut self, index: usize, ctx: &egui::Context) {
        self.voice.read(index, ctx);
    }
}

fn install(thing: Thing, handle: &Handle, ctx: &egui::Context) -> Installing {
    let progress = Arc::new(Mutex::new("Starting the download".to_string()));
    let (tell, result) = mpsc::channel();
    let cancel = CancellationToken::new();
    let (shown, stop, ctx) = (progress.clone(), cancel.clone(), ctx.clone());
    handle.spawn(async move {
        let done = thing
            .install(&stop, |text| {
                *shown.lock().unwrap_or_else(PoisonError::into_inner) = text;
            })
            .await;
        let _ = tell.send(done.map_err(|error| format!("{error:#}")));
        ctx.request_repaint();
    });
    Installing {
        progress,
        result,
        cancel,
    }
}

#[cfg(test)]
mod tests {
    use super::super::ui_tests::{demo, frames, picture, wait_for};
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use std::path::Path;

    /// What was read aloud, by the tests' own reader.
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// One test at a time has it.
    static ALONE: Mutex<()> = Mutex::new(());

    /// The demo, on a computer that can listen (once the model is there) and
    /// speak, with a chat that has this answer.
    fn window<'a>(project: &Path, answer: &str) -> Harness<'a, App> {
        let mut harness = demo(project);
        let app = harness.state_mut();
        app.voice = Voice::new(Some(project.join("setup")));
        app.voice.speaks = true;
        app.voice.reader = |_| {
            Reader::with(
                |passages, _, said| {
                    while let Ok((text, _)) = passages.recv() {
                        SAID.lock().unwrap().push(text);
                        said();
                    }
                    Ok(())
                },
                || {},
            )
        };
        app.composer.clear();
        if !answer.is_empty() {
            app.tasks.push(answered(project, answer));
            app.current = Some(0);
        }
        frames(&mut harness, 3);
        harness
    }

    fn answered(project: &Path, answer: &str) -> Task {
        let saved = serde_json::json!({
            "title": "Bread",
            "project": project,
            "turns": [],
            "changed": [],
            "applied": false,
            "items": [
                Item::User("How do I bake bread?".into()),
                Item::Reply(answer.into()),
            ],
            "outcome": anvil_agent::Outcome::Finished { summary: answer.into() },
        });
        Task::from_saved(serde_json::from_value(saved).unwrap())
    }

    #[test]
    fn what_you_say_goes_in_the_composer_and_waits_for_the_last_words() {
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "");
        harness.state_mut().composer = "Hi.".into();
        harness.step();
        let (tell, news) = mpsc::channel();
        harness.state_mut().voice.hear_from(news);
        tell.send(News::Words("What's".into())).unwrap();
        frames(&mut harness, 2);
        tell.send(News::Words("What's in this folder?".into()))
            .unwrap();
        frames(&mut harness, 2);
        assert_eq!(harness.state().composer, "Hi. What's in this folder?");
        picture(&mut harness, "voice-listening");

        // Sent while you're still talking: it goes with the last words.
        harness.get_by_label("Send").click();
        frames(&mut harness, 3);
        assert!(harness.state().tasks.is_empty());
        assert_eq!(harness.state().voice.listening, Listening::Finishing);
        tell.send(News::Words("What's in this folder? Tell me.".into()))
            .unwrap();
        tell.send(News::Finished).unwrap();
        frames(&mut harness, 3);
        let app = harness.state();
        assert_eq!(app.tasks.len(), 1);
        let Item::User(sent) = &app.tasks[0].thread.items[0] else {
            panic!("no message");
        };
        assert_eq!(sent, "Hi. What's in this folder? Tell me.");
        assert_eq!(app.voice.listening, Listening::Off);
        assert!(app.voice.expecting.is_some(), "you spoke it");
        assert!(app.composer.is_empty());
    }

    #[test]
    fn typing_leaving_and_escape_end_listening() {
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "Flour, water, salt.");
        let listen = |harness: &mut Harness<'_, App>| {
            let (tell, news) = mpsc::channel();
            harness.state_mut().voice.hear_from(news);
            tell.send(News::Words("Hello".into())).unwrap();
            frames(harness, 2);
            assert_eq!(harness.state().voice.listening, Listening::On);
            tell
        };
        let off = |harness: &Harness<'_, App>, why: &str| {
            assert_eq!(harness.state().voice.listening, Listening::Off, "{why}");
        };
        let _tell = listen(&mut harness);
        harness.state_mut().composer = "Hello!".into();
        frames(&mut harness, 2);
        off(&harness, "you typed");
        assert_eq!(harness.state().composer, "Hello!");

        harness.state_mut().composer.clear();
        let _tell = listen(&mut harness);
        harness.key_press(egui::Key::Escape);
        frames(&mut harness, 2);
        off(&harness, "Esc");
        assert_eq!(harness.state().composer, "Hello");

        harness.state_mut().composer.clear();
        let _tell = listen(&mut harness);
        harness.state_mut().current = None;
        frames(&mut harness, 2);
        off(&harness, "another chat");
        assert_eq!(harness.state().composer, "", "New chat has its own draft");

        // A problem is shown, and what was heard stays.
        let tell = listen(&mut harness);
        tell.send(News::Failed("The microphone was disconnected.".into()))
            .unwrap();
        frames(&mut harness, 2);
        off(&harness, "a problem");
        assert!(harness.query_by_label_contains("disconnected").is_some());
        assert_eq!(harness.state().composer, "Hello");
    }

    #[test]
    fn an_answer_is_read_aloud_when_you_ask() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        SAID.lock().unwrap().clear();
        let project = tempfile::tempdir().unwrap();
        let answer = "Mix **flour** and water.\n\n```\nbake()\n```\nWait an hour.";
        let mut harness = window(project.path(), answer);
        picture(&mut harness, "voice-answer");
        harness.get_by_label("Read aloud").click();
        wait_for(&mut harness, "reading", |_| SAID.lock().unwrap().len() == 3);
        let expected = [
            "Mix flour and water.",
            "The code is in the chat.",
            "Wait an hour.",
        ];
        assert_eq!(*SAID.lock().unwrap(), expected);
        wait_for(&mut harness, "end", |h| h.state().voice.reading.is_none());
        assert!(harness.query_by_label("Read aloud").is_some());
    }

    #[test]
    fn a_spoken_messages_answer_is_read_as_its_written() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        SAID.lock().unwrap().clear();
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "An old answer.");
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        // It's still reading whenever the test looks: on a slow computer, the
        // usual one could be done by then.
        app.voice.reader = |_| {
            Reader::with(
                |passages, _, _| {
                    while passages.recv().is_ok() {}
                    Ok(())
                },
                || {},
            )
        };
        // Typed: nothing is read, unless you want it always.
        app.voice.sent(Aloud::Spoken, 2);
        assert_eq!(app.voice.expecting, None);
        app.voice.dictated = true;
        app.voice.sent(Aloud::Never, 2);
        assert_eq!(app.voice.expecting, None);
        app.voice.dictated = true;
        app.voice.sent(Aloud::Spoken, 2);

        let mut thread = std::mem::take(&mut app.tasks[0].thread);
        thread.outcome = None;
        thread.items.push(Item::User("And then?".into()));
        app.voice.follow(Some(&thread), &ctx);
        assert_eq!(app.voice.reading(), None, "the old answer isn't its answer");
        thread.answering = true;
        thread.items.push(Item::Reply("Knead it. Then le".into()));
        app.voice.follow(Some(&thread), &ctx);
        assert_eq!(app.voice.reading(), Some(3));
        // Words weren't enough after all: the agent takes over.
        thread.answering = false;
        thread.items.pop();
        app.voice.follow(Some(&thread), &ctx);
        assert_eq!((app.voice.reading(), app.voice.expecting), (None, Some(3)));
        thread.items.push(Item::Note("Working".into()));
        thread
            .items
            .push(Item::Reply("Knead it. Let it rest.".into()));
        app.voice.follow(Some(&thread), &ctx);
        assert_eq!(app.voice.reading(), Some(4));
        assert!(app.voice.reading.as_ref().unwrap().whole);
        // A run that fails has nothing to read.
        app.voice.sent(Aloud::Always, 9);
        thread.error = Some("no server".into());
        app.voice.follow(Some(&thread), &ctx);
        assert_eq!(app.voice.expecting, None);
    }

    /// A conversation in the chat that's open, which listens to `News` the
    /// test tells.
    fn converse(harness: &mut Harness<'_, App>) -> mpsc::Sender<News> {
        let (tell, news) = mpsc::channel();
        let voice = &mut harness.state_mut().voice;
        voice.conversation = Some(Conversation::default());
        voice.hear_from(news);
        frames(harness, 2);
        tell
    }

    fn turn(harness: &Harness<'_, App>) -> Option<TurnNow> {
        harness.state().turn_now()
    }

    #[test]
    fn a_conversation_sends_reads_and_listens_again() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        SAID.lock().unwrap().clear();
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "");
        // Whatever you chose for other messages.
        harness.state_mut().prefs.aloud = Aloud::Never;
        let (told, again) = mpsc::channel();
        harness.state_mut().voice.told = Some(told);
        let tell = converse(&mut harness);
        assert_eq!(turn(&harness), Some(TurnNow::Yours));
        assert!(harness.query_by_label("Talk").is_none());
        tell.send(News::Words("Fix the greeting.".into())).unwrap();
        frames(&mut harness, 2);
        picture(&mut harness, "conversation-listening");
        // You stopped talking: it goes by itself.
        tell.send(News::Closed).unwrap();
        tell.send(News::Finished).unwrap();
        frames(&mut harness, 3);
        assert_eq!(harness.state().tasks.len(), 1);
        assert!(harness.state().composer.is_empty());
        assert!(harness.state().voice.expecting.is_some(), "it's read");
        assert_eq!(turn(&harness), Some(TurnNow::Working));

        // The demo asks before it runs something: that takes a click.
        wait_for(&mut harness, "question", |h| h.state().tasks[0].waiting());
        assert_eq!(turn(&harness), Some(TurnNow::NeedsYou));
        wait_for(&mut harness, "notice", |_| !SAID.lock().unwrap().is_empty());
        assert_eq!(*SAID.lock().unwrap(), ["I need you at the screen."]);
        picture(&mut harness, "conversation-needs-you");
        harness.state_mut().tasks[0].decide(true);
        wait_for(&mut harness, "your turn", |h| {
            h.state().voice.listening == Listening::On
        });
        // The answer was read, and it listens again.
        assert!(!harness.state().tasks[0].running());
        assert!(SAID.lock().unwrap().len() > 1);
        assert_eq!(turn(&harness), Some(TurnNow::Yours));
        let tell = again.try_recv().unwrap();
        tell.send(News::Words("Goodbye.".into())).unwrap();
        tell.send(News::Finished).unwrap();
        frames(&mut harness, 3);
        assert_eq!(turn(&harness), None);
    }

    #[test]
    fn a_conversation_ends_when_you_want_it_to() {
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "Flour, water, salt.");
        let ended = |harness: &mut Harness<'_, App>, why: &str| {
            frames(harness, 3);
            assert!(!harness.state().voice.conversing(), "{why}");
            assert_eq!(harness.state().voice.listening, Listening::Off, "{why}");
            assert_eq!(harness.state().tasks.len(), 1, "{why}");
            assert!(!harness.state().tasks[0].running(), "{why}");
        };
        let tell = converse(&mut harness);
        tell.send(News::Closed).unwrap();
        tell.send(News::Finished).unwrap();
        ended(&mut harness, "you said nothing");

        let tell = converse(&mut harness);
        tell.send(News::Words("Goodbye, Anvil!".into())).unwrap();
        tell.send(News::Finished).unwrap();
        ended(&mut harness, "goodbye");
        assert!(harness.state().composer.is_empty());

        let _tell = converse(&mut harness);
        harness.key_press(egui::Key::Escape);
        ended(&mut harness, "Esc");
        let _tell = converse(&mut harness);
        harness.get_by_label("End").click();
        ended(&mut harness, "its button");

        let tell = converse(&mut harness);
        tell.send(News::Failed("The microphone was disconnected.".into()))
            .unwrap();
        ended(&mut harness, "a problem");

        let tell = converse(&mut harness);
        tell.send(News::Words("Hello".into())).unwrap();
        frames(&mut harness, 2);
        harness.state_mut().composer = "Hello!".into();
        ended(&mut harness, "you typed");
        assert_eq!(harness.state().composer, "Hello!");
        // Typed while it answers.
        harness.state_mut().composer.clear();
        let _tell = converse(&mut harness);
        harness.state_mut().voice.stop_listening();
        harness.state_mut().composer = "Wait".into();
        ended(&mut harness, "you typed while it answers");
        harness.state_mut().composer.clear();

        // Another chat: it doesn't go on there.
        let _tell = converse(&mut harness);
        harness.state_mut().current = None;
        ended(&mut harness, "another chat");
    }

    #[test]
    fn enter_cuts_the_answer_short() {
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "Flour. Water. Salt.");
        // A voice that takes forever.
        harness.state_mut().voice.reader = |_| {
            Reader::with(
                |passages, _, _| {
                    while passages.recv().is_ok() {}
                    Ok(())
                },
                || {},
            )
        };
        let (told, again) = mpsc::channel();
        harness.state_mut().voice.told = Some(told);
        let _tell = converse(&mut harness);
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.voice.stop_listening();
        app.voice.begin(1, &ctx);
        app.focus_composer = true;
        frames(&mut harness, 3);
        assert_eq!(turn(&harness), Some(TurnNow::Speaking));
        picture(&mut harness, "conversation-speaking");
        assert!(harness.query_by_label("Interrupt").is_some());
        assert!(harness.query_by_label("Talk hands-free").is_none());
        harness.key_press(egui::Key::Enter);
        frames(&mut harness, 3);
        assert!(harness.state().voice.reading.is_none());
        assert_eq!(turn(&harness), Some(TurnNow::Yours));
        assert!(again.try_recv().is_ok(), "it listens");
    }

    #[test]
    fn only_a_goodbye_is_a_goodbye() {
        for words in ["Stop.", "Goodbye, Anvil.", "Bye-bye!"] {
            assert!(is_goodbye(words), "{words}");
        }
        for words in ["", "Stop the server.", "How do I say goodbye in French?"] {
            assert!(!is_goodbye(words), "{words}");
        }
    }

    #[test]
    fn the_model_is_offered_the_first_time() {
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "");
        harness.get_by_label("Talk").click();
        frames(&mut harness, 3);
        assert!(harness.query_by_label("Talk to Anvil").is_some());
        assert!(harness.query_by_label("Download").is_some());
        picture(&mut harness, "voice-download");
        harness.get_by_label("Cancel").click();
        frames(&mut harness, 3);
        // An empty message can't be sent: there's a conversation instead.
        assert!(harness.query_by_label("Send").is_none());
        harness.get_by_label("Talk hands-free").click();
        frames(&mut harness, 3);
        let offer = harness.state().voice.offer.as_ref().unwrap();
        assert_eq!(offer.then, Then::Converse);
        harness.get_by_label("Cancel").click();
        frames(&mut harness, 3);
        assert!(!harness.state().voice.asking());

        harness.state_mut().settings_open = true;
        frames(&mut harness, 3);
        picture(&mut harness, "voice-settings");
        harness.get_by_label("Always").click();
        frames(&mut harness, 3);
        assert_eq!(harness.state().prefs.aloud, Aloud::Always);
    }

    #[test]
    fn a_natural_voice_is_got_and_chosen_in_settings() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let project = tempfile::tempdir().unwrap();
        let mut harness = window(project.path(), "");
        harness.state_mut().settings_open = true;
        frames(&mut harness, 3);
        harness.get_by_label("Get it…").scroll_to_me();
        frames(&mut harness, 3);
        picture(&mut harness, "voice-natural");
        harness.get_by_label("Get it…").click();
        frames(&mut harness, 3);
        assert!(harness.query_by_label("A natural voice").is_some());
        assert!(harness.query_by_label("Read the terms").is_some());
        picture(&mut harness, "voice-natural-download");
        harness.get_by_label("Cancel").click();
        frames(&mut harness, 3);
        assert!(!harness.state().voice.asking());

        // It's here: that is, files of the right size.
        let mouth = harness.state().voice.natural.clone().unwrap();
        assert!(!mouth.reads());
        std::fs::create_dir_all(mouth.files.dir()).unwrap();
        std::fs::write(mouth.files.library(), "").unwrap();
        for file in anvil_voice::VoiceModel::new().unwrap().files {
            let path = mouth.files.dir().join(file.name);
            let empty = std::fs::File::create(path).unwrap();
            empty.set_len(file.bytes).unwrap();
        }
        assert!(mouth.reads());
        frames(&mut harness, 3);
        picture(&mut harness, "voice-natural-here");
        let role = egui::accesskit::Role::ComboBox;
        harness.get_by_role_and_label(role, "Voice").click();
        frames(&mut harness, 3);
        harness.get_by_label("This computer's own").click();
        frames(&mut harness, 3);
        assert_eq!(harness.state().prefs.voice, "");
        assert!(!mouth.reads(), "you chose the computer's own");
        harness.get_by_label("Delete the natural voice").click();
        wait_for(&mut harness, "deleted", |_| !mouth.files.installed());
        // What another version kept is no reason to go silent.
        harness.state().voice.choose("X9");
        assert_eq!(mouth.chosen(), usual());
    }

    /// Someone talking, as fast as they did, to a real model. The second time
    /// they only stop talking, and that ends it:
    /// `ANVIL_SPEECH_URL` (llama-server with the speech model) and
    /// `ANVIL_SPEECH_SOUND` (a WAV file: 16 bits, one channel).
    #[test]
    #[ignore = "needs llama-server with the speech model"]
    fn real_speech_becomes_words() {
        struct Real(String);
        impl Ear for Real {
            async fn ready(&self) -> Result<(), String> {
                Ok(())
            }
            async fn hear(&self, wav: Vec<u8>) -> Result<String, String> {
                let words = admin::transcribe(&self.0, wav).await;
                words.map_err(|error| error.to_string())
            }
        }
        let ear = Real(std::env::var("ANVIL_SPEECH_URL").unwrap());
        let file = std::fs::read(std::env::var_os("ANVIL_SPEECH_SOUND").unwrap()).unwrap();
        let rate = u32::from_le_bytes(file[24..28].try_into().unwrap());
        let at = file.windows(4).position(|name| name == b"data").unwrap() + 8;
        let sound: Vec<f32> = file[at..]
            .as_chunks()
            .0
            .iter()
            .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32768.0)
            .collect();
        for until in [Until::Silence, Until::YourTurnIsOver] {
            let heard = Shared::default();
            let start = std::time::Instant::now();
            let finish = CancellationToken::new();
            let (tell, news) = mpsc::channel();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let talk = async {
                    for piece in sound.chunks(rate as usize / 50) {
                        {
                            let mut heard = crate::voice::microphone::lock(&heard);
                            (heard.rate, heard.anything) = (rate, true);
                            heard.samples.extend_from_slice(piece);
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    println!("{:5.1} s  done talking", start.elapsed().as_secs_f32());
                    if until == Until::Silence {
                        finish.cancel();
                        return;
                    }
                    for _ in 0..250 {
                        let quiet = vec![0.0005; rate as usize / 50];
                        crate::voice::microphone::lock(&heard).samples.extend(quiet);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                };
                let listen = listening::listen(
                    (),
                    heard.clone(),
                    &ear,
                    finish.clone(),
                    until,
                    move |news| {
                        println!("{:5.1} s  {news:?}", start.elapsed().as_secs_f32());
                        let _ = tell.send(news);
                    },
                );
                tokio::join!(listen, talk);
            });
            let all: Vec<News> = news.try_iter().collect();
            assert_eq!(all.last(), Some(&News::Finished));
            assert!(all.iter().any(|news| matches!(news, News::Words(_))));
        }
    }
}
