//! `anvil eval`: runs the tasks in evals/tasks with the real model and judges
//! each result (Milestone 8). `--self-test` checks the tasks themselves.
//!
//! Each run gets a fresh copy of the task's project in the temp folder. The
//! agent works there alone: approval is "auto", so commands beyond the allowed
//! ones are refused (as if you'd said no), and its questions get no answer.
//! Then the hidden tests are copied in and the task's check judges the result.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Args;
use tokio::sync::mpsc;

use anvil_agent::{Agent, AgentEvent, Approval, Outcome};
use anvil_config::{Config, Profile, REASONING_EFFORTS};
use anvil_eval::{EvalError, Report, RunResult, Task, load_all};
use anvil_llm::CancellationToken;
use anvil_tools::{KeepAlive, ToolCall, Toolbox};

use crate::act::cancel_on_ctrl_c;
use crate::chat::Style;
use crate::run::{Usage, route};
use anvil_setup::{Build, agent_settings, client_for, thinking, tool_settings};

#[derive(Args)]
pub struct EvalArgs {
    /// Tasks to run, by folder name [default: all]
    tasks: Vec<String>,

    /// Runs per task: the model isn't deterministic, so more runs, firmer numbers
    #[arg(long, default_value_t = 1)]
    runs: u32,

    /// A name for this eval in its results file [default: the profile's name]
    #[arg(long)]
    label: Option<String>,

    /// An earlier results file to compare with
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,

    /// Check the tasks, no model: each must fail as given and pass with its solution
    #[arg(long)]
    self_test: bool,

    /// The evals folder [default: evals/ next to anvil.toml]
    #[arg(long, value_name = "DIR")]
    evals: Option<PathBuf>,

    /// Keep each run's folder (in the temp folder) to look at afterwards
    #[arg(long)]
    keep: bool,

    /// Override the profile's reasoning effort
    #[arg(long, value_parser = REASONING_EFFORTS)]
    reasoning_effort: Option<String>,

    /// Reasoning effort for the plan (the router; default: the profile's)
    #[arg(long, value_parser = REASONING_EFFORTS)]
    plan_effort: Option<String>,

    /// Reasoning effort while a check is failing (the router; default: the profile's)
    #[arg(long, value_parser = REASONING_EFFORTS)]
    fix_effort: Option<String>,
}

/// Where an `anvil eval` gets its configuration.
pub struct Setup<'a> {
    pub config: &'a Config,
    /// anvil.toml's path: evals/ is next to it.
    pub config_path: &'a Path,
    pub profile_name: &'a str,
    pub profile: &'a Profile,
}

pub async fn run(setup: Setup<'_>, args: EvalArgs) -> Result<()> {
    let evals = match &args.evals {
        Some(dir) => dir.clone(),
        None => setup
            .config_path
            .parent()
            .unwrap_or(Path::new("."))
            .join("evals"),
    };
    let mut tasks = load_all(&evals.join("tasks"))?;
    for name in &args.tasks {
        if !tasks.iter().any(|task| &task.name == name) {
            return Err(EvalError::NoSuchTask(name.clone()).into());
        }
    }
    if !args.tasks.is_empty() {
        tasks.retain(|task| args.tasks.contains(&task.name));
    }
    let style = Style::detect();
    let cancel = cancel_on_ctrl_c();
    // One for the whole eval: each run's toolbox has its own, but between runs
    // the shell (WSL) could shut down and take minutes to start again.
    let _awake = KeepAlive::start(&setup.config.tools.keep_alive);
    if args.self_test {
        return self_test(setup.config, &tasks, &cancel, style).await;
    }
    if args.runs == 0 {
        bail!("--runs must be more than 0");
    }
    let efforts = [
        args.reasoning_effort.as_deref(),
        args.plan_effort.as_deref(),
        args.fix_effort.as_deref(),
    ];
    thinking::check(setup.profile, &efforts).await?;

    let mut report = Report {
        label: args.label.clone().unwrap_or(setup.profile_name.to_string()),
        profile: setup.profile_name.to_string(),
        model: setup.profile.model.clone(),
        commit: commit(&evals),
        started: now_secs(),
        results: Vec::new(),
    };
    eprintln!(
        "{}{} tasks × {} runs with {} ({}){}",
        style.dim(),
        tasks.len(),
        args.runs,
        report.profile,
        report.model,
        style.reset()
    );
    let results = evals.join("results");
    let mut path = None;
    'all: for task in &tasks {
        for run in 1..=args.runs {
            let result = run_once(&setup, &args, task, run, &cancel).await?;
            print_result(&result, style);
            report.results.push(result);
            // Saved after every run (the same file each time), so a crash or a
            // closed window loses nothing.
            path = Some(report.save(&results)?);
            if cancel.is_cancelled() {
                eprintln!("Stopped: the results so far are saved.");
                break 'all;
            }
        }
    }

    let Some(path) = path else {
        bail!("no runs were made");
    };
    println!("\n{}", report.summary());
    eprintln!("{}Saved {}{}", style.dim(), path.display(), style.reset());
    if let Some(baseline) = &args.baseline {
        let earlier = Report::load(baseline)?;
        println!("\n{}", report.compare(&earlier));
    }
    Ok(())
}

/// One run of one task: prepare, let the agent work, judge.
async fn run_once(
    setup: &Setup<'_>,
    args: &EvalArgs,
    task: &Task,
    run: u32,
    cancel: &CancellationToken,
) -> Result<RunResult> {
    let config = setup.config;
    let work = work_folder(&task.name, run);
    task.prepare(&work)?;

    let toolbox = Toolbox::new(&work, tool_settings(&config.tools, Build::Eval))?;
    let mut settings = agent_settings(config, setup.profile, args.reasoning_effort.as_deref())?;
    route(&mut settings.router, &args.plan_effort, &args.fix_effort);
    // Alone: only the allowed commands run; everything else is refused.
    settings.approval = Approval::Auto;
    settings.allowed_commands.extend(task.allow.iter().cloned());
    settings.verify_command = task.verify.clone();
    if let Some(steps) = task.max_steps {
        settings.max_steps = steps;
    }
    let agent = Agent::new(client_for(setup.profile)?, toolbox, settings);

    eprint!("{} #{run} ", task.name);
    let (events, mut incoming) = mpsc::unbounded_channel();
    let started = Instant::now();
    let worker = tokio::spawn(agent.run(task.prompt.clone(), events, cancel.clone()));
    let mut tally = Tally::default();
    while let Some(event) = incoming.recv().await {
        tally.note(event);
    }
    // An error (the server went away, say) fails this run, not the whole eval.
    let outcome = match worker.await.context("the agent stopped unexpectedly")? {
        Ok(outcome) => outcome,
        Err(error) => Outcome::Stuck {
            reason: format!("error: {error}"),
        },
    };
    let seconds = started.elapsed().as_secs_f64();
    eprintln!();

    // Judge: the hidden tests, the check, the files that must not change, the answer.
    task.add_hidden(&work)?;
    let (passed, says) = check(config, &work, &task.check, cancel).await?;
    let mut problems = Vec::new();
    if !passed {
        problems.push(format!("check failed: {says}"));
    }
    for file in task.changed(&work) {
        problems.push(format!("{file} was changed"));
    }
    let summary = match &outcome {
        Outcome::Finished { summary } => summary.as_str(),
        _ => "",
    };
    for answer in task.missing_answers(summary) {
        problems.push(format!("the answer doesn't say {answer:?}"));
    }
    if args.keep {
        eprintln!("   kept {}", work.display());
    } else {
        remove(&work).await;
    }

    Ok(RunResult {
        task: task.name.clone(),
        run,
        passed: problems.is_empty(),
        problems,
        outcome: describe(&outcome),
        steps: tally.steps,
        replies: tally.usage.replies,
        prompt_tokens: tally.usage.prompt,
        cached_tokens: tally.usage.cached,
        generated_tokens: tally.usage.generated,
        seconds,
        model_seconds: tally.usage.model_seconds,
        refused: tally.refused,
        reusable_tokens: tally.usage.reusable,
        reused_tokens: tally.usage.reused,
        generation_seconds: tally.usage.generation_seconds,
    })
}

/// Counts what happened, and answers every question the way an absent user
/// would: no, and no answer.
#[derive(Default)]
struct Tally {
    steps: u32,
    refused: u32,
    usage: Usage,
}

impl Tally {
    fn note(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Step { number, .. } => {
                self.steps = number;
                eprint!(".");
            }
            AgentEvent::Usage(stats) => self.usage.add(&stats),
            AgentEvent::ApprovalNeeded { answer, .. } => {
                self.refused += 1;
                let _ = answer.send(false);
            }
            AgentEvent::Question { answer, .. } => {
                let _ = answer.send(String::new());
            }
            AgentEvent::StepLimit { answer, .. } | AgentEvent::FixLimit { answer, .. } => {
                let _ = answer.send(false);
            }
            _ => {}
        }
    }
}

/// Runs the task's check in `work`: passed or not, and if not, why in a line.
async fn check(
    config: &Config,
    work: &Path,
    command: &str,
    cancel: &CancellationToken,
) -> Result<(bool, String)> {
    let toolbox = Toolbox::new(work, tool_settings(&config.tools, Build::Eval))?;
    let call = ToolCall::RunCommand {
        command: command.to_string(),
    };
    Ok(match toolbox.run(&call, cancel).await {
        Ok(output) if output.exit_code == Some(0) => (true, String::new()),
        Ok(output) => {
            let condensed = anvil_agent::condense(command, &output.text, work, 3);
            (false, condensed.headline)
        }
        Err(error) => (false, error.to_string()),
    })
}

/// Without a model: each task's check must fail on the project as given
/// (or the task would be solved already), and pass with its solution.
async fn self_test(
    config: &Config,
    tasks: &[Task],
    cancel: &CancellationToken,
    style: Style,
) -> Result<()> {
    let mut broken = 0;
    for task in tasks {
        let given = work_folder(&task.name, 0);
        task.prepare(&given)?;
        task.add_hidden(&given)?;
        let (given_passes, _) = check(config, &given, &task.check, cancel).await?;

        let solved = work_folder(&task.name, 1);
        task.prepare(&solved)?;
        task.add_solution(&solved)?;
        task.add_hidden(&solved)?;
        let (solved_passes, says) = check(config, &solved, &task.check, cancel).await?;
        let changed = task.changed(&solved);

        let mut wrong = Vec::new();
        // A question's project passes its check as given: its answer is the test.
        if given_passes && task.answer_contains.is_empty() {
            wrong.push("the check passes on the project as given".to_string());
        }
        if !solved_passes {
            wrong.push(format!("the solution fails the check: {says}"));
        }
        if !changed.is_empty() {
            wrong.push(format!("the solution changes {}", changed.join(", ")));
        }
        if wrong.is_empty() {
            println!("✓ {}", task.name);
        } else {
            broken += 1;
            println!(
                "{}✗ {}: {}{}",
                style.bold(),
                task.name,
                wrong.join("; "),
                style.reset()
            );
        }
        for folder in [given, solved] {
            remove(&folder).await;
        }
        if cancel.is_cancelled() {
            bail!("stopped");
        }
    }
    if broken > 0 {
        bail!("{broken} of {} tasks are broken", tasks.len());
    }
    println!("All {} tasks are sound.", tasks.len());
    Ok(())
}

fn print_result(result: &RunResult, style: Style) {
    let (dim, reset) = (style.dim(), style.reset());
    let mark = if result.passed { "✓" } else { "✗" };
    println!(
        "{mark} {} #{}  {dim}{} steps · {} tokens · {:.0} s · {}{reset}",
        result.task,
        result.run,
        result.steps,
        result.prompt_tokens + result.generated_tokens,
        result.seconds,
        result.outcome
    );
    for problem in &result.problems {
        println!("    {problem}");
    }
}

/// "finished", "stuck: ...", for the results file.
fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Finished { .. } => "finished".to_string(),
        Outcome::Unanswered { question } => format!("asked the user: {question}"),
        Outcome::StepLimit { steps } => format!("step limit ({steps})"),
        Outcome::Stuck { reason } => format!("stuck: {reason}"),
        Outcome::Cancelled => "cancelled".to_string(),
    }
}

/// Removes a run's folder. On Windows a folder can't be removed while a
/// program still has it open, and WSL lets go of it a moment after a command
/// ends: so it tries a few times.
async fn remove(folder: &Path) {
    for attempt in 1..=5 {
        match std::fs::remove_dir_all(folder) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if attempt == 5 => {
                tracing::warn!(%error, folder = %folder.display(), "could not remove a run's folder");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(200 * attempt)).await,
        }
    }
}

/// A new, empty folder for one run, in the temp folder.
fn work_folder(task: &str, run: u32) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    std::env::temp_dir()
        .join("anvil-eval")
        .join(format!("{task}-{run}-{nanos}"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Anvil's current commit (short), or "" outside git.
fn commit(evals: &Path) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(evals)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default()
}
