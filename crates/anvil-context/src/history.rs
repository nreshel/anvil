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
//!    The last [`KEEP_STEPS`] steps always stay whole.
//! 3. **Forget** the list's oldest lines, only if it's still over the budget:
//!    the list grows by a line a step, and a model that goes round in circles
//!    takes many. A count stands in for them.
//!
//! Both stop at [`TARGET_PERCENT`] of the budget, not at the budget itself.
//! That's for speed: llama-server reuses its cache only for the unchanged start
//! of the prompt (rule 8), and changing an old message changes everything after
//! it. Going down to 75% buys room for several steps before the next change,
//! instead of changing an old message every single step.

use anvil_llm::{Backend, Message, Role};

use crate::tokens::{MESSAGE_OVERHEAD, TokenCounts};

/// Steps that are never folded: the model needs its latest moves whole.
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
    /// Lines of that list left out.
    pub forgotten: usize,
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
    /// How many notes were taken off the front of `folded`.
    forgotten: usize,
    /// The steps still kept as messages, oldest first.
    steps: Vec<Step>,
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
            forgotten: 0,
            steps: Vec::new(),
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
    /// the budget. A shortened or folded step stays that way.
    pub async fn prompt<B: Backend>(&mut self, backend: &B) -> Prompt {
        self.prompt_with(backend, Vec::new()).await
    }

    /// The same, with `extra` sent after the history this once (a request
    /// to try again, say): it's counted, and the history makes room for it.
    pub async fn prompt_with<B: Backend>(&mut self, backend: &B, extra: Vec<Message>) -> Prompt {
        let mut extra_tokens = 0;
        for message in &extra {
            extra_tokens += self.counts.count(backend, &message.content).await + MESSAGE_OVERHEAD;
        }
        let budget = self.budget.saturating_sub(extra_tokens);
        let mut prompt = self.compacted(backend, budget).await;
        prompt.tokens += extra_tokens;
        prompt.messages.extend(extra);
        prompt
    }

    async fn compacted<B: Backend>(&mut self, backend: &B, budget: usize) -> Prompt {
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
            // A tiny result can be shorter than its "removed to save space"
            // line: then it stays as it is.
            let step = &mut self.steps[index];
            if let Some(short) = step.short.take()
                && short.len() < step.result.len()
            {
                step.result = short;
                shortened += 1;
                total = self.tokens(backend).await;
            }
        }

        // 2. Fold the oldest steps into the "Earlier steps" list.
        let mut folded = 0;
        while total > target && self.steps.len() > KEEP_STEPS {
            let step = self.steps.remove(0);
            self.folded.push(step.note);
            folded += 1;
            total = self.tokens(backend).await;
        }

        // 3. Still over: the list's oldest lines go, as many as it takes.
        let mut forgotten = 0;
        if total > budget {
            while total > target && !self.folded.is_empty() {
                self.folded.remove(0);
                self.forgotten += 1;
                forgotten += 1;
                total = self.tokens(backend).await;
            }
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
                forgotten,
            }),
        }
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
        if !self.folded.is_empty() || self.forgotten > 0 {
            let mut list = String::from(
                "Earlier steps, in short (their full results were removed to save space):",
            );
            match self.forgotten {
                0 => {}
                1 => list.push_str("\n- Step 1: left out to save space"),
                n => list.push_str(&format!("\n- Steps 1 to {n}: left out to save space")),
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
        let prompt = history.prompt(&backend).await;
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
        let prompt = history.prompt(&backend).await;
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
        let again = history.prompt(&backend).await;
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
        let prompt = history.prompt(&backend).await;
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

        // Later folds add to the same list. With 300 tokens there's no room
        // for four lines: they give way to a count.
        for n in 5..=6 {
            history.push_step(step(n, 60, false));
        }
        let prompt = history.prompt(&backend).await;
        assert!(prompt.tokens <= 300, "{}", prompt.tokens);
        let text = contents(&prompt).join("|");
        assert!(
            text.contains("removed to save space):\n- Steps 1 to 4: left out to save space|a5|"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_short_form_longer_than_the_result_is_not_used() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(40);
        history.push_step(step(1, 3, true)); // "xxx" vs "[short 1]"
        history.push_step(step(2, 3, true));
        let prompt = history.prompt(&backend).await;
        assert_eq!(contents(&prompt)[5], "xxx");
        assert_eq!(prompt.compaction.unwrap().shortened, 0);
    }

    #[tokio::test]
    async fn the_oldest_folded_steps_are_left_out_if_the_list_is_too_long() {
        let backend = FakeBackend::new(Mode::PerChar);
        // Room for the fixed start, the two steps kept whole and a few lines.
        let mut history = history(260);
        for n in 1..=12 {
            history.push_step(step(n, 10, false));
            let prompt = history.prompt(&backend).await;
            assert!(prompt.tokens <= 260, "after step {n}: {}", prompt.tokens);
        }
        let prompt = history.prompt(&backend).await;
        let go = contents(&prompt)[3];
        assert!(go.contains("\n- Steps 1 to "), "{go}");
        assert!(!go.contains("- Step 1: did a thing"), "{go}");
        // The two steps kept whole.
        assert_eq!(
            &contents(&prompt)[4..],
            ["a11", &"x".repeat(10), "a12", &"x".repeat(10)]
        );
    }

    #[tokio::test]
    async fn what_goes_after_the_history_is_made_room_for() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(600);
        for n in 1..=5 {
            history.push_step(step(n, 100, false));
        }
        // 27 fixed, 5 steps of 102 and 8 for their messages: 577, room for it.
        assert_eq!(history.prompt(&backend).await.compaction, None);
        let again = Message::user("y".repeat(100));
        let prompt = history.prompt_with(&backend, vec![again.clone()]).await;
        assert!(prompt.tokens <= 600, "{}", prompt.tokens);
        assert!(prompt.compaction.unwrap().folded > 0);
        assert_eq!(prompt.messages.last(), Some(&again));
    }

    #[tokio::test]
    async fn the_last_steps_are_kept_even_over_budget() {
        let backend = FakeBackend::new(Mode::PerChar);
        let mut history = history(50);
        history.push_step(step(1, 200, true));
        history.push_step(step(2, 200, true));
        let prompt = history.prompt(&backend).await;
        // Step 1 can be shortened; step 2 is the newest; nothing is folded.
        assert_eq!(contents(&prompt)[5], "[short 1]");
        assert_eq!(contents(&prompt)[7].len(), 200);
        assert_eq!(prompt.compaction.unwrap().folded, 0);
    }
}
