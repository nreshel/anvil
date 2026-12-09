//! `@path` in a task pins a file: its text goes into the prompt up front, so
//! the model starts out knowing it instead of spending a step to read it.
//!
//! `anvil run "the test in @src/parse.rs fails"` pins `src/parse.rs`.

/// Punctuation that can stick to a path in a sentence but isn't part of it.
const AROUND: [char; 10] = ['.', ',', ';', ':', '!', '?', '(', ')', '"', '`'];

/// The paths mentioned with `@` in `task`, in order, each once.
pub fn mentions(task: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in task.split_whitespace() {
        // "(@a.rs)" and "`@a.rs`" count too.
        let word = word.trim_start_matches(AROUND);
        let Some(path) = word.strip_prefix('@') else {
            continue;
        };
        // "@src/main.rs." ends a sentence: the last dot isn't the path's.
        let path = path.trim_end_matches(AROUND);
        if !path.is_empty() && !found.iter().any(|seen| seen == path) {
            found.push(path.to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_after_an_at_sign_are_found() {
        assert_eq!(
            mentions("fix @src/main.rs, then check (@README.md) and `@a/b.py`."),
            ["src/main.rs", "README.md", "a/b.py"]
        );
    }

    #[test]
    fn emails_and_repeats_and_lone_signs_are_not_paths() {
        assert_eq!(
            mentions("mail me@example.com about @ x"),
            Vec::<String>::new()
        );
        assert_eq!(mentions("@a.rs and @a.rs again"), ["a.rs"]);
    }
}
