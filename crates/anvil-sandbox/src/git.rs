//! Running the `git` program.
//!
//! We call the git command line instead of linking a git library: git is
//! already installed wherever Anvil runs (it's how the projects are managed),
//! it's exactly the git the user knows, and every step can be tried by hand.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::SandboxError;

/// Runs `git -C dir args...` and returns what it printed.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, SandboxError> {
    let bytes = git_bytes(dir, args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The same, as bytes (`-z` output is split at `\0`, and some files aren't
/// UTF-8).
pub(crate) fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, SandboxError> {
    tracing::debug!(dir = %dir.display(), ?args, "git");
    let mut child = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        child.creation_flags(CREATE_NO_WINDOW);
    }
    let output = child
        .arg("-C")
        .arg(dir)
        .args(args)
        // Never wait for input (a password, an editor): there is no one to type it.
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(SandboxError::NoGit)?;
    if !output.status.success() {
        return Err(SandboxError::Git {
            command: format!("git {}", args.join(" ")),
            message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(output.stdout)
}

/// Commits everything staged, as Anvil, for a snapshot.
///
/// Snapshots are Anvil's own bookkeeping on a branch of its own that's deleted
/// when the task ends, so they don't use your identity, hooks or signing
/// (a pre-commit hook that runs the tests would run after every step).
pub(crate) fn commit(dir: &Path, message: &str) -> Result<(), SandboxError> {
    git(
        dir,
        &[
            "-c",
            "user.name=Anvil",
            "-c",
            "user.email=anvil@localhost.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--no-verify",
            "--allow-empty-message",
            "-m",
            message,
        ],
    )
    .map(drop)
}

/// The paths in `-z` output: split at each `\0`, empty pieces dropped.
pub(crate) fn paths(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|piece| !piece.is_empty())
        .map(|piece| String::from_utf8_lossy(piece).into_owned())
        .collect()
}
