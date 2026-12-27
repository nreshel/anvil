//! What a run does with the plugins that are switched on: it adds their
//! instructions and skills to the prompt, turns a typed `/command` into its
//! text, and runs the hooks and the tool servers you allowed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use anvil_llm::CancellationToken;
use anvil_mcp::Connection;
use anvil_tools::{ToolCall, ToolError, Toolbox, WebCall, shell_path};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Choice, Hook, Moment, Plugin, Skill, Standing, ToolServer, text};
use crate::project::{Decision, confirm};
use crate::{AgentEvent, Events};

/// Characters of standing instructions from all plugins together, of one
/// skill, and of the list the model picks skills from.
pub(super) const ALWAYS: usize = 6000;
pub(super) const SKILL: usize = 12_000;
const OFFERS: usize = 2000;
/// A skill this short comes whole in the prompt, up to this much in all.
const SHORT_SKILL: usize = 2500;
const SHORT_SKILLS: usize = 5000;
/// What Chat has room for, of all the plugins together.
const CONVERSATION: usize = 16_000;
/// After a skill that was read: small models look for a way to "run" it.
const FOLLOW: &str = "\nThat's the whole skill: steps for you. Follow them yourself now, with the tools you \
     have; there's nothing to start or install.";
/// Characters of one hook's output that reach the model.
const FEEDBACK: usize = 3000;

/// The plugins of a run, and your answers about their hooks and servers.
#[derive(Debug, Default)]
pub(crate) struct Active {
    plugins: Vec<Plugin>,
    /// Answers given during the run count for the rest of it. A `Mutex`:
    /// the agent is shared (`&self`) while it works.
    choices: Mutex<BTreeMap<String, Choice>>,
    /// A hook sent the model back to work when it wanted to finish.
    held: AtomicBool,
}

/// What the plugins bring to a run's prompt.
#[derive(Debug, Default)]
pub(crate) struct Start {
    pub(crate) guidance: String,
    /// Short skills, whole: they go right before the task.
    pub(crate) at_hand: String,
    /// The task, if you typed a command: what it stands for.
    pub(crate) task: Option<String>,
    /// Skills that were loaded, each with its plugin's name.
    pub(crate) used: Vec<(String, String)>,
    pub(crate) notices: Vec<String>,
}

/// What a plugin asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wants {
    /// To run a command at a set moment.
    #[default]
    Hook,
    /// To start a program that gives the model tools.
    Server,
    /// To connect to a website that gives the model tools.
    Site,
}

/// A hook or a tool server that wants to run and that you haven't allowed
/// yet, or not as it is now. The answer is worth remembering under `key`, for this `fingerprint`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HookRequest {
    pub plugin: String,
    pub key: String,
    pub fingerprint: String,
    /// "after each edit"
    pub when: String,
    /// The command line, for people. A website's address for [`Wants::Site`].
    pub command: String,
    /// The script it starts, if that's part of the plugin: "scripts/check.py".
    pub script: Option<String>,
    /// You allowed it before, and it's different now.
    pub changed: bool,
    // Chats saved before there were tool servers don't have these.
    #[serde(default)]
    pub wants: Wants,
    /// The names of the variables (or headers) it's given: a key, maybe.
    #[serde(default)]
    pub given: Vec<String>,
}

/// The part of a plugin a question is about.
#[derive(Clone, Copy)]
enum Part {
    Hook(usize),
    Server(usize),
}

/// How the model is told about a skill: one line.
/// What Chat (a conversation, with no tools) gets of the plugins that are on:
/// what they add to every message, and their skills whole, since the model
/// can't open files there. Their tools, hooks and commands need another mode.
pub fn for_conversation(plugins: &[Plugin]) -> String {
    let mut room = CONVERSATION;
    let mut text = String::new();
    let mut left_out = Vec::new();
    let mut add = |part: String, name: &str, text: &mut String| {
        if part.chars().count() <= room {
            room -= part.chars().count();
            text.push_str(&part);
        } else {
            left_out.push(name.to_string());
        }
    };
    for plugin in plugins {
        let name = &plugin.name;
        if let Some(always) = &plugin.always {
            let part = format!(
                "\nFrom the plugin {name}, for every message:\n{}\n",
                always.text.trim()
            );
            add(part, name, &mut text);
        }
        for skill in plugin.skills.iter().filter(|skill| skill.offered) {
            let Some(body) = plugin
                .inside(&skill.path)
                .and_then(|path| text::read(&path))
            else {
                continue;
            };
            let body: String = text::split(&body).1.trim().chars().take(SKILL).collect();
            let about = skill.description.trim();
            let part = format!(
                "\nThe skill {} from the plugin {name} ({about}). When the user's message fits it, \
                 answer the way it says:\n{body}\n",
                skill.name
            );
            add(part, &skill.name, &mut text);
        }
    }
    if text.is_empty() && left_out.is_empty() {
        return String::new();
    }
    let mut all = format!(
        "\n\nPlugins the user turned on for this project. They are part of how you answer here \
         in Chat too.\n{text}"
    );
    if !left_out.is_empty() {
        all.push_str(&format!(
            "\nToo long to use here: {}. They work in Ask, Agent and Auto.\n",
            left_out.join(", ")
        ));
    }
    all
}

pub(super) fn offer(plugin: &Plugin, skill: &Skill) -> String {
    let description: String = skill.description.chars().take(160).collect();
    format!(
        "{}: {description} (@{}/{})\n",
        skill.name, plugin.name, skill.path
    )
}

impl Active {
    pub(crate) fn new(plugins: Vec<Plugin>, choices: BTreeMap<String, Choice>) -> Self {
        Self {
            plugins,
            choices: Mutex::new(choices),
            held: AtomicBool::new(false),
        }
    }

    /// Reads what the prompt needs. `taken`: the project's own skills, which
    /// go first when two have the same name.
    pub(crate) fn start(&self, task: &str, taken: &BTreeSet<String>, toolbox: &Toolbox) -> Start {
        let mut start = Start::default();
        let mut room = ALWAYS;
        for plugin in &self.plugins {
            let Some(always) = &plugin.always else {
                continue;
            };
            let name = &plugin.name;
            let text: String = always.text.chars().take(room).collect();
            if text.len() < always.text.len() {
                start.notices.push(format!(
                    "{name}: {} is too long, so only its start is used.",
                    always.path
                ));
            }
            room -= text.chars().count();
            if !text.is_empty() {
                let text = fill(&text, plugin, "", toolbox);
                start.guidance.push_str(&format!(
                    "\nFrom the plugin {name}, for every task:\n{text}\n"
                ));
            }
        }

        // `/quiz lifetimes`: the first word is the name, the rest is for it.
        let typed = task.trim_start().strip_prefix('/').map(|rest| {
            let (name, words) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            (name, words.trim())
        });
        let typed = typed.filter(|(name, _)| !taken.contains(*name));
        let wanted = |plugin: &Plugin, skill: &Skill| {
            typed.is_some_and(|(name, _)| called(name, plugin, skill) && skill.typed)
        };
        let command = self.plugins.iter().find_map(|plugin| {
            let mut commands = plugin.commands.iter();
            Some((plugin, commands.find(|command| wanted(plugin, command))?))
        });
        // Commands go before skills, like in the `/` menu.
        if let (Some((plugin, command)), Some((_, words))) = (command, typed) {
            match plugin
                .inside(&command.path)
                .and_then(|path| text::read(&path))
            {
                Some(body) => {
                    let body = text::arguments(text::split(&body).1.trim(), words);
                    start.task = Some(fill(&body, plugin, "", toolbox));
                }
                None => start
                    .notices
                    .push(format!("{} can't be read.", command.path)),
            }
        }

        let mut offers = String::new();
        let mut short = String::new();
        for plugin in &self.plugins {
            for skill in &plugin.skills {
                let first = command.is_none() && start.task.is_none() && wanted(plugin, skill);
                let named = first || mentioned(task, plugin, skill, taken);
                let implied = skill.offered && implied(task, &skill.name);
                if !named && !implied {
                    // A short skill comes whole: small models took "read
                    // it, then follow it" for a program to find and run.
                    if let Some(text) = skill
                        .offered
                        .then(|| self.short_skill(plugin, skill, toolbox))
                        .flatten()
                        .filter(|text| short.len() + text.len() <= SHORT_SKILLS)
                    {
                        short.push_str(&text);
                        continue;
                    }
                    if skill.offered {
                        let offer = offer(plugin, skill);
                        if offers.len() + offer.len() <= OFFERS {
                            offers.push_str(&offer);
                        } else {
                            start.notices.push(format!(
                                "Too many skills are on: the model isn't told about {}. \
                                 Typing /{} still works.",
                                skill.name, skill.name
                            ));
                        }
                    }
                    continue;
                }
                let words = typed.filter(|_| first).map_or("", |(_, words)| words);
                let Some(body) = self.skill(plugin, skill, words, toolbox) else {
                    start.notices.push(format!("{} can't be read.", skill.path));
                    continue;
                };
                start.guidance.push_str(&body);
                start.used.push((skill.name.clone(), plugin.name.clone()));
                if first {
                    let name = &skill.name;
                    start.task = Some(match words {
                        "" => format!("Use the skill {name}."),
                        words => format!("Use the skill {name} for this: {words}"),
                    });
                }
            }
        }
        if !short.is_empty() {
            start.at_hand = format!(
                "Plugins the user turned on, with their skills. A skill is instructions for you, \
                 not a program: there's nothing to run, call, install, look up or ask about. Using \
                 a plugin means doing what its skill says yourself. When the task fits a skill, \
                 your plan is one step: done, with the answer written the way the skill says, its \
                 format too. Asked what you can do, name them too.\n{short}\n"
            );
        }
        if !offers.is_empty() {
            start.guidance.push_str(
                "\nMore skills you can use, from plugins the user turned on. A skill is \
                 instructions for you, not a program: there's nothing to run, call or install. If \
                 one fits the task, read its SKILL.md with read_file first, then do what it says \
                 yourself. Asked what you can do, name them too.\n",
            );
            start.guidance.push_str(&offers);
        }
        start
    }

    /// A skill short enough to give whole, that names no files of its own:
    /// its text.
    fn short_skill(&self, plugin: &Plugin, skill: &Skill, toolbox: &Toolbox) -> Option<String> {
        if !skill.files.is_empty() {
            return None;
        }
        let text = text::read(&plugin.inside(&skill.path)?)?;
        let body = text::split(&text).1.trim();
        if body.chars().count() > SHORT_SKILL || body.contains("${") {
            return None;
        }
        let body = fill(body, plugin, &skill.path, toolbox);
        let about: String = skill.description.chars().take(160).collect();
        Some(format!(
            "\nThe skill {} of the plugin {} ({about}):\n{body}\n",
            skill.name, plugin.name
        ))
    }

    /// A skill's text, ready for the prompt.
    fn skill(
        &self,
        plugin: &Plugin,
        skill: &Skill,
        words: &str,
        toolbox: &Toolbox,
    ) -> Option<String> {
        let text = text::read(&plugin.inside(&skill.path)?)?;
        let body = text::arguments(text::split(&text).1.trim(), words);
        let body: String = body.chars().take(SKILL).collect();
        let body = fill(&body, plugin, &skill.path, toolbox);
        Some(format!(
            "\nThe skill {}, to follow for this task.{}\n{body}\n",
            skill.name,
            place(plugin, &skill.path, toolbox)
        ))
    }

    /// What read_file showed of a plugin's file: its placeholders filled in,
    /// and for a SKILL.md how to reach the files it talks about.
    pub(crate) fn after_reading(&self, path: &str, shown: &mut String, toolbox: &Toolbox) {
        let path = path.trim().replace('\\', "/");
        let found = self.plugins.iter().find_map(|plugin| {
            let rest = path.strip_prefix('@')?.strip_prefix(&plugin.name)?;
            Some((plugin, rest.strip_prefix('/')?))
        });
        let Some((plugin, file)) = found else {
            return;
        };
        *shown = fill(shown, plugin, file, toolbox);
        if file.ends_with("SKILL.md") {
            shown.push_str(&place(plugin, file, toolbox));
            shown.push_str(FOLLOW);
        }
    }

    /// Runs the hooks that wait for `moment` (and for `call`).
    ///
    /// `Ok`: what they said, for the model. `Err`: one of them said no, and
    /// why. A hook you didn't allow is left out, and so is one that fails: a
    /// broken plugin shouldn't stop the work.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn hooks(
        &self,
        moment: Moment,
        call: Option<&ToolCall>,
        detail: &str,
        rule: impl Fn(&str) -> Option<Decision>,
        toolbox: &Toolbox,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let mut context = String::new();
        for plugin in &self.plugins {
            for (index, hook) in plugin.hooks.iter().enumerate() {
                if hook.moment != moment || call.is_some_and(|call| !hook.wants(call)) {
                    continue;
                }
                if cancel.is_cancelled() {
                    return Ok(context);
                }
                let part = Part::Hook(index);
                if !self.allowed(plugin, part, events, cancel).await {
                    continue;
                }
                let ran = |problem: Option<String>, said: String| {
                    let _ = events.send(AgentEvent::HookRan {
                        plugin: plugin.name.clone(),
                        command: hook.shown(),
                        said,
                        problem,
                    });
                };
                if rule(&hook.command) == Some(Decision::Forbidden) {
                    ran(Some("your command rules forbid it".into()), String::new());
                    continue;
                }
                let mut input = input(moment, call, detail, toolbox);
                if moment == Moment::Stop {
                    // So that a hook can let it go the second time.
                    input["stop_hook_active"] = json!(self.held.load(Ordering::Relaxed));
                }
                // Kept across updates; a hook may write there.
                let _ = std::fs::create_dir_all(&plugin.data);
                let output = toolbox
                    .hook(
                        &hook.command,
                        input.to_string().into_bytes(),
                        hook.timeout,
                        &[
                            ("CLAUDE_PLUGIN_ROOT", plugin.dir.as_path()),
                            ("CLAUDE_PLUGIN_DATA", &plugin.data),
                            ("CLAUDE_PROJECT_DIR", toolbox.project()),
                            ("PLUGIN_ROOT", &plugin.dir),
                            ("PLUGIN_DATA", &plugin.data),
                        ],
                        cancel,
                    )
                    .await;
                let output = match output {
                    Ok(output) => output,
                    Err(ToolError::Cancelled) => return Ok(context),
                    Err(error) => {
                        ran(Some(error.to_string()), String::new());
                        continue;
                    }
                };
                let said = output.text.trim();
                let reply = match output.exit_code {
                    Some(0) => answer(said),
                    // The agreed way to say no: exit code 2, with the reason
                    // as an error.
                    Some(2) => Answer::No(said.to_string()),
                    _ => {
                        ran(Some(output.summary.clone()), said.to_string());
                        continue;
                    }
                };
                let reply = match reply {
                    Answer::Ask(why) => {
                        let text = format!("{}: {why}", plugin.name);
                        if confirm(events, cancel, text).await {
                            Answer::Fine(String::new())
                        } else {
                            Answer::No("the user said no".into())
                        }
                    }
                    reply => reply,
                };
                ran(None, said.to_string());
                match reply {
                    Answer::No(why) if moment == Moment::PostToolUse => add(&mut context, &why),
                    // Nothing to stop yet.
                    Answer::No(_) if moment == Moment::SessionStart => {}
                    Answer::No(why) => {
                        self.held.store(moment == Moment::Stop, Ordering::Relaxed);
                        let why = if why.is_empty() { "it said no" } else { &why };
                        return Err(format!("{}: {}", plugin.name, cut(why)));
                    }
                    // At the end there's nobody left to tell.
                    _ if moment == Moment::Stop => {}
                    Answer::Fine(text) | Answer::Ask(text) => add(&mut context, &text),
                }
            }
        }
        Ok(cut(&context).to_string())
    }

    /// The tool servers you allowed, each with its plugin's name and ready to
    /// connect to. Asks about the ones you haven't said yes or no to. The
    /// second list says what's wrong with the ones that can't be used.
    pub(crate) async fn servers(
        &self,
        project: &Path,
        events: &Events,
        cancel: &CancellationToken,
    ) -> (Vec<(String, ToolServer, Connection)>, Vec<String>) {
        let (mut ready, mut problems) = (Vec::new(), Vec::new());
        for plugin in &self.plugins {
            for (index, server) in plugin.servers.iter().enumerate() {
                let part = Part::Server(index);
                if !self.allowed(plugin, part, events, cancel).await {
                    continue;
                }
                // Kept across updates; a server may write there.
                let _ = std::fs::create_dir_all(&plugin.data);
                match plugin.connection(server, project) {
                    Ok(connection) => {
                        ready.push((plugin.name.clone(), server.clone(), connection));
                    }
                    Err(error) => {
                        problems.push(format!("{} can't be used: {error}.", server.spec.name));
                    }
                }
            }
        }
        (ready, problems)
    }

    /// Whether a hook or a server may run as it is on disk right now. Asks
    /// you if you haven't said, or if it changed since.
    async fn allowed(
        &self,
        plugin: &Plugin,
        part: Part,
        events: &Events,
        cancel: &CancellationToken,
    ) -> bool {
        // Again after each answer: the script may have changed while you were
        // reading it.
        while !cancel.is_cancelled() {
            let mut now = plugin.clone();
            let now = tokio::task::spawn_blocking(move || {
                now.take_fingerprints();
                now
            });
            let request = now.await.ok().and_then(|now| match part {
                Part::Hook(index) => Some(hook_request(&now, now.hooks.get(index)?)),
                Part::Server(index) => Some(server_request(&now, now.servers.get(index)?)),
            });
            let Some(mut request) = request else {
                return false;
            };
            let standing = {
                let choices = self.choices.lock().unwrap_or_else(PoisonError::into_inner);
                Plugin::standing(&request.fingerprint, choices.get(&request.key))
            };
            match standing {
                Standing::Allowed => return true,
                Standing::Denied => return false,
                Standing::New | Standing::Changed => {}
            }
            let (answer, reply) = oneshot::channel();
            request.changed = standing == Standing::Changed;
            let _ = events.send(AgentEvent::HookApproval {
                request: request.clone(),
                answer,
            });
            let yes = tokio::select! {
                reply = reply => reply.unwrap_or(false),
                () = cancel.cancelled() => return false,
            };
            let choice = if yes {
                Choice::Allowed(request.fingerprint)
            } else {
                Choice::Denied
            };
            let mut choices = self.choices.lock().unwrap_or_else(PoisonError::into_inner);
            choices.insert(request.key, choice);
        }
        false
    }
}

fn hook_request(plugin: &Plugin, hook: &Hook) -> HookRequest {
    HookRequest {
        plugin: plugin.name.clone(),
        key: plugin.key(hook),
        fingerprint: hook.fingerprint.clone(),
        when: hook.when().into(),
        command: hook.shown(),
        script: hook.scripts.first().cloned(),
        changed: false,
        wants: Wants::Hook,
        given: Vec::new(),
    }
}

fn server_request(plugin: &Plugin, server: &ToolServer) -> HookRequest {
    let connection = &server.spec.connection;
    let site = matches!(connection, Connection::Http { .. });
    let given = connection.given().into_iter().map(str::to_string);
    HookRequest {
        plugin: plugin.name.clone(),
        key: plugin.server_key(server),
        fingerprint: server.fingerprint.clone(),
        when: "when a task starts".into(),
        command: connection.shown(),
        script: None,
        changed: false,
        wants: if site { Wants::Site } else { Wants::Server },
        given: given.collect(),
    }
}

/// `name` is this skill's: "quiz", or "rust-teacher:quiz" to say whose.
fn called(name: &str, plugin: &Plugin, skill: &Skill) -> bool {
    let own = name.strip_prefix(plugin.name.as_str());
    let own = own.and_then(|rest| rest.strip_prefix(':'));
    own.unwrap_or(name).eq_ignore_ascii_case(&skill.name)
}

/// The task names the skill somewhere, as `$name` or `/name`.
fn mentioned(task: &str, plugin: &Plugin, skill: &Skill, taken: &BTreeSet<String>) -> bool {
    task.split_whitespace().skip(1).any(|word| {
        let word = word.trim_end_matches(|c: char| !c.is_alphanumeric());
        let word = word.trim_start_matches(['(', '"', '\'']);
        word.strip_prefix(['$', '/'])
            .is_some_and(|name| !taken.contains(name) && called(name, plugin, skill))
    }) || task
        .trim_start()
        .strip_prefix('$')
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|name| !taken.contains(name) && called(name, plugin, skill))
}

/// The task has the skill's name in plain words: "explain rust" for
/// explain-rust. Short names are too likely to mean something else.
fn implied(task: &str, name: &str) -> bool {
    let task = task.to_lowercase();
    let words: Vec<&str> = task
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let name = name.to_lowercase();
    let parts: Vec<&str> = name.split(['-', '_']).collect();
    name.len() >= 4 && parts.len() > 1 && words.windows(parts.len()).any(|words| words == parts)
}

/// Where a skill's own files are, for read_file and for commands.
///
/// Nothing if the skill has no other files: then it only sends a small model
/// looking for some.
fn place(plugin: &Plugin, path: &str, toolbox: &Toolbox) -> String {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    if text::children(&plugin.dir.join(folder)).len() < 2 {
        return String::new();
    }
    let slash = if folder.is_empty() { "" } else { "/" };
    format!(
        "\nFiles it names are in @{}{slash}{folder} (read_file); in a command line, that folder \
         is {}",
        plugin.name,
        shell_path(&toolbox.settings().shell, &plugin.dir.join(folder))
    )
}

/// Puts folders in the places a plugin's text leaves open. They're written
/// the way commands need them; the file tools understand them too.
fn fill(text: &str, plugin: &Plugin, path: &str, toolbox: &Toolbox) -> String {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let own = plugin.dir.join(folder);
    let places: [(&str, &Path); 6] = [
        ("${CLAUDE_SKILL_DIR}", &own),
        ("${CLAUDE_PLUGIN_ROOT}", &plugin.dir),
        ("${CLAUDE_PLUGIN_DATA}", &plugin.data),
        ("${CLAUDE_PROJECT_DIR}", toolbox.project()),
        ("${PLUGIN_ROOT}", &plugin.dir),
        ("${PLUGIN_DATA}", &plugin.data),
    ];
    let mut text = text.to_string();
    for (place, folder) in places {
        if text.contains(place) {
            text = text.replace(place, &shell_path(&toolbox.settings().shell, folder));
        }
    }
    text
}

/// What a hook reads: what happened, in the words hooks are written for.
fn input(moment: Moment, call: Option<&ToolCall>, detail: &str, toolbox: &Toolbox) -> Value {
    let in_shell = |path: &Path| shell_path(&toolbox.settings().shell, path);
    let file = |path: &str| in_shell(&toolbox.project().join(path));
    let mut input = json!({
        "session_id": "anvil",
        "cwd": in_shell(toolbox.project()),
        "hook_event_name": moment.name(),
    });
    if let Some(call) = call {
        let extra;
        let (name, given) = match call {
            ToolCall::Edit {
                path,
                search,
                replace,
            } if search.is_empty() => (
                "Write",
                json!({"file_path": file(path), "content": replace}),
            ),
            ToolCall::Edit {
                path,
                search,
                replace,
            } => (
                "Edit",
                json!({"file_path": file(path), "old_string": search, "new_string": replace}),
            ),
            ToolCall::RunCommand { command } => ("Bash", json!({"command": command})),
            ToolCall::ReadFile { path, .. } => ("Read", json!({"file_path": file(path)})),
            ToolCall::ListDir { path, .. } => ("Glob", json!({"path": file(path), "pattern": "*"})),
            ToolCall::Search { pattern, path } => (
                "Grep",
                json!({"pattern": pattern, "path": file(path.as_deref().unwrap_or("."))}),
            ),
            ToolCall::Web(WebCall::WebSearch { query }) => ("WebSearch", json!({"query": query})),
            ToolCall::Web(WebCall::WebRead { url, .. }) => ("WebFetch", json!({"url": url})),
            ToolCall::Plugin(plugin) => (call.name(), json!(plugin)),
            ToolCall::Memory(call) => ("remember", json!(call)),
            ToolCall::Documents(documents) => (call.name(), json!(documents)),
            ToolCall::Reminders(reminders) => (call.name(), json!(reminders)),
            ToolCall::Flashcards(cards) => (call.name(), json!(cards)),
            ToolCall::Delegate(call) => ("Task", json!(call)),
            ToolCall::Extra(call) => {
                extra = format!("mcp__{}", call.name);
                (extra.as_str(), json!(call.arguments))
            }
        };
        input["tool_name"] = json!(name);
        input["tool_input"] = given;
    }
    match moment {
        Moment::SessionStart => input["source"] = json!("startup"),
        Moment::UserPromptSubmit => input["prompt"] = json!(detail),
        Moment::PreToolUse => {}
        Moment::PostToolUse => input["tool_response"] = json!(detail),
        Moment::Stop => input["last_assistant_message"] = json!(detail),
    }
    input
}

/// What a hook that ended well wants.
pub(super) enum Answer {
    Fine(String),
    /// Ask the user first, and why.
    Ask(String),
    No(String),
}

/// Reads a hook's output: plain text, or JSON with a decision.
pub(super) fn answer(said: &str) -> Answer {
    let Ok(Value::Object(reply)) = serde_json::from_str::<Value>(said) else {
        return Answer::Fine(said.to_string());
    };
    let reply = Value::Object(reply);
    let own = &reply["hookSpecificOutput"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let why = [
        &reply["reason"],
        &reply["stopReason"],
        &own["permissionDecisionReason"],
    ];
    let why = why.into_iter().find_map(Value::as_str);
    let why = why.unwrap_or_default().to_string();
    if reply["continue"] == false
        || reply["decision"] == "block"
        || own["permissionDecision"] == "deny"
    {
        return Answer::No(why);
    }
    // "allow" isn't here: a plugin can't give itself permission.
    if own["permissionDecision"] == "ask" {
        return Answer::Ask(why);
    }
    Answer::Fine(text(&own["additionalContext"]))
}

fn add(context: &mut String, text: &str) {
    if !text.is_empty() {
        if !context.is_empty() {
            context.push('\n');
        }
        context.push_str(text);
    }
}

fn cut(text: &str) -> &str {
    let text = text.trim();
    text.char_indices()
        .nth(FEEDBACK)
        .map_or(text, |(end, _)| &text[..end])
}
