//! The window itself, driven headless by egui_kittest. It finds widgets by
//! their accessibility labels (what a screen reader hears) and clicks them, so
//! these tests also check that every button has a name.
//!
//! Set `ANVIL_SCREENSHOTS` to a folder to save a picture of each step. That
//! draws with the GPU, so it's off by default. Add `--test-threads=1`: with
//! several tests drawing at once, the process sometimes crashes (an access
//! violation, about one run in four).

use std::path::Path;
use std::time::{Duration, Instant};

use anvil_agent::{AgentError, AgentEvent, Events, ModelNews, Outcome};
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::workspace::Panel;
use super::{App, Options};
use crate::changes::Decision;
use crate::task::Task;
use crate::theme::{self, Choice};
use crate::thread::{Item, Status};

/// The demo's window, with an empty project folder and no config.
pub(super) fn demo<'a>(project: &Path) -> Harness<'a, App> {
    demo_at_scale(project, 1.0)
}

pub(super) fn demo_at_scale<'a>(project: &Path, scale: f32) -> Harness<'a, App> {
    let options = Options {
        demo: true,
        // A config that isn't there: the demo needs no model.
        config: Some(project.join("missing.toml")),
        profile: None,
        project: Some(project.to_path_buf()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    Harness::builder()
        .with_size([1280.0, 820.0])
        .with_pixels_per_point(scale)
        .build_eframe(|cc| App::new(cc, options, runtime))
}

/// Draws frames until `done` holds. In real time: the demo's events come
/// from the runtime's threads, and the spinner never lets the window settle.
pub(super) fn wait_for(
    harness: &mut Harness<'_, App>,
    what: &str,
    done: impl Fn(&Harness<'_, App>) -> bool,
) {
    let start = Instant::now();
    while !done(harness) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no {what} after 30 s"
        );
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    // A few frames more, for what the last event changed.
    frames(harness, 3);
}

pub(super) fn frames(harness: &mut Harness<'_, App>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

/// Saves the current frame as `<name>.png`, if `ANVIL_SCREENSHOTS` is set.
pub(super) fn picture(harness: &mut Harness<'_, App>, name: &str) {
    let Some(folder) = std::env::var_os("ANVIL_SCREENSHOTS") else {
        return;
    };
    let image = harness.render().unwrap();
    image
        .save(Path::new(&folder).join(format!("{name}.png")))
        .unwrap();
}

#[test]
fn the_demo_goes_from_a_task_to_its_review() {
    let project = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    harness.step();
    harness.step();
    picture(&mut harness, "1-start");
    // Where the sidebar ends: it must stay put while the window redraws.
    let sidebar = harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Project")
        .rect();

    // The demo fills in its task: sending it starts the scripted run.
    harness.get_by_label("Send").click();
    wait_for(&mut harness, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    picture(&mut harness, "2-approval");
    assert_eq!(harness.state().tasks[0].status(), Status::NeedsYou);

    harness.get_by_label("Allow once").click();
    wait_for(&mut harness, "end", |h| {
        h.state().tasks[0].status() == Status::ReadyToReview
    });
    picture(&mut harness, "3-review");

    // Hundreds of frames later, the sidebar is as wide as it was. (A row 2
    // points too wide once made it grow a little every frame.)
    assert_eq!(
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Project")
            .rect(),
        sidebar
    );

    // The Changes panel lists the edit, with its line counts.
    let listed = harness.query_all_by_label_contains("src/lib.rs").count();
    assert!(listed > 0, "the edited file isn't in the Changes panel");
    assert!(harness.query_by_label("+1").is_some());

    // The diff side by side, and the light theme.
    harness.get_by_label("Split").click();
    frames(&mut harness, 3);
    assert!(harness.state().prefs.split_diff);
    picture(&mut harness, "4-split");
    theme::choose(&harness.ctx, Choice::Light);
    harness.get_by_label("Unified").click();
    frames(&mut harness, 3);
    picture(&mut harness, "5-light");
    theme::choose(&harness.ctx, Choice::Dark);

    // Rejecting the only hunk: applying would put the old file back.
    harness.get_by_label("Reject").click();
    frames(&mut harness, 3);
    let file = &harness.state().tasks[0].review.files[0];
    assert_eq!(file.decision(), Some(Decision::Revert("src/lib.rs".into())));
    picture(&mut harness, "6-rejected");
    harness.get_by_label("Keep").click();
    frames(&mut harness, 3);
    assert_eq!(
        harness.state().tasks[0].review.files[0].decision(),
        None,
        "keeping it again didn't work"
    );

    // As after a real Apply (the demo has no sandbox to apply).
    let task = &mut harness.state_mut().tasks[0];
    task.review.files.clear();
    (task.settled, task.applied) = (true, true);
    frames(&mut harness, 3);
    picture(&mut harness, "7-applied");
    let shown = harness.query_by_label("The changes are in your project.");
    assert!(shown.is_some());
    assert!(harness.query_by_label("Undo apply").is_some());

    // Ctrl+N: back to the welcome screen, the task stays in the sidebar.
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut harness, 3);
    assert!(harness.state().current.is_none());
    assert_eq!(harness.state().tasks.len(), 1);
}

/// Every screen, from the smallest window allowed (main.rs) to a wide one.
/// egui panics if a size works out negative, and that is how a narrow window
/// once crashed.
#[test]
fn every_screen_fits_every_size() {
    let sizes = [820.0, 900.0, 1000.0, 1100.0, 1280.0, 1920.0, 2560.0];
    let everywhere = |harness: &mut Harness<'_, App>, name: &str| {
        for width in sizes {
            harness.set_size(egui::vec2(
                width,
                if width < 1280.0 { 520.0 } else { 1080.0 },
            ));
            frames(harness, 3);
            if width == sizes[0] {
                picture(harness, name);
            }
        }
    };
    let project = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    everywhere(&mut harness, "small-1-start");

    harness.state_mut().settings_open = true;
    everywhere(&mut harness, "small-2-settings");
    harness.state_mut().settings_open = false;
    harness.state_mut().palette = Some(super::Palette::default());
    everywhere(&mut harness, "small-3-palette");
    harness.state_mut().palette = None;

    frames(&mut harness, 3);
    harness.get_by_label("Send").click();
    wait_for(&mut harness, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    everywhere(&mut harness, "small-4-approval");
    harness.get_by_label("Allow once").click();
    wait_for(&mut harness, "end", |h| {
        h.state().tasks[0].status() == Status::ReadyToReview
    });
    everywhere(&mut harness, "small-5-review");

    // A narrow window shows the run or its changes, and the button switches.
    harness.set_size(egui::vec2(820.0, 520.0));
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Apply to my project").is_none());
    harness
        .state_mut()
        .run(super::Command::TogglePanel, &egui::Context::default());
    frames(&mut harness, 3);
    picture(&mut harness, "small-6-changes");
    assert!(harness.query_by_label("Apply to my project").is_some());
    harness.get_by_label("Hide the side panel").click();
    frames(&mut harness, 3);
    assert!(harness.query_by_label("Apply to my project").is_none());
    assert!(
        harness.state().prefs.show_changes,
        "a narrow window changed what a wide one remembers"
    );
}

#[test]
fn tab_picks_the_first_suggested_file() {
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join("src")).unwrap();
    std::fs::write(project.path().join("src/parser.rs"), "").unwrap();
    std::fs::write(project.path().join("src/printer.rs"), "").unwrap();
    let mut harness = demo(project.path());
    wait_for(&mut harness, "file list", |h| !h.state().files.is_empty());
    harness.state_mut().composer = "Look at @pars".into();
    frames(&mut harness, 3);
    picture(&mut harness, "mention");
    // Its row, and the name on it.
    assert!(harness.query_all_by_label("src/parser.rs").count() > 0);
    harness.key_press(egui::Key::Tab);
    frames(&mut harness, 2);
    assert_eq!(harness.state().composer, "Look at @src/parser.rs ");
    // The cursor is after it: typing goes on from there.
    harness.event(egui::Event::Text("and fix it".into()));
    frames(&mut harness, 2);
    assert_eq!(
        harness.state().composer,
        "Look at @src/parser.rs and fix it"
    );
}

#[test]
fn settings_open_from_the_sidebar_and_close_with_esc() {
    let project = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    harness.state_mut().prefs.always = vec!["cargo clippy --all-targets -- -D warnings".into()];
    harness.step();
    harness.state_mut().settings_open = true;
    frames(&mut harness, 4);
    picture(&mut harness, "settings");
    assert!(harness.query_by_label("Verify command").is_some());
    harness.key_press(egui::Key::Escape);
    frames(&mut harness, 2);
    assert!(!harness.state().settings_open);
}

#[test]
fn the_palette_opens_with_ctrl_k_and_runs_a_command() {
    let project = tempfile::tempdir().unwrap();
    let mut harness = demo(project.path());
    harness.step();
    assert_eq!(harness.state().prefs.mode, super::Mode::Agent);

    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    harness.step();
    harness.step();
    assert!(
        harness.state().palette.is_some(),
        "Ctrl+K didn't open the palette"
    );
    picture(&mut harness, "palette");

    // The palette's field has the focus: typing filters the commands, and
    // Enter runs the first one left.
    harness.event(egui::Event::Text("read-only".into()));
    harness.step();
    harness.key_press(egui::Key::Enter);
    harness.step();
    harness.step();
    assert!(harness.state().palette.is_none());
    assert_eq!(harness.state().prefs.mode, super::Mode::Ask);
}

/// The demo's window with this repository's anvil.toml: the model picker and
/// the settings show its profiles, but no model is looked for or loaded.
pub(super) fn demo_with_config<'a>(project: &Path) -> Harness<'a, App> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let options = Options {
        demo: true,
        config: Some(root.join("anvil.toml")),
        profile: None,
        project: Some(project.to_path_buf()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    Harness::builder()
        .with_size([1280.0, 820.0])
        .build_eframe(|cc| App::new(cc, options, runtime))
}

#[test]
fn the_picker_has_auto_and_every_profile() {
    let project = tempfile::tempdir().unwrap();
    let mut harness = demo_with_config(project.path());
    let mut choose = |label: &str| {
        harness.step();
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model")
            .click();
        harness.step();
        harness.step();
        picture(&mut harness, "model-picker");
        harness.get_by_label(label).click();
        harness.step();
        harness.step();
        harness.state().prefs.profile.clone()
    };
    for (label, profile) in [
        ("qwen4 (qwen4-tuned-128k:latest)", "qwen4"),
        ("gpt-oss-20b (gpt-oss-20b)", "gpt-oss-20b"),
    ] {
        assert_eq!(choose(label).as_deref(), Some(profile));
    }
    assert_eq!(choose("Auto (gpt-oss-20b or qwen4)"), None);

    // Auto's two models are yours to change in the settings.
    harness.state_mut().settings_open = true;
    harness.step();
    harness.step();
    harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Coding model")
        .click();
    harness.step();
    harness.step();
    picture(&mut harness, "model-settings");
    harness.get_by_label("gpt-oss-ollama").click();
    harness.step();
    let roles = harness.state().roles().unwrap();
    assert_eq!(roles.everyday, "gpt-oss-20b");
    assert_eq!(roles.coding, "gpt-oss-ollama");
}

/// A run that has to close a model first: the thread shows what's happening
/// and asks, and your click reaches the run.
#[test]
fn closing_a_model_waits_for_your_click() {
    for (button, yes) in [("Close it", true), ("Keep it open", false)] {
        let project = tempfile::tempdir().unwrap();
        let mut harness = demo(project.path());
        harness.step();
        let run = move |events: Events, _cancel| async move {
            let _ = events.send(AgentEvent::Model(ModelNews::Chosen {
                profile: "qwen4".into(),
                why: "a coding task: fix a bug".into(),
            }));
            let (answer, answered) = tokio::sync::oneshot::channel();
            let _ = events.send(AgentEvent::CloseModels {
                open: vec!["gpt-oss-20b (llama-server)".into()],
                to_load: "qwen4".into(),
                answer,
            });
            let heard = answered.await.ok();
            if heard != Some(yes) {
                return Err(AgentError::Model(format!("heard {heard:?}")));
            }
            let _ = events.send(AgentEvent::Done(Outcome::Cancelled));
            Ok(Outcome::Cancelled)
        };
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        let folder = project.path().to_path_buf();
        let task = Task::start("fix the bug", folder, None, run, &app.handle, &ctx);
        app.tasks.push(task);
        app.current = Some(0);
        wait_for(&mut harness, "question", |h| {
            h.query_by_label(button).is_some()
        });
        picture(&mut harness, "close-model");
        assert!(
            harness
                .query_by_label_contains("Model: qwen4 (a coding task")
                .is_some()
        );
        assert_eq!(harness.state().tasks[0].status(), Status::NeedsYou);
        harness.get_by_label(button).click();
        wait_for(&mut harness, "end", |h| !h.state().tasks[0].running());
        assert_eq!(harness.state().tasks[0].thread.error, None);
    }
}

/// Every symbol in the window's code has a glyph in the window's own fonts
/// (Inter, then egui's), so it looks the same on every machine: no boxes
/// where a system font lacks one. Comments are skipped.
#[test]
fn every_symbol_is_in_the_windows_fonts() {
    let sources = [
        include_str!("../app.rs"),
        include_str!("dialogs.rs"),
        include_str!("files.rs"),
        include_str!("layout.rs"),
        include_str!("workspace.rs"),
        include_str!("../terminal.rs"),
        include_str!("../changes.rs"),
        include_str!("../code.rs"),
        include_str!("../editor.rs"),
        include_str!("../tree.rs"),
        include_str!("../models.rs"),
        include_str!("../palette.rs"),
        include_str!("../status.rs"),
        include_str!("../task.rs"),
        include_str!("../thread.rs"),
        include_str!("../view.rs"),
        include_str!("../widgets.rs"),
    ];
    let ctx = egui::Context::default();
    ctx.set_fonts(theme::fonts());
    // Fonts load with the first pass. Nothing is drawn, so its texture
    // updates are thrown away (egui insists that's said out loud).
    let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
    output.textures_delta.clear();
    let mut missing: Vec<char> = Vec::new();
    for line in sources.iter().flat_map(|source| source.lines()) {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for symbol in line.chars().filter(|c| !c.is_ascii()) {
            let font = egui::FontId::proportional(14.0);
            let found = ctx.fonts_mut(|fonts| fonts.has_glyph(&font, symbol));
            if !found && !missing.contains(&symbol) {
                missing.push(symbol);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "no glyph in the window's fonts: {missing:?}"
    );
}

/// A real task through the window, with the model in anvil.toml: sandbox,
/// agent, review and Apply, the paths the demo doesn't touch. It needs
/// llama-server running and WSL:
/// `cargo test -p anvil-gui -- --ignored --test-threads=1`.
#[test]
#[ignore = "needs llama-server (anvil.toml) and WSL"]
fn a_real_task_is_reviewed_and_applied() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = tempfile::tempdir().unwrap();
    copy(
        &root.join("evals/tasks/fix-off-by-one/repo"),
        project.path(),
    );
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "core.autocrlf", "false"],
        &["add", "--all"],
        &["-c", "user.name=anvil", "-c", "user.email=anvil@localhost"],
    ] {
        let mut args = args.to_vec();
        if args[0] == "-c" {
            args.extend(["commit", "--quiet", "--message", "start"]);
        }
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(project.path())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    let before = std::fs::read_to_string(project.path().join("src/lib.rs")).unwrap();

    let options = Options {
        demo: false,
        config: Some(root.join("anvil.toml")),
        // The model that's running, so nothing is switched.
        profile: Some("gpt-oss-20b".into()),
        project: Some(project.path().to_path_buf()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut harness = Harness::builder()
        .with_size([1280.0, 820.0])
        .build_eframe(|cc| App::new(cc, options, runtime));
    harness.step();
    let app = harness.state_mut();
    app.composer = "cargo test fails. Find the bug and fix it. Don't change the tests.".into();
    app.prefs.verify = "cargo test --quiet".into();
    harness.step();
    harness.get_by_label("Send").click();

    // Until the run ends, allowing every command it asks for.
    let start = Instant::now();
    let status = loop {
        std::thread::sleep(Duration::from_millis(50));
        harness.step();
        let status = harness.state().tasks[0].status();
        let allow = harness.query_by_label("Allow once").is_some();
        match (status, allow) {
            (Status::Running, _) => {}
            (Status::NeedsYou, true) => harness.get_by_label("Allow once").click(),
            (status, _) => break status,
        }
        assert!(
            start.elapsed() < Duration::from_secs(600),
            "still running after 10 min"
        );
    };
    picture(&mut harness, "real-review");
    let outcome = format!("{:?}", harness.state().tasks[0].thread.outcome);
    assert_eq!(status, Status::ReadyToReview, "{outcome}");

    // The Changes panel loads the edit from the sandbox; Apply copies it over.
    wait_for(&mut harness, "changes", |h| {
        h.query_all_by_label_contains("src/lib.rs").count() > 0
    });
    harness.get_by_label("Apply to my project").click();
    wait_for(&mut harness, "apply", |h| !h.state().tasks[0].to_review());
    picture(&mut harness, "real-applied");
    let after = std::fs::read_to_string(project.path().join("src/lib.rs")).unwrap();
    assert_ne!(after, before, "Apply didn't change the project");
}

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[derive(Default)]
struct ChatStorage(Option<String>);

impl eframe::Storage for ChatStorage {
    fn set_string(&mut self, _: &str, value: String) {
        self.0 = Some(value);
    }
    fn get_string(&self, _: &str) -> Option<String> {
        self.0.clone()
    }
    fn remove_string(&mut self, _: &str) {
        self.0 = None;
    }
    fn flush(&mut self) {}
}

#[test]
fn stopped_chat_continues_and_can_be_edited() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    h.state_mut().composer = "First prompt".into();
    frames(&mut h, 4);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    frames(&mut h, 3);
    assert!(h.state().tasks.is_empty());
    assert!(h.state().composer.contains('\n'));
    h.key_press(egui::Key::Enter);
    frames(&mut h, 3);
    assert_eq!(h.state().tasks.len(), 1);
    h.get_by_label("Stop (Esc)").click();
    frames(&mut h, 2);
    h.state_mut().composer = "Second prompt".into();
    h.state_mut().focus_composer = true;
    frames(&mut h, 2);
    h.key_press(egui::Key::Enter);
    wait_for(&mut h, "second turn", |h| {
        h.state().tasks[0].turns.len() == 2
    });
    assert_eq!(h.state().tasks.len(), 1);
    h.key_press(egui::Key::Escape);
    wait_for(&mut h, "stop", |h| !h.state().tasks[0].running());
    let mut storage = ChatStorage::default();
    eframe::set_value(&mut storage, "chat", &h.state().tasks[0].saved());
    assert!(!storage.0.as_deref().unwrap().contains("Thinking"));
    // A card saved while it ran (older versions did that) isn't running now.
    let mut task = Task::from_saved(h.state().tasks[0].saved());
    task.thread.items.push(Item::Card(crate::thread::Card {
        step: 9,
        tool: "edit".into(),
        title: "edit: create a.md".into(),
        detail: String::new(),
        state: crate::thread::CardState::Running,
    }));
    let old = Task::from_saved(task.saved());
    let running = |item: &Item| matches!(item, Item::Card(card) if card.state == crate::thread::CardState::Running);
    assert!(!old.thread.items.iter().any(running));
    let restored = Task::from_saved(eframe::get_value(&storage, "chat").unwrap());
    assert!(restored.conversation().contains("First prompt"));
    assert!(restored.conversation().contains("Second prompt"));
    h.query_all_by_label("Edit message").last().unwrap().click();
    frames(&mut h, 4);
    h.get_by_label("Restore and edit").click();
    frames(&mut h, 4);
    assert_eq!(h.state().composer, "Second prompt");
    assert_eq!(h.state().tasks[0].turns.len(), 1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut h, 3);
    h.state_mut().composer = "Another chat".into();
    h.get_by_label("Send").click();
    frames(&mut h, 4);
    assert_eq!(h.state().tasks.len(), 2);
    let row = |title| {
        h.get_by_role_and_label(egui::accesskit::Role::Button, title)
            .rect()
    };
    assert!(row("First prompt").top() >= row("Another chat").bottom());
    picture(&mut h, "multi-chat");
}

/// The side panel's tools are its tabs, not buttons in the sidebar, and it
/// opens the same way on every screen.
#[test]
fn the_side_panel_holds_every_tool() {
    let tabs = ["Changes", "Files", "Terminal", "Setup"];
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    frames(&mut h, 4);
    for tab in tabs {
        assert!(h.query_by_label(tab).is_none(), "{tab} shows while closed");
    }

    // A new chat has no changes, so the panel opens on the files.
    h.get_by_label("Side panel").click();
    frames(&mut h, 12);
    assert_eq!(h.state().workspace.panel, Panel::Files);
    picture(&mut h, "panel-new-chat");
    for (tab, panel) in tabs.into_iter().zip(Panel::ALL) {
        h.get_by_label(tab).click();
        frames(&mut h, 3);
        assert_eq!(h.state().workspace.panel, panel);
        picture(&mut h, &format!("panel-{}", tab.to_lowercase()));
    }
    h.get_by_label("Hide the side panel").click();
    frames(&mut h, 12);
    assert!(h.query_by_label("Setup").is_none());

    // In a chat it's open, on the tab you left it on. The badge and the
    // button's counts say what waits for you.
    h.state_mut().workspace.panel = Panel::Changes;
    h.get_by_label("Send").click();
    wait_for(&mut h, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    h.get_by_label("Allow once").click();
    wait_for(&mut h, "end", |h| {
        h.state().tasks[0].status() == Status::ReadyToReview
    });
    assert!(h.query_by_label("Apply to my project").is_some());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    frames(&mut h, 12);
    assert!(h.query_by_label("Apply to my project").is_none());
    picture(&mut h, "panel-closed");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    frames(&mut h, 12);
    assert!(h.query_by_label("Apply to my project").is_some());

    // Ctrl+N: the changes go with the chat; files would have stayed.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut h, 12);
    assert!(h.query_by_label("Changes").is_none());
    h.state_mut().current = Some(0);
    h.state_mut()
        .run(super::Command::ShowFiles, &egui::Context::default());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut h, 12);
    assert!(h.query_by_label("Files").is_some());
}

/// What doesn't fit the side panel pushes it wider, frame by frame, until its
/// left edge is cut off.
#[test]
fn the_terminal_fits_the_side_panel() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    frames(&mut h, 4);
    h.get_by_label("Side panel").click();
    frames(&mut h, 12);
    h.get_by_label("Terminal").click();
    frames(&mut h, 3);
    h.get_by_label("Start terminal").click();
    // The second size leaves the panel the least it can have.
    for (name, width) in [("terminal", 1280.0), ("terminal-narrow", 1000.0)] {
        h.set_size(egui::vec2(width, 820.0));
        frames(&mut h, 90);
        let hide = h.get_by_label("Hide the side panel").rect();
        // Where the chat's part of the window ends.
        let sends = h.get_all_by_label("Send").map(|send| send.rect().right());
        let edge = sends.fold(f32::INFINITY, f32::min);
        picture(&mut h, name);
        assert!(hide.right() <= width, "{name}: {hide}");
        for label in ["Shell", "End", "Ctrl+C"] {
            let rect = h.get_by_label(label).rect();
            assert!(
                rect.left() >= edge,
                "{name}: {label} at {rect}, panel from {edge}"
            );
            assert!(rect.right() <= width, "{name}: {label} at {rect}");
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn japanese_has_letters() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
    output.textures_delta.clear();
    let families = [
        egui::FontFamily::Proportional,
        egui::FontFamily::Monospace,
        theme::semibold_family(),
    ];
    for family in families {
        let font = egui::FontId::new(14.0, family);
        for letter in "日本語ひらがなカタカナ「食べる」".chars() {
            let found = ctx.fonts_mut(|fonts| fonts.has_glyph(&font, letter));
            assert!(found, "{letter} in {font:?}");
        }
    }
}

/// Chat can't change files: it offers the mode that can, which then gets your
/// message.
#[test]
fn chat_offers_to_switch_to_agent() {
    use super::Mode;
    let project = tempfile::tempdir().unwrap();
    for (button, mode) in [
        ("Switch to Agent", Mode::Agent),
        ("Use Auto", Mode::Auto),
        ("Stay in Chat", Mode::Chat),
    ] {
        let mut h = demo(project.path());
        frames(&mut h, 4);
        let run = |events: Events, _cancel| async move {
            let summary = "I'd make hello.py.\n\n[switch to Agent]".to_string();
            let finish = anvil_agent::Finish::Done {
                summary: summary.clone(),
            };
            let action = anvil_agent::Action::Finish(finish);
            let _ = events.send(AgentEvent::Step { number: 1, action });
            let _ = events.send(AgentEvent::Done(Outcome::Finished {
                summary: summary.clone(),
            }));
            Ok(Outcome::Finished { summary })
        };
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.prefs.mode = Mode::Chat;
        let folder = project.path().to_path_buf();
        let mut task = Task::start("Make a script", folder, None, run, &app.handle, &ctx);
        task.thread.plain = true;
        // What you had typed in this chat.
        task.draft.text = "a draft".into();
        app.tasks.push(task);
        app.current = Some(0);
        wait_for(&mut h, button, |h| h.query_by_label(button).is_some());
        frames(&mut h, 3);
        picture(&mut h, "switch-mode");
        let said = h.get_by_label("I'd make hello.py.").rect();
        // Right under your message, in a chat this short.
        assert!(said.top() < 200.0, "{said}");
        h.get_by_label(button).click();
        frames(&mut h, 3);
        let app = h.state();
        assert_eq!((app.prefs.mode, app.composer.as_str()), (mode, "a draft"));
        let items = &app.tasks[0].thread.items;
        let asked = Item::User("Make a script".into());
        let times = items.iter().filter(|item| **item == asked).count();
        assert_eq!(times, if mode == Mode::Chat { 1 } else { 2 }, "{button}");
        assert!(h.query_by_label(button).is_none());
        if mode == Mode::Agent {
            picture(&mut h, "switched-mode");
        }
    }
}

/// Models think in Markdown, like they answer.
#[test]
fn thinking_is_formatted_like_a_reply() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    frames(&mut h, 4);
    h.get_by_label("Send").click();
    wait_for(&mut h, "approval", |h| {
        h.query_by_label("Allow once").is_some()
    });
    let text = "Thinking Process:\n\n1.  **Analyze the Request:**\n    *   **User:** \"I mean add \
                it to anvil\"\n    *   **Context:** The user asked about a plugin for learning \
                Japanese. The assistant asked which platform they meant, and they said `anvil`.\n    \
                *   The name is *me*, not a website.\n2.  **Answer:**\n    *   Write the skill: **食べる** (たべる) is \
                to eat. **See [the guide](https://example.com/guide)** first.";
    let text = text.to_string();
    h.state_mut().tasks[0].thread.items = vec![Item::Thinking { text, live: false }];
    frames(&mut h, 3);
    picture(&mut h, "thinking-closed");
    h.get_by_label("Reasoning").click();
    frames(&mut h, 3);
    picture(&mut h, "thinking");
    for shown in [
        "Analyze the Request:",
        "User: \"I mean add it to anvil\"",
        "The name is me, not a website.",
    ] {
        assert!(h.query_by_label(shown).is_some(), "{shown}");
    }
    h.get_by_label("Stop (Esc)").click();
}

#[test]
fn project_setup_and_file_attachments() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    frames(&mut h, 4);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    frames(&mut h, 12);
    h.get_by_label("Setup").click();
    let item = |h: &Harness<'_, App>| {
        let role = egui::accesskit::Role::TreeItem;
        h.query_by_role_and_label(role, "AGENTS.md").is_some()
    };
    let click = |h: &mut Harness<'_, App>| {
        wait_for(h, "AGENTS.md", item);
        let role = egui::accesskit::Role::TreeItem;
        h.get_by_role_and_label(role, "AGENTS.md").click();
        frames(h, 3);
    };
    click(&mut h);
    h.get_by_label("Save").click();
    frames(&mut h, 4);
    assert!(project.path().join("AGENTS.md").is_file());
    h.get_by_label("Files").click();
    frames(&mut h, 4);
    click(&mut h);
    h.get_by_label("Attach").click();
    frames(&mut h, 3);
    assert_eq!(h.state().attachments, [project.path().join("AGENTS.md")]);
    picture(&mut h, "files-panel");
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn model_setup_opens_from_settings_and_can_be_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        demo: false,
        config: None,
        profile: None,
        project: Some(dir.path().to_owned()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut harness = Harness::builder()
        .with_size([1024.0, 720.0])
        .build_eframe(|cc| App::new(cc, options, runtime));
    // It opens by itself only on a computer without a model, and this may or
    // may not be one.
    if harness.state().model_setup.is_none() {
        harness.state_mut().settings_open = true;
        frames(&mut harness, 3);
        harness.get_by_label("Set up a model…").click();
    }
    wait_for(&mut harness, "model assessment", |h| {
        h.query_by_label("General chat").is_some()
    });
    frames(&mut harness, 3);
    picture(&mut harness, "model-setup-chat");
    harness.get_by_label("Coding").click();
    frames(&mut harness, 3);
    picture(&mut harness, "model-setup");
    assert!(
        harness.query_by_label("Download and test").is_some()
            || harness.query_by_label("Test model").is_some()
            // One that was downloaded, or could be, but needs memory first.
            || harness.query_by_label("Free up memory…").is_some()
            || harness.query_by_label("Download").is_some()
            // This may be a computer with very little memory.
            || harness.query_by_label_contains("enough memory").is_some()
    );
    harness.get_by_label("Skip for now").click();
    frames(&mut harness, 3);
    assert!(harness.state().prefs.setup_seen);
    harness.state_mut().settings_open = true;
    frames(&mut harness, 3);
    harness.get_by_label("Set up a model…").click();
    frames(&mut harness, 3);
    assert!(harness.state().model_setup.is_some());
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn without_a_model_the_window_says_so_and_offers_setup() {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        demo: false,
        config: None,
        profile: None,
        project: Some(dir.path().to_owned()),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut harness = Harness::builder()
        .with_size([1024.0, 720.0])
        .build_eframe(|cc| App::new(cc, options, runtime));
    let app = harness.state_mut();
    // As on a new computer where you chose "Skip for now".
    (app.model_setup, app.config, app.models) = (None, None, None);
    app.config_error = Some("no anvil.toml found".into());
    app.config_path_missing = true;
    frames(&mut harness, 3);
    picture(&mut harness, "no-model");
    harness.get_by_label_contains("needs a model on this computer");
    assert!(harness.query_by_label_contains("anvil.toml").is_none());
    harness.get_by_label("Set up a model…").click();
    frames(&mut harness, 3);
    assert!(harness.state().model_setup.is_some());
}

#[test]
#[cfg(any(target_os = "macos", windows))]
#[ignore = "requires an isolated home and downloads a chat model of about 1 GB"]
fn installs_a_chat_model_through_the_wizard_and_reopens_the_profile() {
    let home = anvil_setup::first_run::home().unwrap();
    let isolated = std::env::var_os("ANVIL_TEST_SETUP_DIR").map(std::path::PathBuf::from);
    assert_eq!(
        Some(&home),
        isolated.as_ref(),
        "Run with an isolated user home and matching ANVIL_TEST_SETUP_DIR"
    );
    assert!(
        home.starts_with(std::env::temp_dir()),
        "Test home must be in the temporary directory"
    );
    let project = tempfile::tempdir().unwrap();
    let options = || Options {
        demo: false,
        config: None,
        profile: None,
        project: Some(project.path().to_owned()),
    };
    let mut h = Harness::builder()
        .with_size([1024.0, 720.0])
        .build_eframe(|cc| App::new(cc, options(), tokio::runtime::Runtime::new().unwrap()));
    if h.state().model_setup.is_none() {
        let ctx = h.ctx.clone();
        h.state_mut().open_model_setup(&ctx);
    }
    wait_for(&mut h, "model assessment", |h| {
        h.query_by_label("General chat").is_some()
    });
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Model to set up")
        .click();
    frames(&mut h, 3);
    // The smallest in the list that comes with Anvil.
    h.get_by_label_contains("Qwen3.5 0.8B").click();
    frames(&mut h, 3);
    let button = h
        .query_by_label("Download and test")
        .unwrap_or_else(|| h.get_by_label("Test model"));
    button.click();
    let started = Instant::now();
    while h.query_by_label("Done").is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(420),
            "model setup did not finish"
        );
        if let Some(error) = h
            .state()
            .model_setup
            .as_ref()
            .and_then(|setup| setup.error.as_ref())
        {
            panic!("{error}");
        }
        std::thread::sleep(Duration::from_millis(100));
        h.step();
    }
    frames(&mut h, 3);
    picture(&mut h, "model-setup-passed");
    h.get_by_label("Done").click();
    frames(&mut h, 3);
    assert_eq!(h.state().prefs.mode, super::Mode::Chat);
    let mut storage = ChatStorage::default();
    eframe::App::save(h.state_mut(), &mut storage);
    drop(h);
    let mut restored = Harness::builder().build_eframe(|cc| {
        cc.storage = Some(&storage);
        App::new(cc, options(), tokio::runtime::Runtime::new().unwrap())
    });
    assert!(restored.state().model_setup.is_none());
    // Beside the models of this repository's anvil.toml.
    let (config, _) = restored.state().config.as_ref().unwrap();
    assert!(config.profiles["local-chat"].from_setup);
    assert!(config.profiles.contains_key("gpt-oss-20b"));
    let route = restored.state().roles().unwrap();
    assert_eq!(route.everyday, "local-chat");
    assert_eq!(restored.state().next_profile().unwrap(), route.everyday);
    restored.state_mut().composer = "What color is fresh grass? Answer in one word.".into();
    frames(&mut restored, 3);
    restored.get_by_label("Send").click();
    wait_for(&mut restored, "verified model to answer in Chat", |h| {
        h.state().tasks.first().is_some_and(|task| !task.running())
    });
    assert!(restored.state().tasks[0].thread.items.iter().any(|item|
        matches!(item,crate::thread::Item::Reply(reply) if reply.to_lowercase().contains("green"))));
}

/// Starts a chat from New chat and stops it.
fn stopped_chat(h: &mut Harness<'_, App>, text: &str) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(h, 3);
    h.state_mut().composer = text.into();
    h.key_press(egui::Key::Enter);
    frames(h, 3);
    h.key_press(egui::Key::Escape);
    wait_for(h, "stop", |h| {
        h.state().tasks.iter().all(|task| !task.running())
    });
}

#[test]
fn each_chat_keeps_what_you_typed_and_didnt_send() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    stopped_chat(&mut h, "First chat");
    stopped_chat(&mut h, "Second chat");
    let title = |h: &Harness<'_, App>, i: usize| h.state().tasks[i].title.clone();
    let (first, second) = (title(&h, 0), title(&h, 1));
    assert_eq!(h.state().current, Some(1));
    h.state_mut().composer = "half a thought".into();
    frames(&mut h, 2);
    picture(&mut h, "draft-1-typed");
    h.get_by_role_and_label(egui::accesskit::Role::Button, &first)
        .click();
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "");
    h.state_mut().composer = "for the first".into();
    frames(&mut h, 2);
    h.get_by_role_and_label(egui::accesskit::Role::Button, &second)
        .click();
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "half a thought");
    picture(&mut h, "draft-2-back");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "");
    h.state_mut().composer = "a new idea".into();
    frames(&mut h, 2);
    h.get_by_role_and_label(egui::accesskit::Role::Button, &first)
        .click();
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "for the first");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "a new idea");
    // Drafts are saved with the chats.
    h.get_by_role_and_label(egui::accesskit::Role::Button, &second)
        .click();
    frames(&mut h, 3);
    h.state_mut().stash_draft();
    let saved = h.state().tasks[0].saved();
    assert_eq!(Task::from_saved(saved).draft.text, "for the first");
}

#[test]
fn a_chat_can_be_deleted() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    stopped_chat(&mut h, "First chat");
    stopped_chat(&mut h, "Second chat");
    stopped_chat(&mut h, "Third chat");
    let titles = |h: &Harness<'_, App>| -> Vec<String> {
        h.state()
            .tasks
            .iter()
            .map(|task| task.title.clone())
            .collect()
    };
    let before = titles(&h);
    // You're in the third: deleting the first moves it up.
    h.state_mut().composer = "still here".into();
    h.get_by_role_and_label(egui::accesskit::Role::Button, &before[0])
        .hover();
    frames(&mut h, 3);
    picture(&mut h, "delete-1-hover");
    h.get_by_label(&format!("Delete {}", before[0])).click();
    frames(&mut h, 3);
    picture(&mut h, "delete-2-ask");
    h.get_by_label("Cancel").click();
    frames(&mut h, 3);
    assert_eq!(titles(&h), before);
    h.get_by_role_and_label(egui::accesskit::Role::Button, &before[0])
        .hover();
    frames(&mut h, 3);
    h.get_by_label(&format!("Delete {}", before[0])).click();
    frames(&mut h, 3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete")
        .click();
    frames(&mut h, 3);
    picture(&mut h, "delete-3-gone");
    assert_eq!(titles(&h), before[1..].to_vec());
    assert_eq!(h.state().current, Some(1));
    assert_eq!(h.state().composer, "still here");
    // The chat you're in: back to New chat.
    h.get_by_label(&format!("Delete {}", before[2])).click();
    frames(&mut h, 3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Delete")
        .click();
    frames(&mut h, 3);
    assert_eq!(titles(&h), vec![before[1].clone()]);
    assert_eq!(h.state().current, None);
    assert_eq!(h.state().composer, "");
}

/// Dragging a selection above the thread scrolls it up, and what you
/// selected stays selected and copies whole, out of sight or not.
#[test]
fn a_selection_goes_on_while_the_thread_scrolls() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    stopped_chat(&mut h, "A long answer");
    {
        let items = &mut h.state_mut().tasks[0].thread.items;
        for line in 0..60 {
            items.push(Item::Reply(format!("Line {line} of the answer.")));
        }
    }
    frames(&mut h, 10);
    let last = h.get_by_label("Line 59 of the answer.").rect();
    assert!(
        h.query_by_label("Line 0 of the answer.").is_none(),
        "it starts at the bottom"
    );
    let start = last.right_center() - egui::vec2(2.0, 0.0);
    h.hover_at(start);
    h.step();
    h.drag_at(start);
    h.step();
    for step in 1..=10 {
        h.hover_at(start - egui::vec2(8.0 * step as f32, 0.0));
        h.step();
    }
    assert!(crate::view::selecting(&h.ctx), "the drag selects");
    for _ in 0..240 {
        h.hover_at(egui::pos2(last.center().x, -200.0));
        h.step();
    }
    picture(&mut h, "select-1-scrolled");
    let first = h.get_by_label("Line 0 of the answer.").rect();
    h.drop_at(first.left_center() + egui::vec2(1.0, 0.0));
    frames(&mut h, 3);
    let copied = copied(&mut h);
    assert!(copied.contains("Line 0 of the answer."), "{copied}");
    assert!(copied.contains("Line 30 of the answer."), "{copied}");
    assert!(copied.contains("Line 59 of the answer"), "{copied}");
}

/// What you copied, if anything.
fn copied(h: &mut Harness<'_, App>) -> String {
    h.event(egui::Event::Copy);
    h.step();
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// One long answer: click in it, scroll with the wheel, shift+click further
/// down. The selection holds through the scrolling, both ways, and copies
/// whole.
#[test]
fn a_selection_holds_while_you_scroll_and_shift_click() {
    let project = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    stopped_chat(&mut h, "A long answer");
    let answer: Vec<String> = (0..80)
        .map(|line| format!("Paragraph {line} of the answer."))
        .collect();
    h.state_mut().tasks[0]
        .thread
        .items
        .push(Item::Reply(answer.join("\n\n")));
    frames(&mut h, 10);
    let wheel = |h: &mut Harness<'_, App>, at: egui::Pos2, dy: f32, times: usize| {
        for _ in 0..times {
            h.hover_at(at);
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        frames(h, 5);
    };
    // Up to the start of the answer.
    let middle = h
        .get_by_label("Paragraph 79 of the answer.")
        .rect()
        .center();
    wheel(&mut h, middle, 200.0, 30);
    let start = h
        .get_by_label("Paragraph 3 of the answer.")
        .rect()
        .left_center()
        + egui::vec2(1.0, 0.0);
    h.hover_at(start);
    h.step();
    h.drag_at(start);
    h.step();
    h.drop_at(start);
    frames(&mut h, 2);
    assert!(
        crate::view::selecting(&h.ctx),
        "the click puts a cursor there"
    );
    // Down to the end, the start of the selection far out of sight.
    wheel(&mut h, middle, -200.0, 30);
    assert!(crate::view::selecting(&h.ctx), "scrolling keeps it");
    let end = h
        .get_by_label("Paragraph 77 of the answer.")
        .rect()
        .right_center()
        - egui::vec2(2.0, 0.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.hover_at(end);
    h.step();
    h.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::SHIFT,
    });
    h.step();
    h.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::SHIFT,
    });
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    frames(&mut h, 3);
    picture(&mut h, "select-2-shift-click");
    let text = copied(&mut h);
    for line in [3, 40, 77] {
        let want = format!("Paragraph {line} of the answer");
        assert!(text.contains(&want), "no {want} in {text:?}");
    }
    assert!(!text.contains("Paragraph 2 "), "{text}");
    assert!(!text.contains("Paragraph 78"), "{text}");
    // Back up: it's still there.
    wheel(&mut h, middle, 200.0, 30);
    assert!(crate::view::selecting(&h.ctx), "scrolling back keeps it");
    picture(&mut h, "select-3-back-up");
    assert!(copied(&mut h).contains("Paragraph 77 of the answer"));
}

#[test]
fn without_developer_mode_anvil_is_an_everyday_assistant() {
    use egui::accesskit::Role;
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Anvil's own folder: made when it's first needed.
    let own = home.path().join("workspace");
    let mut h = demo(project.path());
    h.state_mut().own = own.clone();
    frames(&mut h, 3);
    // A folder named at the start is a project: Developer mode.
    assert!(h.state().prefs.developer);
    h.get_by_role_and_label(Role::ComboBox, "Project");
    h.get_by_label("Side panel");

    // Switched off in Settings: what's for developers goes. The sidebar has
    // the same switch.
    h.state_mut().settings_open = true;
    frames(&mut h, 3);
    h.get_by_label("Verify command");
    let switches = h.query_all_by_role_and_label(Role::Switch, "Developer mode");
    assert_eq!(switches.count(), 2);
    h.query_all_by_role_and_label(Role::Switch, "Developer mode")
        .next_back()
        .unwrap()
        .click();
    frames(&mut h, 3);
    assert!(!h.state().prefs.developer);
    assert!(h.query_by_label("Verify command").is_none());
    assert!(h.query_by_label("Coding model").is_none());
    h.get_by_label("Theme");
    picture(&mut h, "everyday-settings");
    h.state_mut().settings_open = false;
    frames(&mut h, 3);
    assert_eq!(h.state().prefs.project.as_ref(), Some(&own));
    assert!(own.is_dir());
    h.get_by_label("How can Anvil help?");
    h.get_by_label("Help me plan my week");
    assert!(h.query_by_label("Side panel").is_none());
    assert!(
        h.query_by_role_and_label(Role::ComboBox, "Project")
            .is_none()
    );
    assert!(h.query_by_label_contains("@ pins a file").is_none());
    // The assistant decides how to answer, and asks before any command.
    assert_eq!(h.state().mode(), super::Mode::Auto);
    assert!(h.query_by_label("Agent").is_none());
    picture(&mut h, "everyday-home");
    // The side panel's keys and commands do nothing now.
    let ctx = h.ctx.clone();
    h.state_mut().run(crate::palette::Command::ShowFiles, &ctx);
    frames(&mut h, 3);
    assert!(h.query_by_label("Side panel").is_none());

    // A chat works in Anvil's own folder, with no project to pick.
    h.state_mut().composer = "Help me plan my week".into();
    h.get_by_label("Send").click();
    frames(&mut h, 3);
    assert_eq!(h.state().tasks[0].project, own);
    // The assistant's answer is a chat's: words, not a task's steps.
    assert!(h.state().answers_in_words());
    h.state_mut().tasks[0].stop();

    // Back on: projects again, and Anvil's own folder is "No project".
    h.state_mut().set_developer(true);
    frames(&mut h, 3);
    assert!(!h.state().answers_in_words());
    let picker = h.get_by_role_and_label(Role::ComboBox, "Project");
    picker.click();
    frames(&mut h, 3);
    picture(&mut h, "developer-projects");
    assert_eq!(h.state().place_name(&own), "No project");
    assert_eq!(
        h.state().place_name(project.path()),
        super::folder_name(project.path())
    );
}

#[test]
fn anvil_asks_before_it_remembers_and_settings_shows_what_it_knows() {
    use anvil_agent::{Action, Memory};
    use anvil_tools::{MemoryCall, ToolCall, ToolOutput};
    use egui::accesskit::Role;
    use tokio::sync::oneshot;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let memory = Memory::at(home.path());
    memory.write("- Lives in Delft.\n").unwrap();
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().memory = Some(memory.clone());
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    // A run that wants to remember something: the window asks you.
    let ctx = h.ctx.clone();
    let keep = memory.clone();
    let run = move |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        let fact = "Is vegetarian.";
        let call = ToolCall::Memory(MemoryCall::Remember { fact: fact.into() });
        send(AgentEvent::Step {
            number: 1,
            action: Action::Tool(call.clone()),
        });
        let (answer, response) = oneshot::channel();
        send(AgentEvent::ApprovalNeeded {
            call: call.clone(),
            answer,
        });
        assert!(response.await.unwrap());
        keep.add(fact).unwrap();
        send(AgentEvent::ToolResult {
            call,
            result: Ok(ToolOutput {
                summary: format!("Remembered: {fact}"),
                text: String::new(),
                exit_code: None,
            }),
        });
        Ok(Outcome::Finished {
            summary: String::new(),
        })
    };
    let app = h.state_mut();
    let own = app.own.clone();
    let task = Task::start("I don't eat meat", own, None, run, &app.handle, &ctx);
    app.tasks.push(task);
    app.current = Some(0);
    wait_for(&mut h, "the question", |h| {
        h.query_by_label("Remember this about you?").is_some()
    });
    h.get_by_label("Is vegetarian.");
    picture(&mut h, "remember-approval");
    h.get_by_label("Remember").click();
    wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
    h.get_by_label("Anvil remembers: Is vegetarian.");

    // Settings shows all of it, and what you write there is kept.
    h.state_mut().settings_open = true;
    frames(&mut h, 3);
    h.get_by_role_and_label(Role::Switch, "Memory");
    let shown = h
        .get_by_role_and_label(Role::MultilineTextInput, "About you")
        .value();
    assert_eq!(
        shown.as_deref(),
        Some("- Lives in Delft.\n- Is vegetarian.\n")
    );
    picture(&mut h, "about-you-settings");
    h.get_by_role_and_label(Role::MultilineTextInput, "About you")
        .focus();
    h.run();
    h.get_by_role_and_label(Role::MultilineTextInput, "About you")
        .type_text("- Likes tea.\n");
    frames(&mut h, 3);
    assert!(memory.read().contains("- Likes tea."), "{}", memory.read());

    // Off: the assistant isn't given it. In Developer mode it isn't shown.
    h.get_by_role_and_label(Role::Switch, "Memory").click();
    frames(&mut h, 3);
    assert!(!h.state().prefs.remember);
    assert!(h.query_by_label("About you").is_none());
    h.state_mut().set_developer(true);
    frames(&mut h, 3);
    assert!(h.query_by_role_and_label(Role::Switch, "Memory").is_none());
}

#[test]
fn the_notes_page_ticks_off_writes_and_deletes() {
    use anvil_agent::Notes;
    use egui::accesskit::Role;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notes = Notes::at(home.path());
    let items = ["Milk".to_string(), "Eggs".to_string()];
    notes.add_to_list("Groceries", &items).unwrap();
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().notes = Some(notes.clone());
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    h.get_by_role_and_label(Role::Button, "Notes").click();
    frames(&mut h, 3);
    h.get_by_label("Notes, lists and reminders");
    h.get_by_label("2 of 2 to do");
    h.get_by_role_and_label(Role::CheckBox, "Milk").click();
    frames(&mut h, 3);
    let groceries = home.path().join("notes/groceries.md");
    let text = std::fs::read_to_string(&groceries).unwrap();
    assert_eq!(text, "# Groceries\n\n- [x] Milk\n- [ ] Eggs\n");
    h.get_by_label("1 of 2 to do");

    // A new note opens to be written in, and what you write is kept.
    h.get_by_label("New note").click();
    frames(&mut h, 3);
    h.get_by_role_and_label(Role::TextInput, "New note's name")
        .focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "New note's name")
        .type_text("Gift ideas");
    frames(&mut h, 2);
    h.get_by_label("Create").click();
    frames(&mut h, 3);
    h.get_by_role_and_label(Role::MultilineTextInput, "Text of Gift ideas")
        .focus();
    h.run();
    h.get_by_role_and_label(Role::MultilineTextInput, "Text of Gift ideas")
        .type_text("A scarf for Dana.");
    frames(&mut h, 3);
    picture(&mut h, "notes-page");
    h.get_by_label("Done").click();
    frames(&mut h, 3);
    let ideas = notes.find("Gift ideas").unwrap();
    assert_eq!(ideas.body, "A scarf for Dana.");

    // Deleting asks, then moves it aside.
    h.get_by_label("Delete Groceries").click();
    frames(&mut h, 3);
    h.get_by_label_contains("It goes to the .deleted folder");
    h.get_by_role_and_label(Role::Button, "Delete").click();
    frames(&mut h, 3);
    assert!(!groceries.exists());
    assert!(home.path().join("notes/.deleted/groceries.md").exists());
    assert!(h.query_by_label("Groceries").is_none());

    // A chat leaves the page; Developer mode has no notes.
    h.state_mut().set_developer(true);
    frames(&mut h, 3);
    assert!(!h.state().notes_page.open);
    assert!(h.query_by_role_and_label(Role::Button, "Notes").is_none());
}

#[test]
fn due_reminders_pop_up_until_done_or_put_off() {
    use anvil_agent::{Notes, seconds_now};
    use egui::accesskit::Role;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notes = Notes::at(home.path());
    let reminders = notes.reminders();
    let now = seconds_now();
    reminders.add("Call mum", now - 60).unwrap();
    reminders.add("Water the plants", now - 5).unwrap();
    reminders.add("Bins out", now + 3 * 3600).unwrap();
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().notes = Some(notes.clone());
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    h.get_by_label("Call mum");
    h.get_by_label("Water the plants");
    picture(&mut h, "reminders-due");
    h.get_by_role_and_label(Role::Button, "Done with Call mum")
        .click();
    frames(&mut h, 3);
    assert!(h.query_by_label("Call mum").is_none());
    h.get_by_role_and_label(Role::Button, "Remind me in 10 minutes: Water the plants")
        .click();
    frames(&mut h, 3);
    assert!(h.query_by_label("Water the plants").is_none());
    let all = reminders.all();
    let find = |text: &str| all.iter().find(|reminder| reminder.text == text).unwrap();
    assert!(find("Call mum").done);
    let later = find("Water the plants");
    assert!(!later.done && later.at >= now + 600, "{later:?}");

    // The Notes page shows the ones to come, and deletes one.
    h.get_by_role_and_label(Role::Button, "Notes").click();
    frames(&mut h, 3);
    h.get_by_label("Water the plants");
    h.get_by_label("Bins out");
    h.get_by_role_and_label(Role::Button, "Delete the reminder Bins out")
        .click();
    frames(&mut h, 3);
    assert!(h.query_by_label("Bins out").is_none());
    let left: Vec<String> = reminders
        .all()
        .into_iter()
        .map(|reminder| reminder.text)
        .collect();
    assert_eq!(left, ["Call mum", "Water the plants"]);
}

#[test]
fn the_sidebar_turns_developer_mode_on_and_off() {
    use egui::accesskit::Role;
    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    frames(&mut h, 3);
    assert!(h.state().prefs.developer);

    h.get_by_role_and_label(Role::Switch, "Developer mode")
        .click();
    frames(&mut h, 3);
    assert!(!h.state().prefs.developer);
    h.get_by_role_and_label(Role::Button, "Notes");
    assert!(
        h.query_by_role_and_label(Role::ComboBox, "Project")
            .is_none()
    );
    picture(&mut h, "mode-switch");

    h.get_by_role_and_label(Role::Switch, "Developer mode")
        .click();
    frames(&mut h, 3);
    assert!(h.state().prefs.developer);
    h.get_by_role_and_label(Role::ComboBox, "Project");
    assert!(h.query_by_role_and_label(Role::Button, "Notes").is_none());

    // From ⌘K too.
    let ctx = h.ctx.clone();
    h.state_mut()
        .run(crate::palette::Command::ToggleDeveloper, &ctx);
    frames(&mut h, 3);
    assert!(!h.state().prefs.developer);
}

#[test]
fn anvil_asks_before_it_reads_a_file_of_yours() {
    use anvil_agent::Action;
    use anvil_tools::{FileCall, ToolCall, ToolOutput};
    use tokio::sync::oneshot;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    let ctx = h.ctx.clone();
    let run = move |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        let path = "~/Documents/Lease 2025.pdf";
        let call = ToolCall::File(FileCall::ReadDocument { path: path.into() });
        send(AgentEvent::Step {
            number: 1,
            action: Action::Tool(call.clone()),
        });
        let (answer, response) = oneshot::channel();
        send(AgentEvent::ApprovalNeeded {
            call: call.clone(),
            answer,
        });
        assert!(response.await.unwrap());
        send(AgentEvent::ToolResult {
            call,
            result: Ok(ToolOutput {
                summary: "Read Lease 2025.pdf".into(),
                text: String::new(),
                exit_code: None,
            }),
        });
        Ok(Outcome::Finished {
            summary: String::new(),
        })
    };
    let app = h.state_mut();
    let own = app.own.clone();
    let task = Task::start("What's my rent?", own, None, run, &app.handle, &ctx);
    app.tasks.push(task);
    app.current = Some(0);
    wait_for(&mut h, "the question", |h| {
        h.query_by_label("Read this file?").is_some()
    });
    h.get_by_label("~/Documents/Lease 2025.pdf");
    picture(&mut h, "read-file-approval");
    h.get_by_label("Read it").click();
    wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
    h.get_by_label_contains("You let Anvil read");
}

#[test]
fn anvil_asks_before_it_adds_an_event_reads_an_email_or_opens_a_draft() {
    use anvil_agent::Action;
    use anvil_tools::{CalendarCall, MailCall, ToolCall, ToolOutput};
    use tokio::sync::oneshot;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    let calls = [
        ToolCall::Calendar(CalendarCall::AddEvent {
            title: "Dinner with Amy".into(),
            start: "2030-06-14 19:00".into(),
            end: Some("21:00".into()),
            place: Some("Rosa's".into()),
        }),
        ToolCall::Mail(MailCall::ReadEmail {
            id: 9,
            about: Some("Amy Lee <amy@example.com>: Friday dinner (Thu 10 Dec 13:02)".into()),
        }),
        ToolCall::Mail(MailCall::DraftEmail {
            to: "amy@example.com".into(),
            subject: "Re: Friday dinner".into(),
            body: "7pm at Rosa's is great. See you then!".into(),
        }),
    ];
    let ctx = h.ctx.clone();
    let run = move |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        for (number, call) in (1..).zip(calls) {
            send(AgentEvent::Step {
                number,
                action: Action::Tool(call.clone()),
            });
            let (answer, response) = oneshot::channel();
            send(AgentEvent::ApprovalNeeded {
                call: call.clone(),
                answer,
            });
            assert!(response.await.unwrap());
            send(AgentEvent::ToolResult {
                call,
                result: Ok(ToolOutput {
                    summary: "Done".into(),
                    text: String::new(),
                    exit_code: None,
                }),
            });
        }
        Ok(Outcome::Finished {
            summary: String::new(),
        })
    };
    let app = h.state_mut();
    let own = app.own.clone();
    let task = Task::start("Dinner with Amy?", own, None, run, &app.handle, &ctx);
    app.tasks.push(task);
    app.current = Some(0);

    wait_for(&mut h, "the event", |h| {
        h.query_by_label("Add this to your calendar?").is_some()
    });
    h.get_by_label_contains("Dinner with Amy\n");
    h.get_by_label_contains("19:00 to 21:00\nat Rosa's");
    picture(&mut h, "add-event-approval");
    h.get_by_label("Add it").click();

    wait_for(&mut h, "the email", |h| {
        h.query_by_label("Read this email?").is_some()
    });
    h.get_by_label("Amy Lee <amy@example.com>: Friday dinner (Thu 10 Dec 13:02)");
    picture(&mut h, "read-email-approval");
    h.get_by_label("Read it").click();

    wait_for(&mut h, "the draft", |h| {
        h.query_by_label("Open this draft?").is_some()
    });
    h.get_by_label_contains("To: amy@example.com\nSubject: Re: Friday dinner");
    picture(&mut h, "draft-approval");
    h.get_by_label("Open draft").click();

    wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
    h.get_by_label_contains("Added to your calendar: Dinner with Amy");
    h.get_by_label_contains("You let Anvil read the email from Amy Lee");
    h.get_by_label_contains("You opened the draft to amy@example.com");
}

#[test]
fn anvil_asks_before_it_schedules_a_task_and_runs_it_when_its_due() {
    use anvil_agent::{Action, Notes, seconds_now};
    use anvil_tools::{Day, NoteCall, Repeat, ToolCall, ToolOutput};
    use egui::accesskit::Role;
    use tokio::sync::oneshot;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notes = Notes::at(home.path());
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().notes = Some(notes.clone());
    h.state_mut().set_developer(false);
    frames(&mut h, 3);

    // The card: what, and when.
    let call = ToolCall::Note(NoteCall::ScheduleTask {
        task: "Plan my week from my calendar and lists".into(),
        repeat: Repeat::Weekly,
        time: "9:00".into(),
        date: None,
        days: vec![Day::Monday],
    });
    let ctx = h.ctx.clone();
    let run = move |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        send(AgentEvent::Step {
            number: 1,
            action: Action::Tool(call.clone()),
        });
        let (answer, response) = oneshot::channel();
        send(AgentEvent::ApprovalNeeded {
            call: call.clone(),
            answer,
        });
        assert!(response.await.unwrap());
        send(AgentEvent::ToolResult {
            call,
            result: Ok(ToolOutput {
                summary: "Done".into(),
                text: String::new(),
                exit_code: None,
            }),
        });
        Ok(Outcome::Finished {
            summary: String::new(),
        })
    };
    let app = h.state_mut();
    let own = app.own.clone();
    let task = Task::start("Plan my week on Mondays", own, None, run, &app.handle, &ctx);
    app.tasks.push(task);
    app.current = Some(0);
    wait_for(&mut h, "the card", |h| {
        h.query_by_label("Let Anvil do this on its own?").is_some()
    });
    h.get_by_label("Plan my week from my calendar and lists\nevery Monday at 09:00");
    picture(&mut h, "schedule-approval");
    h.get_by_label("Schedule it").click();
    wait_for(&mut h, "the answer", |h| {
        let text = "Scheduled: Plan my week from my calendar and lists, every Monday at 09:00";
        h.query_by_label_contains(text).is_some()
    });
    wait_for(&mut h, "the end of the run", |h| {
        !h.state().tasks[0].running()
    });

    // Due: it starts by itself, as a new chat beside this one. Paused: it
    // waits. Due long ago: it's missed.
    let now = seconds_now();
    let (soon, long_ago) = (now - 5, now - 13 * 3600);
    let file = format!(
        r#"[
  {{"id": 1, "task": "Plan my week", "repeat": "weekly", "time": "09:00",
    "days": ["monday"], "next": {soon}}},
  {{"id": 2, "task": "Morning news", "repeat": "daily", "time": "08:00",
    "paused": true, "next": {soon}}},
  {{"id": 3, "task": "Tidy my Downloads", "repeat": "daily", "time": "18:00",
    "next": {long_ago}}}
]"#
    );
    std::fs::write(home.path().join("schedules.json"), file).unwrap();
    wait_for(&mut h, "the scheduled chat", |h| h.state().tasks.len() == 2);
    let started = &h.state().tasks[1];
    assert_eq!(started.title, "Plan my week");
    let note = "Anvil started this on its own: it's scheduled every Monday at 09:00.";
    assert!(
        started.thread.items.contains(&Item::Note(note.into())),
        "{:?}",
        started.thread.items
    );
    assert_eq!(h.state().current, Some(0), "you stay in your chat");
    let all = notes.schedules().all();
    assert!(all[0].next.is_some_and(|next| next > now) && all[0].last.is_some());
    assert_eq!((all[1].next, all[1].last), (Some(soon), None));
    assert_eq!((all[2].missed, all[2].last), (Some(long_ago), None));
    assert!(all[2].next.is_some_and(|next| next > now));
    h.state_mut().tasks[1].stop();
    wait_for(&mut h, "the scheduled chat to stop", |h| {
        !h.state().tasks[1].running()
    });

    // The Notes page lists them, to pause, go on with or delete.
    h.get_by_role_and_label(Role::Button, "Notes").click();
    frames(&mut h, 3);
    h.get_by_label("every Monday at 09:00");
    h.get_by_label("Paused");
    h.get_by_label_contains("Missed ");
    picture(&mut h, "scheduled-tasks");
    h.get_by_role_and_label(Role::Button, "Go on").click();
    frames(&mut h, 3);
    assert!(!notes.schedules().all()[1].paused);
    h.get_by_role_and_label(Role::Button, "Delete the scheduled task Tidy my Downloads")
        .click();
    frames(&mut h, 3);
    assert!(h.query_by_label("Tidy my Downloads").is_none());
    assert_eq!(notes.schedules().all().len(), 2);
}

/// Closes the window, as its red button does.
fn close_window(h: &mut Harness<'_, App>) {
    let window = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
    window.or_default().events.push(egui::ViewportEvent::Close);
    h.step();
    // The event stays in the harness's input: a real window sends it once.
    let window = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
    window.or_default().events.clear();
    frames(h, 2);
}

#[test]
fn closing_the_window_hides_it_and_scheduled_tasks_still_start() {
    use anvil_agent::{Notes, seconds_now};

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notes = Notes::at(home.path());
    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().notes = Some(notes.clone());
    h.state_mut().set_developer(false);
    // As if its icon were in the menu bar: tests put none there.
    h.state_mut().can_stay = true;
    frames(&mut h, 3);
    assert_eq!(h.state().menu_line(), "Nothing scheduled");

    close_window(&mut h);
    assert!(h.state().hidden(), "the close button hides it");
    assert!(!h.state().quit && h.state().ask.is_none());

    // Hidden, a scheduled task still starts, and says when it's done.
    let soon = seconds_now() - 5;
    let file = format!(
        r#"[{{"id": 4, "task": "Plan my week", "repeat": "daily", "time": "09:00", "next": {soon}}}]"#
    );
    std::fs::write(home.path().join("schedules.json"), file).unwrap();
    wait_for(&mut h, "the scheduled chat", |h| h.state().tasks.len() == 1);
    assert_eq!(h.state().tasks[0].scheduled, Some(4));
    assert_eq!(h.state().menu_line(), "Working on: Plan my week");
    h.state_mut().tasks[0].stop();
    wait_for(&mut h, "its notification", |h| h.state().tasks[0].told.done);
    assert!(h.state().menu_line().starts_with("Next: Plan my week, "));

    // Shown again; then Quit closes it for good.
    let ctx = h.ctx.clone();
    h.state_mut().show(&ctx);
    frames(&mut h, 2);
    assert!(!h.state().hidden());
    h.state_mut().leaving = true;
    close_window(&mut h);
    assert!(!h.state().hidden(), "Quit doesn't hide it");
    assert!(h.state().ask.is_none(), "nothing unsaved to ask about");

    // Off in Settings: the close button quits, as before.
    h.state_mut().leaving = false;
    h.state_mut().settings_open = true;
    frames(&mut h, 3);
    if cfg!(target_os = "macos") {
        h.get_by_role_and_label(egui::accesskit::Role::Switch, "Stay in the menu bar")
            .click();
        frames(&mut h, 2);
        picture(&mut h, "menu-bar-setting");
    } else {
        h.state_mut().prefs.menu_bar = false;
    }
    assert!(!h.state().prefs.menu_bar && !h.state().stays());
    h.state_mut().settings_open = false;
    close_window(&mut h);
    assert!(!h.state().hidden());
}

#[test]
fn what_anvil_did_on_its_own_is_listed_and_can_be_undone() {
    use anvil_agent::activity::{Undo, changed};
    use anvil_agent::{Notes, seconds_now};
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;

    let (project, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let notes = Notes::at(home.path());
    let activity = notes.activity();
    let items = |list: &[&str]| list.iter().map(|item| item.to_string()).collect::<Vec<_>>();
    // As the assistant does it.
    for added in ["Milk", "Eggs"] {
        let before = notes.snapshot();
        let (summary, _) = notes.add_to_list("Groceries", &items(&[added])).unwrap();
        let undo = Undo::Notes(changed(&before, &notes.snapshot()));
        let asked = format!("Put {} on my list", added.to_lowercase());
        activity.add(&summary, Some(&asked), Some(undo)).unwrap();
    }
    let reminder = notes
        .reminders()
        .add("Call mum", seconds_now() + 3600)
        .unwrap();
    let undo = Some(Undo::Reminder(reminder.id));
    activity
        .add("Reminder set for today at 20:00: Call mum", None, undo)
        .unwrap();

    let mut h = demo(project.path());
    h.state_mut().own = home.path().join("workspace");
    h.state_mut().notes = Some(notes.clone());
    h.state_mut().set_developer(false);
    frames(&mut h, 3);
    // Started on its own, and a tool you said always to: kept too.
    h.state_mut().did(
        "Started “Plan my week”, as scheduled every Monday at 09:00",
        None,
    );
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let own = app.own.clone();
    let play = crate::demo::play;
    let mut task = Task::start("File the bug", own, None, play, &app.handle, &ctx);
    task.alone
        .push("Used Create issue from github, as you said it always may".into());
    app.tasks.push(task);
    frames(&mut h, 2);
    h.state_mut().tasks[0].stop();

    h.get_by_role_and_label(Role::Button, "What Anvil did")
        .click();
    frames(&mut h, 3);
    h.get_by_label("What Anvil did on its own");
    h.get_by_label("Used Create issue from github, as you said it always may");
    h.get_by_label("For “File the bug”");
    h.get_by_label("Started “Plan my week”, as scheduled every Monday at 09:00");
    h.get_by_label("For “Put eggs on my list”");
    picture(&mut h, "what-anvil-did");

    // The older change to the list waits for the newer one.
    let older = h.get_by_role_and_label(Role::Button, "Undo: Started the list Groceries: Milk");
    assert!(older.accesskit_node().is_disabled());
    h.get_by_role_and_label(Role::Button, "Undo: Added to Groceries: Eggs")
        .click();
    frames(&mut h, 3);
    assert_eq!(notes.find("Groceries").unwrap().body, "- [ ] Milk");
    h.get_by_role_and_label(Role::Button, "Undo: Started the list Groceries: Milk")
        .click();
    frames(&mut h, 3);
    assert!(notes.find("Groceries").is_none());
    h.get_by_role_and_label(
        Role::Button,
        "Undo: Reminder set for today at 20:00: Call mum",
    )
    .click();
    frames(&mut h, 3);
    assert!(notes.reminders().all().is_empty());
    assert_eq!(h.query_all_by_label("Undone").count(), 3);
    assert!(h.query_by_label("Undo").is_none(), "nothing else can be");
}
