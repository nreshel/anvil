//! Cuts a document into passages: short enough that a few fit in a small
//! model's context, long enough to make sense alone.

use crate::text::Page;

/// Where a passage may end, in bytes, and where it has to.
const ENOUGH: usize = 900;
const MOST: usize = 1400;

/// A piece of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// "page 3", or empty.
    pub place: String,
    /// The heading it's under, or empty.
    pub heading: String,
    pub text: String,
}

pub fn passages(pages: &[Page]) -> Vec<Passage> {
    let mut all = Vec::new();
    // A heading goes on over the page's end.
    let mut heading = String::new();
    for page in pages {
        let mut current = Passage {
            place: page.place.clone(),
            heading: heading.clone(),
            text: String::new(),
        };
        let mut finish = |current: &mut Passage, heading: &str| {
            let text = std::mem::take(&mut current.text);
            if !text.trim().is_empty() {
                all.push(Passage {
                    text: text.trim_end().to_string(),
                    ..current.clone()
                });
            }
            current.heading = heading.to_string();
        };
        for line in page.text.lines() {
            let title = heading_of(line);
            // A new heading starts a passage, unless there's only a little
            // before it: then they stay together.
            if title.is_some() && current.text.len() > ENOUGH / 3 {
                finish(&mut current, &heading);
            }
            if let Some(title) = title {
                heading = title.to_string();
                if current.text.is_empty() {
                    current.heading.clone_from(&heading);
                }
            }
            if line.is_empty() && current.text.len() > ENOUGH {
                finish(&mut current, &heading);
                continue;
            }
            let mut line = line;
            while current.text.len() + line.len() > MOST {
                if current.text.len() > ENOUGH {
                    finish(&mut current, &heading);
                    continue;
                }
                let cut = cut(line, MOST - current.text.len());
                current.text.push_str(&line[..cut]);
                finish(&mut current, &heading);
                line = line[cut..].trim_start();
            }
            current.text.push_str(line);
            current.text.push('\n');
        }
        finish(&mut current, &heading);
    }
    all
}

/// The title in "## Title".
fn heading_of(line: &str) -> Option<&str> {
    let title = line.trim_start_matches('#');
    let level = line.len() - title.len();
    let title = title.strip_prefix(' ')?.trim().trim_end_matches('#').trim();
    ((1..=6).contains(&level) && !title.is_empty()).then_some(title)
}

/// Where to cut a line longer than `most`: after a sentence, else after a
/// word, else anywhere. Never 0.
fn cut(line: &str, most: usize) -> usize {
    let start = &line[..line.floor_char_boundary(most)];
    let sentence = start
        .rmatch_indices([' ', '。', '！', '？'])
        .map(|(at, found)| if found == " " { at } else { at + found.len() })
        .find(|at| start[..*at].ends_with(['.', '!', '?', '。', '！', '？']))
        .filter(|at| *at > start.len() / 2);
    let word = || start.rfind(' ').filter(|at| *at > start.len() / 2);
    let first = line.chars().next().map_or(1, char::len_utf8);
    sentence.or_else(word).unwrap_or(start.len()).max(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(place: &str, text: &str) -> Page {
        Page {
            place: place.into(),
            text: text.into(),
        }
    }

    #[test]
    fn passages_follow_headings_and_paragraphs() {
        let long = "Words in a sentence here. ".repeat(20);
        let text = format!("# Car\n{long}\n\n## Tyres\n{long}\n\nShort end.");
        let found = passages(&[page("", &text)]);
        let headings: Vec<_> = found.iter().map(|p| p.heading.as_str()).collect();
        assert_eq!(headings, ["Car", "Tyres"]);
        assert!(found[1].text.starts_with("## Tyres"));
        assert!(found[1].text.ends_with("Short end."));
    }

    #[test]
    fn nothing_is_lost_and_nothing_is_too_long() {
        let prose = "The quick brown fox jumps over the lazy dog. ".repeat(200);
        let japanese = "吾輩は猫である。名前はまだ無い。".repeat(300);
        let solid = "x".repeat(5000);
        for text in [prose.as_str(), &japanese, &solid, "é"] {
            let found = passages(&[page("page 1", text)]);
            assert!(found.iter().all(|p| p.text.len() <= MOST + 1), "{found:?}");
            let bare = |text: &str| text.split_whitespace().collect::<String>();
            let together: String = found.iter().map(|p| bare(&p.text)).collect();
            assert_eq!(together, bare(text));
        }
    }

    #[test]
    fn a_page_ends_a_passage_but_not_its_heading() {
        let found = passages(&[page("page 1", "# Lease\nOne."), page("page 2", "Two.")]);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[1].place.as_str(), found[1].heading.as_str()),
            ("page 2", "Lease")
        );
    }
}
