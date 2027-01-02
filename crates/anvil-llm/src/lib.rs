//! Talks to LLM inference servers.
//!
//! Everything Anvil asks a model goes through the [`Backend`] trait. Today there is
//! one implementation, [`OpenAiClient`], which speaks the OpenAI-compatible HTTP API
//! that both llama-server and Ollama offer. An in-process engine could be added later
//! as a second implementation without changing any caller.

pub mod admin;
pub mod openai;
pub mod sse;
pub mod structured;

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

pub use openai::{Dialect, Health, OpenAiClient, health};
pub use structured::{Form, Strategy, Structured, StructuredError, chat_form, chat_json};
// Re-exported so callers can use cancellation without depending on tokio-util themselves.
pub use tokio_util::sync::CancellationToken;

/// Who wrote a message. Serialized as "system", "user", "assistant".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

/// One message in a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// Pictures that come with it, for a model that sees. The wire has them
    /// as parts of the content (`openai::WireMessages`).
    #[serde(skip)]
    pub pictures: Vec<Picture>,
}

/// A picture, as its file is: JPEG, PNG or WebP. Cheap to clone.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Picture(Arc<[u8]>);

impl Picture {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self(bytes.into())
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Its kind, from its first bytes. None: not one of those.
    pub fn mime(&self) -> Option<&'static str> {
        let bytes = self.bytes();
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some("image/png")
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some("image/jpeg")
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some("image/webp")
        } else {
            None
        }
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.0.len())
    }
}

impl Message {
    /// The same message, with these pictures.
    pub fn with_pictures(mut self, pictures: Vec<Picture>) -> Self {
        self.pictures = pictures;
        self
    }

    /// `impl Into<String>` accepts both `&str` and `String`, so callers can write
    /// `Message::user("hi")` without `.to_string()`.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            pictures: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            pictures: Vec::new(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            pictures: Vec::new(),
        }
    }
}

/// Sampling settings. `None` means "use the server's default".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sampling {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    /// How hard to think: one of the model's [`Thinking::levels`].
    pub reasoning_effort: Option<String>,
}

/// What a model offers for [`Sampling::reasoning_effort`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Thinking {
    /// From least to most: "off", "on", or words such as "low" and "high".
    /// With fewer than two there's nothing to choose.
    pub levels: Vec<String>,
    /// What it does if you don't say. `None`: not known.
    pub default: Option<String>,
}

/// The thinking may take a quarter of the reply's tokens. Small models now
/// and then think in circles until the limit, and never answer: this way
/// they still have room to. llama-server ends the thinking there, and so does
/// the engine in the phone.
pub fn thinking_budget(max_tokens: u32) -> u32 {
    (max_tokens / 4).max(512)
}

/// What the thinking says when its budget ends it.
pub const ENOUGH_THINKING: &str = "\n\nI've thought enough. Time to answer.\n";

/// A request: the conversation so far, plus settings.
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub messages: Vec<Message>,
    pub max_tokens: Option<u32>,
    pub sampling: Sampling,
    /// The shape the reply must have. Usually set by [`chat_json`], not by hand.
    pub output: Output,
}

/// The shape a reply must have (design rule 1: never parse "probably JSON").
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Output {
    /// Free text.
    #[default]
    Text,
    /// One JSON object matching `schema`. The server turns the schema into a
    /// grammar and only lets the model pick tokens that fit it
    /// (`response_format: json_schema` in the API).
    Json {
        name: String,
        schema: serde_json::Value,
    },
    /// A call to exactly one of these tools, through the server's native tool
    /// calling: the chat template shows the tools to the model in the format it
    /// was trained on, and the grammar applies to the arguments.
    ToolCall(Vec<ToolSpec>),
}

/// A tool the model can call, as the API describes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments object.
    pub parameters: serde_json::Value,
}

/// A tool call in the reply. `arguments` is JSON text, exactly as the model wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCallReply {
    pub name: String,
    pub arguments: String,
}

/// A piece of the reply, delivered while it streams in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// Part of the answer.
    Content(String),
    /// Part of the model's private reasoning (reasoning models such as gpt-oss).
    Reasoning(String),
}

/// Why a reply ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// The model finished its answer.
    Stop,
    /// It hit `max_tokens`.
    Length,
    /// It called a tool (see [`ChatResponse::tool_calls`]).
    ToolCalls,
    /// We stopped it (Ctrl+C). Not an error: the partial reply is kept.
    Cancelled,
    /// Anything else the server reported, e.g. "content_filter".
    Other(String),
}

/// Numbers about one reply. Servers report different subsets, hence the `Option`s.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    /// Prompt tokens in total.
    pub prompt_tokens: Option<u32>,
    /// Prompt tokens reused from the KV cache (llama-server only).
    pub cached_tokens: Option<u32>,
    /// Tokens the model generated.
    pub generated_tokens: Option<u32>,
    /// Generation speed reported by the server (llama-server only).
    pub tokens_per_second: Option<f64>,
    /// From sending the request to the first streamed text (measured by us).
    pub time_to_first_token: Option<Duration>,
    /// The whole request (measured by us).
    pub elapsed: Duration,
}

/// The finished reply.
#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub content: String,
    pub reasoning: String,
    /// Empty unless the request offered tools ([`Output::ToolCall`]).
    pub tool_calls: Vec<ToolCallReply>,
    pub finish: FinishReason,
    pub stats: Stats,
}

/// What can go wrong when talking to a server. Each variant is a case a caller
/// may handle differently; for example the CLI adds "is the server running?"
/// to [`LlmError::Connect`].
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// `reason` is the innermost cause only, e.g. "No connection could be made
    /// because the target machine actively refused it. (os error 10061)".
    /// reqwest wraps it in layers that just repeat the URL; `--verbose` logs them.
    #[error("cannot connect to {url}: {reason}")]
    Connect { url: String, reason: String },

    #[error("{url} answered with HTTP {status}: {body}")]
    Http {
        url: String,
        status: u16,
        body: String,
    },

    /// Holds the innermost cause, like `Connect`.
    #[error("the connection to the server broke: {0}")]
    Stream(String),

    #[error("the server's reply could not be understood: {0}")]
    BadResponse(String),

    #[error("the server reported an error mid-reply: {0}")]
    Server(String),

    /// A model in the app itself: what stopped it, in words for you.
    #[error("{0}")]
    Device(String),

    #[error("the reply stopped before the server said it was finished")]
    EndedEarly,

    #[error("could not set up the HTTP client")]
    Setup(#[source] reqwest::Error),
}

/// Anything that can answer a chat request with a streamed reply.
pub trait Backend {
    /// Sends `request` and calls `on_event` for every piece of text as it streams
    /// in, then returns the whole reply.
    ///
    /// Cancelling `cancel` ends the reply early. That is not an error: the result
    /// is `Ok` with [`FinishReason::Cancelled`] and the text received so far.
    ///
    /// Written as `-> impl Future + Send` rather than `async fn` so the trait can
    /// promise the future is `Send`, i.e. safe to run on another thread. The GUI
    /// and the agent will need that.
    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> impl Future<Output = Result<ChatResponse, LlmError>> + Send;

    /// How many tokens `text` is for this model, counted by the server
    /// (Milestone 5). `Ok(None)` means this backend can't count; callers then
    /// use [`estimate_tokens`].
    ///
    /// A trait method with a body is a *default*: implementations get it for
    /// free and may replace it. Only llama-server replaces it; Ollama and the
    /// test fakes keep "can't count".
    fn count_tokens(
        &self,
        _text: &str,
    ) -> impl Future<Output = Result<Option<usize>, LlmError>> + Send {
        async { Ok(None) }
    }
}

/// A backend lent out: the agent takes its backend by value, and a phone's
/// app keeps its model for the next reply.
impl<T: Backend + Sync> Backend for &T {
    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> impl Future<Output = Result<ChatResponse, LlmError>> + Send {
        (**self).chat(request, cancel, on_event)
    }

    fn count_tokens(
        &self,
        text: &str,
    ) -> impl Future<Output = Result<Option<usize>, LlmError>> + Send {
        (**self).count_tokens(text)
    }
}

/// A rough token count, for when the server can't count: about 4 characters
/// per token for English and code. Code full of symbols can be 30% more.
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}
