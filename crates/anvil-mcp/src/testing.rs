//! A small tool server for tests, here and in other crates (the `testing`
//! feature). It answers over HTTP on this computer, or wherever its messages
//! are carried to ([`FakeServer::answer`]).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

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
        }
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
        let post = lines.first().is_some_and(|line| line.starts_with("POST"));
        let message: Value = serde_json::from_slice(&body).unwrap_or_default();
        let (status, answer) = if !post {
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
