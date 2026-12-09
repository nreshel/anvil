/// The numbers from `start` to `end`, both included.
pub fn inclusive(start: u32, end: u32) -> Vec<u32> {
    (start..=end).collect()
}

/// How many numbers `inclusive(start, end)` has.
pub fn count(start: u32, end: u32) -> usize {
    inclusive(start, end).len()
}
