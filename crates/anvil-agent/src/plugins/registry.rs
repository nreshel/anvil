//! Servers from the MCP Registry, turned into entries like the ones in
//! `catalog.json`, so the same setup walks you through them: what to
//! install, their keys and folders, and a try.
//!
//! A registry entry (its `server.json`) says how to start a server: a package
//! to run (from npm with npx, from PyPI with uvx, or others Anvil can't run
//! yet), or an address on the web. Its arguments, environment variables and
//! headers say which values you have to give, and which of them are secret.

use serde_json::{Map, Value, json};

use super::catalog::{Entry, FOLDERS, Key, Needs};
use super::text;

pub use anvil_mcp::registry::ADDRESS;

/// A server from the registry that Anvil can set up.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    /// Its name there: "io.github.brave/brave-search-mcp-server".
    pub name: String,
    /// Who published it, as the registry checked: "github.com/brave".
    pub by: String,
    pub entry: Entry,
}

/// What a search found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// The closest first.
    pub listed: Vec<Listed>,
    /// How many more it found that Anvil can't set up, like those that run
    /// in Docker.
    pub cannot: usize,
    /// Where to go on from, if there may be more.
    pub next: Option<String>,
}

/// Searches the registry for `text`, from `after` on (a [`Found::next`]).
///
/// The registry's search only looks at names, so "github" finds everything
/// a GitHub account published: those stay out unless the rest of the name,
/// the title or the description is about it too. It reads on until it has a
/// few, five pages at most.
pub async fn search(text: &str, after: Option<String>) -> Result<Found, String> {
    const ENOUGH: usize = 12;
    const PAGES: usize = 5;
    let mut found = Found::default();
    let mut after = after;
    for _ in 0..PAGES {
        let page = anvil_mcp::registry::search(text, after.as_deref(), 100).await;
        let page = page.map_err(|error| error.to_string())?;
        found.add(text, &page.servers);
        after = page.next;
        if after.is_none() || found.listed.len() >= ENOUGH {
            break;
        }
    }
    found.next = after;
    found.listed.sort_by_key(|listed| closeness(text, listed));
    Ok(found)
}

impl Found {
    /// Takes in the ones of `servers` that are about `text`.
    fn add(&mut self, text: &str, servers: &[Value]) {
        for server in servers.iter().filter(|server| about(text, server)) {
            match listed(server) {
                Ok(listed) => self.listed.push(listed),
                Err(_) => self.cannot += 1,
            }
        }
    }
}

/// Whether `server` is about `text`, and not only published by a GitHub
/// account when `text` is "github".
fn about(text: &str, server: &Value) -> bool {
    let text = text.trim().to_lowercase();
    let name = server["name"].as_str().unwrap_or_default().to_lowercase();
    let name = name.strip_prefix("io.github.").unwrap_or(&name);
    let words = [&server["title"], &server["description"]].map(|v| v.as_str().unwrap_or_default());
    name.contains(&text) || words.iter().any(|w| w.to_lowercase().contains(&text))
}

/// 0: its name or title is `text`. 1: they have `text` in them. 2: others.
fn closeness(text: &str, listed: &Listed) -> u8 {
    let text = text.trim().to_lowercase();
    let own = listed
        .name
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let title = listed.entry.name.to_lowercase();
    if own == text || title == text || listed.entry.id == text {
        0
    } else if own.contains(&text) || title.contains(&text) {
        1
    } else {
        2
    }
}

/// A server from the registry as an entry Anvil's setup can walk through.
/// Why not, if it can't: it only runs in Docker, say.
pub fn listed(server: &Value) -> Result<Listed, String> {
    let name = server["name"].as_str().ok_or("it has no name")?;
    let (space, own) = name.split_once('/').unwrap_or(("", name));
    let by = publisher(space);
    let title = server["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    // Only to a website: it's a link you click.
    let page = [&server["websiteUrl"], &server["repository"]["url"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|address| address.starts_with("https://") || address.starts_with("http://"))
        .unwrap_or(ADDRESS)
        .to_string();
    let mut asks = Asks {
        page: page.clone(),
        keys: Vec::new(),
        folders: None,
    };
    let (needs, settings) = asks.start(server)?;
    let shown = title.unwrap_or(own).to_string();
    let about = server["description"].as_str().unwrap_or_default().trim();
    let entry = Entry {
        id: id_of(title, own, space),
        name: shown.clone(),
        about: if about.is_empty() {
            "It doesn't say what it's for.".into()
        } else {
            about.into()
        },
        needs,
        keys: asks.keys,
        folders: asks.folders,
        tools: None,
        tokens: None,
        phone: Vec::new(),
        note: Some(format!(
            "Published by {by} in the MCP Registry, which anyone can add to. Anvil hasn't \
             checked it: read its page before you add it."
        )),
        example: format!("What can you do with your {shown} tools?"),
        page,
        server: settings,
    };
    Ok(Listed {
        name: name.into(),
        by,
        entry,
    })
}

/// Who a name's first part says published it, which the registry checked:
/// `io.github.brave` is github.com/brave, `ai.smithery` is smithery.ai.
fn publisher(space: &str) -> String {
    if let Some(account) = space.strip_prefix("io.github.") {
        return format!("github.com/{account}");
    }
    let domain: Vec<&str> = space.split('.').rev().collect();
    match domain.join(".") {
        domain if domain.is_empty() => "someone".into(),
        domain => domain,
    }
}

/// A name for the plugin: its title or own name, without the "mcp" and
/// "server" most of them have. The publisher's, if nothing's left.
fn id_of(title: Option<&str>, own: &str, space: &str) -> String {
    const GENERIC: [&str; 4] = ["mcp", "server", "mcp-server", "server-mcp"];
    let mut id = title.and_then(text::slug).or_else(|| text::slug(own));
    if let Some(slug) = &mut id {
        for prefix in ["mcp-server-", "server-", "mcp-"] {
            if let Some(rest) = slug.strip_prefix(prefix).filter(|rest| !rest.is_empty()) {
                *slug = rest.to_string();
            }
        }
        for suffix in ["-mcp-server", "-server-mcp", "-mcp", "-server"] {
            if let Some(rest) = slug.strip_suffix(suffix).filter(|rest| !rest.is_empty()) {
                *slug = rest.to_string();
            }
        }
    }
    let id = id.filter(|id| !GENERIC.contains(&id.as_str()));
    let github = space.strip_prefix("io.github.");
    let label = match github {
        Some(account) => account.split('.').next(),
        None => space.split('.').nth(1).or_else(|| space.split('.').next()),
    };
    id.or_else(|| label.and_then(text::slug))
        .unwrap_or_else(|| "server".into())
}

/// What setting a server up asks you for, as its entry is read.
struct Asks {
    /// Where its page is, for the keys' "Get one".
    page: String,
    keys: Vec<Key>,
    /// What to ask for folders, if it works in folders you choose.
    folders: Option<String>,
}

impl Asks {
    /// How to start it, as in a `.mcp.json`, and what it needs installed.
    /// An address on the web first, since then there's nothing to install;
    /// else a package npx or uvx can run.
    fn start(&mut self, server: &Value) -> Result<(Option<Needs>, Value), String> {
        let remotes = server["remotes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let packages = server["packages"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        for remote in remotes {
            if matches!(remote["type"].as_str(), Some("streamable-http" | "http"))
                && let Some(settings) = self.remote(remote)
            {
                return Ok((None, settings));
            }
        }
        for package in packages {
            let needs = match package["registryType"].as_str() {
                Some("npm") => Needs::Npx,
                Some("pypi") => Needs::Uvx,
                _ => continue,
            };
            if package["transport"]["type"]
                .as_str()
                .is_none_or(|kind| kind == "stdio")
            {
                return Ok((Some(needs), self.package(package, needs)?));
            }
        }
        let kinds = |list: &[Value], field: &str| -> Vec<String> {
            list.iter()
                .filter_map(|one| one[field].as_str().map(String::from))
                .collect()
        };
        let (kinds, ways) = (kinds(packages, "registryType"), kinds(remotes, "type"));
        let has = |kind: &str| kinds.iter().chain(&ways).any(|one| one == kind);
        Err(if has("oci") {
            "it runs in Docker, which Anvil can't set up yet".into()
        } else if has("nuget") {
            "it needs .NET, which Anvil can't set up yet".into()
        } else if has("mcpb") {
            "it comes as a bundle (.mcpb), which Anvil can't set up yet".into()
        } else if has("sse") {
            "it connects in an older way (SSE) that Anvil doesn't speak".into()
        } else {
            "it doesn't say how to start it in a way Anvil can".into()
        })
    }

    /// An address on the web. None if it has places in it, which Anvil
    /// can't ask for yet, or isn't https.
    fn remote(&mut self, remote: &Value) -> Option<Value> {
        let address = remote["url"].as_str()?;
        if !address.starts_with("https://") || address.contains('{') {
            return None;
        }
        let mut headers = Map::new();
        for header in remote["headers"].as_array().into_iter().flatten() {
            let Some(name) = header["name"].as_str() else {
                continue;
            };
            if let Some(value) = self.value(header, &place_of(name)) {
                headers.insert(name.into(), value.into());
            }
        }
        Some(json!({"type": "http", "url": address, "headers": headers}))
    }

    /// A package npx or uvx runs: its newest version as the registry lists
    /// it, so what you try is what starts later.
    fn package(&mut self, package: &Value, needs: Needs) -> Result<Value, String> {
        let id = package["identifier"]
            .as_str()
            .ok_or("its package has no name")?;
        let version = package["version"].as_str();
        let version = version.filter(|version| !version.is_empty() && *version != "latest");
        let mut args: Vec<String> = Vec::new();
        if needs == Needs::Npx {
            args.push("-y".into());
        }
        args.extend(self.arguments(&package["runtimeArguments"])?);
        args.push(match version {
            Some(version) => format!("{id}@{version}"),
            None => id.into(),
        });
        args.extend(self.arguments(&package["packageArguments"])?);
        let mut env = Map::new();
        for variable in package["environmentVariables"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(name) = variable["name"].as_str().filter(|name| !name.is_empty()) else {
                continue;
            };
            if let Some(value) = self.value(variable, name) {
                env.insert(name.into(), value.into());
            }
        }
        Ok(json!({"command": needs.program(), "args": args, "env": env}))
    }

    /// Its arguments, each `--name value` or `value`. A folder it needs is
    /// the folders you choose.
    fn arguments(&mut self, list: &Value) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        for arg in list.as_array().into_iter().flatten() {
            let named = arg["type"].as_str() == Some("named");
            let name = arg["name"].as_str().unwrap_or_default();
            let flag = match (named, name) {
                (false, _) => None,
                (true, "") => continue,
                (true, name) if name.starts_with('-') => Some(name.to_string()),
                (true, name) => Some(format!("--{name}")),
            };
            let required = arg["isRequired"].as_bool().unwrap_or(false);
            let folder = arg["format"].as_str() == Some("filepath")
                && required
                && arg["value"].is_null()
                && arg["default"].is_null();
            let value = if folder {
                if self.folders.is_some() {
                    return Err("it asks for two kinds of folders, which Anvil can't yet".into());
                }
                let repeated = arg["isRepeated"].as_bool().unwrap_or(false);
                self.folders = Some(if repeated {
                    "Folders it may use".into()
                } else {
                    "The folder it may use".into()
                });
                Some(FOLDERS.to_string())
            } else {
                let hint = arg["valueHint"].as_str().unwrap_or(name);
                self.value(arg, &place_of(hint.trim_start_matches('-')))
            };
            if let Some(value) = value {
                args.extend(flag);
                args.push(value);
            }
        }
        Ok(args)
    }

    /// What goes in for one of its inputs: a header, an environment variable
    /// or an argument. A value it gives stays as it is; one you have to give
    /// becomes a place, `${PLACE}`, and a key to ask for. None: it does
    /// without.
    fn value(&mut self, input: &Value, place: &str) -> Option<String> {
        if let Some(value) = input["value"].as_str() {
            return Some(self.template(value, input));
        }
        let required = input["isRequired"].as_bool().unwrap_or(false);
        let secret = input["isSecret"].as_bool().unwrap_or(false);
        if let Some(default) = input["default"].as_str().filter(|d| !d.is_empty())
            && !secret
        {
            // Yours, if you set it as an environment variable.
            return required.then(|| format!("${{{place}:-{default}}}"));
        }
        if !required && !secret {
            return None;
        }
        self.ask(place, input, !required, secret);
        Some(format!("${{{place}}}"))
    }

    /// A value with places in it, `Bearer {token}`, as ours: `Bearer ${TOKEN}`.
    fn template(&mut self, value: &str, input: &Value) -> String {
        if value.contains("${") {
            return value.into();
        }
        let mut done = String::new();
        let mut rest = value;
        while let Some((before, after)) = rest.split_once('{') {
            let Some((name, after)) = after.split_once('}') else {
                break;
            };
            let place = place_of(name);
            let variable = &input["variables"][name];
            let secret = variable["isSecret"]
                .as_bool()
                .or(input["isSecret"].as_bool())
                .unwrap_or(false);
            let about = if variable.is_null() { input } else { variable };
            match about["default"]
                .as_str()
                .filter(|d| !d.is_empty() && !secret)
            {
                Some(default) => done.push_str(&format!("{before}${{{place}:-{default}}}")),
                None => {
                    let optional = !input["isRequired"].as_bool().unwrap_or(true);
                    self.ask(&place, about, optional, secret);
                    done.push_str(&format!("{before}${{{place}}}"));
                }
            }
            rest = after;
        }
        done + rest
    }

    fn ask(&mut self, place: &str, input: &Value, optional: bool, secret: bool) {
        if self.keys.iter().any(|key| key.name == place) {
            return;
        }
        let about = input["description"].as_str().unwrap_or_default().trim();
        self.keys.push(Key {
            name: place.into(),
            label: place.into(),
            link: self.page.clone(),
            how: about.into(),
            optional,
            secret,
        });
    }
}

/// A name usable as a place: `X-API-Key` is `X_API_KEY`.
pub(super) fn place_of(name: &str) -> String {
    let place: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let place = place.trim_matches('_');
    match place.chars().next() {
        None => "VALUE".into(),
        Some(first) if first.is_ascii_digit() => format!("V_{place}"),
        Some(_) => place.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use anvil_mcp::Connection;

    use super::*;

    fn brave() -> Value {
        json!({
            "name": "io.github.brave/brave-search-mcp-server",
            "description": "Brave Search: web results, images and more.",
            "repository": {"url": "https://github.com/brave/brave-search-mcp-server"},
            "version": "2.2.0",
            "packages": [{
                "registryType": "npm",
                "identifier": "@brave/brave-search-mcp-server",
                "version": "2.2.0",
                "transport": {"type": "stdio"},
                "environmentVariables": [
                    {"name": "BRAVE_API_KEY", "description": "Your API key", "isRequired": true,
                     "isSecret": true},
                    {"name": "LOG_LEVEL", "default": "info"},
                ],
            }],
        })
    }

    #[test]
    fn a_package_from_npm_asks_for_its_key() {
        let listed = listed(&brave()).unwrap();
        assert_eq!(listed.by, "github.com/brave");
        let entry = &listed.entry;
        assert_eq!(entry.id, "brave-search");
        assert_eq!(entry.name, "brave-search-mcp-server");
        assert_eq!(entry.needs, Some(Needs::Npx));
        assert_eq!(
            entry.page,
            "https://github.com/brave/brave-search-mcp-server"
        );
        assert!(entry.note.as_deref().unwrap().contains("github.com/brave"));
        let [key] = entry.keys.as_slice() else {
            panic!("one key: {:?}", entry.keys);
        };
        assert_eq!(
            (key.name.as_str(), key.optional, key.secret),
            ("BRAVE_API_KEY", false, true)
        );
        assert_eq!(key.how, "Your API key");
        let keys = BTreeMap::from([("BRAVE_API_KEY".to_string(), "k".to_string())]);
        let spec = entry.spec("brave", &[], &keys).unwrap();
        let Connection::Command {
            command, args, env, ..
        } = spec.connection
        else {
            panic!("it's a command");
        };
        assert_eq!(command, "npx");
        assert_eq!(args, ["-y", "@brave/brave-search-mcp-server@2.2.0"]);
        // A setting with a default is the server's business.
        assert_eq!(
            env,
            BTreeMap::from([("BRAVE_API_KEY".into(), "${BRAVE_API_KEY}".into())])
        );
    }

    #[test]
    fn folders_it_needs_are_the_ones_you_choose() {
        let listed = listed(&json!({
            "name": "io.github.modelcontextprotocol/server-filesystem",
            "title": "Filesystem",
            "description": "Read and write files in folders you allow.",
            "packages": [{
                "registryType": "npm",
                "identifier": "@modelcontextprotocol/server-filesystem",
                "version": "2.4.3",
                "transport": {"type": "stdio"},
                "packageArguments": [{"type": "positional", "format": "filepath",
                                      "isRequired": true, "isRepeated": true,
                                      "valueHint": "allowed_directory"}],
            }],
        }))
        .unwrap();
        assert_eq!(listed.entry.id, "filesystem");
        assert_eq!(listed.entry.folders.as_deref(), Some("Folders it may use"));
        let folders = [PathBuf::from("/a"), PathBuf::from("/b")];
        let spec = listed
            .entry
            .spec("files", &folders, &BTreeMap::new())
            .unwrap();
        let Connection::Command { args, .. } = spec.connection else {
            panic!("it's a command");
        };
        let tail = &args[args.len() - 2..];
        assert_eq!(tail, ["/a", "/b"]);
    }

    #[test]
    fn an_address_on_the_web_comes_first_and_its_header_can_wait() {
        let listed = listed(&json!({
            "name": "io.github.someone/search",
            "title": "Search",
            "description": "Searches.",
            "websiteUrl": "https://search.example",
            "packages": [{"registryType": "npm", "identifier": "search-mcp",
                          "transport": {"type": "stdio"}}],
            "remotes": [{"type": "streamable-http", "url": "https://search.example/mcp",
                         "headers": [{"name": "X-API-Key", "isSecret": true,
                                      "description": "Works without, slower."}]}],
        }))
        .unwrap();
        let entry = &listed.entry;
        assert_eq!(entry.needs, None);
        assert_eq!(entry.keys[0].name, "X_API_KEY");
        assert!(entry.keys[0].optional);
        assert_eq!(entry.keys[0].link, "https://search.example");
        // Without the key, the header is left out.
        let spec = entry.spec("search", &[], &BTreeMap::new()).unwrap();
        let Connection::Http { url, headers } = spec.connection else {
            panic!("it's a website");
        };
        assert_eq!(url, "https://search.example/mcp");
        assert!(headers.is_empty());
    }

    #[test]
    fn values_with_places_and_named_arguments_become_keys() {
        let listed = listed(&json!({
            "name": "ai.realtimeapi/mcp",
            "description": "Data.",
            "packages": [{
                "registryType": "pypi",
                "identifier": "realtime-mcp",
                "version": "1.0.6",
                "transport": {"type": "stdio"},
                "packageArguments": [
                    {"type": "named", "name": "region", "isRequired": true,
                     "description": "Where your account is."},
                    {"type": "named", "name": "--mode", "value": "fast"},
                    {"type": "named", "name": "verbose"},
                ],
                "environmentVariables": [
                    {"name": "AUTH", "value": "Bearer {token}", "isRequired": true,
                     "variables": {"token": {"isSecret": true, "description": "Your token."}}},
                ],
            }],
        }))
        .unwrap();
        let entry = &listed.entry;
        assert_eq!(listed.by, "realtimeapi.ai");
        assert_eq!(entry.id, "realtimeapi");
        assert_eq!(entry.needs, Some(Needs::Uvx));
        let keys: Vec<_> = entry
            .keys
            .iter()
            .map(|k| (k.name.as_str(), k.secret))
            .collect();
        assert_eq!(keys, [("REGION", false), ("TOKEN", true)]);
        assert_eq!(
            entry.server["args"],
            json!([
                "realtime-mcp@1.0.6",
                "--region",
                "${REGION}",
                "--mode",
                "fast"
            ])
        );
        assert_eq!(entry.server["env"]["AUTH"], "Bearer ${TOKEN}");
    }

    #[test]
    fn what_anvil_cant_start_says_why() {
        let why = |server: Value| listed(&server).unwrap_err();
        let docker = json!({"name": "com.example/a", "packages": [
            {"registryType": "oci", "identifier": "ghcr.io/a/b:1", "transport": {"type": "stdio"}}]});
        assert!(why(docker).contains("Docker"));
        let sse = json!({"name": "com.example/a", "remotes": [
            {"type": "sse", "url": "https://a.example/sse"}]});
        assert!(why(sse).contains("SSE"));
        let local = json!({"name": "com.example/a", "packages": [
            {"registryType": "npm", "identifier": "a", "transport": {"type": "streamable-http",
             "url": "http://127.0.0.1:{port}/mcp"}}]});
        assert!(why(local).contains("doesn't say how"));
    }

    #[test]
    fn a_search_keeps_what_its_about_and_puts_the_closest_first() {
        let server = |name: &str, title: &str, description: &str| {
            json!({"name": name, "title": title, "description": description,
                   "remotes": [{"type": "streamable-http", "url": "https://a.example/mcp"}]})
        };
        let servers = [
            // Only published by a GitHub account.
            server("io.github.someone/tax-check", "", "Checks taxes."),
            server("com.githubcard/mcp", "GitHubCard", "Cards for profiles."),
            server("io.github.someone/issues", "", "Your GitHub issues."),
            server("io.github.github/github", "GitHub", "The official one."),
            json!({"name": "io.github.x/github-docker", "packages": [
                {"registryType": "oci", "identifier": "x", "transport": {"type": "stdio"}}]}),
        ];
        let mut found = Found::default();
        found.add("GitHub", &servers);
        found
            .listed
            .sort_by_key(|listed| closeness("GitHub", listed));
        let names: Vec<_> = found.listed.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "io.github.github/github",
                "com.githubcard/mcp",
                "io.github.someone/issues"
            ]
        );
        assert_eq!(found.cannot, 1);
    }

    /// Asks the real registry, to see that its servers still read like this.
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn servers_from_the_real_registry_can_be_set_up() {
        let found = search("filesystem", None).await.unwrap();
        for listed in &found.listed {
            let entry = &listed.entry;
            eprintln!(
                "{} [{}] by {} needs {:?} keys {:?} folders {:?}",
                listed.name,
                entry.id,
                listed.by,
                entry.needs,
                entry.keys.iter().map(|k| &k.name).collect::<Vec<_>>(),
                entry.folders
            );
        }
        eprintln!("cannot: {}, next: {:?}", found.cannot, found.next);
        let official = found
            .listed
            .iter()
            .find(|listed| listed.name == "io.github.modelcontextprotocol/server-filesystem");
        let official = official.expect("the official one is there");
        assert_eq!(official.entry.needs, Some(Needs::Npx));
        assert!(official.entry.folders.is_some());
        let github = search("github", None).await.unwrap();
        assert!(github.listed.iter().all(|listed| about(
            "github",
            &json!({
                "name": listed.name.to_lowercase().replace("io.github.", ""),
                "title": listed.entry.name,
                "description": listed.entry.about,
            })
        )));
        eprintln!(
            "github: {} listed, {} cannot",
            github.listed.len(),
            github.cannot
        );
        for listed in github.listed.iter().take(8) {
            eprintln!(
                "  {} [{}] {:?}",
                listed.name, listed.entry.id, listed.entry.needs
            );
        }
    }

    #[test]
    fn names_say_who_published_them() {
        assert_eq!(publisher("io.github.brave"), "github.com/brave");
        assert_eq!(publisher("ai.smithery"), "smithery.ai");
        assert_eq!(publisher("ai.sidetrip.connect"), "connect.sidetrip.ai");
        assert_eq!(id_of(None, "mcp-server-time", "io.github.x"), "time");
        assert_eq!(
            id_of(Some("RealtimeAPI.ai"), "mcp", "ai.realtimeapi"),
            "realtimeapi.ai"
        );
        assert_eq!(id_of(None, "server", "io.github.acme"), "acme");
        assert_eq!(place_of("X-API-Key"), "X_API_KEY");
        assert_eq!(place_of("2fa code"), "V_2FA_CODE");
    }
}
