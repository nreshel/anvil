//! The steps of an answer as the desktop's thread shows them: one card per
//! tool call, titled as people say it ("Read src/lib.rs", "lines 1-9 of 9"),
//! with its state and its result to open, and the plan.
//!
//! The wording is the desktop's (crates/anvil-gui/src/thread.rs and
//! view.rs: `finished`, `headline`, `wanted`, `split_meta`), so a step reads
//! the same on both.

use anvil_agent::{AgentEvent, ServerNews, describe_call};
use anvil_tools::{
    DelegateCall, DocumentsCall, ExtraCall, MemoryCall, PluginCall, RemindersCall, ToolCall,
    WebCall,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CardState {
    Running,
    /// It waits for your yes.
    Waiting,
    Done,
    Failed,
}

/// One step of an answer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Card {
    /// The tool: "read_file", "edit", "web_search", "remember", a plugin's
    /// "server__tool"; "plan" for the plan, "note" for news on the way.
    pub tool: String,
    /// "Read", "Editing", "Searched the web for".
    pub verb: String,
    /// What, with `code` between backticks and counts like +3 −1.
    pub rest: String,
    /// Numbers for the right: "lines 1-9 of 9", "6 pages".
    pub meta: String,
    /// The result in full, to open: a diff, an error, the plan's steps (one a
    /// line).
    pub detail: String,
    pub state: CardState,
}

/// The cards so far. Each change says which one changed, for the app to show.
#[derive(Debug, Default)]
pub struct Cards {
    pub all: Vec<Card>,
    /// Each card's verb while it runs: what it says again once you allow it.
    running: Vec<String>,
    /// The card of a helper's call that waits for you: it has a card of its
    /// own, as the helper's card goes on running.
    for_helper: Option<usize>,
}

impl Cards {
    /// Takes in an event. Some(index) if it added or changed a card.
    pub fn hear(&mut self, event: &AgentEvent) -> Vec<usize> {
        match event {
            AgentEvent::Plan(steps) => vec![self.push(Card {
                tool: "plan".into(),
                verb: "Plan".into(),
                rest: String::new(),
                meta: match steps.len() {
                    1 => "1 step".into(),
                    n => format!("{n} steps"),
                },
                detail: steps.join("\n"),
                state: CardState::Running,
            })],
            AgentEvent::Step {
                action: anvil_agent::Action::Tool(call),
                ..
            } => {
                let mut changed = self.settle();
                changed.push(self.push(started(call)));
                changed
            }
            AgentEvent::Step { .. } => self.settle(),
            AgentEvent::ApprovalNeeded { call, .. } => self.waiting(call),
            AgentEvent::ToolResult { call, result } => {
                let Some(index) = self.running() else {
                    return Vec::new();
                };
                let card = &mut self.all[index];
                match result {
                    Ok(output) => {
                        let ok = output.exit_code.is_none_or(|code| code == 0);
                        card.state = if ok {
                            CardState::Done
                        } else {
                            CardState::Failed
                        };
                        let (verb, rest) = verb_and_rest(&finished(call, output.summary.clone()));
                        let (rest, meta) = split_meta(&rest);
                        (card.verb, card.rest, card.meta) = (verb, rest, meta);
                        // A helper's report goes under the steps it took.
                        card.detail = match call {
                            ToolCall::Delegate(_) if !card.detail.is_empty() => {
                                format!("{}\n\n{}", card.detail, output.text)
                            }
                            _ => output.text.clone(),
                        };
                        if let ToolCall::Edit {
                            search, replace, ..
                        } = call
                            && search.is_empty()
                        {
                            for line in replace.lines() {
                                card.detail.push_str("\n+");
                                card.detail.push_str(line);
                            }
                        }
                    }
                    Err(error) => {
                        card.state = CardState::Failed;
                        card.verb = failed_verb(call).into();
                        card.detail = error.to_string();
                    }
                }
                vec![index]
            }
            // The helper's steps, in its card as they're taken.
            AgentEvent::Helper { step, .. } => {
                let Some(index) = self.running() else {
                    return Vec::new();
                };
                let card = &mut self.all[index];
                if card.tool != "delegate" {
                    return Vec::new();
                }
                if !card.detail.is_empty() {
                    card.detail.push('\n');
                }
                card.detail.push_str(&format!("· {step}"));
                card.meta = match card.detail.lines().count() {
                    1 => "1 step".into(),
                    n => format!("{n} steps"),
                };
                vec![index]
            }
            AgentEvent::SkillUsed { skill, plugin } => vec![self.push(Card {
                tool: "skill".into(),
                verb: "Using".into(),
                rest: format!("{skill} from {plugin}"),
                meta: String::new(),
                detail: String::new(),
                state: CardState::Done,
            })],
            AgentEvent::Problem(problem) => vec![self.note(problem, CardState::Failed)],
            AgentEvent::Server(news) => vec![self.server(news)],
            AgentEvent::Done(outcome) => {
                let mut changed = self.settle();
                // The plan is done when the task is.
                if matches!(outcome, anvil_agent::Outcome::Finished { .. }) {
                    for (index, card) in self.all.iter_mut().enumerate() {
                        if card.tool == "plan" && card.state == CardState::Running {
                            card.state = CardState::Done;
                            changed.push(index);
                        }
                    }
                }
                changed
            }
            _ => Vec::new(),
        }
    }

    /// The call you were asked about: allowed, it goes on; refused, it's
    /// over.
    pub fn answered(&mut self, yes: bool) -> Vec<usize> {
        let Some(index) = self.position(CardState::Waiting) else {
            return Vec::new();
        };
        let card = &mut self.all[index];
        if self.for_helper.take() == Some(index) {
            // The helper goes on in its own card, and reports there.
            card.state = if yes {
                CardState::Done
            } else {
                CardState::Failed
            };
            card.verb = card
                .verb
                .replacen("Wants to", "Allowed to", usize::from(yes));
            if !yes {
                card.detail = "You said no.".into();
            }
        } else if yes {
            card.state = CardState::Running;
            card.verb.clone_from(&self.running[index]);
        } else {
            card.state = CardState::Failed;
            card.detail = "You said no.".into();
        }
        vec![index]
    }

    /// News on the way, as a card of its own.
    pub fn note(&mut self, text: &str, state: CardState) -> usize {
        self.push(Card {
            tool: "note".into(),
            verb: String::new(),
            rest: text.into(),
            meta: String::new(),
            detail: String::new(),
            state,
        })
    }

    /// A plugin's tool server: connecting, then ready or not, on one card,
    /// as the desktop's line for it.
    fn server(&mut self, news: &ServerNews) -> usize {
        let (server, verb, meta, detail, state) = match news {
            ServerNews::Starting { server } => (
                server,
                "Connecting to",
                String::new(),
                String::new(),
                CardState::Running,
            ),
            ServerNews::Ready { server, tools } => (
                server,
                "Connected to",
                match tools.len() {
                    1 => "1 tool".into(),
                    n => format!("{n} tools"),
                },
                tools.join("\n"),
                CardState::Done,
            ),
            ServerNews::Failed { server, why } => (
                server,
                "Couldn't connect to",
                String::new(),
                why.clone(),
                CardState::Failed,
            ),
        };
        let card = Card {
            tool: "server".into(),
            verb: verb.into(),
            rest: server.clone(),
            meta,
            detail,
            state,
        };
        let connecting = self.all.iter().rposition(|card| {
            card.tool == "server" && card.rest == *server && card.state == CardState::Running
        });
        match connecting {
            Some(index) => {
                self.running[index].clone_from(&card.verb);
                self.all[index] = card;
                index
            }
            None => self.push(card),
        }
    }

    fn push(&mut self, card: Card) -> usize {
        self.running.push(card.verb.clone());
        self.all.push(card);
        self.all.len() - 1
    }

    /// The call that runs: not the plan, nor a server while it connects.
    fn running(&self) -> Option<usize> {
        self.all.iter().rposition(|card| {
            card.state == CardState::Running && !matches!(card.tool.as_str(), "plan" | "server")
        })
    }

    fn position(&self, state: CardState) -> Option<usize> {
        self.all.iter().rposition(|card| card.state == state)
    }

    fn waiting(&mut self, call: &ToolCall) -> Vec<usize> {
        // The assistant asks before a call it hasn't shown yet.
        let index = match self.running() {
            // A helper asks: its card runs on, and the call gets one of its own.
            Some(index) if self.all[index].tool == "delegate" && call.name() != "delegate" => {
                let index = self.push(started(call));
                self.for_helper = Some(index);
                index
            }
            Some(index) => index,
            None => self.push(started(call)),
        };
        let card = &mut self.all[index];
        card.state = CardState::Waiting;
        card.verb = wanted(call.name()).into();
        vec![index]
    }

    /// A call that never got a result was not run: its card doesn't spin on.
    fn settle(&mut self) -> Vec<usize> {
        let mut changed = Vec::new();
        for (index, card) in self.all.iter_mut().enumerate() {
            if card.state == CardState::Running && !matches!(card.tool.as_str(), "plan" | "server")
            {
                card.state = CardState::Failed;
                card.meta = "not run".into();
                changed.push(index);
            }
        }
        changed
    }
}

/// The card of a call that starts.
fn started(call: &ToolCall) -> Card {
    let tool = call.name().to_owned();
    let described = describe_call(call);
    let rest = described
        .strip_prefix(tool.as_str())
        .unwrap_or(&described)
        .trim_start_matches(':')
        .trim_start();
    let (create, rest) = match rest.strip_prefix("create ") {
        Some(path) if tool == "edit" => (true, path),
        _ => (false, rest),
    };
    let verb = if create {
        "Creating"
    } else {
        started_verb(&tool)
    };
    let rest = match call {
        ToolCall::Extra(call) => used(call),
        ToolCall::Memory(MemoryCall::Remember { fact }) => code(fact),
        ToolCall::Web(WebCall::WebSearch { query })
        | ToolCall::Documents(DocumentsCall::SearchDocuments { query }) => code(query),
        ToolCall::Reminders(RemindersCall::AddReminder { text, .. }) => code(text),
        ToolCall::Delegate(DelegateCall::Delegate { task, agent }) => {
            format!(
                "the {} {}",
                agent.as_deref().unwrap_or("helper"),
                code(task)
            )
        }
        _ => rest.to_owned(),
    };
    Card {
        tool,
        verb: verb.into(),
        rest,
        meta: String::new(),
        detail: String::new(),
        state: CardState::Running,
    }
}

/// The verb while it runs.
fn started_verb(tool: &str) -> &'static str {
    match tool {
        "edit" => "Editing",
        "read_file" => "Reading",
        "list_dir" => "Listing",
        "search" => "Searching",
        "run_command" => "Running",
        "web_search" => "Searching the web for",
        "search_documents" => "Searching your documents for",
        "read_document" => "Reading",
        "web_read" => "Opening",
        "add_plugin" => "Adding plugin",
        "read_plugin" => "Reading plugin",
        "change_plugin" => "Changing plugin",
        "remember" => "Remembering",
        "add_reminder" => "Adding",
        "list_reminders" => "Looking at your reminders",
        "change_reminder" => "Changing reminder",
        "add_flashcards" => "Adding",
        "delegate" => "Asking",
        _ => "Using",
    }
}

/// The verb of a call that failed.
fn failed_verb(call: &ToolCall) -> &'static str {
    match call {
        ToolCall::ReadFile { .. } => "Couldn't read",
        ToolCall::ListDir { .. } => "Couldn't list",
        ToolCall::Search { .. } => "Couldn't search",
        ToolCall::Edit { search, .. } if search.is_empty() => "Couldn't create",
        ToolCall::Edit { .. } => "Couldn't edit",
        ToolCall::RunCommand { .. } => "Couldn't run",
        ToolCall::Web(WebCall::WebSearch { .. }) => "Couldn't search the web for",
        ToolCall::Web(WebCall::WebRead { .. }) => "Couldn't open",
        ToolCall::Plugin(PluginCall::AddPlugin { .. }) => "Couldn't add plugin",
        ToolCall::Plugin(PluginCall::ReadPlugin { .. }) => "Couldn't read plugin",
        ToolCall::Plugin(PluginCall::ChangePlugin { .. }) => "Couldn't change plugin",
        ToolCall::Memory(_) => "Couldn't remember",
        ToolCall::Reminders(RemindersCall::AddReminder { .. }) => "Couldn't add",
        ToolCall::Reminders(RemindersCall::ListReminders {}) => "Couldn't look at your reminders",
        ToolCall::Reminders(RemindersCall::ChangeReminder { .. }) => "Couldn't change reminder",
        ToolCall::Flashcards(_) => "Couldn't add",
        ToolCall::Documents(DocumentsCall::SearchDocuments { .. }) => {
            "Couldn't search your documents for"
        }
        ToolCall::Documents(DocumentsCall::ReadDocument { .. }) => "Couldn't read",
        ToolCall::Extra(_) => "Couldn't use",
        ToolCall::Delegate(_) => "Couldn't ask",
    }
}

/// The verb of a call that waits for your approval.
fn wanted(tool: &str) -> &'static str {
    match tool {
        "run_command" => "Wants to run",
        "edit" => "Wants to edit",
        "web_read" => "Wants to open",
        "web_search" => "Wants to search the web for",
        "add_plugin" => "Wants to add plugin",
        "change_plugin" => "Wants to change plugin",
        "remember" => "Wants to remember",
        "add_flashcards" => "Wants to add",
        _ => "Wants to use",
    }
}

/// A finished call's title, from the tool's summary.
fn finished(call: &ToolCall, summary: String) -> String {
    match call {
        ToolCall::Extra(call) => format!("Used {}", used(call)),
        ToolCall::Memory(MemoryCall::Remember { fact }) => format!("Remembered {}", code(fact)),
        ToolCall::Documents(DocumentsCall::SearchDocuments { query }) => {
            let found = summary.trim_start_matches("Found ");
            let found = found.trim_start_matches("in ");
            format!("Searched your documents for {}: {found}", code(query))
        }
        ToolCall::Web(WebCall::WebSearch { query }) => {
            let found = summary.trim_start_matches("Found ");
            format!("Searched the web for {}: {found}", code(query))
        }
        ToolCall::Web(WebCall::WebRead { url, .. }) => {
            let page = url.trim_start_matches("https://");
            let read = summary.trim_start_matches("Read ");
            let length = read.split_once(" of ").map_or(read, |(length, _)| length);
            format!("Read {}: {length}", code(page))
        }
        ToolCall::Delegate(DelegateCall::Delegate { task, agent }) => {
            let who = agent.as_deref().unwrap_or("helper");
            let how = summary.trim_start_matches(&format!("The {who} "));
            format!("Asked the {who} {}: {how}", code(task))
        }
        _ => summary,
    }
}

/// "Searched the web for `x`: 6 pages" → ("Searched", "the web for …"); the
/// verbs of more than one word stay whole.
fn verb_and_rest(title: &str) -> (String, String) {
    const LONG: &str = "Searched the web for";
    if let Some(rest) = title.strip_prefix(LONG) {
        return (LONG.into(), rest.trim_start().into());
    }
    let (verb, rest) = title.split_once(' ').unwrap_or((title, ""));
    (verb.into(), rest.into())
}

/// The details a summary ends with, for the right-hand side.
fn split_meta(rest: &str) -> (String, String) {
    if let Some((what, meta)) = split_colon(rest) {
        return (what.into(), meta.replacen(" in ", " · ", 1));
    }
    if let Some((what, lines)) = rest.split_once(", lines ") {
        return (what.into(), format!("lines {lines}"));
    }
    (rest.into(), String::new())
}

/// Splits at the first ": " that isn't inside `code`.
fn split_colon(text: &str) -> Option<(&str, &str)> {
    let mut code = false;
    for (at, letter) in text.char_indices() {
        match letter {
            '`' => code = !code,
            ':' if !code && text[at..].starts_with(": ") => {
                return Some((&text[..at], &text[at + 2..]));
            }
            _ => {}
        }
    }
    None
}

fn code(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

/// A plugin's tool and what it was given: "Get time `city: Delft`".
fn used(call: &ExtraCall) -> String {
    match anvil_agent::arguments(call).as_str() {
        "" => call.title.clone(),
        given => format!("{} {}", call.title, code(given)),
    }
}

#[cfg(test)]
mod tests {
    use anvil_agent::Action;
    use anvil_tools::{ToolError, ToolOutput};

    use super::*;

    fn step(call: ToolCall) -> AgentEvent {
        AgentEvent::Step {
            number: 1,
            action: Action::Tool(call),
        }
    }

    fn read() -> ToolCall {
        ToolCall::ReadFile {
            path: "src/lib.rs".into(),
            start_line: None,
            end_line: None,
        }
    }

    fn shown(card: &Card) -> [&str; 3] {
        [&card.verb, &card.rest, &card.meta]
    }

    #[test]
    fn a_call_reads_as_the_desktop_says_it() {
        let mut cards = Cards::default();
        assert_eq!(cards.hear(&step(read())), [0]);
        assert_eq!(shown(&cards.all[0]), ["Reading", "src/lib.rs", ""]);
        assert_eq!(cards.all[0].state, CardState::Running);
        let output = ToolOutput {
            summary: "Read src/lib.rs, lines 1-9 of 9".into(),
            text: "1 fn main() {}".into(),
            exit_code: None,
        };
        let result = AgentEvent::ToolResult {
            call: read(),
            result: Ok(output),
        };
        assert_eq!(cards.hear(&result), [0]);
        assert_eq!(
            shown(&cards.all[0]),
            ["Read", "src/lib.rs", "lines 1-9 of 9"]
        );
        assert_eq!(cards.all[0].state, CardState::Done);
        assert_eq!(cards.all[0].detail, "1 fn main() {}");
    }

    fn ask_helper() -> ToolCall {
        ToolCall::Delegate(DelegateCall::Delegate {
            task: "fix the typo".into(),
            agent: Some("fixer".into()),
        })
    }

    #[test]
    fn a_helper_works_in_one_card_and_asks_in_another() {
        let mut cards = Cards::default();
        cards.hear(&step(ask_helper()));
        assert_eq!(
            shown(&cards.all[0]),
            ["Asking", "the fixer `fix the typo`", ""]
        );
        let helper = |step: &str| AgentEvent::Helper {
            agent: "fixer".into(),
            step: step.into(),
        };
        assert_eq!(cards.hear(&helper("read_file src/lib.rs")), [0]);
        assert_eq!(cards.all[0].meta, "1 step");
        // It wants a change: you're asked on a card of its own.
        let edit = ToolCall::Edit {
            path: "src/lib.rs".into(),
            search: "teh".into(),
            replace: "the".into(),
        };
        let (answer, _) = tokio::sync::oneshot::channel();
        assert_eq!(
            cards.hear(&AgentEvent::ApprovalNeeded { call: edit, answer }),
            [1]
        );
        assert_eq!(cards.all[1].verb, "Wants to edit");
        assert_eq!(cards.all[0].state, CardState::Running);
        assert_eq!(cards.answered(true), [1]);
        assert_eq!(cards.all[1].verb, "Allowed to edit");
        assert_eq!(cards.all[1].state, CardState::Done);
        assert_eq!(cards.hear(&helper("edit src/lib.rs")), [0]);
        // Its report goes under its steps.
        let output = ToolOutput {
            summary: "The fixer reported back".into(),
            text: "Report from the fixer:\nFixed line 3.".into(),
            exit_code: None,
        };
        let result = AgentEvent::ToolResult {
            call: ask_helper(),
            result: Ok(output),
        };
        assert_eq!(cards.hear(&result), [0]);
        assert_eq!(
            shown(&cards.all[0]),
            ["Asked", "the fixer `fix the typo`", "reported back"]
        );
        assert_eq!(
            cards.all[0].detail,
            "· read_file src/lib.rs\n· edit src/lib.rs\n\nReport from the fixer:\nFixed line 3."
        );
    }

    #[test]
    fn a_server_connects_on_one_card_while_calls_go_on() {
        let mut cards = Cards::default();
        let news = |news| AgentEvent::Server(news);
        cards.hear(&news(ServerNews::Starting {
            server: "deepwiki".into(),
        }));
        cards.hear(&news(ServerNews::Starting {
            server: "docs".into(),
        }));
        assert_eq!(shown(&cards.all[0]), ["Connecting to", "deepwiki", ""]);
        // A call's result is the call's, not a connecting server's, and
        // the next step doesn't call the servers "not run".
        cards.hear(&step(read()));
        let output = ToolOutput {
            summary: "Read src/lib.rs, lines 1-9 of 9".into(),
            text: String::new(),
            exit_code: None,
        };
        let result = AgentEvent::ToolResult {
            call: read(),
            result: Ok(output),
        };
        assert_eq!(cards.hear(&result), [2]);
        cards.hear(&step(read()));
        assert_eq!(cards.all[0].state, CardState::Running);
        assert_eq!(cards.all[1].state, CardState::Running);
        let tools = vec!["Ask question".into(), "Read wiki".into()];
        assert_eq!(
            cards.hear(&news(ServerNews::Ready {
                server: "deepwiki".into(),
                tools,
            })),
            [0]
        );
        assert_eq!(
            shown(&cards.all[0]),
            ["Connected to", "deepwiki", "2 tools"]
        );
        assert_eq!(cards.all[0].state, CardState::Done);
        cards.hear(&news(ServerNews::Failed {
            server: "docs".into(),
            why: "it didn't answer".into(),
        }));
        assert_eq!(cards.all[1].verb, "Couldn't connect to");
        assert_eq!(cards.all[1].detail, "it didn't answer");
        assert_eq!(cards.all.len(), 4);
    }

    #[test]
    fn a_failed_call_says_so_and_why() {
        let mut cards = Cards::default();
        cards.hear(&step(read()));
        let result = AgentEvent::ToolResult {
            call: read(),
            result: Err(ToolError::Rejected("No file src/lib.rs.".into())),
        };
        cards.hear(&result);
        assert_eq!(cards.all[0].verb, "Couldn't read");
        assert_eq!(cards.all[0].state, CardState::Failed);
        assert!(!cards.all[0].detail.is_empty());
    }

    #[test]
    fn a_web_search_and_a_new_file_have_their_own_words() {
        let mut cards = Cards::default();
        let search = ToolCall::Web(WebCall::WebSearch {
            query: "rust 2024".into(),
        });
        cards.hear(&step(search.clone()));
        assert_eq!(
            shown(&cards.all[0]),
            ["Searching the web for", "`rust 2024`", ""]
        );
        let output = ToolOutput {
            summary: "Found 6 pages".into(),
            text: String::new(),
            exit_code: None,
        };
        cards.hear(&AgentEvent::ToolResult {
            call: search,
            result: Ok(output),
        });
        assert_eq!(
            shown(&cards.all[0]),
            ["Searched the web for", "`rust 2024`", "6 pages"]
        );
        let create = ToolCall::Edit {
            path: "new.txt".into(),
            search: String::new(),
            replace: "fresh".into(),
        };
        cards.hear(&step(create));
        assert_eq!(shown(&cards.all[1]), ["Creating", "new.txt", ""]);
    }

    #[test]
    fn an_approval_waits_then_goes_on_or_ends() {
        let mut cards = Cards::default();
        let edit = ToolCall::Edit {
            path: "a.txt".into(),
            search: "a".into(),
            replace: "b".into(),
        };
        cards.hear(&step(edit.clone()));
        let (answer, _) = tokio::sync::oneshot::channel();
        cards.hear(&AgentEvent::ApprovalNeeded { call: edit, answer });
        assert_eq!(cards.all[0].verb, "Wants to edit");
        assert_eq!(cards.all[0].state, CardState::Waiting);
        assert_eq!(cards.answered(true), [0]);
        assert_eq!(cards.all[0].verb, "Editing");
        assert_eq!(cards.all[0].state, CardState::Running);
        // The next step: one that never got a result wasn't run.
        assert_eq!(cards.hear(&step(read())), [0, 1]);
        assert_eq!(cards.all[0].state, CardState::Failed);
        assert_eq!(cards.all[0].meta, "not run");
    }
}
