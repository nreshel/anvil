use shop::{Item, calc_total};

fn item(cents: u64, quantity: u32) -> Item {
    Item {
        name: "thing".to_string(),
        cents,
        quantity,
    }
}

#[test]
fn an_empty_cart_costs_nothing() {
    assert_eq!(calc_total(&[]), 0);
}

#[test]
fn quantities_multiply() {
    assert_eq!(calc_total(&[item(250, 2), item(100, 1)]), 600);
}
