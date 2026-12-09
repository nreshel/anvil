/// Parses "width x height", like "800x600" or " 3 x 4 ".
pub fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let (width, height) = text
        .split_once('x')
        .ok_or_else(|| format!("no 'x' in {text:?}"))?;
    let number = |part: &str| {
        part.trim()
            .parse()
            .map_err(|_| format!("{part:?} is not a number"))
    };
    Ok((number(width)?, number(height)?))
}
