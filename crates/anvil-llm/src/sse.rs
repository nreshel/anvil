//! Server-sent events (SSE): how the server streams a reply.
//!
//! The HTTP response stays open and the server writes events like this:
//!
//! ```text
//! data: {"choices":[{"delta":{"content":"Hel"}}]}
//!
//! data: {"choices":[{"delta":{"content":"lo"}}]}
//!
//! data: [DONE]
//!
//! ```
//!
//! Each event is one or more `data:` lines followed by a blank line. The network
//! delivers bytes in arbitrary chunks, so one event, or even one multi-byte
//! character, can be split across two chunks. [`SseParser`] keeps the raw bytes
//! and only hands out complete events.

/// Turns network chunks into the `data` of complete SSE events.
#[derive(Debug, Default)]
pub struct SseParser {
    /// Bytes received but not yet part of a complete line.
    buffer: Vec<u8>,
    /// The `data:` lines of the event being read, joined with '\n'.
    data: Option<String>,
}

impl SseParser {
    /// Adds bytes from the network and returns the data of every event they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();

        // Take complete lines (ending in '\n') off the front of the buffer. The
        // byte '\n' never occurs inside a multi-byte UTF-8 character, so a complete
        // line is always complete text. Anything after the last '\n' waits for
        // the next chunk.
        while let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=newline).collect();
            // "Lossy": invalid UTF-8 becomes '?' marks instead of an error.
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);

            if line.is_empty() {
                // A blank line ends the event.
                if let Some(data) = self.data.take() {
                    events.push(data);
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                // One optional space after the colon is not part of the value.
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => self.data = Some(value.to_string()),
                }
            }
            // Other lines are ignored: ":" comments (keep-alives) and the
            // "event:", "id:" and "retry:" fields, which these servers don't use.
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_event_in_one_chunk() {
        let mut parser = SseParser::default();
        assert_eq!(parser.push(b"data: hello\n\n"), vec!["hello"]);
    }

    #[test]
    fn several_events_in_one_chunk() {
        let mut parser = SseParser::default();
        let events = parser.push(b"data: a\n\ndata: b\n\ndata: [DONE]\n\n");
        assert_eq!(events, vec!["a", "b", "[DONE]"]);
    }

    #[test]
    fn windows_line_endings() {
        let mut parser = SseParser::default();
        assert_eq!(parser.push(b"data: a\r\n\r\n"), vec!["a"]);
    }

    #[test]
    fn comments_and_other_fields_are_ignored() {
        let mut parser = SseParser::default();
        let events = parser.push(b": keep-alive\n\nevent: x\nid: 7\ndata: a\n\n");
        assert_eq!(events, vec!["a"]);
    }

    #[test]
    fn multi_line_data_is_joined_with_newlines() {
        let mut parser = SseParser::default();
        assert_eq!(parser.push(b"data: a\ndata: b\n\n"), vec!["a\nb"]);
    }

    #[test]
    fn an_unfinished_event_waits_for_more_bytes() {
        let mut parser = SseParser::default();
        assert!(parser.push(b"data: hel").is_empty());
        assert!(parser.push(b"lo\n").is_empty());
        assert_eq!(parser.push(b"\n"), vec!["hello"]);
    }

    /// Splits the same stream at every possible byte and checks the result never
    /// changes. "é" and the crab are several bytes long in UTF-8, so some splits
    /// land in the middle of a character.
    #[test]
    fn every_possible_split_gives_the_same_events() {
        let stream = "data: {\"t\":\"héllo 🦀\"}\n\ndata: [DONE]\n\n".as_bytes();
        for split in 0..=stream.len() {
            let mut parser = SseParser::default();
            let mut events = parser.push(&stream[..split]);
            events.extend(parser.push(&stream[split..]));
            assert_eq!(
                events,
                vec!["{\"t\":\"héllo 🦀\"}", "[DONE]"],
                "split at byte {split}"
            );
        }
    }
}
