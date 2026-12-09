//! The conversation so far, kept inside the token budget.
//!
//! Every step adds the model's action and its result. Results can be big (a
//! 300-line file), so after a few steps the prompt would outgrow
//! `[context] budget_tokens`. When it does, the *oldest* results are replaced
//! by a one-line note: the model saw them already, and can ask again.
//!
//! A shortened message stays shortened. That matters for speed: llama-server
//! reuses its KV cache for the part of the prompt that didn't change (design
//! rule 8). Changing an old message changes everything after it, so we do it
//! as rarely as possible: once per message, oldest first.

use anvil_llm::Message;

/// One message, and what it can be shortened to.
#[derive(Debug, Clone)]
struct Entry {
    message: Message,
    /// The short version, for tool results. `None`: always kept whole.
    short: Option<String>,
}

#[derive(Debug, Clone)]
pub struct History {
    entries: Vec<Entry>,
    budget_tokens: usize,
}

/// A rough token count: about 4 characters per token for English and code.
/// Good enough to decide when to shorten; the server counts the real number.
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

impl History {
    pub fn new(system: String, budget_tokens: usize) -> Self {
        Self {
            entries: vec![Entry {
                message: Message::system(system),
                short: None,
            }],
            budget_tokens,
        }
    }

    pub fn push(&mut self, message: Message) {
        self.entries.push(Entry {
            message,
            short: None,
        });
    }

    /// A message that may be replaced by `short` when space runs out.
    pub fn push_shortenable(&mut self, message: Message, short: String) {
        self.entries.push(Entry {
            message,
            short: Some(short),
        });
    }

    /// The messages to send, after shortening the oldest results if the
    /// whole would go over the budget. The newest message is never shortened:
    /// it's the one the model is about to act on.
    pub fn messages(&mut self) -> Vec<Message> {
        let mut total: usize = self.tokens();
        let newest = self.entries.len().saturating_sub(1);
        // `iter_mut` lends each entry mutably, so we can change it in place.
        for entry in self.entries.iter_mut().take(newest) {
            if total <= self.budget_tokens {
                break;
            }
            // `take()` moves the value out of the Option and leaves None behind:
            // once used, an entry can't be shortened again.
            if let Some(short) = entry.short.take() {
                total -= estimate_tokens(&entry.message.content);
                total += estimate_tokens(&short);
                entry.message.content = short;
            }
        }
        if total > self.budget_tokens {
            tracing::warn!(
                total,
                budget = self.budget_tokens,
                "the prompt is over budget even with old results shortened"
            );
        }
        self.entries
            .iter()
            .map(|entry| entry.message.clone())
            .collect()
    }

    /// The estimated size of the conversation, in tokens.
    pub fn tokens(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| estimate_tokens(&entry.message.content))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_results_are_shortened_first_and_stay_short() {
        // 100 tokens of budget; each result is 40 tokens, its short form 2.
        let mut history = History::new(String::new(), 100);
        for n in 0..3 {
            history.push_shortenable(Message::user("x".repeat(160)), format!("[old {n}]"));
        }
        // 120 tokens: only the oldest needs shortening to fit.
        let messages = history.messages();
        assert_eq!(messages[1].content, "[old 0]");
        assert_eq!(messages[2].content.len(), 160);
        assert_eq!(messages[3].content.len(), 160);

        // A new result: now the second one goes too. The first stays as it was.
        history.push_shortenable(Message::user("x".repeat(160)), "[old 3]".into());
        let messages = history.messages();
        assert_eq!(messages[1].content, "[old 0]");
        assert_eq!(messages[2].content, "[old 1]");
        assert_eq!(messages[3].content.len(), 160);
    }

    #[test]
    fn the_newest_message_is_never_shortened() {
        let mut history = History::new(String::new(), 1);
        history.push_shortenable(Message::user("x".repeat(400)), "[short]".into());
        assert_eq!(history.messages()[1].content.len(), 400);
    }
}
