/// Joins words with `separator`: ["a", "b"] and "-" give "a-b".
pub fn join_words(words: &[&str], separator: &str) -> String {
    words.join(separator)
}

/// The words joined, in capitals: ["a", "b"] gives "A B".
pub fn shout(words: &[&str]) -> String {
    join_words(words, " ").to_uppercase()
}
