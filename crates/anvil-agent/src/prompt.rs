//! Everything the agent says to the model, in one place, so the wording is easy
//! to find and tune.
//!
//! The system prompt is built once per run and never changes during it, so
//! llama-server can keep reusing its KV cache for it (design rule 8).

use std::path::Path;

use anvil_tools::{ToolCall, ToolError, ToolOutput};

/// The system prompt for a run.
pub fn system(shell: &[String], verify_command: Option<&str>) -> String {
    let shell = shell_name(shell);
    let verify = match verify_command {
        Some(command) => format!(
            "\n- After every edit, Anvil runs `{command}` and shows you the result. You \
             can only finish with done once it passes."
        ),
        None => String::new(),
    };
    format!(
        "You are Anvil, a coding agent working in the user's project folder. You work \
         in steps: first a short plan, then exactly one action per reply. After each \
         action you get its result.\n\
         \n\
         Rules:\n\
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
           you are stuck."
    )
}

/// The user's task, and the request for a plan.
pub fn task(task: &str) -> String {
    format!("Task: {task}\n\nFirst, write a short plan: the steps you will take.")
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
    // `file_stem` turns 'C:\Program Files\Git\bin\bash.exe' into "bash".
    let stem = |word: &String| {
        Path::new(word)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_lowercase())
            .unwrap_or_default()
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
pub fn verified(command: &str, passed: bool, output: &str) -> String {
    if passed {
        format!("\n\n`{command}` passed.")
    } else {
        format!("\n\n`{command}` failed. Fix this before anything else:\n{output}")
    }
}

/// When the model says done but the verify command fails.
pub fn not_done(command: &str, output: &str) -> String {
    format!("Not done yet: `{command}` fails. Fix it first:\n{output}")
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
    fn the_system_prompt_names_the_shell_and_the_check() {
        let prompt = system(&words(&["sh", "-c"]), Some("cargo check"));
        assert!(
            prompt.contains("with sh, in the project folder"),
            "{prompt}"
        );
        assert!(prompt.contains("Anvil runs `cargo check`"), "{prompt}");
        assert!(!system(&words(&["sh", "-c"]), None).contains("Anvil runs"));
    }
}
