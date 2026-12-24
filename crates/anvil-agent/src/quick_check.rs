//! A check to run after each edit when you haven't chosen one: the project's
//! own quick one, if its tool is installed. `cargo check` for Rust, `go vet`
//! for Go, `ruff` for Python (only the errors that break code: syntax, and
//! names that don't exist). Small models fix errors well once they see them,
//! and this finds them while the edit is fresh, not at the end.
//!
//! Only tools that read the project as it is: the sandbox is a git worktree,
//! without `node_modules` or a virtual environment, so TypeScript and Python
//! type checkers would report what's missing there, not what the edit broke.

use std::path::Path;

/// The check Anvil found, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickCheck {
    pub command: String,
    /// The file that told: "Cargo.toml".
    pub because: &'static str,
}

/// The quick check for the project at `project`, run in `root`: the same
/// folder, or the sandbox's copy of it. None if there's none, or its tool
/// isn't installed.
pub fn quick_check(project: &Path, root: &Path) -> Option<QuickCheck> {
    quick_check_with(project, root, &on_path)
}

fn quick_check_with(
    project: &Path,
    root: &Path,
    installed: &dyn Fn(&str) -> bool,
) -> Option<QuickCheck> {
    let has = |file: &str| root.join(file).is_file();
    if has("Cargo.toml") && installed("cargo") {
        let mut command = "cargo check --quiet".to_string();
        // A sandbox has no build of its own: the project's saves building
        // every dependency again. Its own crates build apart, by their path.
        let target = project.join("target");
        if root != project && target.is_dir() {
            command += &format!(" --target-dir \"{}\"", target.display());
        }
        return Some(QuickCheck {
            command,
            because: "Cargo.toml",
        });
    }
    if has("go.mod") && installed("go") {
        return Some(QuickCheck {
            command: "go vet ./...".into(),
            because: "go.mod",
        });
    }
    let python = [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "requirements.txt",
    ];
    if let Some(file) = python.into_iter().find(|file| has(file))
        && installed("ruff")
    {
        // Syntax errors, and names that don't exist: what breaks code, not
        // style.
        return Some(QuickCheck {
            command: "ruff check --quiet --output-format concise --select E9,F63,F7,F82 .".into(),
            because: file,
        });
    }
    None
}

/// True if the program a command starts (its first word) is on the PATH, or
/// is given with its folder.
pub(crate) fn program_found(command: &str) -> bool {
    command
        .split_whitespace()
        .next()
        .is_some_and(|program| program.contains(['/', '\\']) || on_path(program))
}

/// True if `program` is on the PATH.
fn on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let mut names = vec![program.to_string()];
    if cfg!(windows) {
        names.extend(["exe", "cmd", "bat"].map(|ext| format!("{program}.{ext}")));
    }
    std::env::split_paths(&path).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn found(root: &Path, installed: &[&str]) -> Option<QuickCheck> {
        quick_check_with(root, root, &|program| installed.contains(&program))
    }

    #[test]
    fn a_missing_program_is_told_from_a_failing_one() {
        // cargo is there wherever these tests run.
        assert!(program_found("cargo check --quiet"));
        assert!(!program_found("anvil-no-such-program-8b1e --quiet"));
        assert!(!program_found(""));
    }

    #[test]
    fn each_kind_of_project_gets_its_own_quick_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(found(root, &["cargo", "go", "ruff"]), None);

        fs::write(root.join("requirements.txt"), "").unwrap();
        let python = found(root, &["ruff"]).unwrap();
        assert!(python.command.starts_with("ruff check"));
        assert_eq!(python.because, "requirements.txt");
        // Without ruff: nothing, not a check that can't run.
        assert_eq!(found(root, &["cargo", "go"]), None);

        fs::write(root.join("go.mod"), "module x").unwrap();
        assert_eq!(
            found(root, &["go", "ruff"]).unwrap().command,
            "go vet ./..."
        );

        fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        let rust = found(root, &["cargo", "go", "ruff"]).unwrap();
        assert_eq!(rust.command, "cargo check --quiet");
        assert_eq!(rust.because, "Cargo.toml");
    }

    #[test]
    fn a_sandbox_builds_with_the_project_s_dependencies() {
        let dir = tempfile::tempdir().unwrap();
        let (project, sandbox) = (dir.path().join("project"), dir.path().join("sandbox"));
        for folder in [&project, &sandbox] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("Cargo.toml"), "[package]").unwrap();
        }
        let cargo = |program: &str| program == "cargo";
        // Not built yet: nothing to share.
        let check = quick_check_with(&project, &sandbox, &cargo).unwrap();
        assert_eq!(check.command, "cargo check --quiet");
        fs::create_dir(project.join("target")).unwrap();
        let check = quick_check_with(&project, &sandbox, &cargo).unwrap();
        let target = project.join("target");
        assert_eq!(
            check.command,
            format!("cargo check --quiet --target-dir \"{}\"", target.display())
        );
        // In the project itself, its own build is the one anyway.
        let check = quick_check_with(&project, &project, &cargo).unwrap();
        assert_eq!(check.command, "cargo check --quiet");
    }

    #[test]
    fn a_program_is_found_on_the_path() {
        // Every system that runs these tests has a shell.
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(on_path(shell));
        assert!(!on_path("anvil-no-such-program-8b1e"));
    }
}
