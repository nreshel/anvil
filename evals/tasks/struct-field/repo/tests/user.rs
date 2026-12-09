use users::User;

#[test]
fn described() {
    assert_eq!(User::new("Ada", 36).describe(), "Ada (36)");
}
