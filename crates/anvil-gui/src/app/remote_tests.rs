//! Remote mode end to end: a phone pairs with the demo's window, sends it a
//! task, answers its approval from afar, and sees the run finish there.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anvil_remote::protocol::{
    Answer, Asking, ChatView, Choices, FileDiff, Kept, Message, Mode, Status,
};
use anvil_remote::{Client, Computer, RemoteError};
use eframe::egui;
use egui_kittest::kittest::Queryable;

use super::files_tests::{LIB, read, real, with_sandbox};
use super::ui_tests::{demo, frames, picture, wait_for};
use crate::thread::Item;

/// What the phone saw.
struct Seen {
    paired: Computer,
    computer: String,
    asked: String,
    end: ChatView,
    listed: usize,
    stranger: RemoteError,
}

async fn phone(link: String) -> Result<Seen, RemoteError> {
    let computer = Client::pair(&link, "Test iPhone").await?;
    let client = Client::new(computer)?;
    let about = client.about().await?;
    assert!(about.developer);
    let message = Message {
        chat: None,
        text: "Fix the failing test".into(),
        mode: Mode::Agent,
        project: None,
        heard: true,
    };
    let chat = client.send(&message).await?.chat;
    // Another one while it runs: the computer runs one at a time.
    let busy = client.send(&message).await.unwrap_err();
    assert!(
        busy.to_string().contains("working on another chat"),
        "{busy}"
    );

    let mut view = client.view(chat, 0, None).await?;
    let started = Instant::now();
    let waiting = loop {
        if let Some(waiting) = &view.waiting {
            break waiting.clone();
        }
        assert!(
            started.elapsed() < Duration::from_secs(40),
            "it never asked"
        );
        view = client.view(chat, 0, Some(view.revision)).await?;
    };
    assert_eq!(waiting.asking, Asking::YesNo);
    assert!(waiting.always, "a command can be always allowed");
    let wrong = client
        .answer(chat, &Answer::Words("sure".into()))
        .await
        .unwrap_err();
    assert!(wrong.to_string().contains("yes or a no"), "{wrong}");
    client.answer(chat, &Answer::Yes).await?;
    while view.status == Status::Running || view.status == Status::NeedsYou {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "it never ended"
        );
        view = client.view(chat, 0, Some(view.revision)).await?;
    }
    let listed = client.chats().await?.len();
    // A phone the window never paired.
    let mut stranger = client.computer();
    stranger.key = "not-a-key".into();
    let stranger = Client::new(stranger)?.chats().await.unwrap_err();
    Ok(Seen {
        paired: client.computer(),
        computer: about.computer,
        asked: waiting.title,
        end: view,
        listed,
        stranger,
    })
}

#[test]
fn a_phone_runs_a_task_here_and_answers_its_approval() {
    let project = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    {
        let app = harness.state_mut();
        app.remote.dir = phones.path().to_path_buf();
        app.remote.computer = "Test Mac".into();
        app.prefs.remote.on = true;
        app.prefs.remote.port = 0;
    }
    frames(&mut harness, 2);
    let server = harness.state().remote.server().expect("it listens");
    let mut link = server.pairing().unwrap();
    link.hosts = vec!["127.0.0.1".into()];
    let link = link.to_url();

    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _ = done.send(runtime.block_on(phone(link)));
    });
    // The window answers while it draws, as it would hidden in the Dock.
    let start = Instant::now();
    let seen = loop {
        if let Ok(seen) = result.try_recv() {
            break seen.unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "the phone never finished"
        );
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    };

    assert_eq!(seen.computer, "Test Mac");
    assert_eq!(seen.asked, "Run this command?");
    assert_eq!(seen.end.status, Status::ReadyToReview);
    let turn = &seen.end.turns[0];
    assert_eq!(turn.you, "Fix the failing test");
    assert_eq!(turn.outcome.as_deref(), Some("done"));
    assert!(turn.steps.iter().any(|step| step.verb == "You allowed"));
    assert!(!seen.end.changed.is_empty(), "the edit is there to review");
    assert_eq!(seen.listed, 1);
    assert!(
        matches!(seen.stranger, RemoteError::NotPaired(_)),
        "{}",
        seen.stranger
    );

    // It's the window's own chat: in its list, with the phone's note.
    let app = harness.state();
    assert_eq!(app.tasks.len(), 1);
    let from_phone =
        |item: &Item| matches!(item, Item::Note(note) if note == "Sent from your phone");
    assert!(app.tasks[0].thread.items.iter().any(from_phone));
    assert_eq!(app.remote.server().unwrap().phones()[0].name, "Test iPhone");
    assert!(app.tasks[0].turns[0].heard, "you hear the answer");

    // Asked which mode should do it, the phone picks one: what you said goes
    // again, and you still hear the answer.
    let (chat, paired) = (app.tasks[0].id, seen.paired);
    let task = &mut harness.state_mut().tasks[0];
    task.thread.items.push(Item::SwitchMode { answer: None });
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let answer = Answer::Choice("Agent".into());
        let client = Client::new(paired).unwrap();
        let _ = done.send(runtime.block_on(client.answer(chat, &answer)));
    });
    let start = Instant::now();
    while harness.state().tasks[0].turns.len() < 2 {
        if let Ok(Err(error)) = result.try_recv() {
            panic!("{error}");
        }
        assert!(start.elapsed() < Duration::from_secs(30), "it never went");
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    assert!(harness.state().tasks[0].turns[1].heard);
}

/// What to apply, as a phone says it.
fn choices(revision: &str, files: &[FileDiff], kept: &[bool]) -> Choices {
    let files = files.iter().map(|file| Kept {
        path: file.path.clone(),
        kept: kept.to_vec(),
    });
    Choices {
        revision: revision.into(),
        files: files.collect(),
    }
}

/// Applies once the window has read the changes: after a no, it reads them
/// again.
async fn apply(phone: &Client, chat: u64, choices: &Choices) -> Result<(), RemoteError> {
    let started = Instant::now();
    loop {
        match phone.apply(chat, Some(choices)).await {
            Err(error)
                if error.to_string().contains("busy")
                    && started.elapsed() < Duration::from_secs(20) =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            said => return said,
        }
    }
}

/// Reviews chat `chat` and applies its first part only.
async fn reviewer(link: String, chat: u64) -> Result<(), RemoteError> {
    let phone = Client::new(Client::pair(&link, "Test iPhone").await?)?;
    let changes = phone.changes(chat).await?;
    assert!(changes.can_settle);
    let files = changes.files;
    // As it was left in the window.
    assert_eq!(files[0].kept, [false, true]);
    let revision = changes.revision.expect("the computer takes choices");
    for (wrong, why) in [
        (
            choices("0123", &files, &[true, false]),
            "look at them again",
        ),
        (choices(&revision, &files, &[true]), "look at them again"),
        (choices(&revision, &[], &[]), "rejected every change"),
        (
            choices(&revision, &files, &[false, false]),
            "rejected every change",
        ),
    ] {
        let said = apply(&phone, chat, &wrong).await.unwrap_err();
        assert!(said.to_string().contains(why), "{said}");
    }
    let mine = choices(&revision, &files, &[true, false]);
    apply(&phone, chat, &mine).await?;
    // It answered once it was done.
    assert!(phone.view(chat, 0, None).await?.settled);
    let again = phone.apply(chat, Some(&mine)).await.unwrap_err();
    assert!(again.to_string().contains("already"), "{again}");
    Ok(())
}

#[test]
fn a_phone_applies_one_part_and_leaves_the_other_out() {
    let folder = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    let (project, _sandbox) = with_sandbox(folder.path());
    let mut h = real(project.path());
    h.state_mut().current = Some(0);
    wait_for(&mut h, "changes", |h| {
        !h.state().tasks[0].review.files.is_empty()
    });
    h.state_mut().tasks[0].review.files[0].accepted = vec![false, true];
    {
        let app = h.state_mut();
        app.remote.dir = phones.path().to_path_buf();
        app.prefs.developer = true;
        app.prefs.remote.on = true;
        app.prefs.remote.port = 0;
    }
    frames(&mut h, 2);
    let chat = h.state().tasks[0].id;
    let server = h.state().remote.server().expect("it listens");
    let mut link = server.pairing().unwrap();
    link.hosts = vec!["127.0.0.1".into()];
    let link = link.to_url();
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _ = done.send(runtime.block_on(reviewer(link, chat)));
    });
    let start = Instant::now();
    loop {
        match result.try_recv() {
            Ok(reviewed) => break reviewed.unwrap(),
            Err(mpsc::TryRecvError::Disconnected) => panic!("the phone's checks failed"),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(start.elapsed() < Duration::from_secs(60), "it never ended");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    // The first part, though the window had left it out; not the second.
    let first = LIB.replace("//! Text spans.", "//! Spans of text.");
    assert_eq!(read(project.path(), "src/lib.rs"), first);
    assert!(h.state().tasks[0].applied, "Undo apply takes it back");
}

#[test]
fn settings_pair_a_phone_with_a_qr_code() {
    let project = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    harness.state_mut().remote.dir = phones.path().to_path_buf();
    harness.state_mut().prefs.remote.port = 0;
    harness.state_mut().settings_open = true;
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Show QR code…").is_none());
    let switch = egui::accesskit::Role::Switch;
    let name = "Use Anvil from your phone";
    harness.get_by_role_and_label(switch, name).scroll_to_me();
    frames(&mut harness, 3);
    harness.get_by_role_and_label(switch, name).click();
    frames(&mut harness, 3);
    assert!(
        harness.state().remote.server().is_some(),
        "it listens once it's on"
    );
    harness.get_by_label("Show QR code…").scroll_to_me();
    frames(&mut harness, 3);
    harness.get_by_label("Show QR code…").click();
    frames(&mut harness, 3);
    assert!(!harness.state().settings_open);
    assert!(harness.query_by_label("Pair a phone").is_some());
    assert!(harness.query_by_label("Copy the link").is_some());
    picture(&mut harness, "pair-a-phone");
    harness.get_by_label("Close").click();
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Copy the link").is_none());

    // Off again: it stops listening.
    harness.state_mut().prefs.remote.on = false;
    frames(&mut harness, 2);
    assert!(harness.state().remote.server().is_none());
}
