use sizes::parse_size;

#[test]
fn a_size() {
    assert_eq!(parse_size("800x600"), Ok((800, 600)));
}

#[test]
fn spaces_are_fine() {
    assert_eq!(parse_size(" 3 x 4 "), Ok((3, 4)));
}
