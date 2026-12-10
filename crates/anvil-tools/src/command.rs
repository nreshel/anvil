//! run_command: runs a command line in the project folder, through the shell
//! from anvil.toml, with a time limit and an output limit.
//!
//! A command's exit code is not an error here: "3 tests failed" is exactly what
//! the model needs to see. Errors are for when we couldn't run it at all.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::ToolError;
use crate::paths::ProjectRoot;
use crate::shell::{is_wsl, shell_name};
use crate::text::{cut_line, human_size};
use crate::{Settings, ToolOutput};

/// How the command ended.
enum Ended {
    /// It finished by itself. The exit code is `None` if a signal stopped it (Linux).
    Exited(Option<i32>),
    TimedOut,
    Cancelled,
}

/// What a hook gets besides its command line.
pub(crate) struct Hook<'a> {
    /// What happened, as JSON.
    pub(crate) input: Vec<u8>,
    /// Variables with a folder in each.
    pub(crate) folders: &'a [(&'a str, &'a Path)],
}

pub(crate) async fn run_command(
    root: &ProjectRoot,
    settings: &Settings,
    command: &str,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    execute(root, settings, command, None, cancel).await
}

pub(crate) async fn execute(
    root: &ProjectRoot,
    settings: &Settings,
    command: &str,
    given: Option<Hook<'_>>,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let hook = given.is_some();
    // `split_first`: the first element and the rest, or None for an empty list.
    let Some((program, shell_args)) = settings.shell.split_first() else {
        return Err(ToolError::Shell {
            program: "(nothing)".into(),
            reason: "[tools] shell is empty".into(),
        });
    };
    // The command line goes to the shell as ONE argument; the shell splits it.
    // That's how `&&`, pipes and quotes in the model's command keep working.
    let mut process = Command::new(program);
    let mut line = command.to_string();
    if let Some(hook) = &given {
        set_folders(&mut process, &mut line, &settings.shell, hook.folders);
    }
    process
        .args(shell_args)
        .arg(&line)
        .current_dir(root.dir())
        // No input: a command that asks a question gets "end of input" instead
        // of waiting forever for an answer nobody will type.
        .stdin(if hook { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // If this function is left early (an error, or the agent dropping the
        // future), the child is killed rather than left running.
        .kill_on_drop(true);
    prepare(&mut process);

    let started = Instant::now();
    let mut child = process.spawn().map_err(|error| ToolError::Shell {
        program: program.clone(),
        reason: error.to_string(),
    })?;
    tracing::debug!(pid = child.id(), command, "command started");
    if let (Some(hook), Some(mut stdin)) = (given, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = stdin.write_all(&hook.input).await;
        });
    }
    let stdout = read_in_background(child.stdout.take(), settings.command_max_output_bytes);
    let stderr = read_in_background(child.stderr.take(), settings.command_max_output_bytes);

    // Wait for whichever comes first. The losers are dropped: the timer stops,
    // and `child.wait()` simply stops waiting (the process keeps running, which
    // is why we kill it below).
    let ended = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => Ended::Exited(status.code()),
            Err(error) => return Err(ToolError::io("wait for", command, &error)),
        },
        () = tokio::time::sleep(settings.command_timeout) => Ended::TimedOut,
        () = cancel.cancelled() => Ended::Cancelled,
    };
    if !matches!(ended, Ended::Exited(_)) {
        kill_tree(&mut child).await;
    }
    let seconds = started.elapsed().as_secs_f64();
    let stdout = collect(stdout).await;
    let stderr = collect(stderr).await;

    let exit_code = match ended {
        Ended::Exited(code) => code,
        _ => None,
    };
    let (status, short) = match ended {
        Ended::Cancelled => return Err(ToolError::Cancelled),
        Ended::TimedOut => (
            format!(
                // `{:.1}` keeps sub-second limits honest ("0.5 s", not "0 s").
                "stopped after {:.1} s: still running at the time limit ([tools] command_timeout_secs)",
                settings.command_timeout.as_secs_f64()
            ),
            "timed out".to_string(),
        ),
        Ended::Exited(Some(code)) => (format!("exit code {code}"), format!("exit {code}")),
        Ended::Exited(None) => ("ended by a signal".to_string(), "signal".to_string()),
    };
    if hook {
        return Ok(ToolOutput {
            summary: status,
            text: if exit_code == Some(0) { stdout } else { stderr },
            exit_code,
        });
    }
    let mut text = format!("$ {command}\n{status}");
    for (name, output) in [("stdout", &stdout), ("stderr", &stderr)] {
        let output = output.trim_end();
        if !output.is_empty() {
            text.push_str(&format!("\n--- {name} ---\n{output}"));
        }
    }
    if stdout.trim().is_empty() && stderr.trim().is_empty() {
        text.push_str("\n(no output)");
    }
    Ok(ToolOutput {
        summary: format!("Ran `{}`: {short} in {seconds:.1} s", cut_line(command, 80)),
        text,
        exit_code,
    })
}

/// Sets a variable for each folder, the way the shell can use it.
fn set_folders(
    process: &mut Command,
    line: &mut String,
    shell: &[String],
    folders: &[(&str, &Path)],
) {
    for (name, folder) in folders {
        process.env(name, folder);
    }
    // Linux programs in WSL only get the variables WSLENV names; its `/p`
    // turns a Windows path into the one they know ("/mnt/c/...").
    if is_wsl(shell) && !folders.is_empty() {
        let mut names = std::env::var("WSLENV").unwrap_or_default();
        for (name, _) in folders {
            if !names.is_empty() {
                names.push(':');
            }
            names.push_str(&format!("{name}/p"));
        }
        process.env("WSLENV", names);
    }
    // Hooks are written for bash, where `${NAME}` is a variable. Here it isn't.
    if ["cmd", "powershell", "pwsh"].contains(&shell_name(shell).as_str()) {
        for (name, folder) in folders {
            *line = line.replace(&format!("${{{name}}}"), &folder.display().to_string());
        }
    }
}

/// Settings that differ by system. `#[cfg]` keeps only the right block when
/// compiling, so the Windows-only method doesn't even exist on Linux.
fn prepare(process: &mut Command) {
    // Windows: no console window pops up for the command (the GUI, Milestone 9,
    // has no console to share).
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        process.creation_flags(CREATE_NO_WINDOW);
    }
    // Linux and macOS: a process group of its own, so `kill_tree` can stop the
    // command together with everything it started.
    #[cfg(unix)]
    {
        process.process_group(0);
    }
}

/// Stops the command *and everything it started*. Killing only the shell would
/// leave its children running: `bash -c "cargo test"` starts cargo, which starts
/// the test program.
async fn kill_tree(child: &mut Child) {
    if let Some(id) = child.id() {
        // Windows: `taskkill /T` stops the whole tree. For WSL, stopping wsl.exe
        // also stops the Linux side (we tested this).
        #[cfg(windows)]
        let mut killer = {
            let mut killer = Command::new("taskkill");
            killer.args(["/T", "/F", "/PID", &id.to_string()]);
            killer
        };
        // Linux and macOS: a negative id means "the whole process group".
        #[cfg(unix)]
        let mut killer = {
            let mut killer = Command::new("kill");
            killer.args(["-KILL", "--", &format!("-{id}")]);
            killer
        };
        prepare(&mut killer);
        let result = killer
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if let Err(error) = result {
            tracing::warn!(%error, "could not stop the command's process tree");
        }
    }
    // The shell itself, in case the above failed. This also waits for it to exit.
    if let Err(error) = child.kill().await {
        tracing::debug!(%error, "the command had already exited");
    }
}

/// Reads a pipe into a [`Capture`] on a task of its own, so stdout and stderr are
/// read at the same time. (Reading one to the end first can hang: if the command
/// fills the other pipe's buffer, it waits for us, and we wait for it.)
///
/// The task owns its `Capture` and hands it back when it finishes: that's what
/// the `JoinHandle<Capture>` returns when awaited.
fn read_in_background<R>(pipe: Option<R>, limit: usize) -> Option<JoinHandle<Capture>>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut pipe = pipe?;
    Some(tokio::spawn(async move {
        let mut capture = Capture::new(limit);
        let mut buffer = [0u8; 8192];
        loop {
            // `read` returns 0 at the end of the stream: when the command, and
            // everything it started, has closed its end of the pipe.
            match pipe.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(n) => capture.push(&buffer[..n]),
            }
        }
        capture
    }))
}

/// Waits for a reader task and takes its text. A process the command left
/// running in the background can hold the pipe open forever; we don't wait for it.
async fn collect(reader: Option<JoinHandle<Capture>>) -> String {
    let Some(mut reader) = reader else {
        return String::new();
    };
    match tokio::time::timeout(Duration::from_secs(2), &mut reader).await {
        Ok(Ok(capture)) => capture.into_text(),
        Ok(Err(_)) => "[the output could not be read]".to_string(),
        Err(_) => {
            reader.abort();
            "[output not read: a process the command started still holds it open]".to_string()
        }
    }
}

/// Keeps the start and the end of a stream that may be huge: the first half of
/// `limit` bytes, and a sliding window over the last half. What the command was
/// doing is at the start; errors and summaries are at the end.
#[derive(Debug)]
struct Capture {
    head: Vec<u8>,
    /// A `VecDeque` ("double-ended queue") adds at the back and drops from the
    /// front cheaply, which is what a sliding window needs.
    tail: VecDeque<u8>,
    half: usize,
    /// Bytes dropped from the middle.
    cut: usize,
}

impl Capture {
    fn new(limit: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            half: (limit / 2).max(1),
            cut: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let room = self.half.saturating_sub(self.head.len()).min(bytes.len());
        let (to_head, rest) = bytes.split_at(room);
        self.head.extend_from_slice(to_head);
        self.tail.extend(rest);
        if self.tail.len() > self.half {
            let extra = self.tail.len() - self.half;
            self.tail.drain(..extra);
            self.cut += extra;
        }
    }

    fn into_text(self) -> String {
        let mut bytes = self.head;
        if self.cut > 0 {
            let note = format!(
                "\n[... {} cut from the middle ...]\n",
                human_size(self.cut as u64)
            );
            bytes.extend_from_slice(note.as_bytes());
        }
        bytes.extend(self.tail);
        // A cut can split a multi-byte character; "lossy" shows that as �.
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tokio_util::sync::CancellationToken;

    use super::{Capture, run_command};
    use crate::fixture::Fixture;
    use crate::{ToolError, ToolOutput};

    async fn run(fx: &Fixture, command: &str) -> Result<ToolOutput, ToolError> {
        run_command(fx.root(), fx.settings(), command, &CancellationToken::new()).await
    }

    /// The same idea in each test shell: cmd.exe on Windows, sh elsewhere.
    fn pick(windows: &'static str, unix: &'static str) -> &'static str {
        if cfg!(windows) { windows } else { unix }
    }

    /// Something that runs for 30 seconds unless stopped.
    fn slow() -> &'static str {
        pick("ping -n 30 127.0.0.1 >NUL", "sleep 30")
    }

    #[tokio::test]
    async fn output_and_exit_code_come_back() {
        let fx = Fixture::new();
        let out = run(&fx, "echo hello").await.unwrap();
        assert_eq!(out.text, "$ echo hello\nexit code 0\n--- stdout ---\nhello");
        assert!(
            out.summary.starts_with("Ran `echo hello`: exit 0 in "),
            "{}",
            out.summary
        );

        // A failing command is a result, not an error.
        let out = run(&fx, "exit 3").await.unwrap();
        assert_eq!(out.text, "$ exit 3\nexit code 3\n(no output)");
    }

    #[tokio::test]
    async fn stderr_is_kept_apart() {
        let fx = Fixture::new();
        let out = run(&fx, "echo oops 1>&2").await.unwrap();
        assert!(out.text.ends_with("--- stderr ---\noops"), "{}", out.text);
    }

    #[tokio::test]
    async fn it_runs_in_the_project_folder() {
        let fx = Fixture::new();
        let out = run(&fx, pick("cd", "pwd")).await.unwrap();
        let name = fx
            .dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(out.text.contains(&name), "{}", out.text);
    }

    #[tokio::test]
    async fn a_slow_command_is_stopped_at_the_time_limit() {
        let fx = Fixture::with(|s| s.command_timeout = Duration::from_secs(1));
        let started = Instant::now();
        let out = run(&fx, slow()).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(out.text.contains("stopped after 1.0 s"), "{}", out.text);
        assert!(out.summary.contains("timed out"), "{}", out.summary);
    }

    #[tokio::test]
    async fn ctrl_c_stops_a_command() {
        let fx = Fixture::new();
        let cancel = CancellationToken::new();
        // A clone shares the same "stop" signal; the task fires it after 300 ms.
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stopper.cancel();
        });
        let started = Instant::now();
        let result = run_command(fx.root(), fx.settings(), slow(), &cancel).await;
        assert_eq!(result, Err(ToolError::Cancelled));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn long_output_keeps_its_start_and_end() {
        let fx = Fixture::with(|s| s.command_max_output_bytes = 200);
        let out = run(
            &fx,
            pick(
                "for /L %i in (1,1,500) do @echo line %i",
                "for i in $(seq 1 500); do echo line $i; done",
            ),
        )
        .await
        .unwrap();
        assert!(out.text.contains("--- stdout ---\nline 1"), "{}", out.text);
        assert!(out.text.contains("cut from the middle"), "{}", out.text);
        assert!(out.text.ends_with("line 500"), "{}", out.text);
    }

    #[tokio::test]
    async fn a_missing_shell_is_a_setup_error() {
        let fx = Fixture::with(|s| s.shell = vec!["no-such-shell-for-anvil".into(), "-c".into()]);
        let error = run(&fx, "echo hi").await.unwrap_err();
        assert!(matches!(error, ToolError::Shell { .. }), "{error}");
    }

    #[tokio::test]
    async fn a_hook_gets_its_input_and_its_folders() {
        let fx = Fixture::new();
        let plugin = tempfile::tempdir().unwrap();
        std::fs::write(plugin.path().join("word.txt"), "from the plugin").unwrap();
        let folders = [("CLAUDE_PLUGIN_ROOT", plugin.path())];
        let run = async |command: &str| {
            let cancel = CancellationToken::new();
            fx.toolbox
                .hook(command, b"from anvil\n".to_vec(), 20, &folders, &cancel)
                .await
                .unwrap()
        };
        let read = pick(
            "type ${CLAUDE_PLUGIN_ROOT}\\word.txt",
            "cat \"${CLAUDE_PLUGIN_ROOT}/word.txt\"",
        );
        assert_eq!(run(read).await.text.trim(), "from the plugin");
        assert_eq!(
            run(pick("sort", "cat")).await.text.trim(),
            "from anvil",
            "its input"
        );
        // A failure gives what it wrote as an error, and its exit code.
        let failed = run("echo no 1>&2 && exit 2").await;
        assert_eq!(
            (failed.text.trim(), failed.exit_code),
            ("no", Some(2)),
            "{failed:?}"
        );
    }

    #[test]
    fn capture_keeps_head_and_tail() {
        let mut capture = Capture::new(10); // 5 bytes each side
        capture.push(b"abc");
        capture.push(b"defghij");
        capture.push(b"klmnop");
        assert_eq!(
            capture.into_text(),
            "abcde\n[... 6 B cut from the middle ...]\nlmnop"
        );
    }

    /// The shell from anvil.toml, end to end. Ignored by default because it needs
    /// WSL; run it with `cargo test -p anvil-tools -- --ignored`.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs WSL; run with: cargo test -p anvil-tools -- --ignored"]
    async fn wsl_gets_the_command_with_its_quotes_intact() {
        let fx = Fixture::with(|s| {
            s.shell = ["wsl.exe", "-e", "bash", "-lc"].map(String::from).to_vec();
        });
        let out = run(
            &fx,
            r#"printf '%s|' "two  spaces" 'no $HOME here' && echo && pwd"#,
        )
        .await
        .unwrap();
        assert!(
            out.text.contains("two  spaces|no $HOME here|"),
            "{}",
            out.text
        );
        assert!(out.text.contains("/mnt/"), "{}", out.text);

        // A hook's folders arrive as Linux paths, spaces and all.
        let plugin = tempfile::tempdir().unwrap();
        let folder = plugin.path().join("my plugin");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("say.py"),
            "import sys\nprint(sys.stdin.read())\n",
        )
        .unwrap();
        let out = fx
            .toolbox
            .hook(
                r#"python3 "${CLAUDE_PLUGIN_ROOT}/say.py""#,
                b"from anvil".to_vec(),
                20,
                &[("CLAUDE_PLUGIN_ROOT", folder.as_path())],
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.text.trim(), "from anvil", "{out:?}");
        // The path written out reaches the same place.
        let path = crate::shell_path(&fx.settings().shell, &folder.join("say.py"));
        let out = run(&fx, &format!("cat '{path}'")).await.unwrap();
        assert!(out.text.contains("import sys"), "{}", out.text);
    }
}
