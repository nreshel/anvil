use words::{join_words, shout};

#[test]
fn words_are_joined() {
    assert_eq!(join_words(&["a", "b", "c"], " "), "a b c");
}

#[test]
fn shouting() {
    assert_eq!(shout(&["hi", "there"]), "HI THERE");
}
