//! Reviewing what Agent mode changed, as the desktop's Changes panel does:
//! hunk by hunk, each one kept or undone.
//!
//! On a computer the agent works in a sandbox and you apply what you keep. On
//! a phone it changes the files themselves (`Model::work` keeps each one's
//! earlier text), so undoing a hunk writes the file back with that hunk's old
//! lines.

use similar::{ChangeTag, DiffTag, TextDiff};

/// Unchanged lines shown around each hunk, as on a computer.
const CONTEXT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LineKind {
    Same,
    Removed,
    Added,
}

/// One line of a diff, with its line numbers in the old and the new text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

/// Changed lines with a few unchanged ones around them.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Hunk {
    pub lines: Vec<DiffLine>,
}

/// The hunks between a file's earlier text and its text now.
#[uniffi::export]
pub fn diff(before: String, after: String) -> Vec<Hunk> {
    // Windows line endings on one side only would make every line differ.
    let (before, after) = (before.replace("\r\n", "\n"), after.replace("\r\n", "\n"));
    let diff = TextDiff::from_lines(&before, &after);
    let number = |index: Option<usize>| index.map(|i| u32::try_from(i + 1).unwrap_or(u32::MAX));
    diff.grouped_ops(CONTEXT)
        .iter()
        .map(|group| Hunk {
            lines: group
                .iter()
                .flat_map(|op| diff.iter_changes(op))
                .map(|change| DiffLine {
                    kind: match change.tag() {
                        ChangeTag::Equal => LineKind::Same,
                        ChangeTag::Delete => LineKind::Removed,
                        ChangeTag::Insert => LineKind::Added,
                    },
                    old: number(change.old_index()),
                    new: number(change.new_index()),
                    text: change.value().trim_end_matches('\n').to_owned(),
                })
                .collect(),
        })
        .collect()
}

/// The text with only the `kept` hunks of `diff(before, after)`: each other
/// one has its earlier lines back. A missing entry counts as kept.
#[uniffi::export]
pub fn merge(before: String, after: String, kept: Vec<bool>) -> String {
    let crlf = after.contains("\r\n");
    let (before, after) = (before.replace("\r\n", "\n"), after.replace("\r\n", "\n"));
    let diff = TextDiff::from_lines(&before, &after);
    // Each line with its "\n".
    let old: Vec<&str> = diff.iter_old_slices().collect();
    let new: Vec<&str> = diff.iter_new_slices().collect();
    let mut merged = String::with_capacity(after.len());
    // The next old line not yet copied.
    let mut next = 0;
    for (hunk, group) in diff.grouped_ops(CONTEXT).iter().enumerate() {
        let keep = kept.get(hunk).copied().unwrap_or(true);
        for op in group {
            if op.tag() == DiffTag::Equal {
                continue;
            }
            let (old_range, new_range) = (op.old_range(), op.new_range());
            merged.extend(old[next..old_range.start].iter().copied());
            let lines = if keep {
                &new[new_range]
            } else {
                &old[old_range.clone()]
            };
            merged.extend(lines.iter().copied());
            next = old_range.end;
        }
    }
    merged.extend(old[next..].iter().copied());
    if crlf {
        merged = merged.replace('\n', "\r\n");
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(lines: std::ops::Range<u32>) -> String {
        lines.map(|n| format!("line {n}\n")).collect()
    }

    #[test]
    fn far_apart_changes_are_two_hunks() {
        let before = numbered(1..21);
        let after = before
            .replace("line 2\n", "line two\n")
            .replace("line 18\n", "");
        let hunks = diff(before, after);
        assert_eq!(hunks.len(), 2);
        let first = &hunks[0].lines;
        assert_eq!(first[0].text, "line 1");
        let removed = first.iter().find(|line| line.kind == LineKind::Removed);
        let added = first.iter().find(|line| line.kind == LineKind::Added);
        assert_eq!(removed.unwrap().old, Some(2));
        assert_eq!(added.unwrap().text, "line two");
        assert!(
            hunks[1]
                .lines
                .iter()
                .all(|line| line.kind != LineKind::Added)
        );
    }

    #[test]
    fn undoing_one_hunk_keeps_the_other() {
        let before = numbered(1..21);
        let after = before
            .replace("line 2\n", "line two\n")
            .replace("line 18\n", "");
        let first_undone = merge(before.clone(), after.clone(), vec![false, true]);
        assert_eq!(first_undone, before.replace("line 18\n", ""));
        let second_undone = merge(before.clone(), after.clone(), vec![true, false]);
        assert_eq!(second_undone, before.replace("line 2\n", "line two\n"));
        assert_eq!(merge(before.clone(), after.clone(), vec![]), after);
        assert_eq!(merge(before.clone(), after, vec![false, false]), before);
    }

    #[test]
    fn a_new_file_is_one_hunk_of_added_lines() {
        let hunks = diff(String::new(), "fresh\n".into());
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines.len(), 1);
        assert_eq!(hunks[0].lines[0].kind, LineKind::Added);
        assert_eq!(hunks[0].lines[0].new, Some(1));
    }

    #[test]
    fn windows_line_endings_stay() {
        let before = "a\r\nb\r\n".to_owned();
        let after = "a\r\nB\r\n".to_owned();
        assert_eq!(diff(before.clone(), after.clone()).len(), 1);
        assert_eq!(merge(before.clone(), after, vec![false]), before);
    }
}
