/// True if `text` reads the same backwards, ignoring case and anything that
/// isn't a letter or a digit: "Was it a car or a cat I saw?" is one.
pub fn is_palindrome(text: &str) -> bool {
    let kept: Vec<char> = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    kept.iter().eq(kept.iter().rev())
}
