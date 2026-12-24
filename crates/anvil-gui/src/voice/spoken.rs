//! An answer as it's said: its Markdown as sentences. The same rules as on
//! the iPhone (`Spoken` in ios/Anvil/Voice.swift).

use crate::view::{Mark, Piece, line_of, links, plain};

/// The answer's sentences. While it's written (`done` is false) only those
/// that are whole: more text adds to them, and changes none.
pub fn passages(text: &str, done: bool) -> Vec<String> {
    let mut found = Vec::new();
    let mut code = false;
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        let whole = done || lines.peek().is_some();
        let line = line.trim_start();
        if line.starts_with("```") {
            code = !code;
            if code {
                found.push("The code is in the chat.".to_string());
            }
        } else if code || is_rule(line) {
        } else if line.starts_with('|') {
            if whole {
                found.extend(row(line));
            }
        } else {
            let quote = line.trim_start_matches(['>', ' ']);
            let part = line_of(quote);
            match part.mark {
                Mark::Heading if whole => found.push(part.text.to_string()),
                Mark::Heading => {}
                mark => {
                    let mut said = sentences(part.text, whole);
                    if let Mark::Number(number) = mark
                        && let Some(first) = said.first_mut()
                    {
                        *first = format!("{number} {first}");
                    }
                    found.extend(said);
                }
            }
        }
    }
    found
        .iter()
        .map(|passage| clean(passage))
        .filter(|passage| passage.contains(char::is_alphanumeric))
        .collect()
}

/// What of `passages` wasn't said yet. The finished answer may differ from
/// what was read as it was written: nothing is said twice then.
pub fn new_in(passages: &[String], said: &[String]) -> Vec<String> {
    if passages.starts_with(said) {
        return passages[said.len()..].to_vec();
    }
    let new = passages.iter().filter(|passage| !said.contains(passage));
    new.cloned().collect()
}

/// A line across: "---".
fn is_rule(line: &str) -> bool {
    let line = line.trim_end();
    line.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|c| line.chars().all(|l| l == *c))
}

/// A table's row, its cells one after another. None for the line under the
/// titles.
fn row(line: &str) -> Option<String> {
    let cells: Vec<&str> = line
        .split('|')
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .collect();
    let under = cells
        .iter()
        .all(|cell| cell.chars().all(|c| "-: ".contains(c)));
    (!under).then(|| cells.join(", "))
}

/// `text` cut where a sentence ends. The last one, if the line isn't `whole`,
/// may go on: it's left out.
fn sentences(text: &str, whole: bool) -> Vec<String> {
    let letters: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut start = 0;
    let mut cut = |end: usize| {
        let sentence: String = letters[start..end].iter().collect();
        let sentence = sentence.trim();
        if !sentence.is_empty() {
            found.push(sentence.to_string());
        }
        start = end;
    };
    let mut index = 0;
    while index < letters.len() {
        let letter = letters[index];
        index += 1;
        if "。！？".contains(letter) {
            cut(index);
        } else if ".!?…".contains(letter) {
            // "stop.)" and "stop.**" end after the bracket.
            let mut after = index;
            while letters
                .get(after)
                .is_some_and(|c| "\"')]*_”’»".contains(*c))
            {
                after += 1;
            }
            let space = letters.get(after).is_some_and(|c| c.is_whitespace());
            if space && (letter != '.' || ends(&letters[..index - 1])) {
                cut(after);
                index = after;
            }
        }
    }
    if whole {
        cut(letters.len());
    }
    found
}

/// Whether the dot after `text` ends a sentence: not in "e.g.", "Dr." or
/// "J. Smith".
fn ends(text: &[char]) -> bool {
    const SHORT: [&str; 8] = ["mr", "mrs", "ms", "dr", "st", "vs", "prof", "approx"];
    let start = text
        .iter()
        .rposition(|c| c.is_whitespace() || *c == '(')
        .map_or(0, |at| at + 1);
    let word = &text[start..];
    if let [only] = word
        && only.is_alphabetic()
        && *only != 'I'
    {
        return false;
    }
    let dotted = word.contains(&'.') && word.iter().all(|c| c.is_alphabetic() || *c == '.');
    if dotted && word.len() <= 5 {
        return false;
    }
    let word: String = word.iter().collect();
    !SHORT.contains(&word.to_lowercase().as_str())
}

/// Without what isn't said: Markdown's marks, addresses, emoji.
fn clean(text: &str) -> String {
    let mut said = String::new();
    for piece in links(text) {
        match piece {
            Piece::Text(text) => said.push_str(&plain(text)),
            // An address by itself: only where it leads.
            Piece::Link { text, address } if text == address => said.push_str(host(address)),
            Piece::Link { text, .. } => said.push_str(&plain(text)),
        }
    }
    // Marks whose other half is in another sentence.
    for mark in ["**", "__", "~~", "`"] {
        said = said.replace(mark, "");
    }
    for line_break in ["<br>", "<br/>", "<br />"] {
        said = said.replace(line_break, " ");
    }
    said.retain(|letter| !is_emoji(letter));
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn host(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

/// Pictures, and what joins and colors them.
fn is_emoji(letter: char) -> bool {
    matches!(u32::from(letter),
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B50 | 0x2B55 | 0xFE0F | 0x200D)
}

/// The language `text` is clearly in, such as "nl"; None if it's too short to
/// tell, and then it's read in yours.
pub fn language(text: &str) -> Option<&'static str> {
    use whatlang::Lang;
    if text.chars().count() < 20 {
        return None;
    }
    let found = whatlang::detect(text).filter(whatlang::Info::is_reliable)?;
    // Those Windows and macOS have voices for.
    Some(match found.lang() {
        Lang::Eng => "en",
        Lang::Deu => "de",
        Lang::Fra => "fr",
        Lang::Spa => "es",
        Lang::Por => "pt",
        Lang::Ita => "it",
        Lang::Nld => "nl",
        Lang::Pol => "pl",
        Lang::Rus => "ru",
        Lang::Ukr => "uk",
        Lang::Cmn => "zh",
        Lang::Jpn => "ja",
        Lang::Kor => "ko",
        Lang::Ara => "ar",
        Lang::Hin => "hi",
        Lang::Heb => "he",
        Lang::Tur => "tr",
        Lang::Swe => "sv",
        Lang::Dan => "da",
        Lang::Nob => "nb",
        Lang::Fin => "fi",
        Lang::Ces => "cs",
        Lang::Slk => "sk",
        Lang::Hun => "hu",
        Lang::Ron => "ro",
        Lang::Ell => "el",
        Lang::Tha => "th",
        Lang::Vie => "vi",
        Lang::Ind => "id",
        Lang::Hrv => "hr",
        Lang::Bul => "bg",
        Lang::Cat => "ca",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_becomes_sentences() {
        let text = "# Baking bread\n\nMix **flour. Then** add water, e.g. 300 ml. Wait!\n\n\
                    1. Knead it (well).\n2. Bake it 🍞\n- See [the recipe](https://a.example/x) or \
                    https://www.bread.example/how.\n\n```\nlet x = 1. \n```\n---\n\
                    | Step | Time |\n|---|:-:|\n| Rise | 1 h |\n> Dr. Oetker said so.";
        let expected = [
            "Baking bread",
            "Mix flour.",
            "Then add water, e.g. 300 ml.",
            "Wait!",
            "1. Knead it (well).",
            "2. Bake it",
            "See the recipe or bread.example.",
            "The code is in the chat.",
            "Step, Time",
            "Rise, 1 h",
            "Dr. Oetker said so.",
        ];
        assert_eq!(passages(text, true), expected);
    }

    #[test]
    fn more_text_changes_nothing_that_was_said() {
        let text = "Sure. Here's **how it. Works**:\n\n1. First, do this. Then that.\n2. Second\n\n\
                    ```rust\nfn main() {}\n```\n\n## The end\n| a | b |\n|---|---|\nBye. See https://a.example/b.c d.";
        let all = passages(text, true);
        for (end, _) in text.char_indices() {
            let so_far = passages(&text[..end], false);
            assert!(all.starts_with(&so_far), "{so_far:?} of {:?}", &text[..end]);
        }
        assert_eq!(passages("Hello. And th", false), ["Hello."]);
    }

    #[test]
    fn nothing_is_said_twice() {
        let list = |items: &[&str]| items.iter().map(|i| i.to_string()).collect::<Vec<_>>();
        let said = list(&["One.", "Two."]);
        assert_eq!(
            new_in(&list(&["One.", "Two.", "Three."]), &said),
            ["Three."]
        );
        // The finished answer is another one.
        assert_eq!(new_in(&list(&["Zero.", "Two."]), &said), ["Zero."]);
    }

    #[test]
    fn the_language_is_told_only_when_its_clear() {
        assert_eq!(language("Ja."), None);
        let dutch = "Het brood moet ongeveer een uur rijzen voordat je het in de oven zet.";
        assert_eq!(language(dutch), Some("nl"));
        let english = "The bread should rise for about an hour before you put it in the oven.";
        assert_eq!(language(english), Some("en"));
    }
}
