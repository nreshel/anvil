//! Plugins on the phone, as on a computer (anvil-agent's plugins): their
//! skills, the commands you type as `/name`, and what they add to every
//! message. They're kept in the app's folder, in `plugins`. Hooks and tool
//! servers start programs, which iOS lets no app do: those parts are left
//! out, and the Plugins screen says so.

use std::collections::BTreeMap;
use std::path::Path;

use anvil_agent::{Origin, Plugin, Store, look_in_folder};

use crate::{MobileError, failed};

/// A plugin, as the Plugins screen shows it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginInfo {
    /// Also how you turn it on.
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    /// Its skills: how-tos the model picks for itself.
    pub skills: Vec<String>,
    /// What you can type, as `/name`.
    pub commands: Vec<PluginCommand>,
    /// It adds its own text to every message.
    pub always: bool,
    /// Its parts the phone can't use, and why.
    pub unused: Vec<String>,
    /// Why something in it can't be read, if so.
    pub problem: Option<String>,
    /// Where it came from: "Made here", or the folder's name.
    pub origin: String,
}

/// Something you type, like `/quiz lifetimes`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginCommand {
    pub plugin: String,
    pub name: String,
    /// What you can type after it, e.g. "[topic]".
    pub hint: String,
    pub description: String,
}

/// The plugins a reply or a piece of work uses.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct PluginsOn {
    /// The app's folder: they're kept in `plugins` in it.
    pub folder: String,
    /// The ones that are on, by name.
    pub names: Vec<String>,
    /// The model may make one, when you say yes.
    pub adding: bool,
}

fn store(folder: &str) -> Store {
    Store::at(Path::new(folder))
}

/// Every plugin on the phone, by name.
#[uniffi::export]
pub fn plugins(folder: String) -> Vec<PluginInfo> {
    let mut all: Vec<PluginInfo> = store(&folder).list().iter().map(info).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// Copies the plugins in `from` (a plugin's folder, or one with several in
/// it) to the phone: their names.
#[uniffi::export]
pub fn install_plugins(folder: String, from: String) -> Result<Vec<String>, MobileError> {
    let found = look_in_folder(Path::new(&from)).map_err(failed)?;
    if found.plugins.is_empty() {
        return Err(MobileError::Failed(
            "There's no plugin in that folder: no plugin.json, skills, commands or AGENTS.md."
                .into(),
        ));
    }
    let store = store(&folder);
    let mut names = Vec::new();
    for plugin in &found.plugins {
        names.push(store.install(plugin).map_err(failed)?.name);
    }
    Ok(names)
}

/// Makes a plugin of your own with one skill: what it's for, and what the
/// model should do when it's used.
#[uniffi::export]
pub fn make_plugin(
    folder: String,
    name: String,
    description: String,
    instructions: String,
) -> Result<PluginInfo, MobileError> {
    let made = store(&folder)
        .add(&name, description.trim(), &instructions)
        .map_err(failed)?;
    Ok(info(&made))
}

#[uniffi::export]
pub fn remove_plugin(folder: String, name: String) -> Result<(), MobileError> {
    store(&folder).remove(&name).map_err(failed)
}

/// The plugins that are on, without what the phone can't run, and the store
/// for one the model makes.
pub(crate) fn chosen(
    on: Option<&PluginsOn>,
) -> (
    Vec<Plugin>,
    BTreeMap<String, anvil_agent::Choice>,
    Option<Store>,
) {
    let Some(on) = on else {
        return (Vec::new(), BTreeMap::new(), None);
    };
    let store = store(&on.folder);
    let plugins = store
        .list()
        .into_iter()
        .filter(|plugin| on.names.contains(&plugin.name))
        .map(|mut plugin| {
            plugin.hooks.clear();
            plugin.servers.clear();
            plugin
        })
        .collect();
    (plugins, BTreeMap::new(), on.adding.then_some(store))
}

fn info(plugin: &Plugin) -> PluginInfo {
    let commands = plugin
        .commands
        .iter()
        .chain(&plugin.skills)
        .filter(|command| command.typed)
        .map(|command| PluginCommand {
            plugin: plugin.name.clone(),
            name: command.name.clone(),
            hint: command.hint.clone(),
            description: command.description.clone(),
        })
        .collect();
    let mut unused: Vec<String> = plugin
        .unused
        .iter()
        .map(|unused| format!("{}: {}", unused.what, unused.why))
        .collect();
    match plugin.hooks.len() {
        0 => {}
        1 => unused.push("Its hook: it runs a command, which iOS lets no app do.".into()),
        hooks => unused.push(format!(
            "Its {hooks} hooks: they run commands, which iOS lets no app do."
        )),
    }
    for server in &plugin.servers {
        unused.push(format!(
            "Its tool server {}: on a computer for now.",
            server.spec.name
        ));
    }
    PluginInfo {
        name: plugin.name.clone(),
        description: plugin.description.clone(),
        version: plugin.version.clone(),
        skills: plugin
            .skills
            .iter()
            .filter(|skill| skill.offered)
            .map(|skill| skill.name.clone())
            .collect(),
        commands,
        always: plugin.always.is_some(),
        unused,
        problem: plugin.problem.clone(),
        origin: match &plugin.origin {
            Origin::Here => "Made here".into(),
            Origin::Folder { path } => path.file_name().map_or_else(
                || "A folder".into(),
                |name| name.to_string_lossy().into_owned(),
            ),
            Origin::Git { address, .. } => address.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_plugin(at: &Path) {
        let skill = at.join("skills/spanish");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            at.join("plugin.json"),
            r#"{"name": "spanish-practice", "description": "Practise Spanish."}"#,
        )
        .unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: spanish\ndescription: Answer in simple Spanish.\n---\n\nAnswer in Spanish.\n",
        )
        .unwrap();
        let commands = at.join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(
            commands.join("quiz.md"),
            "---\ndescription: Asks you five words.\nargument-hint: [topic]\n---\n\nAsk five Spanish words about $ARGUMENTS.\n",
        )
        .unwrap();
        std::fs::create_dir_all(at.join("hooks")).unwrap();
        std::fs::write(
            at.join("hooks/hooks.json"),
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo done"}]}]}}"#,
        )
        .unwrap();
    }

    #[test]
    fn a_plugin_from_a_folder_is_installed_listed_and_removed() {
        let (home, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        a_plugin(from.path());
        let folder = home.path().to_string_lossy().into_owned();
        let names = install_plugins(folder.clone(), from.path().to_string_lossy().into()).unwrap();
        assert_eq!(names, ["spanish-practice"]);
        let all = plugins(folder.clone());
        let plugin = &all[0];
        assert_eq!(plugin.description, "Practise Spanish.");
        assert_eq!(plugin.skills, ["spanish"]);
        let quiz = plugin.commands.iter().find(|c| c.name == "quiz").unwrap();
        assert_eq!(quiz.hint, "[topic]");
        assert!(
            plugin.unused.iter().any(|why| why.contains("hook")),
            "{:?}",
            plugin.unused
        );
        // Not twice.
        assert!(install_plugins(folder.clone(), from.path().to_string_lossy().into()).is_err());
        remove_plugin(folder.clone(), "spanish-practice".into()).unwrap();
        assert!(plugins(folder).is_empty());
    }

    #[test]
    fn an_empty_folder_says_so() {
        let (home, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = home.path().to_string_lossy().into_owned();
        assert!(install_plugins(folder, from.path().to_string_lossy().into()).is_err());
    }

    #[test]
    fn a_plugin_you_make_has_its_skill_and_is_used_without_its_hooks() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().to_string_lossy().into_owned();
        let made = make_plugin(
            folder.clone(),
            "Packing lists".into(),
            "Makes a packing list for a trip.".into(),
            "Ask where and how long, then list by category.".into(),
        )
        .unwrap();
        assert_eq!(made.name, "packing-lists");
        assert_eq!(made.skills, ["packing-lists"]);
        assert_eq!(made.origin, "Made here");

        let from = tempfile::tempdir().unwrap();
        a_plugin(from.path());
        install_plugins(folder.clone(), from.path().to_string_lossy().into()).unwrap();
        let on = PluginsOn {
            folder,
            names: vec!["spanish-practice".into()],
            adding: false,
        };
        let (plugins, _, store) = chosen(Some(&on));
        assert_eq!(plugins.len(), 1);
        assert!(plugins[0].hooks.is_empty());
        assert!(store.is_none());
        assert!(chosen(None).0.is_empty());
    }
}
