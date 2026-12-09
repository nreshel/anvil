use palindrome::is_palindrome;

#[test]
fn simple_words() {
    assert!(is_palindrome("level"));
    assert!(!is_palindrome("levels"));
}

#[test]
fn case_and_punctuation_are_ignored() {
    assert!(is_palindrome("Was it a car or a cat I saw?"));
    assert!(is_palindrome("No 'x' in Nixon"));
}

#[test]
fn digits_count() {
    assert!(is_palindrome("12321"));
    assert!(!is_palindrome("123"));
}

#[test]
fn empty_is_a_palindrome() {
    assert!(is_palindrome(""));
    assert!(is_palindrome("?!"));
}
