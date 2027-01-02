//! A small tool server for tests, here and in other crates (the `testing`
//! feature). It answers over HTTP on this computer, or wherever its messages
//! are carried to ([`FakeServer::answer`]).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use reqwest::Url;
use serde_json::{Value, json};

/// What it was asked: the method's name, its parameters and the HTTP headers.
#[derive(Debug, Clone)]
pub struct Asked {
    pub method: String,
    pub params: Value,
    pub headers: Vec<String>,
}

type Work = dyn Fn(&str, &Value) -> Result<String, String> + Send + Sync;

/// Its tools, and what they do.
#[derive(Clone)]
pub struct FakeServer {
    /// It speaks the 2026 protocol too, not only the older one.
    modern: bool,
    tools: Value,
    work: Arc<Work>,
    asked: Arc<Mutex<Vec<Asked>>>,
    /// It hangs up on everyone: a server that stopped.
    down: Arc<AtomicBool>,
    /// It wants you to sign in.
    accounts: Option<Accounts>,
}

/// The sign-in service of a [`FakeServer`], which says yes to everyone.
#[derive(Clone, Default)]
pub struct Accounts(Arc<Mutex<Books>>);

#[derive(Default)]
struct Books {
    /// The apps it knows, with their secrets.
    apps: Vec<(String, String)>,
    /// It doesn't let apps introduce themselves.
    closed: bool,
    /// What it says in place of a yes.
    says_no: Option<String>,
    /// How long a token works, in seconds.
    lasts: Option<u64>,
    code: Option<String>,
    tokens: Vec<String>,
    /// What renews a token, each good for one time.
    renewals: Vec<String>,
    /// Counts up, so everything it hands out is new.
    count: usize,
    /// What its token page was asked for, as `name=value` pairs.
    asked: Vec<Vec<(String, String)>>,
}

impl Accounts {
    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only this app may sign in: it can't introduce itself. An empty
    /// `secret`: it has none, like a phone's.
    pub fn only(self, id: &str, secret: &str) -> Self {
        self.books().closed = true;
        self.books().apps.push((id.into(), secret.into()));
        self
    }

    /// Tokens work this many seconds from now on.
    pub fn lasting(self, seconds: u64) -> Self {
        self.books().lasts = Some(seconds);
        self
    }

    /// It turns everyone away, with these words.
    pub fn says_no(&self, words: &str) {
        self.books().says_no = Some(words.into());
    }

    /// Ends every sign-in: tokens stop working and can't be renewed.
    pub fn end_all(&self) {
        let mut books = self.books();
        books.tokens.clear();
        books.renewals.clear();
    }

    /// How many tokens it gave, and how many of them were renewals.
    pub fn given(&self) -> (usize, usize) {
        let books = self.books();
        let renewed = |pairs: &&Vec<(String, String)>| {
            let renews = ("grant_type".to_string(), "refresh_token".to_string());
            pairs.contains(&renews)
        };
        let renewed = books.asked.iter().filter(renewed).count();
        (books.asked.len(), renewed)
    }

    /// The answer to a request that isn't for the tool server itself: status,
    /// another header, and body. `here`: its own address.
    fn answer(&self, here: &str, line: &str, body: &[u8]) -> Option<(String, String, String)> {
        let target = line.split(' ').nth(1)?;
        let url = Url::parse(here).ok()?.join(target).ok()?;
        let ok = |body: Value| Some(("200 OK".into(), String::new(), body.to_string()));
        let no = |why: &str| {
            let body = json!({ "error": why }).to_string();
            Some(("400 Bad Request".into(), String::new(), body))
        };
        let mut books = self.books();
        let pairs =
            |url: &Url| -> Vec<(String, String)> { url.query_pairs().into_owned().collect() };
        let find = |pairs: &[(String, String)], name: &str| {
            let found = pairs.iter().find(|(key, _)| key == name);
            found.map(|(_, value)| value.clone()).unwrap_or_default()
        };
        match url.path() {
            "/.well-known/oauth-protected-resource/mcp" => ok(json!({
                "resource": format!("{here}/mcp"),
                "authorization_servers": [here],
                "scopes_supported": ["things.read"],
            })),
            "/.well-known/oauth-authorization-server" => {
                let mut about = json!({
                    "issuer": here,
                    "authorization_endpoint": format!("{here}/authorize"),
                    "token_endpoint": format!("{here}/token"),
                    "code_challenge_methods_supported": ["S256"],
                });
                if !books.closed {
                    about["registration_endpoint"] = json!(format!("{here}/register"));
                }
                ok(about)
            }
            "/register" => {
                books.count += 1;
                let app = (format!("app-{}", books.count), "app-secret".to_string());
                books.apps.push(app.clone());
                let asked: Value = serde_json::from_slice(body).unwrap_or_default();
                ok(json!({
                    "client_id": app.0,
                    "client_secret": app.1,
                    "redirect_uris": asked["redirect_uris"],
                }))
            }
            "/authorize" => {
                let asked = pairs(&url);
                let known = books
                    .apps
                    .iter()
                    .any(|(id, _)| *id == find(&asked, "client_id"));
                if !known || find(&asked, "code_challenge").is_empty() {
                    return no("invalid_request");
                }
                let mut back = Url::parse(&find(&asked, "redirect_uri")).ok()?;
                books.count += 1;
                let code = format!("code-{}", books.count);
                match &books.says_no {
                    Some(words) => back
                        .query_pairs_mut()
                        .append_pair("error", "access_denied")
                        .append_pair("error_description", words),
                    None => back.query_pairs_mut().append_pair("code", &code),
                };
                back.query_pairs_mut()
                    .append_pair("state", &find(&asked, "state"));
                books.code = Some(code);
                let to = format!("Location: {back}\r\n");
                Some(("302 Found".into(), to, String::new()))
            }
            "/token" => {
                let form = format!("http://form/?{}", String::from_utf8_lossy(body));
                let asked = pairs(&Url::parse(&form).ok()?);
                books.asked.push(asked.clone());
                let good = if find(&asked, "grant_type") == "refresh_token" {
                    let renews = find(&asked, "refresh_token");
                    let place = books.renewals.iter().position(|known| *known == renews);
                    place.map(|place| books.renewals.remove(place)).is_some()
                } else {
                    let code = books.code.take();
                    code == Some(find(&asked, "code")) && !find(&asked, "code_verifier").is_empty()
                };
                if !good {
                    return no("invalid_grant");
                }
                books.count += 1;
                let (token, renews) = (
                    format!("token-{}", books.count),
                    format!("renews-{}", books.count),
                );
                // An older token stops when there's a new one.
                books.tokens = vec![token.clone()];
                books.renewals.push(renews.clone());
                ok(json!({
                    "access_token": token,
                    "token_type": "Bearer",
                    "refresh_token": renews,
                    "expires_in": books.lasts.unwrap_or(3600),
                }))
            }
            _ => None,
        }
    }

    /// Whether a request brings a token that works.
    fn lets_in(&self, lines: &[String]) -> bool {
        let books = self.books();
        lines.iter().any(|line| {
            let token = line
                .split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .and_then(|(_, value)| value.trim().strip_prefix("Bearer "));
            token.is_some_and(|token| books.tokens.iter().any(|known| known == token))
        })
    }

    /// Whether an app's request brings its secret, if it has one.
    fn proven(&self, lines: &[String], body: &[u8]) -> bool {
        let form = format!("http://form/?{}", String::from_utf8_lossy(body));
        let form = Url::parse(&form).ok();
        let id = form.and_then(|form| {
            let mut pairs = form.query_pairs().into_owned();
            pairs.find(|(key, _)| key == "client_id").map(|(_, id)| id)
        });
        let open =
            |(known, secret): &(String, String)| Some(known) == id.as_ref() && secret.is_empty();
        self.books().apps.iter().any(open)
            || lines
                .iter()
                .any(|line| line.to_lowercase().starts_with("authorization: basic "))
    }
}

/// Opens `page` the way a browser does, says yes there, and follows the way
/// back. What the last page shows.
pub async fn browse(page: &str) -> Result<String, reqwest::Error> {
    let answer = reqwest::Client::new().get(page).send().await?;
    answer.text().await
}

impl FakeServer {
    /// `work` gets a tool's name and arguments. `Err` is an error the tool
    /// reports.
    pub fn new(
        tools: Value,
        work: impl Fn(&str, &Value) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            modern: true,
            tools,
            work: Arc::new(work),
            asked: Arc::default(),
            down: Arc::default(),
            accounts: None,
        }
    }

    /// Answers only those who signed in with `accounts`.
    pub fn behind(mut self, accounts: &Accounts) -> Self {
        self.accounts = Some(accounts.clone());
        self
    }

    /// Hangs up on everyone from now on (`true`), like a server that
    /// stopped, or answers again.
    pub fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    /// Only the older protocol, with a greeting.
    pub fn older(mut self) -> Self {
        self.modern = false;
        self
    }

    /// Everything it was asked so far.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The answer to one message. None: it wants no answer.
    pub fn answer(&self, message: &Value, headers: Vec<String>) -> Option<Value> {
        let method = message["method"].as_str().unwrap_or_default();
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Asked {
                method: method.to_string(),
                params: message["params"].clone(),
                headers,
            });
        let id = message.get("id")?;
        let about = json!({"name": "fake", "version": "1"});
        let result = match method {
            "server/discover" if self.modern => json!({
                "supportedVersions": ["2026-07-28"],
                "capabilities": {"tools": {}},
                "ttlMs": 0,
                "cacheScope": "private",
            }),
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": about,
            }),
            "tools/list" => json!({
                "tools": self.tools,
                "ttlMs": 0,
                "cacheScope": "private",
            }),
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap_or_default();
                let (text, failed) = match (self.work)(name, &message["params"]["arguments"]) {
                    Ok(text) => (text, false),
                    Err(text) => (text, true),
                };
                json!({"content": [{"type": "text", "text": text}], "isError": failed})
            }
            _ => {
                let error = json!({"code": -32601, "message": format!("no method {method}")});
                return Some(json!({"jsonrpc": "2.0", "id": id, "error": error}));
            }
        };
        let mut result = result;
        if self.modern {
            result["resultType"] = json!("complete");
        }
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// Answers over HTTP from now on, and returns its address. It stops with
    /// the test.
    pub fn start(&self) -> std::io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = format!("http://{}/mcp", listener.local_addr()?);
        let server = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || server.talk(stream));
            }
        });
        Ok(address)
    }

    fn talk(&self, stream: TcpStream) -> std::io::Result<()> {
        if self.down.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            lines.push(line.trim().to_string());
        }
        let length = lines.iter().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            let length = name.eq_ignore_ascii_case("content-length");
            length.then(|| value.trim().parse::<usize>().ok())?
        });
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body)?;
        let first = lines.first().cloned().unwrap_or_default();
        if let Some(accounts) = &self.accounts {
            let here = format!("http://{}", stream.local_addr()?);
            let to_tools = first.split(' ').nth(1) == Some("/mcp");
            let answer = if to_tools && accounts.lets_in(&lines) {
                None
            } else if to_tools {
                let place = format!("{here}/.well-known/oauth-protected-resource/mcp");
                let header = format!("WWW-Authenticate: Bearer resource_metadata=\"{place}\"\r\n");
                Some(("401 Unauthorized".into(), header, String::new()))
            } else if first.contains(" /token ") && !accounts.proven(&lines, &body) {
                Some((
                    "401 Unauthorized".into(),
                    String::new(),
                    r#"{"error":"invalid_client"}"#.into(),
                ))
            } else {
                let found = accounts.answer(&here, &first, &body);
                Some(found.unwrap_or(("404 Not Found".into(), String::new(), String::new())))
            };
            if let Some((status, header, answer)) = answer {
                let mut stream = stream;
                return write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{header}Content-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        }
        let message: Value = serde_json::from_slice(&body).unwrap_or_default();
        let (status, answer) = if !first.starts_with("POST") {
            // It never has news of its own.
            ("405 Method Not Allowed", String::new())
        } else {
            match self.answer(&message, lines) {
                // How older servers on the web say they don't know it.
                Some(answer) if answer["error"].is_object() => {
                    ("400 Bad Request", answer.to_string())
                }
                Some(answer) => ("200 OK", answer.to_string()),
                None => ("202 Accepted", String::new()),
            }
        };
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{answer}",
            answer.len()
        )
    }
}

/// Two tools to try things with: one that only looks, one that changes
/// something.
pub fn two_tools() -> Value {
    json!([
        {
            "name": "get_time",
            "title": "Get the time",
            "description": "The time in a city.",
            "inputSchema": {
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"],
            },
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "set_alarm",
            "description": "Sets an alarm.",
            "inputSchema": {
                "type": "object",
                "properties": {"at": {"type": "string"}, "tool": {"type": "string"}},
                "required": ["at"],
            },
        },
    ])
}
