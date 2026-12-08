//! `anvil act "show me src/main.rs"`: asks the model for the single next tool
//! call and prints it. Nothing is run yet; the tools themselves come in Milestone 3.

use anyhow::Result;
use clap::{Args, ValueEnum};

use anvil_config::{Profile, REASONING_EFFORTS, StructuredOutput};
use anvil_llm::{CancellationToken, ChatRequest, Message, Strategy, StreamEvent, chat_json};
use anvil_tools::ToolCall;

use crate::chat::{Style, client_for, print_stats, sampling_for};

/// The system prompt for choosing a tool. It stays the same for every request,
/// so llama-server can reuse its KV cache (design rule 8).
pub const TOOL_SYSTEM_PROMPT: &str = "You are Anvil, a coding agent working inside the user's \
     project. Pick the single next tool call that best serves the user's request.";

/// `--strategy` on the command line. A separate type from `anvil_llm::Strategy`
/// so the library doesn't need to know about clap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum StrategyArg {
    /// response_format json_schema: a grammar over the whole answer
    Schema,
    /// The server's native tool calling
    Tools,
}

/// The strategy a profile asks for in anvil.toml (`structured_output`).
pub fn profile_strategy(profile: &Profile) -> Strategy {
    match profile.structured_output {
        StructuredOutput::Schema => Strategy::Schema,
        StructuredOutput::Tools => Strategy::Tools,
    }
}

impl From<StrategyArg> for Strategy {
    fn from(arg: StrategyArg) -> Self {
        match arg {
            StrategyArg::Schema => Strategy::Schema,
            StrategyArg::Tools => Strategy::Tools,
        }
    }
}

#[derive(Args)]
pub struct ActArgs {
    /// What you want done, e.g. "show me src/main.rs"
    #[arg(required = true)]
    prompt: Vec<String>,

    /// How to make the server force the reply into a tool call [default: the
    /// profile's structured_output]
    #[arg(long, value_enum)]
    strategy: Option<StrategyArg>,

    /// Most tokens to generate (reasoning included)
    #[arg(long, default_value_t = 2048)]
    max_tokens: u32,

    /// Override the profile's reasoning effort for this run
    #[arg(long, value_parser = REASONING_EFFORTS)]
    reasoning_effort: Option<String>,

    /// Also show the model's reasoning (dimmed, on stderr)
    #[arg(long)]
    show_reasoning: bool,
}

pub async fn run(profile: &Profile, args: ActArgs) -> Result<()> {
    let client = client_for(profile)?;
    let sampling = sampling_for(profile, None, None, args.reasoning_effort.as_deref())?;
    let request = ChatRequest {
        messages: vec![
            Message::system(TOOL_SYSTEM_PROMPT),
            Message::user(args.prompt.join(" ")),
        ],
        max_tokens: Some(args.max_tokens),
        sampling,
        ..ChatRequest::default()
    };
    let style = Style::detect();

    let mut on_event = |event| {
        if let StreamEvent::Reasoning(text) = event
            && args.show_reasoning
        {
            eprint!("{}{text}{}", style.dim(), style.reset());
        }
    };
    // A flag wins over the profile, as everywhere.
    let strategy = args
        .strategy
        .map_or_else(|| profile_strategy(profile), Strategy::from);
    let reply = chat_json::<ToolCall, _>(
        &client,
        &request,
        strategy,
        &CancellationToken::new(),
        &mut on_event,
    )
    .await;
    if args.show_reasoning {
        eprintln!("\n");
    }
    let reply = reply?;

    // The answer to stdout, as JSON; everything else to stderr.
    println!("{}", serde_json::to_string_pretty(&reply.value)?);
    match reply.value.check() {
        Ok(()) => eprintln!("{}check: ok{}", style.dim(), style.reset()),
        Err(problem) => eprintln!("check: {problem}"),
    }
    print_stats(&reply.response, args.max_tokens, style);
    Ok(())
}
