//! Changing a plugin one part at a time: what the model wrote and you agreed
//! to.
//!
//! A part is a skill, a command, the standing instructions, or a tool server
//! from the suggested ones. [`Store::plan`] works out what a change comes to,
//! for you to look at; [`Store::change`] carries it out if that's still so.
//!
//! Only texts and `.mcp.json` are ever written here: no hooks, no scripts, and
//! no command lines but the suggested servers' own. A server still asks you
//! before it starts or connects.

use std::collections::BTreeMap;
use std::fs;

use anvil_mcp::ServerSpec;
use anvil_tools::{PluginCall, PluginChange, PluginPart, ToolCall, changes};
use serde_json::{Value, json};

use super::catalog::{self, Entry};
use super::store::{ABOUT, Result, failed};
use super::{Plugin, PluginError, Skill, Store, body, run, text};

/// The settings file of tool servers.
const SERVERS: &str = ".mcp.json";
/// The standing instructions.
const ALWAYS: &str = "AGENTS.md";
const EVERY_MESSAGE: &str = "the instructions for every message";
/// Characters of a plugin's texts the model is shown at once.
const SHOWN: usize = 12_000;

/// A change to one part, as the model asked for it.
pub(crate) struct Change<'a> {
    plugin: &'a str,
    part: PluginPart,
    // None: not given, which is how the model leaves something as it is.
    name: Option<&'a str>,
    description: Option<&'a str>,
    text: Option<&'a str>,
}

impl<'a> Change<'a> {
    /// The one `call` asks for, if it does.
    pub(crate) fn of(call: &'a ToolCall) -> Option<Self> {
        let ToolCall::Plugin(PluginCall::ChangePlugin {
            plugin,
            part,
            name,
            description,
            text,
            ..
        }) = call
        else {
            return None;
        };
        let given = |text: &'a String| Some(text.trim()).filter(|text| !text.is_empty());
        Some(Self {
            plugin,
            part: *part,
            name: given(name),
            description: given(description),
            text: given(text),
        })
    }

    pub(crate) fn plugin(&self) -> &str {
        self.plugin
    }
}

/// What a change comes to.
#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) change: PluginChange,
    /// The one file it writes, in the plugin's folder, and all of its text.
    path: String,
    file: String,
}

/// The suggested servers a chat can set up: nothing to type, choose or sign
/// in to first.
/// The others are set up under Plugins, which asks for their keys and folders.
fn simple(entry: &Entry) -> bool {
    // A phone can't start a program.
    let runs = entry.command().is_none() || !cfg!(target_os = "ios");
    runs && !entry.signs_in()
        && entry.folders.is_none()
        && entry.missing(&BTreeMap::new()).is_empty()
}

/// Those servers by name, for the model: "deepwiki, time".
pub(crate) fn servers() -> String {
    let entries = catalog::entries();
    let names = entries.iter().filter(|entry| simple(entry));
    names.map(|e| e.id.as_str()).collect::<Vec<_>>().join(", ")
}

fn no<T>(why: impl Into<String>) -> Result<T> {
    Err(PluginError::Part(why.into()))
}

impl Store {
    /// The names of the installed plugins.
    pub(crate) fn names(&self) -> Vec<String> {
        self.list().into_iter().map(|plugin| plugin.name).collect()
    }

    /// Every plugin with the names of its parts, in one line for the model.
    pub(crate) fn overview(&self) -> String {
        const MOST: usize = 2000;
        let all = self.list();
        let mut told = Vec::new();
        let mut length = 0;
        for plugin in &all {
            let line = format!("{} ({})", plugin.name, parts(plugin).join(", "));
            length += line.chars().count();
            if length > MOST {
                told.push(format!("and {} more", all.len() - told.len()));
                break;
            }
            told.push(line);
        }
        told.join("; ")
    }

    /// A plugin's parts with their texts, for the model. `name`: only that
    /// skill or command.
    pub(crate) fn describe(&self, plugin: &str, name: Option<&str>) -> Result<String> {
        let plugin = self.known(plugin)?;
        let mut found = Vec::new();
        for (kind, list) in [("Skill ", &plugin.skills), ("Command /", &plugin.commands)] {
            for skill in list {
                if name.is_none_or(|name| goes_by(skill, name)) {
                    let words = plugin.text_of(skill).unwrap_or_default();
                    let description = &skill.description;
                    let title = format!("{kind}{}", skill.name);
                    found.push((title, format!("Description: {description}\n\n{words}")));
                }
            }
        }
        if let Some(name) = name
            && found.is_empty()
        {
            let there = parts(&plugin).join(", ");
            return no(format!("{} has no {name}. It has: {there}.", plugin.name));
        }
        if name.is_none() {
            if let Some(always) = &plugin.always {
                found.push(("For every message (always)".into(), always.text.clone()));
            }
            for server in &plugin.servers {
                let shown = server.spec.connection.shown();
                found.push((format!("Server {}", server.spec.name), shown));
            }
            for hook in &plugin.hooks {
                let runs = format!("Runs {}. You can't change it.", hook.shown());
                found.push((format!("Hook, {}", hook.when()), runs));
            }
        }
        let mut told = format!("The plugin {}: {}\n", plugin.name, plugin.description);
        let length: usize = found.iter().map(|(_, text)| text.chars().count()).sum();
        if length > SHOWN && found.len() > 1 {
            told.push_str(
                "\nToo long to show at once. Its parts, to read one at a time by name:\n",
            );
            for (title, text) in found {
                told.push_str(&format!("- {title}: {} characters\n", text.chars().count()));
            }
        } else {
            for (title, text) in found {
                told.push_str(&format!("\n## {title}\n{}\n", text.trim()));
            }
        }
        Ok(told)
    }

    /// What the part `change` is about says now. None: it isn't there, or has
    /// no text.
    pub(crate) fn text_now(&self, change: &Change<'_>) -> Option<String> {
        let plugin = self.known(change.plugin).ok()?;
        let list = match change.part {
            PluginPart::Skill => &plugin.skills,
            PluginPart::Command => &plugin.commands,
            PluginPart::Always => return plugin.always.map(|always| always.text),
            PluginPart::Server => return None,
        };
        let skill = list
            .iter()
            .find(|s| goes_by(s, change.name.unwrap_or_default()))?;
        let words = plugin.text_of(skill)?;
        Some(format!("Description: {}\n\n{words}", skill.description))
    }

    /// What `change` comes to, or why it can't be done. Changes nothing.
    pub(crate) fn plan(&self, change: &Change<'_>) -> Result<Plan> {
        let plugin = self.known(change.plugin)?;
        match change.part {
            PluginPart::Skill | PluginPart::Command => skill(&plugin, change),
            PluginPart::Always => always(&plugin, change),
            PluginPart::Server => server(&plugin, change),
        }
    }

    /// Carries a change out, if it's still the one you agreed to.
    pub(crate) fn change(&self, change: &Change<'_>, agreed: &PluginChange) -> Result<Plugin> {
        let plan = self.plan(change)?;
        if plan.change != *agreed {
            return no(format!(
                "{} was changed in the meantime. Look at it again with read_plugin.",
                change.plugin
            ));
        }
        let plugin = self.known(change.plugin)?;
        let path = plugin.dir.join(&plan.path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(failed("make", parent))?;
        }
        fs::write(&path, plan.file).map_err(failed("write", &path))?;
        Ok(self.read(&plugin.name))
    }

    fn known(&self, name: &str) -> Result<Plugin> {
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        if self.has(&slug) {
            return Ok(self.read(&slug));
        }
        no(match self.names().join(", ").as_str() {
            "" => {
                format!("There's no plugin {slug}, and no other. Make it first, with add_plugin.")
            }
            names => format!(
                "There's no plugin {slug}. Anvil has: {names}. Make a new one with add_plugin."
            ),
        })
    }
}

/// A plugin's parts by name: "skill japanese-tutor", "command /quiz".
pub(crate) fn parts(plugin: &Plugin) -> Vec<String> {
    let skills = plugin.skills.iter().map(|s| format!("skill {}", s.name));
    let commands = plugin.commands.iter();
    let commands = commands.map(|c| format!("command /{}", c.name));
    let servers = plugin.servers.iter();
    let servers = servers.map(|s| format!("server {}", s.spec.name));
    let always = plugin.always.iter().map(|_| "always".to_string());
    skills
        .chain(commands)
        .chain(always)
        .chain(servers)
        .collect()
}

/// The parts `asked` names in so many words that `plugin` doesn't have: a
/// `/command`, a suggested server, or, if the plugin is `new`, something to do
/// always. In one that
/// was there, "always ask first" is more likely about a part it has.
pub(crate) fn missing(asked: &str, plugin: &Plugin, new: bool) -> Vec<String> {
    const EVERY: &[&str] = &[
        "always",
        "every message",
        "every answer",
        "every reply",
        "each message",
    ];
    let mut missing = Vec::new();
    for word in asked.split_whitespace() {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '/');
        // Not a path: "/home/me", "and/or".
        let Some(name) = word.strip_prefix('/').filter(|name| !name.contains('/')) else {
            continue;
        };
        let mut typed = plugin.commands.iter().chain(&plugin.skills);
        let part = format!("the command /{}", name.to_lowercase());
        if !name.is_empty() && !typed.any(|s| goes_by(s, name)) && !missing.contains(&part) {
            missing.push(part);
        }
    }
    let asked = asked.to_lowercase();
    let words: Vec<&str> = asked.split(|c: char| !c.is_alphanumeric()).collect();
    for entry in catalog::entries().iter().filter(|entry| simple(entry)) {
        let id = entry.id.as_str();
        // "time" and "memory" are words of their own.
        let named = !["time", "memory"].contains(&id) && words.contains(&id);
        if named && plugin.servers.iter().all(|s| s.spec.name != id) {
            let name = &entry.name;
            missing.push(format!(
                "the tools of {name} (the part \"server\", name \"{id}\")"
            ));
        }
    }
    if new && plugin.always.is_none() && EVERY.iter().any(|word| asked.contains(word)) {
        missing.push(format!("{EVERY_MESSAGE} (the part \"always\")"));
    }
    missing
}

fn goes_by(skill: &Skill, name: &str) -> bool {
    let name = name.trim().trim_start_matches('/');
    skill.name.eq_ignore_ascii_case(name) || text::slug(name).as_deref() == Some(&skill.name)
}

impl Plugin {
    /// A skill's or command's file, whole.
    fn file_of(&self, skill: &Skill) -> Option<String> {
        text::read(&self.inside(&skill.path)?)
    }

    fn text_of(&self, skill: &Skill) -> Option<String> {
        Some(body(&self.file_of(skill)?).to_string())
    }
}

fn skill(plugin: &Plugin, change: &Change<'_>) -> Result<Plan> {
    let command = change.part == PluginPart::Command;
    let (kind, slash, list, others) = if command {
        ("command", "/", &plugin.commands, &plugin.skills)
    } else {
        ("skill", "", &plugin.skills, &plugin.commands)
    };
    let Some(name) = change.name else {
        return no(format!("Give the {kind}'s name."));
    };
    let description = change.description.map(super::one_line);
    let words = change.text.map(|text| body(text).to_string());
    let words = words.filter(|words| !words.is_empty());
    for (what, text, most) in [
        ("description", description.as_ref(), ABOUT),
        ("text", words.as_ref(), run::SKILL),
    ] {
        if text.is_some_and(|text| text.chars().count() > most) {
            return Err(PluginError::TooLong(what, most));
        }
    }

    if let Some(there) = list.iter().find(|skill| goes_by(skill, name)) {
        let Some(old) = plugin.file_of(there) else {
            return no(format!("The {kind} {} can't be read.", there.name));
        };
        let was = body(&old).to_string();
        // Copied, with another description: small models do that, and say the
        // text is changed.
        if words.as_ref() == Some(&was) {
            return no(format!(
                "Not changed: the text you sent is word for word what the {kind} {} says \
                 already. Write it again with what the user asked for done in it. Or leave text \
                 empty, if only the description should change.",
                there.name
            ));
        }
        let words = words.unwrap_or_else(|| was.clone());
        let about = description.as_ref().unwrap_or(&there.description);
        let before = format!("{}\n\n{was}", there.description);
        let shown = changes(&before, &format!("{about}\n\n{words}"));
        if shown.is_empty() {
            return no(format!("The {kind} {} says that already.", there.name));
        }
        return Ok(Plan {
            change: PluginChange {
                what: format!("the {kind} {slash}{}", there.name),
                new: false,
                shown,
            },
            path: there.path.clone(),
            file: replaced(&old, description.as_deref(), &words),
        });
    }

    let name = text::slug(name.trim().trim_start_matches('/')).ok_or(PluginError::Name)?;
    let (Some(description), Some(words)) = (description, words) else {
        return no(format!(
            "{} has no {kind} {name} yet. A new one needs a description and a text.",
            plugin.name
        ));
    };
    // Both are typed as /name.
    if others.iter().any(|other| goes_by(other, &name)) {
        let other = if command { "skill" } else { "command" };
        return no(format!(
            "{} has a {other} called {name}, which the user types as /{name}. Change that, or \
             pick another name.",
            plugin.name
        ));
    }
    let (path, head) = if command {
        (format!("commands/{name}.md"), String::new())
    } else {
        // The folder itself is the skill: with others in it, it no longer is.
        if plugin.skills.iter().any(|skill| skill.path == "SKILL.md") {
            return no(format!(
                "{} is a single skill, which can't hold another. Make a new plugin for it.",
                plugin.name
            ));
        }
        (format!("skills/{name}/SKILL.md"), format!("name: {name}\n"))
    };
    if plugin.dir.join(&path).exists() {
        return no(format!("{path} is taken in {}.", plugin.name));
    }
    Ok(Plan {
        change: PluginChange {
            what: format!("the {kind} {slash}{name}"),
            new: true,
            shown: format!("{description}\n\n{words}"),
        },
        path,
        file: format!("---\n{head}description: {description}\n---\n\n{words}\n"),
    })
}

/// A skill's file with a new text, and a new description if there is one. The
/// rest of its head stays: who may use it, what you type after it.
fn replaced(old: &str, description: Option<&str>, words: &str) -> String {
    let head = old
        .strip_prefix("---\n")
        .and_then(|rest| Some(&rest[..rest.find("\n---")?]));
    let mut lines: Vec<String> = Vec::new();
    let mut dropping = false;
    for line in head.into_iter().flat_map(str::lines) {
        // An indented line belongs to the one above.
        if !line.starts_with([' ', '\t']) {
            let key = line.split(':').next().unwrap_or_default().trim();
            // The two together are what's shown as its description.
            dropping = description.is_some() && ["description", "when_to_use"].contains(&key);
        }
        if !dropping {
            lines.push(line.to_string());
        }
    }
    lines.extend(description.map(|text| format!("description: {text}")));
    if lines.is_empty() {
        return format!("{words}\n");
    }
    format!("---\n{}\n---\n\n{words}\n", lines.join("\n"))
}

fn always(plugin: &Plugin, change: &Change<'_>) -> Result<Plan> {
    let Some(words) = change.text.map(str::trim) else {
        return no("Give the text of the instructions.");
    };
    if words.chars().count() > run::ALWAYS {
        return Err(PluginError::TooLong("text", run::ALWAYS));
    }
    // Made for another program: Anvil doesn't use this file of it.
    let other = &super::MANIFESTS[1..];
    if other.iter().any(|path| plugin.dir.join(path).is_file()) {
        return no(format!(
            "{} was made for another program, so it can't have these. Make a new plugin for them.",
            plugin.name
        ));
    }
    let was = plugin.always.as_ref().map(|always| always.text.as_str());
    let shown = match was {
        Some(was) => changes(was, words),
        None => words.to_string(),
    };
    if shown.is_empty() {
        return no("The instructions say that already.");
    }
    Ok(Plan {
        change: PluginChange {
            what: EVERY_MESSAGE.into(),
            new: was.is_none(),
            shown,
        },
        path: ALWAYS.into(),
        file: format!("{words}\n"),
    })
}

fn server(plugin: &Plugin, change: &Change<'_>) -> Result<Plan> {
    let name = change.name.map(|name| name.trim().to_lowercase());
    let entries = catalog::entries();
    let entry = entries.iter().find(|entry| {
        let name = name.as_deref();
        name == Some(&entry.id) || name == Some(&entry.name.to_lowercase())
    });
    let Some(entry) = entry else {
        return no(format!("Name one of these servers: {}.", servers()));
    };
    if !simple(entry) {
        return no(format!(
            "{} needs something from the user first, like a key or a program. They set it up \
             themselves: under Plugins, among the suggested tools.",
            entry.name
        ));
    }
    let id = &entry.id;
    if plugin.servers.iter().any(|server| server.spec.name == *id) {
        return no(format!("{} has {id} already.", plugin.name));
    }
    let spec = entry
        .spec(id, &[], &BTreeMap::new())
        .map_err(PluginError::Part)?;
    // The other servers in the file stay as they're written.
    let file = plugin.dir.join(SERVERS);
    let mut settings = if file.exists() {
        let read = text::read(&file).and_then(|text| serde_json::from_str(&text).ok());
        read.unwrap_or(Value::Null)
    } else {
        json!({ "mcpServers": {} })
    };
    let Some(list) = settings["mcpServers"].as_object_mut() else {
        return no(format!(
            "The {SERVERS} of {} is written in a way Anvil can't add to.",
            plugin.name
        ));
    };
    let own = ServerSpec::to_json(std::slice::from_ref(&spec));
    list.insert(id.clone(), own["mcpServers"][id].clone());
    let does = if entry.command().is_some() {
        "Starts"
    } else {
        "Connects to"
    };
    let settings = serde_json::to_string_pretty(&settings).unwrap_or_default();
    Ok(Plan {
        change: PluginChange {
            what: format!("the tools of {}", entry.name),
            new: true,
            shown: format!(
                "{}\n\n{does}: {}\n\nAnvil asks you again before it's first used.",
                entry.about,
                spec.connection.shown()
            ),
        },
        path: SERVERS.into(),
        file: settings + "\n",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change<'a>(
        part: PluginPart,
        name: &'a str,
        description: &'a str,
        text: &'a str,
    ) -> Change<'a> {
        let given = |text: &'a str| Some(text).filter(|text| !text.is_empty());
        Change {
            plugin: "tutor",
            part,
            name: given(name),
            description: given(description),
            text: given(text),
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::at(home.path());
        store.add("tutor", "Teaches.", "Teach five words.").unwrap();
        (home, store)
    }

    fn apply(store: &Store, change: &Change<'_>) -> Plugin {
        let plan = store.plan(change).unwrap();
        store.change(change, &plan.change).unwrap()
    }

    fn refused(store: &Store, change: &Change<'_>) -> String {
        store.plan(change).unwrap_err().to_string()
    }

    #[test]
    fn a_change_shows_what_differs_and_keeps_the_rest_of_the_head() {
        let (_home, store) = store();
        let dir = store.read("tutor").dir;
        fs::create_dir_all(dir.join("commands")).unwrap();
        let file = dir.join("commands/quiz.md");
        let old = "---\nargument-hint: [topic]\ndescription: >\n  Asks\n  things.\nmodel: x\n---\n\nAsk.\nWait.\n";
        fs::write(&file, old).unwrap();

        // Only the text.
        let text = change(PluginPart::Command, "/Quiz", "", "Ask.\nThen wait.");
        let plan = store.plan(&text).unwrap();
        assert_eq!(plan.change.what, "the command /quiz");
        assert!(!plan.change.new);
        assert_eq!(plan.change.shown, " \n Ask.\n-Wait.\n+Then wait.");
        // Looking changes nothing.
        assert_eq!(fs::read_to_string(&file).unwrap(), old);
        apply(&store, &text);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            old.replace("Wait.", "Then wait.")
        );
        let same = change(PluginPart::Command, "quiz", "New.", "Ask.\nThen wait.");
        assert!(refused(&store, &same).contains("word for word"));
        let same = change(PluginPart::Command, "quiz", "Asks things.", "");
        assert!(refused(&store, &same).contains("says that already"));

        // Only the description, all of its lines.
        let plugin = apply(&store, &change(PluginPart::Command, "quiz", "Quizzes.", ""));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "---\nargument-hint: [topic]\nmodel: x\ndescription: Quizzes.\n---\n\nAsk.\nThen wait.\n"
        );
        assert_eq!(plugin.commands[0].hint, "[topic]");
    }

    #[test]
    fn what_you_agreed_to_is_what_is_done() {
        let (_home, store) = store();
        let text = change(PluginPart::Skill, "tutor", "", "Teach two words.");
        let agreed = store.plan(&text).unwrap().change;
        let plugin = store.read("tutor");
        let file = plugin.dir.join(&plugin.skills[0].path);
        fs::write(&file, "Mine now.").unwrap();
        let error = store.change(&text, &agreed).unwrap_err().to_string();
        assert!(error.contains("in the meantime"), "{error}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "Mine now.");
    }

    #[test]
    fn a_part_that_cannot_be_is_refused_and_says_why() {
        let (_home, store) = store();
        use PluginPart::{Always, Command, Server, Skill};
        for (part, name, description, text, why) in [
            (Skill, "", "x", "x", "Give the skill's name"),
            (Skill, "new", "", "x", "needs a description and a text"),
            // Typed as /tutor already.
            (Command, "tutor", "x", "x", "a skill called tutor"),
            (Always, "", "", "", "Give the text"),
            (Server, "", "", "", "Name one of these servers"),
            (Server, "rm -rf /", "", "", "Name one of these servers"),
            // A key, and folders: not for the chat to choose.
            (Server, "github", "", "", "under Plugins"),
            (Server, "filesystem", "", "", "under Plugins"),
        ] {
            let error = refused(&store, &change(part, name, description, text));
            assert!(error.contains(why), "{name}: {error}");
        }
        let long = "x".repeat(run::SKILL + 1);
        let error = refused(&store, &change(Skill, "tutor", "", &long));
        assert!(error.contains("too long"), "{error}");
        // A name is never a path.
        let away = change(Command, "../../away", "x", "x");
        assert_eq!(store.plan(&away).unwrap().path, "commands/away.md");
    }

    #[test]
    fn a_plugin_made_another_way_is_not_broken_by_it() {
        let (home, store) = store();
        // One skill, which is the folder itself.
        let dir = home.path().join("plugins/whole");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "Do it.").unwrap();
        let mut more = change(PluginPart::Skill, "more", "x", "x");
        more.plugin = "whole";
        assert!(refused(&store, &more).contains("can't hold another"));
        // Its own text can be changed.
        more.name = Some("whole");
        more.text = Some("Do it well.");
        assert_eq!(store.plan(&more).unwrap().path, "SKILL.md");

        // Made for Claude Code: its AGENTS.md isn't the plugin's.
        let dir = home.path().join("plugins/other/.claude-plugin");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plugin.json"), r#"{"name": "other"}"#).unwrap();
        let mut always = change(PluginPart::Always, "", "", "Be brief.");
        always.plugin = "other";
        assert!(refused(&store, &always).contains("made for another program"));
    }

    #[test]
    fn a_server_joins_the_ones_there_and_none_is_lost() {
        let (_home, store) = store();
        let file = store.read("tutor").dir.join(SERVERS);
        let own = r#"{"mcpServers": {"mine": {"command": "mine", "args": ["${KEY}"]}}}"#;
        fs::write(&file, own).unwrap();
        let before = store.read("tutor").servers[0].fingerprint.clone();
        let add = change(PluginPart::Server, "DeepWiki", "", "");
        let shown = store.plan(&add).unwrap().change.shown;
        assert!(shown.contains("Connects to: https://mcp.deepwiki.com/mcp"));
        let plugin = apply(&store, &add);
        let names: Vec<_> = plugin.servers.iter().map(|s| &s.spec.name).collect();
        assert_eq!(names, ["mine", "deepwiki"]);
        // The one you allowed is still the same one.
        assert_eq!(plugin.servers[0].fingerprint, before);
        assert!(refused(&store, &add).contains("already"));
        // Settings that can't be read aren't written over.
        fs::write(&file, "{ oops").unwrap();
        assert!(refused(&store, &add).contains("can't add to"));
    }

    #[test]
    fn what_was_asked_for_and_is_not_there_is_named() {
        let (_home, store) = store();
        let asked = "A tutor with a /quiz command (and /tutor), and/or \"/Words\", like /usr/bin. \
                     Always greet me.";
        let plugin = store.read("tutor");
        let missing = |plugin: &Plugin| super::missing(asked, plugin, true).join("; ");
        assert_eq!(
            missing(&plugin),
            "the command /quiz; the command /words; the instructions for every message (the \
             part \"always\")"
        );
        for (part, name) in [
            (PluginPart::Command, "quiz"),
            (PluginPart::Command, "words"),
            (PluginPart::Always, "always"),
        ] {
            apply(&store, &change(part, name, "x", "x"));
        }
        assert_eq!(missing(&store.read("tutor")), "");
        assert!(super::missing("Teach me five words", &plugin, true).is_empty());
        assert!(super::missing("Always ask first", &plugin, false).is_empty());
        let asked = "It saves time: put DeepWiki's tools in";
        assert_eq!(
            super::missing(asked, &plugin, false),
            ["the tools of DeepWiki (the part \"server\", name \"deepwiki\")"]
        );
    }

    #[test]
    fn a_long_plugin_is_read_a_part_at_a_time() {
        let (_home, store) = store();
        let long = "word ".repeat(2000);
        for name in ["one", "two"] {
            apply(&store, &change(PluginPart::Skill, name, "Long.", &long));
        }
        let all = store.describe("tutor", None).unwrap();
        assert!(all.contains("- Skill one:") && !all.contains("word word"));
        let one = store.describe("tutor", Some("one")).unwrap();
        assert!(one.contains("word word") && !one.contains("Skill two"));
        let none = store.describe("tutor", Some("three")).unwrap_err();
        assert!(none.to_string().contains("skill two"), "{none}");
        assert_eq!(
            store.overview(),
            "tutor (skill one, skill tutor, skill two)"
        );
    }
}
