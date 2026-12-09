//! search: find lines matching a pattern, with ripgrep's engine.

use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};

use crate::error::ToolError;
use crate::list::walker;
use crate::paths::ProjectRoot;
use crate::text::{count, cut_line};
use crate::{Settings, ToolOutput};

pub(crate) fn search(
    root: &ProjectRoot,
    settings: &Settings,
    pattern: &str,
    path: Option<&str>,
) -> Result<ToolOutput, ToolError> {
    let base = root.resolve(path.unwrap_or("."))?;
    if !base.full.exists() {
        return Err(root.not_found(&base, ""));
    }

    // Smart case, like `rg -S`: an all-lowercase pattern ignores case; one with a
    // capital letter is exact. The line terminator tells the regex engine that a
    // match never spans two lines, which lets ripgrep search much faster.
    let mut builder = RegexMatcherBuilder::new();
    builder.case_smart(true).line_terminator(Some(b'\n'));
    // Small models often send text that isn't a valid regex, e.g. `parse_config(`
    // with an unclosed bracket. Instead of an error, search for it as plain text.
    let (matcher, as_text) = match builder.build(pattern) {
        Ok(matcher) => (matcher, false),
        Err(_) => {
            let matcher = builder
                .fixed_strings(true)
                .build(pattern)
                .map_err(|error| {
                    ToolError::Rejected(format!("can't search for `{pattern}`: {error}"))
                })?;
            (matcher, true)
        }
    };
    // Stop reading a file at its first 0 byte: it's binary, and its "lines"
    // would be noise.
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(0))
        .line_number(true)
        .build();

    let max = settings.search_max_matches;
    let mut matches: Vec<String> = Vec::new();
    let mut files = 0;
    let mut more = false;
    for entry in walker(&base.full).build() {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let shown = root.shown_for(entry.path());
        let before = matches.len();
        // The closure is called once per matching line. It borrows `matches` and
        // `more` mutably; the borrow ends when `search_path` returns, so we can
        // use them again below. Returning `Ok(false)` stops this file early.
        let result = searcher.search_path(
            &matcher,
            entry.path(),
            Lossy(|line_number, line| {
                if matches.len() >= max {
                    more = true;
                    return Ok(false);
                }
                let line = cut_line(line.trim(), settings.max_line_chars);
                matches.push(format!("{shown}:{line_number}: {line}"));
                Ok(true)
            }),
        );
        if let Err(error) = result {
            tracing::debug!(%error, file = %shown, "search skipped a file");
        }
        if matches.len() > before {
            files += 1;
        }
        if more {
            break;
        }
    }

    let place = if base.shown == "." {
        String::new()
    } else {
        format!(" in {}", base.shown)
    };
    let note = if as_text {
        " (searched as plain text: it isn't a valid regular expression)"
    } else {
        ""
    };
    if matches.is_empty() {
        return Ok(ToolOutput {
            exit_code: None,
            summary: format!("Searched `{pattern}`{place}: no matches"),
            text: format!("No matches for `{pattern}`{place}{note}."),
        });
    }
    let found = format!(
        "{}{} in {}",
        count(matches.len(), "match", "matches"),
        if more { "+" } else { "" },
        count(files, "file", "files")
    );
    let mut out = vec![format!("{found} for `{pattern}`{place}{note}:")];
    out.extend(matches);
    if more {
        out.push(
            "[more matches not shown; narrow the search with path or a more exact pattern]".into(),
        );
    }
    Ok(ToolOutput {
        exit_code: None,
        summary: format!("Searched `{pattern}`{place}: {found}"),
        text: out.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::search;
    use crate::fixture::Fixture;

    fn find(fx: &Fixture, pattern: &str, path: Option<&str>) -> String {
        search(fx.root(), fx.settings(), pattern, path)
            .unwrap()
            .text
    }

    #[test]
    fn matches_come_with_file_and_line_but_not_from_ignored_files() {
        let fx = Fixture::new();
        // build.log, target/ and .git/ also contain parse_config; they're skipped.
        assert_eq!(
            find(&fx, "parse_config", None),
            "2 matches in 2 files for `parse_config`:\n\
             src/config.rs:6: pub fn parse_config(path: &str) -> Config {\n\
             src/main.rs:5: let config = config::parse_config(\"demo.toml\");"
        );
    }

    #[test]
    fn a_regex_works_and_a_broken_one_becomes_plain_text() {
        let fx = Fixture::new();
        let text = find(&fx, r"fn \w+_config", None);
        assert!(text.starts_with("2 matches in 1 file"), "{text}");

        let text = find(&fx, "parse_config(", None);
        assert!(text.contains("searched as plain text"), "{text}");
        assert!(text.contains("src/config.rs:6:"), "{text}");
    }

    #[test]
    fn lowercase_ignores_case() {
        let fx = Fixture::new();
        assert!(find(&fx, "struct config", None).contains("src/config.rs:1: pub struct Config {"));
        // A capital letter makes it exact: "CONFIG" appears nowhere.
        assert!(find(&fx, "CONFIG", None).starts_with("No matches"));
    }

    #[test]
    fn a_path_narrows_the_search() {
        let fx = Fixture::new();
        let text = find(&fx, "double", Some("src/util"));
        assert_eq!(
            text,
            "1 match in 1 file for `double` in src/util:\n\
             src/util/mod.rs:1: pub fn double(x: i32) -> i32 {"
        );
    }

    #[test]
    fn binary_files_are_skipped_and_many_matches_are_cut() {
        let fx = Fixture::with(|s| s.search_max_matches = 1);
        // The PNG header contains "PNG", but the file is binary.
        assert!(find(&fx, "PNG", None).starts_with("No matches"));
        let text = find(&fx, "config", None);
        assert!(text.starts_with("1 match+ in 1 file"), "{text}");
        assert!(
            text.ends_with("narrow the search with path or a more exact pattern]"),
            "{text}"
        );
    }
}
