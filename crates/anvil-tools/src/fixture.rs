//! A small fake project in a temporary folder, for the tools' tests.
//!
//! `tempfile::TempDir` deletes its folder when it's dropped (when the test ends,
//! even if it fails). That's RAII: the cleanup is tied to the value's lifetime,
//! so no test can forget it.

use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;

use crate::{ProjectRoot, Settings, Toolbox};

pub const MAIN_RS: &str = "\
mod config;
mod util;

fn main() {
    let config = config::parse_config(\"demo.toml\");
    println!(\"{} -> {}\", config.name, util::double(21));
}
";

/// 13 lines. `retries: 3 }` appears twice on purpose (lines 8 and 12).
pub const CONFIG_RS: &str = "\
pub struct Config {
    pub name: String,
    pub retries: u32,
}

pub fn parse_config(path: &str) -> Config {
    let name = path.trim_end_matches(\".toml\").to_string();
    Config { name, retries: 3 }
}

pub fn default_config() -> Config {
    Config { name: \"default\".to_string(), retries: 3 }
}
";

const FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    (
        "README.md",
        "# Demo\n\nA tiny project for testing Anvil's tools.\n",
    ),
    (".gitignore", "target/\n*.log\n"),
    ("src/main.rs", MAIN_RS),
    ("src/config.rs", CONFIG_RS),
    (
        "src/util/mod.rs",
        "pub fn double(x: i32) -> i32 {\n    x * 2\n}\n",
    ),
    ("notes/ünïcode.md", "Ünïcode names work too.\n"),
    // Hidden by .gitignore; both mention parse_config, so search must skip them.
    ("target/debug/demo.txt", "build output: parse_config\n"),
    ("build.log", "a log that mentions parse_config\n"),
    // Not a real repository, but the tools must never look inside.
    (".git/HEAD", "ref: refs/heads/main parse_config\n"),
];

pub struct Fixture {
    pub dir: TempDir,
    pub toolbox: Toolbox,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with(|_| {})
    }

    /// A fixture with some settings changed, e.g. `Fixture::with(|s| s.read_max_lines = 5)`.
    /// `impl FnOnce(&mut Settings)`: any closure that changes the settings once.
    pub fn with(change: impl FnOnce(&mut Settings)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in FILES {
            write(dir.path(), path, content.as_bytes());
        }
        // A PNG header: has 0 bytes, so it counts as binary.
        write(
            dir.path(),
            "assets/logo.png",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
        );
        // Windows line endings, which edit must keep.
        write(
            dir.path(),
            "windows.txt",
            b"first line\r\nsecond line\r\nthird line\r\n",
        );

        let mut settings = settings();
        change(&mut settings);
        let toolbox = Toolbox::new(dir.path(), settings).unwrap();
        Self { dir, toolbox }
    }

    pub fn root(&self) -> &ProjectRoot {
        &self.toolbox.root
    }

    pub fn settings(&self) -> &Settings {
        &self.toolbox.settings
    }

    /// A file's content now (after a tool ran), with Windows line endings intact.
    pub fn read(&self, path: &str) -> String {
        String::from_utf8(std::fs::read(self.dir.path().join(path)).unwrap()).unwrap()
    }
}

fn write(root: &Path, path: &str, content: &[u8]) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// Test settings: small limits, so tests can hit them with small files.
fn settings() -> Settings {
    Settings {
        read_max_lines: 50,
        max_line_chars: 120,
        list_max_entries: 50,
        search_max_matches: 20,
        fuzzy_min_similarity: 0.9,
        shell: test_shell(),
        command_timeout: Duration::from_secs(20),
        command_max_output_bytes: 4000,
        keep_alive: Vec::new(),
    }
}

/// A shell every machine has, so the tests don't depend on WSL or Git Bash.
#[cfg(windows)]
fn test_shell() -> Vec<String> {
    vec!["cmd".into(), "/C".into()]
}

#[cfg(not(windows))]
fn test_shell() -> Vec<String> {
    vec!["sh".into(), "-c".into()]
}
