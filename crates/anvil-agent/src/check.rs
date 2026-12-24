//! Making sense of a failed check (Milestone 6).
//!
//! `cargo test` can print 300 lines for one failing assertion: compile
//! progress, the panic, a backtrace note, a list of failures, a summary. A small
//! model has to find the one line that matters in all that, and often doesn't.
//! So before the output goes back to the model, Anvil picks out the problems
//! itself, each with its file, line and the line of code there:
//!
//! ```text
//! `cargo test --quiet` failed (exit code 101). 1 problem:
//! 1. src/lib.rs:10: test tests::adds panicked: assertion `left == right` failed left: 4 right: 5
//!      10            assert_eq!(add(2, 2), 5);
//! ```
//!
//! It knows rustc and cargo test, pytest and Python tracebacks, TypeScript's
//! tsc, `go vet` and Go's compiler, ruff, and the `file:line:col: error:` form
//! most other compilers use. Output
//! it doesn't recognise goes back as it is, cut to its last lines: a check
//! never fails *silently* because the parser didn't understand it.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// One problem the check reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The file, as the output wrote it (or relative to the project, if found).
    pub path: Option<String>,
    pub line: Option<u32>,
    pub message: String,
}

/// A failed check, ready for the model and for you.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condensed {
    /// What the model reads.
    pub text: String,
    /// One line for the screen: "2 problems: src/lib.rs:10 test tests::adds panicked".
    pub headline: String,
    /// How many problems were found (0 if none were recognised).
    pub count: usize,
}

/// Lines of unrecognised output that go back to the model.
const TAIL_LINES: usize = 40;
/// Longest message kept per problem.
const MAX_MESSAGE_CHARS: usize = 300;

/// Every pattern we look for, compiled once.
///
/// `LazyLock` runs the closure the first time `PATTERNS` is used, on whichever
/// thread gets there first, and every later use gets the same value. Compiling
/// can't fail for these fixed patterns (a test proves it), but we don't
/// `unwrap`: if it ever did, the check's output would go back unparsed.
static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| Patterns::new().ok());

struct Patterns {
    /// `error[E0308]: mismatched types`
    rust_error: Regex,
    /// `  --> src/main.rs:4:18`
    rust_location: Regex,
    /// `   |            ^^^ expected `u8`, found `&str``
    rust_label: Regex,
    /// `thread 'tests::adds' panicked at src/lib.rs:10:9:` (Rust 1.73 and later),
    /// and `thread 'tests::adds' (535) panicked at ...` (newer: with the thread id)
    panic: Regex,
    /// `thread 'main' panicked at 'boom', src/main.rs:2:5` (older Rust)
    panic_old: Regex,
    /// `FAILED tests/test_calc.py::test_add - assert 3 == 4`
    pytest_failed: Regex,
    /// `tests/test_calc.py:5: AssertionError`
    pytest_location: Regex,
    /// `  File "calc.py", line 3, in add`
    py_frame: Regex,
    /// `NameError: name 'x' is not defined`
    py_exception: Regex,
    /// `src/a.ts(3,7): error TS2322: ...` and `src/a.ts:3:7 - error TS2322: ...`
    tsc: Regex,
    tsc_pretty: Regex,
    /// `main.c:3:5: error: ...` (gcc, clang, and many others)
    generic: Regex,
    /// `./main.go:5:2: undefined: x` (go vet, go build)
    go: Regex,
    /// `app.py:3:7: F821 Undefined name `x`` and
    /// `app.py:5:1: invalid-syntax: unexpected EOF while parsing`
    ruff: Regex,
    /// `exit code 101`, from run_command's output.
    exit_code: Regex,
}

impl Patterns {
    fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            rust_error: Regex::new(r"^(error(?:\[E\d{4}\])?): (.+)$")?,
            rust_location: Regex::new(r"^\s*--> (.+?):(\d+):\d+$")?,
            rust_label: Regex::new(r"\|.*?\^+\s+(\S.*)$")?,
            panic: Regex::new(r"^thread '([^']+)'(?: \(\d+\))? panicked at (.+?):(\d+):\d+:$")?,
            panic_old: Regex::new(
                r"^thread '([^']+)'(?: \(\d+\))? panicked at '(.*)', (.+?):(\d+):\d+$",
            )?,
            pytest_failed: Regex::new(r"^(?:FAILED|ERROR) ([^\s:]+)(?:::(\S+))?(?: - (.*))?$")?,
            pytest_location: Regex::new(r"^([^\s:]+\.py):(\d+): \w+$")?,
            py_frame: Regex::new(r#"^\s*File "(.+)", line (\d+)"#)?,
            py_exception: Regex::new(
                r"^([A-Za-z_][\w.]*(?:Error|Exception|Exit|Interrupt))(?:: (.*))?$",
            )?,
            tsc: Regex::new(r"^(.+?)\((\d+),\d+\): error (TS\d+): (.+)$")?,
            tsc_pretty: Regex::new(r"^(.+?):(\d+):\d+ - error (TS\d+): (.+)$")?,
            generic: Regex::new(r"^(.+?):(\d+):\d+: (?:fatal )?error: (.+)$")?,
            go: Regex::new(r"^(?:vet: )?(?:\./)?(\S+\.go):(\d+):\d+: (.+)$")?,
            ruff: Regex::new(r"^(?:\./)?(\S+\.pyi?):(\d+):\d+: (.+)$")?,
            exit_code: Regex::new(r"(?m)^exit code (-?\d+)$")?,
        })
    }
}

/// Every problem `output` names, in order, each once.
pub fn problems(output: &str) -> Vec<Problem> {
    let Some(p) = PATTERNS.as_ref() else {
        return Vec::new();
    };
    let lines: Vec<&str> = output.lines().collect();
    let mut found: Vec<Problem> = Vec::new();
    // pytest prints where each failure happened apart from the summary line
    // that names it; we join them up by file at the end.
    let mut py_locations: Vec<(String, u32)> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let line = line.trim_end();
        if let Some(c) = p.rust_error.captures(line) {
            let message = &c[2];
            // cargo's own closing remarks, not problems in the code.
            if [
                "could not compile",
                "aborting due to",
                "test failed",
                "process didn't exit",
            ]
            .iter()
            .any(|noise| message.starts_with(noise))
            {
                continue;
            }
            let (mut path, mut number, mut label) = (None, None, None);
            // The location and the label follow, until the blank line that
            // ends this diagnostic.
            for next in lines.iter().skip(i + 1).take(20) {
                if next.trim().is_empty() {
                    break;
                }
                if path.is_none()
                    && let Some(at) = p.rust_location.captures(next)
                {
                    path = Some(at[1].to_string());
                    number = at[2].parse().ok();
                } else if label.is_none()
                    && let Some(l) = p.rust_label.captures(next)
                {
                    label = Some(l[1].to_string());
                }
            }
            let message = match label {
                Some(label) => format!("{}: {message} ({label})", &c[1]),
                None => format!("{}: {message}", &c[1]),
            };
            push(&mut found, path, number, message);
        } else if let Some(c) = p.panic.captures(line) {
            // The message is on the lines after, up to a blank or a note.
            let message: Vec<&str> = lines
                .iter()
                .skip(i + 1)
                .map(|l| l.trim())
                .take_while(|l| !l.is_empty() && !l.starts_with("note:"))
                .collect();
            let message = panic_message(&c[1], &message.join(" "));
            push(
                &mut found,
                Some(c[2].to_string()),
                c[3].parse().ok(),
                message,
            );
        } else if let Some(c) = p.panic_old.captures(line) {
            let message = panic_message(&c[1], &c[2]);
            push(
                &mut found,
                Some(c[3].to_string()),
                c[4].parse().ok(),
                message,
            );
        } else if let Some(c) = p.pytest_failed.captures(line) {
            let test = c.get(2).map_or("", |m| m.as_str());
            let why = c.get(3).map_or("failed", |m| m.as_str());
            let message = if test.is_empty() {
                why.to_string()
            } else {
                format!("test {test}: {why}")
            };
            push(&mut found, Some(c[1].to_string()), None, message);
        } else if let Some(c) = p.pytest_location.captures(line) {
            if let Ok(number) = c[2].parse() {
                py_locations.push((c[1].to_string(), number));
            }
        } else if line == "Traceback (most recent call last):" {
            if let Some(problem) = traceback(&lines[i + 1..], p) {
                found.push(problem);
            }
        } else if let Some(c) = p.tsc.captures(line).or_else(|| p.tsc_pretty.captures(line)) {
            let message = format!("error {}: {}", &c[3], &c[4]);
            push(
                &mut found,
                Some(c[1].to_string()),
                c[2].parse().ok(),
                message,
            );
        } else if let Some(c) = p.generic.captures(line) {
            let message = format!("error: {}", &c[3]);
            push(
                &mut found,
                Some(c[1].to_string()),
                c[2].parse().ok(),
                message,
            );
        } else if let Some(c) = p.go.captures(line).or_else(|| p.ruff.captures(line)) {
            push(
                &mut found,
                Some(c[1].to_string()),
                c[2].parse().ok(),
                c[3].to_string(),
            );
        }
    }

    // Give each pytest failure the line where it happened in its file.
    for problem in found.iter_mut().filter(|p| p.line.is_none()) {
        if let Some(path) = &problem.path
            && let Some((_, number)) = py_locations.iter().find(|(at, _)| at == path)
        {
            problem.line = Some(*number);
        }
    }
    // Each once: a Python traceback and pytest's summary can name the same.
    let mut unique: Vec<Problem> = Vec::new();
    for problem in found {
        if !unique.contains(&problem) {
            unique.push(problem);
        }
    }
    unique
}

/// "test tests::adds panicked: ..." or, outside tests, "panicked: ...".
fn panic_message(thread: &str, message: &str) -> String {
    if thread == "main" {
        format!("panicked: {message}")
    } else {
        format!("test {thread} panicked: {message}")
    }
}

/// A Python traceback: the innermost frame's place, and the exception line.
fn traceback(after: &[&str], p: &Patterns) -> Option<Problem> {
    let mut place: Option<(String, u32)> = None;
    for line in after {
        if let Some(c) = p.py_frame.captures(line) {
            place = c[2].parse().ok().map(|number| (c[1].to_string(), number));
        } else if let Some(c) = p.py_exception.captures(line.trim_end()) {
            let message = match c.get(2) {
                Some(text) => format!("{}: {}", &c[1], text.as_str()),
                None => c[1].to_string(),
            };
            let (path, line) = place.map_or((None, None), |(path, n)| (Some(path), Some(n)));
            return Some(Problem {
                path,
                line,
                message,
            });
        }
    }
    None
}

fn push(found: &mut Vec<Problem>, path: Option<String>, line: Option<u32>, message: String) {
    found.push(Problem {
        path,
        line,
        message: cut(&message.split_whitespace().collect::<Vec<_>>().join(" ")),
    });
}

/// What the model reads after a failed check: the problems, each with its line
/// of code, at most `max` of them. Without any it recognises, the output's
/// last lines.
pub fn condense(command: &str, output: &str, project: &Path, max: usize) -> Condensed {
    let exit = PATTERNS
        .as_ref()
        .and_then(|p| p.exit_code.captures(output))
        .map_or(String::new(), |c| format!(" (exit code {})", &c[1]));
    let mut found = problems(output);
    for problem in &mut found {
        if let Some(path) = &problem.path
            && let Some(local) = resolve(project, path)
        {
            problem.path = Some(local);
        }
    }

    if found.is_empty() {
        let lines: Vec<&str> = output.lines().collect();
        let tail = &lines[lines.len().saturating_sub(TAIL_LINES)..];
        let heading = if lines.len() > TAIL_LINES {
            format!("The last {TAIL_LINES} lines of its output")
        } else {
            "Its output".to_string()
        };
        return Condensed {
            text: format!("`{command}` failed{exit}. {heading}:\n{}", tail.join("\n")),
            headline: format!("failed{exit}"),
            count: 0,
        };
    }

    let count = found.len();
    let noun = if count == 1 { "problem" } else { "problems" };
    let mut text = format!("`{command}` failed{exit}. {count} {noun}:");
    for (n, problem) in found.iter().take(max).enumerate() {
        text.push_str(&format!(
            "\n{}. {}{}",
            n + 1,
            place(problem),
            problem.message
        ));
        if let Some(code) = source_line(project, problem) {
            text.push_str(&format!("\n     {code}"));
        }
    }
    if count > max {
        text.push_str(&format!(
            "\n({} more not shown. Fix these first, or run the command to see all.)",
            count - max
        ));
    }
    let first = &found[0];
    Condensed {
        text,
        headline: format!(
            "{count} {noun}: {}{}",
            place(first),
            cut_short(&first.message)
        ),
        count,
    }
}

/// "src/lib.rs:10: ", "src/lib.rs: " or nothing.
fn place(problem: &Problem) -> String {
    match (&problem.path, problem.line) {
        (Some(path), Some(line)) => format!("{path}:{line}: "),
        (Some(path), None) => format!("{path}: "),
        _ => String::new(),
    }
}

/// The path relative to the project, if the file is there. Checks often print
/// paths the project doesn't use: absolute ones from Linux
/// (`/mnt/c/.../calc.py`), or relative to a member crate. We try the path, then
/// shorter and shorter ends of it.
fn resolve(project: &Path, path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    (0..parts.len()).find_map(|skip| {
        let rest = &parts[skip..];
        // Never outside the project: no `..`, no drive letter (`C:`).
        if rest.iter().any(|part| *part == ".." || part.contains(':')) {
            return None;
        }
        let candidate = rest.join("/");
        project.join(&candidate).is_file().then_some(candidate)
    })
}

/// The line of code a problem points at, numbered like read_file shows it.
fn source_line(project: &Path, problem: &Problem) -> Option<String> {
    let (path, number) = (problem.path.as_ref()?, problem.line?);
    let text = std::fs::read_to_string(project.join(path)).ok()?;
    let line = text.lines().nth((number as usize).checked_sub(1)?)?;
    Some(format!("{number}\t{}", cut(line.trim_end())))
}

fn cut(text: &str) -> String {
    cut_to(text, MAX_MESSAGE_CHARS)
}

fn cut_short(text: &str) -> String {
    cut_to(text, 80)
}

fn cut_to(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        assert!(PATTERNS.is_some());
    }

    const RUSTC: &str = r#"$ cargo check --quiet
exit code 101
--- stderr ---
error[E0308]: mismatched types
 --> src/main.rs:4:17
  |
4 |     let x: u8 = "a";
  |            --   ^^^ expected `u8`, found `&str`
  |            |
  |            expected due to this

error[E0425]: cannot find value `y` in this scope
 --> src/lib.rs:2:5
  |
2 |     y
  |     ^ not found in this scope

error: could not compile `demo` (bin "demo") due to 2 previous errors"#;

    #[test]
    fn rustc_errors_with_their_place_and_label() {
        assert_eq!(
            problems(RUSTC),
            [
                Problem {
                    path: Some("src/main.rs".into()),
                    line: Some(4),
                    message: "error[E0308]: mismatched types (expected `u8`, found `&str`)".into(),
                },
                Problem {
                    path: Some("src/lib.rs".into()),
                    line: Some(2),
                    message: "error[E0425]: cannot find value `y` in this scope (not found in this scope)"
                        .into(),
                },
            ]
        );
    }

    #[test]
    fn a_failing_rust_test() {
        let output = "running 2 tests
test tests::ok ... ok
test tests::adds ... FAILED

failures:

---- tests::adds stdout ----

thread 'tests::adds' panicked at src/lib.rs:10:9:
assertion `left == right` failed
  left: 4
 right: 5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    tests::adds

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out

error: test failed, to rerun pass `--lib`";
        assert_eq!(
            problems(output),
            [Problem {
                path: Some("src/lib.rs".into()),
                line: Some(10),
                message:
                    "test tests::adds panicked: assertion `left == right` failed left: 4 right: 5"
                        .into(),
            }]
        );
        let old = "thread 'main' panicked at 'boom', src/main.rs:2:5";
        assert_eq!(problems(old)[0].message, "panicked: boom");
        // Newer Rust adds the thread's id. Found by running `anvil check` on a
        // real failing test: the unit tests above had the older form only.
        let with_id = "thread 'tests::adds' (535) panicked at src/main.rs:69:9:
boom";
        assert_eq!(problems(with_id)[0].line, Some(69));
    }

    #[test]
    fn pytest_and_python_tracebacks() {
        let pytest = "____ test_add ____

    def test_add():
>       assert add(1, 2) == 4
E       assert 3 == 4

tests/test_calc.py:5: AssertionError
=========================== short test summary info ============================
FAILED tests/test_calc.py::test_add - assert 3 == 4
1 failed, 2 passed in 0.03s";
        assert_eq!(
            problems(pytest),
            [Problem {
                path: Some("tests/test_calc.py".into()),
                line: Some(5),
                message: "test test_add: assert 3 == 4".into(),
            }]
        );

        let script = r#"Traceback (most recent call last):
  File "/mnt/c/p/main.py", line 4, in <module>
    run()
  File "/mnt/c/p/calc.py", line 2, in run
    return x
NameError: name 'x' is not defined"#;
        assert_eq!(
            problems(script),
            [Problem {
                path: Some("/mnt/c/p/calc.py".into()),
                line: Some(2),
                message: "NameError: name 'x' is not defined".into(),
            }]
        );
    }

    #[test]
    fn typescript_and_other_compilers() {
        let output =
            "src/a.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.
src/b.ts:9:1 - error TS1005: ';' expected.
main.c:3:5: error: expected ';' before 'return'";
        let found = problems(output);
        assert_eq!(found.len(), 3);
        assert_eq!(
            found[0].message,
            "error TS2322: Type 'string' is not assignable to type 'number'."
        );
        assert_eq!(
            (found[1].path.as_deref(), found[1].line),
            (Some("src/b.ts"), Some(9))
        );
        assert_eq!(found[2].message, "error: expected ';' before 'return'");
    }

    #[test]
    fn condensed_with_the_line_of_code() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(
            project.path().join("src/main.rs"),
            "fn main() {\n\n\n    let x: u8 = \"a\";\n}\n",
        )
        .unwrap();

        let condensed = condense("cargo check --quiet", RUSTC, project.path(), 8);
        assert_eq!(condensed.count, 2);
        assert!(
            condensed.text.starts_with(
                "`cargo check --quiet` failed (exit code 101). 2 problems:\n\
                 1. src/main.rs:4: error[E0308]: mismatched types (expected `u8`, found `&str`)\n     \
                 4\t    let x: u8 = \"a\";\n2. src/lib.rs:2: "
            ),
            "{}",
            condensed.text
        );
        // src/lib.rs doesn't exist here: no line of code, but the problem stays.
        assert!(
            condensed.text.ends_with("(not found in this scope)"),
            "{}",
            condensed.text
        );
        assert_eq!(
            condensed.headline,
            "2 problems: src/main.rs:4: error[E0308]: mismatched types (expected `u8`, found `&str`)"
        );

        // Only one shown: the rest are counted.
        let one = condense("cargo check --quiet", RUSTC, project.path(), 1);
        assert!(
            one.text
                .ends_with("(1 more not shown. Fix these first, or run the command to see all.)")
        );
    }

    #[test]
    fn absolute_paths_are_found_in_the_project() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("calc.py"), "def run():\n    return x\n").unwrap();
        let output = "Traceback (most recent call last):\n  File \"/mnt/c/Users/x/proj/calc.py\", line 2, in run\nNameError: name 'x' is not defined";
        let condensed = condense("python calc.py", output, project.path(), 8);
        assert!(
            condensed
                .text
                .contains("1. calc.py:2: NameError: name 'x' is not defined\n     2\t    return x"),
            "{}",
            condensed.text
        );
    }

    #[test]
    fn unknown_output_goes_back_as_its_last_lines() {
        let project = tempfile::tempdir().unwrap();
        let output = format!(
            "$ make\nexit code 2\n{}",
            (1..=60)
                .map(|n| format!("line {n}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let condensed = condense("make", &output, project.path(), 8);
        assert_eq!(condensed.count, 0);
        assert!(
            condensed.text.starts_with(
                "`make` failed (exit code 2). The last 40 lines of its output:\nline 21\n"
            ),
            "{}",
            condensed.text
        );
        assert!(condensed.text.ends_with("line 60"));
    }

    #[test]
    fn go_and_ruff_problems_are_read() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join("main.go"),
            "package main\n\nfunc main() {\n\tx()\n}\n",
        )
        .unwrap();
        let output = "# example\nvet: ./main.go:4:2: undefined: x\nexit code 1";
        let condensed = condense("go vet ./...", output, project.path(), 8);
        assert_eq!(condensed.count, 1, "{}", condensed.text);
        assert!(
            condensed.text.contains("1. main.go:4: undefined: x"),
            "{}",
            condensed.text
        );

        std::fs::write(project.path().join("app.py"), "print(y)\n").unwrap();
        let output = "app.py:1:7: F821 Undefined name `y`\n\
                      ./b.py:5:1: invalid-syntax: unexpected EOF while parsing\nexit code 1";
        let condensed = condense("ruff check .", output, project.path(), 8);
        assert_eq!(condensed.count, 2, "{}", condensed.text);
        assert!(
            condensed
                .text
                .contains("2. b.py:5: invalid-syntax: unexpected EOF"),
            "{}",
            condensed.text
        );
        assert!(
            condensed
                .text
                .contains("1. app.py:1: F821 Undefined name `y`\n     1\tprint(y)"),
            "{}",
            condensed.text
        );
    }
}
