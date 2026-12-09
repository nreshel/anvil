use words::{join_words, shout};

#[test]
fn any_separator() {
    assert_eq!(join_words(&["a", "b", "c"], "-"), "a-b-c");
    assert_eq!(join_words(&["x"], ", "), "x");
}

#[test]
fn shout_still_uses_spaces() {
    assert_eq!(shout(&["x", "y"]), "X Y");
}
