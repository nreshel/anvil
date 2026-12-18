//! The conversation so far, kept inside the token budget (design rule 4).
//!
//! A prompt has a fixed start (system prompt with the repo map, the task with
//! any pinned files, the plan) and then one pair of messages per step: the
//! model's action and what came back. Steps pile up; when the whole goes over
//! `budget_tokens`, it's *compacted* in two stages, cheapest first:
//!
//! 1. **Shorten** old tool results to their one-line form, oldest first. The
//!    model saw them and can ask again.
//! 2. **Fold** the oldest steps away: each becomes one line in an "Earlier
//!    steps" list (your choice: Anvil writes it, mechanically, no model call).
//!    The last [`KEEP_STEPS`] steps stay whole, if they fit.
//!
//! Both stop at [`TARGET_PERCENT`] of the budget, not at the budget itself.
//! Only if that's not enough, the last steps are shortened and folded too,
//! and then the oldest lines of the list are left out, until the prompt fits
//! the budget: a model can't read a prompt longer than its context at all
//! (with a 2048-token context, two whole results can be too many).
//! That's for speed: llama-server reuses its cache only for the unchanged start
//! of the prompt (rule 8), and changing an old message changes everything after
//! it. Going down to 75% buys room for several steps before the next change,
//! instead of changing an old message every single step.

use anvil_llm::{Backend, Message, Role};

use crate::tokens::{MESSAGE_OVERHEAD, TokenCounts};

/// Steps that are folded only when nothing else fits: the model needs its
/// latest moves whole.
pub const KEEP_STEPS: usize = 2;

/// Compacting stops once the prompt is down to this share of the budget.
pub const TARGET_PERCENT: usize = 75;

/// One finished step: the model's action and what it was told back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub number: u32,
    /// The model's reply, as it wrote it (JSON).
    pub action: String,
    /// What came back: a tool's result, a refusal, the user's answer.
    pub result: String,
    /// A shorter `result`, for when space runs out. `None`: always whole.
    pub short: Option<String>,
    /// The step in one line, for the "Earlier steps" list once it's folded.
    pub note: String,
}

/// What one compaction did, in tokens and steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    pub before: usize,
    pub after: usize,
    /// Results replaced by their short form.
    pub shortened: usize,
    /// Steps folded into the "Earlier steps" list.
    pub folded: usize,
}

/// The messages to send, and their size.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub messages: Vec<Message>,
    pub tokens: usize,
    /// `Some` if the history had to be compacted for this prompt.
    pub compaction: Option<Compaction>,
}

#[derive(Debug)]
pub struct History {
    /// System prompt, task, plan: never changed, except that the "Earlier
    /// steps" list is added to the last one.
    fixed: Vec<Message>,
    /// The notes of the steps folded so far, oldest first.
    folded: Vec<String>,
    /// The steps still kept as messages, oldest first.
    steps: Vec<Step>,
    /// Folded notes left out even of the list, for want of room.
    dropped: usize,
    budget: usize,
    counts: TokenCounts,
}

impl History {
    /// `counts` usually comes from building the repo map, so what's counted
    /// there isn't counted again.
    pub fn new(system: String, budget: usize, counts: TokenCounts) -> Self {
        Self {
            fixed: vec![Message::system(system)],
            folded: Vec::new(),
            steps: Vec::new(),
            dropped: 0,
            budget,
            counts,
        }
    }

    /// Adds a message to the fixed start. Only before the first step: after
    /// it, the message would land in front of the steps.
    pub fn push(&mut self, message: Message) {
        debug_assert!(self.steps.is_empty() && self.folded.is_empty());
        self.fixed.push(message);
    }

    pub fn push_step(&mut self, step: Step) {
        self.steps.push(step);
    }

    /// True if some token count was an estimate.
    pub fn estimated(&self) -> bool {
        self.counts.estimated()
    }

    /// The messages for the next request, compacted first if they'd go over
    /// the budget. `extra`: tokens sent along with them that the history
    /// doesn't hold (the reply's schema in the system prompt, a nudge after
    /// the last message), which the budget must hold too. A shortened or
    /// folded step stays that way.
    ///
    /// Only if even the fixed start doesn't fit is the prompt over budget
    /// (`tokens + extra > budget`): the caller must not send it then.
    pub async fn prompt<B: Backend>(&mut self, backend: &B, extra: usize) -> Prompt {
        let budget = self.budget.saturating_sub(extra);
        let before = self.tokens(backend).await;
        if before <= budget {
            return Prompt {
                messages: self.render(),
                tokens: before,
                compaction: None,
            };
        }
        let target = budget * TARGET_PERCENT / 100;
        let mut total = before;

        // 1. Shorten old results, oldest first. Never the newest step's: the
        //    model is about to act on it. `take()` moves the short form out
        //    and leaves `None`, so a step is shortened at most once.
        let mut shortened = 0;
        let newest = self.steps.len().saturating_sub(1);
        for index in 0..newest {
            if total <= target {
                break;
            }
            if self.shorten(index) {
                shortened += 1;
                total = self.tokens(backend).await;
            }
        }

        // 2. Fold the oldest steps into the "Earlier steps" list.
        let mut folded = 0;
        while total > target && self.steps.len() > KEEP_STEPS {
            self.fold();
            folded += 1;
            total = self.tokens(backend).await;
        }

        // 3. Still over the budget itself (a small context, long results):
        //    what's kept whole goes too, newest result first, then the steps
        //    themselves, then the oldest lines of the list. A prompt that is
        //    sent beats one the model can't read at all.
        if total > budget && self.shorten(self.steps.len().saturating_sub(1)) {
            shortened += 1;
            total = self.tokens(backend).await;
        }
        while total > budget && !self.steps.is_empty() {
            self.fold();
            folded += 1;
            total = self.tokens(backend).await;
        }
        while total > budget && self.folded.len() > 1 {
            self.folded.remove(0);
            self.dropped += 1;
            total = self.tokens(backend).await;
        }

        if total > budget {
            tracing::warn!(
                total,
                budget,
                "the prompt is over budget even after compacting"
            );
        }
        Prompt {
            messages: self.render(),
            tokens: total,
            compaction: Some(Compaction {
                before,
                after: total,
                shortened,
                folded,
            }),
        }
    }

    /// Replaces step `index`'s result with its short form, if it has one
    /// that is shorter. A tiny result can be shorter than its "removed to
    /// save space" line: then it stays as it is.
    fn shorten(&mut self, index: usize) -> bool {
        let Some(step) = self.steps.get_mut(index) else {
            return false;
        };
        match step.short.take() {
            Some(short) if short.len() < step.result.len() => {
                step.result = short;
                true
            }
            _ => false,
        }
    }

    /// Moves the oldest step into the "Earlier steps" list.
    fn fold(&mut self) {
        let step = self.steps.remove(0);
        self.folded.push(step.note);
    }

    /// How many tokens `text` is, with the counts this history keeps: for
    /// what's sent along with it.
    pub async fn count<B: Backend>(&mut self, backend: &B, text: &str) -> usize {
        self.counts.count(backend, text).await
    }

    /// The size of the prompt as it stands, in tokens.
    pub async fn tokens<B: Backend>(&mut self, backend: &B) -> usize {
        let mut total = 0;
        for message in self.render() {
            total += self.counts.count(backend, &message.content).await + MESSAGE_OVERHEAD;
        }
        total
    }

    /// The messages: the fixed start (with the folded steps' list), then two
    /// per step. Roles keep alternating user, assistant, user: chat templates
    /// expect that, and some refuse anything else.
    fn render(&self) -> Vec<Message> {
        let mut messages = self.fixed.clone();
        if !self.folded.is_empty() {
            let mut list = String::from(
                "Earlier steps, in short (their full results were removed to save space):",
            );
            if self.dropped > 0 {
                list.push_str(&format!("\n- ({} steps before these)", self.dropped));
            }
            for note in &self.folded {
                list.push_str("\n- ");
                list.push_str(note);
            }
            // After the plan comes the user's "go" message: the list joins it,
            // so no two user messages sit side by side.
            match messages.last_mut() {
                Some(last) if last.role == Role::User => {
                    last.content.push_str("\n\n");
                    last.content.push_str(&list);
                }
                _ => messages.push(Message::user(list)),
            }
        }
        for step in &self.steps {
            messages.push(Message::assistant(step.action.clone()));
            messages.push(Message::user(step.result.clone()));
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::fake::{FakeBackend, Mode};

    /// A history with a short fixed start: system, task, plan, go.
    fn history(budget: usize) -> History {
        let mut history = History::new("S".into(), budget, TokenCounts::new());
        history.push(Message::user("task"));
        history.push(Message::assistant("plan"));
        history.push(Message::user("go"));
        history
    }

    /// Step `n` with a result of `size` characters (= tokens, with the fake
    /// backend), shortenable to "[short n]" if `short`.
    fn step(n: u32, size: usize, short: bool) -> Step {
        Step {
            number: n,
            action: format!("a{n}"),
            result: "x".repeat(size),
            short: short.then(|| format!("[short {n}]")),
            note: format!("Step {n}: did a thing"),
        }
    }

    fn contents(prompt: &Prompt) -> Vec<&str> {
        prompt.messages.iter().map(|m| m.content.as_str()).collect()
    }

    #[tokio::test]
    async fn under_budget_nothing_changes() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(1000);
        history.push_step(step(1, 100, true));
        let prompt = history.prompt(&backend, 0).await;
        assert_eq!(prompt.compaction, None);
        assert_eq!(prompt.messages.len(), 6);
        // 1+4+4+2 (fixed) + 2+100 (step) characters, and 4 per message.
        assert_eq!(
            prompt.tokens,
            1 + 4 + 4 + 2 + 2 + 100 + 6 * MESSAGE_OVERHEAD
        );
    }

    #[tokio::test]
    async fn old_results_are_shortened_first_down_to_the_target() {
        let backend = FakeBackend::new(Mode::PerChar);
        // Fixed part: 27 tokens. Three steps of 110 each: 357 > 300.
        let mut history = history(300);
        for n in 1..=3 {
            history.push_step(step(n, 100, true));
        }
        let prompt = history.prompt(&backend, 0).await;
        let done = prompt.compaction.unwrap();
        // Shortening step 1 gives 266: under the budget but over the target
        // (225), so step 2 goes too. Step 3, the newest, never does.
        assert_eq!((done.shortened, done.folded), (2, 0));
        assert!(done.after <= 225, "{done:?}");
        let text = contents(&prompt);
        assert_eq!(text[5], "[short 1]");
        assert_eq!(text[7], "[short 2]");
        assert_eq!(text[9].len(), 100);

        // Nothing new: nothing changes, and what was shortened stays short.
        let again = history.prompt(&backend, 0).await;
        assert_eq!(again.compaction, None);
        assert_eq!(contents(&again), text);
    }

    #[tokio::test]
    async fn then_old_steps_are_folded_into_one_list() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(300);
        // Results that can't be shortened (errors, answers).
        for n in 1..=4 {
            history.push_step(step(n, 60, false));
        }
        let prompt = history.prompt(&backend, 0).await;
        let done = prompt.compaction.unwrap();
        assert_eq!((done.shortened, done.folded), (0, 2), "{done:?}");
        let text = contents(&prompt);
        // The list joins the "go" message; steps 3 and 4 follow whole.
        assert_eq!(
            text[3],
            "go\n\nEarlier steps, in short (their full results were removed to save \
             space):\n- Step 1: did a thing\n- Step 2: did a thing"
        );
        assert_eq!(&text[4..], ["a3", &"x".repeat(60), "a4", &"x".repeat(60)]);
        // User and assistant still take turns after the system prompt.
        for (i, message) in prompt.messages.iter().enumerate().skip(1) {
            let expected = if i % 2 == 1 {
                Role::User
            } else {
                Role::Assistant
            };
            assert_eq!(message.role, expected, "message {i}");
        }

        // Later folds add to the same list.
        for n in 5..=6 {
            history.push_step(step(n, 60, false));
        }
        let text = contents(&history.prompt(&backend, 0).await).join("|");
        assert!(
            text.contains("- Step 2: did a thing\n- Step 3: did a thing"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_short_form_longer_than_the_result_is_not_used() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(150);
        history.push_step(step(1, 3, true)); // "xxx" vs "[short 1]"
        history.push_step(step(2, 100, true));
        history.push_step(step(3, 3, true));
        let prompt = history.prompt(&backend, 0).await;
        assert_eq!(contents(&prompt)[5], "xxx");
        assert_eq!(contents(&prompt)[7], "[short 2]");
        assert_eq!(prompt.compaction.unwrap().shortened, 1);
    }

    #[tokio::test]
    async fn the_last_steps_stay_whole_while_they_fit() {
        let backend = FakeBackend::new(Mode::PerChar);
        // 27 + 210 + 210 = 447 > 260. Shortening step 1 gives 256: over the
        // target (195), but two steps are kept, and they fit the budget.
        let mut history = history(260);
        history.push_step(step(1, 200, true));
        history.push_step(step(2, 200, true));
        let prompt = history.prompt(&backend, 0).await;
        assert_eq!(contents(&prompt)[5], "[short 1]");
        assert_eq!(contents(&prompt)[7].len(), 200);
        assert_eq!(prompt.compaction.unwrap().folded, 0);
        assert!(prompt.tokens <= 260);
    }

    /// A 2048-token context with a long file read twice: the newest result
    /// is shortened too, rather than send what the model can't read.
    #[tokio::test]
    async fn when_nothing_else_fits_the_newest_result_is_shortened() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(100);
        history.push_step(step(1, 200, true));
        history.push_step(step(2, 200, true));
        let prompt = history.prompt(&backend, 0).await;
        assert_eq!(contents(&prompt)[5], "[short 1]");
        assert_eq!(contents(&prompt)[7], "[short 2]");
        assert_eq!(prompt.compaction.unwrap().shortened, 2);
        assert!(prompt.tokens <= 100, "{}", prompt.tokens);
    }

    /// Steps that can't be shortened are folded, the last ones too, and
    /// then the list loses its oldest lines, until the prompt fits.
    #[tokio::test]
    async fn then_every_step_is_folded_and_the_list_cut() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(300);
        for n in 1..=10 {
            history.push_step(step(n, 40, false));
        }
        let prompt = history.prompt(&backend, 0).await;
        assert!(prompt.tokens <= 300, "{}", prompt.tokens);
        assert_eq!(prompt.compaction.unwrap().folded, 10);
        let text = contents(&prompt);
        // System, task, plan, and "go" with the list: no steps left.
        assert_eq!(text.len(), 4);
        assert!(
            text[3].contains(" steps before these)\n- Step "),
            "{}",
            text[3]
        );
        assert!(text[3].ends_with("- Step 10: did a thing"), "{}", text[3]);
        assert!(!text[3].contains("Step 1: did"), "{}", text[3]);
    }

    /// The reply's schema and a nudge go out with the history: the budget
    /// holds them too.
    #[tokio::test]
    async fn what_is_sent_along_counts_against_the_budget() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(300);
        history.push_step(step(1, 100, true));
        history.push_step(step(2, 100, true));
        // 247 fits 300 ...
        assert_eq!(history.prompt(&backend, 0).await.compaction, None);
        // ... but not 300 less 100 sent along.
        let prompt = history.prompt(&backend, 100).await;
        assert_eq!(prompt.compaction.unwrap().shortened, 1);
        assert!(prompt.tokens + 100 <= 300, "{}", prompt.tokens);
        assert_eq!(contents(&prompt)[5], "[short 1]");
    }

    /// Only a fixed start that is too long by itself stays over budget.
    #[tokio::test]
    async fn a_fixed_start_too_long_for_the_budget_stays_over_it() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(20);
        history.push_step(step(1, 10, true));
        let prompt = history.prompt(&backend, 0).await;
        assert!(prompt.tokens > 20);
    }
}
