use sizes::parse_size;

#[test]
fn good_input() {
    assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
}

#[test]
fn bad_input_is_an_error_not_a_panic() {
    assert!(parse_size("800").is_err());
    assert!(parse_size("ax600").is_err());
    assert!(parse_size("800x").is_err());
    assert!(parse_size("").is_err());
}
