//! The MCP Registry: a public list of tool servers, kept by the makers of MCP
//! at <https://registry.modelcontextprotocol.io>. Anyone can add one; the
//! registry only checks that the name's first part (`io.github.someone`,
//! `com.example`) is theirs.
//!
//! [`search`] asks it for servers whose names have some text in them. What it
//! sends is that text, nothing else.

use std::time::Duration;

use reqwest::Url;
use serde_json::Value;

use crate::McpError;

pub const ADDRESS: &str = "https://registry.modelcontextprotocol.io";

/// Servers it has, as it describes them (its `server.json`), and where the
/// next ones start if there are more.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub servers: Vec<Value>,
    pub next: Option<String>,
}

/// Up to `limit` servers whose names have `text` in them, from `after` on (a
/// page's `next`). Only the newest version of each, and only those that
/// aren't withdrawn.
pub async fn search(text: &str, after: Option<&str>, limit: usize) -> Result<Page, McpError> {
    let address = address(ADDRESS, text, after, limit)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("Anvil/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| McpError::Address(error.to_string()))?;
    let failed = |error: reqwest::Error| {
        McpError::Address(format!("the MCP Registry didn't answer: {error}"))
    };
    let response = client.get(address).send().await.map_err(failed)?;
    let response = response.error_for_status().map_err(failed)?;
    let json: Value = response.json().await.map_err(failed)?;
    Ok(page_of(&json))
}

/// Where to ask, at `base`.
pub fn address(base: &str, text: &str, after: Option<&str>, limit: usize) -> Result<Url, McpError> {
    let limit = limit.clamp(1, 100).to_string();
    let mut asked = vec![
        ("search", text.trim()),
        ("version", "latest"),
        ("limit", limit.as_str()),
    ];
    if let Some(after) = after {
        asked.push(("cursor", after));
    }
    Url::parse_with_params(&format!("{base}/v0/servers"), &asked)
        .map_err(|error| McpError::Address(error.to_string()))
}

/// The servers in one of its answers. Those it says were withdrawn, or that
/// don't look like a server, are left out.
pub fn page_of(json: &Value) -> Page {
    let listed = json["servers"].as_array().into_iter().flatten();
    let servers = listed
        .filter(|listed| {
            let official = &listed["_meta"]["io.modelcontextprotocol.registry/official"];
            official["status"]
                .as_str()
                .is_none_or(|status| status == "active")
        })
        .map(|listed| listed["server"].clone())
        .filter(|server| server["name"].is_string())
        .collect();
    let next = json["metadata"]["nextCursor"].as_str();
    Page {
        servers,
        next: next.filter(|next| !next.is_empty()).map(String::from),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn it_asks_for_the_newest_versions_with_the_text() {
        let asked = address(ADDRESS, " brave search ", None, 500).unwrap();
        assert_eq!(
            asked.as_str(),
            "https://registry.modelcontextprotocol.io/v0/servers?search=brave+search\
             &version=latest&limit=100"
        );
        let more = address(ADDRESS, "a&b", Some("io.github.x/y:1.0.0"), 30).unwrap();
        assert!(
            more.as_str()
                .ends_with("search=a%26b&version=latest&limit=30&cursor=io.github.x%2Fy%3A1.0.0"),
            "{more}"
        );
    }

    #[test]
    fn withdrawn_servers_are_left_out() {
        let status =
            |status: &str| json!({"io.modelcontextprotocol.registry/official": {"status": status}});
        let page = page_of(&json!({
            "servers": [
                {"server": {"name": "io.github.a/one"}, "_meta": status("active")},
                {"server": {"name": "io.github.a/two"}, "_meta": status("deprecated")},
                {"server": {"name": "io.github.a/three"}},
                {"server": {"description": "No name."}},
            ],
            "metadata": {"nextCursor": "io.github.a/three:1.0.0", "count": 4},
        }));
        let names: Vec<_> = page
            .servers
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["io.github.a/one", "io.github.a/three"]);
        assert_eq!(page.next.as_deref(), Some("io.github.a/three:1.0.0"));
        assert_eq!(page_of(&json!({"servers": []})), Page::default());
    }

    /// Asks the real registry, to see that its answers still look like this.
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn the_real_registry_answers() {
        let page = search("filesystem", None, 20).await.unwrap();
        assert!(
            page.servers
                .iter()
                .any(|server| server["name"] == "io.github.modelcontextprotocol/server-filesystem"),
            "{page:?}"
        );
    }
}
