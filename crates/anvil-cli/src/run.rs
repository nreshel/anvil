//! `anvil run "fix the failing test"`: the agent loop (Milestone 4).
//!
//! The agent works in its own task and sends events; this file is the
//! listener. It prints what happens and answers the agent's questions by
//! asking you on the terminal. In a git repository the agent works in a
//! sandbox (Milestone 7), and the run ends by asking what to do with it.
//!
//! With a `[route]` section in anvil.toml, the run starts by picking the model
//! for the task and opening it (`anvil_setup::route`).

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use tokio::sync::mpsc;

use anvil_agent::{
    Agent, AgentEvent, Approval, Outcome, Provider, Router, Sandbox, Settings, Wants, Web,
    arguments, describe, describe_call,
};
use anvil_config::{Config, Profile, REASONING_EFFORTS, RouteConfig};
use anvil_llm::{CancellationToken, Strategy};
use anvil_tools::{ToolCall, Toolbox};

use crate::act::{StrategyArg, cancel_on_ctrl_c};
use crate::chat::Style;
use crate::sandbox::{Then, finish};
use anvil_setup::models::Host;
use anvil_setup::route::{Pick, Request, prepare};
use anvil_setup::{Build, agent_settings, client_for, thinking, tool_settings};

#[derive(Args)]
pub struct RunArgs {
    /// What the agent should do, e.g. "make the tests pass"
    #[arg(required = true)]
    task: Vec<String>,

    /// The project folder the agent works in [default: the current folder]
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,

    /// Which model works on the task: picked for you, or one of the two in
    /// anvil.toml's [route] section. `--profile NAME` picks any other [default:
    /// auto, if there is a [route] section]
    #[arg(long, value_enum)]
    route: Option<RouteArg>,

    /// Close other open models without asking, if the task needs another one
    #[arg(long)]
    close_models: bool,

    /// What runs without asking [default: [agent] approval]
    #[arg(long, value_enum)]
    approval: Option<ApprovalArg>,

    /// Let the model search the web and read pages. The search words and the
    /// pages' addresses go to that service, exa if you don't say which. A key
    /// of your own comes from EXA_API_KEY or PARALLEL_API_KEY; without one it's
    /// free, with a limit
    // `--web` and `--web=parallel` both work. `require_equals`, or `--web fix
    // the test` would take "fix" for the service.
    #[arg(long, value_enum, value_name = "SERVICE", num_args = 0..=1, require_equals = true,
          default_missing_value = "exa")]
    web: Option<WebArg>,

    /// Command that checks the work after each edit; "" for none [default:
    /// [agent] verify_command]
    #[arg(long, value_name = "COMMAND")]
    verify: Option<String>,

    /// Steps before asking whether to go on [default: [agent] max_steps]
    #[arg(long)]
    max_steps: Option<u32>,

    /// The repo map's share of the budget; 0 turns it off [default: [context]
    /// repo_map_tokens]
    #[arg(long, value_name = "TOKENS")]
    map_tokens: Option<u32>,

    /// How to make the server force each reply into shape [default: the
    /// profile's structured_output]
    #[arg(long, value_enum)]
    strategy: Option<StrategyArg>,

    /// Override the profile's reasoning effort for this run
    #[arg(long, value_parser = REASONING_EFFORTS)]
    reasoning_effort: Option<String>,

    /// Reasoning effort for the plan (the router; default: the profile's)
    #[arg(long, value_parser = REASONING_EFFORTS)]
    plan_effort: Option<String>,

    /// Reasoning effort while a check is failing (the router; default: the profile's)
    #[arg(long, value_parser = REASONING_EFFORTS)]
    fix_effort: Option<String>,

    /// Also show the model's reasoning (dimmed)
    #[arg(long)]
    show_reasoning: bool,

    /// Print every tool result in full (an edit's diff is always printed)
    #[arg(long)]
    show_results: bool,

    /// Work in the project directly, not in a sandbox
    #[arg(long)]
    no_sandbox: bool,

    /// What to do with the sandbox at the end
    #[arg(long, value_enum, default_value_t = Then::Ask)]
    then: Then,
}

/// `--route` on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RouteArg {
    /// Anvil picks, and stays on an open model if that will do
    Auto,
    /// The everyday model
    Everyday,
    /// The coding model
    Coding,
}

/// `--web` on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WebArg {
    /// exa.ai
    Exa,
    /// parallel.ai
    Parallel,
}

impl WebArg {
    fn search(self) -> Web {
        let provider = match self {
            Self::Exa => Provider::Exa,
            Self::Parallel => Provider::Parallel,
        };
        Web::new(provider, provider.key_from_env())
    }
}

/// Who picks the model: `None` if nobody has to, because anvil.toml has no
/// `[route]` section. Then the profile's server is yours to start.
fn pick(config: &Config, profile: Option<&str>, route: Option<RouteArg>) -> Result<Option<Pick>> {
    if profile.is_some() && route.is_some() {
        bail!("--profile and --route both pick the model: use one of them");
    }
    if config.route.is_none() {
        if route.is_some() {
            bail!("--route needs a [route] section in anvil.toml, with everyday and coding");
        }
        return Ok(None);
    }
    Ok(Some(match (profile, route) {
        (Some(name), _) => Pick::Profile(name.to_string()),
        (None, None | Some(RouteArg::Auto)) => Pick::Auto,
        (None, Some(RouteArg::Everyday)) => Pick::Everyday,
        (None, Some(RouteArg::Coding)) => Pick::Coding,
    }))
}

/// `--approval` on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ApprovalArg {
    /// Every edit and command asks first
    Ask,
    /// Edits and the verify command run on their own; other commands ask
    Auto,
    /// ⚠ Nothing asks: the model can run any command in the project
    Full,
    /// Nothing changes: edits and commands are refused, the model only reads and answers
    ReadOnly,
}

impl From<ApprovalArg> for Approval {
    fn from(arg: ApprovalArg) -> Self {
        match arg {
            ApprovalArg::Ask => Approval::Ask,
            ApprovalArg::Auto => Approval::Auto,
            ApprovalArg::Full => Approval::Full,
            ApprovalArg::ReadOnly => Approval::ReadOnly,
        }
    }
}

/// The agent's settings: anvil.toml, with this run's flags on top.
fn settings(
    config: &Config,
    profile: &Profile,
    args: &RunArgs,
    sandboxed: bool,
) -> Result<Settings> {
    let mut settings = agent_settings(config, profile, args.reasoning_effort.as_deref())?;
    route(&mut settings.router, &args.plan_effort, &args.fix_effort);
    if let Some(max_steps) = args.max_steps {
        if max_steps == 0 {
            bail!("--max-steps must be more than 0");
        }
        settings.max_steps = max_steps;
    }
    if let Some(map_tokens) = args.map_tokens {
        if map_tokens > config.context.budget_tokens / 2 {
            bail!(
                "--map-tokens must be at most half of [context] budget_tokens ({})",
                config.context.budget_tokens
            );
        }
        settings.repo_map_tokens = map_tokens as usize;
    }
    // A sandbox has its own default: edits there can't hurt your files.
    let default = if sandboxed {
        config.sandbox.approval
    } else {
        config.agent.approval
    };
    settings.approval = args
        .approval
        .map_or_else(|| anvil_setup::approval(default), Approval::from);
    if let Some(verify) = &args.verify {
        let verify = verify.trim();
        settings.verify_command = (!verify.is_empty()).then(|| verify.to_string());
    }
    if let Some(strategy) = args.strategy {
        settings.strategy = Strategy::from(strategy);
    }
    Ok(settings)
}

pub async fn run(config: &Config, profile: Option<&str>, args: RunArgs) -> Result<()> {
    let project = match &args.project {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().context("cannot read the current folder")?,
    };
    let style = Style::detect();
    let cancel = cancel_on_ctrl_c();
    let task = args.task.join(" ");
    let pick = pick(config, profile, args.route)?;
    // Mistakes in the flags show now, not after a model was loaded for nothing.
    let (name, profile) = config.profile(profile)?;
    let sandboxed = config.sandbox.enabled && !args.no_sandbox;
    let planned = settings(config, profile, &args, sandboxed)?;
    let efforts = [
        args.reasoning_effort.as_deref(),
        args.plan_effort.as_deref(),
        args.fix_effort.as_deref(),
    ];
    // With several models to pick from, only once one is picked (below).
    if matches!(pick, None | Some(Pick::Profile(_))) {
        thinking::check(profile, &efforts).await?;
    }
    if !project.is_dir() {
        bail!("no such project folder: {}", project.display());
    }
    let mut printer = Printer::new(args.show_reasoning, args.show_results, planned.max_steps);
    let name = match pick {
        None => Some(name.to_string()),
        Some(pick) => {
            let request = Request {
                task: &task,
                pick,
                read_only: planned.approval == Approval::ReadOnly,
                close: args.close_models,
                // A task on the command line is words only.
                images: false,
            };
            let host = Host::new(config.clone());
            open_model(config, &host, &request, &cancel, &mut printer).await?
        }
    };
    let Some(name) = name else {
        eprintln!("\nStopped.");
        return Ok(());
    };
    let (_, profile) = config.profile(Some(&name))?;
    thinking::check(profile, &efforts).await?;
    let sandbox = if config.sandbox.enabled && !args.no_sandbox {
        sandbox_for(&project, config, style).await?
    } else {
        None
    };
    // In a sandbox: its copy of the project, and a build folder of its own.
    let (folder, build) = match &sandbox {
        Some(sandbox) => (sandbox.project(), Build::Sandbox),
        None => (project.clone(), Build::Main),
    };
    let toolbox = Toolbox::new(&folder, tool_settings(&config.tools, build))?;
    let settings = settings(config, profile, &args, sandbox.is_some())?;

    // What this run may do, before it starts.
    let verify = settings.verify_command.as_deref().unwrap_or("none");
    let approval = match settings.approval {
        Approval::Ask => "ask",
        Approval::Auto => "auto",
        Approval::Full => "full",
        Approval::ReadOnly => "read-only",
    };
    eprintln!(
        "{}Project {} · approval {approval} · verify `{verify}` · up to {} steps{}",
        style.dim(),
        toolbox.project().display(),
        settings.max_steps,
        style.reset()
    );
    if settings.approval == Approval::Full {
        eprintln!(
            "{}⚠  Full control: nothing asks first. The model can change any file and run \
             any command in {}.{}",
            style.bold(),
            toolbox.project().display(),
            style.reset()
        );
    }

    if let Some(web) = args.web.map(WebArg::search) {
        eprintln!(
            "{}Web search: what the model looks up goes to {}.{}",
            style.dim(),
            web.provider().site(),
            style.reset()
        );
    }
    let mut agent = Agent::new(client_for(profile)?, toolbox, settings)
        .with_project(&project)
        .with_web(args.web.map(WebArg::search));
    if let Some(sandbox) = &sandbox {
        agent = agent.with_sandbox(sandbox.clone());
    }
    let (events, mut incoming) = mpsc::unbounded_channel();
    // The agent moves into its own task. `run` takes it by value, so nothing
    // here can touch it any more: all we have left is the event channel.
    let worker = tokio::spawn(agent.run(task, events, cancel));

    while let Some(event) = incoming.recv().await {
        printer.show(event).await?;
    }
    // The channel closed, so the agent is done. `?` twice: the first for the
    // task itself (did it panic?), the second for the agent's own error.
    let outcome = worker.await.context("the agent stopped unexpectedly")??;
    if let Some(sandbox) = sandbox {
        // Stopped with Ctrl+C: keep it, don't ask.
        let then = if outcome == Outcome::Cancelled {
            Then::Keep
        } else {
            args.then
        };
        finish(sandbox, then, style).await?;
    }
    Ok(())
}

/// Picks and opens the model for `request`, printing what happens and asking
/// before another model is closed. Returns its profile's name; `None` if you
/// pressed Ctrl+C.
pub async fn open_model(
    config: &Config,
    host: &Host,
    request: &Request<'_>,
    cancel: &CancellationToken,
    printer: &mut Printer,
) -> Result<Option<String>> {
    // Without [route] there's one model for everything.
    let roles = config.route.clone().unwrap_or_else(|| RouteConfig {
        everyday: config.profile.clone(),
        coding: config.profile.clone(),
    });
    let (events, mut incoming) = mpsc::unbounded_channel();
    // `async move` takes `events` along, so the channel closes when `prepare`
    // is done, and the other half of the `join!` ends too.
    let work = async move { prepare(host, config, &roles, request, &events, cancel).await };
    let show = async {
        while let Some(event) = incoming.recv().await {
            printer.show(event).await?;
        }
        anyhow::Ok(())
    };
    let (opened, shown) = tokio::join!(work, show);
    shown?;
    Ok(opened?)
}

/// A sandbox for `project`, or `None` (with a note) if it isn't in a git
/// repository with a commit: then the run works in the project directly, with
/// `[agent] approval`.
async fn sandbox_for(
    project: &std::path::Path,
    config: &Config,
    style: Style,
) -> Result<Option<Sandbox>> {
    let (project, dir) = (project.to_path_buf(), config.sandbox.dir.clone());
    let created = tokio::task::spawn_blocking(move || Sandbox::create(&project, &dir))
        .await
        .context("making the sandbox stopped unexpectedly")?;
    match created {
        Ok(sandbox) => {
            eprintln!(
                "{}Sandbox {} (branch {}): your files change only if you apply the result{}",
                style.dim(),
                sandbox.root().display(),
                anvil_sandbox::branch(sandbox.id()),
                style.reset()
            );
            Ok(Some(sandbox))
        }
        Err(
            error @ (anvil_sandbox::SandboxError::NotARepo(_)
            | anvil_sandbox::SandboxError::NoCommits),
        ) => {
            eprintln!(
                "{}No sandbox: {error}. Working in the project directly.{}",
                style.dim(),
                style.reset()
            );
            Ok(None)
        }
        Err(error) => Err(error)
            .context("could not make a sandbox (--no-sandbox works in the project directly)"),
    }
}

pub struct Printer {
    style: Style,
    show_reasoning: bool,
    show_results: bool,
    max_steps: u32,
    /// In the middle of printing reasoning: end the line before anything else.
    reasoning: bool,
    /// Tokens used so far, printed at the end.
    usage: Usage,
}

/// `--plan-effort` and `--fix-effort`, over the profile's router.
pub fn route(router: &mut Router, plan: &Option<String>, fix: &Option<String>) {
    if plan.is_some() {
        router.plan.clone_from(plan);
    }
    if fix.is_some() {
        router.fix.clone_from(fix);
    }
}

/// The run's token counts, added up over every model reply.
#[derive(Debug, Default, Clone, Copy)]
pub struct Usage {
    pub replies: u32,
    pub prompt: u64,
    pub cached: u64,
    pub generated: u64,
    pub model_seconds: f64,
    /// The cache check (Milestone 10): after the first reply, the prompt
    /// tokens the previous request already sent, and how many of them the
    /// server took from its cache. Equal when caching works.
    pub reusable: u64,
    pub reused: u64,
    /// Generating only, at the speed the server reported.
    pub generation_seconds: f64,
    last_prompt: Option<u32>,
}

impl Usage {
    pub fn add(&mut self, stats: &anvil_llm::Stats) {
        self.replies += 1;
        self.prompt += u64::from(stats.prompt_tokens.unwrap_or(0));
        self.cached += u64::from(stats.cached_tokens.unwrap_or(0));
        self.generated += u64::from(stats.generated_tokens.unwrap_or(0));
        self.model_seconds += stats.elapsed.as_secs_f64();
        // The conversation only grows (until old steps are folded), so the
        // previous prompt is the part this one could take from the cache.
        if let (Some(previous), Some(prompt)) = (self.last_prompt, stats.prompt_tokens) {
            let reusable = previous.min(prompt);
            self.reusable += u64::from(reusable);
            self.reused += u64::from(stats.cached_tokens.unwrap_or(0).min(reusable));
        }
        self.last_prompt = stats.prompt_tokens;
        if let (Some(generated), Some(speed)) = (stats.generated_tokens, stats.tokens_per_second)
            && speed > 0.0
        {
            self.generation_seconds += f64::from(generated) / speed;
        }
    }

    /// "12 replies · 48,210 prompt tokens (41,002 from cache) · 1,904 generated · 38 s in the model"
    pub fn line(&self) -> String {
        format!(
            "{} replies · {} prompt tokens ({} from cache) · {} generated · {:.0} s in the model",
            self.replies, self.prompt, self.cached, self.generated, self.model_seconds
        )
    }
}

impl Printer {
    pub fn new(show_reasoning: bool, show_results: bool, max_steps: u32) -> Self {
        Self {
            style: Style::detect(),
            show_reasoning,
            show_results,
            max_steps,
            reasoning: false,
            usage: Usage::default(),
        }
    }

    async fn show(&mut self, event: AgentEvent) -> Result<()> {
        let (dim, bold, reset) = (self.style.dim(), self.style.bold(), self.style.reset());
        if let AgentEvent::Reasoning(text) = &event {
            if self.show_reasoning {
                eprint!("{dim}{text}{reset}");
                self.reasoning = true;
            }
            return Ok(());
        }
        if self.reasoning && !matches!(event, AgentEvent::Token(_)) {
            eprintln!();
            self.reasoning = false;
        }
        match event {
            AgentEvent::Reasoning(_) | AgentEvent::Token(_) | AgentEvent::Answer(_) => {}
            AgentEvent::Usage(stats) => self.usage.add(&stats),
            AgentEvent::Model(news) => eprintln!("{bold}{news}{reset}"),
            AgentEvent::Confirm { text, answer } => {
                let _ = answer.send(ask_yes_no(format!("Allow {text}?")).await?);
            }
            AgentEvent::HookApproval { request, answer } => {
                let what = match request.wants {
                    Wants::Hook => "run",
                    Wants::Server => "start",
                    Wants::Site => "connect to",
                };
                let question = format!(
                    "Let {} {what} `{}` {}?",
                    request.plugin, request.command, request.when
                );
                let _ = answer.send(ask_yes_no(question).await?);
            }
            AgentEvent::HookRan {
                plugin,
                command,
                problem,
                ..
            } => {
                let problem = problem.map(|why| format!(": {why}")).unwrap_or_default();
                eprintln!("   {dim}{plugin} ran `{command}`{problem}{reset}");
            }
            AgentEvent::Server(news) => eprintln!("{dim}{news}{reset}"),
            AgentEvent::Helper { agent, step } => eprintln!("   {dim}{agent}: {step}{reset}"),
            AgentEvent::SkillUsed { skill, plugin } => {
                eprintln!("{dim}Used the skill {skill} from {plugin}{reset}");
            }
            AgentEvent::CloseModels {
                open,
                to_load,
                answer,
            } => {
                let question = format!(
                    "{} is open, and {to_load} needs its memory. If something else uses it \
                     (Codex, Claude Code), that would stop. Close it?",
                    open.join(" and ")
                );
                let yes = ask_yes_no(question).await?;
                let _ = answer.send(yes);
            }
            AgentEvent::Context {
                map_tokens,
                map_shown,
                map_total,
                pinned,
                fixed_tokens,
                budget_tokens,
                exact,
                ..
            } => {
                let map = if map_tokens == 0 {
                    "no repo map".to_string()
                } else {
                    format!("repo map {map_tokens} tokens ({map_shown} of {map_total} definitions)")
                };
                let pinned = if pinned.is_empty() {
                    String::new()
                } else {
                    format!(" · pinned {}", pinned.join(", "))
                };
                let estimated = if exact { "" } else { ", estimated" };
                eprintln!(
                    "{dim}Context: {map}{pinned} · prompt starts at {fixed_tokens} of \
                     {budget_tokens} tokens{estimated}{reset}"
                );
            }
            AgentEvent::Compacted {
                before,
                after,
                shortened,
                folded,
            } => {
                eprintln!(
                    "   {dim}(history {before} -> {after} tokens: {shortened} old results \
                     shortened, {folded} old steps folded){reset}"
                );
            }
            AgentEvent::Plan(steps) => {
                eprintln!("{bold}Plan{reset}");
                for (n, step) in steps.iter().enumerate() {
                    eprintln!("  {}. {step}", n + 1);
                }
            }
            AgentEvent::Step { number, action } => {
                eprintln!("\n{bold}{number}.{reset} {}", describe(&action));
            }
            AgentEvent::ApprovalNeeded { call, answer } => {
                let question = match &call {
                    // The step's line above has the name; what's sent matters too.
                    ToolCall::Extra(extra) => {
                        eprintln!("   {dim}{}{reset}", arguments(extra));
                        format!("   Allow {}?", describe_call(&call))
                    }
                    ToolCall::Web(_) => format!("   Allow {}?", describe_call(&call)),
                    _ => format!("   Allow this {}?", call.name()),
                };
                let yes = ask_yes_no(question).await?;
                // The agent may have stopped meanwhile (Ctrl+C); then nobody hears.
                let _ = answer.send(yes);
            }
            AgentEvent::ToolResult { call, result } => match result {
                Ok(output) => {
                    eprintln!("   {dim}{}{reset}", output.summary);
                    if self.show_results || matches!(call, ToolCall::Edit { .. }) {
                        println!("{}", output.text);
                    }
                }
                Err(error) => eprintln!("   ✗ {error}"),
            },
            AgentEvent::Verified {
                passed, summary, ..
            } => {
                let mark = if passed { "✓" } else { "✗" };
                eprintln!("   {mark} check: {summary}");
            }
            AgentEvent::Saved { step, files } => {
                eprintln!("   {dim}saved step {step}: {}{reset}", files.join(", "));
            }
            AgentEvent::Problem(text) => eprintln!("   {dim}! {text}{reset}"),
            AgentEvent::Question { question, answer } => {
                eprintln!("\n{bold}Anvil asks:{reset} {question}");
                let reply = ask_line("Your answer (empty to stop): ".to_string()).await?;
                let _ = answer.send(reply);
            }
            AgentEvent::StepLimit { steps, answer } => {
                let question = format!(
                    "\n{steps} steps used. Keep going for {} more?",
                    self.max_steps
                );
                let yes = ask_yes_no(question).await?;
                let _ = answer.send(yes);
            }
            AgentEvent::FixLimit { tries, answer } => {
                let question = format!(
                    "
The check failed {tries} times in a row without fewer problems.                      Let the model keep trying?"
                );
                let yes = ask_yes_no(question).await?;
                let _ = answer.send(yes);
            }
            AgentEvent::Done(outcome) => {
                eprintln!("{dim}{}{reset}", self.usage.line());
                self.done(outcome);
            }
        }
        Ok(())
    }

    fn done(&self, outcome: Outcome) {
        let (bold, reset) = (self.style.bold(), self.style.reset());
        match outcome {
            Outcome::Finished { summary } => println!("\n{bold}Done:{reset} {summary}"),
            Outcome::Unanswered { question } => {
                eprintln!("\nStopped: no answer to \"{question}\"");
            }
            Outcome::StepLimit { steps } => eprintln!("\nStopped after {steps} steps."),
            Outcome::Stuck { reason } => eprintln!("\nStuck: {reason}. Stopped."),
            Outcome::Cancelled => eprintln!("\nStopped."),
        }
    }
}

/// Asks a yes/no question on the terminal. No answer at all means no.
pub async fn ask_yes_no(question: String) -> Result<bool> {
    let answer = ask_line(format!("{question} [y/N] ")).await?;
    Ok(matches!(answer.as_str(), "y" | "Y" | "yes"))
}

/// Prints `prompt` and reads one line from stdin.
///
/// Reading stdin blocks the thread until you press Enter. `spawn_blocking`
/// runs it on a thread set aside for blocking work, so tokio's own threads
/// (which the agent's task runs on) stay free.
async fn ask_line(prompt: String) -> Result<String> {
    let line = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        eprint!("{prompt}");
        std::io::stderr().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line.trim().to_string())
    })
    .await
    .context("the input thread stopped")??;
    Ok(line)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use anvil_llm::Stats;

    #[test]
    fn the_flags_pick_the_model() {
        let toml = include_str!("../../../anvil.toml");
        let mut config = Config::from_toml(toml, Path::new(".")).unwrap();
        let pick = |config: &Config, profile, route| {
            pick(config, profile, route).map_err(|error| error.to_string())
        };
        use RouteArg::{Auto, Coding, Everyday};
        assert_eq!(pick(&config, None, None), Ok(Some(Pick::Auto)));
        assert_eq!(pick(&config, None, Some(Auto)), Ok(Some(Pick::Auto)));
        assert_eq!(
            pick(&config, None, Some(Everyday)),
            Ok(Some(Pick::Everyday))
        );
        assert_eq!(pick(&config, None, Some(Coding)), Ok(Some(Pick::Coding)));
        let named = Some(Pick::Profile("qwen4".into()));
        assert_eq!(pick(&config, Some("qwen4"), None), Ok(named));
        assert!(pick(&config, Some("qwen4"), Some(Auto)).is_err());
        // No [route] section: as before, the profile's server is yours to start.
        config.route = None;
        assert_eq!(pick(&config, None, None), Ok(None));
        assert_eq!(pick(&config, Some("qwen4"), None), Ok(None));
        assert!(pick(&config, None, Some(Coding)).is_err());
    }

    fn reply(prompt: u32, cached: u32) -> Stats {
        Stats {
            prompt_tokens: Some(prompt),
            cached_tokens: Some(cached),
            generated_tokens: Some(100),
            tokens_per_second: Some(50.0),
            ..Stats::default()
        }
    }

    #[test]
    fn reuse_is_measured_against_the_previous_prompt() {
        let mut usage = Usage::default();
        // The first reply has nothing before it: nothing counts as reusable.
        usage.add(&reply(1000, 300));
        assert_eq!((usage.reusable, usage.reused), (0, 0));
        // The second could reuse the first's 1000 tokens; the cache had 900.
        usage.add(&reply(1500, 900));
        assert_eq!((usage.reusable, usage.reused), (1000, 900));
        // Old steps folded: a shorter prompt. Only its length could be reused,
        // and more cached than that (the last reply's tokens) counts no more.
        usage.add(&reply(1200, 1400));
        assert_eq!((usage.reusable, usage.reused), (2200, 2100));
        // 3 replies of 100 tokens at 50 tokens/s.
        assert_eq!(usage.generation_seconds, 6.0);
    }
}
