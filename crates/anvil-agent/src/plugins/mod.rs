//! Plugins: a folder you install once and switch on where you want it.
//!
//! A plugin can hold **skills** (how-tos the model reads when a task needs
//! them, with files of their own), **commands** (shortcuts you type, like
//! `/quiz`), **hooks** (command lines Anvil runs by itself at set moments),
//! **tool servers** (programs or websites that give the model more tools) and
//! standing instructions (`AGENTS.md`, added to every message).
//!
//! - This file: what a plugin is, read from its folder. It understands the
//!   shared Agent Plugins format (`plugin.json`) and the folders made for
//!   Claude Code and Codex, and says which parts it doesn't use.
//! - `store`: installing, updating, removing and making them.
//! - `change`: one part of a plugin at a time, written by the model.
//! - `run`: what a run does with the ones that are switched on.
//! - `servers`: the tool servers in a plugin's `.mcp.json`.
//! - `pasted`: a tool server from a command, an address or JSON you paste.
//! - `catalog`: tool servers worth suggesting, and what each one needs.
//! - `keys`: the keys servers need, in the system's key store.
//! - `registry`: servers from the MCP Registry, as entries like the catalog's.

pub mod catalog;
mod change;
pub mod fit;
pub mod keys;
mod pasted;
pub mod registry;
mod run;
mod servers;
mod store;
pub(crate) mod text;

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use anvil_tools::{DocumentsCall, PluginCall, RemindersCall, ToolCall, WebCall};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) use change::{Change, missing, parts, servers};
pub use pasted::{Lifted, lift_keys, servers_in};
pub(crate) use run::Active;
pub use run::{HookRequest, Wants, for_conversation};
pub use servers::{ToolInfo, ToolServer};
pub use store::{Found, Origin, PluginError, Store, look_in_folder, look_in_git};
pub(crate) use text::slug;

/// The most files a plugin may have, and the most they may hold together.
pub(crate) const MAX_FILES: usize = 2000;
pub(crate) const MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Bigger text files aren't read as a skill or a setting.
const MAX_TEXT: u64 = 1024 * 1024;

/// Where a plugin says what it is. The shared format comes first.
const MANIFESTS: [&str; 3] = [
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    /// Also its folder's name, and what the model reads its files as
    /// (`@name/...`).
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub dir: PathBuf,
    /// A folder for what its hooks want to keep. It survives an update.
    pub data: PathBuf,
    pub origin: Origin,
    pub skills: Vec<Skill>,
    pub commands: Vec<Skill>,
    pub hooks: Vec<Hook>,
    pub servers: Vec<ToolServer>,
    /// Text added to every message.
    pub always: Option<Always>,
    pub unused: Vec<Unused>,
    /// Why something in it can't be read, if so.
    pub problem: Option<String>,
}

/// A how-to, or a shortcut you type: both are a Markdown file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// What you can type after its name, e.g. "[topic]".
    pub hint: String,
    /// In the plugin's folder, with `/`.
    pub path: String,
    /// The other files next to a SKILL.md, opened only when it points to them.
    pub files: Vec<String>,
    /// The model may pick it by itself.
    pub offered: bool,
    /// You can type it as `/name`.
    pub typed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Always {
    pub path: String,
    pub text: String,
}

/// A part Anvil doesn't use, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unused {
    pub what: String,
    pub why: &'static str,
}

/// The moments a hook can wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
}

/// A command line that runs by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub moment: Moment,
    /// Which tools it's for, as a pattern. None: all.
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: u64,
    /// The plugin's own files it names: its scripts.
    pub scripts: Vec<String>,
    /// Identifies this command line together with the code it can run
    /// (a hash). It changes when any of that does.
    pub fingerprint: String,
}

/// Your answer about a hook or a tool server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Choice {
    /// It may run, as long as its fingerprint is this one.
    Allowed(String),
    Denied,
}

/// What is so about a hook or a tool server right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// You haven't been asked yet.
    New,
    /// You allowed it, and then its command, its settings or a script changed.
    Changed,
    Allowed,
    Denied,
}

impl Skill {
    /// A skill from its file's text. `own` is its name if it doesn't say one.
    pub(crate) fn parse(text: &str, own: &str) -> Self {
        text::skill(text, own)
    }
}

impl Moment {
    const ALL: [Self; 5] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::PreToolUse,
        Self::PostToolUse,
        Self::Stop,
    ];

    /// Its name in a hooks file.
    pub fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
        }
    }
}

/// `"${CLAUDE_PLUGIN_ROOT}/scripts/check.py"`, with or without the quotes.
static IN_PLUGIN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""?\$\{?(?:CLAUDE_)?PLUGIN_ROOT\}?[/\\]?([^"'\s;|&]*)"?"#).ok());

impl Hook {
    /// The command line for people: `python3 scripts/check.py`, without the
    /// variable for the plugin's folder.
    pub fn shown(&self) -> String {
        match &*IN_PLUGIN {
            Some(pattern) => pattern.replace_all(&self.command, "$1").into_owned(),
            None => self.command.clone(),
        }
    }

    /// Whether it waits for this call.
    pub(crate) fn wants(&self, call: &ToolCall) -> bool {
        match call {
            // Other agents call a server's tool mcp__github__create_issue.
            ToolCall::Extra(call) => self.matches(&[&call.name, &format!("mcp__{}", call.name)]),
            call => self.matches(names(call)),
        }
    }

    /// Matchers are written for other tools' names, so each of our tools goes
    /// by several. A plain name matches as a whole; anything else is a pattern.
    fn matches(&self, names: &[&str]) -> bool {
        let Some(matcher) = &self.matcher else {
            return true;
        };
        let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '|' | ' ' | ',');
        if matcher.chars().all(plain) {
            return matcher
                .split(['|', ','])
                .any(|word| names.contains(&word.trim()));
        }
        Regex::new(matcher).is_ok_and(|pattern| names.iter().any(|name| pattern.is_match(name)))
    }

    /// When it runs, as you'd say it: "after each edit".
    pub fn when(&self) -> &'static str {
        let edits = self.matches(EDIT);
        let commands = self.matches(COMMAND);
        let reads = self.matches(READ) || self.matches(LIST) || self.matches(SEARCH);
        match (self.moment, edits, commands, reads) {
            (Moment::SessionStart, ..) => "when a chat starts",
            (Moment::UserPromptSubmit, ..) => "before each message",
            (Moment::Stop, ..) => "when Anvil finishes",
            (Moment::PreToolUse, true, false, false) => "before each edit",
            (Moment::PreToolUse, false, true, false) => "before each command",
            (Moment::PreToolUse, ..) => "before each step",
            (Moment::PostToolUse, true, false, false) => "after each edit",
            (Moment::PostToolUse, false, true, false) => "after each command",
            (Moment::PostToolUse, ..) => "after each step",
        }
    }
}

// The names other agents' tools have, for each of ours.
const EDIT: &[&str] = &["Edit", "Write", "MultiEdit", "apply_patch", "edit"];
const COMMAND: &[&str] = &["Bash", "shell", "run_command"];
const READ: &[&str] = &["Read", "read_file"];
const LIST: &[&str] = &["Glob", "LS", "list_dir"];
const SEARCH: &[&str] = &["Grep", "search"];
const WEB_SEARCH: &[&str] = &["WebSearch", "web_search"];
const WEB_READ: &[&str] = &["WebFetch", "web_read"];

fn names(call: &ToolCall) -> &'static [&'static str] {
    match call {
        ToolCall::Edit { .. } => EDIT,
        ToolCall::RunCommand { .. } => COMMAND,
        ToolCall::ReadFile { .. } => READ,
        ToolCall::ListDir { .. } => LIST,
        ToolCall::Search { .. } => SEARCH,
        ToolCall::Web(WebCall::WebSearch { .. }) => WEB_SEARCH,
        ToolCall::Web(WebCall::WebRead { .. }) => WEB_READ,
        ToolCall::Plugin(PluginCall::AddPlugin { .. }) => &["add_plugin"],
        ToolCall::Plugin(PluginCall::ReadPlugin { .. }) => &["read_plugin"],
        ToolCall::Plugin(PluginCall::ChangePlugin { .. }) => &["change_plugin"],
        ToolCall::Memory(_) => &["remember"],
        ToolCall::Documents(DocumentsCall::SearchDocuments { .. }) => &["search_documents"],
        ToolCall::Documents(DocumentsCall::ReadDocument { .. }) => &["read_document"],
        ToolCall::Reminders(RemindersCall::AddReminder { .. }) => &["add_reminder"],
        ToolCall::Reminders(RemindersCall::ListReminders {}) => &["list_reminders"],
        ToolCall::Reminders(RemindersCall::ChangeReminder { .. }) => &["change_reminder"],
        ToolCall::Flashcards(_) => &["add_flashcards"],
        ToolCall::Delegate(_) => &["Task", "Agent", "delegate"],
        // It has a name of its own, see `wants`.
        ToolCall::Extra(_) => &[],
    }
}

/// A skill's text without the head its file starts with.
pub(crate) fn body(skill: &str) -> &str {
    text::split(skill.trim()).1.trim()
}

/// `text` with every run of spaces and line breaks as one space.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Plugin {
    /// Reads the plugin in `dir`. Something wrong in it is no reason to give
    /// up: `problem` says what, and the rest still counts.
    pub fn read(dir: &Path) -> Self {
        let mut plugin = Self {
            name: String::new(),
            description: String::new(),
            version: None,
            dir: dir.to_path_buf(),
            data: PathBuf::new(),
            origin: Origin::Here,
            skills: Vec::new(),
            commands: Vec::new(),
            hooks: Vec::new(),
            servers: Vec::new(),
            always: None,
            unused: Vec::new(),
            problem: None,
        };
        let manifest = plugin.manifest();
        let text = |key: &str| manifest[key].as_str().map(str::trim).unwrap_or_default();
        let folder = dir.file_name().unwrap_or_default().to_string_lossy();
        plugin.name = [text("name"), &folder]
            .into_iter()
            .find_map(text::slug)
            .unwrap_or_else(|| "plugin".into());
        plugin.description = text("description").to_string();
        plugin.version = Some(text("version").to_string()).filter(|v| !v.is_empty());

        plugin.find_skills(&manifest);
        plugin.find_commands(&manifest);
        plugin.find_hooks(&manifest);
        plugin.find_servers(&manifest);
        plugin.find_always();
        plugin.find_unused(&manifest);
        if plugin.description.is_empty()
            && let Some(skill) = plugin.skills.first().or(plugin.commands.first())
        {
            plugin.description = skill.description.clone();
        }
        plugin.take_fingerprints();
        plugin
    }

    /// Nothing in it that Anvil can use.
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.commands.is_empty()
            && self.hooks.is_empty()
            && self.servers.is_empty()
            && self.always.is_none()
    }

    fn manifest(&mut self) -> Value {
        for path in MANIFESTS {
            let Some(text) = text::read(&self.dir.join(path)) else {
                continue;
            };
            match serde_json::from_str::<Value>(&text) {
                // Another program's plugin.json, with no name, isn't one of ours.
                Ok(value) if value["name"].is_string() => return value,
                Ok(_) => {}
                Err(error) => self.problem = Some(format!("{path} can't be read: {error}")),
            }
        }
        Value::Null
    }

    fn find_skills(&mut self, manifest: &Value) {
        let mut folders = vec![self.dir.join("skills")];
        folders.extend(self.named(&manifest["skills"]));
        let mut found: Vec<PathBuf> = Vec::new();
        for folder in folders {
            if folder.join("SKILL.md").is_file() {
                found.push(folder);
            } else {
                found.extend(text::children(&folder));
            }
        }
        // A plugin that is one skill.
        if found.is_empty() {
            found.push(self.dir.clone());
        }
        for folder in found {
            let file = folder.join("SKILL.md");
            let (Some(path), Some(text)) = (self.relative(&file), text::read(&file)) else {
                continue;
            };
            if self.skills.iter().any(|skill| skill.path == path) {
                continue;
            }
            let own = if folder == self.dir {
                self.name.clone()
            } else {
                folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            let mut skill = text::skill(&text, &own);
            skill.files = files(&folder)
                .iter()
                .filter(|file| !is_manifest(file) && *file != "SKILL.md")
                .filter_map(|file| self.relative(&folder.join(file)))
                .collect();
            skill.path = path;
            self.skills.push(skill);
        }
    }

    fn find_commands(&mut self, manifest: &Value) {
        let mut places = vec![self.dir.join("commands")];
        places.extend(self.named(&manifest["commands"]));
        let mut paths = Vec::new();
        for place in places {
            if place.is_file() {
                paths.push(place);
            } else {
                paths.extend(files(&place).iter().map(|file| place.join(file)));
            }
        }
        for file in paths {
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let (true, Some(path), Some(text)) = (
                file.extension().is_some_and(|ext| ext == "md"),
                self.relative(&file),
                text::read(&file),
            ) else {
                continue;
            };
            if self.commands.iter().all(|command| command.path != path) {
                let mut command = text::skill(&text, &stem);
                // A command goes by its file, whatever it calls itself.
                command.name = stem.into_owned();
                // It's a shortcut for you, not a how-to for the model.
                command.offered = false;
                command.path = path;
                self.commands.push(command);
            }
        }
    }

    fn find_hooks(&mut self, manifest: &Value) {
        let openai = &manifest["extensions"];
        let own = [
            &openai["com.openai.hooks"],
            &openai["com.openai"]["hooks"],
            &manifest["hooks"],
        ]
        .into_iter()
        .find(|value| !value.is_null());
        // Written in the manifest itself, or in the files it names, or in the
        // usual file.
        let mut sources = Vec::new();
        match own {
            Some(Value::Object(_)) => sources.extend(own.cloned()),
            Some(named) => {
                for path in self.named(named) {
                    sources.extend(self.json(&path));
                }
            }
            None => sources.extend(self.json(&self.dir.join("hooks/hooks.json"))),
        }
        for source in sources {
            let events = match &source["hooks"] {
                Value::Object(events) => events,
                _ => match &source {
                    Value::Object(events) => events,
                    _ => continue,
                },
            };
            for (event, groups) in events {
                let Some(moment) = Moment::ALL.into_iter().find(|m| m.name() == event) else {
                    if groups.is_array() {
                        self.skip(event, "Waits for a moment Anvil doesn't have.");
                    }
                    continue;
                };
                for group in groups.as_array().into_iter().flatten() {
                    let matcher = group["matcher"].as_str().map(str::trim);
                    let matcher = matcher.filter(|m| !["", "*"].contains(m));
                    for hook in group["hooks"].as_array().into_iter().flatten() {
                        self.add_hook(moment, matcher, hook);
                    }
                }
            }
        }
    }

    fn add_hook(&mut self, moment: Moment, matcher: Option<&str>, hook: &Value) {
        let name = moment.name();
        let Some(command) = hook["command"]
            .as_str()
            .filter(|_| hook["type"] == "command")
        else {
            return self.skip(name, "Anvil only runs hooks that are commands.");
        };
        if hook["shell"] == "powershell" {
            return self.skip(
                name,
                "Needs PowerShell. Anvil runs commands in its own shell.",
            );
        }
        let mut command = command.to_string();
        for word in hook["args"].as_array().into_iter().flatten() {
            let word = word.as_str().unwrap_or_default();
            // The plugin's folder stays a variable, so no quoting around it.
            if word.contains("PLUGIN_ROOT}") {
                command.push_str(&format!(" \"{word}\""));
            } else if let Ok(word) = shlex::try_quote(word) {
                command.push_str(&format!(" {word}"));
            }
        }
        let scripts = IN_PLUGIN
            .iter()
            .flat_map(|pattern| pattern.captures_iter(&command))
            .filter_map(|found| Some(found.get(1)?.as_str().replace('\\', "/")))
            .filter(|path| !path.is_empty() && self.inside(path).is_some_and(|p| p.is_file()))
            .collect();
        let hook = Hook {
            moment,
            matcher: matcher.map(str::to_string),
            command,
            timeout: hook["timeout"].as_u64().unwrap_or(60).clamp(1, 300),
            scripts,
            fingerprint: String::new(),
        };
        let tool = matches!(moment, Moment::PreToolUse | Moment::PostToolUse);
        let start = moment == Moment::SessionStart;
        // What a plugin's tools are called is only known once they're there.
        let extra = matcher.is_some_and(|matcher| matcher.contains("mcp__"));
        if tool
            && !extra
            && ![EDIT, COMMAND, READ, LIST, SEARCH, WEB_SEARCH, WEB_READ]
                .iter()
                .any(|t| hook.matches(t))
        {
            return self.skip(name, "Waits for a tool Anvil doesn't have.");
        }
        // A chat can start in other ways too ("resume", "compact"): not here.
        if start && !hook.matches(&["startup"]) {
            return;
        }
        if !self.hooks.contains(&hook) {
            self.hooks.push(hook);
        }
    }

    /// AGENTS.md is part of the plugin, unless the folder was made for Claude
    /// Code or Codex: there it's notes for the people who work on the plugin.
    fn find_always(&mut self) {
        let path = "AGENTS.md";
        let Some(text) = text::read(&self.dir.join(path)).filter(|t| !t.trim().is_empty()) else {
            return;
        };
        if MANIFESTS[1..].iter().any(|m| self.dir.join(m).is_file()) {
            return self.skip(path, "Notes for the people who work on this plugin.");
        }
        self.always = Some(Always {
            path: path.into(),
            text: text.trim().to_string(),
        });
    }

    fn find_unused(&mut self, manifest: &Value) {
        const HELPERS: &str = "Helpers that run side by side. Anvil runs one at a time.";
        const OTHER_APP: &str = "Made for another app's window.";
        for (path, key, why) in [
            ("agents/", "agents", HELPERS),
            (".lsp.json", "lspServers", "Needs a language server."),
            ("output-styles/", "outputStyles", OTHER_APP),
            ("themes/", "themes", OTHER_APP),
            ("workflows/", "workflows", HELPERS),
            ("monitors/", "monitors", "Programs that keep running."),
        ] {
            if self.dir.join(path).exists() || !manifest[key].is_null() {
                self.skip(path, why);
            }
        }
    }

    fn skip(&mut self, what: &str, why: &'static str) {
        let what = what.to_string();
        if !self.unused.iter().any(|unused| unused.what == what) {
            self.unused.push(Unused { what, why });
        }
    }

    fn json(&mut self, path: &Path) -> Option<Value> {
        let text = text::read(path)?;
        match serde_json::from_str(&text) {
            Ok(value) => Some(value),
            Err(error) => {
                let shown = self.relative(path).unwrap_or_default();
                self.problem = Some(format!("{shown} can't be read: {error}"));
                None
            }
        }
    }

    /// The places a manifest names: one path, or a list of them.
    fn named(&self, value: &Value) -> Vec<PathBuf> {
        let one = value.as_str().into_iter();
        let several = value.as_array().into_iter().flatten();
        one.chain(several.filter_map(Value::as_str))
            .filter_map(|path| self.inside(path))
            .collect()
    }

    /// `path` in the plugin's folder, if that's where it leads.
    pub fn inside(&self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        let stays = |part| matches!(part, Component::Normal(_) | Component::CurDir);
        if !path.components().all(stays) {
            return None;
        }
        let full: PathBuf = self.dir.components().chain(path.components()).collect();
        let real = full.canonicalize().ok()?;
        real.starts_with(self.dir.canonicalize().ok()?)
            .then_some(full)
    }

    /// `path` as the plugin writes it: "scripts/check.py".
    fn relative(&self, path: &Path) -> Option<String> {
        let path = path.strip_prefix(&self.dir).ok()?;
        Some(path.to_string_lossy().replace('\\', "/"))
    }

    /// Every file in it, sorted, as "scripts/check.py".
    pub fn files(&self) -> Vec<String> {
        files(&self.dir)
    }

    /// How a hook is remembered: the same words, the same hook.
    pub fn key(&self, hook: &Hook) -> String {
        let matcher = hook.matcher.as_deref().unwrap_or("*");
        let (moment, command) = (hook.moment.name(), &hook.command);
        format!("{} {moment} {matcher} {command}", self.name)
    }

    /// What `choice` means for a hook or a server with this fingerprint now.
    pub fn standing(fingerprint: &str, choice: Option<&Choice>) -> Standing {
        match choice {
            None => Standing::New,
            Some(Choice::Denied) => Standing::Denied,
            Some(Choice::Allowed(print)) if print == fingerprint => Standing::Allowed,
            Some(Choice::Allowed(_)) => Standing::Changed,
        }
    }

    /// Fills in the fingerprint of every hook and server from what's on disk
    /// now.
    pub(crate) fn take_fingerprints(&mut self) {
        if self.hooks.is_empty() && self.servers.is_empty() {
            return;
        }
        // A script can start or load any other file here, so all of them
        // count, except texts and settings: changing a how-to shouldn't ask.
        let mut code = Sha256::new();
        for file in files(&self.dir) {
            let named = self.hooks.iter().any(|hook| hook.scripts.contains(&file));
            if named || runs(&file) {
                part(&mut code, file.as_bytes());
                part(
                    &mut code,
                    &fs::read(self.dir.join(&file)).unwrap_or_default(),
                );
            }
        }
        let code = code.finalize();
        self.print_servers(&code);
        for hook in &mut self.hooks {
            let mut hash = Sha256::new();
            part(&mut hash, &code);
            part(&mut hash, hook.moment.name().as_bytes());
            part(&mut hash, hook.matcher.as_deref().unwrap_or("*").as_bytes());
            part(&mut hash, hook.command.as_bytes());
            let print = hash.finalize();
            hook.fingerprint = print.iter().map(|byte| format!("{byte:02x}")).collect();
        }
    }

    /// Roughly how many tokens it adds to every message: the standing
    /// instructions, and one line for each skill the model can pick.
    pub fn tokens(&self) -> usize {
        let always = self.always.as_ref().map_or(0, |always| always.text.len());
        let offered = self.skills.iter().filter(|skill| skill.offered);
        let lines: usize = offered.map(|skill| run::offer(self, skill).len()).sum();
        (always + lines).div_ceil(4)
    }
}

/// One piece of what is hashed. Its length goes first, so "ab" + "c" isn't
/// the same as "a" + "bc".
fn part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn is_manifest(path: &str) -> bool {
    MANIFESTS.contains(&path)
}

/// A file a hook could run, as opposed to a text or the plugin's settings.
fn runs(path: &str) -> bool {
    let settings = is_manifest(path)
        || [".mcp.json", "mcp.json"].contains(&path)
        || path.starts_with("hooks/") && path.ends_with(".json");
    let name = path.rsplit('/').next().unwrap_or(path);
    !settings && !path.ends_with(".md") && !name.starts_with("LICENSE")
}

/// Every file below `dir`, sorted, with `/`. Links are left out: they can
/// lead anywhere. So are git's own files, and Python's copies of its scripts.
pub(crate) fn files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let (Ok(kind), path) = (entry.file_type(), entry.path()) else {
                continue;
            };
            let name = entry.file_name();
            if kind.is_dir() && name != ".git" && name != "__pycache__" {
                folders.push(path);
            } else if kind.is_file()
                && let Ok(path) = path.strip_prefix(dir)
            {
                found.push(path.to_string_lossy().replace('\\', "/"));
            }
            if found.len() > MAX_FILES {
                return found;
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests;
