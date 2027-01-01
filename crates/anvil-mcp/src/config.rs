//! A `.mcp.json`: which servers there are, and how to reach each one.
//!
//! The file was made popular by Claude, and others copied it with small
//! differences, so this reads all of these:
//!
//! ```json
//! {"mcpServers": {"time": {"command": "uvx", "args": ["mcp-server-time"]}}}
//! {"servers": {"docs": {"type": "http", "url": "https://example.com/mcp"}}}
//! {"time": {"command": "uvx", "args": ["mcp-server-time"]}}
//! ```

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::McpError;

/// A server as its settings describe it. Its `${PLACES}` are still open:
/// [`Connection::fill`] puts values in them, just before it's used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    pub name: String,
    pub connection: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    /// A program on this computer. We talk through its input and output.
    Command {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        /// Where it runs. None: the project folder.
        cwd: Option<String>,
    },
    /// A server on the web (or on this computer, behind an address).
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

/// The servers in `file`, and a line about each one that can't be used.
pub fn parse(file: &Value) -> (Vec<ServerSpec>, Vec<String>) {
    let wrapped = ["mcpServers", "servers"]
        .into_iter()
        .find_map(|key| file[key].as_object());
    // Without a wrapper, every entry has to look like a server: some other
    // JSON file shouldn't be read as a list of broken ones.
    let like_a_server = |entry: &Value| {
        ["command", "url", "httpUrl", "serverUrl"]
            .iter()
            .any(|key| entry[key].is_string())
    };
    let bare = file
        .as_object()
        .filter(|entries| !entries.is_empty() && entries.values().all(like_a_server));
    let mut servers = Vec::new();
    let mut problems = Vec::new();
    for (name, entry) in wrapped.or(bare).into_iter().flatten() {
        if entry["disabled"] == true {
            continue;
        }
        match connection(entry) {
            Ok(connection) => servers.push(ServerSpec {
                name: name.trim().to_string(),
                connection,
            }),
            Err(why) => problems.push(format!("{name}: {why}")),
        }
    }
    (servers, problems)
}

fn connection(entry: &Value) -> Result<Connection, &'static str> {
    let url = ["url", "httpUrl", "serverUrl"]
        .into_iter()
        .find_map(|key| entry[key].as_str());
    if let Some(url) = url {
        // The first way to do this over the web, replaced in 2025.
        if entry["type"] == "sse" || url.trim_end_matches('/').ends_with("/sse") {
            return Err(
                "it uses the old SSE connection, which Anvil doesn't speak. Look for an \
                 address that ends in /mcp",
            );
        }
        return Ok(Connection::Http {
            url: url.trim().to_string(),
            headers: texts(&entry["headers"]),
        });
    }
    let Some(command) = entry["command"].as_str().map(str::trim) else {
        return Err("it has no command and no url");
    };
    if command.is_empty() {
        return Err("its command is empty");
    }
    Ok(Connection::Command {
        command: command.to_string(),
        args: entry["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(plain)
            .collect(),
        env: texts(&entry["env"]),
        cwd: entry["cwd"].as_str().map(str::to_string),
    })
}

/// `{"PORT": 80, "KEY": "x"}` as texts: people write numbers without quotes.
fn texts(object: &Value) -> BTreeMap<String, String> {
    let entries = object.as_object().into_iter().flatten();
    entries
        .filter_map(|(key, value)| Some((key.clone(), plain(value)?)))
        .collect()
}

fn plain(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}

impl ServerSpec {
    /// A server from what you typed: an address, or a command line (`words`).
    pub fn typed(name: &str, words: &[String]) -> Option<Self> {
        let (first, rest) = words.split_first()?;
        let web = first.starts_with("https://") || first.starts_with("http://");
        let connection = if web && rest.is_empty() {
            Connection::Http {
                url: first.clone(),
                headers: BTreeMap::new(),
            }
        } else if web {
            return None;
        } else {
            Connection::Command {
                command: first.clone(),
                args: rest.to_vec(),
                env: BTreeMap::new(),
                cwd: None,
            }
        };
        Some(Self {
            name: name.to_string(),
            connection,
        })
    }

    /// The same as a `.mcp.json`.
    pub fn to_json(servers: &[Self]) -> Value {
        let entries: Map<String, Value> = servers
            .iter()
            .map(|server| (server.name.clone(), server.connection.to_json()))
            .collect();
        json!({ "mcpServers": entries })
    }
}

impl Connection {
    fn to_json(&self) -> Value {
        let mut entry = match self {
            Self::Command {
                command,
                args,
                env,
                cwd,
            } => json!({"command": command, "args": args, "env": env, "cwd": cwd}),
            Self::Http { url, headers } => {
                json!({"type": "http", "url": url, "headers": headers})
            }
        };
        // Leave out what isn't there.
        if let Some(entry) = entry.as_object_mut() {
            entry.retain(|_, value| {
                let empty = value.as_object().is_some_and(Map::is_empty)
                    || value.as_array().is_some_and(Vec::is_empty);
                !value.is_null() && !empty
            });
        }
        entry
    }

    /// For people: the command line, or the address. Values that may be keys
    /// (variables and headers) are left out; [`Self::given`] names them.
    pub fn shown(&self) -> String {
        match self {
            Self::Command { command, args, .. } => {
                let words = std::iter::once(command).chain(args);
                let quoted = words.map(|word| {
                    if word.is_empty() || word.contains(char::is_whitespace) {
                        format!("\"{word}\"")
                    } else {
                        word.clone()
                    }
                });
                quoted.collect::<Vec<_>>().join(" ")
            }
            Self::Http { url, .. } => url.clone(),
        }
    }

    /// The names of the variables or headers it's given.
    pub fn given(&self) -> Vec<&str> {
        let given = match self {
            Self::Command { env, .. } => env,
            Self::Http { headers, .. } => headers,
        };
        given.keys().map(String::as_str).collect()
    }

    /// It says who you are by itself, with a key in its settings.
    pub fn has_key(&self) -> bool {
        self.given()
            .iter()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
    }

    /// The names of its open places, each once: `KEY` for `${KEY}`.
    pub fn places(&self) -> Vec<String> {
        let texts: Vec<&String> = match self {
            Self::Command {
                command,
                args,
                env,
                cwd,
            } => std::iter::once(command)
                .chain(args)
                .chain(env.values())
                .chain(cwd)
                .collect(),
            Self::Http { url, headers } => std::iter::once(url).chain(headers.values()).collect(),
        };
        let mut names: Vec<String> = Vec::new();
        for text in texts {
            let mut rest = text.as_str();
            while let Some((_, after)) = rest.split_once("${") {
                let Some((place, after)) = after.split_once('}') else {
                    break;
                };
                let name = place.split_once(":-").map_or(place, |(name, _)| name);
                let name = name.strip_prefix("env:").unwrap_or(name).trim();
                if !name.is_empty() && !names.iter().any(|known| known == name) {
                    names.push(name.to_string());
                }
                rest = after;
            }
        }
        names
    }

    /// Puts values in its open places: `${NAME}`, and `${NAME:-this}` for
    /// "this" when NAME isn't set. `value` knows what NAME is.
    pub fn fill(&self, value: &dyn Fn(&str) -> Option<String>) -> Result<Self, McpError> {
        let one = |text: &String| fill(text, value);
        let all = |texts: &BTreeMap<String, String>| {
            let filled = texts
                .iter()
                .map(|(key, text)| Ok((key.clone(), fill(text, value)?)));
            filled.collect::<Result<BTreeMap<_, _>, McpError>>()
        };
        Ok(match self {
            Self::Command {
                command,
                args,
                env,
                cwd,
            } => Self::Command {
                command: one(command)?,
                args: args.iter().map(one).collect::<Result<_, _>>()?,
                env: all(env)?,
                cwd: cwd.as_ref().map(one).transpose()?,
            },
            Self::Http { url, headers } => Self::Http {
                url: one(url)?,
                headers: all(headers)?,
            },
        })
    }
}

fn fill(text: &str, value: &dyn Fn(&str) -> Option<String>) -> Result<String, McpError> {
    let mut filled = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((place, after)) = after.split_once('}') else {
            break;
        };
        filled.push_str(before);
        let (name, default) = match place.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (place, None),
        };
        // VS Code writes ${env:NAME}.
        let name = name.strip_prefix("env:").unwrap_or(name).trim();
        let known = value(name).filter(|known| !known.is_empty() || default.is_none());
        match known.or_else(|| default.map(str::to_string)) {
            Some(known) => filled.push_str(&known),
            None => return Err(McpError::Missing(name.to_string())),
        }
        rest = after;
    }
    filled.push_str(rest);
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(servers: &[ServerSpec]) -> Vec<&str> {
        servers.iter().map(|server| server.name.as_str()).collect()
    }

    #[test]
    fn the_file_is_read_with_and_without_its_wrapper() {
        let time = json!({"command": "uvx", "args": ["mcp-server-time", 8]});
        for file in [
            json!({"mcpServers": {"time": time}}),
            json!({"servers": {"time": time}}),
            json!({"time": time}),
        ] {
            let (servers, problems) = parse(&file);
            assert!(problems.is_empty());
            assert_eq!(names(&servers), ["time"]);
            assert_eq!(servers[0].connection.shown(), "uvx mcp-server-time 8");
        }
        // Some other file isn't a list of servers.
        assert_eq!(parse(&json!({"name": "x", "version": "1"})).0, []);
        assert_eq!(parse(&json!({})).0, []);
    }

    #[test]
    fn web_servers_and_unusable_ones() {
        let file = json!({"mcpServers": {
            "docs": {"type": "http", "url": "https://a.example/mcp", "headers": {"X-Key": "k"}},
            "old": {"type": "sse", "url": "https://b.example/events"},
            "empty": {"args": ["x"]},
            "off": {"command": "x", "disabled": true},
        }});
        let (servers, problems) = parse(&file);
        assert_eq!(names(&servers), ["docs"]);
        assert_eq!(servers[0].connection.given(), ["X-Key"]);
        // What's shown never has the key in it.
        assert_eq!(servers[0].connection.shown(), "https://a.example/mcp");
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].starts_with("old: it uses the old SSE"));
    }

    #[test]
    fn places_are_filled_in() {
        let value = |name: &str| match name {
            "ROOT" => Some("C:/p".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        let fill = |text: &str| fill(text, &value);
        assert_eq!(fill("${ROOT}/a.py").unwrap(), "C:/p/a.py");
        assert_eq!(fill("${env:ROOT}").unwrap(), "C:/p");
        assert_eq!(fill("${PORT:-80}-${ROOT}").unwrap(), "80-C:/p");
        assert_eq!(fill("${EMPTY:-x}").unwrap(), "x");
        assert_eq!(fill("cost: $5 ${").unwrap(), "cost: $5 ${");
        assert_eq!(fill("${KEY}"), Err(McpError::Missing("KEY".into())));
    }

    #[test]
    fn its_open_places_are_named_once() {
        let file = json!({"mcpServers": {
            "a": {"command": "${TOOLS}/run", "args": ["--key", "${KEY}", "${env:KEY}"],
                  "env": {"PORT": "${PORT:-80}", "PLAIN": "cost: $5"}},
            "b": {"url": "https://a.example/${PATH_PART}",
                  "headers": {"Authorization": "Bearer ${TOKEN}"}},
        }});
        let (servers, _) = parse(&file);
        assert_eq!(servers[0].connection.places(), ["TOOLS", "KEY", "PORT"]);
        assert_eq!(servers[1].connection.places(), ["PATH_PART", "TOKEN"]);
    }

    #[test]
    fn what_you_type_becomes_a_file_and_back() {
        let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let time = ServerSpec::typed("time", &words(&["uvx", "mcp-server-time"])).unwrap();
        let docs = ServerSpec::typed("docs", &words(&["https://a.example/mcp"])).unwrap();
        assert!(matches!(docs.connection, Connection::Http { .. }));
        assert_eq!(ServerSpec::typed("x", &[]), None);
        assert_eq!(
            ServerSpec::typed("x", &words(&["https://a.example", "--flag"])),
            None
        );
        let both = [time, docs];
        let file = ServerSpec::to_json(&both);
        assert_eq!(file["mcpServers"]["time"].get("env"), None);
        assert_eq!(parse(&file).0, both);
    }
}
