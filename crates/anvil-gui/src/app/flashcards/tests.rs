use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::app::ui_tests::{demo, frames, picture, wait_for};
use crate::app::{Mode, Options};

fn monday() -> Date {
    Date::new(2027, 1, 4).unwrap()
}

fn tuesday() -> Date {
    Date::new(2027, 1, 5).unwrap()
}

fn words(word: &str, reading: &str, meaning: &str, example: &str) -> Words {
    Words {
        word: word.into(),
        reading: reading.into(),
        meaning: meaning.into(),
        example: example.into(),
    }
}

/// The window on a Monday, with two cards in the deck Japanese.
fn learning<'a>(project: &Path, home: &Path) -> (Harness<'a, App>, Decks) {
    let decks = Decks::at(home);
    let cards = vec![
        words("駅", "えき", "station", "駅はどこですか。"),
        words("水", "みず", "water", ""),
    ];
    decks.add("Japanese", cards).unwrap();
    let mut h = demo(project);
    h.state_mut().flashcards = Page::on(Some(decks.clone()), monday);
    frames(&mut h, 3);
    (h, decks)
}

fn click(h: &mut Harness<'_, App>, label: &str) {
    h.get_by_label(label).click();
    frames(h, 4);
}

fn press(h: &mut Harness<'_, App>, key: Key) {
    h.key_press(key);
    frames(h, 4);
}

#[test]
fn cards_are_reviewed_with_the_mouse_or_the_keyboard() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut h, decks) = learning(project.path(), home.path());
    // Right above Plugins, with what there is to do.
    let link = h.get_by_role_and_label(Role::Button, "Flashcards, 2 to do today");
    let plugins = h.get_by_role_and_label(Role::Button, "Plugins");
    assert!(link.rect().bottom() <= plugins.rect().top() + 1.0);
    link.click();
    frames(&mut h, 4);
    assert!(h.query_by_label("Send").is_none());
    picture(&mut h, "flashcards");
    h.get_by_role_and_label(Role::Button, "Japanese").click();
    frames(&mut h, 4);
    picture(&mut h, "flashcards-deck");
    click(&mut h, "Review 2 cards");

    // The front: the word alone. The switch adds how it's read.
    h.get_by_label("駅");
    assert!(h.query_by_label("station").is_none());
    assert!(h.query_by_label("えき").is_none());
    picture(&mut h, "flashcards-front");
    h.get_by_role_and_label(Role::Switch, "Reading").click();
    frames(&mut h, 4);
    h.get_by_label("えき");
    assert!(h.state().prefs.card_readings);
    // An answer needs the back.
    press(&mut h, Key::Num3);
    assert_eq!(decks.cards("Japanese").unwrap()[0].progress, None);

    click(&mut h, "Show the answer");
    h.get_by_label("station");
    h.get_by_label("駅はどこですか。");
    picture(&mut h, "flashcards-back");
    click(&mut h, "Again, comes back: today");
    // It comes round again after the other one, now with the keyboard.
    h.get_by_label("水");
    press(&mut h, Key::Space);
    h.get_by_label("water");
    h.get_by_label("Easy, comes back: 3 days");
    press(&mut h, Key::Num4);
    h.get_by_label("駅");
    assert!(h.query_by_label("station").is_none(), "turned already");
    press(&mut h, Key::Enter);
    press(&mut h, Key::Num3);
    h.get_by_label("Done for today");
    h.get_by_role_and_label(Role::Button, "Flashcards");
    picture(&mut h, "flashcards-done");

    // The next day, the window still open: one is back.
    h.state_mut().flashcards.clock = tuesday;
    frames(&mut h, 4);
    h.get_by_role_and_label(Role::Button, "Flashcards, 1 to do today");
    h.get_by_label("駅");
    // Esc: the deck, all decks, the chat.
    for place in [Place::Deck("Japanese".into()), Place::Decks] {
        press(&mut h, Key::Escape);
        assert_eq!(h.state().flashcards.at, place);
    }
    press(&mut h, Key::Escape);
    assert!(h.query_by_label("Send").is_some());
}

#[test]
fn a_card_is_corrected_and_only_you_delete() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut h, decks) = learning(project.path(), home.path());
    let first = decks.cards("Japanese").unwrap()[0].id;
    decks.answer(first, Grade::Good, monday()).unwrap();
    h.state_mut().show_flashcards();
    frames(&mut h, 3);
    h.get_by_role_and_label(Role::Button, "Japanese").click();
    frames(&mut h, 4);
    h.get_by_label("Tomorrow");

    // What can't be kept says why, and what you typed stays.
    click(&mut h, "駅: station");
    let type_in = |h: &mut Harness<'_, App>, text: &str| {
        let Some(Dialog::Edit { words, .. }) = &mut h.state_mut().flashcards.dialog else {
            panic!("it's closed");
        };
        words.meaning = text.into();
        frames(h, 3);
    };
    type_in(&mut h, " ");
    click(&mut h, "Save");
    assert!(
        h.query_by_label_contains("needs a word and a meaning")
            .is_some()
    );
    type_in(&mut h, "train station");
    picture(&mut h, "flashcards-edit");
    click(&mut h, "Save");
    let card = decks.cards("Japanese").unwrap()[0].clone();
    assert_eq!(card.words.meaning, "train station");
    assert!(card.progress.is_some(), "how far you were is gone");
    // Esc closes the card, not the page behind it.
    click(&mut h, "駅: train station");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().flashcards.at, Place::Deck("Japanese".into()));
    assert!(!h.state().flashcards.asking());

    // A card, and the deck: neither without a yes.
    click(&mut h, "水: water");
    click(&mut h, "Delete card…");
    click(&mut h, "Cancel");
    assert_eq!(decks.cards("Japanese").unwrap().len(), 2);
    click(&mut h, "水: water");
    click(&mut h, "Delete card…");
    click(&mut h, "Delete card");
    assert_eq!(decks.cards("Japanese").unwrap().len(), 1);
    click(&mut h, "Delete this deck");
    picture(&mut h, "flashcards-delete");
    click(&mut h, "Cancel");
    assert_eq!(decks.names().unwrap(), ["Japanese"]);
    click(&mut h, "Delete this deck");
    click(&mut h, "Delete 1 card");
    assert!(decks.names().unwrap().is_empty());
    h.get_by_label("No flashcards yet");
}

#[test]
fn a_damaged_file_is_left_alone_and_every_size_fits() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut h, _) = learning(project.path(), home.path());
    let long = "とても長い言葉".repeat(12);
    let decks = Decks::at(home.path());
    let card = words(&long, &long, &long, &long);
    decks
        .add(&"A deck with a long name ".repeat(2), vec![card])
        .unwrap();
    h.state_mut().show_flashcards();
    let name = decks.names().unwrap()[1].clone();
    for place in [Place::Decks, Place::Deck(name.clone()), Place::Review(name)] {
        h.state_mut().flashcards.go(place);
        h.state_mut().flashcards.turned = true;
        for (width, height) in [(820.0, 520.0), (1280.0, 820.0), (2560.0, 1080.0)] {
            h.set_size(egui::vec2(width, height));
            frames(&mut h, 3);
            if width < 900.0 {
                let at = format!("{:?}", h.state().flashcards.at);
                let name = at.split('(').next().unwrap().to_lowercase();
                picture(&mut h, &format!("small-flashcards-{name}"));
            }
        }
        if let Some(easy) = h.query_by_label("Easy, comes back: 3 days") {
            assert!(easy.rect().bottom() < 1080.0 - 30.0);
        }
    }

    let file = home.path().join("flashcards.json");
    std::fs::write(&file, "{\"latest\": 2, \"decks\"").unwrap();
    h.state_mut().show_flashcards();
    frames(&mut h, 3);
    assert!(h.query_by_label_contains("is damaged").is_some());
    assert!(h.query_by_label("No flashcards yet").is_none());
    let left = std::fs::read_to_string(&file).unwrap();
    assert_eq!(left, "{\"latest\": 2, \"decks\"");
}

/// A model on a port of its own that says `replies`, one after the other.
/// What it was asked goes in the second.
fn model(replies: Vec<&'static str>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&asked);
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let (mut data, mut buf) = (Vec::new(), [0; 4096]);
            let request = loop {
                let text = String::from_utf8_lossy(&data).into_owned();
                if let Some((head, _)) = text.split_once("\r\n\r\n") {
                    let length = head.to_lowercase();
                    let length = length.split("content-length: ").nth(1);
                    let length = length.and_then(|rest| rest.lines().next()?.parse().ok());
                    if data.len() >= head.len() + 4 + length.unwrap_or(0) {
                        break text;
                    }
                }
                match socket.read(&mut buf) {
                    Ok(n) if n > 0 => data.extend_from_slice(&buf[..n]),
                    _ => break text,
                }
            };
            let answer = if request.contains("/chat/completions") {
                heard.lock().unwrap().push(request);
                let says = replies.next().unwrap_or("Nothing more.");
                let chunk = serde_json::json!({"choices": [
                    {"delta": {"content": says}, "finish_reason": "stop"}]});
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Connection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n"
                )
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
            };
            let _ = socket.write_all(answer.as_bytes());
        }
    });
    (url, asked)
}

const CARDS: &str = r#"{"tool": "add_flashcards", "deck": "Japanese", "cards": [
    {"word": "水", "reading": "みず", "meaning": "water", "example": "水をください。"},
    {"word": "食べる", "reading": "たべる", "meaning": "to eat", "example": ""}]}"#;

/// Asked in the window, saved in the deck: as the everyday assistant, and in
/// Chat, which has no tools otherwise.
#[test]
fn cards_asked_for_in_a_chat_are_saved_once_you_agree() {
    for (developer, yes) in [(false, true), (true, true), (true, false)] {
        let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (url, asked) = model(vec![CARDS, r#"{"tool": "answer"}"#, "All set."]);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let settings = std::fs::read_to_string(root.join("anvil.toml")).unwrap();
        let mut settings: toml::Table = settings.parse().unwrap();
        // The model is there already: nothing to open or close.
        settings.remove("route");
        let port = url.rsplit(':').next().unwrap().trim_end_matches("/v1");
        settings["server"]["port"] = port.parse::<i64>().unwrap().into();
        settings["profiles"]["gpt-oss-20b"]["base_url"] = url.into();
        let config = home.path().join("anvil.toml");
        std::fs::write(&config, settings.to_string()).unwrap();
        let options = Options {
            demo: false,
            config: Some(config),
            profile: Some("gpt-oss-20b".into()),
            project: Some(project.path().to_path_buf()),
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut h = Harness::builder()
            .with_size([1280.0, 820.0])
            .build_eframe(|cc| App::new(cc, options, runtime));
        let decks = Decks::at(home.path());
        let app = h.state_mut();
        app.own = home.path().join("workspace");
        app.memory = None;
        app.plugins = crate::app::plugins::Manager::new(Some(anvil_agent::Store::at(home.path())));
        app.flashcards = Page::on(Some(decks.clone()), monday);
        app.set_developer(developer);
        app.prefs.mode = Mode::Chat;
        app.composer = "Make flashcards for water and to eat".into();
        frames(&mut h, 3);
        h.get_by_label("Send").click();
        wait_for(&mut h, "the question", |h| {
            let failed = h.state().tasks.first().map(|task| &task.thread);
            let failed = failed.filter(|thread| thread.error.is_some());
            assert!(failed.is_none(), "{:?}", failed.map(|thread| &thread.error));
            h.query_by_label("Add 2 flashcards to Japanese?").is_some()
        });
        picture(&mut h, "flashcards-approval");
        assert!(decks.names().unwrap().is_empty(), "saved before a yes");
        h.get_by_label(if yes { "Add them" } else { "Deny" })
            .click();
        wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
        picture(&mut h, "flashcards-added");
        let first = asked.lock().unwrap()[0].clone();
        assert!(first.contains("add_flashcards"), "{first}");
        assert!(
            !first.contains("run_command"),
            "Chat got the project's tools"
        );
        if yes {
            h.get_by_label("You added 2 flashcards to Japanese");
            // The sidebar knows at once.
            h.get_by_role_and_label(Role::Button, "Flashcards, 2 to do today");
            assert_eq!(decks.cards("Japanese").unwrap().len(), 2);
        } else {
            h.get_by_label("You said no to 2 flashcards to Japanese");
            assert!(decks.names().unwrap().is_empty());
        }
    }
}

#[test]
fn removing_the_tutor_says_your_cards_stay_and_they_do() {
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut h, decks) = learning(project.path(), home.path());
    let store = anvil_agent::Store::at(home.path());
    let tutor = store.add("tutor", "Teaches Japanese.", "Quiz the user.");
    let name = tutor.unwrap().name;
    h.state_mut().plugins = crate::app::plugins::Manager::new(Some(store.clone()));
    frames(&mut h, 3);
    h.get_by_role_and_label(Role::Button, "Plugins").click();
    frames(&mut h, 4);
    click(&mut h, &name);
    click(&mut h, "Remove");
    assert!(h.query_by_label_contains("Your flashcards stay").is_some());
    click(&mut h, "Remove plugin");
    wait_for(&mut h, "the plugin to go", |_| store.list().is_empty());
    assert_eq!(decks.cards("Japanese").unwrap().len(), 2);
    // One page at a time.
    h.get_by_role_and_label(Role::Button, "Flashcards, 2 to do today")
        .click();
    frames(&mut h, 4);
    assert!(!h.state().plugins.open);
}
