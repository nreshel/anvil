use numbers::clamp;

#[test]
fn clamp_still_works() {
    assert_eq!(clamp(-1, 0, 3), 0);
    assert_eq!(clamp(9, 0, 3), 3);
    assert_eq!(clamp(2, 0, 3), 2);
}
