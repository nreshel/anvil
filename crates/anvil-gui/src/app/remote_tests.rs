//! Remote mode end to end: a phone pairs with the demo's window, sends it a
//! task, answers its approval from afar, and sees the run finish there.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anvil_remote::protocol::{
    Answer, Asking, Attachment, ChatView, Choices, FileDiff, Kept, Message, Mode, Status,
};
use anvil_remote::{Client, Computer, RemoteError};
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::App;
use super::files_tests::{LIB, read, real, with_sandbox};
use super::ui_tests::{demo, demo_with_config, frames, picture, wait_for};
use crate::attachments::Attachments;
use crate::task::Task;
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
        attachments: Vec::new(),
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

/// Runs what a phone does, paired with this window, which answers while it
/// draws. Phones' files and keys go in `dir`.
fn with_phone<T, F>(h: &mut Harness<'_, App>, dir: &Path, does: impl FnOnce(Client) -> F) -> T
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    {
        let app = h.state_mut();
        app.remote.dir = dir.to_path_buf();
        app.prefs.developer = true;
        app.prefs.remote.on = true;
        app.prefs.remote.port = 0;
    }
    frames(h, 2);
    let mut link = h.state().remote.server().unwrap().pairing().unwrap();
    link.hosts = vec!["127.0.0.1".into()];
    let runtime = h.state().handle.clone();
    let pairing = runtime.spawn(async move { Client::pair(&link.to_url(), "Phone").await });
    let phone = Client::new(runtime.block_on(pairing).unwrap().unwrap()).unwrap();
    let doing = runtime.spawn(does(phone));
    let start = Instant::now();
    while !doing.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(60), "it never ended");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    runtime.block_on(doing).unwrap()
}

fn with_files(chat: Option<u64>, files: &[(&str, &[u8])]) -> Message {
    let files = files.iter().map(|(name, data)| Attachment {
        name: name.to_string(),
        data: data.to_vec(),
    });
    Message {
        chat,
        text: "What do these say?".into(),
        mode: Mode::Chat,
        project: None,
        attachments: files.collect(),
        heard: false,
    }
}

/// Sends `message`, then stops the answer. The chat as it is then.
async fn send_and_stop(phone: &Client, message: &Message) -> Result<ChatView, RemoteError> {
    let chat = phone.send(message).await?.chat;
    phone.stop(chat).await?;
    let mut view = phone.view(chat, 0, None).await?;
    while matches!(view.status, Status::Running | Status::NeedsYou) {
        view = phone.view(chat, 0, Some(view.revision)).await?;
    }
    Ok(view)
}

/// Everything a phone sent that's kept in `dir`.
fn kept(dir: &Path) -> Vec<PathBuf> {
    let list = |dir: &Path| {
        let found = std::fs::read_dir(dir).into_iter().flatten();
        found.map(|entry| entry.unwrap().path()).collect::<Vec<_>>()
    };
    let mut kept: Vec<_> = list(&dir.join("received"))
        .iter()
        .flat_map(|folder| list(folder))
        .collect();
    kept.sort();
    kept
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

#[test]
fn a_phones_photos_and_files_stay_with_their_chat() {
    let project = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    let view = with_phone(&mut h, phones.path(), |phone| async move {
        assert!(phone.about().await?.attachments);
        // A path is only a name here.
        let first = with_files(None, &[("../../notes.txt", b"3 pm"), ("Photo.jpg", PNG)]);
        let view = send_and_stop(&phone, &first).await?;
        let next = with_files(Some(view.id), &[("Photo.jpg", PNG)]);
        send_and_stop(&phone, &next).await
    })
    .unwrap();
    let attached: Vec<_> = view.turns.iter().map(|turn| &turn.attached[..]).collect();
    assert_eq!(
        attached,
        [&["notes.txt", "Photo.jpg"][..], &["Photo 2.jpg"][..]]
    );

    // The window's chat has them, as if they were attached here.
    let app = h.state();
    let files: Vec<_> = app.tasks[0].turns.iter().map(|turn| &turn.files).collect();
    let read = Attachments::read(files[0]).unwrap();
    assert!(read.text.contains("--- Attachment: notes.txt ---\n3 pm"));
    assert_eq!(read.images.len(), 1);
    let said = |text: &str| {
        let is = |item: &Item| matches!(item, Item::Note(note) if note == text);
        app.tasks[0].thread.items.iter().any(is)
    };
    assert!(said("Attached notes.txt") && said("Attached Photo 2.jpg"));
    let mut named: Vec<_> = files.into_iter().flatten().cloned().collect();
    named.sort();
    assert_eq!(kept(phones.path()), named);
    assert_eq!(named.len(), 3);
    h.state_mut().current = Some(0);
    frames(&mut h, 3);
    for shown in ["Attached notes.txt", "Attached Photo 2.jpg"] {
        assert!(h.query_by_label(shown).is_some(), "{shown}");
    }
    picture(&mut h, "from-a-phone");

    // Kept with the chat, and deleted with it; another chat's stay.
    let saved = h.state().tasks[0].saved();
    assert!(Task::from_saved(saved).received.is_some());
    let other = with_phone(&mut h, phones.path(), |phone| async move {
        let other = with_files(None, &[("other.txt", b"other")]);
        send_and_stop(&phone, &other).await
    });
    assert_eq!(other.unwrap().turns[0].attached, ["other.txt"]);
    assert_eq!(kept(phones.path()).len(), 4);
    h.state_mut().delete_chat(0);
    let left = kept(phones.path());
    assert_eq!(left, h.state().tasks[0].turns[0].files);
    // The demo's chats go when it closes, and so do their files.
    h.state().forget_demo_files();
    assert!(kept(phones.path()).is_empty());
}

#[test]
fn what_the_model_cant_read_is_refused_and_not_kept() {
    let project = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    // Auto: gpt-oss-20b, which sees nothing, for Chat; Ollama's qwen4, which
    // Anvil can't tell about, for the rest.
    let mut h = demo_with_config(project.path());
    let refused = |h: &mut Harness<'_, App>, message: Message| {
        let said = with_phone(h, phones.path(), |phone| async move {
            let blind = phone.about().await.unwrap().blind;
            (phone.send(&message).await, blind)
        });
        assert!(kept(phones.path()).is_empty());
        assert!(h.state().tasks.is_empty());
        (said.0.unwrap_err().to_string(), said.1)
    };
    let photo = || with_files(None, &[("notes.txt", b"3 pm"), ("Photo.jpg", PNG)]);
    let (said, blind) = refused(&mut h, photo());
    assert!(said.contains("gpt-oss-20b on the computer can't see pictures"));
    assert!(!blind, "another mode may take it");
    h.state_mut().prefs.profile = Some("gpt-oss-20b".into());
    let mut agent = photo();
    agent.mode = Mode::Agent;
    let (said, blind) = refused(&mut h, agent);
    assert!(said.contains("can't see pictures"), "{said}");
    assert!(blind);

    let (said, _) = refused(&mut h, with_files(None, &[("a.zip", &[0, 1, 2])]));
    assert!(said.starts_with("a.zip: choose UTF-8 text"), "{said}");
    let long = vec![b'x'; 24_001];
    let (said, _) = refused(&mut h, with_files(None, &[("long.txt", &long)]));
    assert!(said.contains("exceed 24 KB"), "{said}");
    let (said, _) = refused(&mut h, with_files(Some(999), &[("a.txt", b"a")]));
    assert!(said.contains("isn't on the computer any more"), "{said}");
}

/// Chat can't do it, Agent can: what you attached goes to Agent too.
#[test]
fn another_mode_gets_the_files_again() {
    let project = tempfile::tempdir().unwrap();
    let phones = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    let first = with_phone(&mut h, phones.path(), |phone| async move {
        let message = with_files(None, &[("notes.txt", b"3 pm")]);
        send_and_stop(&phone, &message).await
    });
    let chat = first.unwrap().id;
    let items = &mut h.state_mut().tasks[0].thread.items;
    items.push(Item::SwitchMode { answer: None });
    let again = with_phone(&mut h, phones.path(), move |phone| async move {
        let agent = Answer::Choice("Agent".into());
        phone.answer(chat, &agent).await?;
        phone.view(chat, 0, None).await
    });
    let again = again.unwrap();
    assert_eq!(again.turns.len(), 2);
    assert_eq!(again.turns[1].attached, ["notes.txt"]);
    // The same file: there's still one.
    assert_eq!(kept(phones.path()).len(), 1);
    h.state_mut().tasks[0].stop();
}
