//! `anvil-gui --demo`: a scripted run with fake events, no model and no
//! server (Milestone 9a). It sends the same events a real agent does, with
//! pauses, so every part of the window can be tried: streaming reasoning,
//! tool cards, a check, an approval card, the Changes panel.

use std::time::Duration;

use anvil_agent::{Action, AgentError, AgentEvent, Events, Finish, Outcome};
use anvil_llm::{CancellationToken, Stats};
use anvil_tools::{ToolCall, ToolOutput};
use tokio::sync::oneshot;

/// The demo's task.
pub const TASK: &str = "cargo test fails. Find out why and fix it.";

/// The file the demo "changes", before and after: for the Changes panel.
pub const OLD: &str = "/// The numbers from `start` to `end`, both included.\n\
pub fn inclusive(start: u32, end: u32) -> Vec<u32> {\n    (start..end).collect()\n}\n\n\
/// How many numbers `inclusive(start, end)` has.\n\
pub fn count(start: u32, end: u32) -> usize {\n    inclusive(start, end).len()\n}\n";
pub const NEW: &str = "/// The numbers from `start` to `end`, both included.\n\
pub fn inclusive(start: u32, end: u32) -> Vec<u32> {\n    (start..=end).collect()\n}\n\n\
/// How many numbers `inclusive(start, end)` has.\n\
pub fn count(start: u32, end: u32) -> usize {\n    inclusive(start, end).len()\n}\n";
pub const PATH: &str = "src/lib.rs";

/// Plays the script. Same signature as `Agent::run`, so the app runs either
/// one the same way.
pub async fn play(events: Events, cancel: CancellationToken) -> Result<Outcome, AgentError> {
    let send = |event| {
        let _ = events.send(event);
    };
    macro_rules! pause {
        ($ms:expr) => {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis($ms)) => {}
                _ = cancel.cancelled() => {
                    send(AgentEvent::Done(Outcome::Cancelled));
                    return Ok(Outcome::Cancelled);
                }
            }
        };
    }

    send(AgentEvent::Context {
        map_tokens: 148,
        map_shown: 7,
        map_total: 7,
        pinned: Vec::new(),
        system_tokens: 290,
        tool_tokens: 0,
        fixed_tokens: 459,
        budget_tokens: 16384,
        exact: true,
    });
    for word in "The tests fail; I should run them first to see which one, \
                 then read the function it calls."
        .split_inclusive(' ')
    {
        send(AgentEvent::Reasoning(word.to_string()));
        pause!(40);
    }
    send(AgentEvent::Usage(stats(459, 0, 61)));
    send(AgentEvent::Plan(vec![
        "Run the tests to see what fails".into(),
        "Read the function the failing test calls".into(),
        "Fix the bug".into(),
        "Check that the tests pass".into(),
    ]));
    pause!(600);

    let test = ToolCall::RunCommand {
        command: "cargo test --quiet".into(),
    };
    step(&send, 1, test.clone());
    pause!(1200);
    send(AgentEvent::ToolResult {
        call: test,
        result: Ok(ToolOutput {
            summary: "Ran `cargo test --quiet`: exit 101 in 2.1 s".into(),
            text: "$ cargo test --quiet\nexit code 101\n--- stdout ---\n\nrunning 3 tests\n\
                   test both_ends_are_included ... FAILED\n\n\
                   thread 'both_ends_are_included' panicked at tests/ranges.rs:5:5:\n\
                   assertion `left == right` failed\n  left: [2, 3, 4]\n right: [2, 3, 4, 5]"
                .into(),
            exit_code: Some(101),
        }),
    });
    send(AgentEvent::Usage(stats(980, 459, 54)));

    let read = ToolCall::ReadFile {
        path: PATH.into(),
        start_line: None,
        end_line: None,
    };
    step(&send, 2, read.clone());
    pause!(500);
    send(AgentEvent::ToolResult {
        call: read,
        result: Ok(ToolOutput {
            summary: format!("Read {PATH}, lines 1-9 of 9"),
            text: OLD.into(),
            exit_code: None,
        }),
    });
    send(AgentEvent::Usage(stats(1310, 980, 77)));

    let edit = ToolCall::Edit {
        path: PATH.into(),
        search: "(start..end)".into(),
        replace: "(start..=end)".into(),
    };
    step(&send, 3, edit.clone());
    pause!(400);
    send(AgentEvent::ToolResult {
        call: edit,
        result: Ok(ToolOutput {
            summary: format!("Edited {PATH} +1 -1"),
            text: format!(
                "--- {PATH}\n+++ {PATH}\n@@ -2,3 +2,3 @@\n-    (start..end).collect()\n+    (start..=end).collect()"
            ),
            exit_code: None,
        }),
    });
    pause!(900);
    send(AgentEvent::Verified {
        command: "cargo test --quiet".into(),
        passed: true,
        summary: "Ran `cargo test --quiet`: exit 0 in 1.8 s".into(),
    });
    send(AgentEvent::Saved {
        step: 3,
        files: vec![PATH.into()],
    });
    send(AgentEvent::Usage(stats(1702, 1310, 49)));

    // A command outside the allowed list: the approval card.
    let clippy = ToolCall::RunCommand {
        command: "cargo clippy --all-targets -- -D warnings".into(),
    };
    step(&send, 4, clippy.clone());
    let (answer, reply) = oneshot::channel();
    send(AgentEvent::ApprovalNeeded {
        call: clippy.clone(),
        answer,
    });
    let allowed = tokio::select! {
        answer = reply => answer.unwrap_or(false),
        _ = cancel.cancelled() => {
            send(AgentEvent::Done(Outcome::Cancelled));
            return Ok(Outcome::Cancelled);
        }
    };
    if allowed {
        pause!(1500);
        send(AgentEvent::ToolResult {
            call: clippy,
            result: Ok(ToolOutput {
                summary: "Ran `cargo clippy --all-targets -- -D warnings`: exit 0 in 3.4 s".into(),
                text: "$ cargo clippy --all-targets -- -D warnings\nexit code 0\n(no output)"
                    .into(),
                exit_code: Some(0),
            }),
        });
    } else {
        send(AgentEvent::Problem(
            "You said no to running clippy; the model goes on without it.".into(),
        ));
    }
    send(AgentEvent::Usage(stats(1890, 1702, 58)));

    let summary = "`inclusive` used `start..end`, which leaves out `end`. It now uses \
                   `start..=end`, and all 3 tests pass."
        .to_string();
    send(AgentEvent::Step {
        number: 5,
        action: Action::Finish(Finish::Done {
            summary: summary.clone(),
        }),
    });
    let outcome = Outcome::Finished { summary };
    send(AgentEvent::Done(outcome.clone()));
    Ok(outcome)
}

fn step(send: &impl Fn(AgentEvent), number: u32, call: ToolCall) {
    send(AgentEvent::Step {
        number,
        action: Action::Tool(call),
    });
}

/// Plausible numbers for a reply on this GPU.
fn stats(prompt: u32, cached: u32, generated: u32) -> Stats {
    Stats {
        prompt_tokens: Some(prompt),
        cached_tokens: Some(cached),
        generated_tokens: Some(generated),
        tokens_per_second: Some(118.0),
        time_to_first_token: Some(Duration::from_millis(180)),
        elapsed: Duration::from_millis(700),
    }
}
