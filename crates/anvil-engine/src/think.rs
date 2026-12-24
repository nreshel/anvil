//! Splits a streamed reply into its reasoning and its answer.
//!
//! llama-server does this with the model's chat template. In-process there's no
//! template engine, so the tags are found in the text: models that think write
//! `<think>…</think>` before the answer (Qwen, DeepSeek R1 and their kin). Some
//! templates open the tag in the prompt already, so the reply starts inside it.

use anvil_llm::StreamEvent;

const OPEN: &str = "<think>";
pub(crate) const CLOSE: &str = "</think>";

/// Feed it the reply's text as it comes; it says what is reasoning and what is
/// answer. A tag split across two pieces is held back until it's whole.
#[derive(Debug, Default)]
pub struct ThinkSplitter {
    /// Inside `<think>`.
    thinking: bool,
    /// Text that might be the start of a tag.
    held: String,
    /// Nothing but whitespace has been answered yet: a `<think>` here opens
    /// the reasoning. Later on it's just text.
    at_start: bool,
}

impl ThinkSplitter {
    /// `opened`: the prompt ended inside `<think>`.
    pub fn new(opened: bool) -> Self {
        Self {
            thinking: opened,
            held: String::new(),
            at_start: true,
        }
    }

    /// Inside `<think>` now.
    pub(crate) fn thinking(&self) -> bool {
        self.thinking
    }

    /// Whether the prompt `text` leaves the reply inside `<think>`.
    pub fn opened_by(prompt: &str) -> bool {
        let tail = prompt.trim_end();
        tail.ends_with(OPEN)
    }

    /// The events for the next piece of the reply.
    pub fn push(&mut self, piece: &str) -> Vec<StreamEvent> {
        self.held.push_str(piece);
        let mut events = Vec::new();
        loop {
            let tag = if self.thinking {
                CLOSE
            } else if self.at_start {
                OPEN
            } else {
                // Nothing to look for: all of it is answer.
                let text = std::mem::take(&mut self.held);
                emit(&mut events, false, text);
                return events;
            };
            if !self.thinking {
                // Whitespace before a `<think>` is no answer yet.
                let trimmed = self.held.trim_start();
                if !trimmed.is_empty() && !OPEN.starts_with(trimmed) && !trimmed.starts_with(OPEN) {
                    self.at_start = false;
                    continue;
                }
            }
            match self.held.find(tag) {
                Some(at) => {
                    let before: String = self.held.drain(..at + tag.len()).collect();
                    let text = &before[..at];
                    if self.thinking {
                        emit(&mut events, true, text.to_owned());
                        // The answer usually starts on a new line after the tag.
                        let rest = self.held.trim_start().to_owned();
                        self.held = rest;
                        self.thinking = false;
                        self.at_start = false;
                    } else {
                        self.thinking = true;
                    }
                }
                None => {
                    // Keep back what could be the start of the tag.
                    let keep = partial_tag(&self.held, tag);
                    let ready: String = self.held.drain(..self.held.len() - keep).collect();
                    if self.thinking {
                        emit(&mut events, true, ready);
                    } else if !ready.trim().is_empty() {
                        // Not a tag after all.
                        self.at_start = false;
                        emit(&mut events, false, ready);
                    } else {
                        // Only whitespace so far: wait and see.
                        self.held.insert_str(0, &ready);
                    }
                    return events;
                }
            }
        }
    }

    /// What's left once the reply ended.
    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        let text = std::mem::take(&mut self.held);
        emit(&mut events, self.thinking, text);
        events
    }
}

fn emit(events: &mut Vec<StreamEvent>, thinking: bool, text: String) {
    if text.is_empty() {
        return;
    }
    events.push(if thinking {
        StreamEvent::Reasoning(text)
    } else {
        StreamEvent::Content(text)
    });
}

/// How many bytes at the end of `text` could be the start of `tag`.
fn partial_tag(text: &str, tag: &str) -> usize {
    (1..tag.len().min(text.len() + 1))
        .rev()
        .find(|len| text.is_char_boundary(text.len() - len) && text.ends_with(&tag[..*len]))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(opened: bool, pieces: &[&str]) -> (String, String) {
        let mut splitter = ThinkSplitter::new(opened);
        let mut events: Vec<StreamEvent> = pieces.iter().flat_map(|p| splitter.push(p)).collect();
        events.extend(splitter.finish());
        let (mut reasoning, mut answer) = (String::new(), String::new());
        for event in events {
            match event {
                StreamEvent::Reasoning(text) => reasoning.push_str(&text),
                StreamEvent::Content(text) => answer.push_str(&text),
            }
        }
        (reasoning, answer)
    }

    #[test]
    fn reasoning_in_tags_is_told_apart_from_the_answer() {
        let (reasoning, answer) = split(
            false,
            &["<thi", "nk>Let me", " see.</th", "ink>\n\nIt's 4."],
        );
        assert_eq!(
            (reasoning.as_str(), answer.as_str()),
            ("Let me see.", "It's 4.")
        );
    }

    #[test]
    fn a_reply_that_starts_inside_the_tag_is_reasoning_until_it_closes() {
        assert!(ThinkSplitter::opened_by("<|im_start|>assistant\n<think>\n"));
        let (reasoning, answer) = split(true, &["hmm", "</think>", "Yes."]);
        assert_eq!((reasoning.as_str(), answer.as_str()), ("hmm", "Yes."));
    }

    #[test]
    fn a_reply_without_tags_is_all_answer() {
        let (reasoning, answer) = split(false, &["Hello", " there <", "b>"]);
        assert_eq!(
            (reasoning.as_str(), answer.as_str()),
            ("", "Hello there <b>")
        );
        // A tag later on is text: only the start may open reasoning.
        let (reasoning, answer) = split(false, &["Use ", "<think>", " tags"]);
        assert_eq!(
            (reasoning.as_str(), answer.as_str()),
            ("", "Use <think> tags")
        );
    }

    #[test]
    fn whitespace_before_the_tag_is_dropped_and_an_unclosed_tag_is_reasoning() {
        let (reasoning, answer) = split(false, &["\n", " <think>", "unfinished"]);
        assert_eq!((reasoning.as_str(), answer.as_str()), ("unfinished", ""));
    }

    #[test]
    fn text_streams_out_as_soon_as_it_cant_be_a_tag() {
        let mut splitter = ThinkSplitter::new(false);
        assert_eq!(splitter.push("Hi"), vec![StreamEvent::Content("Hi".into())]);
        let mut splitter = ThinkSplitter::new(true);
        assert_eq!(
            splitter.push("abc</"),
            vec![StreamEvent::Reasoning("abc".into())]
        );
        assert_eq!(
            splitter.push("x"),
            vec![StreamEvent::Reasoning("</x".into())]
        );
    }
}
