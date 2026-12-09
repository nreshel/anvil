use ranges::{count, inclusive};

#[test]
fn both_ends_are_included() {
    assert_eq!(inclusive(2, 5), vec![2, 3, 4, 5]);
}

#[test]
fn one_number() {
    assert_eq!(inclusive(7, 7), vec![7]);
}

#[test]
fn counting() {
    assert_eq!(count(1, 10), 10);
}
