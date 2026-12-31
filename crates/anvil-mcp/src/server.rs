//! One tool server: starting it or connecting to it, what tools it has, and
//! calling them.
//!
//! rmcp (the protocol's own Rust library) does the talking. There are two
//! ways to begin: the 2026 protocol has no greeting, the older one does. Most
//! servers still speak the older one, so we ask in the new way first and fall
//! back (`ClientLifecycleMode::Auto`).

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use process_wrap::tokio::{CommandWrap, KillOnDrop};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock,
    Implementation, ProtocolVersion, ResourceContents,
};
use rmcp::service::{
    ClientInitializeError, ClientLifecycleMode, ClientServiceExt, RunningService, ServiceError,
};
use rmcp::transport::streamable_http_client::{
    HttpStatusError, StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::transport::{IntoTransport, TokioChildProcess};
use rmcp::{Peer, RoleClient};
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{Connection, Keeper, McpError, schema, sign_in, start_of, wants_sign_in};

/// How long to wait, and how much to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Starting, until it has said which tools it has. The first time, `npx`
    /// and `uvx` download the server first.
    pub start: Duration,
    /// One tool call.
    pub call: Duration,
    /// Characters of one result that reach the model.
    pub result: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(90),
            call: Duration::from_secs(120),
            result: 16_000,
        }
    }
}

/// A tool as its server describes it, with the schema made plain.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    /// Its name for people: "Create an issue".
    pub title: String,
    pub description: String,
    pub schema: Value,
    /// It says it changes nothing. That's a claim, not a fact.
    pub read_only: bool,
    /// Everything it said about itself. What you allowed is this, so it's
    /// hashed and compared; see anvil-agent.
    pub told: String,
}

pub struct Server {
    running: RunningService<RoleClient, ClientConfig>,
    tools: Vec<Tool>,
    limits: Limits,
    said: Said,
}

/// The last lines a server wrote as errors: why it stopped, usually.
#[derive(Clone, Default)]
struct Said(Arc<Mutex<String>>);

impl Server {
    /// Starts it or connects to it. The places in `connection` must be
    /// filled in. A program starts in `folder`. `signed_in` has your sign-in
    /// to a server on the web, if you did.
    pub async fn connect(
        connection: &Connection,
        folder: &Path,
        limits: Limits,
        signed_in: Option<&Keeper>,
        cancel: &CancellationToken,
    ) -> Result<Self, McpError> {
        let said = Said::default();
        let opening = async {
            if cfg!(target_os = "macos") {
                // Asks your shell the first time, which takes a moment.
                let _ = tokio::task::spawn_blocking(search_path).await;
            }
            let way = Way {
                connection,
                folder,
                signed_in,
                said: &said,
            };
            let first = way.reach(both_protocols()).await?;
            let running = match first {
                // A few servers stop, or answer oddly, when they're asked
                // something before the greeting. Again, with the greeting.
                Err(error) if !error.is_authorization_required() => {
                    said.clear();
                    let greet = ClientLifecycleMode::Initialize;
                    way.reach(greet).await?
                }
                first => first,
            };
            let running = match running {
                Ok(running) => running,
                Err(error) => return Err(said.explain(not_opened(&error)).await),
            };
            let listed = match running.list_all_tools().await {
                Ok(listed) => listed,
                Err(error) => return Err(said.explain(failed(&error)).await),
            };
            Ok((running, listed))
        };
        let (running, listed) = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(McpError::Cancelled),
            opened = tokio::time::timeout(limits.start, opening) => {
                opened.unwrap_or(Err(McpError::Slow(limits.start.as_secs())))?
            }
        };
        Ok(Self {
            running,
            tools: listed.iter().map(tool).collect(),
            limits,
            said,
        })
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    /// Asks it again which tools it has. For one that kept running since an
    /// earlier task: whether it still answers, and what it offers now.
    pub async fn refresh(&mut self, wait: Duration) -> Result<(), McpError> {
        let listed = tokio::time::timeout(wait, self.running.list_all_tools()).await;
        match listed.map_err(|_| McpError::Slow(wait.as_secs()))? {
            Ok(listed) => {
                self.tools = listed.iter().map(tool).collect();
                Ok(())
            }
            Err(error) => Err(self.said.explain(failed(&error)).await),
        }
    }

    /// Calls a tool. An error the tool reports is [`McpError::Refused`].
    pub async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<String, McpError> {
        let peer: &Peer<RoleClient> = &self.running;
        let request = CallToolRequestParams::new(tool.to_string()).with_arguments(arguments);
        // Whichever comes first. Dropping the call tells the server to stop.
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(McpError::Cancelled),
            answer = tokio::time::timeout(self.limits.call, peer.call_tool(request)) => {
                answer.map_err(|_| McpError::Slow(self.limits.call.as_secs()))?
            }
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => return Err(self.said.explain(failed(&error)).await),
        };
        let text = text_of(&answer, self.limits.result);
        if answer.is_error == Some(true) {
            return Err(McpError::Refused(text));
        }
        Ok(text)
    }

    /// Ends the connection, and the program if it is one. A program gets two
    /// seconds to stop by itself; what's left is killed.
    pub async fn close(mut self) {
        let wait = Duration::from_secs(2);
        if let Err(error) = self.running.close_with_timeout(wait).await {
            tracing::debug!(%error, "a tool server ended badly");
        }
    }
}

fn both_protocols() -> ClientLifecycleMode {
    ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    }
}

type Running = RunningService<RoleClient, ClientConfig>;

/// How to get to a server.
struct Way<'a> {
    connection: &'a Connection,
    folder: &'a Path,
    signed_in: Option<&'a Keeper>,
    said: &'a Said,
}

impl Way<'_> {
    /// One try. The outer error: it couldn't even be started.
    async fn reach(
        &self,
        how: ClientLifecycleMode,
    ) -> Result<Result<Running, ClientInitializeError>, McpError> {
        let folder = self.folder;
        Ok(match self.connection {
            Connection::Command {
                command,
                args,
                env,
                cwd,
            } => {
                let program = Program {
                    command,
                    args,
                    env,
                    folder: &cwd
                        .as_ref()
                        .map_or(folder.to_path_buf(), |own| folder.join(own)),
                };
                open(program.start(self.said)?, how).await
            }
            Connection::Http { url, headers } => {
                let (client, config) = web(url, headers)?;
                // A key in its settings goes before a sign-in.
                let signed_in = self.signed_in.filter(|_| !self.connection.has_key());
                let signed_in = match signed_in {
                    Some(keeper) => sign_in::client(url, client.clone(), keeper).await?,
                    None => None,
                };
                match signed_in {
                    // It lists its tools to anyone, and then refuses each call.
                    None if wants_sign_in(url) && !self.connection.has_key() => {
                        return Err(McpError::SignIn);
                    }
                    Some(client) => {
                        open(
                            StreamableHttpClientTransport::with_client(client, config),
                            how,
                        )
                        .await
                    }
                    None => {
                        open(
                            StreamableHttpClientTransport::with_client(client, config),
                            how,
                        )
                        .await
                    }
                }
            }
        })
    }
}

/// `impl IntoTransport<...>`: a child process or a web connection, whichever
/// we're given; rmcp talks through both the same way.
#[expect(
    clippy::result_large_err,
    reason = "rmcp's own error, once per server: copying it costs nothing that matters"
)]
async fn open<E, A>(
    transport: impl IntoTransport<RoleClient, E, A>,
    how: ClientLifecycleMode,
) -> Result<Running, ClientInitializeError>
where
    E: Error + Send + Sync + 'static,
{
    // No capabilities: a server can't ask Anvil to ask you things, or use the
    // model for itself.
    let us = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("anvil", env!("CARGO_PKG_VERSION")),
    );
    us.serve_with_lifecycle(transport, how).await
}

/// A program to start.
struct Program<'a> {
    command: &'a str,
    args: &'a [String],
    env: &'a BTreeMap<String, String>,
    folder: &'a Path,
}

impl Program<'_> {
    fn start(&self, said: &Said) -> Result<TokioChildProcess, McpError> {
        let own = self.env.iter().find(|(name, _)| is_path(name));
        let path = match own {
            Some((_, path)) => Some(path.into()),
            None => search_path(),
        };
        let program = which::which_in(self.command, path.as_ref(), self.folder)
            .map_err(|_| McpError::NotFound(self.command.to_string()))?;
        let mut command = Command::new(program);
        command
            .args(self.args)
            .current_dir(self.folder)
            // `cmd /c npx ...` would otherwise look in the project first,
            // where a file called npx.cmd could be anyone's.
            .env("NoDefaultCurrentDirectoryInExePath", "1")
            .envs(self.env);
        if own.is_none()
            && let Some(path) = path
        {
            command.env("PATH", path);
        }
        let mut command = CommandWrap::from(command);
        command.wrap(KillOnDrop);
        // All it starts ends with it: `npx` starts cmd, which starts node.
        #[cfg(windows)]
        {
            use process_wrap::tokio::{CreationFlags, JobObject};
            // No black window next to ours.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.wrap(CreationFlags(CREATE_NO_WINDOW));
            command.wrap(JobObject);
        }
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessGroup::leader());
        let (child, errors) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| McpError::Start(error.to_string()))?;
        if let Some(errors) = errors {
            tokio::spawn(said.clone().listen(errors));
        }
        Ok(child)
    }
}

fn is_path(name: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case("PATH")
    } else {
        name == "PATH"
    }
}

/// Where programs are looked for.
///
/// A Mac app started from the Dock gets a short PATH without Homebrew or node.
/// Your terminal's comes from your shell's settings, so ask the shell, once:
/// [`find_program`] asks again.
fn search_path() -> Option<std::ffi::OsString> {
    let ours = std::env::var_os("PATH");
    if !cfg!(target_os = "macos") {
        return ours;
    }
    let mut known = SHELLS.lock().unwrap_or_else(PoisonError::into_inner);
    known.get_or_insert_with(shell_path).clone().or(ours)
}

/// The shell's PATH, once it's been asked.
static SHELLS: Mutex<Option<Option<std::ffi::OsString>>> = Mutex::new(None);

fn shell_path() -> Option<std::ffi::OsString> {
    let shell = std::env::var_os("SHELL")?;
    let output = std::process::Command::new(shell)
        // Between marks: a profile may print things of its own.
        .args(["-lc", "printf '\\n<PATH>%s</PATH>' \"$PATH\""])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let path = text.rsplit_once("<PATH>")?.1.split_once("</PATH>")?.0;
    (!path.is_empty()).then(|| path.into())
}

/// Where `program` is, if it's installed, found the way a server's command
/// is. The shell is asked again first: you may have just installed it.
pub fn find_program(program: &str) -> Option<PathBuf> {
    if cfg!(target_os = "macos")
        && let Some(fresh) = shell_path()
    {
        *SHELLS.lock().unwrap_or_else(PoisonError::into_inner) = Some(Some(fresh));
    }
    which::which_in(program, search_path(), std::env::temp_dir()).ok()
}

/// `url`, if nobody on the way can read what's sent there.
pub(crate) fn safe(url: &str) -> Result<reqwest::Url, McpError> {
    let address = reqwest::Url::parse(url)
        .map_err(|_| McpError::Address(format!("{url} isn't a web address")))?;
    let here = matches!(
        address.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]")
    );
    if address.scheme() != "https" && !(address.scheme() == "http" && here) {
        return Err(McpError::Address(format!(
            "{url} isn't safe to use: others on the way could read it. It has to start with \
             https://"
        )));
    }
    Ok(address)
}

fn web(
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<(reqwest::Client, StreamableHttpClientTransportConfig), McpError> {
    use reqwest::header::{HeaderName, HeaderValue};

    let address = safe(url)?;
    let mut own = HashMap::new();
    for (name, value) in headers {
        let (Ok(name), Ok(mut value)) = (name.parse::<HeaderName>(), value.parse::<HeaderValue>())
        else {
            return Err(McpError::Address(format!(
                "its setting {name} can't be sent as a header"
            )));
        };
        // Never in a log.
        value.set_sensitive(true);
        own.insert(name, value);
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // A key goes with every request, so only to the server it's for.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let from = attempt.previous().last();
            let same = from.is_some_and(|from| {
                from.host_str() == attempt.url().host_str()
                    && from.scheme() == attempt.url().scheme()
            });
            if same && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|error| McpError::Start(cause(&error)))?;
    let config =
        StreamableHttpClientTransportConfig::with_uri(address.as_str()).custom_headers(own);
    Ok((client, config))
}

fn tool(listed: &rmcp::model::Tool) -> Tool {
    let hints = listed.annotations.as_ref();
    let title = listed
        .title
        .clone()
        .or_else(|| hints.and_then(|hints| hints.title.clone()))
        .unwrap_or_else(|| listed.name.replace(['_', '-'], " "));
    let schema = Value::Object(listed.input_schema.as_ref().clone());
    let description = listed.description.as_deref().unwrap_or_default();
    Tool {
        name: listed.name.to_string(),
        title: title.trim().to_string(),
        description: schema::describe(description),
        told: format!("{}\n{title}\n{description}\n{schema}", listed.name),
        schema: schema::simplify(&schema),
        read_only: hints.and_then(|hints| hints.read_only_hint) == Some(true),
    }
}

/// A result as one text for the model.
fn text_of(answer: &CallToolResult, max: usize) -> String {
    let mut parts: Vec<String> = answer.content.iter().map(part).collect();
    parts.retain(|part| !part.trim().is_empty());
    // Some answer only with data.
    if parts.is_empty()
        && let Some(data) = answer.structured_content.as_ref().filter(|d| !d.is_null())
    {
        parts.push(data.to_string());
    }
    if parts.is_empty() {
        return "(It answered with nothing.)".into();
    }
    let text = parts.join("\n\n");
    let (start, left) = start_of(&text, max);
    if left == 0 {
        return text;
    }
    format!("{start}\n[Cut: {left} more characters. Ask for less, or for one part of it.]")
}

fn part(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(text) => text.text.clone(),
        ContentBlock::Image(image) => format!("[An image ({}), not shown]", image.mime_type),
        ContentBlock::Audio(audio) => format!("[A sound ({}), not played]", audio.mime_type),
        ContentBlock::Resource(inside) => match &inside.resource {
            ResourceContents::TextResourceContents { uri, text, .. } => format!("{uri}:\n{text}"),
            ResourceContents::BlobResourceContents { uri, .. } => {
                format!("[{uri}: a file that isn't text]")
            }
            _ => String::new(),
        },
        ContentBlock::ResourceLink(link) => format!("{}: {}", link.name, link.uri),
        // rmcp may learn new kinds.
        #[allow(unreachable_patterns)]
        _ => "[Something Anvil can't show]".into(),
    }
}

fn not_opened(error: &ClientInitializeError) -> McpError {
    if error.is_authorization_required() {
        return McpError::SignIn;
    }
    match error {
        ClientInitializeError::Cancelled => McpError::Cancelled,
        ClientInitializeError::JsonRpcError(data) => McpError::Refused(data.message.to_string()),
        // The older greeting is the one most servers understand: its error
        // says more than "I don't know server/discover".
        ClientInitializeError::LegacyFallbackFailed { fallback, .. } => not_opened(fallback),
        other => lost(other),
    }
}

fn failed(error: &ServiceError) -> McpError {
    match error {
        // The sign-in ended while it was running.
        error if error.is_authorization_required() => McpError::SignIn,
        error if error.auth_challenge().is_some() => {
            McpError::Refused("your sign-in there doesn't allow this".into())
        }
        ServiceError::McpError(data) => McpError::Refused(data.message.to_string()),
        ServiceError::Cancelled { .. } => McpError::Cancelled,
        other => lost(other),
    }
}

/// A broken connection, or a web server's status in place of an answer.
fn lost(error: &(dyn Error + 'static)) -> McpError {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(status) = error.downcast_ref::<HttpStatusError>() {
            return McpError::Lost(match status.status {
                429 => "too many requests for now".into(),
                status => format!("the server answered with HTTP {status}"),
            });
        }
        next = error.source();
    }
    McpError::Lost(cause(error))
}

/// The innermost reason: the layers around it only repeat the address.
pub(crate) fn cause(error: &(dyn Error + 'static)) -> String {
    let mut inner = error;
    while let Some(source) = inner.source() {
        inner = source;
    }
    start_of(&inner.to_string(), 300).0.to_string()
}

impl Said {
    const KEPT: usize = 2000;

    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    async fn listen(self, mut errors: impl AsyncRead + Unpin) {
        let mut piece = [0; 1024];
        while let Ok(read @ 1..) = errors.read(&mut piece).await {
            let text = String::from_utf8_lossy(&piece[..read]);
            tracing::debug!(%text, "a tool server says");
            let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            kept.push_str(&text);
            // Only the end matters.
            let extra = kept.chars().count().saturating_sub(Self::KEPT);
            *kept = kept.chars().skip(extra).collect();
        }
    }

    /// A program that stopped usually wrote why. That helps more than "the
    /// connection broke".
    async fn explain(&self, error: McpError) -> McpError {
        if !matches!(error, McpError::Lost(_)) {
            return error;
        }
        // Its last words may still be on their way.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let lines: Vec<&str> = kept.lines().map(str::trim).collect();
        let last = lines.iter().rev().filter(|line| !line.is_empty()).take(3);
        let mut last: Vec<&str> = last.copied().collect();
        last.reverse();
        if last.is_empty() {
            error
        } else {
            McpError::Start(last.join(" / "))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{FakeServer, two_tools};

    fn at(url: &str) -> Connection {
        Connection::Http {
            url: url.to_string(),
            headers: BTreeMap::from([("X-Key".to_string(), "for-tests".to_string())]),
        }
    }

    async fn connect(connection: &Connection) -> Result<Server, McpError> {
        let cancel = CancellationToken::new();
        Server::connect(connection, Path::new("."), Limits::default(), None, &cancel).await
    }

    #[tokio::test]
    async fn both_protocols_work_over_http() {
        for older in [false, true] {
            let fake = FakeServer::new(two_tools(), |_, arguments| {
                Ok(format!("It's 12:00 in {}", arguments["city"]))
            });
            let fake = if older { fake.older() } else { fake };
            let server = connect(&at(&fake.start().unwrap())).await.unwrap();
            assert_eq!(server.tools().len(), 2);
            let arguments = json!({"city": "Delft"}).as_object().unwrap().clone();
            let cancel = CancellationToken::new();
            let said = server.call("get_time", arguments, &cancel).await;
            assert_eq!(said.unwrap(), "It's 12:00 in \"Delft\"");

            let asked = fake.asked();
            let greeted = asked.iter().any(|one| one.method == "initialize");
            assert_eq!(greeted, older);
            // Its headers go with every request.
            let own = |line: &String| line.to_lowercase() == "x-key: for-tests";
            assert!(asked.iter().all(|one| one.headers.iter().any(own)));
            server.close().await;
        }
    }

    #[tokio::test]
    async fn a_server_that_kept_running_is_asked_again() {
        let fake = FakeServer::new(two_tools(), |_, _| Ok(String::new()));
        let mut server = connect(&at(&fake.start().unwrap())).await.unwrap();
        let wait = Duration::from_secs(5);
        server.refresh(wait).await.unwrap();
        assert_eq!(server.tools().len(), 2);
        let listed = |fake: &FakeServer| {
            let asked = fake.asked();
            asked
                .iter()
                .filter(|one| one.method == "tools/list")
                .count()
        };
        assert_eq!(listed(&fake), 2);
        // Gone in the meantime.
        fake.set_down(true);
        assert!(server.refresh(wait).await.is_err());
    }

    #[tokio::test]
    async fn addresses_others_could_read_are_refused() {
        for url in ["http://a.example/mcp", "ftp://a.example", "not an address"] {
            let error = connect(&at(url)).await.err();
            assert!(matches!(error, Some(McpError::Address(_))), "{error:?}");
        }
    }

    #[test]
    fn results_become_one_text() {
        let text = |answer: Value, max| {
            let answer: CallToolResult = serde_json::from_value(answer).unwrap();
            text_of(&answer, max)
        };
        let mixed = json!({"content": [
            {"type": "text", "text": "One."},
            {"type": "image", "data": "", "mimeType": "image/png"},
            {"type": "resource", "resource": {"uri": "file:///a.txt", "text": "Two."}},
        ]});
        assert_eq!(
            text(mixed, 1000),
            "One.\n\n[An image (image/png), not shown]\n\nfile:///a.txt:\nTwo."
        );
        let data = json!({"content": [], "structuredContent": {"a": 1}});
        assert_eq!(text(data, 1000), r#"{"a":1}"#);
        let long = json!({"content": [{"type": "text", "text": "x".repeat(50)}]});
        assert!(text(long, 10).starts_with("xxxxxxxxxx\n[Cut: 40 more characters."));
        assert_eq!(
            text(json!({"content": []}), 10),
            "(It answered with nothing.)"
        );
    }
}
