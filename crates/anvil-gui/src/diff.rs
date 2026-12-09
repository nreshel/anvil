//! The Changes panel's diff: which lines went, which came, side by side.
//!
//! The text diff itself is `similar`'s (already used by the edit tool); this
//! file turns it into what the panel draws: hunks of changed lines with a
//! little context, and rows that pair a removed line with the line that
//! replaced it.

use similar::{Algorithm, ChangeTag, DiffTag, TextDiff, capture_diff_slices, diff_ratio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Same,
    Removed,
    Added,
}

/// One line of a diff, with its line numbers in the old and the new file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
}

/// Changed lines with up to `context` unchanged ones around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub lines: Vec<Line>,
}

/// One row of the side-by-side view: the old line on the left, the new on
/// the right. A line only removed has nothing on the right, and so on.
pub type Row = (Option<Line>, Option<Line>);

/// The hunks between two versions of a file.
pub fn hunks(old: &str, new: &str, context: usize) -> Vec<Hunk> {
    // Windows line endings on one side only would make every line differ.
    let (old, new) = (old.replace("\r\n", "\n"), new.replace("\r\n", "\n"));
    let diff = TextDiff::from_lines(&old, &new);
    diff.grouped_ops(context)
        .iter()
        .map(|group| Hunk {
            lines: group
                .iter()
                .flat_map(|op| diff.iter_changes(op))
                .map(|change| Line {
                    kind: match change.tag() {
                        ChangeTag::Equal => Kind::Same,
                        ChangeTag::Delete => Kind::Removed,
                        ChangeTag::Insert => Kind::Added,
                    },
                    // Indexes count from 0; line numbers from 1.
                    old: change.old_index().map(|i| i + 1),
                    new: change.new_index().map(|i| i + 1),
                    text: change.value().trim_end_matches('\n').to_string(),
                })
                .collect(),
        })
        .collect()
}

/// The file with only the `accepted` hunks applied: each rejected hunk keeps
/// the old lines. `accepted[i]` is for the i-th hunk of `hunks(old, new,
/// context)`, with the same `context` (hunks close together merge into one,
/// so the context decides what a hunk is). A missing entry counts as accepted.
pub fn merge(old: &str, new: &str, context: usize, accepted: &[bool]) -> String {
    let crlf = new.contains("\r\n");
    let (old, new) = (old.replace("\r\n", "\n"), new.replace("\r\n", "\n"));
    let diff = TextDiff::from_lines(&old, &new);
    // Each line with its "\n".
    let old_lines: Vec<&str> = diff.iter_old_slices().collect();
    let new_lines: Vec<&str> = diff.iter_new_slices().collect();
    let mut merged = String::with_capacity(new.len());
    // The next old line not yet copied.
    let mut next = 0;
    for (hunk, group) in diff.grouped_ops(context).iter().enumerate() {
        let take_new = accepted.get(hunk).copied().unwrap_or(true);
        for op in group {
            if op.tag() == DiffTag::Equal {
                continue;
            }
            let (old_range, new_range) = (op.old_range(), op.new_range());
            // Unchanged lines up to this change: the same on both sides.
            merged.extend(old_lines[next..old_range.start].iter().copied());
            let lines = if take_new {
                &new_lines[new_range]
            } else {
                &old_lines[old_range.clone()]
            };
            merged.extend(lines.iter().copied());
            next = old_range.end;
        }
    }
    merged.extend(old_lines[next..].iter().copied());
    if crlf {
        merged = merged.replace('\n', "\r\n");
    }
    merged
}

/// Lines added and removed, over all hunks: the "+12 −3" next to a file.
pub fn counts(hunks: &[Hunk]) -> (usize, usize) {
    let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
    lines.fold((0, 0), |(added, removed), line| match line.kind {
        Kind::Added => (added + 1, removed),
        Kind::Removed => (added, removed + 1),
        Kind::Same => (added, removed),
    })
}

/// A hunk as side-by-side rows. Each run of removed lines is paired with the
/// run of added lines right after it, so a changed line sits next to its
/// replacement.
pub fn side_by_side(hunk: &Hunk) -> Vec<Row> {
    let mut rows = Vec::new();
    let (mut removed, mut added): (Vec<Line>, Vec<Line>) = (Vec::new(), Vec::new());
    // Pairs up what's waiting: the longer side gets empty cells opposite.
    let flush = |rows: &mut Vec<Row>, removed: &mut Vec<Line>, added: &mut Vec<Line>| {
        let n = removed.len().max(added.len());
        let mut left = removed.drain(..);
        let mut right = added.drain(..);
        for _ in 0..n {
            rows.push((left.next(), right.next()));
        }
    };
    for line in &hunk.lines {
        match line.kind {
            Kind::Removed => {
                // A removal after additions starts a new pair.
                if !added.is_empty() {
                    flush(&mut rows, &mut removed, &mut added);
                }
                removed.push(line.clone());
            }
            Kind::Added => added.push(line.clone()),
            Kind::Same => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push((Some(line.clone()), Some(line.clone())));
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

/// A hunk as one column: each run of removed lines, then the lines that
/// replaced them. A changed line comes with the text it's compared to.
pub fn unified(hunk: &Hunk) -> Vec<(Line, Option<String>)> {
    let mut rows = Vec::new();
    let mut rest = side_by_side(hunk).into_iter().peekable();
    while let Some((left, right)) = rest.next() {
        if left.as_ref().is_some_and(|line| line.kind == Kind::Same) {
            rows.extend(left.map(|line| (line, None)));
            continue;
        }
        // A run of changed rows: its old side, then its new one.
        let mut run = vec![(left, right)];
        while let Some(row) =
            rest.next_if(|(left, _)| !left.as_ref().is_some_and(|line| line.kind == Kind::Same))
        {
            run.push(row);
        }
        let text = |line: &Option<Line>| line.as_ref().map(|line| line.text.clone());
        for (left, right) in &run {
            rows.extend(left.clone().map(|line| (line, text(right))));
        }
        for (left, right) in &run {
            rows.extend(right.clone().map(|line| (line, text(left))));
        }
    }
    rows
}

/// The parts of `line` that differ from `other`, as ranges of letters. None
/// when the two have little in common: marking nearly all of a line says
/// nothing.
pub fn changed_parts(line: &str, other: &str) -> Vec<(usize, usize)> {
    let (old, new) = (tokens(other), tokens(line));
    let ops = capture_diff_slices(Algorithm::Myers, &old, &new);
    if diff_ratio(&ops, old.len(), new.len()) < 0.5 {
        return Vec::new();
    }
    let letters = |tokens: &[&str]| tokens.iter().map(|t| t.chars().count()).sum::<usize>();
    ops.iter()
        .filter(|op| op.tag() != DiffTag::Equal && !op.new_range().is_empty())
        .map(|op| {
            let range = op.new_range();
            let from = letters(&new[..range.start]);
            (from, from + letters(&new[range]))
        })
        .collect()
}

/// A line of code in pieces: names and numbers whole, spaces together, each
/// other sign on its own. Comparing pieces finds `..` becoming `..=`.
fn tokens(line: &str) -> Vec<&str> {
    let kind = |letter: char| match letter {
        c if c.is_alphanumeric() || c == '_' => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    let mut found = Vec::new();
    let mut start = 0;
    let mut letters = line.char_indices().peekable();
    while let Some((_, letter)) = letters.next() {
        let Some(&(at, next)) = letters.peek() else {
            break;
        };
        if kind(letter) != kind(next) || kind(letter) == 2 {
            found.push(&line[start..at]);
            start = at;
        }
    }
    if start < line.len() {
        found.push(&line[start..]);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\n";

    #[test]
    fn a_changed_line_with_its_context() {
        let new = OLD.replace("d\n", "D\n");
        let found = hunks(OLD, &new, 1);
        assert_eq!(found.len(), 1);
        let shown: Vec<(Kind, &str)> = found[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (Kind::Same, "c"),
                (Kind::Removed, "d"),
                (Kind::Added, "D"),
                (Kind::Same, "e")
            ]
        );
        assert_eq!(
            (found[0].lines[1].old, found[0].lines[1].new),
            (Some(4), None)
        );
        assert_eq!(counts(&found), (1, 1));
    }

    #[test]
    fn far_apart_changes_are_separate_hunks() {
        let new = OLD.replace("a\n", "A\n").replace("h\n", "H\nI\n");
        let found = hunks(OLD, &new, 1);
        assert_eq!(found.len(), 2);
        assert_eq!(counts(&found), (3, 2));
    }

    #[test]
    fn windows_line_endings_are_not_a_change() {
        let crlf = OLD.replace('\n', "\r\n");
        assert!(hunks(OLD, &crlf, 3).is_empty());
    }

    #[test]
    fn merge_keeps_only_the_accepted_hunks() {
        let new = OLD.replace("a\n", "A\n").replace("h\n", "H\nI\n");
        assert_eq!(merge(OLD, &new, 1, &[true, true]), new);
        assert_eq!(merge(OLD, &new, 1, &[false, false]), OLD);
        assert_eq!(
            merge(OLD, &new, 1, &[false, true]),
            OLD.replace("h\n", "H\nI\n")
        );
        assert_eq!(
            merge(OLD, &new, 1, &[true, false]),
            OLD.replace("a\n", "A\n")
        );
    }

    #[test]
    fn merge_keeps_windows_line_endings() {
        let old = "a\r\nb\r\n";
        let new = "a\r\nB\r\n";
        assert_eq!(merge(old, new, 1, &[true]), new);
        assert_eq!(merge(old, new, 1, &[false]), old);
    }

    #[test]
    fn side_by_side_pairs_a_line_with_its_replacement() {
        let new = "a\nB1\nB2\nc\n";
        let hunk = &hunks("a\nb\nc\n", new, 1)[0];
        let pairs = side_by_side(hunk);
        let rows: Vec<(Option<&str>, Option<&str>)> = pairs
            .iter()
            .map(|(left, right)| {
                (
                    left.as_ref().map(|l| l.text.as_str()),
                    right.as_ref().map(|l| l.text.as_str()),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Some("a"), Some("a")),
                (Some("b"), Some("B1")),
                (None, Some("B2")),
                (Some("c"), Some("c")),
            ]
        );
    }

    #[test]
    fn unified_puts_the_old_lines_before_the_new() {
        let hunk = &hunks("a\nb\nc\nd\n", "a\nB\nC\nC2\nd\n", 1)[0];
        let rows = unified(hunk);
        let shown: Vec<(Kind, &str, Option<&str>)> = rows
            .iter()
            .map(|(line, other)| (line.kind, line.text.as_str(), other.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (Kind::Same, "a", None),
                (Kind::Removed, "b", Some("B")),
                (Kind::Removed, "c", Some("C")),
                (Kind::Added, "B", Some("b")),
                (Kind::Added, "C", Some("c")),
                (Kind::Added, "C2", None),
                (Kind::Same, "d", None),
            ]
        );
    }

    #[test]
    fn the_changed_part_of_a_line_is_found() {
        let (old, new) = ("    (start..end).collect()", "    (start..=end).collect()");
        let marked: Vec<String> = changed_parts(new, old)
            .iter()
            .map(|(from, to)| new.chars().skip(*from).take(to - from).collect())
            .collect();
        assert_eq!(marked, ["="]);
        assert!(changed_parts("fn one() {}", "struct Two;").is_empty());
        assert!(changed_parts("same", "same").is_empty());
    }
}
