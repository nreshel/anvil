//! The window itself, driven headless by egui_kittest. It finds widgets by
//! their accessibility labels (what a screen reader hears) and clicks them, so
//! these tests also check that every button has a name.
//!
//! Set `ANVIL_SCREENSHOTS` to a folder to save a picture of each step. That
//! draws with the GPU, so it's off by default.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::{App, Options};
use crate::thread::Status;

/// The demo's window, with an empty project folder and no config.
fn demo<'a>(project: &Path) -> Harness<'a, App> {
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
        .build_eframe(|cc| App::new(cc, options, runtime))
}

/// Draws frames until `done` holds. In real time: the demo's events come
/// from the runtime's threads, and the spinner never lets the window settle.
fn wait_for(harness: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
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
    for _ in 0..3 {
        harness.step();
    }
}

/// Saves the current frame as `<name>.png`, if `ANVIL_SCREENSHOTS` is set.
fn picture(harness: &mut Harness<'_, App>, name: &str) {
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

/// Every symbol in the window's code has a glyph in egui's own fonts, so the
/// window looks the same on every machine (no boxes where a system font lacks
/// one). Comments are skipped.
#[test]
fn every_symbol_is_in_eguis_fonts() {
    let sources = [
        include_str!("../app.rs"),
        include_str!("../changes.rs"),
        include_str!("../palette.rs"),
        include_str!("../status.rs"),
        include_str!("../task.rs"),
        include_str!("../thread.rs"),
        include_str!("../view.rs"),
    ];
    let ctx = egui::Context::default();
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
    assert!(missing.is_empty(), "no glyph in egui's fonts: {missing:?}");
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
        profile: None,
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
