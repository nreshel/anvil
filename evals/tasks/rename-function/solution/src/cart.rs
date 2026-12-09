/// One line in a shopping cart.
pub struct Item {
    pub name: String,
    pub cents: u64,
    pub quantity: u32,
}

/// The price of everything in the cart, in cents.
pub fn total_cents(items: &[Item]) -> u64 {
    items
        .iter()
        .map(|item| item.cents * u64::from(item.quantity))
        .sum()
}
