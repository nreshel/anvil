//! The tools of one run that aren't always there: web search, adding a plugin,
//! and what the plugins' tool servers offer.
//!
//! At the start of a run, [`Extras::open`] starts the servers you allowed and
//! asks for their tools. [`Extras::fit`] keeps as many as the budget has room
//! for. From then on the model's next action may be one of them:
//! [`Extras::form`] is the action's schema with theirs added, and
//! [`Extras::run`] carries one out. [`Extras::close`] ends the servers, or
//! keeps them for the next run ([`RunningServers`]).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anvil_cards::Decks;
use anvil_context::TokenCounts;
use anvil_docs::Library;
use anvil_llm::structured::schema_of;
use anvil_llm::{Backend, CancellationToken, Form, StructuredError};
use anvil_mcp::{Connection, Limits, McpError, Server, Web};
use anvil_reminders::Reminders;
use anvil_tools::{
    DelegateCall, DocumentsCall, ExtraCall, FlashcardsCall, MemoryCall, PluginCall, RemindersCall,
    ToolCall, ToolError, ToolOutput, Toolbox, WebCall,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use crate::action::Action;
use crate::documents;
use crate::event::{AgentEvent, ServerNews};
use crate::flashcards;
use crate::helpers::{self, Helper};
use crate::memory::Memory;
use crate::plugins::{self, Change, Plugin, PluginError, Store};
use crate::project::Project;
use crate::reminders;
use crate::running::RunningServers;
use crate::{Events, prompt};

/// The longest name a tool may have: what the APIs for tool calls allow.
const NAME: usize = 64;
/// How long a server kept from an earlier run gets to say it's still there.
const STILL_THERE: Duration = Duration::from_secs(10);

/// A server of this run, and what it takes to keep it for the next.
struct Started {
    server: Server,
    plugin: String,
    connection: Connection,
    /// You want it kept running for the next message.
    keep: bool,
}

/// A tool the model can call in this run.
struct Offered {
    /// "github__create_issue"
    name: String,
    /// Which of the servers, and what it calls the tool itself.
    server: usize,
    own: String,
    plugin: String,
    title: String,
    /// One entry for the action's schema.
    schema: Value,
    /// It has an argument called "tool", which is where our calls keep the
    /// tool's name. The model knows that argument as "tool_".
    renamed: bool,
    key: String,
}

/// How far this run is with a plugin.
#[derive(Default)]
struct Making {
    /// The plugins it added.
    made: Vec<String>,
    /// It added or changed something.
    done: bool,
    /// The plugins it has seen the texts of, or wrote.
    seen: Vec<String>,
    /// A change it was shown the text for first: it may send it again as is.
    held: Option<ToolCall>,
    /// The parts you said no to: "the command /quiz".
    declined: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Extras {
    web: Option<Web>,
    /// Where a new plugin goes, if the task is about plugins.
    store: Option<Store>,
    /// What the user asked for then, to tell what's still missing.
    asked: String,
    /// A `Mutex`: the agent is shared (`&self`) while it works.
    making: Mutex<Making>,
    /// It is, but this run may not change anything.
    look_only: bool,
    /// What the assistant knows about you, which it may add to.
    memory: Option<Memory>,
    /// Your flashcards, if the message or a skill is about them.
    flashcards: Option<flashcards::Offer>,
    /// It added some.
    cards_added: AtomicBool,
    /// Anvil keeps flashcards here, whether this run may add any or not.
    keeps_flashcards: bool,
    /// The message is about them, but this run may not change anything.
    cards_look_only: bool,
    /// Your documents, which it may search and read.
    documents: Option<Library>,
    /// It has, in this run: from then on you're asked before it searches the
    /// web, since a search can carry what it read.
    read_documents: AtomicBool,
    /// Your reminders and tasks, which it may read and change.
    reminders: Option<Reminders>,
    /// What the user said, which has the time for one if the model forgot it.
    message: String,
    /// The model may hand a job to a helper: these are your own agents
    /// (there's always a general one). None: it may not.
    helpers: Option<Vec<Helper>>,
    servers: Vec<Started>,
    offered: Vec<Offered>,
    /// Where the servers go when the run ends. None: they're closed.
    kept: Option<RunningServers>,
    /// The folder they work in.
    folder: PathBuf,
}

/// Whether the user asks for a plugin to be made: their message is about
/// making something (or again), and it or the chat so far is about plugins.
/// Talk about a plugin that's there already isn't: offered the tool then, a
/// small model took the plugin for something to make or run. Or they ask for a
/// change in one, and say so: `names` are the ones there are. Or they only say
/// "keep going" where the chat is making one.
pub(crate) fn wants_a_plugin(asked: &str, conversation: &str, names: &[String]) -> bool {
    asks_for_a_plugin(asked, conversation, names)
        || goes_ahead(asked) && making_one(conversation, names)
}

/// Whether a message needs the tools for plugins, so words alone won't do:
/// Auto needn't ask the model. In words, a small one writes the plugin out as
/// a file that nothing can install.
pub fn is_about_making_a_plugin(asked: &str, conversation: &str, store: &Store) -> bool {
    wants_a_plugin(asked, conversation, &store.names())
}

/// "OK", "Keep going", "Yes, do that": a yes to what the chat was doing, with
/// nothing new in it.
pub(crate) fn goes_ahead(asked: &str) -> bool {
    const MOST_WORDS: usize = 8;
    const YES: &[&str] = &[
        "ok",
        "okay",
        "yes",
        "yep",
        "yeah",
        "sure",
        "great",
        "perfect",
        "good",
        "continue",
        "proceed",
        "next",
        "approved",
        "go on",
        "go ahead",
        "go for it",
        "keep going",
        "carry on",
        "do it",
        "do that",
        "looks good",
        "sounds good",
        "please continue",
        "please do",
    ];
    let words = words_of(asked);
    words.len() <= MOST_WORDS && YES.iter().any(|yes| words.starts_with(&words_of(yes)))
}

/// The words of a text, in small letters.
pub(crate) fn words_of(text: &str) -> Vec<String> {
    (text.to_lowercase().split(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// The user's messages in the chat so far, and what came after the last one.
pub(crate) fn said(conversation: &str) -> (Vec<String>, String) {
    let mut asked: Vec<String> = Vec::new();
    let mut answer = String::new();
    let mut theirs = false;
    for line in conversation.lines() {
        if let Some(text) = line.strip_prefix("User: ") {
            theirs = true;
            answer.clear();
            asked.push(text.to_string());
        } else if let Some(text) = line.strip_prefix("Assistant: ") {
            theirs = false;
            answer.push_str(text);
        } else if ["Tool: ", "Run: ", "Note: "]
            .iter()
            .any(|own| line.starts_with(own))
        {
            // Anvil's own news.
        } else if theirs {
            if let Some(last) = asked.last_mut() {
                last.push('\n');
                last.push_str(line);
            }
        } else {
            answer.push('\n');
            answer.push_str(line);
        }
    }
    (asked, answer)
}

/// Whether the chat so far is making a plugin: the user asked for one, and the
/// last answer is about it, or never came (it was stopped). Not once it has
/// moved on, to practising with the plugin for example.
pub(crate) fn making_one(conversation: &str, names: &[String]) -> bool {
    let (asked, answer) = said(conversation);
    let answer = answer.to_lowercase();
    let on_it = answer.trim().is_empty()
        || ABOUT.iter().any(|word| answer.contains(word))
        || names.iter().any(|name| answer.contains(name.as_str()));
    on_it
        && asked
            .iter()
            .any(|asked| asks_for_a_plugin(asked, "", names))
}

/// What the user wants of the plugin. "Try again" and "Keep going" don't say:
/// then it's what they asked for before, too.
fn whole_request(asked: &str, conversation: &str, names: &[String]) -> String {
    if asks_for_a_plugin(asked, "", names) {
        return asked.to_string();
    }
    let (before, _) = said(conversation);
    let before = before
        .iter()
        .rfind(|asked| asks_for_a_plugin(asked, "", names));
    match before {
        Some(before) => format!("{before}\n{asked}"),
        None => asked.to_string(),
    }
}

const ABOUT: &[&str] = &["plugin", "plug-in", "skill", "bundle"];

/// The text says "plugin", or another word for one.
pub(crate) fn about_plugins(text: &str) -> bool {
    let text = text.to_lowercase();
    ABOUT.iter().any(|word| text.contains(word))
}

fn asks_for_a_plugin(asked: &str, conversation: &str, names: &[String]) -> bool {
    let has = |text: &str, words: &[&str]| {
        let text = text.to_lowercase();
        words.iter().any(|word| text.contains(word))
    };
    const MAKE: &[&str] = &[
        "add",
        "design",
        "set up",
        "turn it into",
        "turn this into",
        "make",
        "create",
        "build",
        "write",
        "install",
        "want",
        "would like",
        "need a",
        "again",
        "retry",
    ];
    // Not "make": that's enough with the chat about plugins, and these aren't.
    const CHANGE: &[&str] = &[
        "change", "edit", "update", "improve", "rewrite", "shorten", "extend", "rename", "fix",
    ];
    // "spanish-tutor", or "spanish tutor". One plain word, like "time", comes
    // up in other tasks too.
    let named = names.iter().filter(|name| name.contains('-')).any(|name| {
        let asked = asked.to_lowercase();
        asked.contains(name.as_str()) || asked.contains(&name.replace('-', " "))
    });
    let about = named || has(asked, ABOUT);
    has(asked, CHANGE) && about || has(asked, MAKE) && (about || has(conversation, ABOUT))
}

impl Extras {
    /// Starts the plugins' servers, all at once, and takes their tools. One
    /// that's waiting in `kept` from an earlier run is taken back instead.
    ///
    /// `read_only`: only the ones that say they change nothing.
    pub(crate) async fn open(
        web: Option<Web>,
        project: &Project,
        toolbox: &Toolbox,
        read_only: bool,
        kept: Option<&RunningServers>,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Self {
        let send = |event| {
            let _ = events.send(event);
        };
        let folder = toolbox.project().to_path_buf();
        let (allowed, problems) = project.servers(&folder, events, cancel).await;
        for problem in problems {
            send(AgentEvent::Problem(problem));
        }
        let limits = Limits {
            start: Duration::from_secs(90),
            call: toolbox.settings().command_timeout,
            result: toolbox.settings().command_max_output_bytes,
        };
        // A `JoinSet`: tasks that run side by side, each handed back when it's
        // done. Dropping the set (you pressed stop) stops them all.
        let mut starting = JoinSet::new();
        for (index, (plugin, server, connection)) in allowed.into_iter().enumerate() {
            let (name, off, keep) = (server.spec.name, server.off, server.keep);
            let waiting = kept.and_then(|kept| kept.take(&connection, &folder));
            if waiting.is_none() {
                send(AgentEvent::Server(ServerNews::Starting {
                    server: name.clone(),
                }));
            }
            let (folder, cancel, events) = (folder.clone(), cancel.clone(), events.clone());
            starting.spawn(async move {
                let opened = match reopen(waiting, &name, &events).await {
                    Some(server) => Ok(server),
                    None => Server::connect(&connection, &folder, limits, &cancel).await,
                };
                (index, plugin, name, off, keep, connection, opened)
            });
        }
        let mut opened = Vec::new();
        while let Some(done) = starting.join_next().await {
            let Ok((index, plugin, server, off, keep, connection, result)) = done else {
                continue;
            };
            match result {
                Ok(running) => {
                    send(AgentEvent::Server(ServerNews::Ready {
                        server: server.clone(),
                        tools: running.tools().iter().map(|t| t.title.clone()).collect(),
                    }));
                    let started = Started {
                        server: running,
                        plugin,
                        connection,
                        keep,
                    };
                    opened.push((index, server, off, started));
                }
                Err(McpError::Cancelled) => {}
                Err(error) => send(AgentEvent::Server(ServerNews::Failed {
                    server,
                    why: error.to_string(),
                })),
            }
        }
        // In the plugins' order again, whichever was ready first: the prompt
        // should start the same each time, so the server can reuse it.
        opened.sort_by_key(|(index, ..)| *index);
        let mut extras = Self {
            web,
            kept: kept.cloned(),
            folder,
            ..Self::default()
        };
        for (_, server, off, started) in opened {
            extras.add(&server, started, &off, read_only);
        }
        extras
    }

    /// Lets the model add plugins, or flashcards to `decks`: whichever the
    /// message is about. `in_a_skill`: a skill that's on uses flashcards.
    pub(crate) fn offer(
        &mut self,
        store: Option<Store>,
        decks: Option<Decks>,
        (asked, conversation): (&str, &str),
        in_a_skill: bool,
        read_only: bool,
    ) {
        let names = store.as_ref().map(Store::names).unwrap_or_default();
        let (plugin, cards) = flashcards::which(asked, conversation, &names, decks.as_ref());
        let plugin = plugin && store.is_some();
        self.keeps_flashcards = decks.is_some();
        if plugin {
            self.offer_plugins(store, (asked, conversation), read_only);
        }
        if read_only {
            self.cards_look_only = cards;
        } else if let Some(decks) = decks
            && (cards || in_a_skill && !plugin)
        {
            self.flashcards = Some(flashcards::Offer::new(decks, cards));
        }
    }

    /// What the model hears about the flashcards before its answer: that it
    /// saved some, or that the user asked for some and it saved none.
    pub(crate) fn flashcards_so_far(&self) -> Option<&'static str> {
        let offer = self.flashcards.as_ref()?;
        if self.cards_added.load(Ordering::Relaxed) {
            return Some(prompt::FLASHCARDS_ADDED);
        }
        offer.asked.then_some(prompt::NO_FLASHCARD_ADDED)
    }

    /// The model may add flashcards in this run.
    pub(crate) fn adds_flashcards(&self) -> bool {
        self.flashcards.is_some()
    }

    /// Lets the model add a plugin to `store`, if one of `texts` is about
    /// plugins. Any other task does without: a tool is part of every request,
    /// and a small model uses what it's offered.
    fn offer_plugins(
        &mut self,
        store: Option<Store>,
        (asked, conversation): (&str, &str),
        read_only: bool,
    ) {
        let names = store.as_ref().map(Store::names).unwrap_or_default();
        if store.is_some() && wants_a_plugin(asked, conversation, &names) {
            self.look_only = read_only;
            self.asked = whole_request(asked, conversation, &names);
            self.store = store.filter(|_| !read_only);
        }
    }

    /// You said no to `call`: a part of a plugin isn't asked for again.
    pub(crate) fn declined(&self, call: &ToolCall) {
        if let ToolCall::Plugin(PluginCall::ChangePlugin { change, .. }) = call {
            let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
            making.declined.push(change.what.clone());
        }
    }

    /// The text `change` would replace, if the model hasn't seen it: written
    /// from memory, a "shorter" skill lost what nobody asked to drop. Only
    /// once: then it knows.
    fn unseen(&self, call: &ToolCall, change: &Change<'_>) -> Option<String> {
        let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        let plugin = change.plugin();
        if making.seen.iter().any(|seen| seen == plugin) {
            return None;
        }
        let now = self.store.as_ref()?.text_now(change)?;
        making.seen.push(plugin.to_string());
        making.held = Some(call.clone());
        Some(prompt::look_first(&now, &self.asked))
    }

    /// Whether `call` is the change that was held back for `unseen`.
    pub(crate) fn may_repeat(&self, call: &ToolCall) -> bool {
        let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        making.held.take().is_some_and(|held| held == *call)
    }

    /// The model could add or change a plugin, and didn't. A small one then
    /// tells you it did, so it's told before it answers.
    pub(crate) fn left_plugins_alone(&self) -> bool {
        let making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        self.store.is_some() && !making.done
    }

    /// What you asked for that `plugin` doesn't have, and didn't say no to.
    fn missing(&self, plugin: &Plugin) -> Vec<String> {
        let making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        let new = making.made.contains(&plugin.name);
        let mut missing = plugins::missing(&self.asked, plugin, new);
        missing.retain(|part| !making.declined.iter().any(|no| part.starts_with(no)));
        missing
    }

    /// The model may add and change plugins in this run.
    pub(crate) fn adds_plugins(&self) -> bool {
        self.store.is_some()
    }

    /// What goes right before a task about plugins or flashcards, at most
    /// `most` characters of it the user's own. Empty for any other.
    pub(crate) fn at_hand(&self, task: &str, most: usize) -> String {
        let mut text = self.plugin_at_hand(task, most);
        if self.adds_flashcards() {
            text.push_str(prompt::FLASHCARDS_AT_HAND);
        }
        text
    }

    fn plugin_at_hand(&self, task: &str, most: usize) -> String {
        if !self.adds_plugins() {
            return String::new();
        }
        // After "Keep going", what they want is far up in the chat.
        let before = self.asked.strip_suffix(task).unwrap_or_default().trim();
        let before: String = before.chars().take(most).collect();
        match before.is_empty() {
            true => prompt::PLUGIN_AT_HAND.to_string(),
            false => format!(
                "{}{}",
                prompt::asked_before(&before),
                prompt::PLUGIN_AT_HAND
            ),
        }
    }

    /// Why this plugin can't be added or changed, or this fact kept. You're only asked
    /// about what can be.
    pub(crate) fn wont_add(&self, call: &ToolCall) -> Option<ToolError> {
        // Known already, or not to be kept: you aren't asked.
        if let ToolCall::Memory(MemoryCall::Remember { fact }) = call {
            let memory = self.memory.as_ref()?;
            return memory.check(fact).err().map(ToolError::Rejected);
        }
        if let ToolCall::Flashcards(cards) = call {
            let why = match call.check() {
                Ok(()) => self.flashcards.as_ref()?.refuse(cards),
                Err(why) => Some(why),
            };
            return why.map(ToolError::Rejected);
        }
        let ToolCall::Plugin(plugin) = call else {
            return None;
        };
        let store = self.store.as_ref()?;
        let fits = call.check().and_then(|()| {
            let fits = match plugin {
                PluginCall::AddPlugin {
                    name,
                    description,
                    instructions,
                } => match store.can_add(name, description, instructions) {
                    Err(PluginError::Taken(name)) => {
                        let missing = self.missing(&store.read(&name));
                        return Err(prompt::plugin_there(&name, &missing));
                    }
                    fits => fits,
                },
                PluginCall::ReadPlugin { .. } => Ok(()),
                PluginCall::ChangePlugin { .. } => {
                    let Some(change) = Change::of(call) else {
                        return Ok(());
                    };
                    let plan = store.plan(&change);
                    if plan.is_ok()
                        && let Some(look) = self.unseen(call, &change)
                    {
                        return Err(look);
                    }
                    plan.map(drop)
                }
            };
            fits.map_err(|error| error.to_string())
        });
        fits.err().map(ToolError::Rejected)
    }

    /// Offers the tools of a server that's running, but not the ones in
    /// `off`: you switched those off.
    fn add(&mut self, server: &str, started: Started, off: &BTreeSet<String>, read_only: bool) {
        let plugin = started.plugin.as_str();
        for tool in started.server.tools() {
            if (read_only && !tool.read_only) || off.contains(&tool.name) {
                continue;
            }
            let short = named(&format!("{server}__{}", tool.name));
            let taken = |name: &str| self.offered.iter().any(|offered| offered.name == name);
            // Two plugins with a server of the same name.
            let name = if taken(&short) {
                named(&format!("{plugin}_{server}__{}", tool.name))
            } else {
                short
            };
            if taken(&name) {
                continue;
            }
            let (schema, renamed) = entry(&name, &tool.description, &tool.schema);
            let mut hash = Sha256::new();
            hash.update(tool.told.as_bytes());
            let print: String = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            self.offered.push(Offered {
                server: self.servers.len(),
                own: tool.name.clone(),
                plugin: plugin.to_string(),
                title: tool.title.clone(),
                schema,
                renamed,
                key: format!("{plugin}/{server}/{} {print}", tool.name),
                name,
            });
        }
        self.servers.push(started);
    }

    /// Leaves out tools until the rest takes at most `room` tokens of the
    /// prompt. Returns what they take, and the names of the ones left out.
    pub(crate) async fn fit<B: Backend>(
        &mut self,
        task: &str,
        room: usize,
        counts: &mut TokenCounts,
        backend: &B,
    ) -> (usize, Vec<String>) {
        let mut used = 0;
        for schema in self.own_schemas() {
            used += counts.count(backend, &schema.to_string()).await;
        }
        let mut sizes = Vec::new();
        for offered in &self.offered {
            sizes.push(counts.count(backend, &offered.schema.to_string()).await);
        }
        if used + sizes.iter().sum::<usize>() <= room {
            return (used + sizes.iter().sum::<usize>(), Vec::new());
        }
        // Not all of them fit: first the ones the task has words of, then a
        // few of every server rather than all of one.
        let mut turns = vec![0; self.servers.len()];
        let mut order: Vec<_> = self
            .offered
            .iter()
            .enumerate()
            .map(|(index, offered)| {
                turns[offered.server] += 1;
                let words = common(task, &format!("{} {}", offered.name, offered.title));
                (std::cmp::Reverse(words), turns[offered.server], index)
            })
            .collect();
        order.sort();
        let mut kept = BTreeSet::new();
        for (.., index) in order {
            if used + sizes[index] <= room {
                used += sizes[index];
                kept.insert(index);
            }
        }
        let mut left_out = Vec::new();
        let mut index = 0;
        self.offered.retain(|offered| {
            let keep = kept.contains(&index);
            if !keep {
                left_out.push(offered.name.clone());
            }
            index += 1;
            keep
        });
        (used, left_out)
    }

    /// What the system prompt says about them; empty if there are none.
    pub(crate) fn guidance(&self) -> String {
        let mut text = String::new();
        if self.web.is_some() {
            text.push_str(&prompt::web(&prompt::today()));
        }
        if let Some(store) = &self.store {
            text.push_str(&prompt::plugins(&store.overview(), &plugins::servers()));
        } else if self.look_only {
            text.push_str(prompt::NO_PLUGIN);
        }
        text.push_str(&self.flashcards_guidance());
        if !self.offered.is_empty() {
            let names: Vec<_> = self.offered.iter().map(|o| o.name.as_str()).collect();
            text.push_str(&prompt::extra_tools(&names));
        }
        if let Some(helpers) = &self.helpers {
            text.push_str(&helpers::guidance(helpers));
        }
        text
    }

    fn flashcards_guidance(&self) -> String {
        if let Some(offer) = &self.flashcards {
            offer.guidance()
        } else if self.cards_look_only {
            prompt::NO_FLASHCARDS.into()
        } else if self.store.is_some() && self.keeps_flashcards {
            // A tutor's skill can count on them.
            prompt::FLASHCARDS_IN_A_PLUGIN.into()
        } else {
            String::new()
        }
    }

    /// Lets the model hand a job to a helper (`delegate`): a general one, or
    /// one of `helpers`.
    pub(crate) fn offer_helpers(&mut self, helpers: Vec<Helper>) {
        self.helpers = Some(helpers);
    }

    /// Your agent called `name`.
    pub(crate) fn helper(&self, name: &str) -> Option<&Helper> {
        self.helpers
            .iter()
            .flatten()
            .find(|helper| helper.name == name)
    }

    /// Lets the assistant read and add to what it knows about you.
    pub(crate) fn offer_memory(&mut self, memory: Option<Memory>) {
        self.memory = memory;
    }

    /// Lets the assistant search and read your documents.
    pub(crate) fn offer_documents(&mut self, documents: Option<Library>) {
        self.documents = documents.filter(|library| !library.folders().is_empty());
    }

    /// Lets the assistant read and change your reminders.
    pub(crate) fn offer_reminders(&mut self, reminders: Option<Reminders>, message: &str) {
        self.reminders = reminders;
        self.message = message.to_string();
    }

    /// What's on your list that `message` may be about: see `reminders::about`.
    pub(crate) fn reminders_about(&self, message: &str) -> Option<String> {
        reminders::about(self.reminders.as_ref()?, message)
    }

    /// Carries out a message that plainly asks for a reminder.
    pub(crate) fn set_reminder(&self) -> Option<(ToolCall, ToolOutput)> {
        let reminders = self.reminders.as_ref()?;
        let call = reminders::plainly_asked(&self.message)?;
        // What goes wrong is the model's to sort out.
        let output = reminders::run(reminders, &call, &self.message).ok()?;
        Some((ToolCall::Reminders(call), output))
    }

    /// The message asks for a reminder, and `used` has none.
    pub(crate) fn left_reminders_alone(&self, used: &[ToolCall]) -> bool {
        let change = |call: &ToolCall| {
            matches!(
                call,
                ToolCall::Reminders(
                    RemindersCall::AddReminder { .. } | RemindersCall::ChangeReminder { .. }
                )
            )
        };
        self.reminders.is_some() && reminders::wanted(&self.message) && !used.iter().any(change)
    }

    /// What your documents say about `message`: see `documents::suggest`.
    pub(crate) async fn suggest(
        &self,
        message: &str,
        cancel: &CancellationToken,
    ) -> Option<(ToolCall, ToolOutput)> {
        let library = self.documents.clone()?;
        let (call, output) = documents::suggest(library, message, cancel).await?;
        self.read_documents.store(true, Ordering::Relaxed);
        Some((ToolCall::Documents(call), output))
    }

    /// The model has read some of your documents in this run.
    pub(crate) fn has_read_documents(&self) -> bool {
        self.read_documents.load(Ordering::Relaxed)
    }

    /// What the assistant knows about you, for its system prompt. Empty
    /// without memory.
    pub(crate) fn about_you(&self) -> String {
        let Some(memory) = &self.memory else {
            return String::new();
        };
        prompt::about_you(&memory.for_model())
    }

    /// What the assistant's system prompt says about them; empty if there
    /// are none.
    pub(crate) fn assistant_guidance(&self) -> String {
        let mut text = String::new();
        if self.memory.is_some() {
            text.push_str(prompt::REMEMBER);
        }
        if let Some(library) = &self.documents {
            text.push_str(&documents::guidance(library));
        }
        if self.reminders.is_some() {
            text.push_str(reminders::GUIDANCE);
        }
        if self.web.is_some() {
            text.push_str(prompt::ASSISTANT_WEB);
        }
        if let Some(store) = &self.store {
            text.push_str(&prompt::plugins(&store.overview(), &plugins::servers()));
        }
        text.push_str(&self.flashcards_guidance());
        if !self.offered.is_empty() {
            let names: Vec<_> = self.offered.iter().map(|o| o.name.as_str()).collect();
            text.push_str(&prompt::assistant_tools(&names));
        }
        text
    }

    /// For the assistant: one of these tools, or None to answer now. None
    /// at all when there are no tools to choose from.
    pub(crate) fn choice_form(
        &self,
    ) -> Result<Option<Form<'_, Option<ToolCall>>>, StructuredError> {
        let extra = self.offered.iter().map(|offered| offered.schema.clone());
        let mut list: Vec<Value> = self.own_schemas().into_iter().chain(extra).collect();
        if list.is_empty() {
            return Ok(None);
        }
        list.push(json!({
            "description": "Answer now: no tool is needed, or you have what you need.",
            "type": "object",
            "properties": {"tool": {"type": "string", "const": "answer"}},
            "additionalProperties": false,
            "required": ["tool"],
        }));
        let schema = json!({
            "description": "A tool to use before you answer, or answer.",
            "oneOf": list,
        });
        Ok(Some(Form::new("next", schema, |json| {
            let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
            if value["tool"] == "answer" {
                return Ok(None);
            }
            // Only these: the project's own tools aren't the assistant's.
            match self.read(json)? {
                Action::Tool(
                    call @ (ToolCall::Web(_)
                    | ToolCall::Plugin(_)
                    | ToolCall::Memory(_)
                    | ToolCall::Documents(_)
                    | ToolCall::Reminders(_)
                    | ToolCall::Flashcards(_)
                    | ToolCall::Extra(_)),
                ) => Ok(Some(call)),
                _ => Err("Use one of the tools listed, or answer.".into()),
            }
        })))
    }

    /// The schemas of the ones Anvil brings itself.
    fn own_schemas(&self) -> Vec<Value> {
        let web = self.web.as_ref().and_then(|_| schema_of::<WebCall>().ok());
        let plugin = self.store.as_ref();
        let plugin = plugin.and_then(|_| schema_of::<PluginCall>().ok());
        let memory = self.memory.as_ref();
        let memory = memory.and_then(|_| schema_of::<MemoryCall>().ok());
        let documents = self.documents.as_ref();
        let documents = documents.and_then(|_| schema_of::<DocumentsCall>().ok());
        let reminders = self.reminders.as_ref();
        let reminders = reminders.and_then(|_| schema_of::<RemindersCall>().ok());
        let delegate = self.helpers.as_ref();
        let delegate = delegate.and_then(|_| schema_of::<DelegateCall>().ok());
        let flashcards = self.flashcards.as_ref();
        let flashcards = flashcards.and_then(|_| schema_of::<FlashcardsCall>().ok());
        let schemas = memory
            .into_iter()
            .chain(documents)
            .chain(reminders)
            .chain(web);
        let schemas = schemas.chain(plugin).chain(flashcards).chain(delegate);
        schemas
            .flat_map(|schema| schema["oneOf"].as_array().cloned().unwrap_or_default())
            .collect()
    }

    /// The action's form, with these tools in it.
    pub(crate) fn form(&self) -> Result<Form<'_, Action>, StructuredError> {
        let mut schema = schema_of::<Action>()?;
        if let Some(list) = schema["oneOf"].as_array_mut() {
            // Before the two ways to finish, which stay last.
            let end = list.len().saturating_sub(2);
            let extra = self.offered.iter().map(|offered| offered.schema.clone());
            let new: Vec<Value> = self.own_schemas().into_iter().chain(extra).collect();
            list.splice(end..end, new);
        }
        Ok(Form::new("action", schema, |json| self.read(json)))
    }

    /// Reads an action: one of ours, or a call to one of these tools.
    fn read(&self, json: &str) -> Result<Action, String> {
        let words = |error: serde_json::Error| error.to_string();
        let value: Value = serde_json::from_str(json).map_err(words)?;
        let name = value["tool"].as_str().unwrap_or_default();
        if self.web.is_some() && ["web_search", "web_read"].contains(&name) {
            let call = WebCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Web(call)));
        }
        if self.memory.is_some() && name == "remember" {
            let call = MemoryCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Memory(call)));
        }
        if self.documents.is_some() && ["search_documents", "read_document"].contains(&name) {
            let call = DocumentsCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Documents(call)));
        }
        if self.reminders.is_some()
            && ["add_reminder", "list_reminders", "change_reminder"].contains(&name)
        {
            let call = RemindersCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Reminders(call)));
        }
        if let Some(offer) = &self.flashcards
            && name == "add_flashcards"
        {
            let mut call = FlashcardsCall::deserialize(&value).map_err(words)?;
            offer.settle(&mut call);
            return Ok(Action::Tool(ToolCall::Flashcards(call)));
        }
        if let Some(helpers) = &self.helpers
            && name == "delegate"
        {
            let DelegateCall::Delegate { task, agent } =
                DelegateCall::deserialize(&value).map_err(words)?;
            // "" or "general" are how models write "not given".
            let agent = agent.filter(|agent| !matches!(agent.trim(), "" | "general" | "helper"));
            if let Some(agent) = &agent
                && !helpers.iter().any(|helper| &helper.name == agent)
            {
                let names: Vec<_> = helpers.iter().map(|helper| helper.name.as_str()).collect();
                return Err(match names.is_empty() {
                    true => format!("there's no agent called {agent}; leave agent out"),
                    false => format!(
                        "there's no agent called {agent}; name one of {} or leave agent out",
                        names.join(", ")
                    ),
                });
            }
            return Ok(Action::Tool(ToolCall::Delegate(DelegateCall::Delegate {
                task,
                agent,
            })));
        }
        if let Some(store) = &self.store
            && ["add_plugin", "read_plugin", "change_plugin"].contains(&name)
        {
            let slug =
                |name: &str| plugins::slug(name).ok_or_else(|| PluginError::Name.to_string());
            let mut call = PluginCall::deserialize(&value).map_err(words)?;
            // As it will be in the file: what you approve is what's added.
            match &mut call {
                PluginCall::AddPlugin {
                    name,
                    description,
                    instructions,
                } => {
                    *name = slug(name)?;
                    *description = plugins::one_line(description);
                    *instructions = plugins::body(instructions).to_string();
                }
                PluginCall::ReadPlugin { plugin, .. } | PluginCall::ChangePlugin { plugin, .. } => {
                    *plugin = slug(plugin)?;
                }
            }
            // What it comes to, for you. One that can't be done is told why
            // later: see `wont_add`.
            let mut call = ToolCall::Plugin(call);
            let plan = Change::of(&call).map(|change| store.plan(&change));
            if let ToolCall::Plugin(PluginCall::ChangePlugin { change, .. }) = &mut call
                && let Some(Ok(plan)) = plan
            {
                *change = plan.change;
            }
            return Ok(Action::Tool(call));
        }
        let Some(offered) = self.offered.iter().find(|offered| offered.name == name) else {
            return serde_json::from_str(json).map_err(words);
        };
        let mut arguments = value.as_object().cloned().unwrap_or_default();
        arguments.shift_remove("tool");
        if offered.renamed
            && let Some(own) = arguments.shift_remove("tool_")
        {
            arguments.insert("tool".into(), own);
        }
        // `null` is how some models write "not given".
        arguments.retain(|_, value| !value.is_null());
        Ok(Action::Tool(ToolCall::Extra(ExtraCall {
            name: name.to_string(),
            plugin: offered.plugin.clone(),
            title: offered.title.clone(),
            arguments,
            key: offered.key.clone(),
        })))
    }

    /// Remembers the addresses in your message: the model may open those.
    pub(crate) fn meet(&self, text: &str) {
        if let Some(web) = &self.web {
            web.meet(text);
        }
    }

    /// The model wants to open an address that came up nowhere. It may have
    /// put something from your project in it.
    pub(crate) fn unknown_address(&self, call: &WebCall) -> bool {
        match (call, &self.web) {
            (WebCall::WebRead { url, .. }, Some(web)) => !web.knows(url),
            _ => false,
        }
    }

    /// Carries out a call to one of these tools. None: it's one of ours.
    pub(crate) async fn run(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Option<Result<ToolOutput, ToolError>> {
        let result = match call {
            ToolCall::Web(call) => {
                let web = self.web.as_ref()?;
                let answer = match call {
                    WebCall::WebSearch { query } => web.search(query, cancel).await,
                    WebCall::WebRead { url, start } => {
                        web.read(url, start.unwrap_or(0) as usize, cancel).await
                    }
                };
                answer.map(|answer| ToolOutput {
                    summary: answer.summary,
                    text: answer.text,
                    exit_code: None,
                })
            }
            ToolCall::Plugin(PluginCall::AddPlugin {
                name,
                description,
                instructions,
            }) => {
                let added = self.store.as_ref()?.add(name, description, instructions);
                if let Ok(plugin) = &added {
                    let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
                    making.made.push(plugin.name.clone());
                    making.seen.push(plugin.name.clone());
                    making.done = true;
                }
                return Some(match added {
                    Ok(plugin) => Ok(ToolOutput {
                        summary: format!("Added plugin {}", plugin.name),
                        text: prompt::plugin_added(&plugin.name, &self.missing(&plugin)),
                        exit_code: None,
                    }),
                    Err(error) => Err(ToolError::Rejected(error.to_string())),
                });
            }
            ToolCall::Plugin(PluginCall::ReadPlugin { plugin, name }) => {
                let read = self.store.as_ref()?.describe(plugin, name.as_deref());
                if read.is_ok() {
                    let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
                    making.seen.push(plugin.clone());
                }
                return Some(match read {
                    Ok(text) => Ok(ToolOutput {
                        summary: format!("Read plugin {plugin}"),
                        text,
                        exit_code: None,
                    }),
                    Err(error) => Err(ToolError::Rejected(error.to_string())),
                });
            }
            ToolCall::Plugin(PluginCall::ChangePlugin { plugin, change, .. }) => {
                let done = self.store.as_ref()?.change(&Change::of(call)?, change);
                if done.is_ok() {
                    let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
                    making.done = true;
                }
                let did = if change.new { "Added" } else { "Changed" };
                let to = if change.new { "to" } else { "in" };
                return Some(match done {
                    Ok(now) => Ok(ToolOutput {
                        summary: format!("{did} {} {to} {plugin}", change.what),
                        text: prompt::plugin_changed(
                            plugin,
                            &change.what,
                            &plugins::parts(&now).join(", "),
                            &self.missing(&now),
                        ),
                        exit_code: None,
                    }),
                    Err(error) => Err(ToolError::Rejected(error.to_string())),
                });
            }
            ToolCall::Memory(MemoryCall::Remember { fact }) => {
                return Some(match self.memory.as_ref()?.add(fact) {
                    Ok(fact) => Ok(ToolOutput {
                        summary: format!("Remembered: {fact}"),
                        text: prompt::remembered(&fact),
                        exit_code: None,
                    }),
                    Err(why) => Err(ToolError::Rejected(why)),
                });
            }
            ToolCall::Documents(call) => {
                let library = self.documents.clone()?;
                self.read_documents.store(true, Ordering::Relaxed);
                return Some(documents::run(library, call.clone(), cancel).await);
            }
            ToolCall::Reminders(call) => {
                return Some(reminders::run(
                    self.reminders.as_ref()?,
                    call,
                    &self.message,
                ));
            }
            ToolCall::Flashcards(call) => {
                let added = self.flashcards.as_ref()?.run(call);
                (self.cards_added).fetch_or(added.is_ok(), Ordering::Relaxed);
                return Some(added);
            }
            ToolCall::Extra(call) => {
                let offered = self.offered.iter().find(|o| o.name == call.name)?;
                let server = &self.servers.get(offered.server)?.server;
                let answer = server.call(&offered.own, call.arguments.clone(), cancel);
                answer.await.map(|text| ToolOutput {
                    summary: first_line(&text),
                    text,
                    exit_code: None,
                })
            }
            _ => return None,
        };
        Some(result.map_err(|error| match error {
            McpError::Cancelled => ToolError::Cancelled,
            error => ToolError::Rejected(error.to_string()),
        }))
    }

    /// Ends every connection. The servers you want kept running wait for
    /// the next run, if there's somewhere to keep them; the others close.
    pub(crate) async fn close(self) {
        let Self {
            web,
            servers,
            kept,
            folder,
            ..
        } = self;
        let mut closing = JoinSet::new();
        for started in servers {
            match &kept {
                Some(kept) if started.keep => {
                    let (plugin, connection) = (&started.plugin, started.connection);
                    kept.keep(plugin, connection, folder.clone(), started.server);
                }
                _ => {
                    closing.spawn(started.server.close());
                }
            }
        }
        if let Some(web) = web {
            closing.spawn(web.close());
        }
        while closing.join_next().await.is_some() {}
    }
}

/// The server kept from an earlier run, if it still answers. One that
/// doesn't is closed, and a new one starts instead (None).
async fn reopen(waiting: Option<Server>, name: &str, events: &Events) -> Option<Server> {
    let mut server = waiting?;
    match server.refresh(STILL_THERE).await {
        Ok(()) => Some(server),
        Err(error) => {
            tracing::debug!(%error, server = name, "a kept tool server stopped answering");
            tokio::spawn(server.close());
            let _ = events.send(AgentEvent::Server(ServerNews::Starting {
                server: name.to_string(),
            }));
            None
        }
    }
}

/// A name every API takes: letters, digits, `_` and `-`, not too long.
pub(crate) fn named(name: &str) -> String {
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
            c
        } else {
            '_'
        }
    };
    name.chars().map(plain).take(NAME).collect()
}

/// A tool as one of the action's choices, in the same form as ours: its name
/// in "tool", then its arguments. And whether one of those was renamed.
pub(crate) fn entry(name: &str, description: &str, schema: &Value) -> (Value, bool) {
    let mut properties = Map::new();
    properties.insert("tool".into(), json!({"type": "string", "const": name}));
    let mut required = vec![json!("tool")];
    let mut renamed = false;
    for (own, value) in schema["properties"].as_object().into_iter().flatten() {
        let shown = if own == "tool" { "tool_" } else { own };
        renamed |= own == "tool";
        properties.insert(shown.into(), value.clone());
        let needed = schema["required"].as_array().into_iter().flatten();
        if needed.into_iter().any(|needed| needed == own) {
            required.push(json!(shown));
        }
    }
    let entry = json!({
        "description": description,
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
        "required": required,
    });
    (entry, renamed)
}

/// How many of the task's longer words are in `text`.
fn common(task: &str, text: &str) -> usize {
    let text = text.to_lowercase();
    let task = task.to_lowercase();
    let words: BTreeSet<&str> = task
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 3)
        .collect();
    // "issues" in the task, "create_issue" in the name.
    let stem = |word: &&&str| text.contains(word.trim_end_matches('s'));
    words.iter().filter(stem).count()
}

/// The start of a result, for the one line people see.
fn first_line(text: &str) -> String {
    const MAX: usize = 90;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or_default();
    match line.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_string(),
    }
}
