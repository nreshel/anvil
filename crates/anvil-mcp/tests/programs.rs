//! Tool servers that are programs: starting, talking and stopping.
//!
//! The server has to be a real program, so this test starts itself again,
//! with a word that says what kind of server to be. That's why it has its own
//! `main` (`harness = false`): the usual one prints lines of its own, and a
//! server's output is only for its messages.

// A test with a `main` of its own, which Clippy doesn't see as one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anvil_mcp::testing::{FakeServer, two_tools};
use anvil_mcp::{Connection, Limits, McpError, Server};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn main() {
    if let Ok(kind) = std::env::var("FAKE_SERVER") {
        return serve(&kind);
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        both_protocols_work().await;
        one_that_stops_at_the_first_question_gets_a_second_chance().await;
        its_last_words_say_why_it_stopped().await;
        waiting_ends().await;
        what_it_starts_ends_with_it().await;
    });
    println!("programs: 5 checks passed");
}

/// The server's side.
fn serve(kind: &str) {
    if kind == "broken" {
        eprintln!("Traceback: no config\n");
        eprintln!("KeyError: 'TOKEN'");
        std::process::exit(1);
    }
    if kind == "parent" {
        // Starts another server and waits for it, like npx does.
        let me = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(me);
        let mut child = child.env("FAKE_SERVER", "modern").spawn().unwrap();
        std::fs::write(std::env::var("PID_FILE").unwrap(), child.id().to_string()).unwrap();
        child.wait().unwrap();
        return;
    }
    let server = FakeServer::new(two_tools(), |name, arguments| match name {
        "get_time" => Ok(format!("12:00 in {}", arguments["city"])),
        _ => Err("no alarms today".into()),
    });
    let server = if kind == "modern" {
        server
    } else {
        server.older()
    };
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if kind == "strict" && message["method"] == "server/discover" {
            std::process::exit(1);
        }
        if kind == "silent" {
            continue;
        }
        if let Some(answer) = server.answer(&message, Vec::new()) {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{answer}").unwrap();
            out.flush().unwrap();
        }
    }
}

async fn connect(kind: &str, env: &[(&str, &str)], start: u64) -> Result<Server, McpError> {
    let mut env: BTreeMap<String, String> = env
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    env.insert("FAKE_SERVER".into(), kind.into());
    let connection = Connection::Command {
        command: std::env::current_exe().unwrap().display().to_string(),
        args: Vec::new(),
        env,
        cwd: None,
    };
    let limits = Limits {
        start: Duration::from_secs(start),
        ..Limits::default()
    };
    Server::connect(
        &connection,
        Path::new("."),
        limits,
        None,
        &CancellationToken::new(),
    )
    .await
}

async fn ask(server: &Server, tool: &str, arguments: Value) -> Result<String, McpError> {
    let arguments = arguments.as_object().unwrap().clone();
    server
        .call(tool, arguments, &CancellationToken::new())
        .await
}

async fn both_protocols_work() {
    for kind in ["modern", "older"] {
        let server = connect(kind, &[], 20).await.unwrap();
        let names: Vec<_> = server.tools().iter().map(|tool| &tool.name).collect();
        assert_eq!(names, ["get_time", "set_alarm"]);
        assert!(server.tools()[0].read_only && !server.tools()[1].read_only);
        assert_eq!(server.tools()[0].title, "Get the time");
        assert_eq!(server.tools()[1].title, "set alarm");
        let said = ask(&server, "get_time", json!({"city": "Delft"})).await;
        assert_eq!(said.unwrap(), "12:00 in \"Delft\"", "{kind}");
        let said = ask(&server, "set_alarm", json!({"at": "7"})).await;
        assert_eq!(said, Err(McpError::Refused("no alarms today".into())));
        server.close().await;
    }
}

async fn one_that_stops_at_the_first_question_gets_a_second_chance() {
    let server = connect("strict", &[], 20).await.unwrap();
    assert_eq!(server.tools().len(), 2);
    server.close().await;
}

async fn its_last_words_say_why_it_stopped() {
    let Err(error) = connect("broken", &[], 20).await else {
        panic!("it can't have started");
    };
    let said = error.to_string();
    assert!(said.contains("KeyError: 'TOKEN'"), "{said}");

    let missing = Connection::Command {
        command: "no-such-program-here".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
    };
    let cancel = CancellationToken::new();
    let opened = Server::connect(&missing, Path::new("."), Limits::default(), None, &cancel).await;
    assert_eq!(
        opened.err(),
        Some(McpError::NotFound("no-such-program-here".into()))
    );
}

async fn waiting_ends() {
    let started = Instant::now();
    assert_eq!(
        connect("silent", &[], 1).await.err(),
        Some(McpError::Slow(1))
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A server that started another program: both are gone after `close`.
async fn what_it_starts_ends_with_it() {
    let file = std::env::temp_dir().join(format!("anvil-mcp-{}.pid", std::process::id()));
    let server = connect("parent", &[("PID_FILE", &file.display().to_string())], 20)
        .await
        .unwrap();
    let pid = std::fs::read_to_string(&file).unwrap();
    let _ = std::fs::remove_file(&file);
    assert!(running(&pid), "the child should be running");
    server.close().await;
    for _ in 0..60 {
        if !running(&pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the child {pid} is still running");
}

fn running(pid: &str) -> bool {
    let output = if cfg!(windows) {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
    } else {
        std::process::Command::new("ps").args(["-p", pid]).output()
    };
    let text = String::from_utf8_lossy(&output.unwrap().stdout).into_owned();
    text.split_whitespace().any(|word| word == pid)
}
