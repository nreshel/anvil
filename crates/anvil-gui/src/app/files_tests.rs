//! The Files and Setup tabs, driven headless like `ui_tests`: in a plain
//! folder with the demo, and in a git repository with a real sandbox (no
//! model is needed for that: the sandbox is made here, as an earlier run would
//! have left it).

use std::path::Path;

use anvil_agent::Sandbox;
use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::ui_tests::{demo, frames, picture, wait_for};
use super::workspace::Panel;
use super::{App, Ask, Command, Options};
use crate::task::Turn;
use crate::thread::Item;

pub(super) const LIB: &str = "\
//! Text spans.

pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    /// How long it is.
    pub fn len(&self) -> usize {
        self.end - self.start
    }
}

pub fn parse(input: &str) -> Option<Span> {
    let end = input.len();
    Some(Span { start: 0, end })
}
";

/// A small project, with something in every color.
fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("src/lib.rs", LIB),
        ("src/text/mod.rs", "pub mod wrap;\n"),
        ("src/text/wrap.rs", "pub fn wrap() {}\n"),
        (
            "Cargo.toml",
            "[package]\nname = \"spans\"\nversion = \"0.1.0\"\n\n[dependencies]\n",
        ),
        ("README.md", "# Spans\n\nUse `Span`.\n\n## Why\n"),
        (".gitignore", "/target\n*.log\n"),
        ("target/debug/out.txt", "built\n"),
    ] {
        write(project.path(), path, text);
    }
    project
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub(super) fn read(root: &Path, path: &str) -> String {
    let text = std::fs::read_to_string(root.join(path)).unwrap();
    text.replace("\r\n", "\n")
}

fn git(root: &Path, args: &[&str]) {
    let author = ["-c", "user.name=anvil", "-c", "user.email=anvil@localhost"];
    let status = std::process::Command::new("git")
        .args(author)
        .args(args)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// The project as a repository, with a sandbox in `folder` where "the agent"
/// changed two lines far apart.
pub(super) fn with_sandbox(folder: &Path) -> (tempfile::TempDir, Sandbox) {
    let project = project();
    git(
        project.path(),
        &["init", "--quiet", "--initial-branch=main"],
    );
    git(project.path(), &["config", "core.autocrlf", "false"]);
    git(project.path(), &["add", "--all"]);
    git(project.path(), &["commit", "--quiet", "--message", "start"]);
    let sandbox = Sandbox::create(project.path(), folder).unwrap();
    let edited = LIB
        .replace("//! Text spans.", "//! Spans of text.")
        .replace("start: 0, end", "start: 1, end");
    write(&sandbox.project(), "src/lib.rs", &edited);
    sandbox.snapshot("step 1").unwrap();
    (project, sandbox)
}

/// The window on a real project: no demo, and no anvil.toml, so no model.
pub(super) fn real<'a>(project: &Path) -> Harness<'a, App> {
    let options = Options {
        demo: false,
        config: Some(project.join("missing.toml")),
        profile: None,
        project: Some(project.to_path_buf()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    Harness::builder()
        .with_size([1480.0, 860.0])
        .build_eframe(|cc| App::new(cc, options, runtime))
}

/// Opens the Files tab and waits for its tree.
fn show_files(h: &mut Harness<'_, App>) {
    h.state_mut()
        .run(Command::ShowFiles, &egui::Context::default());
    frames(h, 12);
    wait_for(h, "tree", |h| row(h, "src").is_some());
}

fn row<'a>(h: &'a Harness<'_, App>, name: &'a str) -> Option<egui_kittest::Node<'a>> {
    h.query_by_role_and_label(Role::TreeItem, name)
}

fn click_row(h: &mut Harness<'_, App>, name: &str) {
    wait_for(h, name, |h| row(h, name).is_some());
    row(h, name).unwrap().click();
    frames(h, 4);
}

fn press(h: &mut Harness<'_, App>, key: egui::Key) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, key);
    frames(h, 4);
}

/// Types at the start of a line of the file in front.
fn type_at(h: &mut Harness<'_, App>, line: usize, text: &str) {
    let panel = h.state().workspace.panel;
    let desk = h.state_mut().desk(panel == Panel::Setup).unwrap();
    desk.current().unwrap().go_to(line);
    frames(h, 3);
    h.event(egui::Event::Text(text.into()));
    frames(h, 3);
}

/// The text of the file in front.
fn text(h: &mut Harness<'_, App>) -> String {
    let panel = h.state().workspace.panel;
    let desk = h.state_mut().desk(panel == Panel::Setup).unwrap();
    desk.current().unwrap().text.clone()
}

#[test]
fn the_tree_opens_files_and_your_edits_are_saved() {
    let project = project();
    let mut h = demo(project.path());
    h.set_size(egui::vec2(1480.0, 860.0));
    show_files(&mut h);
    picture(&mut h, "files-1-tree");
    assert!(h.query_by_label("Your project").is_some());

    // Folders open in place, files in tabs.
    click_row(&mut h, "src");
    click_row(&mut h, "text");
    click_row(&mut h, "lib.rs");
    click_row(&mut h, "wrap.rs");
    click_row(&mut h, "lib.rs");
    assert_eq!(text(&mut h), LIB);
    for tab in ["lib.rs", "wrap.rs"] {
        assert!(h.query_by_role_and_label(Role::Tab, tab).is_some());
    }
    picture(&mut h, "files-2-code");
    theme_pictures(&mut h, "files-2-code-light");

    // The outline goes to a line.
    let parse = h.query_all_by_role_and_label(Role::Button, "parse");
    parse.last().unwrap().click();
    frames(&mut h, 4);
    assert!(h.query_by_label("Line 15").is_some());

    // Typing is unsaved until Ctrl+S.
    type_at(&mut h, 15, "// mine\n");
    assert!(h.query_by_label("Not saved").is_some());
    assert!(
        h.query_by_role_and_label(Role::Tab, "lib.rs, not saved")
            .is_some()
    );
    assert_eq!(read(project.path(), "src/lib.rs"), LIB);
    picture(&mut h, "files-3-unsaved");
    press(&mut h, egui::Key::S);
    assert_eq!(
        read(project.path(), "src/lib.rs"),
        LIB.replace("pub fn parse", "// mine\npub fn parse")
    );
    assert!(h.query_by_label("Saved in your project").is_some());

    // Closing an unsaved file asks first.
    type_at(&mut h, 1, "x");
    h.get_by_label("Close lib.rs").click();
    frames(&mut h, 4);
    picture(&mut h, "files-4-close");
    h.get_by_label("Cancel").click();
    frames(&mut h, 4);
    assert!(h.state().ask.is_none());
    assert!(text(&mut h).starts_with('x'));
    h.get_by_label("Close lib.rs").click();
    frames(&mut h, 4);
    h.get_by_label("Don't save").click();
    frames(&mut h, 4);
    assert!(read(project.path(), "src/lib.rs").starts_with("//! Text"));
    assert_eq!(text(&mut h), "pub fn wrap() {}\n", "the tab next to it");

    // Go to file, with the keyboard alone.
    press(&mut h, egui::Key::P);
    h.event(egui::Event::Text("read".into()));
    frames(&mut h, 2);
    wait_for(&mut h, "found file", |h| row(h, "README.md").is_some());
    picture(&mut h, "files-5-go-to");
    h.key_press(egui::Key::Enter);
    frames(&mut h, 4);
    assert!(text(&mut h).starts_with("# Spans"));
    assert!(h.query_by_label("Markdown").is_some());
}

/// The same frame in the light theme.
fn theme_pictures(h: &mut Harness<'_, App>, name: &str) {
    crate::theme::choose(&h.ctx, crate::theme::Choice::Light);
    frames(h, 3);
    picture(h, name);
    crate::theme::choose(&h.ctx, crate::theme::Choice::Dark);
    frames(h, 3);
}

#[test]
fn tab_and_enter_indent() {
    let project = project();
    let mut h = demo(project.path());
    show_files(&mut h);
    click_row(&mut h, "src");
    click_row(&mut h, "lib.rs");
    // After "pub struct Span {": Enter goes one step in.
    type_at(&mut h, 3, "fn a() {");
    h.key_press(egui::Key::Enter);
    frames(&mut h, 2);
    h.event(egui::Event::Text("b".into()));
    h.key_press(egui::Key::Tab);
    frames(&mut h, 3);
    assert!(text(&mut h).contains("\nfn a() {\n    b    pub struct Span"));
    // Shift+Tab takes the line back, and the code keeps the keyboard.
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    frames(&mut h, 3);
    h.event(egui::Event::Text("c".into()));
    frames(&mut h, 3);
    assert!(text(&mut h).contains("\nfn a() {\nb    cpub struct Span"));
}

#[test]
fn a_file_that_changes_on_disk_asks_before_it_overwrites() {
    let project = project();
    let mut h = demo(project.path());
    show_files(&mut h);
    click_row(&mut h, "README.md");
    // Without edits of yours, it follows the file.
    write(project.path(), "README.md", "# New\n");
    wait_for(&mut h, "new text", |h| {
        h.state().workspace.desks[0].open[0].text == "# New\n"
    });
    type_at(&mut h, 1, "mine ");
    write(project.path(), "README.md", "# Newer\n");
    wait_for(&mut h, "question", |h| {
        h.query_by_label("Keep mine").is_some()
    });
    picture(&mut h, "files-changed-on-disk");
    press(&mut h, egui::Key::S);
    assert_eq!(read(project.path(), "README.md"), "# Newer\n");
    h.get_by_label("Keep mine").click();
    frames(&mut h, 3);
    press(&mut h, egui::Key::S);
    assert_eq!(read(project.path(), "README.md"), "mine # New\n");
}

#[test]
fn your_edits_in_the_sandbox_are_reviewed_and_applied_with_the_agents() {
    let folder = tempfile::tempdir().unwrap();
    let (project, sandbox) = with_sandbox(folder.path());
    let mut h = real(project.path());
    h.state_mut().current = Some(0);
    wait_for(&mut h, "changes", |h| {
        !h.state().tasks[0].review.files.is_empty()
    });

    // From the change to the file, at the changed line.
    h.get_by_label("Open in Files").click();
    frames(&mut h, 12);
    assert!(h.query_by_label("This chat's sandbox").is_some());
    wait_for(&mut h, "tree", |h| row(h, "lib.rs").is_some());
    assert!(text(&mut h).starts_with("//! Spans of text."));
    picture(&mut h, "sandbox-1-file");

    // Your edit becomes a snapshot of its own, and the model will hear of it.
    type_at(&mut h, 15, "/// Parses it.\n");
    press(&mut h, egui::Key::S);
    wait_for(&mut h, "your edit in the review", |h| {
        let task = &h.state().tasks[0];
        !task.review.unsettled() && task.review.files[0].by_hand
    });
    assert_eq!(sandbox.by_hand(None).unwrap(), ["src/lib.rs"]);
    let task = &h.state().tasks[0];
    assert_eq!(task.by_hand, ["src/lib.rs"]);
    assert!(task.conversation().contains("src/lib.rs"));
    assert_eq!(read(project.path(), "src/lib.rs"), LIB);

    h.get_by_label("See changes").click();
    frames(&mut h, 4);
    picture(&mut h, "sandbox-2-changes");

    // Applying with an unsaved edit asks, then takes that along.
    h.state_mut().show_panel(Panel::Files);
    frames(&mut h, 3);
    type_at(&mut h, 1, "//! Mine.\n");
    h.state_mut().run(Command::Apply, &egui::Context::default());
    frames(&mut h, 3);
    assert_eq!(h.state().ask, Some(Ask::Apply));
    picture(&mut h, "sandbox-3-apply");
    h.get_by_label("Save and apply").click();
    wait_for(&mut h, "apply", |h| h.state().tasks[0].applied);
    let applied = read(project.path(), "src/lib.rs");
    assert!(applied.starts_with("//! Mine.\n//! Spans of text."));
    assert!(applied.contains("/// Parses it.\npub fn parse"));
    assert!(applied.contains("start: 1, end"));

    // The tabs stay, now with your project's files.
    frames(&mut h, 6);
    assert!(h.query_by_label("Your project").is_some());
    assert!(text(&mut h).starts_with("//! Mine."));
    let desk = h.state_mut().desk(false).unwrap();
    assert_eq!(desk.root, project.path());
    picture(&mut h, "sandbox-4-applied");
}

/// A rejected part is taken out by writing the file as you reviewed it. That
/// must not undo what another program wrote there since.
#[test]
fn a_sandbox_that_changed_since_your_review_is_not_applied() {
    let folder = tempfile::tempdir().unwrap();
    let (project, sandbox) = with_sandbox(folder.path());
    let mut h = real(project.path());
    h.state_mut().current = Some(0);
    wait_for(&mut h, "changes", |h| {
        !h.state().tasks[0].review.files.is_empty()
    });
    h.state_mut().tasks[0].review.files[0].accepted = vec![false, true];
    let late =
        read(&sandbox.project(), "src/lib.rs").replace("/// How long", "/// Exactly how long");
    write(&sandbox.project(), "src/lib.rs", &late);
    h.get_by_label("Apply to my project").click();
    wait_for(&mut h, "answer", |h| {
        h.query_by_label_contains("The sandbox changed since you last looked")
            .is_some()
    });
    wait_for(&mut h, "changes", |h| {
        h.state().tasks[0].review.files[0].new.contains("Exactly")
    });
    assert_eq!(read(project.path(), "src/lib.rs"), LIB);
    // Your choice is still there, and now it's applied as you see it.
    assert!(!h.state().tasks[0].review.files[0].accepted[0]);
    h.get_by_label("Apply to my project").click();
    wait_for(&mut h, "apply", |h| h.state().tasks[0].applied);
    let applied = read(project.path(), "src/lib.rs");
    assert!(applied.starts_with("//! Text spans."));
    assert!(applied.contains("/// Exactly how long"));
    assert!(applied.contains("start: 1, end"));
}

/// Going back to an earlier message says which of your edits that takes back.
#[test]
fn rewinding_names_your_edits() {
    let folder = tempfile::tempdir().unwrap();
    let (project, sandbox) = with_sandbox(folder.path());
    let mut h = real(project.path());
    let checkpoint = sandbox.checkpoint().unwrap();
    let task = &mut h.state_mut().tasks[0];
    task.thread.items = vec![Item::User("Fix it".into()), Item::Reply("Done.".into())];
    task.turns = vec![Turn {
        checkpoint: Some((sandbox.id().to_string(), checkpoint)),
        ..Turn::default()
    }];
    h.state_mut().current = Some(0);
    show_files(&mut h);
    click_row(&mut h, "README.md");
    type_at(&mut h, 1, "Mine\n");
    press(&mut h, egui::Key::S);
    wait_for(&mut h, "snapshot", |h| {
        !h.state().tasks[0].review.unsettled()
    });
    h.state_mut().ask_restore(0, false);
    frames(&mut h, 3);
    picture(&mut h, "sandbox-rewind");
    let yours = "It also takes back what you edited yourself since then, in README.md.";
    assert!(h.query_by_label_contains(yours).is_some());
    h.get_by_label("Restore chat").click();
    // The open file follows.
    wait_for(&mut h, "old text", |h| {
        h.state().workspace.desks[0].open[0]
            .text
            .starts_with("# Spans")
    });
    assert!(h.state().tasks[0].by_hand.is_empty());
}

#[test]
fn discarding_asks_and_names_your_edits() {
    let folder = tempfile::tempdir().unwrap();
    let (project, _) = with_sandbox(folder.path());
    let mut h = real(project.path());
    h.state_mut().current = Some(0);
    show_files(&mut h);
    click_row(&mut h, "README.md");
    type_at(&mut h, 1, "Mine\n");
    press(&mut h, egui::Key::S);
    wait_for(&mut h, "your edit in the review", |h| {
        let review = &h.state().tasks[0].review;
        !review.unsettled() && review.files.len() == 2
    });
    h.state_mut()
        .run(Command::Discard, &egui::Context::default());
    frames(&mut h, 3);
    picture(&mut h, "sandbox-discard");
    let yours = "That includes your own edits in README.md.";
    assert!(h.query_by_label_contains(yours).is_some());
    // Enter isn't enough for something you can't take back.
    h.key_press(egui::Key::Enter);
    frames(&mut h, 4);
    assert!(h.state().ask.is_none());
    assert!(h.state().tasks[0].sandbox.is_some());

    h.state_mut()
        .run(Command::Discard, &egui::Context::default());
    frames(&mut h, 3);
    h.get_by_label("Discard").click();
    wait_for(&mut h, "discard", |h| h.state().tasks[0].settled);
    assert!(read(project.path(), "README.md").starts_with("# Spans"));
}

#[test]
fn files_are_read_only_while_the_agent_works_in_them() {
    let project = project();
    let mut h = demo(project.path());
    h.get_by_label("Send").click();
    wait_for(&mut h, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    show_files(&mut h);
    click_row(&mut h, "README.md");
    let before = text(&mut h);
    type_at(&mut h, 1, "mine");
    assert_eq!(text(&mut h), before);
    assert!(h.query_by_label_contains("Anvil is working").is_some());
    picture(&mut h, "files-locked");
    h.get_by_label("Allow once").click();
    wait_for(&mut h, "end", |h| !h.state().tasks[0].running());
    type_at(&mut h, 1, "mine ");
    assert!(text(&mut h).starts_with("mine # Spans"));
}

#[test]
fn unsaved_edits_are_asked_about_before_a_turn_and_before_closing() {
    let project = project();
    let mut h = demo(project.path());
    show_files(&mut h);
    click_row(&mut h, "README.md");
    type_at(&mut h, 1, "mine ");
    h.get_by_label("Send").click();
    frames(&mut h, 4);
    picture(&mut h, "files-send");
    assert!(h.state().tasks.is_empty(), "it was sent without asking");
    h.get_by_label("Save and send").click();
    frames(&mut h, 4);
    assert_eq!(h.state().tasks.len(), 1);
    assert!(read(project.path(), "README.md").starts_with("mine # Spans"));

    wait_for(&mut h, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    h.get_by_label("Allow once").click();
    wait_for(&mut h, "end", |h| !h.state().tasks[0].running());
    type_at(&mut h, 1, "more ");
    let window = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
    let events = &mut window.or_default().events;
    events.push(egui::ViewportEvent::Close);
    h.step();
    // The event stays in the harness's input: a real window sends it once.
    let window = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
    window.or_default().events.clear();
    frames(&mut h, 3);
    assert_eq!(h.state().ask, Some(Ask::Quit));
    picture(&mut h, "files-quit");
    h.get_by_label("Save all and close").click();
    frames(&mut h, 3);
    assert!(h.state().quit);
    assert!(read(project.path(), "README.md").starts_with("more mine"));
}

#[test]
fn setup_lists_what_anvil_reads_and_adds_a_skill() {
    let project = project();
    write(project.path(), "AGENTS.md", "# Rules\n");
    let mut h = demo(project.path());
    h.set_size(egui::vec2(1480.0, 860.0));
    h.state_mut()
        .run(Command::ShowSetup, &egui::Context::default());
    frames(&mut h, 12);
    click_row(&mut h, "AGENTS.md");
    assert_eq!(text(&mut h), "# Rules\n");
    // Not there yet: it opens with something to start from.
    click_row(&mut h, ".codex/hooks.json");
    assert!(h.query_by_label("Not there yet").is_some());
    assert!(!project.path().join(".codex").exists());
    picture(&mut h, "setup");
    h.get_by_role(Role::TextInput).click();
    frames(&mut h, 2);
    h.event(egui::Event::Text("release".into()));
    frames(&mut h, 2);
    h.get_by_label("Add skill").click();
    frames(&mut h, 4);
    press(&mut h, egui::Key::S);
    let skill = read(project.path(), ".agents/skills/release/SKILL.md");
    assert!(skill.contains("name: release"));
    wait_for(&mut h, "skill in the list", |h| {
        row(h, ".agents/skills/release/SKILL.md").is_some()
    });
}

/// From the narrowest panel to a wide one, the tree and the code both stay in
/// reach.
#[test]
fn the_files_tab_fits_every_width() {
    let project = project();
    let mut h = demo(project.path());
    show_files(&mut h);
    click_row(&mut h, "src");
    click_row(&mut h, "lib.rs");
    for width in [820.0, 1000.0, 1100.0, 1280.0, 1920.0, 2560.0] {
        h.set_size(egui::vec2(width, 520.0));
        frames(&mut h, 4);
        if h.query_by_label("Files").is_none() {
            // A narrow window shows the chat first.
            press(&mut h, egui::Key::B);
        }
        frames(&mut h, 4);
        if let Some(show) = h.query_by_label("Show files") {
            show.click();
            frames(&mut h, 4);
            assert!(row(&h, "lib.rs").is_some(), "{width}: no tree");
            h.get_by_label("Back to the file").click();
            frames(&mut h, 4);
        }
        assert!(h.query_by_label("Editor: lib.rs").is_some(), "{width}");
        picture(&mut h, &format!("files-width-{width}"));
    }
}

/// What a phone saw of a chat's changes, and how applying went.
struct Reviewed {
    changes: anvil_remote::protocol::Changes,
    applied: Result<(), anvil_remote::RemoteError>,
}

async fn phone_reviews(link: String) -> Result<Reviewed, anvil_remote::RemoteError> {
    let computer = anvil_remote::Client::pair(&link, "Test iPhone").await?;
    let client = anvil_remote::Client::new(computer)?;
    let chat = client.chats().await?[0].id;
    let changes = client.changes(chat).await?;
    // The window may still be reading the sandbox when it opens.
    let mut applied = client.apply(chat, None).await;
    for _ in 0..50 {
        match &applied {
            Err(error) if error.to_string().contains("try again") => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                applied = client.apply(chat, None).await;
            }
            _ => break,
        }
    }
    Ok(Reviewed { changes, applied })
}

#[test]
fn a_phone_reviews_a_chats_changes_and_applies_them_here() {
    let folder = tempfile::tempdir().unwrap();
    let (project, _sandbox) = with_sandbox(folder.path());
    let phones = tempfile::tempdir().unwrap();
    let mut h = real(project.path());
    {
        let app = h.state_mut();
        app.remote.dir = phones.path().to_path_buf();
        app.remote.computer = "Test Mac".into();
        app.prefs.remote.on = true;
        app.prefs.remote.port = 0;
        app.prefs.developer = true;
        // The window shows no chat: applying from the phone opens it.
        app.current = None;
    }
    frames(&mut h, 2);
    let server = h.state().remote.server().expect("it listens");
    let mut link = server.pairing().unwrap();
    link.hosts = vec!["127.0.0.1".into()];
    let link = link.to_url();
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _ = done.send(runtime.block_on(phone_reviews(link)));
    });
    let start = std::time::Instant::now();
    let seen = loop {
        if let Ok(seen) = result.try_recv() {
            break seen.unwrap();
        }
        assert!(start.elapsed().as_secs() < 60, "the phone never finished");
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    };

    assert!(seen.changes.can_settle);
    let file = &seen.changes.files[0];
    assert_eq!(
        (file.path.as_str(), file.kind.as_str()),
        ("src/lib.rs", "modified")
    );
    assert!(file.before.starts_with("//! Text spans."));
    assert!(file.after.starts_with("//! Spans of text."));
    seen.applied.unwrap();
    wait_for(&mut h, "apply", |h| h.state().tasks[0].applied);
    assert_eq!(h.state().current, Some(0));
    let applied = read(project.path(), "src/lib.rs");
    assert!(applied.starts_with("//! Spans of text."));
    assert!(applied.contains("start: 1, end"));
}
