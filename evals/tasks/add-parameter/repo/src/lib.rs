/// Joins words with a space: ["a", "b"] gives "a b".
pub fn join_words(words: &[&str]) -> String {
    words.join(" ")
}

/// The words joined, in capitals: ["a", "b"] gives "A B".
pub fn shout(words: &[&str]) -> String {
    join_words(words).to_uppercase()
}
