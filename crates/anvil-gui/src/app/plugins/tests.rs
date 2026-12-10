use super::*;
use crate::app::ui_tests::{demo, frames, picture, wait_for};
use anvil_agent::{AgentEvent, Outcome};
use egui_kittest::kittest::Queryable;
use std::fs;

#[test]
fn review_install_enable_and_remove_through_the_window() {
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let source = tempfile::tempdir().unwrap();
    let starter = Store::at(source.path()).create("rust-teacher").unwrap();
    fs::write(
        starter.dir.join("skills/rust-teacher/reference.md"),
        "Use an example.",
    )
    .unwrap();
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(store.clone()));
    frames(&mut h, 3);
    let button = egui::accesskit::Role::Button;
    let plugins = h.get_by_role_and_label(button, "Plugins");
    assert!(
        plugins.rect().bottom()
            <= h.get_all_by_label("Settings")
                .find(|w| w.rect().left() < 220.0)
                .unwrap()
                .rect()
                .top()
    );
    plugins.click();
    frames(&mut h, 4);
    assert!(h.query_by_label("Send").is_none());
    h.get_by_label("Add plugin").click();
    frames(&mut h, 3);
    assert!(h.query_by_label("Choose a folder…").is_some());
    // Supply the result of the native folder picker.
    h.state_mut().plugins.dialog = Some(Dialog::Review(look_in_folder(&starter.dir).unwrap(), 0));
    frames(&mut h, 4);
    h.get_by_label("skills/rust-teacher/reference.md").click();
    frames(&mut h, 3);
    assert_eq!(
        h.state().plugins.file.as_ref().unwrap().doc.text,
        "Use an example."
    );
    h.get_by_label("Close").click();
    frames(&mut h, 3);
    h.get_by_label("Install").click();
    wait_for(&mut h, "installed plugin", |h| {
        h.state().enabled("rust-teacher")
    });
    h.get_by_label("skills/rust-teacher/reference.md").click();
    frames(&mut h, 3);
    h.state_mut().plugins.file.as_mut().unwrap().doc.text = "Saved reference".into();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::S);
    frames(&mut h, 3);
    assert!(!h.state().plugins.file.as_ref().unwrap().doc.unsaved());
    h.get_by_label("Close").click();
    frames(&mut h, 3);
    assert_eq!(
        fs::read_to_string(store.list()[0].dir.join("skills/rust-teacher/reference.md")).unwrap(),
        "Saved reference"
    );
    h.get_by_label("‹  All plugins").click();
    frames(&mut h, 3);
    picture(&mut h, "plugins-library");
    h.get_by_label("Back to chat").click();
    frames(&mut h, 3);
    h.get_by_label("Chat plugins").click();
    frames(&mut h, 3);
    h.get_by_label("Enable rust-teacher").click();
    frames(&mut h, 3);
    assert!(!h.state().enabled("rust-teacher"));
    h.get_by_label("Enable rust-teacher").click();
    frames(&mut h, 3);
    h.key_press(Key::Escape);
    frames(&mut h, 3);
    h.state_mut().composer = "/rust".into();
    frames(&mut h, 3);
    h.get_by_label_contains("/rust-teacher:rust-teacher")
        .click();
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "/rust-teacher:rust-teacher ");
    h.state_mut().open_project(other.path().into());
    assert!(!h.state().enabled("rust-teacher"));
    h.get_by_role_and_label(button, "Plugins").click();
    frames(&mut h, 3);
    h.get_by_role_and_label(button, "rust-teacher").click();
    frames(&mut h, 3);
    h.get_by_label("Remove").click();
    frames(&mut h, 3);
    h.get_by_role_and_label(button, "Remove plugin").click();
    wait_for(&mut h, "plugin removal", |h| {
        h.state().plugins.installed.is_empty()
    });
    assert!(!store.has("rust-teacher"));
    assert!(!h.state().prefs.plugins.enabled[project.path()].contains("rust-teacher"));
}

#[test]
fn reading_a_script_keeps_approval_pending_and_the_answer_survives_reload() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let plugin = store.create("formatter").unwrap();
    fs::write(plugin.dir.join("check.sh"), "echo checked").unwrap();
    let mut h = crate::app::ui_tests::demo_at_scale(project.path(), 1.5);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.plugins = Manager::new(Some(store));
    let run = |events: anvil_agent::Events, _| async move {
        let (answer, response) = oneshot::channel();
        let request = HookRequest {
            plugin: "formatter".into(),
            command: "sh check.sh".into(),
            script: Some("check.sh".into()),
            changed: true,
            key: "formatter Stop * sh check.sh".into(),
            when: "at the end".into(),
            fingerprint: "new".into(),
        };
        events
            .send(AgentEvent::HookApproval { request, answer })
            .unwrap();
        assert!(response.await.unwrap());
        Ok(Outcome::Cancelled)
    };
    app.tasks.push(Task::start(
        "Check formatting",
        project.path().into(),
        None,
        run,
        &app.handle,
        &ctx,
    ));
    app.current = Some(0);
    wait_for(&mut h, "hook approval", |h| {
        h.query_by_label("Read script").is_some()
    });
    h.get_by_label("Read script").click();
    frames(&mut h, 3);
    assert!(h.state().tasks[0].waiting());
    assert!(!h.state().plugins.file.as_ref().unwrap().editable);
    h.get_by_label("Close").click();
    frames(&mut h, 3);
    let script = h.get_by_label("Read script").rect();
    let allow = h.get_by_label("Allow hook").rect();
    assert!(allow.top() - script.bottom() >= 12.0);
    let picker = h.get_by_label("Chat plugins").rect();
    let attach = h.get_by_label("Attach files").rect();
    assert!(
        !picker.intersects(attach),
        "plugin picker overlaps attachments"
    );
    picture(&mut h, "plugin-hook-approval");
    theme::choose(&h.ctx, theme::Choice::Light);
    frames(&mut h, 3);
    picture(&mut h, "plugin-hook-light");
    h.get_by_label("Allow hook").click();
    wait_for(&mut h, "hook answer", |h| !h.state().tasks[0].running());
    let json = serde_json::to_string(&h.state().prefs).unwrap();
    let restored: crate::app::Prefs = serde_json::from_str(&json).unwrap();
    assert_eq!(
        restored.plugins.choices["formatter Stop * sh check.sh"],
        Choice::Allowed("new".into())
    );
}
