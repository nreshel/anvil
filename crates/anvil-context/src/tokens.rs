//! Token counts, each text counted once (design rule 4).
//!
//! The server knows the real count (its tokenizer is the model's). Asking costs
//! a request, so every answer is remembered by the text's fingerprint: an old
//! message is counted once per run, not once per turn.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use anvil_llm::{Backend, estimate_tokens};

/// Tokens a chat template wraps around each message (role markers and the
/// like; for gpt-oss `<|start|>user<|message|>` ... `<|end|>`). Counted per
/// message on top of its text.
pub const MESSAGE_OVERHEAD: usize = 4;

/// Remembered counts.
#[derive(Debug, Default)]
pub struct TokenCounts {
    /// Fingerprint of the text -> its count.
    known: HashMap<u64, usize>,
    /// Some count was an estimate (the backend can't count, or failed).
    estimated: bool,
    /// The backend failed once: don't ask it again this run. (On Windows, a
    /// request to a stopped local server takes about 2 seconds to fail.)
    gave_up: bool,
}

impl TokenCounts {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many tokens `text` is: the server's count if it can give one,
    /// otherwise an estimate.
    pub async fn count<B: Backend>(&mut self, backend: &B, text: &str) -> usize {
        let key = fingerprint(text);
        if let Some(&count) = self.known.get(&key) {
            return count;
        }
        let counted = if self.gave_up {
            None
        } else {
            match backend.count_tokens(text).await {
                Ok(count) => count,
                Err(error) => {
                    tracing::warn!(%error, "the server could not count tokens; estimating instead");
                    self.gave_up = true;
                    None
                }
            }
        };
        let count = counted.unwrap_or_else(|| {
            self.estimated = true;
            estimate_tokens(text)
        });
        self.known.insert(key, count);
        count
    }

    /// True if any count so far was an estimate.
    pub fn estimated(&self) -> bool {
        self.estimated
    }
}

/// A 64-bit fingerprint of the text. Two different texts getting the same one
/// is possible but so unlikely that a wrong count is the worst outcome.
fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Test helpers: a backend that counts one token per character and records
/// what it was asked, or one that can't count, or one that fails.
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;

    use anvil_llm::{Backend, CancellationToken, ChatRequest, ChatResponse, LlmError, StreamEvent};

    pub enum Mode {
        /// One token per character, like a very fine tokenizer.
        PerChar,
        CantCount,
        Fails,
    }

    pub struct FakeBackend {
        pub mode: Mode,
        pub asked: Mutex<Vec<String>>,
    }

    impl FakeBackend {
        pub fn new(mode: Mode) -> Self {
            Self {
                mode,
                asked: Mutex::new(Vec::new()),
            }
        }

        pub fn times_asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    impl Backend for FakeBackend {
        async fn chat(
            &self,
            _request: &ChatRequest,
            _cancel: &CancellationToken,
            _on_event: &mut (dyn FnMut(StreamEvent) + Send),
        ) -> Result<ChatResponse, LlmError> {
            Err(LlmError::EndedEarly)
        }

        async fn count_tokens(&self, text: &str) -> Result<Option<usize>, LlmError> {
            self.asked.lock().unwrap().push(text.to_string());
            match self.mode {
                Mode::PerChar => Ok(Some(text.chars().count())),
                Mode::CantCount => Ok(None),
                Mode::Fails => Err(LlmError::EndedEarly),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeBackend, Mode};
    use super::*;

    #[tokio::test]
    async fn each_text_is_counted_once() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut counts = TokenCounts::new();
        assert_eq!(counts.count(&backend, "hello").await, 5);
        assert_eq!(counts.count(&backend, "hello").await, 5);
        assert_eq!(counts.count(&backend, "hi").await, 2);
        assert_eq!(backend.times_asked(), 2);
        assert!(!counts.estimated());
    }

    #[tokio::test]
    async fn a_backend_that_cant_count_gets_an_estimate() {
        let backend = FakeBackend::new(Mode::CantCount);
        let mut counts = TokenCounts::new();
        assert_eq!(counts.count(&backend, "12345678").await, 2);
        assert!(counts.estimated());
    }

    #[tokio::test]
    async fn after_one_failure_the_server_is_not_asked_again() {
        let backend = FakeBackend::new(Mode::Fails);
        let mut counts = TokenCounts::new();
        assert_eq!(counts.count(&backend, "abcd").await, 1);
        assert_eq!(counts.count(&backend, "abcdefgh").await, 2);
        assert_eq!(backend.times_asked(), 1);
        assert!(counts.estimated());
    }
}
