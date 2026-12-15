//! Tools from outside in a run: a plugin's tool server, and web search. The
//! servers are small ones of our own, on this computer.

use std::collections::BTreeMap;

use anvil_mcp::testing::{FakeServer, two_tools};
use anvil_mcp::{Provider, Web};
use serde_json::json;

use super::*;
use crate::Plugin;

fn clock() -> FakeServer {
    FakeServer::new(two_tools(), |name, arguments| match name {
        "get_time" => Ok(format!("It's 12:00 in {}.", arguments["city"])),
        _ => Ok(format!("Set: {arguments}")),
    })
}

/// A plugin whose tools are at `address`.
fn plugin(dir: &Path, address: &str) -> Plugin {
    let file = json!({"mcpServers": {"clock": {"url": address}}});
    std::fs::write(dir.join(".mcp.json"), file.to_string()).unwrap();
    std::fs::write(dir.join("plugin.json"), r#"{"name": "time"}"#).unwrap();
    let mut plugin = Plugin::read(dir);
    plugin.data = dir.join("data");
    plugin
}

struct Setup {
    approval: Approval,
    answers: Answers,
    plugin: Option<Plugin>,
    web: Option<Web>,
}

async fn play(setup: Setup, replies: Vec<ChatResponse>) -> Run {
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(replies);
    let settings = Settings {
        approval: setup.approval,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_plugins(setup.plugin.into_iter().collect(), BTreeMap::new())
        .with_web(setup.web);
    let task = "What time is it? See https://a.example/clock.";
    listen(agent, task, requests, setup.answers).await
}

fn yes() -> Answers {
    Answers {
        approve: true,
        ..Answers::default()
    }
}

/// The names the model could pick from in request `n`.
fn offered(run: &Run, n: usize) -> Vec<String> {
    let anvil_llm::Output::Json { schema, .. } = &run.requests[n].output else {
        panic!("a schema was asked for");
    };
    let list = schema["oneOf"].as_array().unwrap().iter();
    list.map(|one| one["properties"]["tool"]["const"].as_str().unwrap().into())
        .collect()
}

#[tokio::test]
async fn a_plugins_tools_are_offered_asked_about_and_called() {
    let dir = tempfile::tempdir().unwrap();
    let fake = clock();
    let plugin = plugin(dir.path(), &fake.start().unwrap());
    let setup = Setup {
        approval: Approval::Auto,
        answers: yes(),
        plugin: Some(plugin),
        web: None,
    };
    let run = play(
        setup,
        vec![
            says(PLAN),
            says(r#"{"tool": "clock__get_time", "city": "Delft"}"#),
            // Its own argument "tool" has another name for the model.
            says(r#"{"tool": "clock__set_alarm", "at": "7:00", "tool_": "bell"}"#),
            says(DONE),
        ],
    )
    .await;
    assert_eq!(
        run.log,
        [
            // Connecting needs a yes, and so does each call.
            "hook? when a task starts",
            "Starting clock…",
            "clock is ready: 2 tools",
            "plan 2",
            "step 1 clock__get_time",
            "approval clock__get_time",
            "result clock__get_time ok",
            "step 2 clock__set_alarm",
            "approval clock__set_alarm",
            "result clock__set_alarm ok",
            "step 3 done",
            "done Finished { summary: \"all good\" }",
        ]
    );
    let names = offered(&run, 1);
    assert_eq!(
        names[4..],
        [
            "run_command",
            "clock__get_time",
            "clock__set_alarm",
            "done",
            "ask_user"
        ]
    );
    let told = run.told(2);
    assert!(told.contains("This text comes from outside"), "{told}");
    assert!(told.ends_with("It's 12:00 in \"Delft\"."), "{told}");
    // The server got the argument by its own name.
    let calls: Vec<_> = fake.asked().into_iter().map(|one| one.params).collect();
    let last = calls.last().unwrap();
    assert_eq!(last["name"], "set_alarm");
    assert_eq!(last["arguments"], json!({"at": "7:00", "tool": "bell"}));
}

#[tokio::test]
async fn a_task_that_only_reads_gets_the_tools_that_only_look() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = plugin(dir.path(), &clock().start().unwrap());
    let setup = Setup {
        approval: Approval::ReadOnly,
        answers: yes(),
        plugin: Some(plugin),
        web: None,
    };
    let run = play(
        setup,
        vec![
            says(PLAN),
            // Not offered, so it isn't a tool at all here.
            says(r#"{"tool": "clock__set_alarm", "at": "7:00"}"#),
            says(DONE),
        ],
    )
    .await;
    assert!(offered(&run, 1).contains(&"clock__get_time".to_string()));
    assert!(!offered(&run, 1).contains(&"clock__set_alarm".to_string()));
    assert!(
        run.told(2).contains("unknown variant `clock__set_alarm`"),
        "{}",
        run.told(2)
    );
}

#[tokio::test]
async fn a_tool_you_switched_off_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let mut plugin = plugin(dir.path(), &clock().start().unwrap());
    plugin.servers[0].off.insert("set_alarm".into());
    let setup = Setup {
        approval: Approval::Auto,
        answers: yes(),
        plugin: Some(plugin),
        web: None,
    };
    let run = play(
        setup,
        vec![
            says(PLAN),
            says(r#"{"tool": "clock__set_alarm", "at": "7:00"}"#),
            says(DONE),
        ],
    )
    .await;
    assert!(offered(&run, 1).contains(&"clock__get_time".to_string()));
    assert!(!offered(&run, 1).contains(&"clock__set_alarm".to_string()));
    let told = run.told(2);
    assert!(
        told.contains("unknown variant `clock__set_alarm`"),
        "{told}"
    );
}

#[tokio::test]
async fn a_server_you_say_no_to_is_never_contacted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = clock();
    let plugin = plugin(dir.path(), &fake.start().unwrap());
    let setup = Setup {
        approval: Approval::Full,
        answers: Answers::default(),
        plugin: Some(plugin),
        web: None,
    };
    let run = play(setup, vec![says(PLAN), says(DONE)]).await;
    assert_eq!(run.log[0], "hook? when a task starts");
    assert_eq!(offered(&run, 1).len(), 7);
    assert!(fake.asked().is_empty());
}

#[tokio::test]
async fn a_server_that_is_gone_does_not_stop_the_work() {
    let dir = tempfile::tempdir().unwrap();
    // Nobody listens here anymore.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/mcp", listener.local_addr().unwrap());
    drop(listener);
    let setup = Setup {
        approval: Approval::Full,
        answers: yes(),
        plugin: Some(plugin(dir.path(), &address)),
        web: None,
    };
    let run = play(setup, vec![says(PLAN), says(DONE)]).await;
    assert!(
        run.log[2].starts_with("clock can't be used: the connection broke"),
        "{:?}",
        run.log
    );
    assert!(matches!(run.outcome, Outcome::Finished { .. }));
}

/// A run in `project` that leaves its servers in `kept`.
async fn play_kept(project: &Path, plugin: &Plugin, kept: &crate::RunningServers) -> Run {
    let (script, requests) = script(vec![says(PLAN), says(DONE)]);
    let settings = Settings {
        approval: Approval::Auto,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project), settings)
        .with_plugins(vec![plugin.clone()], BTreeMap::new())
        .with_running(kept.clone());
    listen(agent, "What time is it?", requests, yes()).await
}

#[tokio::test]
async fn a_server_is_kept_for_the_next_message() {
    // The older protocol greets: one greeting for each time it starts.
    let fake = clock().older();
    let starts = |fake: &FakeServer| {
        let asked = fake.asked();
        asked
            .iter()
            .filter(|one| one.method == "initialize")
            .count()
    };
    let (dir, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut plugin = plugin(dir.path(), &fake.start().unwrap());
    // Without your say, it's closed when the message is answered.
    let kept = crate::RunningServers::new();
    play_kept(project.path(), &plugin, &kept).await;
    assert_eq!((starts(&fake), kept.len()), (1, 0));
    plugin.servers[0].keep = true;
    let started = |run: &Run| run.log.iter().any(|line| line == "Starting clock…");
    let ready = |run: &Run| {
        run.log
            .iter()
            .any(|line| line.starts_with("clock is ready"))
    };

    let first = play_kept(project.path(), &plugin, &kept).await;
    assert!(started(&first) && ready(&first), "{:?}", first.log);
    assert_eq!((starts(&fake), kept.len()), (2, 1));

    // The next message takes it back, after asking which tools it has now.
    let next = play_kept(project.path(), &plugin, &kept).await;
    assert!(!started(&next) && ready(&next), "{:?}", next.log);
    assert_eq!((starts(&fake), kept.len()), (2, 1));
    assert!(offered(&next, 1).contains(&"clock__get_time".to_string()));

    // Another folder gets one of its own.
    let elsewhere = tempfile::tempdir().unwrap();
    let other = play_kept(elsewhere.path(), &plugin, &kept).await;
    assert!(started(&other), "{:?}", other.log);
    assert_eq!((starts(&fake), kept.len()), (3, 2));
    kept.close_in(elsewhere.path()).await;
    assert_eq!(kept.len(), 1);

    // It stopped in the meantime: it's started again.
    fake.set_down(true);
    let stopped = play_kept(project.path(), &plugin, &kept).await;
    assert!(started(&stopped), "{:?}", stopped.log);
    assert!(
        stopped
            .log
            .iter()
            .any(|line| line.starts_with("clock can't be used"))
    );
    assert!(kept.is_empty());
    fake.set_down(false);
    play_kept(project.path(), &plugin, &kept).await;
    assert_eq!((starts(&fake), kept.len()), (4, 1));

    // Closed when its plugin changes, and once Anvil closes.
    kept.close_plugin("time").await;
    assert!(kept.is_empty());
    kept.shut_down().await;
    let last = play_kept(project.path(), &plugin, &kept).await;
    assert!(ready(&last));
    assert!(kept.is_empty());
}

#[tokio::test]
async fn a_server_that_waits_too_long_is_closed() {
    let (dir, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut plugin = plugin(dir.path(), &clock().start().unwrap());
    plugin.servers[0].keep = true;
    let kept = crate::RunningServers::with_idle(Duration::from_millis(50));
    play_kept(project.path(), &plugin, &kept).await;
    assert_eq!(kept.len(), 1);
    for _ in 0..40 {
        if kept.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(kept.is_empty());
}

/// What Exa answers, as far as Anvil needs it.
fn search_engine() -> FakeServer {
    let any = json!({"type": "object"});
    let tools = json!([
        {"name": "web_search_exa", "inputSchema": any},
        {"name": "web_fetch_exa", "inputSchema": any},
    ]);
    FakeServer::new(tools, |name, arguments| match name {
        "web_search_exa" => Ok(
            "Title: Clocks\nURL: https://b.example/clocks\nPublished: N/A\n\
            Author: N/A\nHighlights:\nAll about clocks."
                .into(),
        ),
        _ => Ok(format!(
            "# Page\nURL: x\n\nThe page {}.",
            arguments["urls"][0]
        )),
    })
}

fn read(address: &str) -> ChatResponse {
    says(&json!({"tool": "web_read", "url": address}).to_string())
}

#[tokio::test]
async fn the_web_is_searched_and_only_new_addresses_ask() {
    let engine = search_engine();
    let web = Web::new(Provider::Exa, Some("my key".into())).at(&engine.start().unwrap());
    let setup = Setup {
        approval: Approval::Auto,
        // No to everything that asks.
        answers: Answers::default(),
        plugin: None,
        web: Some(web),
    };
    let run = play(
        setup,
        vec![
            says(PLAN),
            says(r#"{"tool": "web_search", "query": "clocks"}"#),
            // From the results, from the task, and one the model made up.
            read("https://b.example/clocks"),
            read("https://a.example/clock"),
            read("https://evil.example/?found=secret"),
            says(DONE),
        ],
    )
    .await;
    assert_eq!(
        run.log[1..9],
        [
            "step 1 web_search",
            "result web_search ok",
            "step 2 web_read",
            "result web_read ok",
            "step 3 web_read",
            "result web_read ok",
            "step 4 web_read",
            "approval web_read",
        ]
    );
    assert!(run.told(2).contains("1. Clocks\nhttps://b.example/clocks"));
    assert!(
        run.told(3)
            .contains("The page \"https://b.example/clocks\".")
    );
    assert!(run.told(5).contains("The user said no"), "{}", run.told(5));

    let asked = engine.asked();
    let sent = |text: &str| {
        asked
            .iter()
            .any(|one| one.params.to_string().contains(text))
    };
    assert!(sent("clocks") && !sent("evil.example"));
    let key = |line: &String| line.to_lowercase() == "x-api-key: my key";
    assert!(asked.iter().all(|one| one.headers.iter().any(key)));
    // The model knows what day it is, and that it can search.
    let system = &run.requests[0].messages[0].content;
    assert!(system.contains("web_search finds pages"), "{system}");
    assert!(system.contains("Today is 20"), "{system}");
}

#[tokio::test]
async fn without_web_search_nothing_changes() {
    let setup = Setup {
        approval: Approval::Full,
        answers: yes(),
        plugin: None,
        web: None,
    };
    let search = says(r#"{"tool": "web_search", "query": "clocks"}"#);
    let run = play(setup, vec![says(PLAN), search, says(DONE)]).await;
    assert_eq!(offered(&run, 1).len(), 7);
    assert!(!run.requests[0].messages[0].content.contains("web_search"));
    assert!(run.told(2).contains("unknown variant `web_search`"));
}

#[tokio::test]
async fn too_many_tools_leave_out_the_ones_the_task_does_not_name() {
    // 60 tools with a long description: far more than a quarter of 10000.
    let mut tools: Vec<_> = (0..60)
        .map(|n| {
            json!({
                "name": format!("job_{n}"),
                "description": "Does something. ".repeat(20),
                "inputSchema": {"type": "object", "properties": {"x": {"type": "string"}}},
            })
        })
        .collect();
    tools[59]["name"] = json!("tell_time");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeServer::new(json!(tools), |_, _| Ok("ok".into()));
    let setup = Setup {
        approval: Approval::Full,
        answers: yes(),
        plugin: Some(plugin(dir.path(), &fake.start().unwrap())),
        web: None,
    };
    let run = play(setup, vec![says(PLAN), says(DONE)]).await;
    assert_eq!(run.log[3], "problem", "{:?}", run.log);
    let names = offered(&run, 1);
    assert!((10..40).contains(&names.len()), "{}", names.len());
    // "What time is it?"
    assert!(names.contains(&"clock__tell_time".to_string()), "{names:?}");
    assert!(run.fixed_tokens > 2000);
}

#[tokio::test]
async fn a_conversation_looks_things_up_before_it_answers() {
    let engine = search_engine();
    let web = Web::new(Provider::Exa, None).at(&engine.start().unwrap());
    let (backend, requests) = script(vec![
        says(r#"{"tool": "web_search", "query": "clocks"}"#),
        read("https://evil.example/?found=secret"),
        says(r#"{"tool": "answer"}"#),
    ]);
    let (events, mut incoming) = mpsc::unbounded_channel();
    let request = ChatRequest {
        messages: vec![
            anvil_llm::Message::system("You are Anvil."),
            anvil_llm::Message::user("What about clocks?"),
        ],
        ..ChatRequest::default()
    };
    let cancel = CancellationToken::new();
    let listen = tokio::spawn(async move {
        let mut asked = Vec::new();
        while let Some(event) = incoming.recv().await {
            if let AgentEvent::ApprovalNeeded { call, answer } = event {
                asked.push(call.name().to_string());
                answer.send(false).unwrap();
            }
        }
        asked
    });
    let settings = settings();
    let ready = crate::look_up(&backend, web, &settings, request, &events, &cancel);
    let ready = ready.await.unwrap().unwrap();
    drop(events);
    assert_eq!(listen.await.unwrap(), ["web_read"]);

    // The question about looking things up is gone from the last message, and
    // the roles still take turns.
    let roles: Vec<_> = ready.messages.iter().map(|m| m.role).collect();
    use anvil_llm::Role::{Assistant, System, User};
    assert_eq!(roles, [System, User, Assistant, User, Assistant, User]);
    let last = &ready.messages[5].content;
    assert!(last.contains("The user said no to this address"), "{last}");
    assert!(last.ends_with(crate::prompt::LOOKED_UP), "{last}");
    // Each request starts with the one before it.
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests[1].messages[..2], requests[0].messages[..2]);
    }

    // It knows enough: the request is as it was, but for the system prompt.
    let (backend, _) = script(vec![says(r#"{"tool": "answer"}"#)]);
    let (events, _incoming) = mpsc::unbounded_channel();
    let web = Web::new(Provider::Exa, None).at("http://127.0.0.1:1/mcp");
    let request = ChatRequest {
        messages: vec![
            anvil_llm::Message::system("You are Anvil."),
            anvil_llm::Message::user("Hi"),
        ],
        ..ChatRequest::default()
    };
    let ready = crate::look_up(&backend, web, &settings, request, &events, &cancel);
    assert_eq!(ready.await.unwrap().unwrap().messages[1].content, "Hi");
}

/// A plugin as the model sends it, with a head on the skill as in a file.
const NEW_PLUGIN: &str = r##"{"tool": "add_plugin", "name": "Learn Japanese",
    "description": "Teaches\nJapanese.",
    "instructions": "---\nname: x\n---\n\n# Japanese\n\nTeach five words."}"##;

/// Runs `task` with a place for new plugins, in `home`.
async fn play_adding(
    home: &Path,
    task: &str,
    approval: Approval,
    approve: bool,
    replies: Vec<ChatResponse>,
) -> Run {
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(replies);
    let settings = Settings {
        approval,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_store(Some(crate::Store::at(home)));
    let answers = Answers {
        approve,
        ..Answers::default()
    };
    listen(agent, task, requests, answers).await
}

#[tokio::test]
async fn the_model_adds_a_plugin_once_you_agree() {
    // Even when nothing else asks.
    for approval in [Approval::Ask, Approval::Auto, Approval::Full] {
        let home = tempfile::tempdir().unwrap();
        let task = "Add a Plugin to yourself for learning Japanese";
        let replies = || vec![says(PLAN), says(NEW_PLUGIN), says(DONE)];
        let run = play_adding(home.path(), task, approval, false, replies()).await;
        assert_eq!(run.log[2], "approval add_plugin");
        assert!(
            run.told(2).starts_with("The user said no"),
            "{}",
            run.told(2)
        );
        let store = crate::Store::at(home.path());
        assert!(store.list().is_empty());

        let run = play_adding(home.path(), task, approval, true, replies()).await;
        assert_eq!(
            run.log[1..4],
            [
                "step 1 add_plugin",
                "approval add_plugin",
                "result add_plugin ok"
            ]
        );
        assert!(offered(&run, 1).contains(&"add_plugin".to_string()));
        assert!(
            run.requests[0].messages[0]
                .content
                .contains("use add_plugin")
        );
        let told = run.told(2);
        assert!(
            told.contains("The plugin learn-japanese is in Anvil now"),
            "{told}"
        );
        let plugin = store.list().remove(0);
        let skill = std::fs::read_to_string(plugin.dir.join(&plugin.skills[0].path)).unwrap();
        assert_eq!(
            skill,
            "---\nname: learn-japanese\ndescription: Teaches Japanese.\n---\n\n# Japanese\n\nTeach \
             five words.\n"
        );
    }
}

/// A model that makes the skill as a file in the project hears that it isn't
/// a plugin; one the project keeps for itself is fine.
#[tokio::test]
async fn a_skill_written_into_the_project_is_not_taken_for_a_plugin() {
    let home = tempfile::tempdir().unwrap();
    let file = |path: &str| {
        format!(r#"{{"tool": "edit", "path": "{path}", "search": "", "replace": "Teach."}}"#)
    };
    let replies = vec![
        says(PLAN),
        says(&file("plugins/SKILL.md")),
        says(&file(".agents/skills/teach/SKILL.md")),
        says(DONE),
    ];
    let run = play_adding(home.path(), "Add a plugin", Approval::Auto, true, replies).await;
    assert!(
        run.told(2).contains("not a plugin in Anvil"),
        "{}",
        run.told(2)
    );
    assert!(
        !run.told(3).contains("not a plugin in Anvil"),
        "{}",
        run.told(3)
    );
    assert!(crate::prompt::looks_like_a_plugin("japanese/skill.md"));
    assert!(!crate::prompt::looks_like_a_plugin("docs/skills.md"));
}

#[tokio::test]
async fn you_are_only_asked_about_a_plugin_that_can_be_added() {
    let home = tempfile::tempdir().unwrap();
    crate::Store::at(home.path())
        .create("Learn Japanese")
        .unwrap();
    let empty = r#"{"tool": "add_plugin", "name": "x", "description": "x", "instructions": " "}"#;
    let replies = vec![says(PLAN), says(NEW_PLUGIN), says(empty), says(DONE)];
    let run = play_adding(home.path(), "Add a plugin", Approval::Auto, true, replies).await;
    assert!(
        !run.log.contains(&"approval add_plugin".to_string()),
        "{:?}",
        run.log
    );
    assert!(
        run.told(2).contains("learn-japanese is installed already"),
        "{}",
        run.told(2)
    );
    assert!(
        run.told(3).contains("instructions must not be empty"),
        "{}",
        run.told(3)
    );
}

#[tokio::test]
async fn adding_plugins_is_only_offered_where_it_makes_sense() {
    let home = tempfile::tempdir().unwrap();
    let replies = || vec![says(PLAN), says(NEW_PLUGIN), says(DONE)];
    // Another task never hears of it.
    let run = play_adding(home.path(), "Fix the bug", Approval::Auto, true, replies()).await;
    assert!(!offered(&run, 1).contains(&"add_plugin".to_string()));
    assert!(!run.requests[0].messages[0].content.contains("plugin"));
    assert!(
        run.told(2).contains("unknown variant `add_plugin`"),
        "{}",
        run.told(2)
    );
    // One that may only read says how you can get it.
    let run = play_adding(
        home.path(),
        "Add a plugin",
        Approval::ReadOnly,
        true,
        replies(),
    )
    .await;
    assert!(!offered(&run, 1).contains(&"add_plugin".to_string()));
    assert!(
        run.requests[0].messages[0]
            .content
            .contains("choose Agent or Auto")
    );
    assert!(crate::Store::at(home.path()).list().is_empty());
}

#[test]
fn the_tool_to_add_a_plugin_is_offered_when_one_is_wanted() {
    use crate::extras::wants_a_plugin;
    let about = "User: I want a plugin for learning Japanese";
    assert!(wants_a_plugin("Add a plugin to yourself for recipes", ""));
    assert!(wants_a_plugin("I mean add it to anvil", about));
    assert!(wants_a_plugin("try again please", about));
    // Using one that's there, or talking about it, isn't making one.
    let made = "User: how can you help me with this new japanese plugin";
    assert!(!wants_a_plugin(
        "Translate: The weather is nice today",
        made
    ));
    assert!(!wants_a_plugin(
        "Hi, how can you help me with this plugin?",
        ""
    ));
    assert!(!wants_a_plugin("Fix the bug", ""));
    assert!(!wants_a_plugin(
        "I turned on the japanese plugin, you can't?",
        ""
    ));
    assert!(wants_a_plugin("I want a plugin that quizzes me", ""));
}

/// The everyday assistant, with the clock plugin's tools or none.
async fn assist(plugin: Option<Plugin>, answers: Answers, replies: Vec<ChatResponse>) -> Run {
    remembering(plugin, None, answers, replies).await
}

/// `assist`, with what it knows about you.
async fn remembering(
    plugin: Option<Plugin>,
    memory: Option<crate::Memory>,
    answers: Answers,
    replies: Vec<ChatResponse>,
) -> Run {
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(replies);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_plugins(plugin.into_iter().collect(), BTreeMap::new())
        .with_context("User: Hi\n\nAssistant: Hello!".into(), String::new())
        .with_memory(memory)
        .as_assistant(true);
    listen(agent, "What time is it in Delft?", requests, answers).await
}

#[tokio::test]
async fn the_assistant_answers_in_words_and_has_none_of_the_projects_tools() {
    let run = assist(None, yes(), vec![says("Around noon, I'd guess.")]).await;
    assert_eq!(
        run.log,
        [
            "step 1 done",
            "done Finished { summary: \"Around noon, I'd guess.\" }"
        ]
    );
    // No tools: no question about them, only the answer, in words.
    assert_eq!(run.requests.len(), 1);
    assert_eq!(run.requests[0].output, anvil_llm::Output::Text);
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.starts_with("You are Anvil, a personal assistant."),
        "{system}"
    );
    assert!(!system.contains("coding agent") && !system.contains("read_file"));
    let asked = run.told(0);
    assert!(
        asked.starts_with("Previous conversation:\nUser: Hi"),
        "{asked}"
    );
    assert!(asked.ends_with("What time is it in Delft?"), "{asked}");
}

#[tokio::test]
async fn the_assistant_uses_a_plugins_tool_then_answers_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = plugin(dir.path(), &clock().start().unwrap());
    let run = assist(
        Some(plugin),
        yes(),
        vec![
            says(r#"{"tool": "clock__get_time", "city": "Delft"}"#),
            says(r#"{"tool": "answer"}"#),
            says("It's 12:00 in Delft."),
        ],
    )
    .await;
    assert_eq!(
        run.log,
        [
            "hook? when a task starts",
            "Starting clock…",
            "clock is ready: 2 tools",
            "step 1 clock__get_time",
            "approval clock__get_time",
            "result clock__get_time ok",
            "step 2 done",
            "done Finished { summary: \"It's 12:00 in Delft.\" }",
        ]
    );
    // Its choices: the plugin's tools, or to answer. Not the project's.
    assert_eq!(
        offered(&run, 0),
        ["clock__get_time", "clock__set_alarm", "answer"]
    );
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("From the plugins the user turned on: clock__get_time, clock__set_alarm"),
        "{system}"
    );
    assert!(run.told(0).ends_with(crate::prompt::USE_A_TOOL));
    assert!(run.told(1).contains("It's 12:00 in \"Delft\"."));
    assert!(run.told(1).ends_with(crate::prompt::USE_ANOTHER));
    // The answer: in words, with what the tool said in front of it.
    assert_eq!(run.requests[2].output, anvil_llm::Output::Text);
    let last = run.told(2);
    assert!(last.contains("It's 12:00 in \"Delft\"."), "{last}");
    assert!(last.ends_with(crate::prompt::ANSWER_WITH_RESULTS), "{last}");
}

#[tokio::test]
async fn the_assistant_answers_without_a_tool_you_said_no_to() {
    let dir = tempfile::tempdir().unwrap();
    let fake = clock();
    let plugin = plugin(dir.path(), &fake.start().unwrap());
    let answers = Answers {
        refuse_tools: true,
        ..yes()
    };
    let run = assist(
        Some(plugin),
        answers,
        vec![
            says(r#"{"tool": "clock__get_time", "city": "Delft"}"#),
            // Asking for it again ends the tools: it answers.
            says(r#"{"tool": "clock__get_time", "city": "Delft"}"#),
            says("I can't tell without the clock."),
        ],
    )
    .await;
    assert_eq!(
        run.log[3..],
        [
            "step 1 clock__get_time",
            "approval clock__get_time",
            "result clock__get_time error",
            "step 2 done",
            "done Finished { summary: \"I can't tell without the clock.\" }",
        ]
    );
    assert!(run.told(1).contains(crate::prompt::SAID_NO));
    // Nothing was asked of the server but its list of tools.
    assert!(
        fake.asked()
            .iter()
            .all(|one| one.params["name"] != "get_time")
    );
    // What it answers from: the tool's refusal.
    let last = run.told(2);
    assert!(last.contains(crate::prompt::SAID_NO), "{last}");
}

#[tokio::test]
async fn the_assistant_reads_what_it_knows_and_remembers_more_when_you_agree() {
    let home = tempfile::tempdir().unwrap();
    let memory = crate::Memory::at(home.path());
    memory.write("- Lives in Delft.\n").unwrap();
    let replies = || {
        vec![
            says(r#"{"tool": "remember", "fact": "Is vegetarian."}"#),
            says(r#"{"tool": "answer"}"#),
            says("Noted: no meat."),
        ]
    };
    let run = remembering(None, Some(memory.clone()), yes(), replies()).await;
    assert_eq!(
        run.log,
        [
            "step 1 remember",
            "approval remember",
            "result remember ok",
            "step 2 done",
            "done Finished { summary: \"Noted: no meat.\" }",
        ]
    );
    assert_eq!(offered(&run, 0), ["remember", "answer"]);
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("- remember keeps one short fact"),
        "{system}"
    );
    assert!(
        system.contains("What you know about the user") && system.contains("- Lives in Delft."),
        "{system}"
    );
    assert!(
        run.told(1)
            .contains("Saved for later chats: Is vegetarian.")
    );
    assert_eq!(memory.read(), "- Lives in Delft.\n- Is vegetarian.\n");

    // Said no to: nothing is kept.
    memory.write("").unwrap();
    let no = Answers {
        refuse_tools: true,
        ..yes()
    };
    let run = remembering(None, Some(memory.clone()), no, replies()).await;
    assert!(run.log.contains(&"result remember error".to_string()));
    assert_eq!(memory.read(), "");
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("You know nothing about the user yet"),
        "{system}"
    );
}

#[tokio::test]
async fn without_memory_the_assistant_neither_reads_nor_remembers() {
    let run = assist(None, yes(), vec![says("Hello.")]).await;
    let system = &run.requests[0].messages[0].content;
    assert!(!system.contains("- remember keeps") && !system.contains("know about the user"));
    assert!(!offered_any(&run));
}

/// Whether the model was asked to pick a tool at all.
fn offered_any(run: &Run) -> bool {
    run.requests
        .iter()
        .any(|request| request.output != anvil_llm::Output::Text)
}

#[tokio::test]
async fn the_assistant_keeps_your_lists_without_asking() {
    let home = tempfile::tempdir().unwrap();
    let notes = crate::Notes::at(home.path());
    notes.write("Gift ideas", "A scarf.").unwrap();
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![
        says(r#"{"tool": "add_to_list", "list": "Groceries", "items": ["Milk", "Eggs"]}"#),
        says(r#"{"tool": "answer"}"#),
        says("Added milk and eggs."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_notes(Some(notes.clone()))
        .as_assistant(true);
    let run = listen(agent, "Put milk and eggs on my shopping", requests, yes()).await;
    // No question: it's your own list, and nothing is lost.
    assert_eq!(
        run.log,
        [
            "step 1 add_to_list",
            "result add_to_list ok",
            "step 2 done",
            "done Finished { summary: \"Added milk and eggs.\" }",
        ]
    );
    assert_eq!(
        offered(&run, 0),
        [
            "add_to_list",
            "check_off",
            "write_note",
            "read_notes",
            "set_reminder",
            "schedule_task",
            "answer"
        ]
    );
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("Their notes and lists now: Gift ideas."),
        "{system}"
    );
    assert!(run.told(1).contains("Groceries:\n- [ ] Milk\n- [ ] Eggs"));
    assert_eq!(notes.find("Groceries").unwrap().items(), (2, 2));
    // Done without asking: kept, with the message, to undo.
    let done = notes.activity().all();
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(
        done[0].asked.as_deref(),
        Some("Put milk and eggs on my shopping")
    );
    // Anvil made the list: undone, it's in the bin.
    notes.activity().undo(done[0].id).unwrap();
    assert!(notes.find("Groceries").is_none());
}

#[tokio::test]
async fn the_assistant_sets_a_reminder_from_a_local_time() {
    let home = tempfile::tempdir().unwrap();
    let notes = crate::Notes::at(home.path());
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![
        says(r#"{"tool": "set_reminder", "text": "Call mum", "at": "2099-01-01 09:00"}"#),
        says(r#"{"tool": "answer"}"#),
        says("I'll remind you."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_notes(Some(notes.clone()))
        .as_assistant(true);
    let run = listen(
        agent,
        "Remind me to call mum on new year's day 2099 at 9",
        requests,
        yes(),
    )
    .await;
    assert_eq!(
        run.log,
        [
            "step 1 set_reminder",
            "result set_reminder ok",
            "step 2 done",
            "done Finished { summary: \"I'll remind you.\" }",
        ]
    );
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("set_reminder pops up a reminder"),
        "{system}"
    );
    assert!(
        system.contains("Reminders still to come: none."),
        "{system}"
    );
    assert!(
        run.told(1)
            .contains("Reminder set for Thu 1 Jan 2099 at 09:00: Call mum")
    );
    let set = notes.reminders().all();
    assert_eq!(set.len(), 1);
    assert_eq!(set[0].text, "Call mum");
    let done = notes.activity().all();
    assert_eq!(
        done[0].undo,
        Some(crate::activity::Undo::Reminder(set[0].id))
    );
}

#[tokio::test]
async fn the_assistant_schedules_a_task_when_you_agree() {
    let home = tempfile::tempdir().unwrap();
    let notes = crate::Notes::at(home.path());
    let project = tempfile::tempdir().unwrap();
    let call = r#"{"tool": "schedule_task", "task": "Plan my week from my calendar and lists",
        "repeat": "weekly", "time": "9:00", "days": ["monday"]}"#;
    let (first, requests) = script(vec![
        says(call),
        says(r#"{"tool": "answer"}"#),
        says("Done: every Monday at 9."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let settings_again = settings.clone();
    let agent = Agent::new(first, toolbox(project.path()), settings)
        .with_notes(Some(notes.clone()))
        .as_assistant(true);
    let asked = "Every Monday at 9, plan my week from my calendar and lists";
    let run = listen(agent, asked, requests, yes()).await;
    assert_eq!(
        run.log,
        [
            "step 1 schedule_task",
            "approval schedule_task",
            "result schedule_task ok",
            "step 2 done",
            "done Finished { summary: \"Done: every Monday at 9.\" }",
        ]
    );
    let system = &run.requests[0].messages[0].content;
    assert!(system.contains("schedule_task has Anvil do"), "{system}");
    assert!(system.contains("Scheduled now: none."), "{system}");
    let told = run.told(1);
    assert!(
        told.contains("Scheduled every Monday at 09:00: Plan my week from my calendar and lists"),
        "{told}"
    );
    let all = notes.schedules().all();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].when(), "every Monday at 09:00");
    // You were asked: it's not something Anvil did on its own.
    assert!(notes.activity().all().is_empty());
    assert!(all[0].next.is_some());

    // Said no to: nothing is scheduled.
    let (again, requests) = script(vec![says(call), says(r#"{"tool": "answer"}"#), says("OK.")]);
    let agent = Agent::new(again, toolbox(project.path()), settings_again)
        .with_notes(Some(notes.clone()))
        .as_assistant(true);
    let run = listen(agent, asked, requests, Answers::default()).await;
    assert!(
        run.log.contains(&"approval schedule_task".to_string()),
        "{:?}",
        run.log
    );
    assert_eq!(notes.schedules().all().len(), 1);
}

#[tokio::test]
async fn the_assistant_finds_your_files_and_reads_one_when_you_agree() {
    let home = tempfile::tempdir().unwrap();
    let documents = home.path().join("Documents");
    std::fs::create_dir_all(&documents).unwrap();
    std::fs::write(documents.join("Lease 2025.txt"), "Rent: 900 a month.").unwrap();
    let files = crate::Files::at(home.path(), vec![documents]);
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![
        says(r#"{"tool": "find_files", "query": "lease"}"#),
        says(r#"{"tool": "read_document", "path": "~/Documents/Lease 2025.txt"}"#),
        says(r#"{"tool": "answer"}"#),
        says("Your rent is 900 a month."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_files(Some(files))
        .as_assistant(true);
    let run = listen(agent, "What's my rent, from my lease?", requests, yes()).await;
    // Finding gives names only; reading asks.
    assert_eq!(
        run.log,
        [
            "step 1 find_files",
            "result find_files ok",
            "step 2 read_document",
            "approval read_document",
            "result read_document ok",
            "step 3 done",
            "done Finished { summary: \"Your rent is 900 a month.\" }",
        ]
    );
    assert_eq!(offered(&run, 0), ["find_files", "read_document", "answer"]);
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("find_files looks for the user's own files"),
        "{system}"
    );
    assert!(run.told(1).contains("~/Documents/Lease 2025.txt ("));
    assert!(run.told(2).contains("Rent: 900 a month."));
}

#[tokio::test]
async fn the_assistant_looks_at_your_calendar_and_adds_an_event_when_you_agree() {
    let calendar = crate::Calendar::kept(Vec::new());
    let project = tempfile::tempdir().unwrap();
    let day = jiff::ZonedDateTime::now()
        .date()
        .tomorrow()
        .unwrap()
        .to_string();
    let (script, requests) = script(vec![
        says(&format!(r#"{{"tool": "check_calendar", "from": "{day}"}}"#)),
        says(&format!(
            r#"{{"tool": "add_event", "title": "Dentist", "start": "{day} 09:30", "place": "12 High St"}}"#
        )),
        says(r#"{"tool": "answer"}"#),
        says("The dentist is on your calendar."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_calendar(Some(calendar.clone()))
        .as_assistant(true);
    let run = listen(agent, "Dentist tomorrow at 9:30", requests, yes()).await;
    // Looking changes nothing; adding asks.
    assert_eq!(
        run.log,
        [
            "step 1 check_calendar",
            "result check_calendar ok",
            "step 2 add_event",
            "approval add_event",
            "result add_event ok",
            "step 3 done",
            "done Finished { summary: \"The dentist is on your calendar.\" }",
        ]
    );
    assert_eq!(offered(&run, 0), ["check_calendar", "add_event", "answer"]);
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("check_calendar shows what's on"),
        "{system}"
    );
    assert!(run.told(1).contains("Nothing on the calendar for"));
    assert!(run.told(2).contains("Added Dentist to Calendar:"));
    let added = calendar.events();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].place.as_deref(), Some("12 High St"));
}

#[tokio::test]
async fn the_assistant_finds_and_reads_your_email_and_opens_a_draft_when_you_agree() {
    let port = crate::mail::tests::server("app-pass").await;
    let mail = crate::Mail::test("you@example.com", port, "app-pass");
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![
        says(r#"{"tool": "find_email", "query": "dinner"}"#),
        says(r#"{"tool": "read_email", "id": 9}"#),
        says(
            r#"{"tool": "draft_email", "to": "amy@example.com", "subject": "Re: Friday dinner", "body": "7pm is great!"}"#,
        ),
        says(r#"{"tool": "answer"}"#),
        says("Amy asks about 7pm at Rosa's; your reply is open to send."),
    ]);
    let settings = Settings {
        approval: Approval::Ask,
        ..settings()
    };
    let agent = Agent::new(script, toolbox(project.path()), settings)
        .with_mail(Some(mail.clone()))
        .as_assistant(true);
    let run = listen(
        agent,
        "What did Amy say about dinner? Say yes.",
        requests,
        yes(),
    )
    .await;
    // Finding gives who from and what about; reading and the draft ask, and
    // you're shown which email.
    assert_eq!(
        run.log,
        [
            "step 1 find_email",
            "result find_email ok",
            "step 2 read_email",
            "approval read_email from Amy Lee <amy@example.com>: Friday dinner",
            "result read_email ok",
            "step 3 draft_email",
            "approval draft_email",
            "result draft_email ok",
            "step 4 done",
            "done Finished { summary: \"Amy asks about 7pm at Rosa's; your reply is open to send.\" }",
        ]
    );
    assert_eq!(
        offered(&run, 0),
        ["find_email", "read_email", "draft_email", "answer"]
    );
    let system = &run.requests[0].messages[0].content;
    assert!(system.contains("find_email looks through the user's email (you@example.com)"));
    assert!(run.told(1).contains("\nid 9: "), "{}", run.told(1));
    assert!(run.told(2).contains("Shall we say 7pm at Rosa's?"));
    assert!(run.told(3).contains("Anvil sent nothing."));
    assert_eq!(
        mail.opened(),
        ["mailto:amy@example.com?subject=Re%3A%20Friday%20dinner&body=7pm%20is%20great%21"]
    );
}

#[tokio::test]
async fn without_an_account_the_assistant_only_writes_drafts() {
    let project = tempfile::tempdir().unwrap();
    let (script, requests) = script(vec![says(r#"{"tool": "answer"}"#), says("Sure.")]);
    let agent = Agent::new(script, toolbox(project.path()), settings())
        .with_mail(Some(crate::Mail::new("", "")))
        .as_assistant(true);
    let run = listen(agent, "Any new email?", requests, yes()).await;
    assert_eq!(offered(&run, 0), ["draft_email", "answer"]);
    let system = &run.requests[0].messages[0].content;
    assert!(
        system.contains("Anvil can't read the user's email yet"),
        "{system}"
    );
}
