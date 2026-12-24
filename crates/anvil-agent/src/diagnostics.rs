//! Diagnostics after every edit, from the language's own server.
//!
//! Small models fix errors well once they see them. The verify command shows
//! them too, but only after a whole build, and as the compiler prints them.
//! A language server has the project loaded, and answers for the one file
//! that changed in a moment, each error on its line:
//!
//! ```text
//! rust-analyzer: 1 error in src/lib.rs:
//! 1. line 10: mismatched types: expected `u32`, found `&str`
//!      10|     let x: u32 = "a";
//! ```
//!
//! The server for a language starts at the run's first edit of a file in it,
//! if it's installed (rust-analyzer, pyright, typescript-language-server), and
//! stops with the run. One that isn't installed, won't start or keeps not
//! answering is left out: the edit's result says nothing then.
//!
//! The protocol is JSON messages, each after a `Content-Length` header, over
//! the server's stdin and stdout. Anvil says only what it needs: open or
//! change a file, and the server's diagnostics for it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use anvil_llm::CancellationToken;

/// The first answer can take a while: the server reads the whole project.
const FIRST_WAIT: Duration = Duration::from_secs(60);
/// After that, a file's diagnostics come in a second or two.
const WAIT: Duration = Duration::from_secs(15);
/// After diagnostics come, more may follow (a second pass): wait this long
/// for them.
const QUIET: Duration = Duration::from_millis(600);
/// A server that keeps not answering in time is left out for the run.
const MAX_TIMEOUTS: u32 = 2;
/// Most errors shown for one file.
const MAX_ERRORS: usize = 10;
/// Longest message kept per error.
const MAX_MESSAGE_CHARS: usize = 300;
/// A message bigger than this is no server's.
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// A language server Anvil knows how to start.
struct Kind {
    name: &'static str,
    /// The first of these that's installed runs.
    programs: &'static [&'static str],
    args: &'static [&'static str],
    extensions: &'static [&'static str],
}

const KINDS: [Kind; 3] = [
    Kind {
        name: "rust-analyzer",
        programs: &["rust-analyzer"],
        args: &[],
        extensions: &["rs"],
    },
    Kind {
        name: "pyright",
        programs: &["pyright-langserver", "basedpyright-langserver"],
        args: &["--stdio"],
        extensions: &["py", "pyi"],
    },
    Kind {
        name: "typescript-language-server",
        programs: &["typescript-language-server"],
        args: &["--stdio"],
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
    },
];

/// The server's settings, sent as it starts.
fn options(kind: &str) -> Value {
    match kind {
        // Its own `cargo check` after every save would fight the verify
        // command over the build folder's lock: Anvil runs that itself. Build
        // scripts and proc macros go to a folder of its own for the same reason.
        "rust-analyzer" => json!({
            "checkOnSave": false,
            "cargo": { "targetDir": true },
        }),
        _ => Value::Null,
    }
}

/// The language a file is in, as the protocol names it.
fn language_id(extension: &str) -> &'static str {
    match extension {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        _ => "javascript",
    }
}

/// One error in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    /// From 1, as read_file numbers lines.
    pub line: u32,
    pub message: String,
}

/// The servers of one run.
pub(crate) struct Diagnostics {
    project: PathBuf,
    on: bool,
    servers: HashMap<&'static str, Slot>,
}

enum Slot {
    Running {
        client: Box<Client>,
        timeouts: u32,
    },
    /// Not installed, wouldn't start, or kept not answering.
    Off,
}

/// What the edit's result and the check line say.
pub(crate) struct Found {
    pub server: &'static str,
    pub text: String,
    pub summary: String,
    pub errors: usize,
}

impl Diagnostics {
    pub fn new(project: &Path, on: bool) -> Self {
        Self {
            project: project.to_path_buf(),
            // There's no other program to start on a phone.
            on: on && !cfg!(target_os = "ios"),
            servers: HashMap::new(),
        }
    }

    /// The errors a language server finds in `path` (relative to the project)
    /// as it is now. None if no server for it runs here, or none answered.
    pub async fn after_edit(&mut self, path: &str, cancel: &CancellationToken) -> Option<Found> {
        if !self.on {
            return None;
        }
        let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
        let kind = KINDS
            .iter()
            .find(|kind| kind.extensions.contains(&extension.as_str()))?;
        let full = self.project.join(path);
        let text = std::fs::read_to_string(&full).ok()?;
        if !self.servers.contains_key(kind.name) {
            let slot = match start(kind, &self.project).await {
                Some(client) => Slot::Running {
                    client: Box::new(client),
                    timeouts: 0,
                },
                None => Slot::Off,
            };
            self.servers.insert(kind.name, slot);
        }
        let Some(Slot::Running { client, timeouts }) = self.servers.get_mut(kind.name) else {
            return None;
        };
        let wait = if client.answered { WAIT } else { FIRST_WAIT };
        let found = client
            .check(&full, language_id(&extension), &text, wait, cancel)
            .await;
        let Some(problems) = found else {
            *timeouts += 1;
            if *timeouts >= MAX_TIMEOUTS || client.gone {
                tracing::info!(server = kind.name, "language server left out for this run");
                self.servers.insert(kind.name, Slot::Off);
            }
            return None;
        };
        *timeouts = 0;
        Some(report(kind.name, path, &text, &problems))
    }
}

/// The report of a file's errors, with each one's line of code.
fn report(server: &'static str, path: &str, text: &str, problems: &[Problem]) -> Found {
    let errors = problems.len();
    if errors == 0 {
        return Found {
            server,
            text: format!("{server}: no errors in {path}."),
            summary: format!("{server}: no errors in {path}"),
            errors,
        };
    }
    let lines: Vec<&str> = text.lines().collect();
    let what = if errors == 1 { "error" } else { "errors" };
    let mut out = format!("{server}: {errors} {what} in {path}:");
    for (number, problem) in problems.iter().take(MAX_ERRORS).enumerate() {
        out.push_str(&format!(
            "\n{}. line {}: {}",
            number + 1,
            problem.line,
            problem.message
        ));
        if let Some(code) = lines.get(problem.line as usize - 1) {
            out.push_str(&format!("\n     {}| {}", problem.line, code.trim_end()));
        }
    }
    if errors > MAX_ERRORS {
        out.push_str(&format!("\n({} more)", errors - MAX_ERRORS));
    }
    let first = &problems[0];
    Found {
        server,
        text: out,
        summary: format!(
            "{server}: {errors} {what} in {path}, first on line {}",
            first.line
        ),
        errors,
    }
}

/// Starts `kind`'s server for `project`, if it's installed and answers.
async fn start(kind: &Kind, project: &Path) -> Option<Client> {
    let program = kind
        .programs
        .iter()
        .find_map(|program| anvil_mcp::find_program(program))?;
    let mut child = Command::new(&program)
        .args(kind.args)
        .current_dir(project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .inspect_err(
            |error| tracing::info!(server = kind.name, %error, "language server won't start"),
        )
        .ok()?;
    let (stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let client = Client::connect(stdout, stdin, project, options(kind.name), Some(child)).await;
    if client.is_none() {
        tracing::info!(server = kind.name, "language server didn't answer");
    }
    client
}

/// A connection to one language server.
struct Client {
    out: mpsc::UnboundedSender<Value>,
    incoming: mpsc::UnboundedReceiver<Value>,
    /// Each open file's version, by its address.
    versions: HashMap<String, i64>,
    /// rust-analyzer says whether it's done reading the project; others don't.
    quiescent: Option<bool>,
    /// It sent diagnostics at least once.
    answered: bool,
    /// Its output ended: it stopped.
    gone: bool,
    _child: Option<Child>,
}

impl Client {
    /// Starts the conversation over `reader` and `writer`: `initialize`, and
    /// `initialized` once it answers.
    async fn connect(
        reader: impl AsyncRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
        project: &Path,
        options: Value,
        child: Option<Child>,
    ) -> Option<Self> {
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let (forward, incoming) = mpsc::unbounded_channel();
        let mut writer = writer;
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if write_message(&mut writer, &message).await.is_err() {
                    break;
                }
            }
        });
        let answer = out.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            while let Some(message) = read_message(&mut reader).await {
                // The server asks something: answer, or it may wait for ever.
                if let (Some(id), Some(method)) = (message.get("id"), message.get("method")) {
                    let result = match method.as_str() {
                        Some("workspace/configuration") => {
                            let items = message["params"]["items"].as_array().map_or(0, Vec::len);
                            Value::Array(vec![Value::Null; items])
                        }
                        _ => Value::Null,
                    };
                    let _ = answer.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                } else if forward.send(message).is_err() {
                    break;
                }
            }
        });
        let root = uri(project);
        let name = project.file_name().map_or_else(
            || "project".into(),
            |name| name.to_string_lossy().into_owned(),
        );
        out.send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "Anvil" },
                "rootUri": root,
                "workspaceFolders": [{ "uri": root, "name": name }],
                "initializationOptions": options,
                "capabilities": {
                    "textDocument": {
                        "synchronization": { "dynamicRegistration": false },
                        "publishDiagnostics": { "versionSupport": true },
                    },
                    "experimental": { "serverStatusNotification": true },
                },
            },
        }))
        .ok()?;
        let mut client = Self {
            out,
            incoming,
            versions: HashMap::new(),
            quiescent: None,
            answered: false,
            gone: false,
            _child: child,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let message = timeout_at(deadline, client.incoming.recv()).await.ok()??;
            if message.get("id") == Some(&json!(1)) {
                if message.get("error").is_some() {
                    return None;
                }
                break;
            }
            client.status(&message);
        }
        client.notify("initialized", json!({}))?;
        Some(client)
    }

    fn notify(&self, method: &str, params: Value) -> Option<()> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.out.send(message).ok()
    }

    /// Notes rust-analyzer's "done reading" or "busy".
    fn status(&mut self, message: &Value) {
        if message["method"] == "experimental/serverStatus"
            && let Some(quiescent) = message["params"]["quiescent"].as_bool()
        {
            self.quiescent = Some(quiescent);
        }
    }

    /// Sends `text` as `path`'s contents now and waits up to `wait` for the
    /// server's errors in it. None if none came, or it stopped.
    async fn check(
        &mut self,
        path: &Path,
        language: &str,
        text: &str,
        wait: Duration,
        cancel: &CancellationToken,
    ) -> Option<Vec<Problem>> {
        let address = uri(path);
        let version = match self.versions.get(&address).copied() {
            Some(last) => {
                let version = last + 1;
                self.versions.insert(address.clone(), version);
                let changed = json!({
                    "textDocument": { "uri": address, "version": version },
                    "contentChanges": [{ "text": text }],
                });
                self.notify("textDocument/didChange", changed)?;
                version
            }
            None => {
                let opened = json!({
                    "textDocument": { "uri": address, "languageId": language, "version": 1, "text": text },
                });
                self.notify("textDocument/didOpen", opened)?;
                self.versions.insert(address.clone(), 1);
                1
            }
        };
        let wanted = same_file(&address);
        let deadline = Instant::now() + wait;
        let mut found: Option<Vec<Problem>> = None;
        let mut quiet: Option<Instant> = None;
        loop {
            let until = quiet.map_or(deadline, |quiet| quiet.min(deadline));
            let message = tokio::select! {
                () = cancel.cancelled() => return None,
                message = timeout_at(until, self.incoming.recv()) => message,
            };
            match message {
                // Nothing more for a while: done, unless it's still busy.
                Err(_) => {
                    if Instant::now() >= deadline {
                        return found.filter(|_| self.quiescent != Some(false));
                    }
                    if found.is_some() && self.quiescent != Some(false) {
                        return found;
                    }
                    quiet = None;
                }
                Ok(None) => {
                    self.gone = true;
                    return None;
                }
                Ok(Some(message)) => {
                    self.status(&message);
                    if message["method"] == "textDocument/publishDiagnostics" {
                        let params = &message["params"];
                        let current = params["version"].as_i64().is_none_or(|v| v >= version);
                        if params["uri"].as_str().map(same_file) == Some(wanted.clone()) && current
                        {
                            found = Some(problems(&params["diagnostics"]));
                            self.answered = true;
                        }
                    }
                    if found.is_some() && self.quiescent != Some(false) {
                        quiet = Some(Instant::now() + QUIET);
                    }
                }
            }
        }
    }
}

/// Errors that say only that a package isn't installed: an import pyright
/// or TypeScript can't find, a test runner's or Node's types missing. A
/// sandbox has no `node_modules` or virtual environment, and the edit didn't
/// cause them, so they'd send the model after the wrong thing.
const NOT_INSTALLED: [&str; 9] = [
    "reportMissingImports",
    "reportMissingModuleSource",
    // Cannot find module, or its types.
    "2307",
    "2792",
    "7016",
    // Cannot find name `describe`, `require` or `process`: types not installed.
    "2580",
    "2582",
    "2591",
    "2593",
];

/// The errors (not warnings or hints) in a list of diagnostics, by line.
fn problems(diagnostics: &Value) -> Vec<Problem> {
    let not_installed = |diagnostic: &Value| {
        let code = match &diagnostic["code"] {
            Value::Number(number) => number.to_string(),
            Value::String(text) => text.clone(),
            _ => return false,
        };
        NOT_INSTALLED.contains(&code.as_str())
    };
    let mut problems: Vec<Problem> = diagnostics
        .as_array()
        .into_iter()
        .flatten()
        // No severity: the client decides; an error is the safe reading.
        .filter(|diagnostic| {
            diagnostic["severity"]
                .as_u64()
                .is_none_or(|severity| severity == 1)
        })
        .filter(|diagnostic| !not_installed(diagnostic))
        .map(|diagnostic| {
            let line = diagnostic["range"]["start"]["line"].as_u64().unwrap_or(0);
            let message: String = diagnostic["message"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let message = match message.char_indices().nth(MAX_MESSAGE_CHARS) {
                Some((cut, _)) => format!("{}…", &message[..cut]),
                None => message,
            };
            Problem {
                line: u32::try_from(line + 1).unwrap_or(u32::MAX),
                message,
            }
        })
        .collect();
    problems.sort_by_key(|problem| problem.line);
    problems.dedup();
    problems
}

async fn write_message(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &Value,
) -> std::io::Result<()> {
    let body = message.to_string();
    writer
        .write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes())
        .await?;
    writer.flush().await
}

async fn read_message(reader: &mut (impl AsyncBufRead + Unpin)) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.filter(|length| *length <= MAX_MESSAGE_BYTES)?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

/// `file:///home/me/p/src/lib.rs`, or `file:///C:/p/src/lib.rs` on Windows.
fn uri(path: &Path) -> String {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy().replace('\\', "/");
    // Windows' long-path prefix, which canonicalize adds.
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// An address as a path to compare: servers write the same file their own
/// way (`%3A` for `:`, a lowercase drive letter).
fn same_file(address: &str) -> String {
    let bytes = address.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'%'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A language server for tests: answers `initialize`, then for each file
    /// opened or changed, an error on every line that says `bad`.
    async fn fake(
        reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
        busy_first: bool,
    ) {
        let mut reader = BufReader::new(reader);
        while let Some(message) = read_message(&mut reader).await {
            let method = message["method"].as_str().unwrap_or_default().to_owned();
            let params = &message["params"];
            match method.as_str() {
                "initialize" => {
                    let answer = json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "capabilities": {} } });
                    write_message(&mut writer, &answer).await.unwrap();
                    // A question of its own, which Anvil must answer.
                    let ask = json!({ "jsonrpc": "2.0", "id": 99, "method": "workspace/configuration", "params": { "items": [{}] } });
                    write_message(&mut writer, &ask).await.unwrap();
                }
                "textDocument/didOpen" | "textDocument/didChange" => {
                    let document = &params["textDocument"];
                    let text = params["contentChanges"][0]["text"]
                        .as_str()
                        .or(document["text"].as_str())
                        .unwrap_or_default();
                    let diagnostics: Vec<Value> = text
                        .lines()
                        .enumerate()
                        .filter(|(_, line)| line.contains("bad"))
                        .map(|(number, _)| json!({
                            "range": { "start": { "line": number, "character": 0 }, "end": { "line": number, "character": 3 } },
                            "severity": 1,
                            "message": "cannot find\n  value `bad`",
                        }))
                        .chain([json!({ "range": { "start": { "line": 0, "character": 0 } }, "severity": 2, "message": "a warning" })])
                        .collect();
                    let publish = |diagnostics: Vec<Value>| {
                        json!({
                            "jsonrpc": "2.0",
                            "method": "textDocument/publishDiagnostics",
                            "params": { "uri": document["uri"], "version": document["version"], "diagnostics": diagnostics },
                        })
                    };
                    if busy_first {
                        // Still reading the project: an early, empty answer, then the real one.
                        let busy = json!({ "jsonrpc": "2.0", "method": "experimental/serverStatus", "params": { "quiescent": false } });
                        write_message(&mut writer, &busy).await.unwrap();
                        write_message(&mut writer, &publish(vec![])).await.unwrap();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        let ready = json!({ "jsonrpc": "2.0", "method": "experimental/serverStatus", "params": { "quiescent": true } });
                        write_message(&mut writer, &ready).await.unwrap();
                    }
                    write_message(&mut writer, &publish(diagnostics))
                        .await
                        .unwrap();
                }
                _ => {}
            }
        }
    }

    async fn connected(project: &Path, busy_first: bool) -> Client {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (their_reader, their_writer) = tokio::io::split(theirs);
        tokio::spawn(fake(their_reader, their_writer, busy_first));
        let (reader, writer) = tokio::io::split(ours);
        Client::connect(reader, writer, project, Value::Null, None)
            .await
            .expect("the fake server answers")
    }

    #[tokio::test]
    async fn an_edits_errors_come_back_with_their_lines() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("lib.rs");
        let text = "fn a() {}\nlet x = bad;\n";
        std::fs::write(&file, text).unwrap();
        let cancel = CancellationToken::new();
        let mut client = connected(project.path(), false).await;
        let found = client
            .check(&file, "rust", text, WAIT, &cancel)
            .await
            .unwrap();
        assert_eq!(
            found,
            [Problem {
                line: 2,
                message: "cannot find value `bad`".into()
            }]
        );
        let report = report("rust-analyzer", "lib.rs", text, &found);
        assert_eq!(
            report.text,
            "rust-analyzer: 1 error in lib.rs:\n1. line 2: cannot find value `bad`\n     2| let x = bad;"
        );
        // Fixed: the next version has none, and says so.
        let fixed = "fn a() {}\nlet x = 1;\n";
        let found = client
            .check(&file, "rust", fixed, WAIT, &cancel)
            .await
            .unwrap();
        assert!(found.is_empty());
        assert_eq!(report_text(&found), "rust-analyzer: no errors in lib.rs.");
    }

    fn report_text(found: &[Problem]) -> String {
        report("rust-analyzer", "lib.rs", "", found).text
    }

    #[tokio::test]
    async fn a_busy_servers_early_answer_isnt_taken() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("lib.rs");
        let text = "bad\n";
        let cancel = CancellationToken::new();
        let mut client = connected(project.path(), true).await;
        let found = client
            .check(&file, "rust", text, WAIT, &cancel)
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[tokio::test]
    async fn no_server_for_the_file_says_nothing() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("notes.md"), "bad\n").unwrap();
        let mut diagnostics = Diagnostics::new(project.path(), true);
        let cancel = CancellationToken::new();
        assert!(diagnostics.after_edit("notes.md", &cancel).await.is_none());
        let mut off = Diagnostics::new(project.path(), false);
        std::fs::write(project.path().join("lib.rs"), "bad\n").unwrap();
        assert!(off.after_edit("lib.rs", &cancel).await.is_none());
    }

    /// With the real pyright, where it's installed: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "needs pyright-langserver"]
    async fn pyright_finds_an_error_after_an_edit() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("a.py"), "x: int = \"text\"\n").unwrap();
        let mut diagnostics = Diagnostics::new(project.path(), true);
        let cancel = CancellationToken::new();
        let found = diagnostics
            .after_edit("a.py", &cancel)
            .await
            .expect("pyright answers");
        assert_eq!(found.errors, 1, "{}", found.text);
        assert!(
            found
                .text
                .starts_with("pyright: 1 error in a.py:\n1. line 1: "),
            "{}",
            found.text
        );
        // An import of a package that isn't installed isn't the edit's error.
        let fixed = "import not_installed_here\nx: int = 1\n";
        std::fs::write(project.path().join("a.py"), fixed).unwrap();
        let fixed = diagnostics
            .after_edit("a.py", &cancel)
            .await
            .expect("pyright answers");
        assert_eq!(fixed.text, "pyright: no errors in a.py.");
    }

    /// rustup's stand-in when the component isn't installed: it prints an
    /// error and stops. That's no server: left out, quickly.
    #[tokio::test]
    #[ignore = "needs rustup without rust-analyzer"]
    async fn a_server_that_stops_at_once_is_left_out() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("lib.rs"), "fn a() {}\n").unwrap();
        let mut diagnostics = Diagnostics::new(project.path(), true);
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        assert!(diagnostics.after_edit("lib.rs", &cancel).await.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(matches!(
            diagnostics.servers.get("rust-analyzer"),
            Some(Slot::Off)
        ));
    }

    #[test]
    fn a_file_is_the_same_however_a_server_writes_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b.rs");
        std::fs::write(&file, "").unwrap();
        let ours = uri(&file);
        assert!(ours.starts_with("file:///"), "{ours}");
        assert!(ours.ends_with("/a%20b.rs"), "{ours}");
        let theirs = ours.replace(':', "%3A").replacen("file%3A", "file:", 1);
        assert_eq!(same_file(&ours), same_file(&theirs));
    }

    #[test]
    fn many_errors_are_cut_and_long_ones_shortened() {
        let text = "x\n".repeat(20);
        let many: Vec<Problem> = (1..=12)
            .map(|line| Problem {
                line,
                message: "e".into(),
            })
            .collect();
        let report = report("pyright", "a.py", &text, &many);
        assert!(
            report.text.starts_with("pyright: 12 errors in a.py:"),
            "{}",
            report.text
        );
        assert!(report.text.ends_with("\n(2 more)"), "{}", report.text);
        assert_eq!(
            report.summary,
            "pyright: 12 errors in a.py, first on line 1"
        );
        let long =
            problems(&json!([{ "range": { "start": { "line": 0 } }, "message": "x".repeat(400) }]));
        assert_eq!(long[0].message.chars().count(), MAX_MESSAGE_CHARS + 1);
        // A package that isn't installed isn't the edit's error.
        let missing = problems(&json!([
            { "range": { "start": { "line": 0 } }, "severity": 1, "code": 2307, "message": "Cannot find module 'react'" },
            { "range": { "start": { "line": 1 } }, "severity": 1, "code": "reportMissingImports", "message": "Import \"numpy\" could not be resolved" },
            { "range": { "start": { "line": 2 } }, "severity": 1, "code": 2322, "message": "Type 'string' is not assignable to type 'number'." },
        ]));
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].line, 3);
    }
}
