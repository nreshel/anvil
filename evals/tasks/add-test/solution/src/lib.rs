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

    #[test]
    fn below_goes_up() {
        assert_eq!(clamp(-3, 0, 10), 0);
    }

    #[test]
    fn above_comes_down() {
        assert_eq!(clamp(42, 0, 10), 10);
    }
}
