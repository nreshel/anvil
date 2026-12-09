//! Everything the agent says to the model, in one place, so the wording is easy
//! to find and tune.
//!
//! The system prompt is built once per run and never changes during it, so
//! llama-server can keep reusing its KV cache for it (design rule 8).

use anvil_tools::{ToolCall, ToolError, ToolOutput};

/// The system prompt for a run.
pub fn system(shell: &[String], verify_command: Option<&str>, read_only: bool) -> String {
    let shell = shell_name(shell);
    let verify = match verify_command {
        Some(command) => format!(
            "\n- After every edit, Anvil runs `{command}` and shows you the result. You \
             can only finish with done once it passes."
        ),
        None => String::new(),
    };
    // The window's Ask mode (Milestone 9).
    let read_only = if read_only {
        "\n- This task is read-only: the user wants an answer, not changes. edit and \
         run_command are refused. Read and search, then answer in done's summary."
    } else {
        ""
    };
    format!(
        "You are Anvil, a coding agent working in the user's project folder. You work \
         in steps: first a short plan, then exactly one action per reply. Anvil really \
         carries out each action on the user's computer and shows you its result.\n\
         \n\
         Rules:\n\
         - Do the work yourself. Never ask the user to run a command or read a file \
           for you, and never claim a result you have not seen in a tool result.\n\
         - Look before you change: read the code you are going to edit.\n\
         - Paths are relative to the project folder, with / between folders.\n\
         - edit replaces one exact piece of a file's text. Copy the search text from \
           read_file output, without the line numbers. An empty search creates a new \
           file.\n\
         - run_command runs one command line with {shell}, in the project folder.{verify}\n\
         - If a call fails, read the error: it says what to do. Never repeat a call \
           that failed; change something.\n\
         - When the task is complete, use done. If the task is a question, look up \
           what you need, then answer it in done's summary.\n\
         - Use ask_user only if you need a decision or information from the user, or \
           you are stuck.{read_only}"
    )
}

/// The first message: the repo map, files the task pinned with `@path` (each
/// as read_file shows it), the task, and the request for a plan. That's design
/// rule 4's order: system prompt, repo map, pinned files, then the conversation.
pub fn task(task: &str, map: &str, pinned: &[String]) -> String {
    let map = if map.is_empty() {
        String::new()
    } else {
        format!("{map}\n\n")
    };
    let files = if pinned.is_empty() {
        String::new()
    } else {
        format!(
            "The user pinned these files for you, shown as read_file shows them:\n\n{}\n\n",
            pinned.join("\n\n")
        )
    };
    format!("{map}{files}Task: {task}\n\nFirst, write a short plan: the steps you will take.")
}

/// A pinned file that was left out: the model should know it's missing.
pub fn pin_left_out(path: &str, why: &str) -> String {
    format!("@{path} was not pinned: {why}")
}

/// A finished step in one line, for the "Earlier steps" list it's folded
/// into when space runs out: "Step 3: read_file a.rs: Read a.rs, lines 1-40 of 40".
pub fn note(step: u32, what: &str, outcome: &str) -> String {
    /// Long enough for a path and a summary; short enough that a list of 30
    /// folded steps stays small.
    const MAX: usize = 200;
    // One line: newlines and runs of spaces become single spaces.
    let line = format!("Step {step}: {what}: {outcome}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    match line.char_indices().nth(MAX) {
        Some((cut, _)) => format!("{}...", &line[..cut]),
        None => line,
    }
}

/// After the plan: go.
pub const START: &str = "Good. Now carry out the plan, one action per reply.";

/// How the shell reads to the model: "bash on Linux (WSL)", "cmd", ...
///
/// `[tools] shell` is a list like `["wsl.exe", "-e", ..., "bash", "-lc"]`. We
/// look for a word that names a known shell; models write different commands
/// for bash than for cmd, so this one line matters.
pub fn shell_name(shell: &[String]) -> String {
    const KNOWN: [&str; 6] = ["bash", "sh", "zsh", "cmd", "powershell", "pwsh"];
    // 'C:\Program Files\Git\bin\bash.exe' -> "bash". By hand, not with
    // `Path::file_stem`: on Linux, `Path` doesn't split at `\`, so the tests
    // failed there (found in Milestone 5, when the agent ran them in WSL).
    let stem = |word: &String| {
        let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        stem.to_lowercase()
    };
    let first = shell.first().map(stem).unwrap_or_default();
    let name = shell
        .iter()
        .map(stem)
        .find(|word| KNOWN.contains(&word.as_str()))
        .unwrap_or_else(|| first.clone());
    if first == "wsl" {
        format!("{name} on Linux (WSL)")
    } else {
        name
    }
}

/// A tool's result as the model reads it, and its one-line short form for
/// when the conversation grows too long.
///
/// `left` is how many steps the model has after this one: small models lose
/// track of time, so the full form says it. The short form doesn't: it only
/// shows up in old messages, where "22 steps left" is out of date and would
/// contradict the newest count. The step number never goes stale, so it stays.
pub fn result(
    step: u32,
    left: u32,
    call: &ToolCall,
    result: &Result<ToolOutput, ToolError>,
) -> (String, String) {
    let left = match left {
        1 => "1 step left".to_string(),
        left => format!("{left} steps left"),
    };
    let name = call.name();
    match result {
        Ok(output) => (
            format!("Result of step {step} ({name}), {left}:\n{}", output.text),
            format!(
                "[Result of step {step} ({name}): {}. Removed to save space; repeat the \
                 call if you need it again.]",
                output.summary
            ),
        ),
        // Errors are short and written for the model (Milestone 3): send them
        // as they are. Shortening one only drops the count.
        Err(error) => (
            format!("Step {step} ({name}) failed, {left}: {error}"),
            format!("Step {step} ({name}) failed: {error}"),
        ),
    }
}

/// The verify command's result, added under an edit's result.
pub fn verified(command: &str, passed: bool, report: &str) -> String {
    if passed {
        format!(
            "

`{command}` passed."
        )
    } else {
        format!(
            "

{report}
Fix this before anything else."
        )
    }
}

/// When the model says done but the verify command fails. `report` is the
/// condensed failure (check.rs).
pub fn not_done(report: &str) -> String {
    format!(
        "Not done yet. {report}
Fix it first."
    )
}

/// "Done" before any change, with the check failing (Milestone 8).
pub fn not_done_unedited(report: &str) -> String {
    format!(
        "Not done yet: you haven't changed any file. {report}
Read the code involved and fix it first. If the task asks for no change (a question), \
         answer it with done again."
    )
}

/// Why the run stopped after failed checks that made no progress.
pub fn fix_limit(command: &str, tries: u32) -> String {
    format!("`{command}` failed {tries} times in a row without fewer problems, and you said stop")
}

/// An edit or command in a read-only task.
pub fn read_only(call: &ToolCall) -> String {
    format!(
        "Not run: this task is read-only, so {} is refused. Use read_file, search and \
         list_dir, then answer with done.",
        call.name()
    )
}

pub fn refused(call: &ToolCall) -> String {
    format!(
        "The user said no to this {} call. Do something else, or use ask_user to ask \
         what they want.",
        call.name()
    )
}

pub fn repeated(call: &ToolCall) -> String {
    format!(
        "You just made this exact {} call, and nothing has changed since: its result \
         is above. Do something different.",
        call.name()
    )
}

pub fn answer(answer: &str) -> String {
    format!("The user answers: {answer}")
}

/// Extra words for a second try, after an unusable reply. They're added to that
/// one request only, not kept in the history.
pub fn nudge(problem: &str) -> String {
    format!(
        "Your last reply could not be used: {problem}. Reply again with exactly one \
         JSON object in the required format."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn the_shell_gets_a_plain_name() {
        let wsl = words(&["wsl.exe", "-e", "env", "X=/home/a", "bash", "-lc"]);
        assert_eq!(shell_name(&wsl), "bash on Linux (WSL)");
        let git_bash = words(&[r"C:\Program Files\Git\bin\bash.exe", "-lc"]);
        assert_eq!(shell_name(&git_bash), "bash");
        assert_eq!(shell_name(&words(&["cmd", "/C"])), "cmd");
        assert_eq!(shell_name(&words(&["nu", "-c"])), "nu");
    }

    #[test]
    fn only_the_full_result_counts_the_steps_left() {
        let call = ToolCall::RunCommand {
            command: "cargo test".into(),
        };
        let ok = Ok(ToolOutput {
            exit_code: Some(0),
            summary: "Ran cargo test".into(),
            text: "all passed".into(),
        });
        let (full, short) = result(3, 22, &call, &ok);
        assert!(
            full.starts_with("Result of step 3 (run_command), 22 steps left:\n"),
            "{full}"
        );
        assert!(!short.contains("left"), "{short}");

        let failed = Err(ToolError::Rejected("no".into()));
        let (full, short) = result(9, 1, &call, &failed);
        assert!(
            full.starts_with("Step 9 (run_command) failed, 1 step left:"),
            "{full}"
        );
        assert!(
            short.starts_with("Step 9 (run_command) failed: "),
            "{short}"
        );
    }

    #[test]
    fn pinned_files_come_before_the_task() {
        let text = task(
            "fix it",
            "Repo map: ...",
            &["a.rs (lines 1-1 of 1):\n1| x".into()],
        );
        assert!(
            text.starts_with("Repo map: ...\n\nThe user pinned these files"),
            "{text}"
        );
        assert!(text.contains("1| x\n\nTask: fix it"), "{text}");
        assert!(task("fix it", "", &[]).starts_with("Task: fix it"));
    }

    #[test]
    fn notes_are_one_short_line() {
        assert_eq!(
            note(2, "run_command `x`", "failed:\n  exit 1"),
            "Step 2: run_command `x`: failed: exit 1"
        );
        let long = note(1, "search `y`", &"z".repeat(500));
        assert_eq!(long.chars().count(), 203, "{long}");
        assert!(long.ends_with("zzz..."));
    }

    #[test]
    fn the_system_prompt_names_the_shell_and_the_check() {
        let prompt = system(&words(&["sh", "-c"]), Some("cargo check"), false);
        assert!(
            prompt.contains("with sh, in the project folder"),
            "{prompt}"
        );
        assert!(prompt.contains("Anvil runs `cargo check`"), "{prompt}");
        assert!(
            prompt.contains("Never ask the user to run a command"),
            "{prompt}"
        );
        assert!(!system(&words(&["sh", "-c"]), None, false).contains("Anvil runs"));
    }
}
