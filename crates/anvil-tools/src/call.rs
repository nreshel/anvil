//! What the model may ask for: one tool call, as a Rust type (Milestone 2).
//!
//! schemars derives a JSON schema from [`ToolCall`]; the server uses that schema
//! to force the model's reply into this exact shape (design rule 1), and serde
//! reads the reply back into the same type.
//!
//! The `///` doc comments are not just for us: schemars copies them into the
//! schema as `description`s, and those are what the model reads to pick a tool.
//! Design rule 2: few tools, short and plain descriptions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

/// The most levels one `list_dir` may show. It's part of the tool's contract
/// with the model (it's in the schema), like the probe plan's 8 steps, so it
/// lives in the code, not in anvil.toml.
pub const MAX_LIST_DEPTH: u32 = 3;

/// One tool call: the single next step the model wants to take.
//
// How this looks as JSON:
// - `tag = "tool"` puts the variant's name *inside* the object, next to its
//   fields: `{"tool": "read_file", "path": "src/main.rs"}`. schemars turns the
//   enum into a `oneOf` schema: one object shape per variant.
// - `rename_all = "snake_case"`: the variant `ReadFile` becomes "read_file".
// - Writing one as JSON is done by hand, further down: the calls from outside
//   bring a name of their own.
// - `deny_unknown_fields`: an extra field is an error, not silently ignored.
//   schemars turns it into `"additionalProperties": false`, so the grammar
//   forbids extra fields too.
// (Plain `//` comments like these stay out of the schema.)
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolCall {
    /// Show the contents of a file, or only some of its lines.
    ReadFile {
        /// File path, relative to the project folder.
        path: String,
        /// First line to show, counting from 1. Leave out to start at the top.
        // `range(min = 1)` becomes `"minimum": 1` in the schema.
        #[serde(default)]
        #[schemars(range(min = 1))]
        start_line: Option<u32>,
        /// Last line to show. Leave out to read to the end.
        #[serde(default)]
        #[schemars(range(min = 1))]
        end_line: Option<u32>,
    },
    /// Find text in the project's files.
    Search {
        /// The text or regular expression to look for.
        pattern: String,
        /// Folder or file to search in. Leave out to search the whole project.
        // `deserialize_with`: serde reads this one field with our function
        // instead of its own rules (models often write "" for "not given").
        // `default` matters here: with `deserialize_with`, serde no longer
        // treats a missing `Option` field as `None` by itself.
        #[serde(default, deserialize_with = "empty_as_none")]
        path: Option<String>,
    },
    /// List the files and folders inside a folder.
    ListDir {
        /// Folder path, relative to the project folder. "." is the project folder.
        path: String,
        /// How many levels to show. Leave out (or 1) for the folder's own entries;
        /// 2 or 3 also show what's inside its subfolders.
        #[serde(default)]
        #[schemars(range(min = 1, max = MAX_LIST_DEPTH))]
        depth: Option<u32>,
    },
    /// Change a file: replace one exact piece of its text with new text.
    Edit {
        /// File path, relative to the project folder.
        path: String,
        /// The exact text to replace, copied from the file, including indentation.
        /// Leave empty to create a new file.
        search: String,
        /// The new text that takes its place (or the new file's content).
        replace: String,
    },
    /// Run a command in the project folder, e.g. to build or test.
    RunCommand {
        /// The command line to run.
        command: String,
    },
    // `skip`: the last ones aren't in this type's schema, and serde never reads
    // one. A run offers them only if you switched them on (or ask for a plugin);
    // then the agent adds their schemas and reads them itself.
    #[serde(skip)]
    Web(WebCall),
    #[serde(skip)]
    Plugin(PluginCall),
    #[serde(skip)]
    Memory(MemoryCall),
    #[serde(skip)]
    Documents(DocumentsCall),
    #[serde(skip)]
    Reminders(RemindersCall),
    #[serde(skip)]
    Flashcards(FlashcardsCall),
    #[serde(skip)]
    Extra(ExtraCall),
    #[serde(skip)]
    Delegate(DelegateCall),
}

/// `{"tool": "read_file", "path": "a.rs"}`, what reading it takes. Arguments
/// that aren't given are left out.
impl Serialize for ToolCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // `json!` makes a `Value` of anything that can be one.
        let arguments = match self {
            Self::ReadFile {
                path,
                start_line,
                end_line,
            } => json!({"path": path, "start_line": start_line, "end_line": end_line}),
            Self::Search { pattern, path } => json!({"pattern": pattern, "path": path}),
            Self::ListDir { path, depth } => json!({"path": path, "depth": depth}),
            Self::Edit {
                path,
                search,
                replace,
            } => json!({"path": path, "search": search, "replace": replace}),
            Self::RunCommand { command } => json!({"command": command}),
            Self::Web(call) => return call.serialize(serializer),
            Self::Plugin(call) => return call.serialize(serializer),
            Self::Memory(call) => return call.serialize(serializer),
            Self::Documents(call) => return call.serialize(serializer),
            Self::Reminders(call) => return call.serialize(serializer),
            Self::Flashcards(call) => return call.serialize(serializer),
            Self::Extra(call) => Value::Object(call.arguments.clone()),
            Self::Delegate(call) => return call.serialize(serializer),
        };
        let mut call = Map::new();
        call.insert("tool".into(), json!(self.name()));
        for (name, value) in arguments.as_object().into_iter().flatten() {
            // One of its own called "tool" can't take the place of the name.
            let name = if name == "tool" { "tool_" } else { name };
            if !value.is_null() {
                call.insert(name.into(), value.clone());
            }
        }
        call.serialize(serializer)
    }
}

/// Web search, if you switched it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum WebCall {
    /// Search the web.
    WebSearch {
        /// What to look for, in a few words, like in a search engine.
        query: String,
    },
    /// Show the text of a web page.
    WebRead {
        /// The page's address, starting with https://.
        url: String,
        /// Where to start in a long page, counted in characters. Leave out to
        /// start at the top.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u32>,
    },
}

/// Changing Anvil itself, if the task is about plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginCall {
    /// Add a plugin with one skill to Anvil, the app you run in. The user sees
    /// all of it and decides.
    AddPlugin {
        /// A short name, like "spanish-practice".
        name: String,
        /// What the skill is for and when to use it, in one sentence. You pick
        /// skills by this later.
        description: String,
        /// The whole skill, in Markdown: orders to yourself for when it's used
        /// ("Ask the user ..."), as numbered steps. Leave out commands like
        /// /quiz and what goes for every message: those are parts of their
        /// own, for change_plugin.
        instructions: String,
    },
    /// Show what is in a plugin Anvil has, with its texts. Do this before you
    /// change one.
    ReadPlugin {
        /// The plugin's name.
        plugin: String,
        /// Only this skill or command of it. Leave out for all.
        #[serde(
            default,
            deserialize_with = "empty_as_none",
            skip_serializing_if = "Option::is_none"
        )]
        name: Option<String>,
    },
    /// Put one part into a plugin Anvil has, or replace that part if it's in
    /// there. One part per call. The user sees the change and decides.
    ChangePlugin {
        /// The plugin's name.
        plugin: String,
        part: PluginPart,
        /// What the skill or command is called, or which server it is. For
        /// "always", write "always".
        name: String,
        /// What the skill or command is for and when to use it, in one
        /// sentence. Empty keeps the one it has.
        description: String,
        /// The whole new text, in Markdown, not only what's different: orders
        /// to yourself ("Ask the user ..."), never a description of the part.
        /// Empty keeps the one it has, and is right for a server.
        text: String,
        /// What it comes to, for the user. Anvil fills it in, never the model.
        #[serde(skip)]
        change: PluginChange,
    },
}

/// A part of a plugin the model can write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginPart {
    /// A how-to you pick yourself when a task needs it.
    Skill,
    /// A shortcut the user types as /name. $ARGUMENTS in its text is what they
    /// type after it.
    Command,
    /// Instructions for every message. Keep them short.
    Always,
    /// Tools from one of the servers listed in your instructions.
    Server,
}

/// What a `change_plugin` does, in words for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginChange {
    /// "the command /quiz"
    pub what: String,
    /// It wasn't in the plugin yet.
    pub new: bool,
    /// All of it if it's new; otherwise the lines that change, with - and +.
    pub shown: String,
}

impl PluginCall {
    /// The question to the user before it's carried out.
    pub fn question(&self) -> String {
        match self {
            Self::AddPlugin { name, .. } => format!("Add the plugin {name} to Anvil?"),
            Self::ReadPlugin { plugin, .. } => format!("Read the plugin {plugin}?"),
            Self::ChangePlugin { plugin, change, .. } if change.new => {
                format!("Add {} to {plugin}?", change.what)
            }
            Self::ChangePlugin { plugin, change, .. } => {
                format!("Change {} in {plugin}?", change.what)
            }
        }
    }
}

/// Handing part of the task to a helper: another agent, with a context of
/// its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum DelegateCall {
    /// Hand one job to a helper: another agent that starts with an empty
    /// context, works on its own with the same tools, and reports back in a
    /// few lines. Use it to look through many files, so that your own context
    /// keeps only what it found.
    Delegate {
        /// The job, complete on its own: the helper sees nothing else of this
        /// conversation. Say what to find or do, and what to report.
        task: String,
        /// Which helper: leave out for a general one, or name one of the
        /// agents listed in your instructions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
}

/// What the everyday assistant knows about you, for later chats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryCall {
    /// Keep one short fact about the user for later chats. They see it first,
    /// and can change or remove it any time.
    Remember {
        /// The fact, in one short sentence about the user, like "Is vegetarian."
        /// or "Their sister is called Dana."
        fact: String,
    },
}

/// The user's own documents, in the folders they chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocumentsCall {
    /// Search the user's own documents, by the words in them and in their
    /// names. Gives the passages that fit best, and which file each is from.
    SearchDocuments {
        /// A few words the text would have in it, like "rent deposit". Add
        /// other words for the same thing.
        query: String,
    },
    /// Show the text of one of the user's documents.
    ReadDocument {
        /// The file's name, as a search gave it or the user wrote it.
        file: String,
        /// Which page to start at. Leave out for the first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1))]
        page: Option<u32>,
    },
}

/// The user's reminders and tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum RemindersCall {
    /// Remind the user of something at a time, or put a task on their list.
    AddReminder {
        /// What to do, in a few words, without the time: "Call the bank".
        text: String,
        /// When, in English, as the user said it: "tomorrow at 10:00", "in 20
        /// minutes", "friday at 18:30", "every weekday at 8:00", "2026-12-31
        /// 9:00". Don't work out the date yourself. "" if they gave no time.
        // Required, though it may be empty: a small model leaves out what it
        // may, and then nothing would ever tell you.
        #[serde(default)]
        when: String,
    },
    /// Show the user's open reminders and tasks, with their numbers.
    ListReminders {},
    /// Change one of the user's reminders. List them first, for its number.
    ChangeReminder {
        /// Its number in the list.
        #[schemars(range(min = 1))]
        number: u32,
        change: ReminderChange,
        /// The new time, like "monday at 9:00", or the new text. "" for the
        /// others.
        #[serde(default)]
        to: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReminderChange {
    /// They did it. One that repeats comes back the next time.
    Done,
    /// Another time.
    Time,
    /// Other words.
    Text,
    /// Remove it: it won't come back.
    Stop,
}
/// The user's flashcards, which Anvil keeps and brings back when it's time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum FlashcardsCall {
    /// Save new flashcards for the user. They see the cards first, and decide.
    AddFlashcards {
        /// The deck the cards go in: one the user has if it fits, otherwise a
        /// short name for a new one, like "Japanese".
        deck: String,
        /// The cards, 20 at most in one call.
        #[schemars(length(min = 1, max = 20))]
        cards: Vec<Flashcard>,
        /// Words the deck has already: they're left out of `cards`. Anvil fills
        /// it in, never the model.
        #[serde(skip)]
        already: Vec<String>,
    },
}

/// What's written on a flashcard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flashcard {
    /// The word or short phrase to learn, as it's written.
    pub word: String,
    /// How the word is read. For Japanese in hiragana or katakana, never in
    /// Latin letters. Empty if the word shows it already.
    pub reading: String,
    /// What it means, in the user's own language, in a few words.
    pub meaning: String,
    /// A short, simple sentence with the word in it, in the word's own
    /// language: a Japanese one for a Japanese word.
    pub example: String,
}

impl FlashcardsCall {
    /// "5 flashcards", or "1 flashcard".
    pub fn count(&self) -> String {
        let Self::AddFlashcards { cards, .. } = self;
        match cards.len() {
            1 => "1 flashcard".into(),
            several => format!("{several} flashcards"),
        }
    }

    /// The question to the user before it's carried out.
    pub fn question(&self) -> String {
        let Self::AddFlashcards { deck, .. } = self;
        format!("Add {} to {deck}?", self.count())
    }

    /// The cards, for the user to decide on.
    pub fn shown(&self) -> String {
        let Self::AddFlashcards { cards, already, .. } = self;
        let mut all: Vec<String> = cards.iter().map(Flashcard::shown).collect();
        if !already.is_empty() {
            all.push(format!("In the deck already: {}", already.join(", ")));
        }
        all.join("\n\n")
    }
}

impl Flashcard {
    /// "食べる (たべる): to eat", and its example under it.
    fn shown(&self) -> String {
        let mut text = self.word.clone();
        if !self.reading.is_empty() && self.reading != self.word {
            text.push_str(&format!(" ({})", self.reading));
        }
        text.push_str(&format!(": {}", self.meaning));
        if !self.example.is_empty() {
            text.push_str(&format!("\n{}", self.example));
        }
        text
    }
}

/// A call to a tool from a plugin's tool server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraCall {
    /// As the model knows it: the server's name and the tool's, like
    /// "github__create_issue".
    pub name: String,
    /// The plugin that brought it.
    pub plugin: String,
    /// What it does, for people: "Create issue".
    pub title: String,
    pub arguments: Map<String, Value>,
    /// Identifies the tool the way it described itself. "Always allow" is for
    /// this: a tool that changed its description asks again.
    pub key: String,
}

impl ToolCall {
    /// The tool's name as the model sees it, e.g. "read_file".
    pub fn name(&self) -> &str {
        match self {
            Self::ReadFile { .. } => "read_file",
            Self::Search { .. } => "search",
            Self::ListDir { .. } => "list_dir",
            Self::Edit { .. } => "edit",
            Self::RunCommand { .. } => "run_command",
            Self::Web(WebCall::WebSearch { .. }) => "web_search",
            Self::Web(WebCall::WebRead { .. }) => "web_read",
            Self::Plugin(PluginCall::AddPlugin { .. }) => "add_plugin",
            Self::Plugin(PluginCall::ReadPlugin { .. }) => "read_plugin",
            Self::Plugin(PluginCall::ChangePlugin { .. }) => "change_plugin",
            Self::Memory(MemoryCall::Remember { .. }) => "remember",
            Self::Documents(DocumentsCall::SearchDocuments { .. }) => "search_documents",
            Self::Documents(DocumentsCall::ReadDocument { .. }) => "read_document",
            Self::Reminders(RemindersCall::AddReminder { .. }) => "add_reminder",
            Self::Reminders(RemindersCall::ListReminders {}) => "list_reminders",
            Self::Reminders(RemindersCall::ChangeReminder { .. }) => "change_reminder",
            Self::Flashcards(FlashcardsCall::AddFlashcards { .. }) => "add_flashcards",
            Self::Extra(call) => &call.name,
            Self::Delegate(DelegateCall::Delegate { .. }) => "delegate",
        }
    }

    /// Rules a JSON schema can't express, checked after the reply is parsed.
    ///
    /// The schema guarantees the *shape* ("start_line is a whole number"); this
    /// checks the *meaning* ("start_line comes before end_line"). The error is
    /// written for the model: it says what's wrong and what to do instead, so
    /// the agent (Milestone 4) can send it back and let the model correct itself.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::ReadFile {
                path,
                start_line,
                end_line,
            } => {
                require_text("path", path)?;
                if *start_line == Some(0) || *end_line == Some(0) {
                    return Err("line numbers start at 1, not 0".into());
                }
                // `if let` with two patterns at once: both must be `Some`.
                if let (Some(start), Some(end)) = (start_line, end_line)
                    && start > end
                {
                    return Err(format!(
                        "start_line {start} is after end_line {end}; \
                         did you mean start_line {end}, end_line {start}?"
                    ));
                }
                Ok(())
            }
            Self::Search { pattern, path } => {
                require_text("pattern", pattern)?;
                // `Option::map_or`: no path is fine; a given path must not be blank.
                path.as_deref()
                    .map_or(Ok(()), |path| require_text("path", path))
            }
            Self::ListDir { path, depth } => {
                require_text("path", path)?;
                // The schema says 1 to 3, but Milestone 2 showed Ollama ignores
                // schema limits, so check again here.
                match depth {
                    Some(0) => Err("depth starts at 1 (the folder's own entries)".into()),
                    Some(depth) if *depth > MAX_LIST_DEPTH => Err(format!(
                        "depth {depth} is too deep; use at most {MAX_LIST_DEPTH}, \
                         or list a subfolder"
                    )),
                    _ => Ok(()),
                }
            }
            Self::Edit {
                path,
                search,
                replace,
            } => {
                require_text("path", path)?;
                // Empty means "create a new file". Anything else must be real text:
                // only spaces would match almost anywhere.
                if !search.is_empty() {
                    require_text("search", search)?;
                    if search == replace {
                        return Err(
                            "search and replace are the same, so nothing would change".into()
                        );
                    }
                }
                Ok(())
            }
            Self::RunCommand { command } => require_text("command", command),
            Self::Web(WebCall::WebSearch { query }) => require_text("query", query),
            Self::Web(WebCall::WebRead { url, .. }) => require_text("url", url),
            Self::Plugin(PluginCall::AddPlugin {
                name,
                description,
                instructions,
            }) => {
                require_text("name", name)?;
                require_text("description", description)?;
                require_text("instructions", instructions)
            }
            // What the part needs besides, the plugin's store says.
            Self::Plugin(
                PluginCall::ReadPlugin { plugin, .. } | PluginCall::ChangePlugin { plugin, .. },
            ) => require_text("plugin", plugin),
            Self::Memory(MemoryCall::Remember { fact }) => require_text("fact", fact),
            Self::Documents(DocumentsCall::SearchDocuments { query }) => {
                require_text("query", query)
            }
            Self::Documents(DocumentsCall::ReadDocument { file, .. }) => require_text("file", file),
            Self::Reminders(RemindersCall::AddReminder { text, .. }) => require_text("text", text),
            // The list says what's in it.
            Self::Reminders(_) => Ok(()),
            // What else a card needs, the decks say.
            Self::Flashcards(FlashcardsCall::AddFlashcards {
                deck,
                cards,
                already,
            }) => {
                require_text("deck", deck)?;
                if cards.is_empty() && already.is_empty() {
                    return Err("cards must not be empty".into());
                }
                Ok(())
            }
            // Its server knows what it needs, and says so.
            Self::Extra(_) => Ok(()),
            Self::Delegate(DelegateCall::Delegate { task, .. }) => require_text("task", task),
        }
    }
}

/// Reads an optional text field, treating `""` (or only spaces) as not given.
///
/// Only for optional fields where empty can't mean anything else. Required
/// fields keep `""`, so `check()` can tell the model what's missing; and in
/// `edit`, an empty `search` or `replace` means something real.
// The signature is the one serde expects for `deserialize_with`:
// - `D: Deserializer<'de>` is "wherever the data comes from" (a JSON string,
//   a `serde_json::Value`, ...); we never need to know which.
// - `'de` is how long that input lives; serde needs the name, we just pass it on.
fn empty_as_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Let serde do the normal reading (string, null or missing), then adjust.
    let value = Option::<String>::deserialize(deserializer)?;
    // `Option::filter` keeps `Some(text)` only if the test passes, else `None`.
    Ok(value.filter(|text| !text.trim().is_empty()))
}

/// Errors if `value` is empty or only spaces.
fn require_text(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{field} must not be empty"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_uses_the_tool_tag() {
        let call = ToolCall::ReadFile {
            path: "src/main.rs".into(),
            start_line: Some(1),
            end_line: None,
        };
        let value = serde_json::to_value(&call).unwrap();
        assert_eq!(
            value,
            json!({"tool": "read_file", "path": "src/main.rs", "start_line": 1})
        );
        assert_eq!(serde_json::from_value::<ToolCall>(value).unwrap(), call);
    }

    #[test]
    fn null_and_missing_optional_fields_both_mean_none() {
        let missing: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x"})).unwrap();
        let null: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": null}))
                .unwrap();
        assert_eq!(missing, null);
    }

    #[test]
    fn an_empty_optional_path_means_not_given() {
        for path in ["", "  "] {
            let call: ToolCall =
                serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": path}))
                    .unwrap();
            let expected = ToolCall::Search {
                pattern: "x".into(),
                path: None,
            };
            assert_eq!(call, expected, "path {path:?}");
            assert_eq!(call.check(), Ok(()));
        }

        // A real path is kept as it is.
        let given: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": "src"}))
                .unwrap();
        assert!(matches!(given, ToolCall::Search { path: Some(p), .. } if p == "src"));

        // A required field keeps "", so check() can tell the model it's missing.
        let required: ToolCall =
            serde_json::from_value(json!({"tool": "list_dir", "path": ""})).unwrap();
        assert!(required.check().is_err());
    }

    #[test]
    fn tools_from_outside_look_like_the_others_but_are_not_offered() {
        let search = ToolCall::Web(WebCall::WebSearch {
            query: "egui".into(),
        });
        let value = serde_json::to_value(&search).unwrap();
        assert_eq!(value, json!({"tool": "web_search", "query": "egui"}));
        // This type alone never reads one: web search may be off.
        assert!(serde_json::from_value::<ToolCall>(value).is_err());

        let extra = ToolCall::Extra(ExtraCall {
            name: "time__now".into(),
            plugin: "time".into(),
            title: "Now".into(),
            arguments: json!({"city": "Delft", "tool": "x"})
                .as_object()
                .unwrap()
                .clone(),
            key: "x".into(),
        });
        assert_eq!(extra.name(), "time__now");
        assert_eq!(
            serde_json::to_value(&extra).unwrap(),
            json!({"tool": "time__now", "city": "Delft", "tool_": "x"})
        );
    }

    #[test]
    fn unknown_fields_and_tools_are_rejected() {
        // (This used `depth` until list_dir got a real `depth` field.)
        let extra = json!({"tool": "list_dir", "path": ".", "recursive": true});
        assert!(serde_json::from_value::<ToolCall>(extra).is_err());
        let unknown = json!({"tool": "delete_everything", "path": "."});
        assert!(serde_json::from_value::<ToolCall>(unknown).is_err());
    }

    #[test]
    fn check_catches_what_the_schema_cannot() {
        let backwards = ToolCall::ReadFile {
            path: "a.rs".into(),
            start_line: Some(90),
            end_line: Some(70),
        };
        let error = backwards.check().unwrap_err();
        assert!(error.contains("start_line 70, end_line 90"), "{error}");

        let blank = ToolCall::RunCommand {
            command: "  ".into(),
        };
        assert!(blank.check().is_err());

        let no_change = ToolCall::Edit {
            path: "a.rs".into(),
            search: "x".into(),
            replace: "x".into(),
        };
        assert!(no_change.check().is_err());

        let fine = ToolCall::Search {
            pattern: "parse_config".into(),
            path: None,
        };
        assert_eq!(fine.check(), Ok(()));
    }

    #[test]
    fn list_depth_is_one_to_three() {
        let list = |depth| ToolCall::ListDir {
            path: "src".into(),
            depth,
        };
        assert_eq!(list(None).check(), Ok(()));
        assert_eq!(list(Some(3)).check(), Ok(()));
        assert!(list(Some(0)).check().is_err());
        let error = list(Some(9)).check().unwrap_err();
        assert!(error.contains("at most 3"), "{error}");

        // The limit is in the schema too, for servers that obey it.
        let schema = serde_json::to_value(schemars::schema_for!(ToolCall)).unwrap();
        let depth = &schema["oneOf"][2]["properties"]["depth"];
        assert_eq!(
            (&depth["minimum"], &depth["maximum"]),
            (&json!(1), &json!(3))
        );
    }

    #[test]
    fn an_empty_search_creates_a_file_but_blank_search_is_wrong() {
        let create = |search: &str| ToolCall::Edit {
            path: "src/new.rs".into(),
            search: search.into(),
            replace: "fn new() {}\n".into(),
        };
        assert_eq!(create("").check(), Ok(()));
        // Only spaces would match almost anywhere.
        assert!(create("   \n").check().is_err());
    }

    #[test]
    fn the_schema_has_one_shape_per_tool_with_descriptions() {
        let schema = serde_json::to_value(schemars::schema_for!(ToolCall)).unwrap();
        let variants = schema["oneOf"].as_array().unwrap();
        assert_eq!(variants.len(), 5);
        // The doc comment became the description the model will read.
        assert_eq!(
            variants[0]["description"],
            "Show the contents of a file, or only some of its lines."
        );
        assert_eq!(variants[0]["properties"]["tool"]["const"], "read_file");
        assert_eq!(variants[0]["additionalProperties"], false);
    }
}
