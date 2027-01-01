//! The tool servers a plugin brings: the ones in its `.mcp.json`.
//!
//! Reading one starts nothing. Each needs your yes first, like a hook, and
//! asks again when its settings or the plugin's code changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anvil_mcp::{Connection, Keeper, Limits, McpError, Server, ServerSpec, config};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Plugin, keys, part};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolServer {
    pub spec: ServerSpec,
    /// Identifies its settings together with the code it can run (a hash).
    pub fingerprint: String,
    /// The tools it had when it was last tried. Empty: it wasn't yet.
    pub tools: Vec<ToolInfo>,
    /// Its tools you switched off, by its own names for them: the model
    /// isn't given them.
    pub off: BTreeSet<String>,
    /// You want it kept running between messages, instead of started for
    /// each one ([`crate::RunningServers`]).
    pub keep: bool,
    /// You signed in to it. Whether that still works, only it can say.
    pub signed_in: bool,
}

impl ToolServer {
    /// The tools it had when it was last tried that are on.
    pub fn tools_on(&self) -> impl Iterator<Item = &ToolInfo> {
        self.tools
            .iter()
            .filter(|tool| !self.off.contains(&tool.name))
    }
}

impl Plugin {
    /// Finds its servers: in the manifest itself, in the file it names, or in
    /// the usual ones.
    pub(super) fn find_servers(&mut self, manifest: &Value) {
        let mut files: Vec<Value> = Vec::new();
        match &manifest["mcpServers"] {
            Value::Null => {}
            own @ Value::Object(_) => files.push(serde_json::json!({ "mcpServers": own })),
            named => {
                for path in self.named(named) {
                    files.extend(self.json(&path));
                }
            }
        }
        for path in [".mcp.json", "mcp.json"] {
            files.extend(self.json(&self.dir.join(path)));
        }
        for file in files {
            let (servers, problems) = config::parse(&file);
            for spec in servers {
                if self
                    .servers
                    .iter()
                    .all(|known| known.spec.name != spec.name)
                {
                    self.servers.push(ToolServer {
                        spec,
                        fingerprint: String::new(),
                        tools: Vec::new(),
                        off: BTreeSet::new(),
                        keep: false,
                        signed_in: false,
                    });
                }
            }
            if let Some(problem) = problems.into_iter().next() {
                self.problem.get_or_insert(problem);
            }
        }
    }

    /// Its servers' fingerprints. `code`: the hash of the plugin's code.
    pub(super) fn print_servers(&mut self, code: &[u8]) {
        for server in &mut self.servers {
            let mut hash = Sha256::new();
            part(&mut hash, code);
            let settings = ServerSpec::to_json(std::slice::from_ref(&server.spec));
            part(&mut hash, settings.to_string().as_bytes());
            let print = hash.finalize();
            server.fingerprint = print.iter().map(|byte| format!("{byte:02x}")).collect();
        }
    }

    /// How your answer about a server is remembered.
    pub fn server_key(&self, server: &ToolServer) -> String {
        let (name, shown) = (&server.spec.name, server.spec.connection.shown());
        format!("{} server {name} {shown}", self.name)
    }

    /// A server's connection with the places in it filled in: the plugin's
    /// folders, the project's, its keys and your environment variables.
    pub fn connection(&self, server: &ToolServer, project: &Path) -> Result<Connection, McpError> {
        let keys = |name: &str| keys::get(&self.name, name);
        filled(&server.spec, [&self.dir, &self.data, project], &keys)
    }

    /// Where your sign-in to a server is kept, if you signed in.
    pub fn sign_in(&self, server: &ToolServer) -> Keeper {
        keys::sign_in(&self.name, &server.spec.name)
    }

    /// Starts a server, asks what tools it has, and ends it again.
    pub async fn try_server(
        &self,
        server: &ToolServer,
        project: &Path,
    ) -> Result<Vec<ToolInfo>, McpError> {
        let connection = self.connection(server, project)?;
        let signed_in = self.sign_in(server);
        tools_of(&server.spec.name, &connection, project, &signed_in).await
    }
}

/// `spec` with the places in it filled in. `folders`: the plugin's own, the
/// one for its data, and the project. Then `keys` (from the system's key
/// store), then your environment variables.
pub(super) fn filled(
    spec: &ServerSpec,
    [dir, data, project]: [&Path; 3],
    keys: &dyn Fn(&str) -> Option<String>,
) -> Result<Connection, McpError> {
    let folders = BTreeMap::from([
        ("CLAUDE_PLUGIN_ROOT", dir),
        ("CLAUDE_PLUGIN_DATA", data),
        ("CLAUDE_PROJECT_DIR", project),
        ("PLUGIN_ROOT", dir),
        ("PLUGIN_DATA", data),
    ]);
    // It runs on this computer itself, not in the shell for commands, so
    // the paths stay as Windows writes them.
    let shown = |path: &Path| path.display().to_string();
    let value = |name: &str| match folders.get(name) {
        Some(folder) => Some(shown(folder)),
        None => keys(name).or_else(|| std::env::var(name).ok()),
    };
    let mut connection = spec.connection.fill(&value)?;
    if let Connection::Command { env, .. } = &mut connection {
        for (name, folder) in folders {
            env.entry(name.to_string()).or_insert_with(|| shown(folder));
        }
    }
    Ok(connection)
}

/// A tool a server has, for people, and about how much of every prompt it
/// takes once it's on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    /// The server's own name for it.
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub tokens: usize,
}

impl ToolInfo {
    /// `tool` as the model is shown it, measured roughly: a token is about
    /// four characters of JSON.
    pub(super) fn of(server: &str, tool: &anvil_mcp::Tool) -> Self {
        let name = crate::extras::named(&format!("{server}__{}", tool.name));
        let (shown, _) = crate::extras::entry(&name, &tool.description, &tool.schema);
        Self {
            name: tool.name.clone(),
            title: tool.title.clone(),
            description: tool.description.lines().next().unwrap_or_default().into(),
            tokens: shown.to_string().chars().count().div_ceil(4),
        }
    }
}

/// Starts a server with `connection`, asks what tools it has, and ends it.
pub(super) async fn tools_of(
    name: &str,
    connection: &Connection,
    folder: &Path,
    signed_in: &Keeper,
) -> Result<Vec<ToolInfo>, McpError> {
    let limits = Limits {
        start: Duration::from_secs(90),
        call: Duration::from_secs(30),
        result: 1000,
    };
    let cancel = anvil_llm::CancellationToken::new();
    let running = Server::connect(connection, folder, limits, Some(signed_in), &cancel).await?;
    let tools = running.tools().iter().map(|tool| ToolInfo::of(name, tool));
    let tools = tools.collect();
    running.close().await;
    Ok(tools)
}
