//! A hot phone, or one in Low Power Mode, is slowed down by its system, and a
//! long reply then takes minutes and heats it further. Until it cools down,
//! or Low Power Mode is off, replies are kept shorter and the model thinks
//! less. The app asks before each reply, and says what it eased.

/// How warm the device is, as iOS tells it (`ProcessInfo.thermalState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum Heat {
    Cool,
    Warm,
    /// iOS slows it down: `.serious`.
    Hot,
    /// iOS slows it down a lot: `.critical`.
    VeryHot,
}

/// How to reply now.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Easing {
    /// The longest reply, in tokens. None: as long as usual. Only for
    /// answers in words: a task's steps write files, and stay as long as
    /// they need.
    pub max_tokens: Option<u32>,
    /// How hard to think: the level you chose, or the least the model has.
    pub thinking: Option<String>,
    /// What's eased and why, to show. Empty when nothing is.
    pub note: String,
}

/// The longest reply when it's hot, or in Low Power Mode: a few paragraphs.
const SHORTER: u32 = 512;
/// And when it's very hot: one or two.
const SHORTEST: u32 = 256;

/// The least thinking a model allows, the first of these it has: a little is
/// better than none, which some models answer worse without.
const LEAST: [&str; 5] = ["low", "minimal", "none", "off", "disabled"];

/// How to reply on a device this `heat`, with Low Power Mode on or off.
/// `chosen` is the thinking level you chose (None: the model's default), of
/// the model's `levels`.
#[uniffi::export]
pub fn easing(heat: Heat, low_power: bool, chosen: Option<String>, levels: Vec<String>) -> Easing {
    let (max_tokens, why) = match (heat, low_power) {
        (Heat::VeryHot, _) => (SHORTEST, "This device is very hot"),
        (Heat::Hot, _) => (SHORTER, "This device is hot"),
        (_, true) => (SHORTER, "Low Power Mode is on"),
        _ => {
            return Easing {
                max_tokens: None,
                thinking: chosen,
                note: String::new(),
            };
        }
    };
    let already_little = chosen
        .as_deref()
        .is_some_and(|level| LEAST.contains(&level));
    let least = LEAST
        .iter()
        .find(|level| levels.iter().any(|have| have == *level))
        .map(|level| (*level).to_owned());
    let thinking = if already_little {
        chosen
    } else {
        least.or(chosen)
    };
    let until = if heat >= Heat::Hot {
        "until it cools down"
    } else {
        "while it's on"
    };
    Easing {
        max_tokens: Some(max_tokens),
        thinking,
        note: format!("{why}: replies are shorter, with less thinking, {until}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels() -> Vec<String> {
        ["off", "low", "medium", "high"].map(String::from).into()
    }

    #[test]
    fn a_cool_phone_replies_as_usual() {
        for heat in [Heat::Cool, Heat::Warm] {
            let usual = easing(heat, false, Some("high".into()), levels());
            assert_eq!(usual.max_tokens, None);
            assert_eq!(usual.thinking.as_deref(), Some("high"));
            assert!(usual.note.is_empty());
        }
    }

    #[test]
    fn a_hot_phone_replies_shorter_and_thinks_less_until_it_cools_down() {
        let hot = easing(Heat::Hot, false, Some("high".into()), levels());
        assert_eq!(hot.max_tokens, Some(512));
        assert_eq!(hot.thinking.as_deref(), Some("low"));
        assert!(hot.note.contains("cools down"), "{}", hot.note);
        let very = easing(Heat::VeryHot, true, None, levels());
        assert_eq!(very.max_tokens, Some(256));
        // Your own choice of less thinking stays.
        let off = easing(Heat::Hot, false, Some("off".into()), levels());
        assert_eq!(off.thinking.as_deref(), Some("off"));
    }

    #[test]
    fn low_power_mode_eases_replies_while_its_on() {
        let low = easing(Heat::Cool, true, None, levels());
        assert_eq!(low.max_tokens, Some(512));
        assert!(low.note.starts_with("Low Power Mode is on"), "{}", low.note);
        // A model without levels thinks as it does.
        let plain = easing(Heat::Cool, true, None, Vec::new());
        assert_eq!(plain.thinking, None);
        let only_off: Vec<String> = vec!["off".into(), "on".into()];
        let off = easing(Heat::Cool, true, Some("on".into()), only_off);
        assert_eq!(off.thinking.as_deref(), Some("off"));
    }
}
