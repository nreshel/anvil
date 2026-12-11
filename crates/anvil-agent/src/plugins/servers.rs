//! The tool servers a plugin brings: the ones in its `.mcp.json`.
//!
//! Reading one starts nothing. Each needs your yes first, like a hook, and
//! asks again when its settings or the plugin's code changed.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anvil_mcp::{Connection, Limits, McpError, Server, ServerSpec, config};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Plugin, part};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolServer {
    pub spec: ServerSpec,
    /// Identifies its settings together with the code it can run (a hash).
    pub fingerprint: String,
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
    /// folders, the project's, and your environment variables.
    pub fn connection(&self, server: &ToolServer, project: &Path) -> Result<Connection, McpError> {
        let folders = BTreeMap::from([
            ("CLAUDE_PLUGIN_ROOT", self.dir.as_path()),
            ("CLAUDE_PLUGIN_DATA", &self.data),
            ("CLAUDE_PROJECT_DIR", project),
            ("PLUGIN_ROOT", &self.dir),
            ("PLUGIN_DATA", &self.data),
        ]);
        // It runs on this computer itself, not in the shell for commands, so
        // the paths stay as Windows writes them.
        let shown = |path: &Path| path.display().to_string();
        let value = |name: &str| match folders.get(name) {
            Some(folder) => Some(shown(folder)),
            None => std::env::var(name).ok(),
        };
        let mut connection = server.spec.connection.fill(&value)?;
        if let Connection::Command { env, .. } = &mut connection {
            for (name, folder) in folders {
                env.entry(name.to_string()).or_insert_with(|| shown(folder));
            }
        }
        Ok(connection)
    }

    /// Starts a server, asks what tools it has, and ends it again. The names
    /// of those tools, for people.
    pub async fn try_server(
        &self,
        server: &ToolServer,
        project: &Path,
    ) -> Result<Vec<String>, McpError> {
        let connection = self.connection(server, project)?;
        let limits = Limits {
            start: Duration::from_secs(90),
            call: Duration::from_secs(30),
            result: 1000,
        };
        let cancel = anvil_llm::CancellationToken::new();
        let running = Server::connect(&connection, project, limits, &cancel).await?;
        let tools = running.tools().iter().map(|tool| tool.title.clone());
        let tools = tools.collect();
        running.close().await;
        Ok(tools)
    }
}
