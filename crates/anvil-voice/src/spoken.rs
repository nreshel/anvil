//! Numbers, units and signs as words: the model reads "45°F" as "forty five",
//! and "3.5" as "three five". Fully in English; in some other languages the
//! common ones. The rest is left as it is.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// What a language calls these.
struct Words {
    code: &'static str,
    /// °C, °F and °.
    degrees: [&'static str; 3],
    /// € and £.
    money: [&'static str; 2],
    /// What's between a number and its decimals, written as this and said as
    /// that.
    decimals: (char, &'static str),
    /// + = × & < and >.
    signs: [&'static str; 6],
}

#[rustfmt::skip]
const WORDS: [Words; 7] = [
    Words {
        code: "en",
        degrees: ["degrees Celsius", "degrees Fahrenheit", "degrees"],
        money: ["euros", "pounds"],
        decimals: ('.', "point"),
        signs: ["plus", "equals", "times", "and", "less than", "more than"],
    },
    Words {
        code: "fr",
        degrees: ["degrés Celsius", "degrés Fahrenheit", "degrés"],
        money: ["euros", "livres"],
        decimals: (',', "virgule"),
        signs: ["plus", "égale", "fois", "et", "inférieur à", "supérieur à"],
    },
    Words {
        code: "es",
        degrees: ["grados Celsius", "grados Fahrenheit", "grados"],
        money: ["euros", "libras"],
        decimals: (',', "coma"),
        signs: ["más", "igual a", "por", "y", "menor que", "mayor que"],
    },
    Words {
        code: "de",
        degrees: ["Grad Celsius", "Grad Fahrenheit", "Grad"],
        money: ["Euro", "Pfund"],
        decimals: (',', "Komma"),
        signs: ["plus", "gleich", "mal", "und", "kleiner als", "größer als"],
    },
    Words {
        code: "it",
        degrees: ["gradi Celsius", "gradi Fahrenheit", "gradi"],
        money: ["euro", "sterline"],
        decimals: (',', "virgola"),
        signs: ["più", "uguale a", "per", "e", "minore di", "maggiore di"],
    },
    Words {
        code: "pt",
        degrees: ["graus Celsius", "graus Fahrenheit", "graus"],
        money: ["euros", "libras"],
        decimals: (',', "vírgula"),
        signs: ["mais", "igual a", "vezes", "e", "menor que", "maior que"],
    },
    Words {
        code: "nl",
        degrees: ["graden Celsius", "graden Fahrenheit", "graden"],
        money: ["euro", "pond"],
        decimals: (',', "komma"),
        signs: ["plus", "is", "keer", "en", "kleiner dan", "groter dan"],
    },
];

/// English units after a number. No single letters: "5 m" may be metres,
/// minutes or millions.
const UNITS: [(&str, &str); 13] = [
    ("km/h", "kilometers per hour"),
    ("mph", "miles per hour"),
    ("km", "kilometers"),
    ("cm", "centimeters"),
    ("mm", "millimeters"),
    ("kg", "kilograms"),
    ("mg", "milligrams"),
    ("ml", "milliliters"),
    ("mL", "milliliters"),
    ("lbs", "pounds"),
    ("TB", "terabytes"),
    ("GB", "gigabytes"),
    ("MB", "megabytes"),
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A pattern that's written here, so it's known to be one.
#[allow(clippy::expect_used)]
fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a pattern of Anvil's own")
}

macro_rules! patterns {
    ($($name:ident = $text:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| pattern($text));)*
    };
}

patterns! {
    DEGREES = r"\s*°(?:\s*([CF])\b)?";
    // "€15.50", "15,50 €" and "€20".
    MONEY = r"([€£])\s?(\d[\d.,]*\d|\d)|(\d[\d.,]*\d|\d)\s?([€£])";
    CENTS = r"^(.*)[.,](\d\d)$";
    // Not a price in dollars, which it reads well.
    DECIMALS = r"\$?\d+(?:[.,]\d+)+";
    SIGN = r"(\d|\s)([+=×&<>])(\s|\d)";
    DATE = r"\b(\d{4})-(\d\d)-(\d\d)\b";
    // "1.250", where a dot goes between thousands.
    THOUSANDS = r"\b\d{1,3}(?:\.\d{3})+\b";
    ABOUT = r"[~≈]\s?(\d)";
    UNIT = r"(\d)\s?(km/h|mph|km|cm|mm|kg|mg|ml|mL|lbs|TB|GB|MB)\b";
    EXAMPLE = r"\be\.\s?g\.,?";
    THAT_IS = r"\bi\.\s?e\.,?";
    VERSUS = r"\bvs\.";
}

/// `text` with its numbers, units and signs as words of the language `code`.
pub(crate) fn out(text: &str, code: &str) -> String {
    let Some(words) = WORDS.iter().find(|words| words.code == code) else {
        return text.to_owned();
    };
    let mut text = text.to_owned();
    let mut swap = |pattern: &Regex, with: &dyn Fn(&Captures<'_>) -> String| {
        text = pattern.replace_all(&text, with).into_owned();
    };
    let part = |found: &Captures<'_>, index: usize| -> String {
        found
            .get(index)
            .map(|part| part.as_str().to_owned())
            .unwrap_or_default()
    };

    if code == "en" {
        swap(&DATE, &|found| {
            let month = part(found, 2).parse::<usize>().unwrap_or_default();
            let day = part(found, 3).parse::<u8>().unwrap_or_default();
            match MONTHS.get(month.wrapping_sub(1)) {
                Some(name) if (1..=31).contains(&day) => {
                    format!("{name} {day}, {}", part(found, 1))
                }
                _ => part(found, 0),
            }
        });
        swap(&EXAMPLE, &|_| "for example,".to_owned());
        swap(&THAT_IS, &|_| "that is,".to_owned());
        swap(&VERSUS, &|_| "versus".to_owned());
        swap(&ABOUT, &|found| format!("about {}", part(found, 1)));
        swap(&UNIT, &|found| {
            let unit = part(found, 2);
            let name = UNITS.iter().find(|(short, _)| *short == unit);
            format!("{} {}", part(found, 1), name.map_or("", |(_, name)| *name))
        });
    }
    if words.decimals.0 == ',' {
        swap(&THOUSANDS, &|found| part(found, 0).replace('.', ""));
    }
    swap(&MONEY, &|found| {
        let sign = part(found, 1) + &part(found, 4);
        let amount = part(found, 2) + &part(found, 3);
        let name = words.money[usize::from(sign == "£")];
        // Fifteen euros fifty.
        match CENTS.captures(&amount) {
            Some(split) if part(&split, 2) == "00" => format!("{} {name}", part(&split, 1)),
            Some(split) => format!("{} {name} {}", part(&split, 1), part(&split, 2)),
            None => format!("{amount} {name}"),
        }
    });
    swap(&DEGREES, &|found| {
        let name = match part(found, 1).as_str() {
            "C" => words.degrees[0],
            "F" => words.degrees[1],
            _ => words.degrees[2],
        };
        format!(" {name}")
    });
    swap(&DECIMALS, &|found| {
        let number = part(found, 0);
        let (mark, name) = words.decimals;
        if number.starts_with('$') || !number.contains(mark) {
            return number;
        }
        // Digit by digit after it, as people do: 3.14, and version 2.0.1.
        let mut parts = number.split(mark);
        let mut said = parts.next().unwrap_or_default().to_owned();
        for digits in parts {
            said.push(' ');
            said.push_str(name);
            for digit in digits.chars() {
                said.push(' ');
                said.push(digit);
            }
        }
        said
    });
    // Twice: in "1 + 2 + 3" they share the numbers between them.
    for _ in 0..2 {
        swap(&SIGN, &|found| {
            let name = match part(found, 2).as_str() {
                "+" => words.signs[0],
                "=" => words.signs[1],
                "×" => words.signs[2],
                "&" => words.signs[3],
                "<" => words.signs[4],
                _ => words.signs[5],
            };
            let (before, after) = (part(found, 1), part(found, 3));
            format!("{} {name} {}", before.trim_end(), after.trim_start())
        });
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_signs_become_words() {
        for (written, said) in [
            (
                "It's 45°F, or 7.2 °C.",
                "It's 45 degrees Fahrenheit, or 7 point 2 degrees Celsius.",
            ),
            ("Turn it 90° now", "Turn it 90 degrees now"),
            (
                "€15.50, £20 or 1,250 €",
                "15 euros 50, 20 pounds or 1,250 euros",
            ),
            ("€20.00.", "20 euros."),
            ("$3.50 for 3.14", "$3.50 for 3 point 1 4"),
            ("version 2.0.1.", "version 2 point 0 point 1."),
            ("1,234 bugs at 3:45", "1,234 bugs at 3:45"),
            (
                "3.5 km at 100km/h, 16GB",
                "3 point 5 kilometers at 100 kilometers per hour, 16 gigabytes",
            ),
            ("on 2026-12-25", "on December 25, 2026"),
            ("on 2026-19-25", "on 2026-19-25"),
            (
                "tea, e.g. Assam, i.e., black",
                "tea, for example, Assam, that is, black",
            ),
            ("1 + 2 + 3 = 6", "1 plus 2 plus 3 equals 6"),
            ("3×4 & 5 < 6", "3 times 4 and 5 less than 6"),
            ("~5 vs. ≈ 6", "about 5 versus about 6"),
            ("C++ and R&D, a <b> c", "C++ and R&D, a <b> c"),
            ("Nothing here.", "Nothing here."),
            ("192.168.1.10", "192 point 1 6 8 point 1 point 1 0"),
        ] {
            assert_eq!(out(written, "en"), said, "{written}");
        }
    }

    #[test]
    fn each_language_has_its_own_words() {
        assert_eq!(
            out("Ça coûte 12,50 € et il fait 21,5 °C.", "fr"),
            "Ça coûte 12 euros 50 et il fait 21 virgule 5 degrés Celsius."
        );
        assert_eq!(
            out("1,8 m, das kostet 1.250 €", "de"),
            "1 Komma 8 m, das kostet 1250 Euro"
        );
        // One it has no words for stays as it was.
        assert_eq!(out("21 °C, 3.5", "ja"), "21 °C, 3.5");
    }
}
