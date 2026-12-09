//! A process kept running while a task runs commands (Milestone 10).
//!
//! With a WSL shell, WSL shuts down soon after the last process in it ends,
//! and starting it again costs seconds. On a machine whose systemd user
//! session fails to start, it costs about two minutes, which is what made
//! some eval runs take 4 minutes instead of 30 seconds.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Runs a command until dropped. Its input is a pipe held here: dropping
/// closes it, so a command that ends with its input (`cat`) ends too, even
/// where killing the program in front of it (`wsl.exe`) wouldn't reach it.
#[derive(Debug)]
pub struct KeepAlive {
    child: Child,
}

impl KeepAlive {
    /// Starts `command` (program, then arguments). `None` if it's empty or
    /// won't start: the commands still run, only without the head start.
    pub fn start(command: &[String]) -> Option<Self> {
        let (program, args) = command.split_first()?;
        let mut child = Command::new(program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            child.creation_flags(CREATE_NO_WINDOW);
        }
        let started = child
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match started {
            Ok(child) => {
                tracing::debug!(?command, "keep-alive started");
                Some(Self { child })
            }
            Err(error) => {
                tracing::warn!(%error, ?command, "could not start the keep-alive command");
                None
            }
        }
    }

    /// Still running?
    #[cfg(test)]
    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        // End of input: `cat` exits on its own.
        drop(self.child.stdin.take());
        for _ in 0..20 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // Didn't end with its input within half a second: stop it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::KeepAlive;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn it_runs_until_dropped_and_ends_with_its_input() {
        // Reads its input to the end, then exits: like `cat`, on every system.
        let mut alive = KeepAlive::start(&words(&["git", "hash-object", "--stdin"])).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(alive.running());
        let started = std::time::Instant::now();
        drop(alive);
        // It ended with its input, well before the half second of waiting.
        assert!(started.elapsed() < std::time::Duration::from_millis(450));
    }

    #[test]
    fn nothing_to_run_is_fine() {
        assert!(KeepAlive::start(&[]).is_none());
        assert!(KeepAlive::start(&words(&["no-such-program-anvil"])).is_none());
    }
}
