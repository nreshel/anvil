use lines::non_empty_lines;

#[test]
fn blank_lines_go() {
    assert_eq!(non_empty_lines(" a \n\n  \nb"), vec!["a", "b"]);
}

#[test]
fn nothing() {
    assert!(non_empty_lines("").is_empty());
}
