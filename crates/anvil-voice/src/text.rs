//! Text as the voice reads it: the marks it knows, in pieces it says well.

use unicode_normalization::UnicodeNormalization;

/// The languages it speaks.
pub(crate) const LANGUAGES: [&str; 31] = [
    "ar", "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hi", "hr", "hu", "id", "it",
    "ja", "ko", "lt", "lv", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "tr", "uk", "vi",
];

/// Its code for `language`, such as "pt" for "pt-BR", if it speaks it.
pub(crate) fn code(language: &str) -> Option<&'static str> {
    let base = language.split(['-', '_']).next()?.to_ascii_lowercase();
    LANGUAGES.into_iter().find(|code| *code == base)
}

/// The most characters it says well at once.
fn most(code: &str) -> usize {
    if matches!(code, "ja" | "ko") {
        120
    } else {
        300
    }
}

/// `text` in pieces, each short enough to say well: cut after a sentence if it
/// can be, else after a comma, else between words, else anywhere. Without
/// those that have nothing to say.
pub(crate) fn pieces(text: &str, code: &str) -> Vec<String> {
    let most = most(code);
    let mut pieces = Vec::new();
    let mut rest: Vec<char> = text.trim().chars().collect();
    while rest.len() > most {
        let start = rest.get(..most).unwrap_or_default();
        let after = |ends: &[char]| {
            // Not a scrap at the start, with the rest cut off from it.
            start
                .iter()
                .rposition(|c| ends.contains(c))
                .map(|at| at + 1)
                .filter(|at| *at >= most / 4)
        };
        let cut = after(&['.', '!', '?', '。', '！', '？', '\n'])
            .or_else(|| after(&[',', ';', ':', '、', '，']))
            .or_else(|| after(&[' ']))
            .unwrap_or(most);
        let tail = rest.split_off(cut);
        pieces.push(rest.iter().collect::<String>());
        rest = tail;
    }
    pieces.push(rest.iter().collect());
    pieces.retain(|piece| piece.chars().any(char::is_alphanumeric));
    pieces
}

/// `piece` as the model was taught to read: marks in their plain form, letters
/// and accents apart, and the language around it. After the model's own code
/// (supertonic's `UnicodeProcessor`).
pub(crate) fn prepare(piece: &str, code: &str) -> String {
    let mut plain = String::new();
    for c in piece.nfkd() {
        match c {
            '–' | '‑' | '—' | '\u{2010}' => plain.push('-'),
            '“' | '”' => plain.push('"'),
            '‘' | '’' | '´' | '`' => plain.push('\''),
            // The language's own marks: a "<" of yours isn't one.
            '¯' | '_' | '[' | ']' | '|' | '/' | '#' | '→' | '←' | '<' | '>' => plain.push(' '),
            '@' => plain.push_str(" at "),
            '♥' | '☆' | '♡' | '©' | '\\' => {}
            _ => plain.push(c),
        }
    }
    if code == "en" {
        plain = plain
            .replace("e.g.,", "for example, ")
            .replace("i.e.,", "that is, ");
    }
    let mut text = String::new();
    for word in plain.split_whitespace() {
        // No space before a mark that ends something.
        let ends = word.starts_with([',', '.', '!', '?', ';', ':']);
        // ".5" and ".gitignore" are words.
        let word_of_its_own =
            word.starts_with('.') && word.chars().nth(1).is_some_and(|c| c.is_alphanumeric());
        if !text.is_empty() && (!ends || word_of_its_own) {
            text.push(' ');
        }
        for c in word.chars() {
            // One quotation mark, not two.
            if !(matches!(c, '"' | '\'') && text.ends_with(c)) {
                text.push(c);
            }
        }
    }
    if !text.ends_with(|c: char| ".!?;:,'\")]}…。！？」』】〉》›»".contains(c)) {
        text.push('.');
    }
    format!("<{code}>{text}</{code}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_known_with_or_without_its_country() {
        assert_eq!(code("pt-BR"), Some("pt"));
        assert_eq!(code("EN_us"), Some("en"));
        assert_eq!(code("ja"), Some("ja"));
        assert_eq!(code("zh-CN"), None);
        assert_eq!(code(""), None);
    }

    #[test]
    fn text_is_put_as_the_model_reads_it() {
        assert_eq!(prepare("Hello  there", "en"), "<en>Hello there.</en>");
        assert_eq!(
            prepare("“Yes” — it’s a/b , really !", "en"),
            "<en>\"Yes\" - it's a b, really!</en>"
        );
        assert_eq!(prepare("a <b> c", "en"), "<en>a b c.</en>");
        assert_eq!(
            prepare("Open .gitignore", "en"),
            "<en>Open .gitignore.</en>"
        );
        // Accents apart, and Hangul in its letters.
        assert_eq!(prepare("é", "fr"), "<fr>e\u{301}.</fr>");
        assert_eq!(prepare("가", "ko"), "<ko>\u{1100}\u{1161}.</ko>");
    }

    #[test]
    fn long_text_is_cut_where_you_would_breathe() {
        assert_eq!(pieces(" Hi. ", "en"), ["Hi."]);
        assert!(pieces(" … ", "en").is_empty());
        assert!(pieces("", "en").is_empty());

        let sentence = format!("{}.", "word ".repeat(39).trim());
        let text = [sentence.as_str(); 3].join(" ");
        assert_eq!(
            pieces(&text, "en"),
            [
                sentence.clone(),
                format!(" {sentence}"),
                format!(" {sentence}")
            ]
        );

        let commas = "one two three four, ".repeat(40);
        for piece in pieces(&commas, "en") {
            assert!(piece.trim_end().ends_with(','), "{piece}");
            assert!(piece.chars().count() <= 300);
        }

        // Nowhere to cut: nothing is lost, and nothing is too long.
        let solid = "あ".repeat(500);
        let cut = pieces(&solid, "ja");
        assert_eq!(cut.concat(), solid);
        assert!(cut.iter().all(|piece| piece.chars().count() <= 120));
    }
}
