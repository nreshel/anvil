//! edit: replace one piece of a file's text with new text (design rule 3).
//!
//! Small models often copy the text to replace *almost* right: other indentation,
//! a "smart" quote, one changed word. So matching goes in steps from strict to
//! loose, and stops at the first step that finds the text in exactly one place:
//! 1. **exact**: the text appears once, character for character;
//! 2. **whitespace**: line by line, ignoring differences in spaces;
//! 3. **fuzzy**: the most similar block of lines, if it's at least
//!    `fuzzy_min_similarity` alike and no other block is.
//!
//! Finding the text in more than one place is an error at every step: guessing
//! which one the model meant could change the wrong code. When nothing matches,
//! the error shows the model the most similar lines, so its next try can be right.
//!
//! An empty search text creates a new file instead.

use std::collections::BTreeSet;
use std::fs;

use similar::{ChangeTag, TextDiff};

use crate::error::ToolError;
use crate::paths::{ProjectPath, ProjectRoot};
use crate::read::read_bytes;
use crate::text::{count, cut_line, similarity};
use crate::{Settings, ToolOutput};

pub(crate) fn edit(
    root: &ProjectRoot,
    settings: &Settings,
    path: &str,
    search: &str,
    replace: &str,
) -> Result<ToolOutput, ToolError> {
    let path = root.resolve(path)?;
    root.may_write(&path)?;
    if search.is_empty() {
        return create(&path, replace);
    }
    if !path.full.exists() {
        return Err(root.not_found(&path, "To create a new file, leave search empty."));
    }
    let bytes = read_bytes(root, &path)?;
    // Unlike read_file, no "lossy" reading here: writing the � back would damage the file.
    let original = String::from_utf8(bytes).map_err(|_| {
        ToolError::Rejected(format!(
            "{} is not UTF-8 text, so Anvil won't edit it (it could damage the file)",
            path.shown
        ))
    })?;
    let file = FileText::parse(&original);

    // The model's text gets the same "\n" line endings as the file text.
    let search = search.replace("\r\n", "\n");
    let replace = replace.replace("\r\n", "\n");
    // Did the model copy read_file's line numbers? Only if the text as given isn't
    // in the file: a file could really have lines like "12<tab>..." (a table).
    let (search, replace, unnumbered) = match strip_line_numbers(&search, &replace) {
        Some((search_text, replace_text)) if !file.text.contains(&search) => {
            (search_text, replace_text, true)
        }
        _ => (search, replace, false),
    };

    let found = find(&file.text, &search, settings.fuzzy_min_similarity)
        .map_err(|miss| miss.into_error(&path.shown, &file.text, settings))?;
    let new_text = found.apply(&file.text, &replace);
    if new_text == file.text {
        return Err(ToolError::Rejected(format!(
            "this edit changes nothing: {} already has that text",
            path.shown
        )));
    }
    fs::write(&path.full, file.restore(&new_text))
        .map_err(|error| ToolError::io("write", &path.shown, &error))?;

    // Show what changed, as a unified diff (the format of `git diff`), so the
    // model and the user can check it.
    let diff = TextDiff::from_lines(&file.text, &new_text);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let unified = diff
        .unified_diff()
        .context_radius(2)
        .header(&path.shown, &path.shown)
        .to_string();
    let mut notes = String::new();
    if unnumbered {
        notes.push_str(" Line numbers copied from read_file were removed from search and replace.");
    }
    notes.push_str(&found.note());
    Ok(ToolOutput {
        exit_code: None,
        summary: format!("Edited {} +{added} -{removed}", path.shown),
        text: format!(
            "Edited {} (+{added} -{removed}).{notes}\n{}",
            path.shown,
            unified.trim_end()
        ),
    })
}

/// edit with an empty search: a new file, never an overwrite. An empty file
/// counts as new: there's no text to put in search.
fn create(path: &ProjectPath, content: &str) -> Result<ToolOutput, ToolError> {
    let empty = fs::read_to_string(&path.full).is_ok_and(|text| text.trim().is_empty());
    if path.full.exists() && !empty {
        return Err(ToolError::Rejected(format!(
            "{} already exists. To change it, put the text to replace in search; leave \
             search empty only to create a new file.",
            path.shown
        )));
    }
    if let Some(folder) = path.full.parent() {
        fs::create_dir_all(folder)
            .map_err(|error| ToolError::io("create the folder for", &path.shown, &error))?;
    }
    fs::write(&path.full, content).map_err(|error| ToolError::io("write", &path.shown, &error))?;
    let lines = content.lines().count();
    Ok(ToolOutput {
        exit_code: None,
        summary: format!("Created {} +{lines}", path.shown),
        text: format!(
            "Created {} ({}).",
            path.shown,
            count(lines, "line", "lines")
        ),
    })
}

/// A file's text, prepared for matching: no byte-order mark, and "\n" line
/// endings only. `restore` puts both back the way the file had them.
struct FileText {
    text: String,
    bom: bool,
    crlf: bool,
}

impl FileText {
    fn parse(raw: &str) -> Self {
        let (bom, body) = match raw.strip_prefix('\u{feff}') {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        let crlf = body.contains("\r\n");
        let text = if crlf {
            body.replace("\r\n", "\n")
        } else {
            body.to_string()
        };
        Self { text, bom, crlf }
    }

    fn restore(&self, text: &str) -> String {
        let body = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        if self.bom {
            format!("\u{feff}{body}")
        } else {
            body
        }
    }
}

/// Where the search text was found, and how.
#[derive(Debug)]
struct Found {
    /// Byte range in the file text.
    start: usize,
    end: usize,
    how: How,
    /// For line-by-line matches: blank lines at the start and end of the search
    /// text that were set aside for matching. The same ones are set aside from
    /// the replacement, so they don't end up in the file twice.
    blank_front: usize,
    blank_back: usize,
    /// For line-by-line matches: how to re-indent the replacement.
    indent: Option<Indent>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Exact,
    Whitespace,
    Fuzzy {
        similarity: f64,
        first_line: usize,
        last_line: usize,
    },
}

impl Found {
    /// The file text with the match replaced.
    fn apply(&self, text: &str, replace: &str) -> String {
        let (replacement, end) = if self.how == How::Exact {
            (replace.to_string(), self.end)
        } else {
            // A line-by-line match covers whole lines, without the final "\n".
            let lines: Vec<String> = replacement_lines(replace, self.blank_front, self.blank_back)
                .into_iter()
                .map(|line| match &self.indent {
                    Some(indent) => indent.apply(line),
                    None => line.to_string(),
                })
                .collect();
            let joined = lines.join("\n");
            // Deleting whole lines: take the line break after them too, or an
            // empty line would be left behind.
            let end = if joined.is_empty() && text[self.end..].starts_with('\n') {
                self.end + 1
            } else {
                self.end
            };
            (joined, end)
        };
        format!("{}{replacement}{}", &text[..self.start], &text[end..])
    }

    /// What to tell the model about a match that wasn't exact.
    fn note(&self) -> String {
        match self.how {
            How::Exact => String::new(),
            How::Whitespace => format!(
                " Matched after ignoring differences in spaces{}.",
                if self.indent.is_some() {
                    "; the replacement was re-indented to fit"
                } else {
                    ""
                }
            ),
            How::Fuzzy {
                similarity,
                first_line,
                last_line,
            } => format!(
                " No exact match: changed lines {first_line}-{last_line}, which were {:.0}% \
                 similar to the search text. Check the diff to make sure it's the right place.",
                similarity * 100.0
            ),
        }
    }
}

/// Why the search text couldn't be placed.
#[derive(Debug)]
enum Miss {
    /// Nowhere close enough. `closest` is the best guess, to show the model.
    NotFound { closest: Option<Closest> },
    /// In more than one place. `lines`: where each one starts (from 1).
    Ambiguous {
        lines: Vec<usize>,
        how: &'static str,
    },
}

/// The most similar block of lines: `len` lines from `first` (0-based).
#[derive(Debug)]
struct Closest {
    first: usize,
    len: usize,
    similarity: f64,
}

impl Miss {
    fn into_error(self, path: &str, text: &str, settings: &Settings) -> ToolError {
        let message = match self {
            Miss::Ambiguous { lines, how } => {
                let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
                format!(
                    "The search text matches {} places in {path}{how} (starting on lines {}). \
                     Include a few more lines around the place you mean, so it matches only once.",
                    lines.len(),
                    lines.join(", ")
                )
            }
            Miss::NotFound { closest } => {
                let mut message = format!("The search text was not found in {path}.");
                if let Some(closest) = closest {
                    let file_lines: Vec<&str> = text.split('\n').collect();
                    let first = closest.first + 1;
                    let last = closest.first + closest.len;
                    message.push_str(&format!(
                        " The most similar lines are {first}-{last} ({:.0}% similar):\n",
                        closest.similarity * 100.0
                    ));
                    let width = last.to_string().len();
                    for (line, number) in file_lines[closest.first..last].iter().zip(first..) {
                        let line = cut_line(line, settings.max_line_chars);
                        message.push_str(&format!("{number:>width$}\t{line}\n"));
                    }
                } else {
                    message.push(' ');
                }
                message.push_str(
                    "Copy the exact text from the file (without line numbers) into search, \
                     or read_file it again: it may have changed.",
                );
                message
            }
        };
        ToolError::Rejected(message)
    }
}

/// The three matching steps.
fn find(text: &str, search: &str, min_similarity: f64) -> Result<Found, Miss> {
    // Step 1: exact. Every place the text starts, overlapping ones included:
    // "}\n}" appears twice in "}\n}\n}", and picking either would be a guess.
    let starts = overlapping_starts(text, search);
    // Matching on a slice's shape: exactly one, none, or more.
    match starts.as_slice() {
        [start] => {
            return Ok(Found {
                start: *start,
                end: start + search.len(),
                how: How::Exact,
                blank_front: 0,
                blank_back: 0,
                indent: None,
            });
        }
        [] => {}
        many => {
            return Err(Miss::Ambiguous {
                lines: many.iter().map(|&at| line_number(text, at)).collect(),
                how: "",
            });
        }
    }

    let lines = split_lines(text);
    let loose_file: Vec<String> = lines.iter().map(|line| loosen(line.text)).collect();
    let wanted = SearchLines::new(search);
    if wanted.raw.is_empty() {
        return Err(Miss::NotFound { closest: None });
    }
    let loose_wanted: Vec<String> = wanted.raw.iter().map(|line| loosen(line)).collect();
    let n = loose_wanted.len();

    // Step 2: line by line, ignoring whitespace. `windows(n)` slides an n-line
    // frame over the file: lines 0..n, then 1..n+1, and so on.
    let hits: Vec<usize> = loose_file
        .windows(n)
        .enumerate()
        .filter(|(_, window)| *window == loose_wanted.as_slice())
        .map(|(first, _)| first)
        .collect();
    match hits.as_slice() {
        [first] => return Ok(wanted.block(&lines, *first, n, How::Whitespace)),
        [] => {}
        many => {
            return Err(Miss::Ambiguous {
                lines: many.iter().map(|first| first + 1).collect(),
                how: " when spaces are ignored",
            });
        }
    }

    // Step 3: fuzzy.
    let scored = fuzzy_candidates(&loose_file, &loose_wanted);
    if let Some(&(score, first, len)) = scored.first() {
        if score >= min_similarity {
            // Another block that doesn't overlap this one and is just as good: ambiguous.
            let rival = scored.iter().skip(1).find(|(other, start, size)| {
                *other >= min_similarity && (start + size <= first || first + len <= *start)
            });
            if let Some(&(_, rival_first, _)) = rival {
                let mut starts = vec![first + 1, rival_first + 1];
                starts.sort_unstable();
                return Err(Miss::Ambiguous {
                    lines: starts,
                    how: " (similar text)",
                });
            }
            let how = How::Fuzzy {
                similarity: score,
                first_line: first + 1,
                last_line: first + len,
            };
            return Ok(wanted.block(&lines, first, len, how));
        }
        if score >= 0.5 {
            return Err(Miss::NotFound {
                closest: Some(Closest {
                    first,
                    len,
                    similarity: score,
                }),
            });
        }
    }
    Err(Miss::NotFound {
        closest: closest_by_first_line(&loose_file, &loose_wanted),
    })
}

/// Blocks of the file that could be the model's (slightly wrong) copy, scored by
/// similarity, best first: `(score, first line, number of lines)`.
///
/// Comparing every block of a big file would be slow, so we only look near
/// "anchors": lines that match one of the search lines exactly (after
/// loosening). A real near-copy almost always gets at least one line right.
/// Around each anchor we also try a block one line shorter or longer, in case the
/// model dropped or added a line.
fn fuzzy_candidates(loose_file: &[String], wanted: &[String]) -> Vec<(f64, usize, usize)> {
    let n = wanted.len();
    // A set: the same block found from two anchors is scored once.
    let mut blocks: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (k, want) in wanted.iter().enumerate() {
        // "}" or ");" would anchor everywhere.
        if want.len() < 4 {
            continue;
        }
        let anchors: Vec<usize> = loose_file
            .iter()
            .enumerate()
            .filter(|(_, line)| *line == want)
            .map(|(j, _)| j)
            .collect();
        if anchors.len() > 20 {
            continue; // too common to point anywhere
        }
        for j in anchors {
            // If line j is the model's line k, the block starts at j - k (or one
            // line earlier or later, if a line is missing or extra before it).
            let base = j.saturating_sub(k);
            for first in [base.saturating_sub(1), base, base + 1] {
                for len in [n - 1, n, n + 1] {
                    if len > 0 && first + len <= loose_file.len() {
                        blocks.insert((first, len));
                    }
                }
            }
        }
    }
    let wanted_text = wanted.join("\n");
    let mut scored: Vec<(f64, usize, usize)> = blocks
        .into_iter()
        .map(|(first, len)| {
            let block = loose_file[first..first + len].join("\n");
            (similarity(&block, &wanted_text), first, len)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
}

/// Where `search` starts in `text`, counting overlapping places. After a hit
/// at `at`, the next look starts one character later (not after the whole
/// hit, which is what `match_indices` does).
fn overlapping_starts(text: &str, search: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    if search.is_empty() {
        return starts; // "" is "found" everywhere; callers never ask for it
    }
    let mut from = 0;
    while let Some(found) = text[from..].find(search) {
        let at = from + found;
        starts.push(at);
        // Step over one whole character: `at + 1` could land inside a
        // multi-byte one, and slicing there would panic.
        let step = text[at..].chars().next().map_or(1, char::len_utf8);
        from = at + step;
    }
    starts
}

/// When no block came close: the place where the search text's first line fits
/// best, as a hint for the model.
fn closest_by_first_line(loose_file: &[String], wanted: &[String]) -> Option<Closest> {
    let first_wanted = wanted.first()?;
    let wanted_chars = first_wanted.chars().count();
    let (score, first) = loose_file
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        // A cheap upper bound first: two texts of a and b characters share at
        // most min(a, b), so their ratio is at most 2·min/(a+b). Lines that
        // can't reach 0.5 skip the expensive comparison.
        .filter(|(_, line)| {
            let (a, b) = (line.chars().count(), wanted_chars);
            4 * a.min(b) >= a + b
        })
        .map(|(index, line)| (similarity(line, first_wanted), index))
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    // `bool::then`: Some(...) if true, None if false.
    (score >= 0.5).then(|| {
        let len = wanted.len().min(loose_file.len() - first);
        let block = loose_file[first..first + len].join("\n");
        Closest {
            first,
            len,
            similarity: similarity(&block, &wanted.join("\n")),
        }
    })
}

/// The search text split into lines for line-by-line matching.
struct SearchLines<'a> {
    /// The lines as the model wrote them, without blank lines at either end.
    raw: Vec<&'a str>,
    blank_front: usize,
    blank_back: usize,
}

impl<'a> SearchLines<'a> {
    fn new(search: &'a str) -> Self {
        let mut lines: Vec<&str> = search.split('\n').collect();
        // "a\nb\n" splits into ["a", "b", ""]: the last "" is just the final line break.
        if lines.len() > 1 && lines.last() == Some(&"") {
            lines.pop();
        }
        let blank_front = lines
            .iter()
            .take_while(|line| line.trim().is_empty())
            .count();
        if blank_front == lines.len() {
            return Self {
                raw: Vec::new(),
                blank_front,
                blank_back: 0,
            };
        }
        let blank_back = lines
            .iter()
            .rev()
            .take_while(|line| line.trim().is_empty())
            .count();
        Self {
            raw: lines[blank_front..lines.len() - blank_back].to_vec(),
            blank_front,
            blank_back,
        }
    }

    /// A match covering `len` whole lines from `first` (0-based).
    fn block(&self, lines: &[Line<'_>], first: usize, len: usize, how: How) -> Found {
        let block = &lines[first..first + len];
        let last = &block[len - 1];
        // Compare the indentation of the first non-blank line on each side.
        let file_line = block
            .iter()
            .map(|line| line.text)
            .find(|text| !text.trim().is_empty())
            .unwrap_or("");
        Found {
            start: block[0].start,
            end: last.start + last.text.len(),
            how,
            blank_front: self.blank_front,
            blank_back: self.blank_back,
            indent: indent_change(self.raw[0], file_line),
        }
    }
}

/// The replacement as lines, with the final line break dropped and up to
/// `front`/`back` blank lines set aside at either end (mirroring the search text).
fn replacement_lines(replace: &str, front: usize, back: usize) -> Vec<&str> {
    let mut lines: Vec<&str> = replace.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let drop_front = lines
        .iter()
        .take(front)
        .take_while(|line| line.trim().is_empty())
        .count();
    let lines = &lines[drop_front..];
    let drop_back = lines
        .iter()
        .rev()
        .take(back)
        .take_while(|line| line.trim().is_empty())
        .count();
    lines[..lines.len() - drop_back].to_vec()
}

/// One line of the file: where it starts in the text, and its text without "\n".
struct Line<'a> {
    start: usize,
    text: &'a str,
}

fn split_lines(text: &str) -> Vec<Line<'_>> {
    let mut start = 0;
    text.split('\n')
        .map(|piece| {
            let line = Line { start, text: piece };
            start += piece.len() + 1;
            line
        })
        .collect()
}

/// Which line (from 1) the byte position `at` is on.
fn line_number(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

/// A line as the whitespace and fuzzy steps compare it: runs of spaces and tabs
/// become one space, none at either end, and "smart" quotes and dashes become
/// plain ones (an idea from Codex: models sometimes write ’ for ').
fn loosen(line: &str) -> String {
    line.split_whitespace()
        .map(|word| word.chars().map(plain_char).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

fn plain_char(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        other => other,
    }
}

/// How to shift the replacement when the file is indented differently from the
/// model's copy. Decided from the first non-blank line on each side.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Indent {
    Add(String),
    Remove(String),
}

impl Indent {
    fn apply(&self, line: &str) -> String {
        match self {
            Indent::Add(extra) if !line.trim().is_empty() => format!("{extra}{line}"),
            Indent::Remove(extra) => line
                .strip_prefix(extra.as_str())
                .unwrap_or(line)
                .to_string(),
            _ => line.to_string(),
        }
    }
}

fn indent_change(search_line: &str, file_line: &str) -> Option<Indent> {
    let theirs = leading_space(search_line);
    let ours = leading_space(file_line);
    if theirs == ours {
        None
    } else if let Some(extra) = ours.strip_prefix(theirs) {
        Some(Indent::Add(extra.to_string()))
    } else {
        // Tabs on one side and spaces on the other: `strip_prefix` fails, and
        // we leave the replacement as the model wrote it.
        theirs
            .strip_prefix(ours)
            .map(|extra| Indent::Remove(extra.to_string()))
    }
}

fn leading_space(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// read_file shows lines as "  12<tab>code". If every line of the search text
/// starts that way, the model copied the numbers too: take them off both search
/// and replace.
fn strip_line_numbers(search: &str, replace: &str) -> Option<(String, String)> {
    // `split_once('\t')`: the text before and after the first tab, if there is one.
    let unnumber = |line: &str| -> Option<String> {
        let (number, rest) = line.split_once('\t')?;
        let digits = number.trim_start();
        let is_number = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
        is_number.then(|| rest.to_string())
    };
    let lines: Vec<&str> = search
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() || !lines.iter().all(|line| unnumber(line).is_some()) {
        return None;
    }
    let strip = |text: &str| -> String {
        text.split('\n')
            .map(|line| unnumber(line).unwrap_or_else(|| line.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Some((strip(search), strip(replace)))
}

#[cfg(test)]
mod tests {
    use super::edit as run_edit;
    use crate::fixture::{CONFIG_RS, Fixture};
    use crate::{ToolError, ToolOutput};

    fn edit(
        fx: &Fixture,
        path: &str,
        search: &str,
        replace: &str,
    ) -> Result<ToolOutput, ToolError> {
        run_edit(fx.root(), fx.settings(), path, search, replace)
    }

    #[test]
    fn an_exact_match_is_replaced_and_the_diff_shown() {
        let fx = Fixture::new();
        let out = edit(
            &fx,
            "src/config.rs",
            "let name = path.trim_end_matches(\".toml\").to_string();",
            "let name = path.to_string();",
        )
        .unwrap();
        assert_eq!(
            fx.read("src/config.rs"),
            CONFIG_RS.replace(
                "path.trim_end_matches(\".toml\").to_string()",
                "path.to_string()"
            )
        );
        assert_eq!(out.summary, "Edited src/config.rs +1 -1");
        assert!(
            out.text.starts_with(
                "Edited src/config.rs (+1 -1).\n--- src/config.rs\n+++ src/config.rs\n"
            ),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("\n+    let name = path.to_string();"),
            "{}",
            out.text
        );
    }

    #[test]
    fn text_found_twice_is_refused() {
        let fx = Fixture::new();
        let error = edit(&fx, "src/config.rs", "retries: 3 }", "retries: 5 }").unwrap_err();
        assert!(
            error.to_string().starts_with(
                "The search text matches 2 places in src/config.rs (starting on lines 8, 12)."
            ),
            "{error}"
        );
        assert_eq!(fx.read("src/config.rs"), CONFIG_RS); // untouched
    }

    #[test]
    fn overlapping_matches_count_as_two() {
        let fx = Fixture::new();
        std::fs::write(
            fx.dir.path().join("braces.rs"),
            "}
}
}
",
        )
        .unwrap();
        let error = edit(
            &fx,
            "braces.rs",
            "}
}",
            "};
}",
        )
        .unwrap_err();
        assert!(error.to_string().contains("matches 2 places"), "{error}");
        assert_eq!(super::overlapping_starts("aaa", "aa"), [0, 1]);
        assert_eq!(super::overlapping_starts("ééé", "éé"), [0, 2]);
    }

    #[test]
    fn other_indentation_matches_and_the_replacement_is_reindented() {
        let fx = Fixture::new();
        // The model dropped the function body's 4-space indentation.
        let out = edit(
            &fx,
            "src/config.rs",
            "let name = path.trim_end_matches(\".toml\").to_string();\nConfig { name, retries: 3 }",
            "let name = path.to_uppercase();\nConfig { name, retries: 5 }",
        )
        .unwrap();
        assert!(
            fx.read("src/config.rs").contains(
                "-> Config {\n    let name = path.to_uppercase();\n    Config { name, retries: 5 }\n}\n"
            ),
            "{}",
            fx.read("src/config.rs")
        );
        assert!(out.text.contains("re-indented"), "{}", out.text);
    }

    #[test]
    fn a_near_copy_matches_fuzzily_and_says_so() {
        let fx = Fixture::new();
        // to_owned instead of to_string: not in the file, but very close.
        let out = edit(
            &fx,
            "src/config.rs",
            "pub fn parse_config(path: &str) -> Config {\n    let name = path.trim_end_matches(\".toml\").to_owned();\n    Config { name, retries: 3 }\n}",
            "pub fn parse_config(path: &str) -> Config {\n    let name = path.to_owned();\n    Config { name, retries: 3 }\n}",
        )
        .unwrap();
        assert!(
            fx.read("src/config.rs")
                .contains("    let name = path.to_owned();\n")
        );
        assert!(
            out.text.contains("No exact match: changed lines 6-9"),
            "{}",
            out.text
        );
    }

    #[test]
    fn fuzzy_matching_refuses_to_guess_between_twins() {
        let fx = Fixture::new();
        // Made with the edit tool itself: an empty search creates the file.
        let twins = "pub fn scale_a(x: i32) -> i32 {\n    let factor = 2;\n    x * factor\n}\n\n\
                     pub fn scale_b(x: i32) -> i32 {\n    let factor = 2;\n    x * factor\n}\n";
        edit(&fx, "src/twins.rs", "", twins).unwrap();

        // `scale_c` is in neither, so steps 1 (exact) and 2 (whitespace) find
        // nothing. Prediction: step 3 (fuzzy) scores both blocks above the 90%
        // bar (one letter differs), sees they don't overlap, and refuses with
        // "matches 2 places ... (similar text) (starting on lines 1, 6)".
        let search = "pub fn scale_c(x: i32) -> i32 {\n    let factor = 2;\n    x * factor\n}";
        let error = edit(&fx, "src/twins.rs", search, "pub fn scale_c() {}")
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with(
                "The search text matches 2 places in src/twins.rs (similar text) \
                 (starting on lines 1, 6)."
            ),
            "{error}"
        );

        // Even when one twin is closer (scale_a matches the name), both are above
        // the bar, so it's still refused: "closer" isn't "certain".
        let closer = "pub fn scale_a(x: i32) -> i32 {\n    let factor = 3;\n    x * factor\n}";
        let error = edit(&fx, "src/twins.rs", closer, "pub fn scale_a() {}").unwrap_err();
        assert!(error.to_string().contains("(similar text)"), "{error}");

        assert_eq!(fx.read("src/twins.rs"), twins); // untouched both times
    }

    #[test]
    fn a_miss_shows_the_most_similar_lines() {
        let fx = Fixture::new();
        let error = edit(
            &fx,
            "src/config.rs",
            "pub fn parse_settings(file: String) -> Settings {\n    todo!()\n}",
            "",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("The search text was not found in src/config.rs."),
            "{error}"
        );
        assert!(error.contains("The most similar lines are 6-8"), "{error}");
        assert!(
            error.contains("\n6\tpub fn parse_config(path: &str) -> Config {"),
            "{error}"
        );
        assert_eq!(fx.read("src/config.rs"), CONFIG_RS);
    }

    #[test]
    fn copied_line_numbers_are_removed() {
        let fx = Fixture::new();
        // Exactly what read_file showed for lines 7-8.
        let out = edit(
            &fx,
            "src/config.rs",
            " 7\t    let name = path.trim_end_matches(\".toml\").to_string();\n 8\t    Config { name, retries: 3 }",
            " 7\t    let name = path.to_string();\n 8\t    Config { name, retries: 3 }",
        )
        .unwrap();
        assert!(
            fx.read("src/config.rs")
                .contains("\n    let name = path.to_string();\n")
        );
        assert!(
            out.text
                .contains("Line numbers copied from read_file were removed")
        );
    }

    #[test]
    fn deleting_lines_leaves_no_gap() {
        let fx = Fixture::new();
        // Two spaces inside, so only the whitespace step matches: it works on whole
        // lines. (An exact match of "pub retries: u32," would leave the indentation.)
        edit(&fx, "src/config.rs", "pub retries:  u32,", "").unwrap();
        assert!(
            fx.read("src/config.rs")
                .starts_with("pub struct Config {\n    pub name: String,\n}\n")
        );
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let fx = Fixture::new();
        edit(
            &fx,
            "windows.txt",
            "first line\nsecond line",
            "first line\n2nd line",
        )
        .unwrap();
        assert_eq!(
            fx.read("windows.txt"),
            "first line\r\n2nd line\r\nthird line\r\n"
        );
    }

    #[test]
    fn an_empty_search_creates_a_file_but_never_overwrites() {
        let fx = Fixture::new();
        let out = edit(&fx, "src/new/thing.rs", "", "pub fn thing() {}\n").unwrap();
        assert_eq!(out.text, "Created src/new/thing.rs (1 line).");
        assert_eq!(fx.read("src/new/thing.rs"), "pub fn thing() {}\n");

        let error = edit(&fx, "src/main.rs", "", "oops").unwrap_err();
        assert!(
            error.to_string().starts_with("src/main.rs already exists."),
            "{error}"
        );
        assert!(fx.read("src/main.rs").starts_with("mod config;"));

        std::fs::write(fx.dir.path().join("empty.md"), "\n").unwrap();
        edit(&fx, "empty.md", "", "# Notes\n").unwrap();
        assert_eq!(fx.read("empty.md"), "# Notes\n");
    }

    #[test]
    fn missing_and_binary_files_get_advice() {
        let fx = Fixture::new();
        let missing = edit(&fx, "src/nope.rs", "a", "b").unwrap_err().to_string();
        assert!(
            missing.ends_with("To create a new file, leave search empty."),
            "{missing}"
        );
        let binary = edit(&fx, "assets/logo.png", "PNG", "JPG")
            .unwrap_err()
            .to_string();
        assert!(binary.contains("binary"), "{binary}");
    }
}
