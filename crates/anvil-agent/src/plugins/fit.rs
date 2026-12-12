//! Whether tool servers fit the model you use.
//!
//! Every tool's description goes into every message, so tools take room in
//! the prompt: a quarter of the model's budget is theirs (see [`room`]). And a
//! small model mixes tools up when it has many, so it gets fewer: how many is
//! guessed from the size in its name, "Qwen3.5-9B" or "llama3.2:3b". A model
//! whose name gives no size, one from the cloud say, only has the room as its
//! limit. Neither stops you: they're warnings.

use std::ops::Add;

/// The prompt's room for tools, in tokens, with this budget: a quarter.
pub fn room(budget_tokens: usize) -> usize {
    budget_tokens / 4
}

/// The size of a model, in billions of parameters, as its name gives it. A
/// mixture of experts ("30B-A3B", "8x7B") counts as between its whole size
/// and the part one token reads: the square root of the two multiplied, a
/// common rule of thumb for how well it does. None: the name doesn't say.
pub fn billions(model: &str) -> Option<f64> {
    let (mut whole, mut active, mut millions) = (None, None, None);
    let most = |known: Option<f64>, new: f64| Some(known.map_or(new, |old: f64| old.max(new)));
    let name = model.to_lowercase();
    for word in name.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
        if let Some(size) = word.strip_suffix('b') {
            if let Some(read) = size.strip_prefix('a').and_then(number) {
                // "a3b": what one token reads.
                active = most(active, read);
            } else if let Some(size) = size.strip_prefix('e').and_then(number) {
                // "e4b": how big it works, by its makers.
                whole = most(whole, size);
            } else if let Some((count, each)) = size.split_once('x')
                && let (Some(count), Some(each)) = (number(count), number(each))
            {
                // "8x7b": eight experts, of which a token reads two.
                whole = most(whole, count * each);
                active = most(active, 2.0 * each);
            } else if let Some(size) = number(size) {
                whole = most(whole, size);
            }
        } else if let Some(size) = word.strip_suffix('m').and_then(number) {
            // "270m". A context ("1m") also looks like this, so only without
            // a size in billions.
            millions = most(millions, size / 1000.0);
        }
    }
    let whole = whole.or(millions);
    match (whole, active) {
        (Some(whole), Some(active)) if active < whole => Some((whole * active).sqrt()),
        (whole, active) => whole.or(active),
    }
}

/// A plain number: digits and a point.
fn number(text: &str) -> Option<f64> {
    let plain = text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || c == '.');
    let number = plain.then(|| text.parse::<f64>().ok()).flatten()?;
    (number > 0.0).then_some(number)
}

/// About how many tools a model handles well, by its name. None: as many as
/// there's room for. Rough: a 9B model often calls the wrong one of twenty.
pub fn tools_handled(model: &str) -> Option<usize> {
    let size = billions(model)?;
    if size < 15.0 {
        Some(10)
    } else if size < 40.0 {
        Some(25)
    } else {
        None
    }
}

/// Tools that are on, or would be: how many, and about how many tokens of
/// every prompt they take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Load {
    pub tools: usize,
    pub tokens: usize,
}

impl Add for Load {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            tools: self.tools + other.tools,
            tokens: self.tokens + other.tokens,
        }
    }
}

impl<'a> FromIterator<&'a super::ToolInfo> for Load {
    fn from_iter<I: IntoIterator<Item = &'a super::ToolInfo>>(tools: I) -> Self {
        tools.into_iter().fold(Self::default(), |load, tool| Load {
            tools: load.tools + 1,
            tokens: load.tokens + tool.tokens,
        })
    }
}

/// What a model has for tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// Tokens of the prompt.
    pub tokens: usize,
    /// How many it handles well. None: as many as there's room for.
    pub tools: Option<usize>,
}

/// Whether a server's tools fit next to the ones that are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// All of them do.
    Fits,
    /// By themselves, but not with all the others: switch some off.
    Crowded,
    /// More than the model has room for, or handles well, by themselves.
    TooMany,
}

impl Room {
    /// For a model with this budget and name.
    pub fn new(budget_tokens: usize, model: &str) -> Self {
        Self {
            tokens: room(budget_tokens),
            tools: tools_handled(model),
        }
    }

    /// The model has room for these and handles them well.
    pub fn holds(&self, load: Load) -> bool {
        load.tokens <= self.tokens && self.tools.is_none_or(|most| load.tools <= most)
    }

    /// Whether `adding` fits next to `on`.
    pub fn fit(&self, adding: Load, on: Load) -> Fit {
        if !self.holds(adding) {
            Fit::TooMany
        } else if !self.holds(on + adding) {
            Fit::Crowded
        } else {
            Fit::Fits
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_size_comes_from_its_name() {
        let sizes = [
            ("Qwen3.5-9B-IQ4_XS", Some(9.0)),
            ("qwen3.5-9b", Some(9.0)),
            ("llama3.2:3b", Some(3.0)),
            ("qwen2.5:0.5b", Some(0.5)),
            ("gemma-3-27b-it-Q4_K_M.gguf", Some(27.0)),
            ("gpt-oss:20b", Some(20.0)),
            ("gemma-3-270m", Some(0.27)),
            ("gemma-3n-E4B", Some(4.0)),
            // A mixture of experts: between what it is and what it reads.
            ("Qwen3-30B-A3B-Instruct-2507", Some(90f64.sqrt())),
            // 56B in all, 14B read: 28.
            ("mixtral-8x7b", Some(28.0)),
            // A context, beside a size in billions, isn't one.
            ("Qwen2.5-7B-Instruct-1M", Some(7.0)),
            ("gpt-5", None),
            ("claude-opus", None),
            ("phi-4", None),
            ("", None),
        ];
        for (name, size) in sizes {
            let found = billions(name);
            let same = match (found, size) {
                (Some(found), Some(size)) => (found - size).abs() < 1e-9,
                (found, size) => found == size,
            };
            assert!(same, "{name}: {found:?}, not {size:?}");
        }
    }

    #[test]
    fn smaller_models_get_fewer_tools() {
        assert_eq!(tools_handled("Qwen3.5-9B"), Some(10));
        assert_eq!(tools_handled("Qwen3-30B-A3B"), Some(10));
        assert_eq!(tools_handled("gemma-3-27b"), Some(25));
        assert_eq!(tools_handled("llama-3.3-70b"), None);
        assert_eq!(tools_handled("gpt-5"), None);
    }

    #[test]
    fn a_server_fits_by_itself_and_next_to_the_others() {
        let room = Room::new(16_384, "Qwen3.5-9B");
        assert_eq!(
            room,
            Room {
                tokens: 4096,
                tools: Some(10)
            }
        );
        let load = |tools, tokens| Load { tools, tokens };
        assert_eq!(room.fit(load(3, 400), load(0, 0)), Fit::Fits);
        assert_eq!(room.fit(load(3, 400), load(8, 1000)), Fit::Crowded);
        assert_eq!(room.fit(load(3, 400), load(2, 3800)), Fit::Crowded);
        assert_eq!(room.fit(load(15, 2000), load(0, 0)), Fit::TooMany);
        assert_eq!(room.fit(load(2, 5000), load(0, 0)), Fit::TooMany);
        // A big model in the cloud: only the room counts.
        let big = Room::new(128_000, "gpt-5");
        assert_eq!(big.fit(load(60, 9000), load(20, 3000)), Fit::Fits);
    }
}
