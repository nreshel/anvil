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
    /// Its changes were applied (true) or discarded (false).
    settled: Option<bool>,
    /// What the phone kept of them, if it said.
    choices: Option<Choices>,
    /// It's an Anvil from before photos and files.
    old: bool,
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
            attached: Vec::new(),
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
            changed: vec!["src/lib.rs".into()],
            settled: self.settled.is_some(),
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
                    // The server says where it is.
                    hosts: Vec::new(),
                    attachments: !self.old,
                    blind: false,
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
            Call::Changes { reply, .. } => {
                let files = if self.settled.is_some() {
                    Vec::new()
                } else {
                    vec![FileDiff {
                        path: "src/lib.rs".into(),
                        kind: "modified".into(),
                        before: "fn a() {}\n".into(),
                        after: "fn a() {}\nfn b() {}\n".into(),
                        left_out: false,
                        kept: vec![true],
                    }]
                };
                let can_settle = self.settled.is_none();
                let _ = reply.send(Ok(Changes {
                    files,
                    can_settle,
                    revision: Some("abc".into()),
                }));
            }
            Call::Apply { reply, .. } | Call::Discard { reply, .. } if self.settled.is_some() => {
                let _ = reply.send(Err("Its changes were applied or discarded already.".into()));
            }
            Call::Apply { choices, reply, .. } => {
                self.settled = Some(true);
                self.choices = choices;
                let _ = reply.send(Ok(()));
            }
            Call::Discard { reply, .. } => {
                self.settled = Some(false);
                let _ = reply.send(Ok(()));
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
        attachments: Vec::new(),
        heard: true,
    };
    assert_eq!(phone.send(&message).await.unwrap(), Sent { chat: 7 });
    assert_eq!(window.lock().unwrap().sent[0], message);
    // One you typed is as an older computer knows it, and an older phone's
    // is one you typed.
    let typed = Message {
        heard: false,
        ..message.clone()
    };
    let sent = serde_json::to_string(&typed).unwrap();
    assert!(!sent.contains("heard"), "{sent}");
    assert_eq!(serde_json::from_str::<Message>(&sent).unwrap(), typed);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_learns_where_the_computer_is_and_reviews_its_changes() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let (server, desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    let window = Arc::new(Mutex::new(Window::default()));
    run(desk, Arc::clone(&window));
    // The link names the computer on the local network too, last.
    let mut link = server.pairing().unwrap();
    let name = crate::local_name(server.fingerprint());
    assert_eq!(link.hosts.last(), Some(&name));
    assert!(name.starts_with("anvil-") && name.ends_with(".local"));
    here(&mut link);
    let computer = Client::pair(&link.to_url(), "Test iPhone").await.unwrap();
    assert_eq!(computer.hosts, ["127.0.0.1"]);

    // It says where else it is: the phone keeps that, after the address
    // that answers.
    let phone = Client::new(computer).unwrap();
    let about = phone.about().await.unwrap();
    assert_eq!(about.hosts.last(), Some(&name));
    let known = phone.computer().hosts;
    assert_eq!(known[0], "127.0.0.1");
    assert!(known.contains(&name));

    // Its changes, to review, then applied; once only.
    let changes = phone.changes(7).await.unwrap();
    assert!(changes.can_settle);
    assert_eq!(changes.files[0].path, "src/lib.rs");
    assert!(changes.files[0].after.contains("fn b"));
    let choices = Choices {
        revision: changes.revision.unwrap(),
        files: vec![Kept {
            path: "src/lib.rs".into(),
            kept: vec![false],
        }],
    };
    phone.apply(7, Some(&choices)).await.unwrap();
    assert_eq!(window.lock().unwrap().choices, Some(choices));
    assert_eq!(window.lock().unwrap().settled, Some(true));
    assert!(phone.view(7, 0, None).await.unwrap().settled);
    assert!(phone.changes(7).await.unwrap().files.is_empty());
    assert_eq!(
        phone.discard(7).await.unwrap_err(),
        RemoteError::Refused("Its changes were applied or discarded already.".into())
    );
}

#[test]
fn a_phone_keeps_a_few_addresses_and_the_one_that_answers() {
    let client = Client::new(Computer {
        name: "Test Mac".into(),
        hosts: vec!["10.0.0.2".into()],
        port: 1,
        fingerprint: "00".repeat(32),
        key: String::new(),
    })
    .unwrap();
    let many: Vec<String> = (3..20).map(|n| format!("10.0.0.{n}")).collect();
    client.learn(&many);
    client.learn(&["10.0.0.2".into(), " ".into()]);
    let hosts = client.computer().hosts;
    assert_eq!(hosts.len(), 8);
    assert_eq!(hosts[0], "10.0.0.2");
    // The newest are kept: the computer said them last.
    assert_eq!(hosts.last().unwrap(), "10.0.0.19");

    // Several told of at once: the ones it had make room, not each other.
    let names = ["mac.tail1234.ts.net", "anvil-abcd1234.local"].map(String::from);
    client.learn(&names);
    let hosts = client.computer().hosts;
    assert_eq!((hosts.len(), hosts[0].as_str()), (8, "10.0.0.2"));
    assert_eq!(hosts[6..], names);
}

/// An older phone says nothing about parts, and an older computer nothing
/// about revisions: each is told from one that does.
#[tokio::test(flavor = "multi_thread")]
async fn older_phones_and_computers_still_apply_everything() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let (server, desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    let window = Arc::new(Mutex::new(Window::default()));
    run(desk, Arc::clone(&window));
    let mut link = server.pairing().unwrap();
    here(&mut link);
    let phone = Client::new(Client::pair(&link.to_url(), "Phone").await.unwrap()).unwrap();
    phone.apply(7, None).await.unwrap();
    assert_eq!(window.lock().unwrap().settled, Some(true));
    assert_eq!(window.lock().unwrap().choices, None);

    let old = r#"{"files": [{"path": "a", "kind": "added", "before": "", "after": "x",
        "left_out": false}], "can_settle": true}"#;
    let old: Changes = serde_json::from_str(old).unwrap();
    assert_eq!(old.revision, None);
    assert!(old.files[0].kept.is_empty());
}

/// A phone paired with a computer that has `window`.
async fn paired(dir: &std::path::Path, window: &Arc<Mutex<Window>>) -> (Server, Client) {
    let runtime = tokio::runtime::Handle::current();
    let (server, desk) = Server::start(dir, 0, "Test Mac", || {}, &runtime).unwrap();
    run(desk, Arc::clone(window));
    let mut link = server.pairing().unwrap();
    here(&mut link);
    let computer = Client::pair(&link.to_url(), "Phone").await.unwrap();
    (server, Client::new(computer).unwrap())
}

fn with_files(files: &[(&str, usize)]) -> Message {
    let files = files.iter().map(|(name, bytes)| Attachment {
        name: name.to_string(),
        data: vec![0xff; *bytes],
    });
    Message {
        chat: None,
        text: "What is it?".into(),
        mode: Mode::Chat,
        project: None,
        attachments: files.collect(),
        heard: false,
    }
}

/// Sends it as a phone would that checks nothing.
async fn unchecked(phone: &Client, message: &Message) -> Result<Sent, RemoteError> {
    let (post, limit) = (reqwest::Method::POST, Duration::from_secs(20));
    phone.call(post, "/v1/chats", Some(message), limit).await
}

#[tokio::test(flavor = "multi_thread")]
async fn photos_and_files_go_with_a_message() {
    let dir = tempfile::tempdir().unwrap();
    let window = Arc::new(Mutex::new(Window::default()));
    let (_server, phone) = paired(dir.path(), &window).await;
    // All a message takes, in one file and in several.
    for message in [
        with_files(&[("Photo.jpg", crate::MOST_BYTES)]),
        with_files(&[("a.txt", 1); crate::MOST_FILES]),
    ] {
        assert_eq!(phone.send(&message).await.unwrap(), Sent { chat: 7 });
        assert!(window.lock().unwrap().sent.pop() == Some(message));
    }

    // More is refused before it's sent, and by the computer if a phone
    // sends it anyway.
    let much = with_files(&[("a.jpg", crate::MOST_BYTES), ("b.jpg", 1)]);
    let many = with_files(&[("a.txt", 1); crate::MOST_FILES + 1]);
    for (message, why) in [(&much, "16 MiB"), (&many, "16 photos and files")] {
        for said in [phone.send(message).await, unchecked(&phone, message).await] {
            let said = said.unwrap_err();
            assert!(matches!(said, RemoteError::Refused(_)), "{said:?}");
            assert!(said.to_string().contains(why), "{said}");
        }
    }
    assert!(window.lock().unwrap().sent.is_empty());
}

/// An older computer would answer the words and never mention the photo, and
/// an older phone doesn't know of attachments at all.
#[tokio::test(flavor = "multi_thread")]
async fn older_phones_and_computers_talk_in_words_only() {
    let dir = tempfile::tempdir().unwrap();
    let window = Arc::new(Mutex::new(Window {
        old: true,
        ..Window::default()
    }));
    let (_server, phone) = paired(dir.path(), &window).await;
    let mut message = with_files(&[("Photo.jpg", 3)]);
    let said = phone.send(&message).await.unwrap_err().to_string();
    assert!(said.contains("Test Mac is too old"), "{said}");
    assert!(window.lock().unwrap().sent.is_empty());
    // Words go there as before, exactly as an older phone says them.
    message.attachments.clear();
    phone.send(&message).await.unwrap();
    let words = r#"{"chat":null,"text":"What is it?","mode":"chat","project":null}"#;
    assert_eq!(serde_json::to_string(&message).unwrap(), words);
    assert_eq!(serde_json::from_str::<Message>(words).unwrap(), message);

    let about = r#"{"protocol": 1, "computer": "Mac", "version": "0.1.0", "developer": true,
        "model": null, "projects": []}"#;
    let about: About = serde_json::from_str(about).unwrap();
    assert!(!about.attachments && !about.blind);
    let turn = r#"{"you": "Hi", "text": "", "thinking": "", "steps": [], "outcome": null,
        "note": null}"#;
    let turn: Turn = serde_json::from_str(turn).unwrap();
    assert!(turn.attached.is_empty());
}

/// Asks the local network for the computer's name, as a phone's system
/// does when an address it has stops answering.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a network that carries multicast"]
async fn the_computer_answers_for_its_name_on_the_local_network() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let (server, _desk) = Server::start(dir.path(), 0, "Test Mac", || {}, &runtime).unwrap();
    let name = format!("{}.", crate::local_name(server.fingerprint()));
    let asking = mdns_sd::ServiceDaemon::new().unwrap();
    let answers = asking.resolve_hostname(&name, Some(5000)).unwrap();
    let found = tokio::task::spawn_blocking(move || {
        while let Ok(event) = answers.recv() {
            match event {
                mdns_sd::HostnameResolutionEvent::AddressesFound(_, found) => return Some(found),
                mdns_sd::HostnameResolutionEvent::SearchTimeout(_) => return None,
                _ => {}
            }
        }
        None
    })
    .await
    .unwrap();
    let _ = asking.shutdown();
    assert!(
        found.is_some_and(|found| !found.is_empty()),
        "nobody answered for {name}"
    );
}
