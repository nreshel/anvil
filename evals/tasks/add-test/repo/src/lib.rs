/// `value`, moved into `low..=high` if it's outside.
pub fn clamp(value: i32, low: i32, high: i32) -> i32 {
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_stays() {
        assert_eq!(clamp(5, 0, 10), 5);
    }
}
