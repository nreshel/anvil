//! read_file: a file's lines, numbered like `cat -n`.

use std::fs;
use std::io::ErrorKind;

use crate::error::ToolError;
use crate::paths::{ProjectPath, ProjectRoot};
use crate::text::cut_line;
use crate::{Settings, ToolOutput};

pub(crate) fn read_file(
    root: &ProjectRoot,
    settings: &Settings,
    path: &str,
    start_line: Option<u32>,
    end_line: Option<u32>,
) -> Result<ToolOutput, ToolError> {
    let path = root.resolve_to_read(path)?;
    let bytes = read_bytes(root, &path)?;
    // Not valid UTF-8? Show it anyway, with � for the bad bytes: reading is
    // harmless. (edit is stricter: it refuses, so it can't corrupt the file.)
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text); // byte-order mark
    // `lines()` splits on "\n" and also drops a "\r" before it (Windows endings).
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return Ok(ToolOutput {
            exit_code: None,
            summary: format!("Read {} (empty)", path.shown),
            text: format!("{} is empty.", path.shown),
        });
    }

    // From here on, line numbers count from 1, like the model sees them.
    // `u32 as usize` can't lose anything on a 32- or 64-bit machine.
    let first = start_line.map_or(1, |n| n as usize);
    if first > total {
        return Err(ToolError::Rejected(format!(
            "{} has {total} lines, so start_line {first} is past the end",
            path.shown
        )));
    }
    let wanted_last = end_line.map_or(total, |n| (n as usize).min(total));
    let last = wanted_last.min(first + settings.read_max_lines - 1);

    // Right-align the numbers: "  9", " 10", ... The tab after each number is
    // how edit recognizes numbers the model copied by mistake.
    let width = last.to_string().len();
    let mut out = vec![format!("{} (lines {first}-{last} of {total}):", path.shown)];
    // `zip(first..)` pairs each line with its number: an endless range that
    // stops when the lines run out.
    for (line, number) in lines[first - 1..last].iter().zip(first..) {
        out.push(format!(
            "{number:>width$}\t{}",
            cut_line(line, settings.max_line_chars)
        ));
    }
    if last < wanted_last {
        out.push(format!(
            "[{} more lines not shown; read_file again with start_line {}]",
            wanted_last - last,
            last + 1
        ));
    }
    Ok(ToolOutput {
        exit_code: None,
        summary: format!("Read {}, lines {first}-{last} of {total}", path.shown),
        text: out.join("\n"),
    })
}

/// Reads a file's bytes for read_file and edit, with the errors a model can act
/// on: it doesn't exist (with similar names), it's a folder, it's binary.
pub(crate) fn read_bytes(root: &ProjectRoot, path: &ProjectPath) -> Result<Vec<u8>, ToolError> {
    match fs::metadata(&path.full) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(root.not_found(path, ""));
        }
        Err(error) => return Err(ToolError::io("read", &path.shown, &error)),
        Ok(meta) if meta.is_dir() => {
            return Err(ToolError::Rejected(format!(
                "{} is a folder, not a file; use list_dir to see what's inside",
                path.shown
            )));
        }
        Ok(_) => {}
    }
    let bytes = fs::read(&path.full).map_err(|error| ToolError::io("read", &path.shown, &error))?;
    if looks_binary(&bytes) {
        return Err(ToolError::Rejected(format!(
            "{} looks like a binary file, not text, so it can't be shown or edited",
            path.shown
        )));
    }
    Ok(bytes)
}

/// The rule git and ripgrep use: a 0 byte near the start means "not text".
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&byte| byte == 0)
}

#[cfg(test)]
mod tests {
    use super::read_file;
    use crate::error::ToolError;
    use crate::fixture::Fixture;

    fn read(
        fx: &Fixture,
        path: &str,
        start: Option<u32>,
        end: Option<u32>,
    ) -> Result<String, ToolError> {
        read_file(fx.root(), fx.settings(), path, start, end).map(|out| out.text)
    }

    #[test]
    fn a_whole_file_comes_back_numbered() {
        let fx = Fixture::new();
        let text = read(&fx, "src/config.rs", None, None).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "src/config.rs (lines 1-13 of 13):");
        assert_eq!(lines[1], " 1\tpub struct Config {");
        assert_eq!(lines[6], " 6\tpub fn parse_config(path: &str) -> Config {");
        assert_eq!(lines.len(), 14);
    }

    #[test]
    fn a_range_is_just_those_lines() {
        let fx = Fixture::new();
        let text = read(&fx, "src/config.rs", Some(6), Some(8)).unwrap();
        assert_eq!(
            text,
            "src/config.rs (lines 6-8 of 13):\n\
             6\tpub fn parse_config(path: &str) -> Config {\n\
             7\t    let name = path.trim_end_matches(\".toml\").to_string();\n\
             8\t    Config { name, retries: 3 }"
        );
        // An end past the last line just means "to the end".
        let text = read(&fx, "src/config.rs", Some(12), Some(500)).unwrap();
        assert!(
            text.starts_with("src/config.rs (lines 12-13 of 13)"),
            "{text}"
        );
    }

    #[test]
    fn a_start_past_the_end_says_how_long_the_file_is() {
        let fx = Fixture::new();
        let error = read(&fx, "src/config.rs", Some(50), None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "src/config.rs has 13 lines, so start_line 50 is past the end"
        );
    }

    #[test]
    fn long_files_are_cut_with_directions_for_more() {
        let fx = Fixture::with(|s| s.read_max_lines = 5);
        let text = read(&fx, "src/config.rs", None, None).unwrap();
        assert!(
            text.starts_with("src/config.rs (lines 1-5 of 13):"),
            "{text}"
        );
        assert!(
            text.ends_with("[8 more lines not shown; read_file again with start_line 6]"),
            "{text}"
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let fx = Fixture::with(|s| s.max_line_chars = 10);
        let text = read(&fx, "src/config.rs", Some(1), Some(1)).unwrap();
        // "pub struct Config {" is 19 characters: 10 shown, 9 cut.
        assert!(
            text.ends_with("1\tpub struct… [9 more characters]"),
            "{text}"
        );
    }

    #[test]
    fn windows_line_endings_are_not_shown() {
        let fx = Fixture::new();
        let text = read(&fx, "windows.txt", None, None).unwrap();
        assert!(!text.contains('\r'), "{text:?}");
        assert!(text.ends_with("3\tthird line"), "{text:?}");
    }

    #[test]
    fn folders_binaries_and_typos_get_advice() {
        let fx = Fixture::new();
        let folder = read(&fx, "src", None, None).unwrap_err().to_string();
        assert!(folder.contains("use list_dir"), "{folder}");
        let binary = read(&fx, "assets/logo.png", None, None)
            .unwrap_err()
            .to_string();
        assert!(binary.contains("binary"), "{binary}");
        let typo = read(&fx, "src/mian.rs", None, None)
            .unwrap_err()
            .to_string();
        assert!(typo.contains("Similar names: src/main.rs"), "{typo}");
    }
}
