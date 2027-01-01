use super::*;
use crate::app::Mode;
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
    // Below the list of servers to add.
    h.get_by_label("Back to chat").scroll_to_me();
    frames(&mut h, 3);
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
    h.get_by_role_and_label(button, "rust-teacher")
        .scroll_to_me();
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
            wants: Default::default(),
            given: Vec::new(),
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

#[test]
fn a_tool_server_is_added_by_pasting_and_can_be_tried() {
    anvil_agent::keys::keep_in_memory();
    let fake = anvil_mcp::testing::FakeServer::new(anvil_mcp::testing::two_tools(), |_, _| {
        Ok(String::new())
    });
    let address = fake.start().unwrap();
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(Store::at(home.path())));
    h.state_mut().show_plugins();
    frames(&mut h, 3);
    h.get_by_label("Add plugin").click();
    frames(&mut h, 3);
    h.get_by_label("Connect a tool server…").click();
    frames(&mut h, 3);

    // What can't be used says so, and can't be added.
    let field = |h: &mut egui_kittest::Harness<'_, App>, text: &str| {
        let Some(Dialog::Connect { given, .. }) = &mut h.state_mut().plugins.dialog else {
            panic!("the form is open");
        };
        *given = text.into();
        frames(h, 3);
    };
    field(&mut h, r#"{"mcpServers": {}}"#);
    h.get_by_label_contains("there's no server in it");
    field(
        &mut h,
        "claude mcp add time --env API_KEY=secret -- uvx mcp-server-time",
    );
    h.get_by_label_contains("outside the sandbox");
    h.get_by_label("uvx mcp-server-time");
    h.get_by_label("It gets API_KEY");
    // The key isn't kept in the plugin's files.
    h.get_by_label_contains("not the plugin's files: API_KEY.");
    picture(&mut h, "tool-server-form");

    // One server: on to the same steps as a suggested one, its key filled in.
    let pasted = format!(
        r#"{{"mcpServers": {{"clock": {{"url": "{address}",
            "headers": {{"Authorization": "Bearer s3cret"}}}}}}}}"#
    );
    field(&mut h, &pasted);
    h.get_by_label("Next").click();
    frames(&mut h, 3);
    let Some(Dialog::Setup(setup)) = &h.state().plugins.dialog else {
        panic!("the setup is open");
    };
    assert_eq!(setup.keys["TOKEN"], "s3cret");
    h.get_by_label("Set up clock");
    h.get_by_label("Nothing to install: it runs on the web.");
    h.get_by_label("From what you pasted.");
    h.get_by_label("Keep it running between messages").click();
    frames(&mut h, 3);
    picture(&mut h, "tool-server-pasted-setup");
    h.get_by_label("Add").click();
    wait_for(&mut h, "added server", |h| h.state().enabled("clock"));
    assert!(Store::at(home.path()).list()[0].servers[0].keep);
    let file = fs::read_to_string(Store::at(home.path()).list()[0].dir.join(".mcp.json")).unwrap();
    assert!(
        file.contains("Bearer ${TOKEN}") && !file.contains("s3cret"),
        "{file}"
    );
    assert_eq!(
        anvil_agent::keys::get("clock", "TOKEN").as_deref(),
        Some("s3cret")
    );
    // You saw what it is: that's a yes, for this address.
    h.get_by_label("Allowed");
    assert!(!h.state().needs_approval(&h.state().plugins.installed[0]));
    h.get_by_label("Try it").click();
    wait_for(&mut h, "answer", |h| h.state().plugins.tried.is_some());
    h.get_by_label("It works.");
    // It started with the key from the key store.
    let sent = fake.asked().into_iter().flat_map(|asked| asked.headers);
    let sent: Vec<String> = sent.map(|line| line.to_lowercase()).collect();
    assert!(
        sent.contains(&"authorization: bearer s3cret".to_string()),
        "{sent:?}"
    );
    h.get_by_label_contains("2 of 2 tools on");
    // A tool you switch off is remembered, and isn't a change to approve.
    h.get_by_label("set alarm").click();
    frames(&mut h, 3);
    h.get_by_label_contains("1 of 2 tools on");
    let server = &Store::at(home.path()).list()[0].servers[0];
    assert_eq!(server.tools.len(), 2);
    assert_eq!(server.off, BTreeSet::from(["set_alarm".to_string()]));
    h.get_by_label("Allowed");
    // Kept running, as you chose; and not any more.
    h.get_by_label_contains("Stays up after a message");
    picture(&mut h, "tool-server-page");
    h.get_by_label("Keep clock running").click();
    frames(&mut h, 3);
    assert!(!Store::at(home.path()).list()[0].servers[0].keep);
    h.get_by_label("Starts with each message that uses it, and stops after.");
    h.get_by_label("Block").click();
    frames(&mut h, 3);
    h.get_by_label("Blocked");

    // Removing it takes your answers with it.
    let tools = &mut h.state_mut().prefs.plugins.tools;
    tools.insert("clock/clock/get_time 12".into());
    tools.insert("other/clock/get_time 12".into());
    h.state_mut().prefs.plugins.forget("clock");
    assert!(h.state().prefs.plugins.choices.is_empty());
    assert_eq!(h.state().prefs.plugins.tools.len(), 1);
}

/// Plays the browser: opens the page Anvil is waiting for, and says yes.
fn say_yes(h: &egui_kittest::Harness<'_, App>, page: &str) {
    let seen = anvil_mcp::testing::browse(page);
    let seen = h.state().handle.block_on(seen).unwrap();
    assert!(seen.contains("You're signed in"), "{seen}");
}

#[test]
fn you_sign_in_to_a_service_through_your_browser() {
    use anvil_mcp::testing::{Accounts, FakeServer, two_tools};

    anvil_agent::keys::keep_in_memory();
    let accounts = Accounts::default();
    let fake = FakeServer::new(two_tools(), |_, _| Ok(String::new())).behind(&accounts);
    let address = fake.start().unwrap();
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(store.clone()));
    h.state_mut().show_plugins();
    let entry: catalog::Entry = serde_json::from_value(serde_json::json!({
        "id": "tasks",
        "name": "Tasks",
        "about": "Your to-do lists.",
        "example": "What's due today?",
        "page": "https://a.example",
        "server": {"url": address},
    }))
    .unwrap();
    h.state_mut().plugins.catalog = Arc::new(vec![entry]);
    frames(&mut h, 3);

    // While you set it up: trying it says you have to sign in.
    h.get_by_label("Set up Tasks").click();
    frames(&mut h, 3);
    fn setup<'a>(h: &'a egui_kittest::Harness<'_, App>) -> &'a Setup {
        let Some(Dialog::Setup(setup)) = &h.state().plugins.dialog else {
            panic!("the setup is open");
        };
        setup
    }
    h.get_by_label("Try it").click();
    wait_for(&mut h, "an answer", |h| setup(h).tried.is_some());
    h.get_by_label("It wants you to sign in. Then its tools show here.");
    picture(&mut h, "sign-in-setup");
    // You can change your mind.
    h.get_by_label("Sign in with your browser").click();
    wait_for(&mut h, "its page", |h| setup(h).sign_in.page().is_some());
    h.get_by_label_contains("Finish signing in at 127.0.0.1");
    picture(&mut h, "sign-in-waiting");
    h.get_by_label("Cancel sign-in").click();
    frames(&mut h, 3);
    h.get_by_label("Sign in with your browser").click();
    wait_for(&mut h, "its page", |h| setup(h).sign_in.page().is_some());
    let page = setup(&h).sign_in.page().unwrap().to_string();
    say_yes(&h, &page);
    // Tried again by itself.
    wait_for(&mut h, "its tools", |h| {
        matches!(setup(h).tried, Some(Ok(_)))
    });
    h.get_by_label("It works: 2 tools.");
    h.get_by_label("Add").click();
    wait_for(&mut h, "the server added", |h| h.state().enabled("tasks"));

    // Added, and still signed in.
    assert!(store.list()[0].servers[0].signed_in);
    h.get_by_label("You're signed in.");
    h.get_by_label("Try it").click();
    wait_for(&mut h, "answer", |h| h.state().plugins.tried.is_some());
    h.get_by_label("It works.");
    picture(&mut h, "sign-in-page");

    // The service ended it: its page says so, and you sign in again there.
    accounts.end_all();
    h.get_by_label("Try it").click();
    wait_for(&mut h, "answer", |h| {
        matches!(h.state().plugins.tried, Some((_, Err(_))))
    });
    h.get_by_label("Your sign-in has ended. Sign in again.");
    h.get_by_label("Sign in with your browser").click();
    let page = |h: &egui_kittest::Harness<'_, App>| {
        let signing_in = h.state().plugins.signing_in.as_ref();
        signing_in.and_then(|(_, now)| now.page().map(str::to_string))
    };
    wait_for(&mut h, "its page", |h| page(h).is_some());
    let address = page(&h).unwrap();
    say_yes(&h, &address);
    wait_for(&mut h, "its tools", |h| {
        matches!(h.state().plugins.tried, Some((_, Ok(_))))
    });
    h.get_by_label("It works.");

    h.get_by_label("Sign out").click();
    frames(&mut h, 3);
    assert!(!store.list()[0].servers[0].signed_in);
    assert_eq!(anvil_agent::keys::sign_in("tasks", "tasks").load(), None);
    h.get_by_label("Sign in with your browser");
}

#[test]
fn a_service_that_only_takes_apps_it_knows_asks_for_a_client_id() {
    use anvil_mcp::testing::{Accounts, FakeServer, two_tools};

    anvil_agent::keys::keep_in_memory();
    let accounts = Accounts::default().only("my-app", "my-secret");
    let fake = FakeServer::new(two_tools(), |_, _| Ok(String::new())).behind(&accounts);
    let words = [fake.start().unwrap()];
    let spec = ServerSpec::typed("office", &words).unwrap();
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    store.connect("office", &[spec]).unwrap();
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(store));
    h.state_mut().show_plugins();
    h.state_mut().plugins.selected = Some("office".into());
    frames(&mut h, 3);
    h.get_by_label("Sign in with your browser").click();
    let failed = |h: &egui_kittest::Harness<'_, App>| {
        let signing_in = h.state().plugins.signing_in.as_ref();
        signing_in.is_some_and(|(_, now)| now.failed.is_some())
    };
    wait_for(&mut h, "what it needs", failed);
    h.get_by_label_contains("only takes apps that are registered");
    h.get_by_label("http://localhost:47813/callback");
    picture(&mut h, "sign-in-client-id");
    // Not without the ID.
    h.get_by_label("Sign in with your browser").click();
    frames(&mut h, 3);
    let (_, now) = h.state_mut().plugins.signing_in.as_mut().unwrap();
    assert!(now.page().is_none() && now.failed.is_some());
    (now.id, now.secret) = ("my-app".into(), "my-secret".into());
    frames(&mut h, 3);
    h.get_by_label("Sign in with your browser").click();
    let page = |h: &egui_kittest::Harness<'_, App>| {
        let signing_in = h.state().plugins.signing_in.as_ref();
        signing_in.and_then(|(_, now)| now.page().map(str::to_string))
    };
    wait_for(&mut h, "its page", |h| page(h).is_some());
    let address = page(&h).unwrap();
    say_yes(&h, &address);
    wait_for(&mut h, "its tools", |h| h.state().plugins.tried.is_some());
    h.get_by_label("It works.");
    h.get_by_label("You're signed in.");
}

#[test]
fn a_server_from_the_list_is_set_up_step_by_step() {
    anvil_agent::keys::keep_in_memory();
    let fake = anvil_mcp::testing::FakeServer::new(anvil_mcp::testing::two_tools(), |_, _| {
        Ok(String::new())
    });
    let address = fake.start().unwrap();
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(store.clone()));
    h.state_mut().show_plugins();
    frames(&mut h, 3);

    // The list that comes with Anvil is on the page, with what each needs.
    h.get_by_label("SUGGESTED TOOL SERVERS");
    h.get_by_label_contains("Needs uv");
    h.get_by_label("Set up Time").click();
    wait_for(
        &mut h,
        "the look for uvx",
        |h| matches!(&h.state().plugins.dialog, Some(Dialog::Setup(s)) if s.found.is_some()),
    );
    // As if it isn't installed: it says how to get it.
    let Some(Dialog::Setup(setup)) = &mut h.state_mut().plugins.dialog else {
        panic!("the setup is open");
    };
    setup.found = Some(false);
    frames(&mut h, 3);
    h.get_by_label("uvx isn't installed. It comes with uv.");
    h.get_by_label("Check again");
    h.get_by_label("Install uv first.");
    picture(&mut h, "tool-server-setup-missing");
    h.get_by_label("Cancel").click();
    frames(&mut h, 3);
    assert!(h.state().plugins.dialog.is_none());

    // One on the web, with a key.
    let entry: catalog::Entry = serde_json::from_value(serde_json::json!({
        "id": "docs",
        "name": "Docs",
        "about": "Answers from the docs.",
        "keys": [{"name": "DOCS_TOKEN", "label": "Token", "how": "Copy it.",
                  "link": "https://a.example/keys"}],
        "example": "What's new in the docs?",
        "page": "https://a.example",
        "server": {"url": address, "headers": {"Authorization": "Bearer ${DOCS_TOKEN}"}},
    }))
    .unwrap();
    h.state_mut().plugins.catalog = Arc::new(vec![entry]);
    frames(&mut h, 3);
    h.get_by_label("Set up Docs").click();
    frames(&mut h, 3);
    h.get_by_label("Nothing to install: it runs on the web.");
    h.get_by_label("It needs its token.");
    // Without its key, it can't be added yet.
    h.get_by_label("Add").click();
    frames(&mut h, 3);
    assert!(h.state().plugins.job.is_none() && h.state().plugins.dialog.is_some());
    let Some(Dialog::Setup(setup)) = &mut h.state_mut().plugins.dialog else {
        panic!("the setup is open");
    };
    setup.keys.insert("DOCS_TOKEN".into(), "secret-1".into());
    frames(&mut h, 3);
    assert!(h.query_by_label("It needs its token.").is_none());
    h.get_by_label("Try it").click();
    wait_for(
        &mut h,
        "its tools",
        |h| matches!(&h.state().plugins.dialog, Some(Dialog::Setup(s)) if s.tried.is_some()),
    );
    h.get_by_label("It works: 2 tools.");
    h.get_by_label("set alarm").scroll_to_me();
    // Until it has scrolled there: a click lands where it is on screen.
    frames(&mut h, 30);
    h.get_by_label("set alarm").click();
    frames(&mut h, 2);
    // Without a model, only what it takes.
    h.get_by_label_contains("tokens of every message.");
    let sent = fake.asked().into_iter().flat_map(|asked| asked.headers);
    let sent: Vec<String> = sent.map(|line| line.to_lowercase()).collect();
    assert!(sent.contains(&"authorization: bearer secret-1".to_string()));
    h.get_by_label("In every project").scroll_to_me();
    frames(&mut h, 2);
    h.get_by_label("In every project").click();
    frames(&mut h, 2);
    picture(&mut h, "tool-server-setup");
    h.get_by_label("Add").click();
    wait_for(&mut h, "the server added", |h| h.state().enabled("docs"));

    // On everywhere, already allowed, and its key isn't in its files.
    assert!(h.state().prefs.plugins.everywhere.contains("docs"));
    assert!(!h.state().needs_approval(&h.state().plugins.installed[0]));
    assert_eq!(store.list()[0].description, "Answers from the docs.");
    let server = &store.list()[0].servers[0];
    assert_eq!(server.tools.len(), 2);
    assert_eq!(server.off, BTreeSet::from(["set_alarm".to_string()]));
    let file = fs::read_to_string(store.list()[0].dir.join(".mcp.json")).unwrap();
    assert!(!file.contains("secret-1"), "{file}");
    assert_eq!(
        anvil_agent::keys::get("docs", "DOCS_TOKEN").as_deref(),
        Some("secret-1")
    );
    let other = tempfile::tempdir().unwrap();
    assert!(h.state().prefs.plugins.on_in(other.path()).contains("docs"));
    h.get_by_label("Added docs. Its tools work in Ask, Agent and Auto.");
    picture(&mut h, "tool-server-added");

    // What to ask it goes to the message box.
    h.state_mut().prefs.mode = Mode::Chat;
    h.get_by_label("Try it in a chat").click();
    frames(&mut h, 3);
    assert_eq!(h.state().composer, "What's new in the docs?");
    assert_eq!(h.state().prefs.mode, Mode::Agent);
    assert!(!h.state().plugins.open);

    // Off everywhere: off here too, until you switch it on here.
    h.state_mut().show_plugins();
    h.state_mut().plugins.selected = Some("docs".into());
    frames(&mut h, 3);
    h.get_by_label("In every project").click();
    frames(&mut h, 3);
    assert!(!h.state().enabled("docs"));
    h.state_mut().prefs.plugins.forget("docs");
    assert!(h.state().prefs.plugins.everywhere.is_empty());
}

#[test]
fn the_tools_that_are_on_are_measured_against_the_model() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let servers = servers_in("https://tools.example/mcp").unwrap();
    let plugin = store.connect("many", &servers).unwrap();
    let server = plugin.servers[0].spec.name.clone();
    let tools: Vec<ToolInfo> = (1..=30)
        .map(|n| ToolInfo {
            name: format!("tool_{n}"),
            title: format!("Tool {n}"),
            description: format!("Does thing {n}."),
            tokens: 100,
        })
        .collect();
    store.saw_tools("many", &server, &tools).unwrap();

    let mut h = crate::app::ui_tests::demo_with_config(project.path());
    h.state_mut().prefs.profile = Some("gpt-oss-20b".into());
    let model = h
        .state()
        .tool_model()
        .expect("the sample config has a model");
    assert_eq!(model.room.tools, Some(25), "{}", model.name);
    h.state_mut().plugins = Manager::new(Some(Store::at(home.path())));
    let on = &mut h.state_mut().prefs.plugins.enabled;
    on.entry(project.path().to_path_buf())
        .or_default()
        .insert("many".into());
    h.state_mut().show_plugins();
    frames(&mut h, 3);
    // Thirty is more than a model of 20B handles well.
    let room = model.room.tokens;
    h.get_by_label_contains(&format!("30 tools on, about 3000 of the {room} tokens"));
    h.get_by_label_contains("handles about 25 tools well");
    // The suggested ones would fit by themselves, not with all thirty.
    let badges =
        |h: &egui_kittest::Harness<'_, App>, text: &str| h.query_all_by_label(text).count();
    assert!(badges(&h, "Fits with fewer tools on") > 0);
    assert_eq!(badges(&h, "Fits this model"), 0);
    picture(&mut h, "tool-meter");

    h.state_mut().plugins.selected = Some("many".into());
    frames(&mut h, 3);
    h.get_by_label_contains("30 of 30 tools on");
    h.get_by_label("All off").click();
    frames(&mut h, 3);
    h.get_by_label_contains("0 of 30 tools on");
    h.get_by_label("Tool 1").click();
    frames(&mut h, 3);
    h.get_by_label_contains("1 of 30 tools on, about 100 tokens");
    assert_eq!(store.list()[0].servers[0].off.len(), 29);

    h.state_mut().plugins.selected = None;
    frames(&mut h, 3);
    h.get_by_label_contains("1 tool on, about 100 of the");
    assert!(h.query_by_label_contains("handles about").is_none());
    assert!(badges(&h, "Fits this model") > 0);
    assert_eq!(badges(&h, "Fits with fewer tools on"), 0);
}

#[test]
fn servers_from_the_mcp_registry_are_found_and_set_up() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(Store::at(home.path())));
    h.state_mut().show_plugins();
    frames(&mut h, 3);
    // Nothing goes to the registry until you ask, and it says what goes.
    h.get_by_label("MORE FROM THE MCP REGISTRY");
    h.get_by_label_contains("Type what you're looking for in Search plugins");
    h.state_mut().plugins.search = "brave".into();
    frames(&mut h, 3);
    h.get_by_label("Search the MCP Registry for “brave”");
    h.get_by_label("Sends “brave” to registry.modelcontextprotocol.io, nothing else.");
    assert!(h.state().plugins.registry.text.is_empty());

    // What it found, as if it answered.
    let server = serde_json::json!({
        "name": "io.github.brave/brave-search-mcp-server",
        "description": "Web results from Brave's own index.",
        "repository": {"url": "https://github.com/brave/brave-search-mcp-server"},
        "packages": [{
            "registryType": "npm",
            "identifier": "@brave/brave-search-mcp-server",
            "version": "2.2.0",
            "transport": {"type": "stdio"},
            "environmentVariables": [{"name": "BRAVE_API_KEY", "isRequired": true,
                                      "isSecret": true, "description": "Your key."}],
        }],
    });
    let listed = anvil_agent::registry::listed(&server).unwrap();
    let search = &mut h.state_mut().plugins.registry;
    search.text = "brave".into();
    search.found = anvil_agent::registry::Found {
        listed: vec![listed],
        cannot: 2,
        next: Some("io.github.brave/brave-search-mcp-server:2.2.0".into()),
    };
    frames(&mut h, 3);
    h.get_by_label("For “brave”");
    h.get_by_label("By github.com/brave");
    h.get_by_label_contains("It found 2 more servers Anvil can't set up yet");
    h.get_by_label("More results");
    assert!(
        h.query_by_label("Search the MCP Registry for “brave”")
            .is_none()
    );
    picture(&mut h, "registry-results");

    h.get_by_label("Set up brave-search-mcp-server")
        .scroll_to_me();
    frames(&mut h, 30);
    h.get_by_label("Set up brave-search-mcp-server").click();
    // Until the look for npx answers, that's all it says it needs; on a Mac it
    // asks a login shell, which can take longer than a few frames.
    wait_for(
        &mut h,
        "the look for npx",
        |h| matches!(&h.state().plugins.dialog, Some(Dialog::Setup(s)) if s.found.is_some()),
    );
    // As if Node.js is installed, so that the key is what it still needs.
    let Some(Dialog::Setup(setup)) = &mut h.state_mut().plugins.dialog else {
        panic!("the setup is open");
    };
    setup.found = Some(true);
    frames(&mut h, 3);
    h.get_by_label_contains("Published by github.com/brave in the MCP Registry");
    h.get_by_label("It needs its BRAVE_API_KEY.");
    picture(&mut h, "registry-setup");
}

#[test]
fn a_plugins_tool_asks_until_you_say_always() {
    use anvil_agent::{ServerNews, Wants};
    use anvil_tools::{ExtraCall, ToolCall, ToolOutput, WebCall};

    let project = tempfile::tempdir().unwrap();
    let mut h = crate::app::ui_tests::demo_at_scale(project.path(), 1.5);
    let ctx = h.ctx.clone();
    let run = |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        let (answer, response) = oneshot::channel();
        let request = HookRequest {
            plugin: "github".into(),
            command: "npx -y github-server".into(),
            script: None,
            changed: false,
            key: "github server github npx -y github-server".into(),
            when: "when a task starts".into(),
            fingerprint: "1".into(),
            wants: Wants::Server,
            given: vec!["GITHUB_TOKEN".into()],
        };
        send(AgentEvent::HookApproval { request, answer });
        assert!(response.await.unwrap());
        let server = || "github".to_string();
        send(AgentEvent::Server(ServerNews::Starting {
            server: server(),
        }));
        let tools = vec!["Create issue".into(), "List issues".into()];
        send(AgentEvent::Server(ServerNews::Ready {
            server: server(),
            tools,
        }));
        let arguments = serde_json::json!({
            "title": "Window flickers",
            "body": "Since yesterday the window flickers when it's resized.\nSteps: …",
        });
        let call = ToolCall::Extra(ExtraCall {
            name: "github__create_issue".into(),
            plugin: "github".into(),
            title: "Create issue".into(),
            arguments: arguments.as_object().unwrap().clone(),
            key: "github/github/create_issue 12ab".into(),
        });
        let page = ToolCall::Web(WebCall::WebRead {
            url: "https://example.com/flicker?from=anvil".into(),
            start: None,
        });
        let search = ToolCall::Web(WebCall::WebSearch {
            query: "egui window flickers on resize".into(),
        });
        let step = |number, call: &ToolCall| AgentEvent::Step {
            number,
            action: anvil_agent::Action::Tool(call.clone()),
        };
        let result = |call: &ToolCall, summary: &str| AgentEvent::ToolResult {
            call: call.clone(),
            result: Ok(ToolOutput {
                summary: summary.into(),
                text: "1. A page".into(),
                exit_code: None,
            }),
        };
        send(step(1, &search));
        send(result(&search, "Found 6 pages"));
        // The tool twice, then the page.
        for (number, call) in [(2, &call), (3, &call), (4, &page)] {
            send(step(number, call));
            let (answer, response) = oneshot::channel();
            let call = call.clone();
            send(AgentEvent::ApprovalNeeded {
                call: call.clone(),
                answer,
            });
            assert!(response.await.unwrap());
            send(result(&call, "Read 900 characters of example.com"));
        }
        Ok(Outcome::Finished {
            summary: String::new(),
        })
    };
    let app = h.state_mut();
    app.tasks.push(Task::start(
        "Report the flicker",
        project.path().into(),
        None,
        run,
        &app.handle,
        &ctx,
    ));
    app.current = Some(0);
    wait_for(&mut h, "server approval", |h| {
        h.query_by_label("Allow github to start this program?")
            .is_some()
    });
    h.get_by_label("It gets GITHUB_TOKEN");
    picture(&mut h, "tool-server-approval");
    h.get_by_label("Allow program").click();
    wait_for(&mut h, "tool approval", |h| {
        h.query_by_label("Use Create issue from github?").is_some()
    });
    // All of it is there to read.
    h.get_by_label_contains("flickers when it's resized.\nSteps: …");
    picture(&mut h, "plugin-tool-approval");
    h.get_by_label("Always allow this tool").click();
    // The second call doesn't ask.
    wait_for(&mut h, "page approval", |h| {
        h.query_by_label("Open this page?").is_some()
    });
    h.get_by_label("Allowed: you said always for this tool.");
    h.get_by_label("https://example.com/flicker?from=anvil");
    assert!(h.query_by_label("Always allow this tool").is_none());
    picture(&mut h, "web-page-approval");
    h.get_by_label("Allow once").click();
    wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
    picture(&mut h, "plugin-tools-done");

    // It's kept, and Settings can take it back.
    let json = serde_json::to_string(&h.state().prefs).unwrap();
    let restored: crate::app::Prefs = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.plugins.tools.len(), 1);
    h.state_mut().settings_open = true;
    frames(&mut h, 3);
    h.get_by_label("Ask about this tool again").scroll_to_me();
    frames(&mut h, 3);
    h.get_by_label("Ask about this tool again").click();
    frames(&mut h, 3);
    assert!(h.state().prefs.plugins.tools.is_empty());
}

/// The model writes a plugin: you see all of it, and it's on once you agree.
#[test]
fn a_plugin_the_model_wrote_is_shown_added_and_switched_on() {
    use anvil_tools::{PluginCall, ToolCall, ToolOutput};

    for (button, added) in [("Add plugin", true), ("Deny", false)] {
        let project = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = Store::at(home.path());
        let mut h = demo(project.path());
        h.state_mut().plugins = Manager::new(Some(store.clone()));
        // "Always allow" has nothing to say about this one.
        let always = "add_plugin japanese-tutor";
        h.state_mut().prefs.always.push(always.into());
        let run = |events: anvil_agent::Events, _| async move {
            let send = |event| events.send(event).unwrap();
            let (name, description) = ("japanese-tutor", "Teaches Japanese, a few words a day.");
            let instructions = "# Japanese tutor\n\n1. Ask what the user knows already.\n2. Teach \
                                five words, each with an example.\n3. Quiz them on yesterday's \
                                words.\n\nKeep it short, and never use romaji after week one.";
            let call = ToolCall::Plugin(PluginCall::AddPlugin {
                name: name.into(),
                description: description.into(),
                instructions: instructions.into(),
            });
            let action = anvil_agent::Action::Tool(call.clone());
            send(AgentEvent::Step { number: 1, action });
            let (answer, response) = oneshot::channel();
            let asked = call.clone();
            send(AgentEvent::ApprovalNeeded {
                call: asked,
                answer,
            });
            if response.await.unwrap() {
                store.add(name, description, instructions).unwrap();
                let result = Ok(ToolOutput {
                    summary: format!("Added plugin {name}"),
                    text: "It's in.".into(),
                    exit_code: None,
                });
                send(AgentEvent::ToolResult { call, result });
            }
            Ok(Outcome::Cancelled)
        };
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let folder = project.path().to_path_buf();
        let task = Task::start("Teach yourself", folder, None, run, &app.handle, &ctx);
        app.tasks.push(task);
        app.current = Some(0);
        wait_for(&mut h, "the question", |h| {
            h.query_by_label(button).is_some()
        });
        frames(&mut h, 3);
        h.get_by_label("Add the plugin japanese-tutor to Anvil?");
        h.get_by_label("Teaches Japanese, a few words a day.");
        h.get_by_label_contains("never use romaji");
        picture(&mut h, "plugin-from-the-model");
        h.get_by_label(button).click();
        wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
        frames(&mut h, 3);
        picture(&mut h, &format!("plugin-from-the-model-{added}"));
        assert_eq!(h.state().enabled("japanese-tutor"), added);
        assert_eq!(h.state().plugins.installed.len(), usize::from(added));
    }
}

/// The model changes a plugin that's there: you see what's different, and the
/// Plugins page has it once you agree.
#[test]
fn a_change_the_model_wants_in_a_plugin_is_shown_as_what_differs() {
    use anvil_tools::{PluginCall, PluginChange, PluginPart, ToolCall, ToolOutput};

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let plugin = store.add("tutor", "Teaches.", "Teach five words.").unwrap();
    let mut h = demo(project.path());
    h.state_mut().plugins = Manager::new(Some(store));
    let run = move |events: anvil_agent::Events, _| async move {
        let send = |event| events.send(event).unwrap();
        let change = |what: &str, new, shown: &str| {
            ToolCall::Plugin(PluginCall::ChangePlugin {
                plugin: "tutor".into(),
                part: PluginPart::Command,
                name: "x".into(),
                description: String::new(),
                text: String::new(),
                change: PluginChange {
                    what: what.into(),
                    new,
                    shown: shown.into(),
                },
            })
        };
        let differs = " Teaches.\n \n-Teach five words.\n+Teach two words, then quiz them.";
        for call in [
            change("the skill tutor", false, differs),
            change(
                "the command /quiz",
                true,
                "Quizzes you.\n\nQuiz me on $ARGUMENTS.",
            ),
        ] {
            let action = anvil_agent::Action::Tool(call.clone());
            send(AgentEvent::Step { number: 1, action });
            let (answer, response) = oneshot::channel();
            let asked = call.clone();
            send(AgentEvent::ApprovalNeeded {
                call: asked,
                answer,
            });
            assert!(response.await.unwrap());
            let dir = plugin.dir.join("commands");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("quiz.md"), "Quiz me.").unwrap();
            let result = Ok(ToolOutput {
                summary: "Changed the skill tutor in tutor".into(),
                text: "It's in.".into(),
                exit_code: None,
            });
            send(AgentEvent::ToolResult { call, result });
        }
        Ok(Outcome::Cancelled)
    };
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let folder = project.path().to_path_buf();
    let task = Task::start("Shorten it", folder, None, run, &app.handle, &ctx);
    app.tasks.push(task);
    app.current = Some(0);
    for (button, title, text) in [
        (
            "Change it",
            "Change the skill tutor in tutor?",
            "+Teach two words",
        ),
        (
            "Add it",
            "Add the command /quiz to tutor?",
            "Quiz me on $ARGUMENTS",
        ),
    ] {
        wait_for(&mut h, "the question", |h| {
            h.query_by_label(button).is_some()
        });
        frames(&mut h, 3);
        h.get_by_label(title);
        h.get_by_label_contains(text);
        picture(&mut h, &format!("plugin-part-{}", &button[..3]));
        h.get_by_label(button).click();
    }
    wait_for(&mut h, "the end", |h| !h.state().tasks[0].running());
    frames(&mut h, 3);
    picture(&mut h, "plugin-part-done");
    // Read again, but not switched on: that's yours to say.
    assert_eq!(h.state().plugins.installed[0].commands.len(), 1);
    assert!(!h.state().enabled("tutor"));
}
