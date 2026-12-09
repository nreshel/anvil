//! Package manifests, one line each, at the top of the repo map.
//!
//! In every probe so far the model ran `cargo test` where `cargo test -p
//! anvil-llm` was needed: it couldn't know Anvil is a workspace. These lines
//! tell it which packages exist and what they're called.

/// Whether a file name is a manifest we read.
pub fn is_manifest(file_name: &str) -> bool {
    matches!(file_name, "Cargo.toml" | "package.json" | "pyproject.toml")
}

/// One line about the manifest at `path` (shown form), or `None` if it says
/// nothing useful or can't be read.
pub fn describe(path: &str, text: &str) -> Option<String> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let about = match file_name {
        "Cargo.toml" => cargo(text),
        "package.json" => npm(text),
        "pyproject.toml" => python(text),
        _ => None,
    }?;
    Some(format!("{path}: {about}"))
}

/// "Rust package anvil-llm", "Rust workspace (members: crates/*)", or both.
fn cargo(text: &str) -> Option<String> {
    let table: toml::Table = text.parse().ok()?;
    let mut parts = Vec::new();
    if let Some(workspace) = table.get("workspace") {
        let members = string_list(workspace.get("members"));
        parts.push(if members.is_empty() {
            "Rust workspace".to_string()
        } else {
            format!("Rust workspace (members: {})", members.join(", "))
        });
    }
    if let Some(name) = table
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
    {
        parts.push(format!("Rust package {name}"));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// "npm package web (scripts: build, test)".
fn npm(text: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let name = json.get("name").and_then(serde_json::Value::as_str);
    let scripts: Vec<&str> = json
        .get("scripts")
        .and_then(serde_json::Value::as_object)
        .map(|scripts| scripts.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut about = match name {
        Some(name) => format!("npm package {name}"),
        None => "npm package".to_string(),
    };
    if !scripts.is_empty() {
        about.push_str(&format!(" (scripts: {})", scripts.join(", ")));
    }
    Some(about)
}

/// "Python project tool" (PEP 621 `[project]` or Poetry's `[tool.poetry]`).
fn python(text: &str) -> Option<String> {
    let table: toml::Table = text.parse().ok()?;
    let name = table
        .get("project")
        .and_then(|project| project.get("name"))
        .or_else(|| {
            table
                .get("tool")
                .and_then(|tool| tool.get("poetry"))
                .and_then(|poetry| poetry.get("name"))
        })
        .and_then(toml::Value::as_str)?;
    Some(format!("Python project {name}"))
}

fn string_list(value: Option<&toml::Value>) -> Vec<&str> {
    value
        .and_then(toml::Value::as_array)
        .map(|items| items.iter().filter_map(toml::Value::as_str).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_workspaces_and_packages() {
        let root = "[workspace]\nmembers = [\"crates/*\"]\n";
        assert_eq!(
            describe("Cargo.toml", root).unwrap(),
            "Cargo.toml: Rust workspace (members: crates/*)"
        );
        let member = "[package]\nname = \"anvil-llm\"\nversion = \"0.1.0\"\n";
        assert_eq!(
            describe("crates/anvil-llm/Cargo.toml", member).unwrap(),
            "crates/anvil-llm/Cargo.toml: Rust package anvil-llm"
        );
        let both = "[workspace]\n[package]\nname = \"app\"\n";
        assert_eq!(
            describe("Cargo.toml", both).unwrap(),
            "Cargo.toml: Rust workspace; Rust package app"
        );
    }

    #[test]
    fn npm_and_python() {
        let json = r#"{"name": "web", "scripts": {"build": "vite build", "test": "vitest"}}"#;
        assert_eq!(
            describe("web/package.json", json).unwrap(),
            "web/package.json: npm package web (scripts: build, test)"
        );
        let pep621 = "[project]\nname = \"tool\"\n";
        assert_eq!(
            describe("pyproject.toml", pep621).unwrap(),
            "pyproject.toml: Python project tool"
        );
        let poetry = "[tool.poetry]\nname = \"old\"\n";
        assert!(describe("pyproject.toml", poetry).unwrap().ends_with("old"));
    }

    #[test]
    fn broken_or_empty_manifests_say_nothing() {
        assert_eq!(describe("Cargo.toml", "not [ toml"), None);
        assert_eq!(describe("Cargo.toml", "[dependencies]\n"), None);
        assert_eq!(describe("pyproject.toml", "[build-system]\n"), None);
    }
}
