//! Plugins on the phone, as on a computer (anvil-agent's plugins): their
//! skills, the commands you type as `/name`, what they add to every message,
//! and the tools of their servers on the web. They're kept in the app's
//! folder, in `plugins`. Hooks and the tool servers that are programs start
//! programs, which iOS lets no app do: those parts are left out, and the
//! Plugins screen says so.
//!
//! Your answers about their sites are kept in `plugin-choices.json`, as the
//! desktop keeps them in its settings, and their keys in the keychain.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anvil_agent::{
    Choice, HookRequest, Origin, Plugin, Store, Wants, catalog, lift_keys, look_in_folder,
    registry, servers_in,
};
use anvil_mcp::Connection;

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
    /// The sites its tools come from: "https://mcp.deepwiki.com/mcp".
    #[uniffi(default = [])]
    pub sites: Vec<String>,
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

/// Removes a plugin, its keys, and your answers about it.
#[uniffi::export]
pub fn remove_plugin(folder: String, name: String) -> Result<(), MobileError> {
    store(&folder).remove(&name).map_err(failed)?;
    let mut kept = choices(&folder);
    kept.retain(|key, _| key.split_once(' ').is_none_or(|(plugin, _)| plugin != name));
    keep(&folder, &kept);
    Ok(())
}

/// A tool server on the web that Anvil suggests, or that the MCP Registry
/// has, as on a computer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerSuggestion {
    /// What `add_server` takes; also its plugin's name.
    pub id: String,
    pub name: String,
    /// What it's for, in a sentence.
    pub about: String,
    /// Something worth knowing before you add it.
    pub note: Option<String>,
    /// Something to ask once it's on.
    pub example: String,
    /// Its own page, with the details.
    pub page: String,
    pub keys: Vec<ServerKey>,
    /// It's on the phone already.
    pub added: bool,
    /// Where its tools come from: "https://mcp.deepwiki.com/mcp".
    #[uniffi(default = "")]
    pub address: String,
    /// Who published it, for one from the registry: "github.com/brave".
    #[uniffi(default = None)]
    pub by: Option<String>,
    /// Its settings, for one from the registry: `add_found_server` takes
    /// them back.
    #[uniffi(default = "")]
    pub settings: String,
}

/// A key a tool server takes.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerKey {
    /// What `add_server`'s keys go by: "GITHUB_TOKEN".
    pub name: String,
    pub label: String,
    /// Where you get one, and what to do there.
    pub link: String,
    pub how: String,
    /// It works without, with less.
    pub optional: bool,
    /// Hidden as you type it.
    pub secret: bool,
}

/// What a search of the MCP Registry found.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FoundServers {
    /// Those on the web: the phone can use them. The closest first.
    pub servers: Vec<ServerSuggestion>,
    /// How many more it found that need a computer: programs, Docker.
    pub other: u32,
}

/// The tool servers Anvil suggests that are on the web: those the phone can
/// use. Those that are programs need a computer.
#[uniffi::export]
pub fn suggested_servers(folder: String) -> Vec<ServerSuggestion> {
    let store = store(&folder);
    catalog::entries()
        .into_iter()
        .filter(|entry| entry.command().is_none())
        .map(|entry| suggestion(&store, entry, None))
        .collect()
}

/// Searches the MCP Registry for `text`, as the desktop does: its servers
/// on the web. It reaches the registry (registry.modelcontextprotocol.io).
#[uniffi::export]
pub fn search_servers(folder: String, text: String) -> Result<FoundServers, MobileError> {
    let found = crate::runtime()?
        .block_on(registry::search(text.trim(), None))
        .map_err(|why| {
            MobileError::Failed(format!("The MCP Registry can't be searched: {why}."))
        })?;
    let store = store(&folder);
    let (web, programs): (Vec<_>, Vec<_>) = found
        .listed
        .into_iter()
        .partition(|listed| listed.entry.command().is_none());
    Ok(FoundServers {
        servers: web
            .into_iter()
            .map(|listed| suggestion(&store, listed.entry, Some(listed.by)))
            .collect(),
        other: u32::try_from(found.cannot + programs.len()).unwrap_or(u32::MAX),
    })
}

fn suggestion(store: &Store, entry: catalog::Entry, by: Option<String>) -> ServerSuggestion {
    ServerSuggestion {
        added: store.has(&entry.id),
        keys: entry
            .keys
            .iter()
            .map(|key| ServerKey {
                name: key.name.clone(),
                label: key.label.clone(),
                link: key.link.clone(),
                how: key.how.clone(),
                optional: key.optional,
                secret: key.secret,
            })
            .collect(),
        address: entry.server["url"].as_str().unwrap_or_default().to_owned(),
        // Those Anvil suggests are found by `id` again.
        settings: if by.is_some() {
            entry.server.to_string()
        } else {
            String::new()
        },
        by,
        id: entry.id,
        name: entry.name,
        about: entry.about,
        note: entry.note,
        example: entry.example,
        page: entry.page,
    }
}

/// Adds the suggested server `id` as a plugin, with your `keys` (by name)
/// kept in the keychain. You saw where it goes and said add: it doesn't ask
/// again before it connects.
#[uniffi::export]
pub fn add_server(
    folder: String,
    id: String,
    keys: HashMap<String, String>,
) -> Result<PluginInfo, MobileError> {
    let entry = catalog::entries()
        .into_iter()
        .find(|entry| entry.id == id && entry.command().is_none())
        .ok_or_else(|| MobileError::Failed(format!("There's no tool server called {id}.")))?;
    set_up(&folder, &entry, keys)
}

/// Adds a server the registry search found, as `add_server` adds one Anvil
/// suggests.
#[uniffi::export]
pub fn add_found_server(
    folder: String,
    server: ServerSuggestion,
    keys: HashMap<String, String>,
) -> Result<PluginInfo, MobileError> {
    let settings = serde_json::from_str(&server.settings)
        .map_err(|_| MobileError::Failed(format!("{}'s settings can't be read.", server.name)))?;
    let entry = catalog::Entry {
        id: server.id,
        name: server.name,
        about: server.about,
        needs: None,
        keys: server
            .keys
            .into_iter()
            .map(|key| catalog::Key {
                name: key.name,
                label: key.label,
                link: key.link,
                how: key.how,
                optional: key.optional,
                secret: key.secret,
            })
            .collect(),
        folders: None,
        tools: None,
        tokens: None,
        note: server.note,
        example: server.example,
        page: server.page,
        server: settings,
    };
    set_up(&folder, &entry, keys)
}

/// Makes `entry`'s plugin, its keys in the keychain, allowed to connect.
fn set_up(
    folder: &str,
    entry: &catalog::Entry,
    keys: HashMap<String, String>,
) -> Result<PluginInfo, MobileError> {
    let keys: BTreeMap<String, String> = keys
        .into_iter()
        .map(|(name, key)| (name, key.trim().to_owned()))
        .filter(|(_, key)| !key.is_empty())
        .collect();
    if let Some(key) = entry.missing(&keys).first() {
        return Err(MobileError::Failed(format!(
            "{} needs your {}.",
            entry.name,
            key.label.to_lowercase()
        )));
    }
    let spec = entry
        .spec(&entry.id, &[], &keys)
        .map_err(MobileError::Failed)?;
    if !matches!(spec.connection, Connection::Http { .. }) {
        return Err(MobileError::Failed(format!(
            "{} is a program, which iOS lets no app start.",
            entry.name
        )));
    }
    let plugin = store(folder)
        .set_up(&entry.id, &entry.about, &[spec], &keys)
        .map_err(failed)?;
    let mut kept = choices(folder);
    for server in &plugin.servers {
        let choice = Choice::Allowed(server.fingerprint.clone());
        kept.insert(plugin.server_key(server), choice);
    }
    keep(folder, &kept);
    Ok(info(&plugin))
}

/// Adds the tool servers in what you pasted (an address, or the settings a
/// server's page gives), as the desktop's "Connect a tool server…": those on
/// the web; programs need a computer. `name` is the plugin's; empty, the
/// first server's. The keys in it go to the keychain, and you saw where it
/// goes: it doesn't ask again before it connects.
#[uniffi::export]
pub fn connect_server(
    folder: String,
    name: String,
    pasted: String,
) -> Result<PluginInfo, MobileError> {
    let (web, programs): (Vec<_>, Vec<_>) = servers_in(&pasted)
        .map_err(failed)?
        .into_iter()
        .partition(|server| matches!(server.connection, Connection::Http { .. }));
    if web.is_empty() {
        let what = if programs.is_empty() {
            "There's no tool server in that."
        } else {
            "That server is a program, which iOS lets no app start."
        };
        return Err(MobileError::Failed(format!(
            "{what} One on the web has an address, like https://mcp.deepwiki.com/mcp."
        )));
    }
    let lifted = lift_keys(web);
    let name = match name.trim() {
        "" => lifted.servers[0].name.clone(),
        name => name.to_owned(),
    };
    let plugin = store(&folder)
        .set_up(&name, &lifted.about(), &lifted.servers, &lifted.keys)
        .map_err(failed)?;
    let mut kept = choices(&folder);
    for server in &plugin.servers {
        let choice = Choice::Allowed(server.fingerprint.clone());
        kept.insert(plugin.server_key(server), choice);
    }
    keep(&folder, &kept);
    Ok(info(&plugin))
}

/// A plugin's site asks to give the model its tools, the first time (or
/// since it changed): `ask` says yes or no, and the answer is kept. Hooks
/// and programs aren't for a phone: no.
pub(crate) fn allow(
    folder: Option<&str>,
    request: &HookRequest,
    ask: impl FnOnce(String, String) -> bool,
) -> bool {
    if request.wants != Wants::Site {
        return false;
    }
    let yes = ask(
        "Connect to this site?".into(),
        format!(
            "{} gives the model tools from {}. What the model sends them goes there.",
            request.plugin, request.command
        ),
    );
    if let Some(folder) = folder {
        let mut kept = choices(folder);
        let choice = if yes {
            Choice::Allowed(request.fingerprint.clone())
        } else {
            Choice::Denied
        };
        kept.insert(request.key.clone(), choice);
        keep(folder, &kept);
    }
    yes
}

fn choices_file(folder: &str) -> PathBuf {
    Path::new(folder).join("plugin-choices.json")
}

/// Your answers about plugins' sites, by `HookRequest::key`.
fn choices(folder: &str) -> BTreeMap<String, Choice> {
    std::fs::read_to_string(choices_file(folder))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Keeps your answers. If they can't be written, the next run asks again.
fn keep(folder: &str, choices: &BTreeMap<String, Choice>) {
    if let Ok(text) = serde_json::to_string_pretty(choices) {
        let _ = std::fs::write(choices_file(folder), text);
    }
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
            plugin.servers.retain(on_the_web);
            plugin
        })
        .collect();
    (plugins, choices(&on.folder), on.adding.then_some(store))
}

/// A tool server the phone can reach: a site, not a program.
fn on_the_web(server: &anvil_agent::ToolServer) -> bool {
    matches!(server.spec.connection, Connection::Http { .. })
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
    for server in plugin.servers.iter().filter(|server| !on_the_web(server)) {
        unused.push(format!(
            "Its tool server {}: it's a program, which iOS lets no app start.",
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
        sites: plugin
            .servers
            .iter()
            .filter(|server| on_the_web(server))
            .map(|server| server.spec.connection.shown())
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
    fn a_suggested_server_on_the_web_is_added_and_kept_allowed() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().to_string_lossy().into_owned();
        let suggested = suggested_servers(folder.clone());
        let ids: Vec<&str> = suggested.iter().map(|s| s.id.as_str()).collect();
        // Only sites: the programs need a computer.
        assert!(
            ids.contains(&"deepwiki") && ids.contains(&"github"),
            "{ids:?}"
        );
        assert!(
            !ids.contains(&"time") && !ids.contains(&"filesystem"),
            "{ids:?}"
        );
        let github = suggested.iter().find(|s| s.id == "github").unwrap();
        assert!(!github.keys[0].optional);
        let refused = add_server(folder.clone(), "github".into(), HashMap::new());
        assert!(
            matches!(&refused, Err(MobileError::Failed(why)) if why.contains("token")),
            "{refused:?}"
        );

        let added = add_server(folder.clone(), "deepwiki".into(), HashMap::new()).unwrap();
        assert_eq!(added.sites, ["https://mcp.deepwiki.com/mcp"]);
        assert!(added.unused.is_empty(), "{:?}", added.unused);
        assert!(
            suggested_servers(folder.clone())
                .iter()
                .any(|s| s.id == "deepwiki" && s.added)
        );
        let on = PluginsOn {
            folder: folder.clone(),
            names: vec!["deepwiki".into()],
            adding: false,
        };
        let (plugins, choices, _) = chosen(Some(&on));
        let server = &plugins[0].servers[0];
        // It won't ask before it connects: you said add.
        assert_eq!(
            choices.get(&plugins[0].server_key(server)),
            Some(&Choice::Allowed(server.fingerprint.clone()))
        );
        remove_plugin(folder.clone(), "deepwiki".into()).unwrap();
        assert!(choices_of(&folder).is_empty());
    }

    fn choices_of(folder: &str) -> BTreeMap<String, Choice> {
        choices(folder)
    }

    #[test]
    fn a_plugin_s_site_is_used_and_its_program_is_not() {
        let (home, from) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(
            from.path().join("plugin.json"),
            r#"{"name": "two-servers", "description": "Tools."}"#,
        )
        .unwrap();
        std::fs::write(
            from.path().join(".mcp.json"),
            r#"{"mcpServers": {
                "docs": {"type": "http", "url": "https://docs.example.com/mcp"},
                "clock": {"command": "uvx", "args": ["mcp-server-time"]}
            }}"#,
        )
        .unwrap();
        let folder = home.path().to_string_lossy().into_owned();
        install_plugins(folder.clone(), from.path().to_string_lossy().into()).unwrap();
        let info = &plugins(folder.clone())[0];
        assert_eq!(info.sites, ["https://docs.example.com/mcp"]);
        assert!(
            info.unused.iter().any(|why| why.contains("clock")),
            "{:?}",
            info.unused
        );
        let on = PluginsOn {
            folder: folder.clone(),
            names: vec!["two-servers".into()],
            adding: false,
        };
        let (plugins, choices, _) = chosen(Some(&on));
        let names: Vec<&str> = plugins[0]
            .servers
            .iter()
            .map(|s| s.spec.name.as_str())
            .collect();
        assert_eq!(names, ["docs"]);
        assert!(choices.is_empty());

        // It asks before it connects, and keeps the answer.
        let server = &plugins[0].servers[0];
        let request = HookRequest {
            plugin: "two-servers".into(),
            key: plugins[0].server_key(server),
            fingerprint: server.fingerprint.clone(),
            when: "when a task starts".into(),
            command: "https://docs.example.com/mcp".into(),
            script: None,
            changed: false,
            wants: Wants::Site,
            given: Vec::new(),
        };
        let mut asked = Vec::new();
        assert!(allow(Some(&folder), &request, |question, detail| {
            asked.push(format!("{question} {detail}"));
            true
        }));
        assert!(asked[0].starts_with("Connect to this site?"), "{asked:?}");
        assert!(
            asked[0].contains("https://docs.example.com/mcp"),
            "{asked:?}"
        );
        let (_, choices, _) = chosen(Some(&on));
        assert_eq!(
            choices.get(&request.key),
            Some(&Choice::Allowed(server.fingerprint.clone()))
        );
        // A program or a hook: no, without asking.
        let program = HookRequest {
            wants: Wants::Server,
            ..request
        };
        assert!(!allow(Some(&folder), &program, |_, _| panic!("asked")));
    }

    #[test]
    fn a_server_from_the_registry_is_added_from_what_the_search_gave() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().to_string_lossy().into_owned();
        let listed = registry::listed(&serde_json::json!({
            "name": "com.example/docs-mcp",
            "title": "Example docs",
            "description": "Reads the example docs.",
            "remotes": [{"type": "streamable-http", "url": "https://docs.example.com/mcp"}]
        }))
        .unwrap();
        let found = suggestion(&store(&folder), listed.entry, Some(listed.by));
        assert_eq!(found.address, "https://docs.example.com/mcp");
        assert_eq!(found.by.as_deref(), Some("example.com"));
        let added = add_found_server(folder.clone(), found, HashMap::new()).unwrap();
        assert_eq!(added.sites, ["https://docs.example.com/mcp"]);
        // Anvil's own suggestions are found by id, without settings.
        let deepwiki = suggested_servers(folder.clone());
        assert!(
            deepwiki
                .iter()
                .all(|s| s.settings.is_empty() && s.by.is_none())
        );
        // Settings that start a program aren't for a phone.
        let mut program = deepwiki[0].clone();
        program.id = "clock".into();
        program.keys.clear();
        program.settings = r#"{"command": "uvx", "args": ["mcp-server-time"]}"#.into();
        let refused = add_found_server(folder, program, HashMap::new());
        assert!(
            matches!(&refused, Err(MobileError::Failed(why)) if why.contains("program")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_pasted_address_is_connected_and_a_program_is_not() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().to_string_lossy().into_owned();
        let refused = connect_server(folder.clone(), String::new(), "uvx mcp-server-time".into());
        assert!(
            matches!(&refused, Err(MobileError::Failed(why)) if why.contains("program")),
            "{refused:?}"
        );
        let added = connect_server(
            folder.clone(),
            "Docs".into(),
            r#"{"type": "http", "url": "https://docs.example.com/mcp"}"#.into(),
        )
        .unwrap();
        assert_eq!(added.name, "docs");
        assert_eq!(added.sites, ["https://docs.example.com/mcp"]);
        let plugin = &store(&folder).list()[0];
        let server = &plugin.servers[0];
        assert_eq!(
            choices(&folder).get(&plugin.server_key(server)),
            Some(&Choice::Allowed(server.fingerprint.clone()))
        );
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
