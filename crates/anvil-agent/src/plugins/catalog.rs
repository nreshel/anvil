//! Tool servers worth suggesting: a short list that comes with Anvil.
//!
//! Each one says what it's for, what it needs (a program like `npx`, a key,
//! some folders) and how it starts. Setting one up makes a plugin with its
//! `.mcp.json`, like pasting its settings does, but the keys go to the
//! system's key store ([`super::keys`]) and the file only names them.
//!
//! The list is `catalog.json`, next to this file: one more server is one more
//! block there, and nothing else. `only` names the systems it runs on, if not
//! all: `macos`, `windows`, `linux`. Things Anvil does by itself aren't in it:
//! searching the web, reading a page, the project's files, git.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anvil_mcp::{Connection, ServerSpec, config};
use serde::Deserialize;
use serde_json::{Value, json};

use super::fit::Load;

/// What stands for the folders you chose, in a command's arguments.
pub(super) const FOLDERS: &str = "<folders>";

/// A tool server you can set up from the list.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Entry {
    /// Short and plain: the plugin's name, unless you give another.
    pub id: String,
    pub name: String,
    /// What it's for, in a sentence.
    pub about: String,
    /// The program that starts it. None: it's a website.
    #[serde(default)]
    pub needs: Option<Needs>,
    #[serde(default)]
    pub keys: Vec<Key>,
    /// It works in folders you choose: what to ask.
    #[serde(default)]
    pub folders: Option<String>,
    /// How many tools it has, by its own page, and about how many tokens of
    /// every prompt they take: a rough guess. Trying it tells for sure.
    #[serde(default)]
    pub tools: Option<usize>,
    #[serde(default)]
    pub tokens: Option<usize>,
    /// The tools that are on at first on a phone, whose models take longer to
    /// read them all. Empty: every one.
    #[serde(default)]
    pub phone: Vec<String>,
    /// Something worth knowing before you add it.
    #[serde(default)]
    pub note: Option<String>,
    /// Something to ask once it's on.
    pub example: String,
    /// Its own page, with the details.
    pub page: String,
    /// Its settings, as in a `.mcp.json`. `${NAME}` is one of its keys;
    /// `<folders>` in its arguments, the folders you chose.
    pub server: Value,
}

/// A key it needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Key {
    /// The place in its settings: `${GITHUB_TOKEN}`.
    pub name: String,
    pub label: String,
    /// Where you get one.
    pub link: String,
    /// What to do there.
    pub how: String,
    /// It works without, with less.
    #[serde(default)]
    pub optional: bool,
    /// Hidden as you type it. Off for a setting that isn't a secret, like a
    /// region. Kept in the key store either way.
    #[serde(default = "secret")]
    pub secret: bool,
}

fn secret() -> bool {
    true
}

/// Whether `program` is on this computer, found the way a server's command
/// is. Asks your shell, so it takes a moment: not on the window's thread.
pub fn found(program: &str) -> bool {
    anvil_mcp::find_program(program).is_some()
}

/// A program that starts tool servers, which has to be installed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Needs {
    /// Comes with Node.js.
    Npx,
    /// Comes with uv, for servers written in Python.
    Uvx,
}

impl Needs {
    /// Its command.
    pub fn program(self) -> &'static str {
        match self {
            Self::Npx => "npx",
            Self::Uvx => "uvx",
        }
    }

    /// Whether it's installed, found the way a server's command is. Asks
    /// your shell, so it takes a moment: not on the window's thread.
    pub fn installed(self) -> bool {
        found(self.program())
    }

    /// What you install to get it.
    pub fn comes_with(self) -> &'static str {
        match self {
            Self::Npx => "Node.js",
            Self::Uvx => "uv",
        }
    }

    /// Where to read how to install it.
    pub fn site(self) -> &'static str {
        match self {
            Self::Npx => "https://nodejs.org/en/download",
            Self::Uvx => "https://docs.astral.sh/uv/getting-started/installation/",
        }
    }

    /// The usual command that installs it on this system: Homebrew on a Mac,
    /// winget on Windows. None where there's no one way.
    pub fn install(self) -> Option<&'static str> {
        let mac = cfg!(target_os = "macos");
        let windows = cfg!(windows);
        match self {
            Self::Npx if mac => Some("brew install node"),
            Self::Npx if windows => Some("winget install OpenJS.NodeJS.LTS"),
            Self::Uvx if mac => Some("brew install uv"),
            Self::Uvx if windows => Some("winget install --id=astral-sh.uv -e"),
            Self::Uvx => Some("curl -LsSf https://astral.sh/uv/install.sh | sh"),
            Self::Npx => None,
        }
    }
}

/// One in the file, and where it runs.
#[derive(Deserialize)]
struct Listed {
    /// The systems it runs on, by Rust's names for them. Empty: all.
    #[serde(default)]
    only: Vec<String>,
    #[serde(flatten)]
    entry: Entry,
}

/// Those that run on this system.
pub fn entries() -> Vec<Entry> {
    on(std::env::consts::OS)
}

/// Those that run on `system`.
fn on(system: &str) -> Vec<Entry> {
    listed()
        .into_iter()
        .filter(|listed| listed.only.is_empty() || listed.only.iter().any(|os| os == system))
        .map(|listed| listed.entry)
        // One that has to know Anvil, only in a build it knows.
        .filter(|entry| entry.address().is_none_or(anvil_mcp::lets_anvil_in))
        .collect()
}

/// The whole list.
fn listed() -> Vec<Listed> {
    #[derive(Deserialize)]
    struct File {
        servers: Vec<Listed>,
    }
    match serde_json::from_str::<File>(include_str!("catalog.json")) {
        Ok(file) => file.servers,
        // The tests read it, so this doesn't happen.
        Err(error) => {
            tracing::error!(%error, "the list of tool servers can't be read");
            Vec::new()
        }
    }
}

impl Entry {
    /// Its settings, named `name`, with the folders you chose in them. A key
    /// it can do without is left out when `keys` has no value for it; the
    /// others stay as `${NAME}`, filled in when it starts.
    pub fn spec(
        &self,
        name: &str,
        folders: &[PathBuf],
        keys: &BTreeMap<String, String>,
    ) -> Result<ServerSpec, String> {
        let (servers, problems) = config::parse(&json!({ "mcpServers": { name: self.server } }));
        let Some(mut spec) = servers.into_iter().next() else {
            let why = problems.into_iter().next().unwrap_or_default();
            return Err(format!("its settings can't be used: {why}"));
        };
        let left_out: Vec<String> = self
            .keys
            .iter()
            .filter(|key| key.optional && keys.get(&key.name).is_none_or(|v| v.trim().is_empty()))
            .map(|key| format!("${{{}", key.name))
            .collect();
        let used = |value: &String| left_out.iter().all(|place| !value.contains(place.as_str()));
        match &mut spec.connection {
            Connection::Command { args, env, .. } => {
                let shown = folders.iter().map(|folder| folder.display().to_string());
                let shown: Vec<String> = shown.collect();
                *args = std::mem::take(args)
                    .into_iter()
                    .flat_map(|arg| {
                        if arg == FOLDERS {
                            shown.clone()
                        } else {
                            vec![arg]
                        }
                    })
                    .collect();
                env.retain(|_, value| used(value));
            }
            Connection::Http { headers, .. } => headers.retain(|_, value| used(value)),
        }
        Ok(spec)
    }

    /// The program it starts. None: it's on the web.
    pub fn command(&self) -> Option<&str> {
        self.server["command"].as_str()
    }

    fn address(&self) -> Option<&str> {
        self.server["url"].as_str()
    }

    /// You need an account there, and sign in to it.
    pub fn signs_in(&self) -> bool {
        self.address().is_some_and(anvil_mcp::wants_sign_in)
    }

    /// About how many tools it has and what they take, before it's tried.
    /// None: its page doesn't say.
    pub fn load(&self) -> Option<Load> {
        // What a tool takes on average, when the list doesn't say.
        const TOOL: usize = 170;
        let tools = self.tools?;
        Some(Load {
            tools,
            tokens: self.tokens.unwrap_or(tools * TOOL),
        })
    }

    /// The keys it can't do without that `keys` has no value for.
    pub fn missing<'a>(&'a self, keys: &BTreeMap<String, String>) -> Vec<&'a Key> {
        let given = |key: &&Key| keys.get(&key.name).is_some_and(|v| !v.trim().is_empty());
        self.keys
            .iter()
            .filter(|key| !key.optional && !given(key))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Places Anvil fills in itself: the plugin's own folders.
    const OWN: [&str; 5] = [
        "PLUGIN_ROOT",
        "PLUGIN_DATA",
        "CLAUDE_PLUGIN_ROOT",
        "CLAUDE_PLUGIN_DATA",
        "CLAUDE_PROJECT_DIR",
    ];

    #[test]
    fn every_entry_is_complete_and_can_be_set_up() {
        let all = listed();
        assert!(all.len() >= 5, "{}", all.len());
        let mut ids = Vec::new();
        for Listed { only, entry } in &all {
            let id = &entry.id;
            for system in only {
                let known = ["macos", "windows", "linux"].contains(&system.as_str());
                assert!(known, "{id}: {system}");
            }
            assert_eq!(super::super::slug(id).as_deref(), Some(id.as_str()));
            assert!(!ids.contains(id), "{id} twice");
            ids.push(id.clone());
            for text in [&entry.name, &entry.about, &entry.example] {
                assert!(!text.trim().is_empty(), "{id}");
            }
            let links = entry.keys.iter().map(|key| &key.link);
            for link in links.chain([&entry.page]) {
                assert!(link.starts_with("https://"), "{id}: {link}");
            }
            let folders = [PathBuf::from("/a b"), PathBuf::from("/c")];
            let keys = entry.keys.iter().map(|k| (k.name.clone(), "k".to_string()));
            let spec = entry.spec(id, &folders, &keys.collect()).unwrap();
            assert_eq!(&spec.name, id);
            // A program for each one that starts one; a website for the others.
            let program = matches!(spec.connection, Connection::Command { .. });
            assert_eq!(program, entry.needs.is_some(), "{id}");
            if let Connection::Command { command, args, .. } = &spec.connection {
                assert_eq!(Some(command.as_str()), entry.needs.map(Needs::program));
                assert_eq!(
                    args.iter().any(|arg| arg == "/a b"),
                    entry.folders.is_some()
                );
                assert!(!args.iter().any(|arg| arg == FOLDERS), "{id}");
            }
            // Every place is one of its keys or one Anvil fills in, and
            // every key has its place.
            let places = spec.connection.places();
            for place in &places {
                let key = entry.keys.iter().any(|key| &key.name == place);
                assert!(key || OWN.contains(&place.as_str()), "{id}: {place}");
            }
            for key in &entry.keys {
                assert!(places.contains(&key.name), "{id}: {}", key.name);
            }
        }
    }

    #[test]
    fn a_server_is_only_suggested_where_it_runs() {
        let has = |system: &str, id: &str| on(system).iter().any(|entry| entry.id == id);
        assert!(has("macos", "apple-calendar"));
        assert!(!has("windows", "apple-calendar"));
        assert!(!has("linux", "apple-calendar"));
        for system in ["macos", "windows", "linux"] {
            assert!(has(system, "caldav"), "{system}");
        }
    }

    /// This build has no client ID, or it has: the list goes by that.
    #[test]
    fn a_service_that_has_to_know_anvil_is_only_suggested_if_it_does() {
        let all = listed();
        let google = all.iter().find(|one| one.entry.id == "google-calendar");
        let google = &google.unwrap().entry;
        assert!(google.signs_in());
        let known = anvil_mcp::lets_anvil_in(google.address().unwrap());
        let suggested = |system| on(system).iter().any(|entry| entry.id == google.id);
        assert_eq!(suggested("windows"), known);
        // An iPhone's build takes its own.
        assert_eq!(suggested("ios"), known);
        assert!(all.iter().filter(|one| one.entry.signs_in()).count() == 1);
    }

    #[tokio::test]
    #[ignore = "uses the network"]
    async fn googles_calendar_has_the_tools_the_list_says() {
        let all = listed();
        let google = all.iter().find(|one| one.entry.id == "google-calendar");
        let google = &google.unwrap().entry;
        let mut spec = google.spec("google", &[], &BTreeMap::new()).unwrap();
        // It lists them to anyone, but Anvil asks you to sign in first.
        // Not at the same address written another way.
        let Connection::Http { url, .. } = &mut spec.connection else {
            panic!("it's on the web");
        };
        *url = url.replace(".com/", ".com:443/");
        let nobody: anvil_mcp::Keeper = std::sync::Arc::new(anvil_mcp::InMemory::default());
        let folder = std::env::temp_dir();
        let tools = super::super::servers::tools_of("google", &spec.connection, &folder, &nobody);
        let tools = tools.await.unwrap();
        for name in &google.phone {
            assert!(tools.iter().any(|tool| tool.name == *name), "{name}");
        }
        let load: Load = tools.iter().collect();
        println!("{} tools, about {} tokens", load.tools, load.tokens);
        assert_eq!(Some(load.tools), google.tools);
        assert!(load.tokens.abs_diff(google.tokens.unwrap()) < 500);
    }

    #[test]
    fn a_key_it_can_do_without_is_left_out_when_not_given() {
        let all = entries();
        let context7 = all.iter().find(|e| e.id == "context7").unwrap();
        let headers = |keys: &[(&str, &str)]| {
            let keys = keys.iter().map(|(n, v)| (n.to_string(), v.to_string()));
            match context7
                .spec("docs", &[], &keys.collect())
                .unwrap()
                .connection
            {
                Connection::Http { headers, .. } => headers,
                Connection::Command { .. } => panic!("it's a website"),
            }
        };
        assert!(headers(&[]).is_empty());
        assert!(headers(&[("CONTEXT7_API_KEY", " ")]).is_empty());
        let given = headers(&[("CONTEXT7_API_KEY", "abc")]);
        // The key itself stays out of the settings.
        assert_eq!(given["Authorization"], "Bearer ${CONTEXT7_API_KEY}");
        assert!(context7.missing(&BTreeMap::new()).is_empty());

        let github = all.iter().find(|e| e.id == "github").unwrap();
        assert_eq!(github.missing(&BTreeMap::new())[0].name, "GITHUB_TOKEN");
        let token = BTreeMap::from([("GITHUB_TOKEN".to_string(), "t".to_string())]);
        assert!(github.missing(&token).is_empty());
    }

    #[test]
    fn each_program_says_how_to_get_it() {
        for needs in [Needs::Npx, Needs::Uvx] {
            assert!(needs.site().starts_with("https://"));
            assert!(!needs.comes_with().is_empty());
        }
        if cfg!(target_os = "macos") {
            assert_eq!(Needs::Uvx.install(), Some("brew install uv"));
        }
    }
}
