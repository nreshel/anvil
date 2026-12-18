#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::protocol::*;
use crate::{Call, Client, Computer, Desk, Link, RemoteError, Server};

#[test]
fn a_pairing_link_says_everything_once() {
    let link = Link {
        computer: "Rod's Mac & more".into(),
        hosts: vec!["192.168.1.20".into(), "100.88.1.2".into()],
        port: 47823,
        fingerprint: "ab".repeat(32),
        code: "c0de".into(),
    };
    let url = link.to_url();
    assert!(url.starts_with("anvil://pair?v=1&name=Rod%27s%20Mac%20%26%20more&"));
    assert_eq!(Link::parse(&url).unwrap(), link);
    for wrong in [
        "https://example.com",
        "anvil://pair?name=x",
        &url.replace("fp=abab", "fp=zz"),
        &url.replace("port=47823", "port=0"),
    ] {
        assert!(
            matches!(Link::parse(wrong), Err(RemoteError::Link(_))),
            "{wrong}"
        );
    }
    let newer = url.replace("v=1", "v=9");
    assert!(
        Link::parse(&newer)
            .unwrap_err()
            .to_string()
            .contains("newer")
    );
}

/// A desktop app with one chat that waits for a yes.
#[derive(Default)]
struct Window {
    answered: Option<Answer>,
    sent: Vec<Message>,
}

impl Window {
    fn view(&self) -> ChatView {
        let step = Step {
            tool: "run_command".into(),
            verb: "Wants to run".into(),
            rest: "`cargo test`".into(),
            meta: String::new(),
            detail: String::new(),
            state: if self.answered.is_some() {
                StepState::Done
            } else {
                StepState::Waiting
            },
        };
        let turn = Turn {
            you: "test it".into(),
            text: String::new(),
            thinking: String::new(),
            steps: vec![step],
            outcome: None,
            note: None,
        };
        ChatView {
            id: 7,
            title: "test it".into(),
            project: "anvil".into(),
            status: if self.answered.is_some() {
                Status::Running
            } else {
                Status::NeedsYou
            },
            from: 0,
            turns: vec![turn],
            total: 1,
            waiting: self.answered.is_none().then(|| Waiting {
                asking: Asking::YesNo,
                title: "Run `cargo test`?".into(),
                detail: String::new(),
                yes: "Run".into(),
                always: true,
                choices: Vec::new(),
            }),
            changed: Vec::new(),
            revision: u64::from(self.answered.is_some()),
        }
    }

    fn take(&mut self, call: Call) {
        match call {
            Call::About(reply) => {
                let _ = reply.send(About {
                    protocol: VERSION,
                    computer: "Test Mac".into(),
                    version: "0.1.0".into(),
                    developer: true,
                    model: Some("local-coding".into()),
                    projects: vec![Project {
                        name: "anvil".into(),
                        path: "/src/anvil".into(),
                    }],
                });
            }
            Call::Chats(reply) => {
                let view = self.view();
                let _ = reply.send(vec![ChatSummary {
                    id: view.id,
                    title: view.title,
                    project: view.project,
                    status: view.status,
                }]);
            }
            Call::Send(message, reply) => {
                let answer = if message.text.is_empty() {
                    Err("Say something first.".to_string())
                } else {
                    Ok(Sent { chat: 7 })
                };
                self.sent.push(message);
                let _ = reply.send(answer);
            }
            Call::View { chat, reply, .. } => {
                let _ = reply.send((chat == 7).then(|| self.view()));
            }
            Call::Answer { answer, reply, .. } => {
                self.answered = Some(answer);
                let _ = reply.send(Ok(()));
            }
            Call::Stop { reply, .. } => {
                let _ = reply.send(Err("It isn't running.".into()));
            }
        }
    }
}

/// Answers the server's calls, as the app does each frame.
fn run(mut desk: Desk, window: Arc<Mutex<Window>>) {
    std::thread::spawn(move || {
        loop {
            while let Some(call) = desk.take() {
                let answer = matches!(call, Call::Answer { .. });
                window.lock().unwrap().take(call);
                if answer {
                    desk.changed();
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

fn here(link: &mut Link) {
    link.hosts = vec!["127.0.0.1".into()];
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_phone_follows_a_chat_and_answers_it() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let (server, desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    let window = Arc::new(Mutex::new(Window::default()));
    run(desk, Arc::clone(&window));

    // No phone is let in before pairing.
    let stranger = Client::new(Computer {
        name: "Test Mac".into(),
        hosts: vec!["127.0.0.1".into()],
        port: server.port(),
        fingerprint: server.fingerprint().to_string(),
        key: "guess".into(),
    })
    .unwrap();
    assert_eq!(
        stranger.about().await.unwrap_err(),
        RemoteError::NotPaired("Test Mac".into())
    );

    let mut link = server.pairing().unwrap();
    here(&mut link);
    // A dead address first: the next one is tried.
    link.hosts.insert(0, "nowhere.invalid".into());
    let computer = Client::pair(&link.to_url(), "Test iPhone").await.unwrap();
    assert_eq!(computer.name, "Test Mac");
    assert_eq!(computer.hosts[0], "127.0.0.1");
    assert_eq!(server.phones()[0].name, "Test iPhone");
    // The code is good once.
    assert!(Client::pair(&link.to_url(), "Another").await.is_err());

    let phone = Client::new(computer.clone()).unwrap();
    let about = phone.about().await.unwrap();
    assert_eq!(about.projects[0].name, "anvil");
    assert_eq!(phone.chats().await.unwrap()[0].status, Status::NeedsYou);

    let message = Message {
        chat: None,
        text: "test it".into(),
        mode: Mode::Agent,
        project: Some("/src/anvil".into()),
    };
    assert_eq!(phone.send(&message).await.unwrap(), Sent { chat: 7 });
    assert_eq!(window.lock().unwrap().sent[0], message);
    let empty = Message {
        text: String::new(),
        ..message
    };
    assert_eq!(
        phone.send(&empty).await.unwrap_err(),
        RemoteError::Refused("Say something first.".into())
    );

    let view = phone.view(7, 0, None).await.unwrap();
    assert_eq!(view.waiting.as_ref().unwrap().yes, "Run");
    assert!(matches!(
        phone.view(8, 0, None).await,
        Err(RemoteError::Refused(_))
    ));

    // Waiting for news: it comes once the chat changes.
    let waiting = {
        let computer = computer.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let client = Client::new(computer).unwrap();
            let view = client.view(7, 1, Some(view.revision)).await.unwrap();
            (view, started.elapsed())
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    phone.answer(7, &Answer::Always).await.unwrap();
    let (news, took) = waiting.await.unwrap();
    assert_eq!(news.status, Status::Running);
    assert!(news.waiting.is_none());
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(window.lock().unwrap().answered, Some(Answer::Always));

    assert_eq!(
        phone.stop(7).await.unwrap_err(),
        RemoteError::Refused("It isn't running.".into())
    );

    // Unpaired, its key works no more.
    server.forget(&server.phones()[0]).unwrap();
    assert_eq!(
        phone.about().await.unwrap_err(),
        RemoteError::NotPaired("Test Mac".into())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_paired_computer_is_trusted_and_it_stays_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let (server, desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    run(desk, Arc::new(Mutex::new(Window::default())));
    let mut link = server.pairing().unwrap();
    here(&mut link);
    link.fingerprint = "00".repeat(32);
    assert_eq!(
        Client::pair(&link.to_url(), "Phone").await.unwrap_err(),
        RemoteError::NotThatComputer("Test Mac".into())
    );
    // Started again, it's the same computer: the same certificate.
    let fingerprint = server.fingerprint().to_string();
    drop(server);
    let (again, _desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    assert_eq!(again.fingerprint(), fingerprint);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_isnt_there_says_so() {
    let phone = Client::new(Computer {
        name: "Test Mac".into(),
        hosts: vec!["127.0.0.1".into()],
        // Nothing listens there.
        port: 9,
        fingerprint: "00".repeat(32),
        key: "k".into(),
    })
    .unwrap();
    let error = phone.about().await.unwrap_err();
    assert_eq!(error, RemoteError::Unreachable("Test Mac".into()));
    assert!(error.to_string().contains("same network or Tailscale"));
}
