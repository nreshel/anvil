//! The tools of one run that aren't Anvil's own: web search, and what the
//! plugins' tool servers offer.
//!
//! At the start of a run, [`Extras::open`] starts the servers you allowed and
//! asks for their tools. [`Extras::fit`] keeps as many as the budget has room
//! for. From then on the model's next action may be one of them:
//! [`Extras::form`] is the action's schema with theirs added, and
//! [`Extras::run`] carries one out. [`Extras::close`] ends the servers.

use std::collections::BTreeSet;
use std::time::Duration;

use anvil_context::TokenCounts;
use anvil_llm::structured::schema_of;
use anvil_llm::{Backend, CancellationToken, Form, StructuredError};
use anvil_mcp::{Limits, McpError, Server, Web};
use anvil_tools::{ExtraCall, ToolCall, ToolError, ToolOutput, Toolbox, WebCall};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use crate::action::Action;
use crate::event::{AgentEvent, ServerNews};
use crate::project::Project;
use crate::{Events, prompt};

/// The longest name a tool may have: what the APIs for tool calls allow.
const NAME: usize = 64;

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
    servers: Vec<Server>,
    offered: Vec<Offered>,
}

impl Extras {
    /// Starts the plugins' servers, all at once, and takes their tools.
    ///
    /// `read_only`: only the ones that say they change nothing.
    pub(crate) async fn open(
        web: Option<Web>,
        project: &Project,
        toolbox: &Toolbox,
        read_only: bool,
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
            let name = server.spec.name;
            send(AgentEvent::Server(ServerNews::Starting {
                server: name.clone(),
            }));
            let (folder, cancel) = (folder.clone(), cancel.clone());
            starting.spawn(async move {
                let opened = Server::connect(&connection, &folder, limits, &cancel).await;
                (index, plugin, name, opened)
            });
        }
        let mut opened = Vec::new();
        while let Some(done) = starting.join_next().await {
            let Ok((index, plugin, server, result)) = done else {
                continue;
            };
            match result {
                Ok(running) => {
                    send(AgentEvent::Server(ServerNews::Ready {
                        server: server.clone(),
                        tools: running.tools().iter().map(|t| t.title.clone()).collect(),
                    }));
                    opened.push((index, plugin, server, running));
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
            ..Self::default()
        };
        for (_, plugin, server, running) in opened {
            extras.add(&plugin, &server, running, read_only);
        }
        extras
    }

    fn add(&mut self, plugin: &str, server: &str, running: Server, read_only: bool) {
        for tool in running.tools() {
            if read_only && !tool.read_only {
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
        self.servers.push(running);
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
        for schema in self.web_schemas() {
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
        if !self.offered.is_empty() {
            let names: Vec<_> = self.offered.iter().map(|o| o.name.as_str()).collect();
            text.push_str(&prompt::extra_tools(&names));
        }
        text
    }

    fn web_schemas(&self) -> Vec<Value> {
        let schema = self.web.as_ref().and_then(|_| schema_of::<WebCall>().ok());
        let schema = schema.unwrap_or_default();
        schema["oneOf"].as_array().cloned().unwrap_or_default()
    }

    /// The action's form, with these tools in it.
    pub(crate) fn form(&self) -> Result<Form<'_, Action>, StructuredError> {
        let mut schema = schema_of::<Action>()?;
        if let Some(list) = schema["oneOf"].as_array_mut() {
            // Before the two ways to finish, which stay last.
            let end = list.len().saturating_sub(2);
            let extra = self.offered.iter().map(|offered| offered.schema.clone());
            let new: Vec<Value> = self.web_schemas().into_iter().chain(extra).collect();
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
            ToolCall::Extra(call) => {
                let offered = self.offered.iter().find(|o| o.name == call.name)?;
                let server = self.servers.get(offered.server)?;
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

    /// Ends every server and connection.
    pub(crate) async fn close(self) {
        let mut closing = JoinSet::new();
        for server in self.servers {
            closing.spawn(server.close());
        }
        if let Some(web) = self.web {
            closing.spawn(web.close());
        }
        while closing.join_next().await.is_some() {}
    }
}

/// A name every API takes: letters, digits, `_` and `-`, not too long.
fn named(name: &str) -> String {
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
fn entry(name: &str, description: &str, schema: &Value) -> (Value, bool) {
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
