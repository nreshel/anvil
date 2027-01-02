//! The model's own thread: loads the context, then answers one request at a
//! time.

use std::num::NonZeroU32;
use std::os::raw::c_int;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anvil_llm::{
    ChatRequest, ChatResponse, ENOUGH_THINKING, FinishReason, LlmError, Output, Role, Sampling,
    Stats, StreamEvent, thinking_budget,
};
use llama_cpp_2::DecodeError;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::{KvCacheType, LlamaContextParams};
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use llama_cpp_2::mtmd::{
    MtmdBitmap, MtmdContext, MtmdContextParams, MtmdEvalError, MtmdInputChunks, MtmdInputText,
    mtmd_default_marker,
};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;

use crate::template::{Said, Template};
use crate::think::{self, ThinkSplitter};
use crate::trouble::{self, Trouble};
use crate::{AnswerNow, Cache, EngineError, Job, Settings, Update, tools};

/// llama.cpp's `llama_flash_attn_type`. A cache in fewer than 16 bits needs
/// flash attention for its values; otherwise llama.cpp decides.
const FLASH_ATTENTION_AUTO: c_int = -1;
const FLASH_ATTENTION_ON: c_int = 1;

/// `llama_decode`'s answer when the graph didn't run to its end.
const CHIP_FAILED: c_int = -3;

/// What llama-server samples with when it isn't told: the same here, so a model
/// answers alike on a computer and on a phone.
const TEMPERATURE: f32 = 0.8;
const TOP_P: f32 = 0.95;
const TOP_K: i32 = 40;
const MIN_P: f32 = 0.05;

/// The most tokens read at once after the graphics chip failed: less memory,
/// and shorter turns at the chip.
const CAREFUL_BATCH: u32 = 128;

pub(crate) fn load_model(
    backend: &LlamaBackend,
    path: &Path,
    settings: &Settings,
) -> Result<LlamaModel, EngineError> {
    let params = LlamaModelParams::default()
        .with_n_gpu_layers(settings.gpu_layers.unwrap_or(u32::MAX))
        .with_use_mmap(true);
    let mut params = std::pin::pin!(params);
    if settings.experts_in_file {
        params.as_mut().add_cpu_moe_override();
    }
    LlamaModel::load_from_file(backend, path, &params).map_err(|error| EngineError::Load {
        path: path.to_owned(),
        reason: error.to_string(),
    })
}

fn context_params(settings: &Settings, batch: u32) -> LlamaContextParams {
    let kind = match settings.cache {
        Cache::Full => KvCacheType::F16,
        Cache::Q8 => KvCacheType::Q8_0,
        Cache::Q4 => KvCacheType::Q4_0,
    };
    let flash = if settings.cache == Cache::Full {
        FLASH_ATTENTION_AUTO
    } else {
        FLASH_ATTENTION_ON
    };
    let mut params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(settings.ctx))
        .with_n_batch(batch)
        .with_n_ubatch(batch)
        .with_type_k(kind)
        .with_type_v(kind)
        .with_flash_attention_policy(flash);
    if let Some(threads) = settings.threads {
        let threads = c_int::try_from(threads).unwrap_or(c_int::MAX);
        params = params.with_n_threads(threads).with_n_threads_batch(threads);
    }
    params
}

/// The projector that lets the model see, loaded.
fn sight(model: &LlamaModel, settings: &Settings) -> Result<MtmdContext, LlmError> {
    let path = settings.projector.as_ref().ok_or_else(|| {
        LlmError::Server("this model can't see pictures: it has no projector here".into())
    })?;
    let params = MtmdContextParams {
        use_gpu: settings.gpu_layers != Some(0),
        print_timings: false,
        n_threads: settings
            .threads
            .and_then(|threads| i32::try_from(threads).ok())
            .unwrap_or(MtmdContextParams::default().n_threads),
        ..MtmdContextParams::default()
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match MtmdContext::init_from_file(&path.to_string_lossy(), model, &params) {
        Ok(sight) if sight.support_vision() => Ok(sight),
        Ok(_) => Err(failed(&name, "it isn't for pictures")),
        Err(error) => Err(failed(&format!("{name} didn't load"), error)),
    }
}

/// The thread's whole life: the context, then requests until the engine is
/// dropped. `ready` gets the context's size, or why there is none.
pub(crate) fn run(
    backend: &LlamaBackend,
    model: &LlamaModel,
    settings: &Settings,
    inbox: &Receiver<Job>,
    ready: &Sender<Result<u32, EngineError>>,
    answer_now: &AnswerNow,
    trouble: &Trouble,
) {
    let template = match model.chat_template(None) {
        Ok(template) => template,
        Err(_) => {
            let _ = ready.send(Err(EngineError::NoTemplate));
            return;
        }
    };
    let jinja = jinja(model, &template);
    let new_context = |batch| model.new_context(backend, context_params(settings, batch));
    let mut batch = settings.batch;
    let mut ctx = match new_context(batch) {
        Ok(ctx) => Some(ctx),
        Err(error) => {
            let _ = ready.send(Err(EngineError::Backend(error.to_string())));
            return;
        }
    };
    let _ = ready.send(Ok(ctx.as_ref().map_or(0, LlamaContext::n_ctx)));
    let mut turn = Turn {
        model,
        settings,
        template: &template,
        jinja: &jinja,
        cached: Vec::new(),
        answer_now,
        sight: None,
        trouble: trouble.clone(),
        broke: false,
        sent: false,
    };
    while let Ok(job) = inbox.recv() {
        answer_now.reset();
        turn.sent = false;
        let mut again = true;
        let result = loop {
            let ready = match ctx.take() {
                Some(ready) => Ok(ready),
                None => new_context(batch),
            };
            let mut now = match ready {
                Ok(now) => now,
                Err(error) => {
                    tracing::warn!(%error, "no new context after the graphics chip failed");
                    break Err(LlmError::Device(trouble::explained(None)));
                }
            };
            let result = turn.answer(&mut now, &job);
            if !turn.broke {
                if result.is_err() {
                    // Whatever the model remembers may be half of something now.
                    now.clear_kv_cache();
                    turn.cached.clear();
                }
                ctx = Some(now);
                break result;
            }
            // llama.cpp refuses everything in a context whose chip failed
            // once, so that one goes, before there's another: both may not
            // fit. The projector has one of its own.
            drop(now);
            turn.broke = false;
            turn.cached.clear();
            turn.sight = None;
            let why = trouble.take();
            tracing::warn!(?why, batch, "the graphics chip failed");
            batch = batch.min(CAREFUL_BATCH);
            // Once more, if you saw nothing of it yet.
            if result.is_ok() || !again || turn.sent || job.cancel.is_cancelled() {
                break result.map_err(|_| LlmError::Device(trouble::explained(why.as_deref())));
            }
            again = false;
        };
        let _ = job.updates.send(Update::Done(result));
    }
}

/// The model's template as llama-server runs it, with its BOS and EOS.
fn jinja(model: &LlamaModel, template: &LlamaChatTemplate) -> Template {
    let vocab = model.vocab();
    let text = |token: LlamaToken| {
        (0..vocab.n_tokens())
            .contains(&token.0)
            .then(|| vocab.text(token))
            .flatten()
            .map(|text| text.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Template::new(
        template.to_str().unwrap_or_default(),
        text(vocab.bos()),
        text(vocab.eos()),
        vocab.should_add_bos(),
    )
}

fn failed(what: &str, error: impl std::fmt::Display) -> LlmError {
    LlmError::Server(format!("{what}: {error}"))
}

/// What carries over from one request to the next.
struct Turn<'a> {
    model: &'a LlamaModel,
    settings: &'a Settings,
    /// llama.cpp's own, for a template MiniJinja can't run.
    template: &'a LlamaChatTemplate,
    jinja: &'a Template,
    /// The tokens in the model's memory, from the start. A picture is a run
    /// of `seen` tokens, one for each place it takes.
    cached: Vec<LlamaToken>,
    /// Set by a button while it thinks.
    answer_now: &'a AnswerNow,
    /// The projector, once a picture came.
    sight: Option<MtmdContext>,
    /// What the graphics chip said, if it failed.
    trouble: Trouble,
    /// It failed: this context does nothing any more.
    broke: bool,
    /// Something of the reply was sent.
    sent: bool,
}

/// A picture in the prompt: the places it takes there, and what llama.cpp
/// reads for it (the picture, and any tokens its model puts around one).
struct Seen {
    start: usize,
    end: usize,
    chunks: MtmdInputChunks,
    /// Cells of the model's memory it takes: more than its places in a model
    /// that numbers a picture's tokens by row and column (M-RoPE).
    cells: usize,
}

/// What stands for a picture in `Turn::cached`: never a real token, and the
/// same for the same picture, so a conversation about it isn't read again.
fn seen(picture: &anvil_llm::Picture) -> LlamaToken {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    picture.hash(&mut hasher);
    let low = i32::try_from(hasher.finish() & 0x3fff_ffff).unwrap_or_default();
    LlamaToken(-1 - low)
}

/// The reply as it's written.
#[derive(Default)]
struct Reply {
    content: String,
    reasoning: String,
}

impl Reply {
    fn take(&mut self, events: Vec<StreamEvent>, job: &Job) {
        for event in events {
            match &event {
                StreamEvent::Content(text) => self.content.push_str(text),
                StreamEvent::Reasoning(text) => self.reasoning.push_str(text),
            }
            let _ = job.updates.send(Update::Event(event));
        }
    }
}

impl Turn<'_> {
    /// The prompt from llama.cpp's own templates: no switches for thinking.
    fn builtin(&self, messages: Vec<Said>) -> Result<String, LlmError> {
        let messages = messages
            .into_iter()
            .map(|(role, content)| LlamaChatMessage::new(role.into(), content))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| failed("a message can't be read", error))?;
        self.model
            .apply_chat_template(self.template, &messages, true)
            .map_err(|error| failed("the chat template failed", error))
    }

    fn answer(&mut self, ctx: &mut LlamaContext<'_>, job: &Job) -> Result<ChatResponse, LlmError> {
        let started = Instant::now();
        let request = &job.request;
        let (messages, schema, pictures) = prepare(request)?;
        let effort = request.sampling.reasoning_effort.as_deref();
        let mut prompt = match self.jinja.render(&messages, effort) {
            Some(prompt) => prompt,
            None => self.builtin(messages)?,
        };
        // A reply that must fit a schema can't think first: the grammar
        // holds from its first token, and what it wrote would count as
        // thinking. A template that opens the thinking gets it closed, empty,
        // as its own "off" does; the answer itself may still think.
        if schema.is_some() && ThinkSplitter::opened_by(&prompt) {
            prompt.push_str(think::CLOSE);
        }
        let vocab = self.model.vocab();
        let (tokens, seen) = self.tokens(&prompt, &pictures)?;
        // What pictures take in the model's memory beyond their places.
        let extra: usize = seen
            .iter()
            .map(|seen| seen.cells.saturating_sub(seen.end - seen.start))
            .sum();
        let room = ctx.n_ctx() as usize;
        if tokens.is_empty() || tokens.len() + extra >= room {
            return Err(LlmError::Server(format!(
                "the conversation is {} tokens, and the model was set up for {room}",
                tokens.len() + extra
            )));
        }

        // What the model still remembers from the last request needn't be read
        // again. At least the last token is, for what comes after it, and a
        // picture is read whole or not at all.
        let mut kept = common_prefix(&self.cached, &tokens).min(tokens.len() - 1);
        if let Some(cut) = seen
            .iter()
            .find(|seen| seen.start < kept && kept < seen.end)
        {
            kept = cut.start;
        }
        let removed = u32::try_from(kept)
            .ok()
            .and_then(|from| ctx.clear_kv_cache_seq(Some(0), Some(from), None).ok());
        if removed != Some(true) {
            // Some models (recurrent ones) can't forget only the end.
            ctx.clear_kv_cache();
            kept = 0;
        }
        self.cached.truncate(kept);

        let size = (ctx.n_batch() as usize).max(1);
        let mut batch = LlamaBatch::new(size, 1);
        let mut at = kept;
        let mut read = true;
        for picture in seen.iter().filter(|seen| seen.start >= kept) {
            read = read && self.read(ctx, &mut batch, &tokens, at..picture.start, job)?;
            if !read {
                break;
            }
            at = picture.start;
            let sight = self
                .sight
                .as_mut()
                .ok_or_else(|| failed("a picture", "no projector"))?;
            let after = picture.chunks.eval_chunks(
                sight,
                ctx,
                position_of(at)?,
                0,
                position_of(size)?,
                false,
            );
            let after = match after {
                Ok(after) => after,
                Err(error) => {
                    self.broke = self.trouble.any()
                        || matches!(error, MtmdEvalError::EvalFailure(CHIP_FAILED));
                    if job.cancel.is_cancelled() {
                        read = false;
                        break;
                    }
                    return Err(failed("looking at a picture failed", error));
                }
            };
            if usize::try_from(after).ok() != Some(picture.end) {
                return Err(failed(
                    "looking at a picture",
                    format!(
                        "it took {after} places, not {}",
                        picture.end - picture.start
                    ),
                ));
            }
            self.cached
                .extend_from_slice(&tokens[picture.start..picture.end]);
            at = picture.end;
        }
        if !read || !self.read(ctx, &mut batch, &tokens, at..tokens.len(), job)? {
            return Ok(stopped(
                FinishReason::Cancelled,
                Reply::default(),
                tokens.len(),
                kept,
                0,
                None,
                started,
            ));
        }

        let grammar = match &schema {
            Some(schema) => Some(
                llama_cpp_2::json_schema_to_grammar(&schema.to_string())
                    .map_err(|error| failed("the reply's schema can't be a grammar", error))?,
            ),
            None => None,
        };
        let mut sampler = sampler(self.model, &request.sampling, grammar.as_deref())?;
        let most = request.max_tokens.map_or(usize::MAX, |most| most as usize);
        let mut splitter = ThinkSplitter::new(ThinkSplitter::opened_by(&prompt));
        // Small models sometimes think in circles until the reply's limit
        // and never answer. After this many tokens of thinking, or when you
        // ask, the thinking is ended for them, as llama-server does: what
        // they thought stays, and the rest of the room is for the answer.
        let left = room - tokens.len() - extra;
        let budget = request
            .max_tokens
            .map_or(left / 2, |most| thinking_budget(most) as usize)
            .min(left / 2);
        let mut thought = 0;
        let mut reply = Reply::default();
        let mut pending = Vec::new();
        let mut written = 0;
        let mut first = None;
        let writing = Instant::now();
        let mut position = tokens.len();
        let finish = loop {
            if job.cancel.is_cancelled() {
                break FinishReason::Cancelled;
            }
            if written >= most || position + extra >= room {
                break FinishReason::Length;
            }
            let token = sampler.sample(ctx, batch.n_tokens() - 1);
            // Sampling waits for the chip: if it failed, the token is made up.
            if self.trouble.any() {
                self.broke = true;
                if job.cancel.is_cancelled() {
                    break FinishReason::Cancelled;
                }
                return Err(failed("writing the reply failed", "the graphics chip"));
            }
            if vocab.is_eog(token) {
                break FinishReason::Stop;
            }
            written += 1;
            pending.extend(vocab.token_to_piece(token, false, None));
            let text = whole_characters(&mut pending);
            if !text.is_empty() {
                first.get_or_insert_with(|| started.elapsed());
                self.sent = true;
                reply.take(splitter.push(&text), job);
            }
            batch.clear();
            batch
                .add(token, position_of(position)?, &[0], true)
                .map_err(|error| failed("a token doesn't fit a batch", error))?;
            if let Err(error) = self.decode(ctx, &mut batch, "writing the reply failed") {
                if job.cancel.is_cancelled() {
                    break FinishReason::Cancelled;
                }
                return Err(error);
            }
            self.cached.push(token);
            position += 1;
            // A reply held to a grammar never thinks (see above).
            if grammar.is_none() && splitter.thinking() {
                thought += 1;
                if thought >= budget || self.answer_now.asked() {
                    self.answer_now.reset();
                    let rest = String::from_utf8_lossy(&std::mem::take(&mut pending)).into_owned();
                    reply.take(splitter.push(&rest), job);
                    position =
                        self.end_thinking(ctx, &mut batch, &mut sampler, position, room - extra)?;
                    reply.take(
                        splitter.push(&format!("{ENOUGH_THINKING}{}", think::CLOSE)),
                        job,
                    );
                }
            }
        };
        let rest = String::from_utf8_lossy(&pending).into_owned();
        reply.take(splitter.push(&rest), job);
        reply.take(splitter.finish(), job);
        let seconds = writing.elapsed().as_secs_f64();
        let speed = (written > 0 && seconds > 0.0).then_some(written as f64 / seconds);
        let mut response = stopped(finish, reply, tokens.len(), kept, written, first, started);
        response.stats.tokens_per_second = speed;
        if let Output::ToolCall(_) = request.output
            && response.finish == FinishReason::Stop
        {
            let call = tools::parse(&response.content).map_err(LlmError::BadResponse)?;
            response.tool_calls = vec![call];
            response.content.clear();
            response.finish = FinishReason::ToolCalls;
        }
        Ok(response)
    }
}

impl Turn<'_> {
    /// The prompt's tokens, with a run of `seen` tokens for each picture, and
    /// what llama.cpp reads for those. The chat template left a marker where
    /// each picture goes.
    fn tokens(
        &mut self,
        prompt: &str,
        pictures: &[&anvil_llm::Picture],
    ) -> Result<(Vec<LlamaToken>, Vec<Seen>), LlmError> {
        let vocab = self.model.vocab();
        if pictures.is_empty() {
            return Ok((vocab.tokenize(prompt.as_bytes(), true, true), Vec::new()));
        }
        if self.sight.is_none() {
            self.sight = Some(sight(self.model, self.settings)?);
        }
        let sight = self
            .sight
            .as_ref()
            .ok_or_else(|| failed("a picture", "no projector"))?;
        let marker = mtmd_default_marker();
        let texts: Vec<&str> = prompt.split(marker).collect();
        if texts.len() != pictures.len() + 1 {
            return Err(failed("the chat template", "it lost a picture"));
        }
        // The last token's logits are where the reply starts: it must be text.
        if texts.last().is_some_and(|text| text.is_empty()) {
            return Err(failed("the chat template", "it ends with a picture"));
        }
        // As llama.cpp does: the text between pictures one piece at a time.
        let mut tokens = vocab.tokenize(texts[0].as_bytes(), true, true);
        let mut seen = Vec::new();
        for (picture, text) in pictures.iter().zip(&texts[1..]) {
            let bitmap = MtmdBitmap::from_buffer(sight, picture.bytes(), false)
                .map_err(|error| failed("a picture can't be read", error))?;
            let only = MtmdInputText {
                text: marker.to_owned(),
                add_special: false,
                parse_special: true,
            };
            let chunks = sight
                .tokenize(only, &[&bitmap])
                .map_err(|error| failed("a picture can't be read", error))?;
            let places = usize::try_from(chunks.total_positions())
                .map_err(|error| failed("a picture", error))?;
            let start = tokens.len();
            tokens.extend(std::iter::repeat_n(self::seen(picture), places));
            seen.push(Seen {
                start,
                end: tokens.len(),
                cells: chunks.total_tokens(),
                chunks,
            });
            tokens.extend(vocab.tokenize(text.as_bytes(), false, true));
        }
        Ok((tokens, seen))
    }

    /// Hands a batch to the model, and remembers if the chip failed at it.
    fn decode(
        &mut self,
        ctx: &mut LlamaContext<'_>,
        batch: &mut LlamaBatch,
        what: &str,
    ) -> Result<(), LlmError> {
        #[cfg(test)]
        tests::break_if_asked(&self.trouble);
        let result = ctx.decode(batch);
        if self.trouble.any() || result == Err(DecodeError::Unknown(CHIP_FAILED)) {
            self.broke = true;
            return Err(failed(what, "the graphics chip"));
        }
        result.map_err(|error| failed(what, error))
    }

    /// Reads `tokens[range]` into the model's memory, a batch at a time. The
    /// last token of all gets its logits. False if it was stopped first.
    fn read(
        &mut self,
        ctx: &mut LlamaContext<'_>,
        batch: &mut LlamaBatch,
        tokens: &[LlamaToken],
        range: std::ops::Range<usize>,
        job: &Job,
    ) -> Result<bool, LlmError> {
        let size = (ctx.n_batch() as usize).max(1);
        let from = range.start;
        for (number, chunk) in tokens[range].chunks(size).enumerate() {
            if job.cancel.is_cancelled() {
                return Ok(false);
            }
            batch.clear();
            for (index, token) in chunk.iter().enumerate() {
                let position = from + number * size + index;
                let last = position == tokens.len() - 1;
                batch
                    .add(*token, position_of(position)?, &[0], last)
                    .map_err(|error| failed("the prompt doesn't fit a batch", error))?;
            }
            if let Err(error) = self.decode(ctx, batch, "reading the prompt failed") {
                // You left Anvil, where iOS lets no app use the chip: that's
                // a stop, to go on from later.
                if job.cancel.is_cancelled() {
                    return Ok(false);
                }
                return Err(error);
            }
            self.cached.extend_from_slice(chunk);
        }
        Ok(!job.cancel.is_cancelled())
    }

    /// Writes the end of the thinking for the model, as if it had: the
    /// next token it picks is the first of its answer. Returns the position
    /// after it.
    fn end_thinking(
        &mut self,
        ctx: &mut LlamaContext<'_>,
        batch: &mut LlamaBatch,
        sampler: &mut LlamaSampler,
        position: usize,
        room: usize,
    ) -> Result<usize, LlmError> {
        let text = format!("{ENOUGH_THINKING}{}\n\n", think::CLOSE);
        // `true`: `</think>` is one special token in models that have it.
        let forced = self.model.vocab().tokenize(text.as_bytes(), false, true);
        if forced.is_empty() || position + forced.len() >= room {
            return Ok(position);
        }
        batch.clear();
        for (index, &token) in forced.iter().enumerate() {
            // Only the last one's next token is wanted.
            let last = index + 1 == forced.len();
            batch
                .add(token, position_of(position + index)?, &[0], last)
                .map_err(|error| failed("a token doesn't fit a batch", error))?;
        }
        self.decode(ctx, batch, "ending the thinking failed")?;
        sampler.accept_many(&forced);
        self.cached.extend_from_slice(&forced);
        Ok(position + forced.len())
    }
}

fn position_of(position: usize) -> Result<i32, LlmError> {
    i32::try_from(position).map_err(|error| failed("the context is too long", error))
}

fn stopped(
    finish: FinishReason,
    reply: Reply,
    prompt: usize,
    kept: usize,
    written: usize,
    first: Option<Duration>,
    started: Instant,
) -> ChatResponse {
    let count = |n: usize| u32::try_from(n).ok();
    ChatResponse {
        content: reply.content,
        reasoning: reply.reasoning,
        tool_calls: Vec::new(),
        finish,
        stats: Stats {
            prompt_tokens: count(prompt),
            cached_tokens: count(kept),
            generated_tokens: count(written),
            tokens_per_second: None,
            time_to_first_token: first,
            elapsed: started.elapsed(),
        },
    }
}

type Prepared<'a> = (
    Vec<Said>,
    Option<serde_json::Value>,
    Vec<&'a anvil_llm::Picture>,
);

/// The conversation as the chat template takes it, the schema the reply must
/// fit, if any, and the pictures in it, in order. A message's pictures come
/// before its words, each as llama.cpp's marker.
fn prepare(request: &ChatRequest) -> Result<Prepared<'_>, LlmError> {
    let marker = mtmd_default_marker();
    let mut pictures = Vec::new();
    let mut messages: Vec<Said> = request
        .messages
        .iter()
        .map(|message| {
            let role = match message.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            // Typed by hand, it would take a picture's place.
            let mut content = message.content.replace(marker, "");
            if !message.pictures.is_empty() {
                pictures.extend(&message.pictures);
                content = format!("{}\n{content}", marker.repeat(message.pictures.len()));
            }
            (role, content)
        })
        .collect();
    let schema = match &request.output {
        Output::Text => None,
        Output::Json { schema, .. } => Some(schema.clone()),
        Output::ToolCall(specs) => {
            if specs.is_empty() {
                return Err(LlmError::Server(
                    "a tool call needs at least one tool".into(),
                ));
            }
            let told = tools::instructions(specs);
            match messages.first_mut() {
                Some(("system", text)) => {
                    text.push_str("\n\n");
                    text.push_str(&told);
                }
                _ => messages.insert(0, ("system", told)),
            }
            Some(tools::schema(specs))
        }
    };
    Ok((messages, schema, pictures))
}

fn sampler(
    model: &LlamaModel,
    sampling: &Sampling,
    grammar: Option<&str>,
) -> Result<LlamaSampler, LlmError> {
    let mut chain = Vec::new();
    if let Some(grammar) = grammar {
        chain.push(
            LlamaSampler::grammar(model, grammar, "root")
                .map_err(|error| failed("the grammar can't be used", error))?,
        );
    }
    let temperature = sampling.temperature.unwrap_or(TEMPERATURE);
    if temperature <= 0.0 {
        chain.push(LlamaSampler::greedy());
    } else {
        chain.extend([
            LlamaSampler::top_k(TOP_K),
            LlamaSampler::top_p(sampling.top_p.unwrap_or(TOP_P), 1),
            LlamaSampler::min_p(MIN_P, 1),
            LlamaSampler::temp(temperature),
            LlamaSampler::dist(seed()),
        ]);
    }
    Ok(LlamaSampler::chain_simple(chain))
}

fn seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos())
}

/// How many tokens two lists start with in common.
pub(crate) fn common_prefix(a: &[LlamaToken], b: &[LlamaToken]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// The complete characters at the start of `bytes`, taken out of it. A token
/// can end in the middle of a character (an emoji, say); the rest comes with
/// the next one.
pub(crate) fn whole_characters(bytes: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(bytes) {
        Ok(text) => text.len(),
        // Not the start of a character that's coming: bytes that aren't text.
        Err(error) if error.error_len().is_some() => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            bytes.clear();
            return text;
        }
        Err(error) => error.valid_up_to(),
    };
    let rest = bytes.split_off(valid);
    String::from_utf8(std::mem::replace(bytes, rest)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use anvil_llm::{Backend, CancellationToken, Message, ToolSpec};

    use super::*;
    use crate::LocalEngine;

    type Step = Box<dyn FnOnce() -> Option<&'static str> + Send>;

    /// What the chip does at the next batches: there's none here to fail.
    static PLAN: Mutex<VecDeque<Step>> = Mutex::new(VecDeque::new());

    pub(super) fn break_if_asked(trouble: &Trouble) {
        let step = PLAN.lock().unwrap().pop_front();
        if let Some(why) = step.and_then(|step| step()) {
            trouble.note(why.into());
        }
    }

    const MEMORY: &str =
        "Insufficient Memory (00000008:kIOGPUCommandBufferCallbackErrorOutOfMemory)";

    fn plan(steps: Vec<Step>) {
        *PLAN.lock().unwrap() = steps.into();
    }

    fn fine() -> Step {
        Box::new(|| None)
    }

    fn breaks() -> Step {
        Box::new(|| Some(MEMORY))
    }

    /// What it streamed, and how it ended.
    async fn ask(
        engine: &LocalEngine,
        cancel: &CancellationToken,
    ) -> (String, Result<ChatResponse, LlmError>) {
        let request = ChatRequest {
            messages: vec![Message::user("Count from one to ten, in words.")],
            max_tokens: Some(24),
            sampling: Sampling {
                temperature: Some(0.0),
                ..Default::default()
            },
            output: Output::Text,
        };
        let mut streamed = String::new();
        let result = engine
            .chat(&request, cancel, &mut |event| {
                if let StreamEvent::Content(text) = event {
                    streamed.push_str(&text);
                }
            })
            .await;
        (streamed, result)
    }

    #[tokio::test]
    #[ignore = "needs ANVIL_TEST_MODEL"]
    async fn a_graphics_chip_that_failed_isnt_the_end() {
        let path = std::env::var("ANVIL_TEST_MODEL").expect("set ANVIL_TEST_MODEL");
        let settings = Settings {
            ctx: 1024,
            ..Settings::default()
        };
        let engine = LocalEngine::load(Path::new(&path), &settings).unwrap();
        let go = CancellationToken::new();
        let (right, _) = ask(&engine, &go).await;
        assert!(!right.is_empty());

        // Once: you don't notice.
        plan(vec![breaks()]);
        let (text, result) = ask(&engine, &go).await;
        assert_eq!((text.as_str(), result.is_ok()), (right.as_str(), true));

        // Twice: it says why, and the next message works.
        plan(vec![breaks(), breaks()]);
        let (text, result) = ask(&engine, &go).await;
        let why = result.unwrap_err().to_string();
        assert!(
            text.is_empty() && why.contains("ran out of memory"),
            "{why}"
        );
        assert_eq!(ask(&engine, &go).await.0, right);

        // Halfway: what you've read isn't written again.
        plan(vec![fine(), fine(), fine(), fine(), fine(), breaks()]);
        let (text, result) = ask(&engine, &go).await;
        assert!(result.is_err() && !text.is_empty() && right.starts_with(&text));
        assert_eq!(ask(&engine, &go).await.0, right);

        // As you leave Anvil: it stopped, to go on from later.
        let leave = CancellationToken::new();
        let left = leave.clone();
        // From the start, so that there's something to read.
        plan(vec![breaks(), breaks()]);
        let _ = ask(&engine, &go).await;
        plan(vec![Box::new(move || {
            left.cancel();
            Some("(00000006:kIOGPUCommandBufferCallbackErrorBackgroundExecutionNotPermitted)")
        })]);
        let (_, result) = ask(&engine, &leave).await;
        assert_eq!(result.unwrap().finish, FinishReason::Cancelled);
        assert_eq!(ask(&engine, &go).await.0, right);
        assert!(PLAN.lock().unwrap().is_empty());
    }

    #[test]
    fn a_character_split_between_tokens_waits_for_its_end() {
        let smile = "🙂".as_bytes();
        let mut bytes = b"ok ".to_vec();
        bytes.extend_from_slice(&smile[..2]);
        assert_eq!(whole_characters(&mut bytes), "ok ");
        assert_eq!(bytes, &smile[..2]);
        bytes.extend_from_slice(&smile[2..]);
        assert_eq!(whole_characters(&mut bytes), "🙂");
        assert!(bytes.is_empty());
        let mut broken = vec![b'a', 0xff, b'b'];
        assert_eq!(whole_characters(&mut broken), "a\u{fffd}b");
    }

    #[test]
    fn the_same_start_is_remembered() {
        let tokens = |ids: &[i32]| ids.iter().copied().map(LlamaToken).collect::<Vec<_>>();
        assert_eq!(
            common_prefix(&tokens(&[1, 2, 3]), &tokens(&[1, 2, 4, 5])),
            2
        );
        assert_eq!(common_prefix(&[], &tokens(&[1])), 0);
    }

    /// The model's own template runs in MiniJinja, as llama-server would run
    /// it, not llama.cpp's built-in stand-in.
    #[test]
    #[ignore = "needs ANVIL_TEST_MODEL"]
    fn the_model_s_own_template_runs() {
        for variable in ["ANVIL_TEST_MODEL", "ANVIL_THINKING_MODEL"] {
            let Ok(path) = std::env::var(variable) else {
                continue;
            };
            let backend = crate::backend().unwrap();
            let model = load_model(backend, Path::new(&path), &Settings::default()).unwrap();
            let template = model.chat_template(None).unwrap();
            let messages = vec![
                ("system", "Be brief.".to_owned()),
                ("user", "What is 2+2?".to_owned()),
                ("assistant", "4".to_owned()),
                ("user", "And 3+3?".to_owned()),
            ];
            let prompt = jinja(&model, &template).render(&messages, None);
            let prompt = prompt.unwrap_or_else(|| panic!("MiniJinja can't run {path}'s template"));
            assert!(
                prompt.contains("What is 2+2?") && prompt.trim_end().len() > 40,
                "{prompt}"
            );
        }
    }

    #[test]
    fn tools_are_described_in_the_system_message() {
        let tool = ToolSpec {
            name: "read".into(),
            description: "Reads a file".into(),
            parameters: serde_json::json!({"type": "object"}),
        };
        let request = ChatRequest {
            messages: vec![Message::system("Be brief."), Message::user("Open a.rs")],
            output: Output::ToolCall(vec![tool]),
            ..Default::default()
        };
        let (messages, schema, _) = prepare(&request).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[0].1.starts_with("Be brief.") && messages[0].1.contains("- read:"));
        assert_eq!(schema.unwrap()["properties"]["name"]["const"], "read");
        let request = ChatRequest {
            messages: vec![Message::user("hi")],
            output: Output::ToolCall(Vec::new()),
            ..Default::default()
        };
        assert!(prepare(&request).is_err());
    }

    #[test]
    fn a_message_s_pictures_go_before_its_words_as_markers() {
        let one = anvil_llm::Picture::new(&b"one"[..]);
        let two = anvil_llm::Picture::new(&b"two"[..]);
        let marker = mtmd_default_marker();
        let request = ChatRequest {
            messages: vec![
                Message::user(format!("Look {marker}"))
                    .with_pictures(vec![one.clone(), two.clone()]),
                Message::assistant("Two cats."),
            ],
            ..Default::default()
        };
        let (messages, _, pictures) = prepare(&request).unwrap();
        // A marker typed by hand isn't one.
        assert_eq!(messages[0].1, format!("{marker}{marker}\nLook "));
        assert_eq!(messages[1].1, "Two cats.");
        assert_eq!(pictures, [&one, &two]);
        // The same picture stands for itself, and never for a word.
        assert_eq!(seen(&one), seen(&one.clone()));
        assert_ne!(seen(&one), seen(&two));
        assert!(seen(&one).0 < 0);
    }
}
