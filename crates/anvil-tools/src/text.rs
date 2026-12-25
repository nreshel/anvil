//! Small text helpers the tools share.

use std::borrow::Cow;
use std::time::Duration;

use similar::TextDiff;

/// How alike two texts are, from 0.0 (nothing in common) to 1.0 (equal),
/// comparing them character by character.
///
/// The diff gets a time limit: comparing two long texts that have nothing in
/// common is slow, and past the limit `similar` gives a rough answer instead.
/// For the short or nearly equal texts we compare, it never gets near it.
pub fn similarity(a: &str, b: &str) -> f64 {
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(100))
        .diff_chars(a, b);
    f64::from(diff.ratio())
}

/// Cuts a line after `max_chars` characters and says how much is missing.
///
/// Characters, not bytes: "é" is 2 bytes in UTF-8, and slicing a `str` in the
/// middle of a character panics. `char_indices` gives the byte position where
/// each character starts, so `&line[..byte]` is always a safe cut.
///
/// `Cow` ("clone on write") lets us return the line itself when it's short
/// enough (`Borrowed`, no copy) and a new `String` only when we change it.
pub fn cut_line(line: &str, max_chars: usize) -> Cow<'_, str> {
    match line.char_indices().nth(max_chars) {
        None => Cow::Borrowed(line),
        Some((byte, _)) => {
            let rest = line[byte..].chars().count();
            Cow::Owned(format!("{}… [{rest} more characters]", &line[..byte]))
        }
    }
}

/// 1234 -> "1.2 KB".
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    // `as f64` can lose precision above 2^53 bytes; for "about how big" that's fine.
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

/// `count(1, "match", "matches")` -> "1 match"; `count(3, ...)` -> "3 matches".
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What changed from `old` to `new`, for people: each line that went with a
/// `-`, each that came with a `+`, and a few around them. "…" stands for the
/// lines in between.
pub fn changes(old: &str, new: &str) -> String {
    const AROUND: usize = 2;
    let diff = TextDiff::from_lines(old, new);
    let mut text = String::new();
    for (index, group) in diff.grouped_ops(AROUND).iter().enumerate() {
        if index > 0 {
            text.push_str("…\n");
        }
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let line = change.value().trim_end_matches(['\r', '\n']);
            text.push_str(&format!("{}{line}\n", change.tag()));
        }
    }
    text.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_goes_from_zero_to_one() {
        assert!((similarity("abc", "abc") - 1.0).abs() < f64::EPSILON);
        assert!(similarity("abc", "xyz") < 0.01);
        let close = similarity("src/config.rs", "src/confg.rs");
        assert!(close > 0.9, "{close}");
    }

    #[test]
    fn cut_line_counts_characters_not_bytes() {
        assert_eq!(cut_line("short", 10), "short");
        // 6 characters, 9 bytes: cutting at byte 4 would split "é" and panic.
        assert_eq!(cut_line("ééé abc", 3), "ééé… [4 more characters]");
    }

    #[test]
    fn changes_show_the_lines_that_differ_and_a_few_around_them() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni";
        let new = "A\nb\nc\nd\ne\nf\ng\nh\nI";
        assert_eq!(changes(old, new), "-a\n+A\n b\n c\n…\n g\n h\n-i\n+I");
        assert_eq!(changes(old, old), "");
    }

    #[test]
    fn sizes_and_counts_read_naturally() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(count(1, "file", "files"), "1 file");
        assert_eq!(count(0, "file", "files"), "0 files");
    }
}
