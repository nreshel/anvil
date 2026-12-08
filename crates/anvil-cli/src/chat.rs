//! `anvil chat`: one question, or an interactive conversation.
//!
//! The answer goes to stdout, so it can be piped into a file. Everything else
//! (reasoning, stats, prompts, errors) goes to stderr.

use std::io::{IsTerminal, Write};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;

use anvil_config::{BackendKind, Profile, sampling_problems};
use anvil_llm::{
    Backend, CancellationToken, ChatRequest, ChatResponse, Dialect, FinishReason, Message,
    OpenAiClient, Sampling, StreamEvent,
};

use crate::{ChatArgs, report};

pub async fn run(name: &str, profile: &Profile, args: ChatArgs) -> Result<()> {
    let client = client_for(profile)?;
    let sampling = sampling_for(
        profile,
        args.temperature,
        args.top_p,
        args.reasoning_effort.as_deref(),
    )?;

    let mut messages = Vec::new();
    if let Some(system) = &args.system {
        messages.push(Message::system(system.as_str()));
    }
    let request = ChatRequest {
        messages,
        max_tokens: Some(args.max_tokens),
        sampling,
        ..ChatRequest::default()
    };
    let style = Style::detect();
    tracing::debug!(profile = name, backend = %profile.backend, model = %profile.model, "chat");

    if args.prompt.is_empty() {
        interactive(&client, request, &args, style).await
    } else {
        let mut request = request;
        request.messages.push(Message::user(args.prompt.join(" ")));
        turn(&client, &request, &args, style).await?;
        Ok(())
    }
}

/// A client for the profile's server and model.
pub fn client_for(profile: &Profile) -> Result<OpenAiClient> {
    let dialect = match profile.backend {
        BackendKind::LlamaServer => Dialect::LlamaServer,
        BackendKind::Ollama => Dialect::Ollama,
    };
    Ok(OpenAiClient::new(
        &profile.base_url,
        &profile.model,
        dialect,
    )?)
}

/// The profile's sampling settings, with command-line overrides applied.
pub fn sampling_for(
    profile: &Profile,
    temperature: Option<f32>,
    top_p: Option<f32>,
    reasoning_effort: Option<&str>,
) -> Result<Sampling> {
    // Command-line overrides follow the same rules as the config file.
    let problems = sampling_problems(temperature, top_p, reasoning_effort);
    if !problems.is_empty() {
        bail!("invalid option: {}", problems.join("; "));
    }
    // Your "editable settings" idea: a flag wins over the profile for this run.
    // `Option::or` keeps the first `Some`.
    Ok(Sampling {
        temperature: temperature.or(profile.temperature),
        top_p: top_p.or(profile.top_p),
        reasoning_effort: reasoning_effort
            .map(str::to_string)
            .or_else(|| profile.reasoning_effort.clone()),
    })
}

/// Sends one request, prints the answer as it streams in, and stops cleanly on Ctrl+C.
async fn turn(
    client: &OpenAiClient,
    request: &ChatRequest,
    args: &ChatArgs,
    style: Style,
) -> Result<ChatResponse> {
    let cancel = CancellationToken::new();
    let mut printer = Printer {
        show_reasoning: args.show_reasoning,
        style,
        in_reasoning: false,
    };

    let result = {
        // The callback borrows `printer` mutably for as long as `chat` lives; the
        // block `{ }` ends that borrow, so we can use `printer` again below.
        let mut on_event = |event| printer.print(event);
        let chat = client.chat(request, &cancel, &mut on_event);
        // `pin!` fixes the future in place in memory, so we can poll it again and
        // again through `&mut chat` in the loop below instead of consuming it.
        tokio::pin!(chat);
        loop {
            tokio::select! {
                result = &mut chat => break result,
                // Ctrl+C asks the client to stop. We keep polling `chat`, which
                // then returns quickly with the partial answer. (If listening for
                // Ctrl+C fails, the pattern `Ok(())` doesn't match and the branch
                // is simply switched off.)
                Ok(()) = tokio::signal::ctrl_c() => cancel.cancel(),
            }
        }
    };
    printer.end();

    let reply = result?;
    print_stats(&reply, args.max_tokens, style);
    Ok(reply)
}

/// The interactive loop: read a line, answer it, remember both, repeat.
async fn interactive(
    client: &OpenAiClient,
    mut request: ChatRequest,
    args: &ChatArgs,
    style: Style,
) -> Result<()> {
    eprintln!(
        "{}Interactive chat. Ctrl+C stops an answer. /clear forgets the conversation. \
         /exit or Ctrl+C at the prompt quits.{}",
        style.dim(),
        style.reset()
    );
    // Messages before this index (the system prompt) survive /clear.
    let keep = request.messages.len();
    let mut lines = spawn_line_reader();

    loop {
        eprint!("\n{}>{} ", style.bold(), style.reset());
        let _ = std::io::stderr().flush();

        let line = tokio::select! {
            line = lines.recv() => line,
            Ok(()) = tokio::signal::ctrl_c() => None,
        };
        // `None`: Ctrl+C, or the input ended (Ctrl+Z then Enter on Windows).
        let line = match line {
            None => break,
            Some(line) => line.context("cannot read from the terminal")?,
        };

        match line.trim() {
            "" => continue,
            "/exit" | "/quit" => break,
            "/clear" => {
                request.messages.truncate(keep);
                eprintln!("{}(conversation cleared){}", style.dim(), style.reset());
                continue;
            }
            text => request.messages.push(Message::user(text)),
        }

        match turn(client, &request, args, style).await {
            // Keep the answer, even a partial one, so the model sees the conversation.
            Ok(reply) if !reply.content.is_empty() => {
                request.messages.push(Message::assistant(reply.content));
            }
            // No answer at all (stopped during reasoning): forget the question too.
            Ok(_) => {
                request.messages.pop();
            }
            // An error ends this turn, not the whole chat.
            Err(err) => {
                report(&err);
                request.messages.pop();
            }
        }
    }
    Ok(())
}

/// Reads lines from the terminal on a plain thread and sends them to the async
/// side through a channel. (tokio's own stdin reader would make the program
/// wait for one more Enter before it can exit after Ctrl+C.)
fn spawn_line_reader() -> mpsc::Receiver<std::io::Result<String>> {
    let (sender, receiver) = mpsc::channel(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            // An error means the receiver is gone: the chat has ended.
            if sender.blocking_send(line).is_err() {
                break;
            }
        }
        // End of input: dropping `sender` closes the channel, so `recv()` returns None.
    });
    receiver
}

/// Prints streamed text: the answer to stdout, reasoning (if asked for) dimmed to stderr.
struct Printer {
    show_reasoning: bool,
    style: Style,
    in_reasoning: bool,
}

impl Printer {
    fn print(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Reasoning(text) if self.show_reasoning => {
                let mut err = std::io::stderr();
                if !self.in_reasoning {
                    self.in_reasoning = true;
                    let _ = write!(err, "{}", self.style.dim());
                }
                let _ = write!(err, "{text}");
                let _ = err.flush();
            }
            StreamEvent::Reasoning(_) => {}
            StreamEvent::Content(text) => {
                self.end_reasoning();
                let mut out = std::io::stdout();
                let _ = write!(out, "{text}");
                // stdout only shows text at each newline unless we flush;
                // flushing makes every token appear as soon as it arrives.
                let _ = out.flush();
            }
        }
    }

    fn end_reasoning(&mut self) {
        if self.in_reasoning {
            self.in_reasoning = false;
            eprint!("{}\n\n", self.style.reset());
        }
    }

    /// Called when the reply is over: close any dimmed reasoning, end the line.
    fn end(&mut self) {
        self.end_reasoning();
        println!();
    }
}

/// One dim line of numbers after each answer, e.g.
/// `[done · 162 tokens · 93.8 tok/s · prompt 104 (99 cached) · first token 0.21 s · 2.0 s]`
pub fn print_stats(reply: &ChatResponse, max_tokens: u32, style: Style) {
    let mut parts = vec![match &reply.finish {
        FinishReason::Stop => "done".to_string(),
        FinishReason::ToolCalls => "called a tool".to_string(),
        FinishReason::Length => format!("stopped at --max-tokens {max_tokens}"),
        FinishReason::Cancelled => "stopped (Ctrl+C)".to_string(),
        FinishReason::Other(reason) => format!("finished: {reason}"),
    }];
    let stats = &reply.stats;
    if let Some(n) = stats.generated_tokens {
        parts.push(format!("{n} tokens"));
    }
    if let Some(speed) = stats.tokens_per_second {
        parts.push(format!("{speed:.1} tok/s"));
    }
    match (stats.prompt_tokens, stats.cached_tokens) {
        (Some(prompt), Some(cached)) => parts.push(format!("prompt {prompt} ({cached} cached)")),
        (Some(prompt), None) => parts.push(format!("prompt {prompt}")),
        _ => {}
    }
    if let Some(first) = stats.time_to_first_token {
        parts.push(format!("first token {:.2} s", first.as_secs_f64()));
    }
    parts.push(format!("{:.1} s", stats.elapsed.as_secs_f64()));
    eprintln!("{}[{}]{}", style.dim(), parts.join(" · "), style.reset());
}

/// Terminal colors (ANSI escape codes), only when stderr is a terminal and
/// the NO_COLOR convention isn't set. Piped output stays plain text.
#[derive(Clone, Copy)]
pub struct Style {
    color: bool,
}

impl Style {
    pub fn detect() -> Self {
        Self {
            color: std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }

    pub fn dim(self) -> &'static str {
        if self.color { "\x1b[2m" } else { "" }
    }

    pub fn bold(self) -> &'static str {
        if self.color { "\x1b[1m" } else { "" }
    }

    pub fn reset(self) -> &'static str {
        if self.color { "\x1b[0m" } else { "" }
    }
}
