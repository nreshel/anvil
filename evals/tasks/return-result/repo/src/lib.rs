/// Parses "width x height", like "800x600" or " 3 x 4 ".
pub fn parse_size(text: &str) -> (u32, u32) {
    let (width, height) = text.split_once('x').unwrap();
    (width.trim().parse().unwrap(), height.trim().parse().unwrap())
}
