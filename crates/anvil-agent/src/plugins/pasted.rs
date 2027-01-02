//! A tool server from what its instructions tell you to paste: the JSON for a
//! `.mcp.json`, a command line, a web address, or the line that adds it to
//! Claude Code or Codex (`claude mcp add time -- uvx mcp-server-time`).
//!
//! The keys in it ([`lift_keys`]) don't go into the plugin's files: each
//! becomes a place, `${BRAVE_API_KEY}`, and its value goes to the system's
//! key store when the server is set up.

use std::collections::BTreeMap;

use anvil_mcp::{Connection, ServerSpec, config};
use serde_json::Value;

use super::catalog::{Entry, Key, Needs};
use super::registry::place_of;
use super::{PluginError, text};

/// The servers in `given`, each with a name.
pub fn servers_in(given: &str) -> Result<Vec<ServerSpec>, PluginError> {
    let given = given.trim();
    if given.starts_with(['{', '"']) {
        // Some show only the middle part: `"time": {"command": ...}`.
        let whole = serde_json::from_str::<Value>(given)
            .or_else(|error| serde_json::from_str(&format!("{{{given}}}")).map_err(|_| error));
        let file = whole.map_err(|error| PluginError::Pasted(error.to_string()))?;
        let one = file["command"].is_string() || file["url"].is_string();
        let file = if one {
            serde_json::json!({ "": file })
        } else {
            file
        };
        let (mut servers, problems) = config::parse(&file);
        for server in servers.iter_mut().filter(|server| server.name.is_empty()) {
            server.name = suggest(&server.connection);
        }
        return match (servers.is_empty(), problems.into_iter().next()) {
            (false, _) => Ok(servers),
            (true, Some(problem)) => Err(PluginError::Pasted(problem)),
            (true, None) => Err(PluginError::Pasted("there's no server in it".into())),
        };
    }
    let words = words(given);
    let added = words.get(1..3).is_some_and(|next| next == ["mcp", "add"]);
    let server = if added {
        add_line(&words[3..])
    } else {
        ServerSpec::typed("", &words)
    };
    let mut server =
        server.ok_or_else(|| PluginError::Pasted("it's no command, address or JSON".into()))?;
    if server.name.is_empty() {
        server.name = suggest(&server.connection);
    }
    Ok(vec![server])
}

/// What comes after `claude mcp add` or `codex mcp add`.
fn add_line(words: &[String]) -> Option<ServerSpec> {
    let mut plain: Vec<String> = Vec::new();
    let mut own: BTreeMap<String, String> = BTreeMap::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            // The rest is the command, options and all.
            "--" => {
                plain.extend(words.by_ref().cloned());
            }
            "--url" => plain.push(words.next()?.clone()),
            "-e" | "--env" | "-H" | "--header" => {
                let pair = words.next()?;
                let (name, value) = pair.split_once(['=', ':'])?;
                own.insert(name.trim().into(), value.trim().into());
            }
            "-t" | "--transport" | "-s" | "--scope" => {
                words.next()?;
            }
            option if option.starts_with('-') && plain.len() < 2 => {}
            word => plain.push(word.to_string()),
        }
    }
    let (name, rest) = plain.split_first()?;
    let mut server = ServerSpec::typed(name, rest)?;
    match &mut server.connection {
        Connection::Command { env, .. } => *env = own,
        Connection::Http { headers, .. } => *headers = own,
    }
    Some(server)
}

/// Splits a command line at its spaces, except inside quotes. A `\` is just a
/// letter: it's in every Windows path.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(end) if c == end => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if matches!(c, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// A short name: "time" for `uvx mcp-server-time`, "exa" for
/// `https://mcp.exa.ai/mcp`.
fn suggest(connection: &Connection) -> String {
    const EVERYWHERE: [&str; 9] = [
        "mcp", "server", "api", "www", "com", "ai", "io", "dev", "app",
    ];
    let source = match connection {
        Connection::Http { url, .. } => {
            let host = anvil_mcp::web::host(url);
            host.rsplit_once('.').map_or(host, |(name, _)| name).into()
        }
        Connection::Command { command, args, .. } => {
            // What `uvx` and the like start is the first word that isn't an
            // option; a program of its own has only its name.
            let starts = [
                "npx", "uvx", "bunx", "pnpm", "uv", "node", "python", "docker",
            ];
            let program = command.rsplit(['/', '\\']).next().unwrap_or(command);
            let program = program.split('.').next().unwrap_or(program);
            let package = args.iter().find(|arg| !arg.starts_with('-'));
            match package.filter(|_| starts.contains(&program)) {
                Some(package) => {
                    let package = package.trim_end_matches(['/', '\\']);
                    let name = package.rsplit(['/', '\\']).next().unwrap_or(package);
                    // "server-time@latest", "server.py"
                    name.split(['@', '.']).next().unwrap_or(name).to_string()
                }
                None => program.to_string(),
            }
        }
    };
    let parts = source.split(|c: char| !c.is_alphanumeric());
    let parts: Vec<&str> = parts
        .filter(|part| !part.is_empty() && !EVERYWHERE.contains(&part.to_lowercase().as_str()))
        .collect();
    text::slug(&parts.join("-")).unwrap_or_else(|| "tools".into())
}

/// What you pasted, with the keys in it taken out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifted {
    /// With a place, `${NAME}`, where each key was.
    pub servers: Vec<ServerSpec>,
    /// The keys, by their places: for the system's key store.
    pub keys: BTreeMap<String, String>,
}

impl Lifted {
    /// What a plugin with these servers is for, in the list of plugins.
    pub fn about(&self) -> String {
        let shown: Vec<_> = self.servers.iter().map(|s| s.connection.shown()).collect();
        format!("Tools from {}", shown.join(", "))
    }

    /// One of its servers as an entry the setup can walk through, like a
    /// suggested one: what it needs installed, its keys, a try.
    pub fn entry(&self, server: &ServerSpec) -> Entry {
        let settings = ServerSpec::to_json(std::slice::from_ref(server));
        let settings = settings["mcpServers"][&server.name].clone();
        let needs = match &server.connection {
            Connection::Command { command, .. } => {
                let program = command.rsplit(['/', '\\']).next().unwrap_or(command);
                let program = program.to_lowercase();
                match program.trim_end_matches(".cmd").trim_end_matches(".exe") {
                    "npx" => Some(Needs::Npx),
                    "uvx" => Some(Needs::Uvx),
                    _ => None,
                }
            }
            Connection::Http { .. } => None,
        };
        // Places you wrote yourself stay yours: an environment variable
        // fills them in.
        let places = server.connection.places().into_iter();
        let keys = places
            .filter(|place| self.keys.contains_key(place))
            .map(|place| Key {
                label: place.clone(),
                name: place,
                link: String::new(),
                how: "From what you pasted.".into(),
                optional: false,
                secret: true,
            })
            .collect();
        Entry {
            id: server.name.clone(),
            name: server.name.clone(),
            about: format!("Tools from {}", server.connection.shown()),
            needs,
            keys,
            folders: None,
            tools: None,
            tokens: None,
            phone: Vec::new(),
            note: None,
            example: format!("What can you do with your {} tools?", server.name),
            page: String::new(),
            server: settings,
        }
    }
}

/// Takes the keys out of `servers`: the values of environment variables,
/// headers, options (`--api-key abc`) and an address's query (`?key=abc`)
/// whose names say they're secret. Places someone already wrote stay.
pub fn lift_keys(servers: Vec<ServerSpec>) -> Lifted {
    let mut keys = BTreeMap::new();
    let mut lifted = Vec::new();
    for mut server in servers {
        let mut lift = |name: &str, value: &str| place(&mut keys, name, value);
        match &mut server.connection {
            Connection::Command { args, env, .. } => {
                for (name, value) in env.iter_mut() {
                    if secret(name) && plain(value) {
                        *value = lift(name, value);
                    }
                }
                *args = lifted_args(args, &mut lift);
            }
            Connection::Http { url, headers } => {
                for (name, value) in headers.iter_mut() {
                    if !(secret(name) && plain(value)) {
                        continue;
                    }
                    // "Bearer abc": only the token is the key.
                    *value = match value.split_once(' ') {
                        Some((scheme, token))
                            if ["bearer", "token", "basic"]
                                .contains(&scheme.to_lowercase().as_str()) =>
                        {
                            format!("{scheme} {}", lift("TOKEN", token.trim()))
                        }
                        _ => lift(name, value),
                    };
                }
                *url = lifted_url(url, &mut lift);
            }
        }
        lifted.push(server);
    }
    Lifted {
        servers: lifted,
        keys,
    }
}

/// Whether something with this name holds a secret: `BRAVE_API_KEY`,
/// `Authorization`, `accessToken`. Not a key's file or folder.
fn secret(name: &str) -> bool {
    const WORDS: [&str; 15] = [
        "KEY",
        "APIKEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "PASS",
        "PWD",
        "AUTH",
        "AUTHORIZATION",
        "CREDENTIAL",
        "CREDENTIALS",
        "BEARER",
        "COOKIE",
        "PAT",
    ];
    const ENDS: [&str; 4] = ["KEY", "TOKEN", "SECRET", "PASSWORD"];
    const PLACES: [&str; 4] = ["FILE", "PATH", "DIR", "URL"];
    let name = name.to_ascii_uppercase();
    let parts: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let says = |part: &&str| {
        WORDS.contains(part)
            || ENDS
                .iter()
                .any(|end| part.len() > end.len() && part.ends_with(end))
    };
    parts.iter().any(says) && !parts.iter().any(|part| PLACES.contains(part))
}

/// A value that's there and isn't a place already.
fn plain(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains("${")
}

/// Keeps `value` as the key for a place named after `name`, and returns the
/// place. Another value for a name that's taken gets `_2`, `_3`.
fn place(keys: &mut BTreeMap<String, String>, name: &str, value: &str) -> String {
    let base = place_of(name);
    let mut place = base.clone();
    let mut count = 1;
    while keys.get(&place).is_some_and(|known| known != value) {
        count += 1;
        place = format!("{base}_{count}");
    }
    keys.insert(place.clone(), value.to_string());
    format!("${{{place}}}")
}

/// Options with a secret: `--api-key abc` and `--token=abc`.
fn lifted_args(args: &[String], lift: &mut impl FnMut(&str, &str) -> String) -> Vec<String> {
    let mut lifted = Vec::new();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let flag = arg.trim_start_matches('-');
        if flag.len() == arg.len() || flag.is_empty() {
            lifted.push(arg.clone());
            continue;
        }
        match flag.split_once('=') {
            Some((name, value)) if secret(name) && plain(value) => {
                let dashes = &arg[..arg.len() - flag.len()];
                lifted.push(format!("{dashes}{name}={}", lift(name, value)));
            }
            None if secret(flag) => {
                lifted.push(arg.clone());
                if let Some(value) = args.next_if(|next| !next.starts_with('-') && plain(next)) {
                    lifted.push(lift(flag, value));
                }
            }
            _ => lifted.push(arg.clone()),
        }
    }
    lifted
}

/// An address with a secret in its query: `?api_key=abc`.
fn lifted_url(url: &str, lift: &mut impl FnMut(&str, &str) -> String) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.into();
    };
    let (query, fragment) = match query.split_once('#') {
        Some((query, fragment)) => (query, Some(fragment)),
        None => (query, None),
    };
    let pairs: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) if secret(name) && plain(value) => {
                format!("{name}={}", lift(name, value))
            }
            _ => pair.to_string(),
        })
        .collect();
    let mut lifted = format!("{base}?{}", pairs.join("&"));
    if let Some(fragment) = fragment {
        lifted.push('#');
        lifted.push_str(fragment);
    }
    lifted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(given: &str) -> (String, String) {
        let servers = servers_in(given).unwrap();
        assert_eq!(servers.len(), 1, "{given}");
        (servers[0].name.clone(), servers[0].connection.shown())
    }

    #[test]
    fn everything_instructions_tell_you_to_paste_works() {
        for (given, name, shown) in [
            ("uvx mcp-server-time", "time", "uvx mcp-server-time"),
            (
                r#"npx -y @modelcontextprotocol/server-filesystem "C:\My files""#,
                "filesystem",
                r#"npx -y @modelcontextprotocol/server-filesystem "C:\My files""#,
            ),
            (
                r"C:\tools\weather.exe --now",
                "weather",
                r"C:\tools\weather.exe --now",
            ),
            ("https://mcp.exa.ai/mcp", "exa", "https://mcp.exa.ai/mcp"),
            (
                "claude mcp add --transport http docs https://docs.example/mcp",
                "docs",
                "https://docs.example/mcp",
            ),
            (
                "claude mcp add clock --env ZONE=utc -- uvx mcp-server-time --local",
                "clock",
                "uvx mcp-server-time --local",
            ),
            (
                r#"{"mcpServers": {"time": {"command": "uvx", "args": ["mcp-server-time"]}}}"#,
                "time",
                "uvx mcp-server-time",
            ),
            (r#""time": {"command": "uvx"}"#, "time", "uvx"),
            (
                r#"{"command": "uvx", "args": ["mcp-server-git"]}"#,
                "git",
                "uvx mcp-server-git",
            ),
        ] {
            assert_eq!(one(given), (name.to_string(), shown.to_string()), "{given}");
        }
        let servers = servers_in("codex mcp add x --env KEY=a=b -- run").unwrap();
        assert_eq!(servers[0].connection.given(), ["KEY"]);
    }

    #[test]
    fn keys_in_what_you_paste_are_taken_out() {
        let pasted = |given: &str| lift_keys(servers_in(given).unwrap());
        let brave = pasted(
            "claude mcp add brave --env BRAVE_API_KEY=abc --env LOG_LEVEL=debug \
             --env PATH=/bin -- npx -y @brave/brave-search-mcp-server --api-key abc --token=xyz",
        );
        let Connection::Command { args, env, .. } = &brave.servers[0].connection else {
            panic!("it's a command");
        };
        assert_eq!(env["BRAVE_API_KEY"], "${BRAVE_API_KEY}");
        assert_eq!(env["LOG_LEVEL"], "debug");
        assert_eq!(env["PATH"], "/bin");
        assert_eq!(args[2..], ["--api-key", "${API_KEY}", "--token=${TOKEN}"]);
        let keys = |lifted: &Lifted| -> Vec<(String, String)> {
            lifted.keys.clone().into_iter().collect()
        };
        assert_eq!(
            keys(&brave),
            [
                ("API_KEY".into(), "abc".into()),
                ("BRAVE_API_KEY".into(), "abc".into()),
                ("TOKEN".into(), "xyz".into()),
            ]
        );

        let web = pasted(
            r#"{"mcpServers": {
                "docs": {"type": "http", "url": "https://a.example/mcp?api_key=s3c&profile=me",
                         "headers": {"Authorization": "Bearer t0k", "X-Region": "eu"}},
                "more": {"type": "http", "url": "https://b.example/mcp",
                         "headers": {"X-API-Key": "${MY_KEY}", "Authorization": "Bearer other"}}
            }}"#,
        );
        let Connection::Http { url, headers } = &web.servers[0].connection else {
            panic!("it's a website");
        };
        assert_eq!(url, "https://a.example/mcp?api_key=${API_KEY}&profile=me");
        assert_eq!(headers["Authorization"], "Bearer ${TOKEN}");
        assert_eq!(headers["X-Region"], "eu");
        let Connection::Http { headers, .. } = &web.servers[1].connection else {
            panic!("it's a website");
        };
        // Yours stays; another token gets a place of its own.
        assert_eq!(headers["X-API-Key"], "${MY_KEY}");
        assert_eq!(headers["Authorization"], "Bearer ${TOKEN_2}");
        assert_eq!(web.keys["TOKEN_2"], "other");
        assert_eq!(web.keys.len(), 3);
        assert!(
            web.about()
                .starts_with("Tools from https://a.example/mcp?api_key=${API_KEY}")
        );
    }

    #[test]
    fn a_pasted_server_is_set_up_like_a_suggested_one() {
        let lifted = lift_keys(
            servers_in(
                "claude mcp add brave --env BRAVE_API_KEY=abc --env TOKEN_FILE=/k \
                        -- npx -y @brave/brave-search-mcp-server",
            )
            .unwrap(),
        );
        let entry = lifted.entry(&lifted.servers[0]);
        assert_eq!(entry.id, "brave");
        assert_eq!(entry.needs, Some(Needs::Npx));
        let names: Vec<_> = entry.keys.iter().map(|key| key.name.as_str()).collect();
        assert_eq!(names, ["BRAVE_API_KEY"]);
        let spec = entry.spec(&entry.id, &[], &lifted.keys).unwrap();
        assert_eq!(spec, lifted.servers[0]);
        let local = lift_keys(servers_in(r"C:\tools\weather.exe --now").unwrap());
        let entry = local.entry(&local.servers[0]);
        assert_eq!((entry.needs, entry.keys.len()), (None, 0));
        assert_eq!(entry.command(), Some(r"C:\tools\weather.exe"));
    }

    #[test]
    fn what_cannot_be_used_says_why() {
        for (given, why) in [
            ("", "no command"),
            ("{\"mcpServers\": {", "EOF"),
            ("{\"a\": 1}", "there's no server in it"),
            (
                r#"{"mcpServers": {"old": {"type": "sse", "url": "https://a.example/sse"}}}"#,
                "old SSE",
            ),
        ] {
            let error = servers_in(given).unwrap_err().to_string();
            assert!(error.contains(why), "{given}: {error}");
        }
    }
}
