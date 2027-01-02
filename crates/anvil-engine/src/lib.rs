//! Runs a model inside Anvil's own process with llama.cpp.
//!
//! On a computer, Anvil starts `llama-server` and talks to it over HTTP. An
//! iPhone or iPad lets no app start another program, so there the model runs
//! in the app itself. [`LocalEngine`] is a second [`Backend`]: the agent, Chat
//! mode and everything else that asks a model work with it unchanged.
//!
//! The model lives on a thread of its own. Requests go to it one at a time,
//! and the reply streams back. What the last reply left in the model's memory
//! (the KV cache) is kept, so the next request in a conversation only reads
//! what's new.
//!
//! Empty on Windows, where llama-server runs the models (see Cargo.toml).
#![cfg(not(windows))]

mod architectures;
mod template;
mod think;
mod tools;
mod trouble;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use anvil_llm::{Backend, CancellationToken, ChatRequest, ChatResponse, LlmError, StreamEvent};
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::model::LlamaModel;
use tokio::sync::mpsc::UnboundedSender;

pub use architectures::ARCHITECTURES;
pub use think::ThinkSplitter;

/// How finely the model remembers the context: Anvil's tuner chooses it
/// (`Kv` in anvil-setup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cache {
    /// 16 bits a number.
    #[default]
    Full,
    /// 8 bits: half the memory.
    Q8,
    /// 4 bits: a quarter.
    Q4,
}

/// How to run the model: what the tuner decided for this device.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Tokens of context.
    pub ctx: u32,
    pub cache: Cache,
    /// Tokens of a prompt read at once.
    pub batch: u32,
    /// Layers on the GPU. `None`: all of them.
    pub gpu_layers: Option<u32>,
    /// Leave a mixture's experts in the file for the processor to read.
    pub experts_in_file: bool,
    /// Threads for the processor's part. `None`: llama.cpp decides.
    pub threads: Option<u32>,
    /// The file that lets the model see pictures (its projector, mmproj).
    /// It's loaded with the first picture, so a chat in words doesn't take
    /// its memory. Without it the model reads text only.
    pub projector: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ctx: 4096,
            cache: Cache::Q8,
            batch: 512,
            gpu_layers: None,
            experts_in_file: false,
            threads: None,
            projector: None,
        }
    }
}

/// What can go wrong before a model answers.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("llama.cpp couldn't start: {0}")]
    Backend(String),
    #[error("couldn't load {path}: {reason}")]
    Load { path: PathBuf, reason: String },
    #[error("the model has no chat template, so it can't be talked to")]
    NoTemplate,
    #[error("the engine's thread stopped")]
    Stopped,
}

/// What the loaded model is.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    /// The context it was trained for.
    pub trained_context: u32,
    /// The context it runs with.
    pub context: u32,
    pub parameters: u64,
    pub bytes: u64,
    /// The name in its file, if it has one.
    pub name: Option<String>,
    /// Its chat template (Jinja): what it says about thinking.
    pub template: Option<String>,
    /// It can see pictures: it has its projector. Loaded with the first one.
    pub sees: bool,
}

/// llama.cpp is set up once per process.
fn backend() -> Result<&'static LlamaBackend, EngineError> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            // With ANVIL_ENGINE_LOG set, llama.cpp writes its own log to stderr:
            // where an app has no log, as in a test on the simulator.
            if std::env::var_os("ANVIL_ENGINE_LOG").is_none() {
                llama_cpp_2::send_logs_to_tracing(llama_cpp_2::LogOptions::default());
            }
            LlamaBackend::init().map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|reason| EngineError::Backend(reason.clone()))
}

/// Ends the thinking of the reply the model is writing now, so it answers
/// with what it has thought so far. Cheap to clone: every copy is the same
/// switch. A reply that isn't thinking, or a model that doesn't think, is
/// left as it is.
#[derive(Debug, Clone, Default)]
pub struct AnswerNow(Arc<AtomicBool>);

impl AnswerNow {
    pub fn now(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Asked for since the reply began.
    pub(crate) fn asked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// A new reply: an earlier "now" was for the one before it.
    pub(crate) fn reset(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// One request for the model's thread.
struct Job {
    request: ChatRequest,
    cancel: CancellationToken,
    updates: UnboundedSender<Update>,
}

/// What comes back while it answers.
enum Update {
    Event(StreamEvent),
    Done(Result<ChatResponse, LlmError>),
}

/// A model, loaded and ready, in this process.
pub struct LocalEngine {
    jobs: mpsc::Sender<Job>,
    answer_now: AnswerNow,
    model: Arc<LlamaModel>,
    info: ModelInfo,
}

impl LocalEngine {
    /// Loads the model at `path` and starts its thread. Takes as long as
    /// reading the file: call it away from the UI.
    pub fn load(path: &Path, settings: &Settings) -> Result<Self, EngineError> {
        let backend = backend()?;
        let model = worker::load_model(backend, path, settings)?;
        let model = Arc::new(model);
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (ready, started) = mpsc::channel();
        let shared = Arc::clone(&model);
        let sees = settings
            .projector
            .as_ref()
            .is_some_and(|file| file.is_file());
        let settings = settings.clone();
        let answer_now = AnswerNow::default();
        let asked = answer_now.clone();
        std::thread::Builder::new()
            .name("anvil-engine".into())
            .spawn(move || {
                let trouble = trouble::Trouble::default();
                trouble.hear(|| {
                    worker::run(
                        backend, &shared, &settings, &inbox, &ready, &asked, &trouble,
                    );
                });
            })
            .map_err(|error| EngineError::Backend(error.to_string()))?;
        let context = started.recv().map_err(|_| EngineError::Stopped)??;
        let info = ModelInfo {
            trained_context: model.n_ctx_train(),
            context,
            parameters: model.n_params(),
            bytes: model.size(),
            name: model.meta_val_str("general.name").ok(),
            template: model
                .chat_template(None)
                .ok()
                .and_then(|template| template.to_string().ok()),
            sees,
        };
        Ok(Self {
            jobs,
            answer_now,
            model,
            info,
        })
    }

    pub fn info(&self) -> &ModelInfo {
        &self.info
    }

    /// The switch that makes the reply being written stop thinking and
    /// answer: for a button while it thinks.
    pub fn answer_now(&self) -> AnswerNow {
        self.answer_now.clone()
    }
}

impl Backend for LocalEngine {
    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> impl Future<Output = Result<ChatResponse, LlmError>> + Send {
        let (updates, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let sent = self.jobs.send(Job {
            request: request.clone(),
            cancel: cancel.clone(),
            updates,
        });
        async move {
            sent.map_err(|_| LlmError::Server("the engine's thread stopped".into()))?;
            while let Some(update) = replies.recv().await {
                match update {
                    Update::Event(event) => on_event(event),
                    Update::Done(result) => return result,
                }
            }
            Err(LlmError::Server("the engine's thread stopped".into()))
        }
    }

    fn count_tokens(
        &self,
        text: &str,
    ) -> impl Future<Output = Result<Option<usize>, LlmError>> + Send {
        let count = self
            .model
            .vocab()
            .tokenize(text.as_bytes(), false, true)
            .len();
        async move { Ok(Some(count)) }
    }
}
