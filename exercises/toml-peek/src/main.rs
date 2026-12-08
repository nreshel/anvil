//! toml-peek: prints the `[section]` headers of a TOML file.
//!
//! Milestone 0 exercise: read a file, loop over its lines, and handle errors
//! without `unwrap()`.
//!
//! Usage: `cargo run -- path\to\anvil.toml` (defaults to `anvil.toml`).

use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    // `env::args()` yields the program's own name first, so the user's first
    // argument is `nth(1)`. It returns an `Option<String>`: `Some(path)` if
    // given, `None` if not. `unwrap_or_else` supplies a default for `None`.
    // Unlike `unwrap()`, it can never panic.
    let path = env::args()
        .nth(1)
        .unwrap_or_else(|| "anvil.toml".to_string());

    // `main` only decides how the program exits; the real work is in `run`.
    // `match` forces us to handle both outcomes of the `Result`.
    match run(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // `eprintln!` writes to stderr, so errors don't mix with real output.
            eprintln!("toml-peek: {message}");
            ExitCode::FAILURE // exit code 1
        }
    }
}

/// Prints every section header in the file at `path`.
///
/// Takes `&str` (a borrowed view of text) rather than `String` (owned text):
/// `run` only needs to read the path, not keep it.
fn run(path: &str) -> Result<(), String> {
    // `read_to_string` returns `Result<String, io::Error>`.
    // `map_err` turns the io::Error into a friendlier message that names the file,
    // and `?` returns early with that error if reading failed.
    let text = fs::read_to_string(path).map_err(|err| format!("cannot read '{path}': {err}"))?;

    for header in section_headers(&text) {
        println!("{header}");
    }
    Ok(())
}

/// Returns the section header lines, like `[server]`, in file order.
///
/// The returned `&str`s borrow from `text`, so no text is copied. The compiler
/// checks that `text` lives longer than the returned Vec (that's a lifetime).
fn section_headers(text: &str) -> Vec<&str> {
    text.lines() // iterator over lines, without the line endings
        .map(str::trim) // drop leading/trailing spaces
        .filter(|line| line.starts_with('['))
        .collect() // run the iterator and gather the results into a Vec
}

// Unit tests live next to the code. `cargo test` compiles and runs them;
// normal builds leave them out (`#[cfg(test)]`).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_headers_and_skips_everything_else() {
        let text = "# a comment\n[backend]\nkind = \"x\"\n\n  [server]  \nport = 8080\n";
        assert_eq!(section_headers(text), vec!["[backend]", "[server]"]);
    }

    #[test]
    fn empty_text_has_no_headers() {
        assert!(section_headers("").is_empty());
    }

    #[test]
    fn missing_file_gives_a_friendly_error() {
        let err = run("this-file-does-not-exist.toml").unwrap_err();
        assert!(err.contains("cannot read 'this-file-does-not-exist.toml'"));
    }
}
