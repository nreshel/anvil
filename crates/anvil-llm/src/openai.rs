//! A client for the OpenAI-compatible chat API (`POST /v1/chat/completions`),
//! which both llama-server and Ollama provide.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::prelude::*;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace};

use crate::sse::SseParser;
use crate::{
    Backend, ChatRequest, ChatResponse, FinishReason, LlmError, Message, Output, Stats,
    StreamEvent, ToolCallReply, ToolSpec,
};
use crate::{ENOUGH_THINKING, thinking_budget};

/// More parallel tool calls than this in one reply means something is wrong.
const MAX_TOOL_CALLS: usize = 16;

/// Small differences between servers that speak "the same" API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// llama.cpp's llama-server: supports `cache_prompt`, takes `reasoning_effort`
    /// through `chat_template_kwargs`, and reports detailed `timings`.
    LlamaServer,
    /// Ollama: takes `reasoning_effort` as a top-level field.
    Ollama,
}

/// Talks to one server about one model.
#[derive(Debug, Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    /// Full URL of the chat endpoint, e.g. `http://127.0.0.1:8080/v1/chat/completions`.
    url: String,
    /// llama-server's token counter, e.g. `http://127.0.0.1:8080/tokenize`. It's
    /// not part of the OpenAI API, so it sits at the root, not under `/v1`.
    tokenize_url: String,
    model: String,
    dialect: Dialect,
    images: Vec<String>,
}

impl OpenAiClient {
    /// `base_url` is the API root, e.g. `http://127.0.0.1:8080/v1`.
    pub fn new(base_url: &str, model: &str, dialect: Dialect) -> Result<Self, LlmError> {
        let http = reqwest::Client::builder()
            // Fail fast if nothing is listening. There is deliberately no overall
            // timeout: a long prompt can take a minute before the first token.
            .connect_timeout(Duration::from_secs(5))
            // Local servers only: never route these requests through a proxy.
            .no_proxy()
            .build()
            .map_err(LlmError::Setup)?;
        let base = base_url.trim_end_matches('/');
        Ok(Self {
            http,
            url: format!("{base}/chat/completions"),
            tokenize_url: format!("{}/tokenize", base.trim_end_matches("/v1")),
            model: model.to_string(),
            dialect,
            images: vec![],
        })
    }

    /// Data URLs for this turn. The original user request remains in history
    /// through the planning and action steps.
    pub fn with_images(mut self, images: Vec<String>) -> Self {
        self.images = images;
        self
    }

    /// Builds the JSON body. It *borrows* the messages from `request` (lifetime
    /// `'a`) instead of copying them: a long conversation is never duplicated.
    fn wire_request<'a>(&'a self, request: &'a ChatRequest) -> WireRequest<'a> {
        let effort = request.sampling.reasoning_effort.as_deref();
        let llama = self.dialect == Dialect::LlamaServer;
        WireRequest {
            model: &self.model,
            messages: WireMessages {
                messages: &request.messages,
                images: &self.images,
            },
            stream: true,
            stream_options: StreamOptions {
                include_usage: true,
            },
            max_tokens: request.max_tokens,
            temperature: request.sampling.temperature,
            top_p: request.sampling.top_p,
            reasoning_effort: if llama {
                None
            } else {
                effort.map(ollama_effort)
            },
            // `bool::then_some`: Some(true) if llama, otherwise None.
            cache_prompt: llama.then_some(true),
            thinking_budget_tokens: request.max_tokens.filter(|_| llama).map(thinking_budget),
            reasoning_budget_message: llama.then_some(ENOUGH_THINKING),
            chat_template_kwargs: effort.filter(|_| llama).map(TemplateKwargs::for_effort),
            response_format: match &request.output {
                Output::Json { name, schema } => Some(WireResponseFormat {
                    kind: "json_schema",
                    json_schema: WireJsonSchema {
                        name,
                        schema,
                        strict: true,
                    },
                }),
                _ => None,
            },
            tools: match &request.output {
                Output::ToolCall(tools) => Some(
                    tools
                        .iter()
                        .map(|function| WireTool {
                            kind: "function",
                            function,
                        })
                        .collect(),
                ),
                _ => None,
            },
            // "required": the model must call a tool; it can't answer in text.
            // One call per reply: the agent does one step at a time (design rule 6).
            tool_choice: matches!(request.output, Output::ToolCall(_)).then_some("required"),
            parallel_tool_calls: matches!(request.output, Output::ToolCall(_)).then_some(false),
        }
    }

    fn send_error(&self, source: reqwest::Error) -> LlmError {
        if source.is_connect() || source.is_timeout() {
            debug!(error = ?source, "connect failed");
            LlmError::Connect {
                url: self.url.clone(),
                reason: innermost_cause(&source),
            }
        } else {
            stream_error(source)
        }
    }
}

fn stream_error(source: reqwest::Error) -> LlmError {
    debug!(error = ?source, "stream failed");
    LlmError::Stream(innermost_cause(&source))
}

/// The last error in the chain of `source()`s: the real reason, without the
/// layers that wrapped it on the way up.
pub(crate) fn innermost_cause(error: &dyn std::error::Error) -> String {
    let mut current = error;
    // `while let`: keep looping as long as the pattern matches.
    while let Some(next) = current.source() {
        current = next;
    }
    current.to_string()
}

// The trait says `fn chat(..) -> impl Future + Send`; an `async fn` satisfies
// that, and the compiler checks the future really is `Send`.
impl Backend for OpenAiClient {
    async fn chat(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<ChatResponse, LlmError> {
        let started = Instant::now();
        let mut reply = ReplyBuilder::default();
        debug!(url = %self.url, messages = request.messages.len(), "sending chat request");
        // `anvil -vv`: the whole request, to see exactly what the model was shown.
        // `enabled!` skips building the JSON text when nobody would see it.
        if tracing::enabled!(tracing::Level::TRACE) {
            let body = serde_json::to_string_pretty(&self.wire_request(request));
            trace!(body = %body.unwrap_or_default(), "request");
        }

        // 1. Send the request. Even this can take a while (headers may only come
        //    once the prompt is processed), so it races against cancellation too.
        //    `tokio::select!` runs both futures and takes whichever finishes first;
        //    the other one is dropped, i.e. abandoned.
        let send = self
            .http
            .post(&self.url)
            .json(&self.wire_request(request))
            .send();
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Ok(reply.finish(FinishReason::Cancelled, started)),
            result = send => result.map_err(|source| self.send_error(source))?,
        };

        let status = response.status();
        if !status.is_success() {
            // `unwrap_or_default`: if even the error body can't be read, use "".
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Http {
                url: self.url.clone(),
                status: status.as_u16(),
                body: shorten(&body, 500),
            });
        }

        // 2. Read the stream chunk by chunk until the server says it's done.
        let mut parser = SseParser::default();
        loop {
            let chunk = tokio::select! {
                // `biased`: check cancellation first, so a stop request always wins
                // over data that happens to be waiting.
                biased;
                () = cancel.cancelled() => {
                    debug!("cancelled: closing the connection");
                    // Returning drops `response`, which closes the connection;
                    // llama-server notices and stops generating.
                    return Ok(reply.finish(FinishReason::Cancelled, started));
                }
                chunk = response.chunk() => chunk.map_err(stream_error)?,
            };

            // `let ... else`: if the pattern doesn't match, run the else block,
            // which must leave the function (or loop).
            let Some(bytes) = chunk else {
                // The server closed the stream. Fine only if it said it had finished.
                return match reply.finish_reason.take() {
                    Some(finish) => Ok(reply.finish(finish, started)),
                    None => Err(LlmError::EndedEarly),
                };
            };

            for data in parser.push(&bytes) {
                if data == "[DONE]" {
                    let finish = reply.finish_reason.take().unwrap_or(FinishReason::Stop);
                    debug!(?finish, "stream finished");
                    let response = reply.finish(finish, started);
                    // `anvil -vv`: the model's whole reply, next to its prompt.
                    trace!(
                        reasoning = %response.reasoning,
                        content = %response.content,
                        tool_calls = ?response.tool_calls,
                        "reply"
                    );
                    return Ok(response);
                }
                let chunk: WireChunk = serde_json::from_str(&data).map_err(|err| {
                    LlmError::BadResponse(format!("{err} in {}", shorten(&data, 200)))
                })?;
                reply.apply(chunk, started, on_event)?;
            }
        }
    }

    /// llama-server's `POST /tokenize` turns text into the model's tokens; we
    /// only need how many. Ollama has no such endpoint: it can't count.
    async fn count_tokens(&self, text: &str) -> Result<Option<usize>, LlmError> {
        if self.dialect != Dialect::LlamaServer {
            return Ok(None);
        }
        let response = self
            .http
            .post(&self.tokenize_url)
            .json(&TokenizeRequest {
                content: text,
                // Just the text: no start-of-text token in front of it.
                add_special: false,
            })
            .send()
            .await
            .map_err(|source| match self.send_error(source) {
                // Name the URL we actually called, not the chat one.
                LlmError::Connect { reason, .. } => LlmError::Connect {
                    url: self.tokenize_url.clone(),
                    reason,
                },
                other => other,
            })?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(LlmError::Http {
                url: self.tokenize_url.clone(),
                status: status.as_u16(),
                body: shorten(&body, 500),
            });
        }
        let reply: TokenizeReply = response
            .json()
            .await
            .map_err(|error| LlmError::BadResponse(format!("tokenize: {error}")))?;
        Ok(Some(reply.tokens.len()))
    }
}

#[derive(Serialize)]
struct TokenizeRequest<'a> {
    content: &'a str,
    add_special: bool,
}

/// `{"tokens": [123, 456]}`. Each token is a number, or an object when asked
/// for pieces; we only count them, so any JSON value will do.
#[derive(Deserialize)]
struct TokenizeReply {
    tokens: Vec<serde_json::Value>,
}

/// Collects the reply while it streams in.
#[derive(Default)]
struct ReplyBuilder {
    content: String,
    reasoning: String,
    tool_calls: Vec<ToolCallReply>,
    finish_reason: Option<FinishReason>,
    stats: Stats,
}

impl ReplyBuilder {
    fn apply(
        &mut self,
        chunk: WireChunk,
        started: Instant,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<(), LlmError> {
        if let Some(error) = chunk.error {
            return Err(LlmError::Server(error_message(&error)));
        }
        for choice in chunk.choices {
            if let Some(delta) = choice.delta {
                // llama-server calls it `reasoning_content`, Ollama `reasoning`.
                let reasoning = delta.reasoning_content.or(delta.reasoning);
                if let Some(text) = reasoning.filter(|text| !text.is_empty()) {
                    self.mark_first_token(started);
                    self.reasoning.push_str(&text);
                    on_event(StreamEvent::Reasoning(text)); // `text` moves into the event
                }
                if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                    self.mark_first_token(started);
                    self.content.push_str(&text);
                    on_event(StreamEvent::Content(text));
                }
                // A tool call arrives in pieces: the first piece has the name,
                // later pieces add a few characters of the arguments each. `index`
                // says which call a piece belongs to (there could be several).
                for piece in delta.tool_calls.unwrap_or_default() {
                    self.mark_first_token(started);
                    self.add_tool_call_piece(piece)?;
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.finish_reason = Some(match reason.as_str() {
                    "stop" => FinishReason::Stop,
                    "length" => FinishReason::Length,
                    "tool_calls" => FinishReason::ToolCalls,
                    other => FinishReason::Other(other.to_string()),
                });
            }
        }
        if let Some(usage) = chunk.usage {
            self.stats.prompt_tokens = usage.prompt_tokens.or(self.stats.prompt_tokens);
            self.stats.generated_tokens = usage.completion_tokens.or(self.stats.generated_tokens);
        }
        if let Some(timings) = chunk.timings {
            self.stats.cached_tokens = timings.cache_n.or(self.stats.cached_tokens);
            self.stats.tokens_per_second = timings
                .predicted_per_second
                .or(self.stats.tokens_per_second);
            if self.stats.generated_tokens.is_none() {
                self.stats.generated_tokens = timings.predicted_n;
            }
            if self.stats.prompt_tokens.is_none()
                && let (Some(new), Some(cached)) = (timings.prompt_n, timings.cache_n)
            {
                self.stats.prompt_tokens = Some(new + cached);
            }
        }
        Ok(())
    }

    fn add_tool_call_piece(&mut self, piece: WireToolCallPiece) -> Result<(), LlmError> {
        let index = piece.index.unwrap_or(0);
        if index >= MAX_TOOL_CALLS {
            return Err(LlmError::BadResponse(format!(
                "tool call number {index} in one reply"
            )));
        }
        // Grow the list if this is a new call. `resize_with` fills the gap with
        // `ToolCallReply::default()` values.
        if self.tool_calls.len() <= index {
            self.tool_calls
                .resize_with(index + 1, ToolCallReply::default);
        }
        let call = &mut self.tool_calls[index];
        if let Some(function) = piece.function {
            if let Some(name) = function.name {
                call.name.push_str(&name);
            }
            if let Some(arguments) = function.arguments {
                call.arguments.push_str(&arguments);
            }
        }
        Ok(())
    }

    fn mark_first_token(&mut self, started: Instant) {
        if self.stats.time_to_first_token.is_none() {
            self.stats.time_to_first_token = Some(started.elapsed());
        }
    }

    /// Consumes the builder (`self`, not `&self`) and hands its parts to the response.
    fn finish(self, finish: FinishReason, started: Instant) -> ChatResponse {
        let mut stats = self.stats;
        stats.elapsed = started.elapsed();
        ChatResponse {
            content: self.content,
            reasoning: self.reasoning,
            tool_calls: self.tool_calls,
            finish,
            stats,
        }
    }
}

/// Servers send errors as `{"message": "..."}` objects or as plain strings.
fn error_message(error: &serde_json::Value) -> String {
    match error.get("message").and_then(serde_json::Value::as_str) {
        Some(message) => message.to_string(),
        None => error.to_string(),
    }
}

/// The first `max_chars` characters (not bytes, so we never cut a character in half).
pub(crate) fn shorten(text: &str, max_chars: usize) -> String {
    let mut short: String = text.chars().take(max_chars).collect();
    if short.len() < text.len() {
        short.push_str("...");
    }
    short
}

// ----- What goes over the wire -----------------------------------------------

/// The JSON body we send.
struct WireMessages<'a> {
    messages: &'a [Message],
    images: &'a [String],
}

impl Serialize for WireMessages<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        use serde_json::json;
        let mut seq = serializer.serialize_seq(Some(self.messages.len()))?;
        let mut attach = !self.images.is_empty();
        for message in self.messages {
            let first = attach && message.role == crate::Role::User;
            if first || !message.pictures.is_empty() {
                attach &= !first;
                let mut parts = vec![json!({"type": "text", "text": message.content})];
                let urls = message.pictures.iter().filter_map(|picture| {
                    let mime = picture.mime()?;
                    Some(format!(
                        "data:{mime};base64,{}",
                        BASE64_STANDARD.encode(picture.bytes())
                    ))
                });
                let urls: Vec<_> = urls.collect();
                let urls = if first { self.images } else { &[][..] }
                    .iter()
                    .chain(&urls);
                for url in urls {
                    parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
                }
                seq.serialize_element(&json!({"role": message.role, "content": parts}))?;
            } else {
                seq.serialize_element(message)?;
            }
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    messages: WireMessages<'a>,
    stream: bool,
    stream_options: StreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    /// Ollama (and OpenAI) style.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    /// llama-server: reuse the KV cache for a matching prompt start (design rule 8).
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_prompt: Option<bool>,
    /// llama-server: extra variables for the model's chat template.
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_template_kwargs: Option<TemplateKwargs<'a>>,
    /// llama-server: where it ends the thinking, so a model that thinks in
    /// circles still answers. Older servers ignore it.
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_budget_tokens: Option<u32>,
    /// llama-server: what the thinking says when the budget ends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_budget_message: Option<&'static str>,
    /// [`Output::Json`]: force a reply that matches a JSON schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<WireResponseFormat<'a>>,
    /// [`Output::ToolCall`]: the tools the model may call.
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
}

/// `{"type": "json_schema", "json_schema": {...}}`
#[derive(Serialize)]
struct WireResponseFormat<'a> {
    // `type` is a Rust keyword, so the field has another name and serde renames it.
    #[serde(rename = "type")]
    kind: &'static str,
    json_schema: WireJsonSchema<'a>,
}

#[derive(Serialize)]
struct WireJsonSchema<'a> {
    name: &'a str,
    schema: &'a serde_json::Value,
    strict: bool,
}

/// `{"type": "function", "function": {"name", "description", "parameters"}}`
#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: &'a ToolSpec,
}

#[derive(Serialize)]
struct StreamOptions {
    /// Ask for token counts in the last chunk.
    include_usage: bool,
}

/// A template's two usual variables for thinking: a switch, and a level.
#[derive(Serialize)]
struct TemplateKwargs<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    enable_thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
}

impl<'a> TemplateKwargs<'a> {
    /// Never both: some templates refuse a level next to "off".
    fn for_effort(effort: &'a str) -> Self {
        let switch = match effort {
            "off" => Some(false),
            "on" => Some(true),
            _ => None,
        };
        Self {
            enable_thinking: switch,
            reasoning_effort: switch.is_none().then_some(effort),
        }
    }
}

/// Ollama's endpoint has no word for a switch. It takes "none" as off, and any
/// level as on for a model without levels.
/// (docs.ollama.com/api/openai-compatibility, read 2026-12-11)
fn ollama_effort(effort: &str) -> &str {
    match effort {
        "off" => "none",
        "on" => "medium",
        level => level,
    }
}

/// One streamed chunk. Only the fields we use: serde skips the rest.
#[derive(Debug, Deserialize)]
struct WireChunk {
    #[serde(default)]
    choices: Vec<WireChoice>,
    usage: Option<WireUsage>,
    timings: Option<WireTimings>,
    error: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    delta: Option<WireDelta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    tool_calls: Option<Vec<WireToolCallPiece>>,
}

/// One piece of a streamed tool call. Only the first piece has the name.
#[derive(Debug, Deserialize)]
struct WireToolCallPiece {
    index: Option<usize>,
    function: Option<WireFunctionPiece>,
}

#[derive(Debug, Deserialize)]
struct WireFunctionPiece {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
}

/// llama-server's own numbers (not part of the OpenAI API).
#[derive(Debug, Deserialize)]
struct WireTimings {
    prompt_n: Option<u32>,
    cache_n: Option<u32>,
    predicted_n: Option<u32>,
    predicted_per_second: Option<f64>,
}

/// Whether a server is ready for requests (the window's status bar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// It answers.
    Ready,
    /// llama-server is up but still loading the model (it answers 503).
    Loading,
    /// Nothing answers at that address.
    Down,
}

/// Asks the server at `base_url` (the API root, e.g. `http://127.0.0.1:8080/v1`)
/// whether it's ready, with llama-server's `GET /health`. Never waits more
/// than 2 seconds.
pub async fn health(base_url: &str) -> Health {
    // One client for every check, made the first time: it keeps the
    // connection open between checks. `OnceLock` makes that safe across threads.
    static HTTP: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .build()
            .ok()
    });
    let Some(http) = client else {
        return Health::Down;
    };
    let root = base_url.trim_end_matches('/').trim_end_matches("/v1");
    match http.get(format!("{root}/health")).send().await {
        Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
            Health::Loading
        }
        // Any other answer: something serves there (Ollama has no /health: 404).
        Ok(_) => Health::Ready,
        Err(_) => Health::Down,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, Sampling};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;

    /// What the fake server does after reading the request.
    enum Step {
        Send(&'static str),
        Pause(Duration),
    }

    /// Starts a fake server on a free local port that answers one request with
    /// `status` and then `steps`. Returns its base URL and a handle that yields
    /// the request body it received.
    async fn fake_server(status: &'static str, steps: Vec<Step>) -> (String, JoinHandle<String>) {
        // Port 0 means "any free port"; we then ask which one we got.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = read_request(&mut socket).await;
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            for step in steps {
                match step {
                    // Stop quietly if the client has hung up (that's the cancel test).
                    Step::Send(text) => {
                        if socket.write_all(text.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Step::Pause(duration) => tokio::time::sleep(duration).await,
                }
            }
            body
        });
        (url, handle)
    }

    /// Reads one HTTP request and returns its body.
    async fn read_request(socket: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = socket.read(&mut buf).await.unwrap();
            if n == 0 {
                return String::new();
            }
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some(head_end) = text.find("\r\n\r\n") {
                let length = text[..head_end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|value| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let body_start = head_end + 4;
                if data.len() >= body_start + length {
                    return String::from_utf8_lossy(&data[body_start..body_start + length])
                        .into_owned();
                }
            }
        }
    }

    fn request() -> ChatRequest {
        ChatRequest {
            messages: vec![Message::user("hi")],
            max_tokens: Some(100),
            sampling: Sampling {
                reasoning_effort: Some("low".into()),
                ..Sampling::default()
            },
            ..ChatRequest::default()
        }
    }

    /// Runs one chat request and collects the streamed events.
    async fn run(
        client: &OpenAiClient,
        cancel: &CancellationToken,
    ) -> (Result<ChatResponse, LlmError>, Vec<StreamEvent>) {
        let mut events = Vec::new();
        let result = client
            .chat(&request(), cancel, &mut |event| events.push(event))
            .await;
        (result, events)
    }

    #[tokio::test]
    async fn llama_server_counts_tokens_at_tokenize() {
        let (url, server) = fake_server("200 OK", vec![Step::Send(r#"{"tokens":[9,8,7]}"#)]).await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();
        assert!(
            client.tokenize_url.ends_with("/tokenize"),
            "{}",
            client.tokenize_url
        );
        assert!(
            !client.tokenize_url.contains("/v1"),
            "{}",
            client.tokenize_url
        );

        assert_eq!(client.count_tokens("hello there").await.unwrap(), Some(3));
        let body = server.await.unwrap();
        assert!(body.contains(r#""content":"hello there""#), "{body}");
        assert!(body.contains(r#""add_special":false"#), "{body}");
    }

    #[tokio::test]
    async fn ollama_cannot_count_tokens() {
        // Port 9 has no server: a request would fail, so this proves none is sent.
        let client = OpenAiClient::new("http://127.0.0.1:9/v1", "m", Dialect::Ollama).unwrap();
        assert_eq!(client.count_tokens("hello").await.unwrap(), None);
    }

    #[tokio::test]
    async fn streams_text_and_reports_stats() {
        let (url, server) = fake_server("200 OK", vec![
            Step::Send("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Think.\"}}]}\n\n"),
            Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n"),
            Step::Send(concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}],",
                "\"timings\":{\"prompt_n\":5,\"cache_n\":99,\"predicted_n\":2,\"predicted_per_second\":90.5}}\n\n"
            )),
            Step::Send("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":104,\"completion_tokens\":2}}\n\n"),
            Step::Send("data: [DONE]\n\n"),
        ])
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, events) = run(&client, &CancellationToken::new()).await;
        let reply = result.unwrap();

        assert_eq!(
            events,
            vec![
                StreamEvent::Reasoning("Think.".into()),
                StreamEvent::Content("Hel".into()),
                StreamEvent::Content("lo".into()),
            ]
        );
        assert_eq!(reply.content, "Hello");
        assert_eq!(reply.reasoning, "Think.");
        assert_eq!(reply.finish, FinishReason::Stop);
        assert_eq!(reply.stats.prompt_tokens, Some(104));
        assert_eq!(reply.stats.cached_tokens, Some(99));
        assert_eq!(reply.stats.generated_tokens, Some(2));
        assert_eq!(reply.stats.tokens_per_second, Some(90.5));
        assert!(reply.stats.time_to_first_token.is_some());

        // The llama-server dialect: cache_prompt on, reasoning effort via the template.
        let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["cache_prompt"], true);
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "low");
        assert!(body.get("reasoning_effort").is_none());
        // Thinking in circles still ends: a quarter of the reply's tokens.
        let budget = body["max_tokens"].as_u64().map(|max| (max / 4).max(512));
        assert_eq!(body["thinking_budget_tokens"].as_u64(), budget);
        assert!(body["reasoning_budget_message"].is_string());
        assert_eq!(body["messages"][0]["role"], "user");
        // Plain text: no output constraints in the body at all.
        assert!(body.get("response_format").is_none());
        assert!(body.get("tools").is_none());
    }

    /// The pieces of one tool call, exactly as llama-server streamed them for
    /// gpt-oss (captured 2026-12-08, other fields left out).
    fn tool_call_stream() -> Vec<Step> {
        let piece = |json: &'static str| Step::Send(json);
        vec![
            piece(
                "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\n\n",
            ),
            piece("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Need run.\"}}]}\n\n"),
            piece(concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"x1\",",
                "\"type\":\"function\",\"function\":{\"name\":\"run\",\"arguments\":\"{\"}}]}}]}\n\n"
            )),
            piece(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"command\\\":\"}}]}}]}\n\n",
            ),
            piece(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"cargo test\\\"\"}}]}}]}\n\n",
            ),
            piece(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"}\"}}]}}]}\n\n",
            ),
            piece("data: {\"choices\":[{\"finish_reason\":\"tool_calls\",\"delta\":{}}]}\n\n"),
            piece("data: [DONE]\n\n"),
        ]
    }

    #[tokio::test]
    async fn tool_call_pieces_are_joined() {
        let (url, server) = fake_server("200 OK", tool_call_stream()).await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();
        let tool = ToolSpec {
            name: "run".into(),
            description: "Run a command.".into(),
            parameters: serde_json::json!({"type": "object"}),
        };
        let request = ChatRequest {
            output: Output::ToolCall(vec![tool]),
            ..request()
        };

        let reply = client
            .chat(&request, &CancellationToken::new(), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(reply.finish, FinishReason::ToolCalls);
        assert_eq!(
            reply.tool_calls,
            vec![ToolCallReply {
                name: "run".into(),
                arguments: r#"{"command":"cargo test"}"#.into(),
            }]
        );

        let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "run");
        assert_eq!(body["tool_choice"], "required");
        assert_eq!(body["parallel_tool_calls"], false);
    }

    /// For the `chat_json` tests: a two-tool enum, like anvil-tools' `ToolCall`.
    #[derive(Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
    #[serde(tag = "tool", rename_all = "snake_case")]
    enum Action {
        /// Read a file.
        Read { path: String },
        /// Run a command.
        Run { command: String },
    }

    #[tokio::test]
    async fn chat_json_with_tools_gives_back_the_enum() {
        let (url, server) = fake_server("200 OK", tool_call_stream()).await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let reply = crate::chat_json::<Action, _>(
            &client,
            &request(),
            crate::Strategy::Tools,
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            reply.value,
            Action::Run {
                command: "cargo test".into()
            }
        );

        // One tool per variant went out, named after the variants.
        let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(body["tools"][0]["function"]["name"], "read");
        assert_eq!(body["tools"][1]["function"]["name"], "run");
    }

    #[tokio::test]
    async fn chat_json_with_a_schema_parses_the_content() {
        let (url, server) = fake_server("200 OK", vec![
            Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"tool\\\":\\\"read\\\",\"}}]}\n\n"),
            Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"\\\"path\\\":\\\"a.rs\\\"}\"},\"finish_reason\":\"stop\"}]}\n\n"),
            Step::Send("data: [DONE]\n\n"),
        ])
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let reply = crate::chat_json::<Action, _>(
            &client,
            &request(),
            crate::Strategy::Schema,
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            reply.value,
            Action::Read {
                path: "a.rs".into()
            }
        );

        let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert!(body["response_format"]["json_schema"]["schema"]["oneOf"].is_array());
        // The schema was also put into a system prompt for the model to read.
        assert_eq!(body["messages"][0]["role"], "system");
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("\"oneOf\"")
        );
    }

    #[tokio::test]
    async fn chat_json_reports_an_unfinished_reply() {
        let (url, _server) = fake_server("200 OK", vec![
            Step::Send("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Hmm\"},\"finish_reason\":\"length\"}]}\n\n"),
            Step::Send("data: [DONE]\n\n"),
        ])
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let result = crate::chat_json::<Action, _>(
            &client,
            &request(),
            crate::Strategy::Schema,
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            matches!(error, crate::StructuredError::Unfinished(_)),
            "{error:?}"
        );
        // The failed reply is still there, e.g. to show the reasoning.
        assert_eq!(error.response().unwrap().reasoning, "Hmm");
    }

    #[tokio::test]
    async fn a_tool_call_instead_of_json_is_no_answer() {
        // What gpt-oss on Ollama sometimes does: asked for JSON, it calls a tool.
        let (url, _server) = fake_server("200 OK", tool_call_stream()).await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let result = crate::chat_json::<Action, _>(
            &client,
            &request(),
            crate::Strategy::Schema,
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await;
        let error = result.unwrap_err();
        assert!(
            matches!(
                error,
                crate::StructuredError::NoAnswer {
                    expected: "a JSON object",
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.response().unwrap().tool_calls[0].name, "run");
    }

    #[tokio::test]
    async fn ollama_dialect_and_reasoning_field() {
        let (url, server) = fake_server("200 OK", vec![
            Step::Send("data: {\"choices\":[{\"delta\":{\"reasoning\":\"Hmm.\"}}]}\n\n"),
            Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"},\"finish_reason\":\"stop\"}]}\n\n"),
            Step::Send("data: [DONE]\n\n"),
        ])
        .await;
        let client = OpenAiClient::new(&url, "gpt-oss:20b", Dialect::Ollama).unwrap();

        let (result, events) = run(&client, &CancellationToken::new()).await;
        assert_eq!(result.unwrap().content, "Hi");
        assert_eq!(events[0], StreamEvent::Reasoning("Hmm.".into()));

        let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(body["model"], "gpt-oss:20b");
        assert_eq!(body["reasoning_effort"], "low");
        assert!(body.get("cache_prompt").is_none());
        assert!(body.get("chat_template_kwargs").is_none());
        assert!(body.get("thinking_budget_tokens").is_none());
    }

    #[test]
    fn a_thinking_level_is_said_in_each_servers_words() {
        let body = |dialect, effort: &str| {
            let client = OpenAiClient::new("http://127.0.0.1:9/v1", "m", dialect).unwrap();
            let mut request = request();
            request.sampling.reasoning_effort = Some(effort.into());
            serde_json::to_value(client.wire_request(&request)).unwrap()
        };
        for (effort, kwargs) in [
            ("off", serde_json::json!({ "enable_thinking": false })),
            ("on", serde_json::json!({ "enable_thinking": true })),
            ("xhigh", serde_json::json!({ "reasoning_effort": "xhigh" })),
            ("none", serde_json::json!({ "reasoning_effort": "none" })),
        ] {
            assert_eq!(
                body(Dialect::LlamaServer, effort)["chat_template_kwargs"],
                kwargs
            );
        }
        for (effort, word) in [("off", "none"), ("on", "medium"), ("max", "max")] {
            assert_eq!(body(Dialect::Ollama, effort)["reasoning_effort"], word);
        }
    }

    #[tokio::test]
    async fn cancelling_returns_the_partial_reply_quickly() {
        let (url, _server) = fake_server(
            "200 OK",
            vec![
                Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n"),
                Step::Pause(Duration::from_secs(30)),
                Step::Send("data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n"),
            ],
        )
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        // Cancel from inside the callback, as soon as the first text arrives.
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let mut on_event = |_event: StreamEvent| trigger.cancel();
        // The request needs a name: `chat` is a future that borrows it until it is
        // awaited, so a temporary (dropped at the end of this line) would not live
        // long enough. That was compile error E0716.
        let request = request();
        let chat = client.chat(&request, &cancel, &mut on_event);

        // Must finish long before the server's 30 s pause ends.
        let reply = tokio::time::timeout(Duration::from_secs(5), chat)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.finish, FinishReason::Cancelled);
        assert_eq!(reply.content, "Hel");
    }

    #[tokio::test]
    async fn http_error_keeps_status_and_body() {
        let (url, _server) = fake_server(
            "500 Internal Server Error",
            vec![Step::Send("{\"error\":\"model not loaded\"}")],
        )
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, _) = run(&client, &CancellationToken::new()).await;
        match result {
            Err(LlmError::Http { status, body, .. }) => {
                assert_eq!(status, 500);
                assert!(body.contains("model not loaded"), "{body}");
            }
            other => panic!("expected an HTTP error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn no_server_is_a_connect_error() {
        // Grab a free port, then close it again, so nothing is listening there.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, _) = run(&client, &CancellationToken::new()).await;
        let err = result.unwrap_err();
        assert!(matches!(err, LlmError::Connect { .. }), "{err:?}");
        // One readable line: the URL once, then the real reason, no reqwest layers.
        let message = err.to_string();
        assert_eq!(message.matches("/chat/completions").count(), 1, "{message}");
        assert!(!message.contains("error sending request"), "{message}");
    }

    #[tokio::test]
    async fn a_stream_that_stops_early_is_an_error() {
        let (url, _server) = fake_server(
            "200 OK",
            vec![Step::Send(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            )],
        )
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, _) = run(&client, &CancellationToken::new()).await;
        assert!(matches!(result, Err(LlmError::EndedEarly)), "{result:?}");
    }

    #[tokio::test]
    async fn garbage_is_a_bad_response() {
        let (url, _server) = fake_server("200 OK", vec![Step::Send("data: not json\n\n")]).await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, _) = run(&client, &CancellationToken::new()).await;
        assert!(
            matches!(result, Err(LlmError::BadResponse(_))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_server_error_mid_stream_is_reported() {
        let (url, _server) = fake_server(
            "200 OK",
            vec![Step::Send(
                "data: {\"error\":{\"message\":\"out of memory\"}}\n\n",
            )],
        )
        .await;
        let client = OpenAiClient::new(&url, "m", Dialect::LlamaServer).unwrap();

        let (result, _) = run(&client, &CancellationToken::new()).await;
        match result {
            Err(LlmError::Server(message)) => assert_eq!(message, "out of memory"),
            other => panic!("expected a server error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn health_tells_ready_loading_and_down() {
        let (url, _) = fake_server("200 OK", vec![]).await;
        assert_eq!(health(&url).await, Health::Ready);
        let (url, _) = fake_server("503 Service Unavailable", vec![]).await;
        assert_eq!(health(&url).await, Health::Loading);
        // A port nobody listens on any more.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        assert_eq!(health(&url).await, Health::Down);
    }
}

#[test]
fn images_travel_with_the_initial_user_prompt_only() {
    let messages = [
        Message::system("rules"),
        Message::user("question"),
        Message::user("result"),
    ];
    let images = ["data:image/png;base64,AAAA".to_string()];
    let wire = serde_json::to_value(WireMessages {
        messages: &messages,
        images: &images,
    })
    .unwrap();
    assert_eq!(wire[0]["content"], "rules");
    assert_eq!(wire[1]["content"][0]["text"], "question");
    assert_eq!(wire[1]["content"][1]["image_url"]["url"], images[0]);
    assert_eq!(wire[2]["content"], "result");
}

#[test]
fn a_message_s_own_pictures_travel_with_it() {
    let png = crate::Picture::new(&b"\x89PNG\r\n\x1a\n"[..]);
    let unknown = crate::Picture::new(&b"not a picture"[..]);
    let messages = [
        Message::user("look").with_pictures(vec![png.clone(), unknown]),
        Message::assistant("a cat"),
        Message::user("and this?").with_pictures(vec![png]),
    ];
    let attached = ["data:image/jpeg;base64,AAAA".to_string()];
    let wire = serde_json::to_value(WireMessages {
        messages: &messages,
        images: &attached,
    })
    .unwrap();
    let first = &wire[0]["content"];
    assert_eq!(first[0]["text"], "look");
    // What the client was given first, then the message's own; one that
    // isn't a picture stays behind.
    assert_eq!(first[1]["image_url"]["url"], attached[0]);
    assert_eq!(
        first[2]["image_url"]["url"],
        "data:image/png;base64,iVBORw0KGgo="
    );
    assert!(first.get(3).is_none());
    assert_eq!(wire[1]["content"], "a cat");
    assert_eq!(wire[2]["role"], "user");
    assert_eq!(
        wire[2]["content"][1]["image_url"]["url"],
        "data:image/png;base64,iVBORw0KGgo="
    );
}
