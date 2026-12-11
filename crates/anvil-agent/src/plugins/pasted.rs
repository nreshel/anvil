//! A tool server from what its instructions tell you to paste: the JSON for a
//! `.mcp.json`, a command line, a web address, or the line that adds it to
//! Claude Code or Codex (`claude mcp add time -- uvx mcp-server-time`).

use std::collections::BTreeMap;

use anvil_mcp::{Connection, ServerSpec, config};
use serde_json::Value;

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
