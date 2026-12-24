//! Remote mode end to end: a phone pairs with the demo's window, sends it a
//! task, answers its approval from afar, and sees the run finish there.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anvil_remote::protocol::{Answer, Asking, ChatView, Message, Mode, Status};
use anvil_remote::{Client, RemoteError};
use eframe::egui;
use egui_kittest::kittest::Queryable;

use super::ui_tests::{demo, frames, picture};
use crate::thread::Item;

/// What the phone saw.
struct Seen {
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
    let mut stranger = client.computer().clone();
    stranger.key = "not-a-key".into();
    let stranger = Client::new(stranger)?.chats().await.unwrap_err();
    Ok(Seen {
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
    harness
        .get_by_role_and_label(switch, "Use Anvil from your phone")
        .click();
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
