//! `anvil act "show me src/main.rs"`: asks the model for the single next tool
//! call and prints it. With `--run` (Milestone 3), the tool runs too.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};

use anvil_config::{Profile, REASONING_EFFORTS, StructuredOutput, ToolsConfig};
use anvil_llm::{CancellationToken, ChatRequest, Message, Strategy, StreamEvent, chat_json};
use anvil_tools::{Settings, ToolCall, ToolError, Toolbox};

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

    /// Run the tool call too. Asks first before an edit or a command.
    #[arg(long)]
    run: bool,

    /// The project folder the tools work in [default: the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,
}

/// anvil.toml's `[tools]` section as the tools crate's settings.
pub fn tool_settings(config: &ToolsConfig) -> Settings {
    tool_settings_for(config, Build::Main)
}

/// Which build folder commands use: `{build}` in `[tools] shell` becomes
/// "main" or "sandbox" (Milestone 7; see anvil.toml).
#[derive(Debug, Clone, Copy)]
pub enum Build {
    Main,
    Sandbox,
    /// `anvil eval`'s runs (Milestone 8).
    Eval,
}

pub fn tool_settings_for(config: &ToolsConfig, build: Build) -> Settings {
    let name = match build {
        Build::Main => "main",
        Build::Sandbox => "sandbox",
        Build::Eval => "eval",
    };
    Settings {
        read_max_lines: config.read_max_lines,
        max_line_chars: config.max_line_chars,
        list_max_entries: config.list_max_entries,
        search_max_matches: config.search_max_matches,
        fuzzy_min_similarity: config.fuzzy_min_similarity,
        shell: config
            .shell
            .iter()
            .map(|word| word.replace("{build}", name))
            .collect(),
        command_timeout: Duration::from_secs(config.command_timeout_secs),
        command_max_output_bytes: config.command_max_output_bytes,
    }
}

/// A "stop" signal that Ctrl+C fires. A clone of the token goes to a background
/// task that waits for Ctrl+C; every clone shares the same signal.
pub fn cancel_on_ctrl_c() -> CancellationToken {
    let cancel = CancellationToken::new();
    let watcher = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            watcher.cancel();
        }
    });
    cancel
}

pub async fn run(profile: &Profile, tools: &ToolsConfig, args: ActArgs) -> Result<()> {
    // Set up the tools before asking the model, so a wrong --project fails at once.
    let toolbox = if args.run {
        let project = match &args.project {
            Some(dir) => dir.clone(),
            None => std::env::current_dir().context("cannot read the current folder")?,
        };
        Some(Toolbox::new(&project, tool_settings(tools))?)
    } else {
        None
    };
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
    let call = reply.value;
    println!("{}", serde_json::to_string_pretty(&call)?);
    let checked = call.check();
    match &checked {
        Ok(()) => eprintln!("{}check: ok{}", style.dim(), style.reset()),
        Err(problem) => eprintln!("check: {problem}"),
    }
    print_stats(&reply.response, args.max_tokens, style);

    // `let ... else`: continue only with a toolbox (--run) and a call that passed check.
    let Some(toolbox) = toolbox else {
        return Ok(());
    };
    if checked.is_err() {
        eprintln!("not run: the call didn't pass the check");
        return Ok(());
    }
    if !approved(&call, toolbox.project())? {
        eprintln!("not run");
        return Ok(());
    }
    match toolbox.run(&call, &cancel_on_ctrl_c()).await {
        Ok(output) => {
            println!("\n{}", output.text);
            eprintln!("{}[{}]{}", style.dim(), output.summary, style.reset());
            Ok(())
        }
        Err(ToolError::Cancelled) => {
            eprintln!("stopped");
            Ok(())
        }
        // The message is written for the model; in Milestone 4 it goes back to it.
        Err(error) => Err(error).context(format!("the {} tool could not do it", call.name())),
    }
}

/// Asks on the terminal before an edit or a command. Reading, listing and
/// searching change nothing, so they just run. (Milestone 7 replaces this with
/// approval rules and a sandbox.)
///
/// The answer is read from stdin, so `"y" | anvil act ... --run` works in a
/// script. With no input at all, the answer is no.
fn approved(call: &ToolCall, project: &Path) -> Result<bool> {
    let what = match call {
        ToolCall::Edit { path, search, .. } if search.is_empty() => format!("create {path}"),
        ToolCall::Edit { path, .. } => format!("change {path}"),
        ToolCall::RunCommand { command } => format!("run `{command}`"),
        ToolCall::ReadFile { .. } | ToolCall::ListDir { .. } | ToolCall::Search { .. } => {
            return Ok(true);
        }
    };
    eprint!(
        "Anvil wants to {what} in {}. Allow? [y/N] ",
        project.display()
    );
    // `eprint!` doesn't end the line, so make sure the question shows before we wait.
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}
