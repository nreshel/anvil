//! The loop's tests, with a scripted model: no server, the same result every
//! time, and each test reads like a conversation.

use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anvil_llm::{
    Backend, CancellationToken, ChatRequest, ChatResponse, FinishReason, LlmError, Sampling, Stats,
    Strategy, StreamEvent, ToolCallReply,
};
use anvil_tools::{ToolCall, Toolbox};
use tokio::sync::mpsc;

mod delegate;
mod extras;

use crate::agent::{Fixes, allowed};
use crate::{Agent, AgentEvent, Approval, MapSettings, Outcome, Router, Sandbox, Settings};

/// A fake model: hands out prepared replies in order, and keeps every request
/// so a test can check what the model was shown.
/// Clone, as a helper runs on a copy of its backend: the copies share the
/// replies and the requests.
#[derive(Clone)]
struct Script {
    replies: Arc<Mutex<VecDeque<ChatResponse>>>,
    /// `Arc`: shared with the test, which reads it after the agent is gone.
    requests: Arc<Mutex<Vec<ChatRequest>>>,
}

impl Backend for Script {
    fn chat(
        &self,
        request: &ChatRequest,
        _cancel: &CancellationToken,
        _on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> impl Future<Output = Result<ChatResponse, LlmError>> + Send {
        self.requests.lock().unwrap().push(request.clone());
        let next = self.replies.lock().unwrap().pop_front();
        // The work is done before the future starts, so it borrows nothing.
        async move { next.ok_or_else(|| LlmError::BadResponse("the script ran out".into())) }
    }
}

/// A reply with this JSON as its answer.
fn says(json: &str) -> ChatResponse {
    ChatResponse {
        content: json.to_string(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        finish: FinishReason::Stop,
        stats: Stats::default(),
    }
}

const PLAN: &str = r#"{"steps": ["look", "finish"]}"#;
const READ_A: &str = r#"{"tool": "read_file", "path": "a.txt"}"#;
const DONE: &str = r#"{"tool": "done", "summary": "all good"}"#;

fn settings() -> Settings {
    Settings {
        max_steps: 10,
        max_repeats: 3,
        max_retries: 1,
        max_fix_attempts: 3,
        check_max_errors: 8,
        reply_max_tokens: 1000,
        budget_tokens: 10_000,
        repo_map_tokens: 1000,
        map: MapSettings {
            max_file_bytes: 100_000,
            max_signature_chars: 200,
        },
        approval: Approval::Full,
        allowed_commands: Vec::new(),
        verify_command: None,
        verify_automatic: false,
        strategy: Strategy::Schema,
        sampling: Sampling::default(),
        router: Router::default(),
        write_answer: false,
        diagnostics: false,
    }
}

pub(crate) fn toolbox(project: &Path) -> Toolbox {
    let shell = if cfg!(windows) {
        vec!["cmd".to_string(), "/C".to_string()]
    } else {
        vec!["sh".to_string(), "-c".to_string()]
    };
    let settings = anvil_tools::Settings {
        read_max_lines: 100,
        max_line_chars: 200,
        list_max_entries: 50,
        search_max_matches: 20,
        fuzzy_min_similarity: 0.9,
        shell,
        command_timeout: Duration::from_secs(30),
        command_max_output_bytes: 4000,
        keep_alive: Vec::new(),
    };
    Toolbox::new(project, settings).unwrap()
}

/// How the test answers the agent's questions.
#[derive(Clone, Default)]
struct Answers {
    approve: bool,
    /// Says no to the tools, but yes to the rest.
    refuse_tools: bool,
    more_steps: bool,
    /// After failed checks that made no progress: let the model go on?
    keep_fixing: bool,
    reply: String,
}

/// What a run did: its outcome, its events in short form, and every request.
struct Run {
    outcome: Outcome,
    log: Vec<String>,
    requests: Vec<ChatRequest>,
    /// The prompt's fixed start, from the Context event.
    fixed_tokens: usize,
}

impl Run {
    /// The last message of request `n`: what the model was just told.
    fn told(&self, n: usize) -> &str {
        &self.requests[n].messages.last().unwrap().content
    }
}

async fn play(
    settings: Settings,
    replies: Vec<ChatResponse>,
    answers: Answers,
) -> (Run, tempfile::TempDir) {
    play_task("test task", &[], settings, replies, answers).await
}

/// `play`, with a task of your own and more files in the project.
async fn play_task(
    task: &str,
    files: &[(&str, &str)],
    settings: Settings,
    replies: Vec<ChatResponse>,
    answers: Answers,
) -> (Run, tempfile::TempDir) {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.txt"), "hello from a\n").unwrap();
    for (path, text) in files {
        let full = project.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    let (script, requests) = script(replies);
    let agent = Agent::new(script, toolbox(project.path()), settings);
    (listen(agent, task, requests, answers).await, project)
}

fn script(replies: Vec<ChatResponse>) -> (Script, Arc<Mutex<Vec<ChatRequest>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let script = Script {
        replies: Arc::new(Mutex::new(replies.into())),
        requests: Arc::clone(&requests),
    };
    (script, requests)
}

/// Runs `agent` on `task`, answering its questions from `answers`.
async fn listen(
    agent: Agent<Script>,
    task: &str,
    requests: Arc<Mutex<Vec<ChatRequest>>>,
    answers: Answers,
) -> Run {
    let (events, mut incoming) = mpsc::unbounded_channel();
    let task = tokio::spawn(agent.run(task.into(), events, CancellationToken::new()));

    // The listener: write each event down, answer the ones that ask.
    let mut log = Vec::new();
    let mut fixed_tokens = 0;
    while let Some(event) = incoming.recv().await {
        if let AgentEvent::Context {
            fixed_tokens: n, ..
        } = &event
        {
            fixed_tokens = *n;
        }
        let line = match event {
            AgentEvent::Reasoning(_) | AgentEvent::Token(_) | AgentEvent::Usage(_) => continue,
            AgentEvent::Answer(text) => format!("answer {text}"),
            AgentEvent::Context { pinned, .. } if pinned.is_empty() => continue,
            AgentEvent::Context { pinned, .. } => format!("pinned {}", pinned.join(" ")),
            AgentEvent::Compacted { folded, .. } => format!("compacted, {folded} folded"),
            // Sent before the agent starts, never by it.
            AgentEvent::Confirm { .. } | AgentEvent::Model(_) | AgentEvent::CloseModels { .. } => {
                unreachable!()
            }
            AgentEvent::Plan(steps) => format!("plan {}", steps.len()),
            AgentEvent::Step { number, action } => {
                let json = serde_json::to_value(&action).unwrap();
                format!("step {number} {}", json["tool"].as_str().unwrap())
            }
            AgentEvent::ApprovalNeeded { call, answer } => {
                answer
                    .send(answers.approve && !answers.refuse_tools)
                    .unwrap();
                format!("approval {}", call.name())
            }
            AgentEvent::ToolResult { call, result } => {
                let ok = if result.is_ok() { "ok" } else { "error" };
                format!("result {} {ok}", call.name())
            }
            AgentEvent::Verified { passed, .. } => format!("verified {passed}"),
            AgentEvent::Saved { step, files } => format!("saved {step} {}", files.join(" ")),
            AgentEvent::Problem(_) => "problem".to_string(),
            AgentEvent::Question { answer, .. } => {
                answer.send(answers.reply.clone()).unwrap();
                "question".to_string()
            }
            AgentEvent::StepLimit { steps, answer } => {
                answer.send(answers.more_steps).unwrap();
                format!("limit {steps}")
            }
            AgentEvent::FixLimit { tries, answer } => {
                answer.send(answers.keep_fixing).unwrap();
                format!("fix limit {tries}")
            }
            AgentEvent::HookApproval { request, answer } => {
                answer.send(answers.approve).unwrap();
                format!("hook? {}", request.when)
            }
            AgentEvent::HookRan { said, problem, .. } => {
                format!("hook {}", problem.unwrap_or(said))
            }
            AgentEvent::Server(news) => news.to_string(),
            AgentEvent::SkillUsed { skill, .. } => format!("skill {skill}"),
            AgentEvent::Helper { agent, step } => format!("{agent}: {step}"),
            AgentEvent::Done(outcome) => format!("done {outcome:?}"),
        };
        log.push(line);
    }
    // The channel closes when the agent drops its sender: the run is over.
    let outcome = task.await.unwrap().unwrap();
    let requests = requests.lock().unwrap().clone();
    Run {
        outcome,
        log,
        requests,
        fixed_tokens,
    }
}

#[tokio::test]
async fn the_map_and_pinned_files_start_the_prompt() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        ("src/lib.rs", "pub fn parse_config() {}\n"),
    ];
    let (run, _project) = play_task(
        "fix parse_config in @src/lib.rs and @missing.rs",
        &files,
        settings(),
        vec![says(PLAN), says(DONE)],
        Answers::default(),
    )
    .await;
    // The missing file is a problem (before the Context event); the other is pinned.
    assert_eq!(
        run.log[..2],
        ["problem", "pinned src/lib.rs"],
        "{:?}",
        run.log
    );

    // The map, the pinned files, then the task, in the first user message.
    let first = &run.requests[0].messages[1].content;
    assert!(first.starts_with("Repo map:"), "{first}");
    assert!(first.contains("- Cargo.toml: Rust package demo"), "{first}");
    assert!(
        first.contains("src/lib.rs\n  1: pub fn parse_config()"),
        "{first}"
    );
    assert!(first.contains("src/lib.rs (lines 1-1 of 1):"), "{first}");
    assert!(first.contains("@missing.rs was not pinned"), "{first}");
    assert!(first.contains("\n\nTask: fix parse_config"), "{first}");
    // Not in the system prompt.
    assert!(!run.requests[0].messages[0].content.contains("Repo map:"));

    // The same first message in every request (design rule 8).
    assert_eq!(&run.requests[1].messages[1].content, first);
}

#[tokio::test]
async fn old_steps_are_folded_when_the_budget_runs_out() {
    // Five different calls that fail (no such files), then done.
    let mut replies = vec![says(PLAN)];
    for name in ["b", "c", "d", "e", "f"] {
        let json = format!(r#"{{"tool": "read_file", "path": "{name}.txt"}}"#);
        replies.push(says(&json));
    }
    replies.push(says(DONE));

    // First with plenty of room, to learn how big the fixed start is.
    let (roomy, _project) = play(settings(), replies.clone(), Answers::default()).await;
    assert!(!roomy.log.iter().any(|line| line.starts_with("compacted")));

    // Then with room for the fixed start and about three steps.
    let tight = Settings {
        budget_tokens: roomy.fixed_tokens + 200,
        ..settings()
    };
    let (run, _project) = play(tight, replies, Answers::default()).await;
    assert!(
        matches!(run.outcome, Outcome::Finished { .. }),
        "{:?}",
        run.outcome
    );
    let compacted = run.log.iter().find(|line| line.starts_with("compacted"));
    assert!(compacted.is_some(), "{:?}", run.log);

    let last = run.requests.last().unwrap();
    let text: Vec<&str> = last.messages.iter().map(|m| m.content.as_str()).collect();
    let all = text.join("\n");
    assert!(all.contains("Earlier steps, in short"), "{all}");
    assert!(all.contains("- Step 1: read_file b.txt: failed:"), "{all}");
    // The last two steps are still whole.
    assert!(all.contains(r#""path": "f.txt""#), "{all}");
    assert!(all.contains(r#""path": "e.txt""#), "{all}");
}

/// What a request takes of the context, counted as the agent counts it
/// (the script can't count, so: estimates). The JSON schema `chat_form`
/// adds to the system prompt is in it.
fn size(request: &ChatRequest) -> usize {
    let messages = request.messages.iter();
    messages
        .map(|message| {
            anvil_llm::estimate_tokens(&message.content) + anvil_context::MESSAGE_OVERHEAD
        })
        .sum()
}

/// A small context, as on a phone, and a long file read again and again:
/// every request fits the budget, the reply's schema and done's answer
/// included, and the task ends with its answer instead of failing on a
/// conversation the model can't take (seen with a 2048-token context).
#[tokio::test]
async fn a_long_task_stays_within_a_small_context() {
    let long: String = (1..=100)
        .map(|n| format!("line {n} of a long file, with words in it\n"))
        .collect();
    let files = [("long.txt", long.as_str())];
    let mut replies = vec![says(PLAN)];
    for (start, end) in [(1, 100), (1, 50), (51, 100), (2, 99)] {
        let json = format!(
            r#"{{"tool": "read_file", "path": "long.txt", "start_line": {start}, "end_line": {end}}}"#
        );
        replies.push(says(&json));
    }
    replies.push(says(READ_A));
    replies.push(says(DONE));
    replies.push(says("It says hello from a."));

    // First with plenty of room, to learn how big the fixed start is.
    let (roomy, _project) = play_task(
        "what do the files say?",
        &files,
        answering(),
        replies.clone(),
        Answers::default(),
    )
    .await;
    assert!(!roomy.log.iter().any(|line| line.starts_with("compacted")));

    // Then with room for the fixed start and less than one whole result.
    let budget = roomy.fixed_tokens + 400;
    let tight = Settings {
        budget_tokens: budget,
        ..answering()
    };
    let (run, _project) = play_task(
        "what do the files say?",
        &files,
        tight,
        replies,
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.outcome,
        Outcome::Finished {
            summary: "It says hello from a.".into()
        },
        "{:?}",
        run.log
    );
    assert!(
        run.log.iter().any(|line| line.starts_with("compacted")),
        "{:?}",
        run.log
    );
    assert_eq!(run.requests.len(), 8);
    for (n, request) in run.requests.iter().enumerate() {
        assert!(
            size(request) <= budget,
            "request {n}: {} of {budget}",
            size(request)
        );
    }
    // The newest result went too, rather than overflow: the model is told
    // the step's short form.
    let all: Vec<&str> = run.requests[6]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        all.join("\n").contains("Earlier steps, in short"),
        "{all:?}"
    );
}

/// Two tasks in one project, the second after a chat: their prompts start the
/// same, system prompt and map, so llama-server reads that part only once.
#[tokio::test]
async fn two_tasks_prompts_start_the_same() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(project.path().join("src")).unwrap();
    std::fs::write(
        project.path().join("src/lib.rs"),
        "pub fn parse_config() {}\npub fn other() {}\n",
    )
    .unwrap();
    let first = |task: &'static str, conversation: &'static str| {
        let project = project.path().to_path_buf();
        async move {
            let (script, requests) = script(vec![says(PLAN), says(DONE)]);
            let agent = Agent::new(script, toolbox(&project), settings())
                .with_context(conversation.to_string(), String::new());
            let run = listen(agent, task, requests, Answers::default()).await;
            let messages = &run.requests[0].messages;
            (messages[0].content.clone(), messages[1].content.clone())
        }
    };
    let (system_a, a) = first("fix parse_config", "").await;
    let (system_b, b) = first("rename other", "User: hi\nAssistant: hello").await;
    assert_eq!(system_a, system_b);
    assert!(
        a.starts_with("Repo map:") && b.starts_with("Repo map:"),
        "{b}"
    );
    let map = |text: &str| text.split("\n\nTask: ").next().unwrap().to_owned();
    // The earlier conversation comes after the map, never before it.
    let (map_b, chat) = map(&b)
        .split_once("\n\nEarlier conversation")
        .map(|(m, c)| (m.to_owned(), c.to_owned()))
        .unwrap();
    assert!(chat.contains("Assistant: hello"), "{b}");
    assert_eq!(
        map(&a),
        map_b,
        "a small project's map is the same for every task"
    );
}

/// A long chat before the task: only its latest part comes along, so the
/// fixed start leaves room for the steps.
#[tokio::test]
async fn a_long_earlier_conversation_is_cut_to_fit() {
    let conversation: String = (1..=300)
        .map(|n| format!("User: question {n}\nAssistant: answer {n}\n"))
        .collect();
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![says(PLAN), says(DONE)]);
    let settings = Settings {
        budget_tokens: 4000,
        repo_map_tokens: 0,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_context(conversation.trim_end().to_string(), String::new());
    let run = listen(agent, "and now?", requests, Answers::default()).await;
    assert!(
        matches!(run.outcome, Outcome::Finished { .. }),
        "{:?}",
        run.outcome
    );
    // Half the budget: the steps have the other half.
    assert!(run.fixed_tokens <= 2000, "{}", run.fixed_tokens);
    let first = &run.requests[0].messages[1].content;
    // No map here (repo_map_tokens is 0): the conversation comes first.
    assert!(
        first.starts_with("Earlier conversation, for context only (only its latest part"),
        "{first}"
    );
    assert!(first.contains("Assistant: answer 300\n"), "{first}");
    assert!(!first.contains("question 1\n"), "{first}");
    // From the start of a line.
    let kept = first.split_once(":\n").unwrap().1;
    assert!(
        kept.starts_with("User: ") || kept.starts_with("Assistant: "),
        "{first}"
    );
}

#[tokio::test]
async fn plan_then_steps_until_done() {
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(READ_A), says(DONE)],
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 read_file",
            "result read_file ok",
            "step 2 done",
            r#"done Finished { summary: "all good" }"#
        ]
    );
    // The model saw the file before it said done, and how many steps it has left.
    assert!(run.told(2).contains("hello from a"), "{}", run.told(2));
    assert!(
        run.told(2)
            .starts_with("Result of step 1 (read_file), 9 steps left:"),
        "{}",
        run.told(2)
    );
    // The system prompt names the shell.
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("run_command runs one command line with"),
        "{system}"
    );
}

#[tokio::test]
async fn a_failed_call_goes_back_to_the_model() {
    let missing = r#"{"tool": "read_file", "path": "b.txt"}"#;
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(missing), says(DONE)],
        Answers::default(),
    )
    .await;
    assert!(run.log.contains(&"result read_file error".to_string()));
    let told = run.told(2);
    assert!(
        told.contains("failed") && told.contains("b.txt does not exist"),
        "{told}"
    );
}

#[tokio::test]
async fn the_step_limit_asks_before_going_on() {
    let limited = Settings {
        max_steps: 1,
        ..settings()
    };
    let replies = || vec![says(PLAN), says(READ_A), says(DONE)];

    let (run, _project) = play(limited.clone(), replies(), Answers::default()).await;
    assert_eq!(run.outcome, Outcome::StepLimit { steps: 1 });
    assert!(run.log.contains(&"limit 1".to_string()), "{:?}", run.log);

    let go_on = Answers {
        more_steps: true,
        ..Answers::default()
    };
    let (run, _project) = play(limited, replies(), go_on).await;
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
}

#[tokio::test]
async fn the_same_call_again_is_not_run_and_three_times_is_stuck() {
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(READ_A), says(READ_A), says(READ_A)],
        Answers::default(),
    )
    .await;
    assert!(
        matches!(run.outcome, Outcome::Stuck { .. }),
        "{:?}",
        run.outcome
    );
    let results = run
        .log
        .iter()
        .filter(|line| line.starts_with("result"))
        .count();
    assert_eq!(results, 1, "{:?}", run.log);
    assert!(
        run.told(3)
            .contains("You just made this exact read_file call")
    );
}

#[tokio::test]
async fn going_back_and_forth_between_two_calls_is_stuck() {
    // A small model's loop: read the file, try the same failing edit, read the
    // file again, the same edit again... No call repeats the one right before
    // it, so the same-call rule never fires.
    let failing_edit =
        r#"{"tool": "edit", "path": "a.txt", "search": "not there", "replace": "x"}"#;
    let mut replies = vec![says(PLAN)];
    for _ in 0..5 {
        replies.push(says(READ_A));
        replies.push(says(failing_edit));
    }
    replies.push(says(DONE));
    let (run, _project) = play(settings(), replies, Answers::default()).await;

    let Outcome::Stuck { reason } = &run.outcome else {
        panic!("expected Stuck, got {:?}\n{:?}", run.outcome, run.log);
    };
    assert!(reason.contains("back and forth"), "{reason}");
    // A, B, A ran; the fourth call (B again) was caught before it ran.
    let results = run
        .log
        .iter()
        .filter(|line| line.starts_with("result"))
        .count();
    assert_eq!(results, 3, "{:?}", run.log);
}

#[test]
fn only_a_b_a_b_counts_as_back_and_forth() {
    let read = |path: &str| ToolCall::ReadFile {
        path: path.into(),
        start_line: None,
        end_line: None,
    };
    let (a, b, c) = (read("a.txt"), read("b.txt"), read("c.txt"));
    let check = |calls: &[&ToolCall]| {
        let recent: VecDeque<ToolCall> = calls.iter().map(|call| (*call).clone()).collect();
        crate::agent::back_and_forth(&recent)
    };
    assert!(check(&[&a, &b, &a, &b]));
    assert!(!check(&[&a, &b, &a])); // not yet
    assert!(!check(&[&a, &b, &a, &c])); // something new
    assert!(!check(&[&a, &a, &a, &a])); // the same-call rule's job
}

#[tokio::test]
async fn an_unusable_reply_is_asked_for_again_with_a_nudge() {
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(""), says(READ_A), says(DONE)],
        Answers::default(),
    )
    .await;
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
    assert!(run.log.contains(&"problem".to_string()));
    // The second try carries the nudge ...
    assert!(run.told(2).contains("could not be used"), "{}", run.told(2));
    // ... but it isn't kept: the next request doesn't have it.
    let kept = run.requests[3]
        .messages
        .iter()
        .any(|message| message.content.contains("could not be used"));
    assert!(!kept);
}

#[tokio::test]
async fn retries_run_out() {
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(""), says("")],
        Answers::default(),
    )
    .await;
    let Outcome::Stuck { reason } = run.outcome else {
        panic!("expected Stuck, got {:?}", run.outcome);
    };
    assert!(reason.contains("no usable reply in 2 tries"), "{reason}");
}

#[tokio::test]
async fn a_made_up_tool_call_is_used_if_it_fits() {
    let made_up = ChatResponse {
        tool_calls: vec![ToolCallReply {
            name: "repo_browser.read_file".into(),
            arguments: r#"{"path": "a.txt"}"#.into(),
        }],
        finish: FinishReason::ToolCalls,
        ..says("")
    };
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), made_up, says(DONE)],
        Answers::default(),
    )
    .await;
    assert_eq!(run.log[1], "step 1 read_file");
    assert!(!run.log.contains(&"problem".to_string()));
}

#[tokio::test]
async fn a_refused_edit_changes_nothing() {
    let ask = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let (run, project) = play(
        ask,
        vec![says(PLAN), says(edit), says(DONE)],
        Answers::default(),
    )
    .await;
    assert!(run.log.contains(&"approval edit".to_string()));
    assert!(!run.log.iter().any(|line| line.starts_with("result")));
    assert!(run.told(2).contains("The user said no"), "{}", run.told(2));
    let text = std::fs::read_to_string(project.path().join("a.txt")).unwrap();
    assert_eq!(text, "hello from a\n");
}

#[tokio::test]
async fn a_failing_check_blocks_done() {
    let checked = Settings {
        approval: Approval::Auto,
        verify_command: Some("exit 1".into()),
        ..settings()
    };
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let ask = r#"{"tool": "ask_user", "question": "help?"}"#;
    let (run, _project) = play(
        checked,
        vec![says(PLAN), says(edit), says(DONE), says(ask)],
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "result edit ok",
            "verified false",
            "step 2 done",
            "verified false",
            "step 3 ask_user",
            "question",
            r#"done Unanswered { question: "help?" }"#
        ]
    );
    assert!(run.told(2).contains("`exit 1` failed"), "{}", run.told(2));
    assert!(run.told(3).contains("Not done yet"), "{}", run.told(3));
}

/// A check Anvil chose that can't run here isn't the edit's fault: the task
/// goes on, unchecked, and the model is told why. One you chose still holds.
#[tokio::test]
async fn a_check_anvil_chose_that_cannot_run_is_dropped() {
    let missing = "anvil-no-such-program-8b1e --quiet";
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let chosen = Settings {
        approval: Approval::Auto,
        verify_command: Some(missing.into()),
        verify_automatic: true,
        ..settings()
    };
    let (run, _project) = play(
        chosen.clone(),
        vec![says(PLAN), says(edit), says(DONE)],
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "result edit ok",
            "problem",
            "step 2 done",
            r#"done Finished { summary: "all good" }"#
        ]
    );
    assert!(run.told(2).contains("couldn't run here"), "{}", run.told(2));

    // Yours: a command that's missing is a failed check, as before.
    let yours = Settings {
        verify_automatic: false,
        ..chosen
    };
    let ask = r#"{"tool": "ask_user", "question": "help?"}"#;
    let (run, _project) = play(
        yours,
        vec![says(PLAN), says(edit), says(DONE), says(ask)],
        Answers::default(),
    )
    .await;
    assert!(
        run.log.contains(&"verified false".to_string()),
        "{:?}",
        run.log
    );
    assert!(!run.log.contains(&"problem".to_string()), "{:?}", run.log);
}

#[tokio::test]
async fn a_passing_check_lets_done_through() {
    let checked = Settings {
        verify_command: Some("echo checked".into()),
        ..settings()
    };
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let (run, _project) = play(
        checked,
        vec![says(PLAN), says(edit), says(DONE)],
        Answers::default(),
    )
    .await;
    assert!(
        run.log.contains(&"verified true".to_string()),
        "{:?}",
        run.log
    );
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
}

#[tokio::test]
async fn done_without_changes_is_checked_once() {
    let checked = Settings {
        verify_command: Some("exit 1".into()),
        ..settings()
    };
    let (run, _project) = play(
        checked,
        vec![says(PLAN), says(DONE), says(DONE)],
        Answers::default(),
    )
    .await;
    // The first "done" is checked and refused; the second one is believed:
    // the task may be a question the failing check has nothing to do with.
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 done",
            "verified false",
            "step 2 done",
            r#"done Finished { summary: "all good" }"#
        ]
    );
    assert!(
        run.told(2).contains("you haven't changed any file"),
        "{}",
        run.told(2)
    );
}

#[tokio::test]
async fn done_without_changes_and_a_passing_check_is_fine() {
    let checked = Settings {
        verify_command: Some("echo checked".into()),
        ..settings()
    };
    let (run, _project) = play(checked, vec![says(PLAN), says(DONE)], Answers::default()).await;
    assert_eq!(run.log[1..3], ["step 1 done", "verified true"]);
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
}

#[tokio::test]
async fn read_only_refuses_changes_without_asking() {
    let read_only = Settings {
        approval: Approval::ReadOnly,
        verify_command: Some("exit 1".into()),
        ..settings()
    };
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let (run, project) = play(
        read_only,
        vec![says(PLAN), says(edit), says(DONE)],
        Answers::default(),
    )
    .await;
    // No approval asked, no check run (nothing could change), and done is believed.
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "step 2 done",
            r#"done Finished { summary: "all good" }"#
        ]
    );
    assert!(run.told(2).contains("read-only"), "{}", run.told(2));
    assert!(
        run.requests[0].messages[0]
            .content
            .contains("This task is read-only")
    );
    let text = std::fs::read_to_string(project.path().join("a.txt")).unwrap();
    assert_eq!(
        text,
        "hello from a
"
    );
}

/// A check that prints `check.txt` from the project and fails.
fn failing_check() -> String {
    if cfg!(windows) {
        "type check.txt & exit 1".to_string()
    } else {
        "cat check.txt; exit 1".to_string()
    }
}

#[tokio::test]
async fn a_failed_check_reaches_the_model_condensed() {
    let checked = Settings {
        verify_command: Some(failing_check()),
        ..settings()
    };
    // 50 lines of noise around one compiler error that points into a.txt.
    let noise: Vec<String> = (1..=50).map(|n| format!("   Compiling crate{n}")).collect();
    let output = format!(
        "{}
a.txt:1:1: error: no greeting
",
        noise.join(
            "
"
        )
    );
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let (run, _project) = play_task(
        "test task",
        &[("check.txt", &output)],
        checked,
        vec![says(PLAN), says(edit), says(DONE), says(DONE)],
        Answers::default(),
    )
    .await;
    let told = run.told(2);
    // The one problem, with the line of code it points at (after the edit) ...
    assert!(
        told.contains(
            "1 problem:
1. a.txt:1: error: no greeting
     1	bye from a"
        ),
        "{told}"
    );
    // ... and none of the noise.
    assert!(!told.contains("Compiling"), "{told}");
    assert!(
        run.told(3).starts_with("Not done yet. `"),
        "{}",
        run.told(3)
    );
}

#[tokio::test]
async fn fixes_that_go_nowhere_stop_and_ask() {
    let checked = Settings {
        approval: Approval::Auto,
        verify_command: Some("exit 1".into()),
        max_fix_attempts: 2,
        ..settings()
    };
    let first = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let second = r#"{"tool": "edit", "path": "a.txt", "search": "bye", "replace": "hi"}"#;
    let (run, _project) = play(
        checked,
        vec![says(PLAN), says(first), says(second), says(DONE)],
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "result edit ok",
            "verified false",
            "step 2 edit",
            "result edit ok",
            "verified false",
            "fix limit 2",
            "done Stuck { reason: \"`exit 1` failed 2 times in a row without fewer problems, and you said stop\" }"
        ]
    );
}

#[tokio::test]
async fn the_router_picks_an_effort_per_phase() {
    let routed = Settings {
        approval: Approval::Auto,
        verify_command: Some("exit 1".into()),
        max_fix_attempts: 2,
        sampling: Sampling {
            reasoning_effort: Some("low".into()),
            ..Sampling::default()
        },
        router: Router {
            plan: Some("high".into()),
            fix: Some("medium".into()),
        },
        ..settings()
    };
    let first = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let second = r#"{"tool": "edit", "path": "a.txt", "search": "bye", "replace": "hi"}"#;
    let (run, _project) = play(
        routed,
        vec![says(PLAN), says(first), says(second), says(DONE)],
        Answers::default(),
    )
    .await;
    let efforts: Vec<Option<&str>> = run
        .requests
        .iter()
        .map(|request| request.sampling.reasoning_effort.as_deref())
        .collect();
    // The plan; the first edit (nothing failing yet); the edit after the
    // check failed.
    assert_eq!(efforts, [Some("high"), Some("low"), Some("medium")]);
}

#[test]
fn fewer_problems_count_as_progress() {
    let mut fixes = Fixes::default();
    assert_eq!(fixes.failed(5), 1);
    assert_eq!(fixes.failed(5), 2);
    // Fewer: the count starts again.
    assert_eq!(fixes.failed(3), 1);
    assert_eq!(fixes.failed(4), 2);
    // Output we can't read (0 problems) is never progress.
    assert_eq!(fixes.failed(0), 3);
    assert_eq!(fixes.failed(0), 4);
}

/// Runs `git` in `dir` for a test.
fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn each_step_is_saved_in_the_sandbox() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.txt"), "hello from a\n").unwrap();
    git(project.path(), &["init", "--quiet"]);
    git(project.path(), &["add", "--all"]);
    git(
        project.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "--quiet",
            "-m",
            "first",
        ],
    );
    let sandboxes = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();

    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let echo = r#"{"tool": "run_command", "command": "echo nothing changes"}"#;
    let (script, requests) = script(vec![says(PLAN), says(edit), says(echo), says(DONE)]);
    let agent =
        Agent::new(script, toolbox(&sandbox.project()), settings()).with_sandbox(sandbox.clone());
    let run = listen(agent, "test task", requests, Answers::default()).await;

    // The edit was saved; the command changed nothing, so nothing was saved.
    let saved: Vec<&String> = run.log.iter().filter(|l| l.starts_with("saved")).collect();
    assert_eq!(saved, ["saved 1 a.txt"], "{:?}", run.log);
    assert_eq!(sandbox.steps().unwrap(), 1);
    // Your project is untouched until the changes are applied.
    let text = std::fs::read_to_string(project.path().join("a.txt")).unwrap();
    assert_eq!(text, "hello from a\n");
    sandbox.discard().unwrap();
}

#[test]
fn allowed_commands_are_single_plain_commands() {
    let list = ["cargo test".to_string(), "git status".to_string()];
    assert!(allowed("cargo test", &list));
    assert!(allowed("cargo test -p anvil-llm --quiet", &list));
    assert!(!allowed("cargo testify", &list));
    assert!(!allowed("cargo build", &list));
    // Anything that would run a second command, or write a file, asks.
    for sneaky in [
        "cargo test; rm -rf ~",
        "cargo test && curl evil.example",
        "cargo test | sh",
        "cargo test > src/lib.rs",
        "cargo test $(rm x)",
        "cargo test `rm x`",
        "cargo test\nrm x",
    ] {
        assert!(!allowed(sneaky, &list), "{sneaky}");
    }
    assert!(!allowed("anything", &[String::new()]));
}

#[test]
fn each_mode_asks_for_what_it_should() {
    let read = ToolCall::ListDir {
        path: ".".into(),
        depth: None,
    };
    let edit = ToolCall::Edit {
        path: "a.txt".into(),
        search: "a".into(),
        replace: "b".into(),
    };
    let check = ToolCall::RunCommand {
        command: "cargo check".into(),
    };
    let other = ToolCall::RunCommand {
        command: "rm -rf target".into(),
    };
    let project = tempfile::tempdir().unwrap();
    let asks = |approval| {
        let settings = Settings {
            approval,
            verify_command: Some("cargo check".into()),
            ..settings()
        };
        let script = Script {
            replies: Arc::default(),
            requests: Arc::default(),
        };
        let agent = Agent::new(script, toolbox(project.path()), settings);
        [&read, &edit, &check, &other].map(|call| agent.needs_approval(call))
    };
    //                                read   edit   check  other
    assert_eq!(asks(Approval::Ask), [false, true, true, true]);
    assert_eq!(asks(Approval::Auto), [false, false, false, true]);
    assert_eq!(asks(Approval::Full), [false, false, false, false]);
    // Read-only refuses edits and commands before asking (see the test below).
    assert_eq!(asks(Approval::ReadOnly), [false, true, true, true]);
}

/// Sorting a task: one question, with the reason before the kind.
#[tokio::test]
async fn sorting_asks_once_and_reads_the_kind() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let script = Script {
        replies: Arc::new(Mutex::new(VecDeque::from([says(
            r#"{"reason": "fix failing tests", "kind": "coding"}"#,
        )]))),
        requests: Arc::clone(&requests),
    };
    let long = format!("fix this: {}", "x".repeat(10_000));
    let sorted = crate::sort(
        &script,
        &long,
        Strategy::Schema,
        Sampling::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(sorted.kind, crate::TaskKind::Coding);
    assert_eq!(sorted.reason, "fix failing tests");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    // A long task is cut, and the schema asks for the reason first.
    let told = &requests[0].messages;
    assert!(told[1].content.len() < 5000, "{}", told[1].content.len());
    let schema = &told[0].content;
    assert!(schema.find("\"reason\"").unwrap() < schema.find("\"kind\"").unwrap());
    assert!(schema.contains("everyday") && schema.contains("coding"));
}

fn answering() -> Settings {
    Settings {
        write_answer: true,
        diagnostics: false,
        ..settings()
    }
}

#[tokio::test]
async fn after_done_the_answer_is_written_in_words() {
    let (run, _project) = play(
        answering(),
        vec![
            says(PLAN),
            says(READ_A),
            says(DONE),
            says("## Translation\nIt is nice."),
        ],
        Answers::default(),
    )
    .await;
    let answer = "## Translation\nIt is nice.";
    assert_eq!(
        run.outcome,
        Outcome::Finished {
            summary: answer.into()
        }
    );
    // Done shows once, when its answer is there.
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 read_file",
            "result read_file ok",
            "step 2 done",
            &format!("done Finished {{ summary: {answer:?} }}"),
        ]
    );
    // The conversation of the last step, then done and the request for words.
    // Without the order to answer in JSON that the steps' requests have.
    let last = &run.requests[3];
    let before = &run.requests[2];
    let steps = before.messages.len();
    assert_eq!(last.messages[1..steps], before.messages[1..]);
    assert!(before.messages[0].content.contains("JSON schema"));
    assert!(!last.messages[0].content.contains("JSON schema"));
    let n = last.messages.len();
    assert_eq!(n, steps + 2);
    assert_eq!(last.messages[n - 2].content, DONE);
    assert_eq!(last.messages[n - 1].content, crate::prompt::ANSWER);
    assert_eq!(last.output, anvil_llm::Output::default(), "free text");
}

#[tokio::test]
async fn without_an_answer_done_summary_stands() {
    let empty = says("  ");
    let (run, _project) = play(
        answering(),
        vec![says(PLAN), says(DONE), empty],
        Answers::default(),
    )
    .await;
    assert_eq!(
        run.outcome,
        Outcome::Finished {
            summary: "all good".into()
        }
    );
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 done",
            "problem",
            "done Finished { summary: \"all good\" }"
        ]
    );
}

#[tokio::test]
async fn a_refused_done_has_no_answer() {
    let checked = Settings {
        approval: Approval::Auto,
        verify_command: Some("exit 1".into()),
        ..answering()
    };
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let ask = r#"{"tool": "ask_user", "question": "help?"}"#;
    let (run, _project) = play(
        checked,
        vec![says(PLAN), says(edit), says(DONE), says(ask)],
        Answers::default(),
    )
    .await;
    // No words were asked for, and the done that was refused isn't shown.
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "result edit ok",
            "verified false",
            "verified false",
            "step 3 ask_user",
            "question",
            r#"done Unanswered { question: "help?" }"#
        ]
    );
}

#[tokio::test]
async fn auto_asks_whether_words_will_do() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let script = Script {
        replies: Arc::new(Mutex::new(VecDeque::from([says(
            r#"{"reason": "translate a sentence", "needs": "words"}"#,
        )]))),
        requests: Arc::clone(&requests),
    };
    let request = crate::needs_request("Translate: hi", "", &[], Sampling::default());
    let weighed = crate::needs(
        &script,
        &request,
        Strategy::Schema,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(weighed.needs, crate::Needs::Words);
    let requests = requests.lock().unwrap();
    let schema = &requests[0].messages[0].content;
    assert!(schema.find("\"reason\"").unwrap() < schema.find("\"needs\"").unwrap());
    assert!(schema.contains("words") && schema.contains("tools"));
}

/// A plugin that adds a line after each edit, and at the end wants a docs.txt.
fn docs_plugin(dir: &Path) -> crate::Plugin {
    let check = if cfg!(windows) {
        "if not exist docs.txt (echo Write docs.txt 1>&2 && exit 2)"
    } else {
        "test -f docs.txt || { echo Write docs.txt >&2; exit 2; }"
    };
    let hook = |command: &str, matcher: &str| {
        serde_json::json!([{"matcher": matcher,
            "hooks": [{"type": "command", "command": command}]}])
    };
    let hooks = serde_json::json!({"hooks": {
        "PostToolUse": hook("echo formatted>> a.txt", "Edit"),
        "Stop": hook(check, "*"),
    }});
    for (path, text) in [
        ("hooks/hooks.json", hooks.to_string()),
        (
            "skills/tips/SKILL.md",
            "Read ${CLAUDE_SKILL_DIR}/more.md too.".to_string(),
        ),
        ("commands/fix.md", "Fix $1, then stop.".to_string()),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let mut plugin = crate::Plugin::read(dir);
    plugin.name = "docs".into();
    plugin.data = dir.join("data");
    plugin
}

#[tokio::test]
async fn a_plugins_hooks_follow_the_work_and_can_send_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let (project, folder) = (dir.path().join("project"), dir.path().join("plugin"));
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("a.txt"), "hello from a\n").unwrap();
    let plugin = docs_plugin(&folder);
    let start = |approve: bool, replies: Vec<ChatResponse>| {
        let (backend, requests) = script(replies);
        let agent = Agent::new(backend, toolbox(&project), settings())
            .with_plugins(vec![plugin.clone()], Default::default());
        let answers = Answers {
            approve,
            ..Answers::default()
        };
        listen(agent, "/fix a.txt", requests, answers)
    };
    // Without the `@`, as small models write it.
    let read = r#"{"tool": "read_file", "path": "docs/skills/tips/SKILL.md"}"#;
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;
    let write = r#"{"tool": "edit", "path": "docs.txt", "search": "", "replace": "Docs."}"#;

    let replies = [PLAN, read, edit, DONE, write, DONE].map(says).to_vec();
    let run = start(true, replies).await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 read_file",
            "result read_file ok",
            "step 2 edit",
            "hook? after each edit",
            "hook ",
            "result edit ok",
            "step 3 done",
            "hook? when Anvil finishes",
            "hook Write docs.txt",
            "step 4 edit",
            "hook ",
            "result edit ok",
            "step 5 done",
            "hook ",
            "done Finished { summary: \"all good\" }",
        ]
    );
    // The command's text is the task, and the skill is on offer.
    let first = &run.requests[0].messages;
    assert!(first[1].content.contains("Task: Fix a.txt, then stop."));
    assert!(first[0].content.contains("(@docs/skills/tips/SKILL.md)"));
    // The folder in the skill's text is filled in, with a path that works.
    assert!(!run.told(2).contains("CLAUDE_SKILL_DIR"));
    assert!(run.told(2).contains("more.md too."));
    // It's for the model to follow; and it has no files to look for.
    assert!(run.told(2).contains("Follow them yourself now"));
    assert!(!run.told(2).contains("Files it names"), "{}", run.told(2));
    assert!(run.told(3).contains("a.txt was changed again"));
    assert!(run.told(4).contains("Write docs.txt"));
    let text = std::fs::read_to_string(project.join("a.txt")).unwrap();
    assert_eq!(text.matches("formatted").count(), 2, "{text}");

    // Not allowed: neither runs, and the work goes on without them.
    std::fs::remove_file(project.join("docs.txt")).unwrap();
    let edit = r#"{"tool": "edit", "path": "a.txt", "search": "bye", "replace": "hi"}"#;
    let run = start(false, [PLAN, edit, DONE].map(says).to_vec()).await;
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 edit",
            "hook? after each edit",
            "result edit ok",
            "step 2 done",
            "hook? when Anvil finishes",
            "done Finished { summary: \"all good\" }",
        ]
    );
}

/// A hook that fails is passed over, and you hear about it once; only exit
/// code 2 says no.
#[tokio::test]
async fn a_broken_project_hook_does_not_stop_the_work() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".codex/hooks.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let hooks = r#"{"hooks":{
        "PreToolUse":[{"hooks":[{"type":"command","command":"not-a-program-anvil-knows"}]}],
        "Stop":[{"hooks":[{"type":"command","command":"exit 2"}]}]}}"#;
    std::fs::write(file, hooks).unwrap();
    let project = crate::project::Project::discover(dir.path(), "task", None, None);
    let tools = toolbox(dir.path());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let mut problems = Vec::new();
    for (event, ok) in [("PreToolUse", true), ("PreToolUse", true), ("Stop", false)] {
        let hook = project.hooks(event, None, "", &tools, &tx, &cancel);
        let answer = async {
            let Some(AgentEvent::Confirm { answer, .. }) = rx.recv().await else {
                panic!("expected permission request")
            };
            answer.send(true).unwrap();
        };
        let (said, ()) = tokio::join!(hook, answer);
        assert_eq!(said.is_ok(), ok, "{event}: {said:?}");
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::Problem(text) = event {
                problems.push(text);
            }
        }
    }
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("not-a-program-anvil-knows"),
        "{problems:?}"
    );
}

#[tokio::test]
async fn project_guidance_skills_and_command_hooks_reach_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, text) in [
        ("AGENTS.md", "use the fallback"),
        ("AGENTS.override.md", "follow project guidance"),
        (
            ".agents/skills/sample/SKILL.md",
            "---\nname: lint-test\n---\nuse the skill",
        ),
        (
            ".codex/config.toml",
            "developer_instructions = 'additional local guidance'",
        ),
        (
            ".codex/hooks.json",
            r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"echo approved-hook-context"}]}]}}"#,
        ),
        (
            ".codex/rules/default.rules",
            r#"prefix_rule(pattern=["git","push"],decision="forbidden")"#,
        ),
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let project = crate::project::Project::discover(root, "use $lint-test", None, None);
    assert_eq!(
        project.decision("git push"),
        Some(crate::project::Decision::Forbidden)
    );
    assert!(!project.guidance.contains("use the fallback"));
    let tools = toolbox(root);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let hook = project.hooks("UserPromptSubmit", None, "hello", &tools, &tx, &cancel);
    let approval = async {
        let Some(AgentEvent::Confirm { text, answer }) = rx.recv().await else {
            panic!("expected permission request")
        };
        assert!(text.contains("echo approved-hook-context"));
        answer.send(true).unwrap();
    };
    let (message, ()) = tokio::join!(hook, approval);
    assert_eq!(message.unwrap().trim(), "approved-hook-context");
    let (backend, requests) = script(vec![says(PLAN), says(DONE)]);
    let agent = Agent::new(backend, tools, settings())
        .with_context("previous message".into(), "attached file".into());
    let run = listen(agent, "new task", requests, Answers::default()).await;
    assert!(run.told(0).contains("previous message"));
    assert!(run.told(0).contains("attached file"));
    for expected in [
        "follow project guidance",
        "additional local guidance",
        "use the skill",
    ] {
        assert!(project.guidance.contains(expected));
    }
}

/// With the real pyright, where it's installed (`cargo test -- --ignored`): an
/// edit that breaks the file comes back with pyright's error and its line.
#[tokio::test]
#[ignore = "needs pyright-langserver"]
async fn an_edit_comes_back_with_the_language_servers_errors() {
    let edit = r#"{"tool": "edit", "path": "a.py", "search": "x: int = 1", "replace": "x: int = \"text\""}"#;
    let (run, _project) = play_task(
        "break it",
        &[("a.py", "x: int = 1\n")],
        Settings {
            approval: Approval::Full,
            diagnostics: true,
            ..settings()
        },
        vec![says(PLAN), says(edit), says(DONE)],
        Answers::default(),
    )
    .await;
    let told = run.told(2);
    assert!(
        told.contains("\n\npyright: 1 error in a.py:\n1. line 1: "),
        "{told}"
    );
    assert!(told.contains("\n     1| x: int = \"text\""), "{told}");
    assert!(
        run.log.contains(&"verified false".to_string()),
        "{:?}",
        run.log
    );
}
