//! A notification from the system, for when you aren't looking at Anvil. The
//! window shows the same: one that can't be shown is only logged.

use std::process::{Command, Stdio};

/// Shows `text` under `title`, and waits until the system has it.
pub fn show(title: &str, text: &str) -> Result<(), String> {
    let mut command = command(title, text);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr);
    Err(why.trim().chars().take(400).collect())
}

/// `osascript`, which every Mac has: the system's own way for apps needs a
/// signature from Apple. The words are arguments, never a part of the script.
#[cfg(target_os = "macos")]
fn command(title: &str, text: &str) -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    for line in [
        "on run said",
        "display notification (item 2 of said) with title (item 1 of said) sound name \"Glass\"",
        "end run",
    ] {
        command.args(["-e", line]);
    }
    command.args(["--", title, text]);
    command
}

/// Windows shows them for programs it knows by a name, which the script gives
/// it. The words are in the environment, never a part of the script.
#[cfg(windows)]
fn command(title: &str, text: &str) -> Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let program =
        std::path::Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    let mut command = Command::new(program);
    command.args(["-NoProfile", "-NonInteractive", "-InputFormat", "None"]);
    command.args(["-Command", include_str!("notify.ps1")]);
    command.env("ANVIL_TITLE", title).env("ANVIL_TEXT", text);
    command
}

#[cfg(not(any(windows, target_os = "macos")))]
fn command(title: &str, text: &str) -> Command {
    let mut command = Command::new("notify-send");
    command.args(["--app-name=Anvil", "--", title, text]);
    command
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    /// The system takes it, whatever is in the words.
    #[test]
    fn the_system_shows_it() {
        let text = "Call Zoë \"at 10\" <b>&</b> $(whoami) '; `x` 日本";
        super::show("Anvil", text).unwrap();
    }
}
