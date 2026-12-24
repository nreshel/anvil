//! Handing a job to a helper: the built-in one, always there, and your own
//! agents from `.agents/agents/`. The helper runs on the same script, so its
//! replies sit between the agent's in the list.

use super::*;

const ASK: &str = r#"{"tool": "delegate", "task": "find the greeting"}"#;
const REPORT: &str = r#"{"tool": "done", "summary": "a.txt says hello, line 1"}"#;
const EDIT_A: &str = r#"{"tool": "edit", "path": "a.txt", "search": "hello", "replace": "bye"}"#;

/// The whole JSON of a request: its messages and the form it asks for.
fn all_of(request: &ChatRequest) -> String {
    format!("{request:?}")
}

#[tokio::test]
async fn the_built_in_helper_does_the_job_and_reports_back() {
    // No agents of your own: the general helper is there all the same.
    let (run, _project) = play(
        settings(),
        vec![
            says(PLAN),
            says(ASK),
            // The helper: its plan, a step, its report.
            says(PLAN),
            says(READ_A),
            says(REPORT),
            says(DONE),
        ],
        Answers::default(),
    )
    .await;
    assert!(
        matches!(run.outcome, Outcome::Finished { .. }),
        "{:?}",
        run.outcome
    );
    // Its steps show as the helper's; its plan and its done don't.
    assert_eq!(
        run.log,
        [
            "plan 2",
            "step 1 delegate",
            "helper: read_file a.txt",
            "result delegate ok",
            "step 2 done",
            r#"done Finished { summary: "all good" }"#
        ]
    );
    // The agent is told how to hand a job on, and can.
    let system = &run.requests[0].messages[0].content;
    assert!(system.contains("delegate"), "{system}");
    assert!(all_of(&run.requests[1]).contains("delegate"));
    // The helper starts afresh: told what it is and the task, not the agent's steps.
    let helper = &run.requests[2];
    assert!(helper.messages[0].content.contains("You are a helper"));
    assert!(all_of(helper).contains("find the greeting"));
    assert!(!all_of(helper).contains("test task"));
    // It can't hand the job on again.
    assert!(!all_of(&run.requests[3]).contains("\"delegate\""));
    // Its report is the result the agent sees; what it read isn't.
    let told = run.told(5);
    assert!(
        told.contains("Report from the helper:\na.txt says hello, line 1"),
        "{told}"
    );
    assert!(!told.contains("hello from a"), "{told}");
}

#[tokio::test]
async fn a_helper_changes_nothing_unless_its_agent_may() {
    let (run, project) = play(
        settings(),
        vec![
            says(PLAN),
            says(ASK),
            says(PLAN),
            says(EDIT_A),
            says(REPORT),
            says(DONE),
        ],
        Answers {
            approve: true,
            ..Answers::default()
        },
    )
    .await;
    // Read-only: refused without asking you.
    assert!(
        !run.log.iter().any(|line| line.starts_with("approval")),
        "{:?}",
        run.log
    );
    assert!(run.told(4).contains("read-only"), "{}", run.told(4));
    let text = std::fs::read_to_string(project.path().join("a.txt")).unwrap();
    assert_eq!(text, "hello from a\n");
}

const FIXER: &str = "---\ndescription: Makes small fixes. Use for one-line changes.\nedits: true\nsteps: 4\n---\nSay FIXED when you are done.\n";

#[tokio::test]
async fn your_agent_gets_its_instructions_and_asks_you_before_a_change() {
    let ask = r#"{"tool": "delegate", "task": "say bye", "agent": "fixer"}"#;
    let (run, project) = play_task(
        "test task",
        &[(".agents/agents/fixer.md", FIXER)],
        Settings {
            approval: Approval::Ask,
            ..settings()
        },
        vec![
            says(PLAN),
            says(ask),
            says(PLAN),
            says(EDIT_A),
            says(REPORT),
            says(DONE),
        ],
        Answers {
            approve: true,
            ..Answers::default()
        },
    )
    .await;
    // The agent is shown your agent, by the name of its file.
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("fixer") && system.contains("Makes small fixes"),
        "{system}"
    );
    // The helper is told your instructions.
    let helper = &run.requests[2].messages[0].content;
    assert!(
        helper.contains("Your instructions, as fixer:\nSay FIXED"),
        "{helper}"
    );
    // It may change files, and asks you first, as the agent would.
    assert!(
        run.log.contains(&"approval edit".to_string()),
        "{:?}",
        run.log
    );
    assert!(
        run.log.contains(&"fixer: edit a.txt".to_string()),
        "{:?}",
        run.log
    );
    let text = std::fs::read_to_string(project.path().join("a.txt")).unwrap();
    assert_eq!(text, "bye from a\n");
    assert!(
        run.told(5).contains("Report from the fixer:"),
        "{}",
        run.told(5)
    );
}

#[tokio::test]
async fn an_agent_that_isnt_there_is_refused_by_name() {
    let ask = r#"{"tool": "delegate", "task": "review", "agent": "reviewer"}"#;
    let (run, _project) = play(
        settings(),
        vec![says(PLAN), says(ask), says(READ_A), says(DONE)],
        Answers::default(),
    )
    .await;
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
    // Asked again, told why: nothing ran.
    assert!(
        run.told(2).contains("no agent called reviewer"),
        "{}",
        run.told(2)
    );
    assert!(
        !run.log.iter().any(|line| line.contains("delegate")),
        "{:?}",
        run.log
    );
}
