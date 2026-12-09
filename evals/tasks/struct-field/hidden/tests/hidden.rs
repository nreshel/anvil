use users::User;

#[test]
fn no_email_at_first() {
    assert_eq!(User::new("Bo", 5).email, None);
}

#[test]
fn with_an_email() {
    let user = User::new("Ada", 36).with_email("ada@example.com");
    assert_eq!(user.email.as_deref(), Some("ada@example.com"));
    assert_eq!(user.describe(), "Ada (36) <ada@example.com>");
}
