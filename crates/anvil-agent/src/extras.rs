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
use std::time::Duration;

use anvil_context::TokenCounts;
use anvil_llm::structured::schema_of;
use anvil_llm::{Backend, CancellationToken, Form, StructuredError};
use anvil_mcp::{Connection, Limits, McpError, Server, Web};
use anvil_tools::{
    CalendarCall, ExtraCall, FileCall, MailCall, MemoryCall, NoteCall, PluginCall, ToolCall,
    ToolError, ToolOutput, Toolbox, WebCall,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use crate::action::Action;
use crate::calendar::Calendar;
use crate::event::{AgentEvent, ServerNews};
use crate::files::Files;
use crate::mail::Mail;
use crate::memory::Memory;
use crate::notes::Notes;
use crate::plugins::{self, PluginError, Store};
use crate::project::Project;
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

#[derive(Default)]
pub(crate) struct Extras {
    web: Option<Web>,
    /// Where a new plugin goes, if the task is about plugins.
    store: Option<Store>,
    /// It is, but this run may not change anything.
    look_only: bool,
    /// What the assistant knows about you, which it may add to.
    memory: Option<Memory>,
    /// Your notes and lists, which the assistant reads and adds to.
    notes: Option<Notes>,
    /// Your own files, which the assistant finds, and reads if you agree.
    files: Option<Files>,
    /// Your calendars, which the assistant looks at, and adds to if you agree.
    calendar: Option<Calendar>,
    /// Your email, which the assistant finds and reads, and drafts it opens.
    mail: Option<Mail>,
    servers: Vec<Started>,
    offered: Vec<Offered>,
    /// Where the servers go when the run ends. None: they're closed.
    kept: Option<RunningServers>,
    /// The folder they work in.
    folder: PathBuf,
    /// The message the run is for, for what Anvil did on its own.
    asked: Option<String>,
}

/// What one of the assistant's own tools did, as a tool's output.
fn told(done: Result<(String, String), String>) -> Result<ToolOutput, ToolError> {
    match done {
        Ok((summary, text)) => Ok(ToolOutput {
            summary,
            text,
            exit_code: None,
        }),
        Err(why) => Err(ToolError::Rejected(why)),
    }
}

/// Whether the user asks for a plugin to be made: their message is about
/// making something (or again), and it or the chat so far is about plugins.
/// Talk about a plugin that's there already isn't: offered the tool then, a
/// small model took the plugin for something to make or run.
pub(crate) fn wants_a_plugin(asked: &str, conversation: &str) -> bool {
    let has = |text: &str, words: &[&str]| {
        let text = text.to_lowercase();
        words.iter().any(|word| text.contains(word))
    };
    const ABOUT: &[&str] = &["plugin", "plug-in", "skill"];
    const MAKE: &[&str] = &[
        "add",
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
    has(asked, MAKE) && (has(asked, ABOUT) || has(conversation, ABOUT))
}

impl Extras {
    /// Keeps what a note tool just changed without asking, with how to
    /// undo it. `before`: the notes' files before it.
    fn on_its_own(
        &self,
        notes: &Notes,
        call: &NoteCall,
        summary: &str,
        before: &std::collections::BTreeMap<PathBuf, String>,
    ) {
        use crate::activity::{Undo, changed};

        let undo = match call {
            // Only looked, or asked first.
            NoteCall::ReadNotes { .. } | NoteCall::ScheduleTask { .. } => return,
            NoteCall::SetReminder { .. } => {
                let newest = notes.reminders().all().into_iter().map(|one| one.id).max();
                newest.map(Undo::Reminder)
            }
            NoteCall::AddToList { .. } | NoteCall::CheckOff { .. } | NoteCall::WriteNote { .. } => {
                Some(Undo::Notes(changed(before, &notes.snapshot())))
            }
        };
        if let Err(error) = notes.activity().add(summary, self.asked.as_deref(), undo) {
            tracing::warn!(%error, "what Anvil did on its own isn't kept");
        }
    }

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

    /// Lets the model add a plugin to `store`, if one of `texts` is about
    /// plugins. Any other task does without: a tool is part of every request,
    /// and a small model uses what it's offered.
    pub(crate) fn offer_plugins(
        &mut self,
        store: Option<Store>,
        (asked, conversation): (&str, &str),
        read_only: bool,
    ) {
        if store.is_some() && wants_a_plugin(asked, conversation) {
            self.look_only = read_only;
            self.store = store.filter(|_| !read_only);
        }
    }

    /// The model may add a plugin in this run.
    pub(crate) fn adds_plugins(&self) -> bool {
        self.store.is_some()
    }

    /// Why this plugin can't be added. You're only asked about one that can.
    pub(crate) fn wont_add(&self, call: &ToolCall) -> Option<ToolError> {
        let ToolCall::Plugin(PluginCall::AddPlugin {
            name,
            description,
            instructions,
        }) = call
        else {
            return None;
        };
        let store = self.store.as_ref()?;
        let fits = call.check().and_then(|()| {
            let fits = store.can_add(name, description, instructions);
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
        if self.store.is_some() {
            text.push_str(prompt::ADD_PLUGIN);
        } else if self.look_only {
            text.push_str(prompt::NO_PLUGIN);
        }
        if !self.offered.is_empty() {
            let names: Vec<_> = self.offered.iter().map(|o| o.name.as_str()).collect();
            text.push_str(&prompt::extra_tools(&names));
        }
        text
    }

    /// Lets the assistant read and add to what it knows about you.
    pub(crate) fn offer_memory(&mut self, memory: Option<Memory>) {
        self.memory = memory;
    }

    /// Lets the assistant read, add to and tick off your notes and lists.
    pub(crate) fn offer_notes(&mut self, notes: Option<Notes>) {
        self.notes = notes;
    }

    /// The message the run is for: what Anvil changes without asking is
    /// kept with it.
    pub(crate) fn asked(&mut self, task: &str) {
        let first = task.lines().find(|line| !line.trim().is_empty());
        self.asked = first.map(|line| line.trim().chars().take(200).collect());
    }

    /// Lets the assistant find your files, and read one if you agree.
    pub(crate) fn offer_files(&mut self, files: Option<Files>) {
        self.files = files;
    }

    /// Lets the assistant look at your calendars, and add an event if you
    /// agree.
    pub(crate) fn offer_calendar(&mut self, calendar: Option<Calendar>) {
        self.calendar = calendar;
    }

    /// Lets the assistant find your email, read one and open a draft, each
    /// of the last two if you agree.
    pub(crate) fn offer_mail(&mut self, mail: Option<Mail>) {
        self.mail = mail;
    }

    /// `call` as you're asked about it: for an email, who it's from and what
    /// about, as find_email listed it.
    pub(crate) fn described(&self, call: &ToolCall) -> ToolCall {
        match (call, &self.mail) {
            (ToolCall::Mail(MailCall::ReadEmail { id, .. }), Some(mail)) => {
                ToolCall::Mail(MailCall::ReadEmail {
                    id: *id,
                    about: mail.about(*id),
                })
            }
            _ => call.clone(),
        }
    }

    /// The email tools there are: all three if Anvil reads your email, or
    /// drafts only.
    fn mail_tools(&self) -> &'static [&'static str] {
        match &self.mail {
            Some(mail) if mail.reads() => &["find_email", "read_email", "draft_email"],
            Some(_) => &["draft_email"],
            None => &[],
        }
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
        if let Some(notes) = &self.notes {
            text.push_str(&prompt::notes(&notes.summary()));
            let now = jiff::ZonedDateTime::now();
            let set = notes.reminders().summary(&now);
            text.push_str(&prompt::reminders(&crate::now_words(&now), &set));
            text.push_str(&prompt::schedules(&notes.schedules().summary()));
        }
        if let Some(files) = &self.files {
            text.push_str(&prompt::files(&files.named()));
        }
        if self.calendar.is_some() {
            text.push_str(prompt::CALENDAR);
        }
        if let Some(mail) = &self.mail {
            let address = mail.reads().then(|| mail.address());
            text.push_str(&prompt::mail(
                address,
                mail.is_gmail(),
                mail.drafts_open_in(),
            ));
        }
        if self.web.is_some() {
            text.push_str(prompt::ASSISTANT_WEB);
        }
        if self.store.is_some() {
            text.push_str(prompt::ADD_PLUGIN);
        }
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
                    | ToolCall::Note(_)
                    | ToolCall::File(_)
                    | ToolCall::Calendar(_)
                    | ToolCall::Mail(_)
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
        let notes = self.notes.as_ref();
        let notes = notes.and_then(|_| schema_of::<NoteCall>().ok());
        let files = self.files.as_ref();
        let files = files.and_then(|_| schema_of::<FileCall>().ok());
        let calendar = self.calendar.as_ref();
        let calendar = calendar.and_then(|_| schema_of::<CalendarCall>().ok());
        let mail = self
            .mail
            .as_ref()
            .and_then(|_| schema_of::<MailCall>().ok());
        let schemas = memory.into_iter().chain(notes).chain(files);
        let schemas = schemas.chain(calendar).chain(mail).chain(web).chain(plugin);
        let mail_tools = self.mail_tools();
        let all_mail = ["find_email", "read_email", "draft_email"];
        schemas
            .flat_map(|schema| schema["oneOf"].as_array().cloned().unwrap_or_default())
            // Without an account to read, the email tools are drafts only.
            .filter(|tool| {
                let name = tool["properties"]["tool"]["const"].as_str();
                let name = name.or_else(|| tool["properties"]["tool"]["enum"][0].as_str());
                name.is_none_or(|name| !all_mail.contains(&name) || mail_tools.contains(&name))
            })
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
        let note_tools = [
            "add_to_list",
            "check_off",
            "write_note",
            "read_notes",
            "set_reminder",
            "schedule_task",
        ];
        if self.calendar.is_some() && ["check_calendar", "add_event"].contains(&name) {
            let call = CalendarCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Calendar(call)));
        }
        if self.mail_tools().contains(&name) {
            let call = MailCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Mail(call)));
        }
        if self.files.is_some() && ["find_files", "read_document"].contains(&name) {
            let call = FileCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::File(call)));
        }
        if self.notes.is_some() && note_tools.contains(&name) {
            let call = NoteCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Note(call)));
        }
        if self.memory.is_some() && name == "remember" {
            let call = MemoryCall::deserialize(&value).map_err(words)?;
            return Ok(Action::Tool(ToolCall::Memory(call)));
        }
        if self.store.is_some() && name == "add_plugin" {
            let PluginCall::AddPlugin {
                name,
                description,
                instructions,
            } = PluginCall::deserialize(&value).map_err(words)?;
            // As it will be in the file: what you approve is what's added.
            let call = PluginCall::AddPlugin {
                name: plugins::slug(&name).ok_or_else(|| PluginError::Name.to_string())?,
                description: one_line(&description),
                instructions: plugins::body(&instructions).to_string(),
            };
            return Ok(Action::Tool(ToolCall::Plugin(call)));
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
                return Some(match added {
                    Ok(plugin) => Ok(ToolOutput {
                        summary: format!("Added plugin {}", plugin.name),
                        text: prompt::plugin_added(&plugin.name),
                        exit_code: None,
                    }),
                    Err(error) => Err(ToolError::Rejected(error.to_string())),
                });
            }
            ToolCall::File(call) => {
                let (files, call) = (self.files.clone()?, call.clone());
                // Spotlight, PDFKit and textutil take their time.
                let done = tokio::task::spawn_blocking(move || match &call {
                    FileCall::FindFiles { query } => files.find(query),
                    FileCall::ReadDocument { path } => files.read(path),
                })
                .await
                .unwrap_or_else(|_| Err("Anvil couldn't finish that.".into()));
                return Some(match done {
                    Ok((summary, text)) => Ok(ToolOutput {
                        summary,
                        text,
                        exit_code: None,
                    }),
                    Err(why) => Err(ToolError::Rejected(why)),
                });
            }
            ToolCall::Calendar(call) => {
                let (calendar, call) = (self.calendar.clone()?, call.clone());
                // macOS may ask the user first, and this waits for the answer.
                let done = tokio::task::spawn_blocking(move || {
                    let now = jiff::ZonedDateTime::now();
                    match &call {
                        CalendarCall::CheckCalendar { from, to } => {
                            calendar.check(from, to.as_deref(), &now)
                        }
                        CalendarCall::AddEvent {
                            title,
                            start,
                            end,
                            place,
                        } => calendar.add(title, start, end.as_deref(), place.as_deref(), &now),
                    }
                })
                .await
                .unwrap_or_else(|_| Err("Anvil couldn't finish that.".into()));
                return Some(told(done));
            }
            ToolCall::Mail(call) => {
                let mail = self.mail.as_ref()?;
                let done = match call {
                    MailCall::FindEmail { query } => mail.find(query.as_deref()).await,
                    MailCall::ReadEmail { id, .. } => mail.read(*id).await,
                    MailCall::DraftEmail { to, subject, body } => mail.draft(to, subject, body),
                };
                return Some(told(done));
            }
            ToolCall::Note(call) => {
                let notes = self.notes.as_ref()?;
                let before = notes.snapshot();
                let done = match call {
                    NoteCall::AddToList { list, items } => notes.add_to_list(list, items),
                    NoteCall::CheckOff { list, items } => notes.check_off(list, items),
                    NoteCall::WriteNote { title, text } => notes.write(title, text),
                    NoteCall::ReadNotes { title } => notes.read(title.as_deref()),
                    NoteCall::SetReminder { text, at } => {
                        let now = jiff::ZonedDateTime::now();
                        notes.reminders().set(text, at, &now)
                    }
                    NoteCall::ScheduleTask {
                        task,
                        repeat,
                        time,
                        date,
                        days,
                    } => {
                        let now = jiff::ZonedDateTime::now();
                        let date = date.as_deref();
                        notes.schedules().set(task, *repeat, time, date, days, &now)
                    }
                };
                if let Ok((summary, _)) = &done {
                    self.on_its_own(notes, call, summary, &before);
                }
                return Some(match done {
                    Ok((summary, text)) => Ok(ToolOutput {
                        summary,
                        text,
                        exit_code: None,
                    }),
                    Err(why) => Err(ToolError::Rejected(why)),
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

/// `text` with every run of spaces and line breaks as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
