/// Something about `n`.
pub fn mystery(n: u64) -> u64 {
    (1..=n).filter(|k| n % k == 0).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small() {
        assert_eq!(mystery(1), 1);
        assert_eq!(mystery(6), 12);
    }
}
