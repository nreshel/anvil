use server::Config;

#[test]
fn the_default_address() {
    assert_eq!(Config::default().address(), "127.0.0.1:8080");
}
