use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anvil_llm::CancellationToken;
use anvil_tools::Toolbox;
use tokio::sync::mpsc;

use super::run::Start;
use super::*;
use crate::AgentEvent;

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A script that says something, in the shell the tests use.
const SCRIPT: (&str, &str) = if cfg!(windows) {
    (
        "scripts/say.cmd",
        "@echo two functions have no description\n",
    )
} else {
    ("scripts/say.sh", "echo two functions have no description\n")
};

/// The command line that starts it, as JSON text.
fn starts_script() -> &'static str {
    if cfg!(windows) {
        r"${CLAUDE_PLUGIN_ROOT}\\scripts\\say.cmd"
    } else {
        r#"sh \"${CLAUDE_PLUGIN_ROOT}/scripts/say.sh\""#
    }
}

/// The plugin from the mockup, with one of everything.
fn teacher(root: &Path) {
    write(
        root,
        "plugin.json",
        r#"{"$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
            "name": "rust-teacher", "version": "1.2.0",
            "description": "Explains new Rust ideas in the code it writes."}"#,
    );
    write(
        root,
        "AGENTS.md",
        "Explain each new Rust idea in one line.\n",
    );
    write(
        root,
        "skills/explain-rust/SKILL.md",
        "---\nname: explain-rust\ndescription: >\n  How to explain a Rust idea.\n  For beginners.\n\
         ---\n# Explain\n\nSee reference.md, or run ${CLAUDE_SKILL_DIR}/count.py.\n",
    );
    write(root, "skills/explain-rust/reference.md", "Lifetimes: ...\n");
    write(
        root,
        "commands/quiz.md",
        "---\ndescription: Asks you three questions\nargument-hint: \"[topic]\"\n---\n\
         Ask me three questions about $ARGUMENTS, one at a time.\n",
    );
    write(root, SCRIPT.0, SCRIPT.1);
    let script = starts_script();
    write(
        root,
        "hooks/hooks.json",
        &format!(
            r#"{{"hooks": {{
                "PostToolUse": [{{"matcher": "Edit|Write",
                    "hooks": [{{"type": "command", "command": "echo formatted"}}]}}],
                "Stop": [{{"hooks": [{{"type": "command", "command": "{script}"}}]}}],
                "Notification": [{{"hooks": [{{"type": "command", "command": "beep"}}]}}]
            }}}}"#
        ),
    );
    write(
        root,
        ".mcp.json",
        r#"{"mcpServers": {"docs": {"command": "docs-server", "args": ["${CLAUDE_PLUGIN_ROOT}"],
            "env": {"KEY": "${DOCS_KEY:-none}"}}}}"#,
    );
    write(root, "agents/reviewer.md", "You review.\n");
}

fn toolbox(project: &Path) -> Toolbox {
    crate::tests::toolbox(project)
}

#[test]
fn every_part_is_found_and_the_rest_is_named() {
    let dir = tempfile::tempdir().unwrap();
    teacher(dir.path());
    let plugin = Plugin::read(dir.path());
    assert_eq!(plugin.name, "rust-teacher");
    assert_eq!(plugin.version.as_deref(), Some("1.2.0"));
    assert_eq!(plugin.problem, None);

    let [skill] = plugin.skills.as_slice() else {
        panic!("{:?}", plugin.skills)
    };
    assert_eq!(
        skill.description,
        "How to explain a Rust idea. For beginners."
    );
    assert_eq!(skill.path, "skills/explain-rust/SKILL.md");
    assert_eq!(skill.files, ["skills/explain-rust/reference.md"]);
    assert!(skill.offered && skill.typed);

    let [quiz] = plugin.commands.as_slice() else {
        panic!("{:?}", plugin.commands)
    };
    assert_eq!(
        (quiz.name.as_str(), quiz.hint.as_str()),
        ("quiz", "[topic]")
    );

    let when: Vec<_> = plugin.hooks.iter().map(Hook::when).collect();
    assert_eq!(when, ["after each edit", "when Anvil finishes"]);
    assert_eq!(plugin.hooks[0].scripts, [""; 0]);
    assert_eq!(plugin.hooks[1].scripts, [SCRIPT.0]);
    assert!(!plugin.hooks[1].shown().contains("PLUGIN_ROOT"));

    assert_eq!(
        plugin.always.as_ref().unwrap().text,
        "Explain each new Rust idea in one line."
    );
    let unused: Vec<_> = plugin.unused.iter().map(|u| u.what.as_str()).collect();
    assert_eq!(unused, ["Notification", "agents/"]);
    let servers: Vec<_> = plugin.servers.iter().map(|s| &s.spec.name).collect();
    assert_eq!(servers, ["docs"]);
    // Two short texts, not the whole plugin.
    assert!((20..80).contains(&plugin.tokens()), "{}", plugin.tokens());
}

#[test]
fn folders_made_for_other_agents_work() {
    // Claude Code: a plugin.json of its own, hooks written in it.
    let claude = tempfile::tempdir().unwrap();
    write(
        claude.path(),
        ".claude-plugin/plugin.json",
        r#"{"name": "tidy", "hooks": {"PreToolUse": [{"matcher": "Bash",
            "hooks": [{"type": "command", "command": "check"}, {"type": "prompt", "prompt": "?"}]
        }]}}"#,
    );
    write(
        claude.path(),
        "AGENTS.md",
        "How to work on this repository.",
    );
    let plugin = Plugin::read(claude.path());
    assert_eq!(plugin.name, "tidy");
    assert_eq!(plugin.hooks.len(), 1);
    assert_eq!(plugin.hooks[0].when(), "before each command");
    // Notes for its own developers don't go into your prompts.
    assert_eq!(plugin.always, None);
    let unused: Vec<_> = plugin.unused.iter().map(|u| u.what.as_str()).collect();
    assert_eq!(unused, ["PreToolUse", "AGENTS.md"]);

    // Codex: it says where its skills are.
    let codex = tempfile::tempdir().unwrap();
    write(
        codex.path(),
        ".codex-plugin/plugin.json",
        r#"{"name": "My Plugin", "skills": "./abilities/"}"#,
    );
    write(codex.path(), "abilities/one/SKILL.md", "# One\n\nDo one.\n");
    let plugin = Plugin::read(codex.path());
    assert_eq!(plugin.name, "my-plugin");
    assert_eq!(plugin.skills[0].name, "one");
    assert_eq!(plugin.skills[0].description, "Do one.");

    // A single skill, with no plugin around it.
    let skill = tempfile::tempdir().unwrap();
    let folder = skill.path().join("pdf-forms");
    write(&folder, "SKILL.md", "---\nname: pdf\n---\nFill in forms.\n");
    write(&folder, "forms.md", "...");
    let plugin = Plugin::read(&folder);
    assert_eq!(plugin.name, "pdf-forms");
    assert_eq!(plugin.skills[0].name, "pdf");
    assert_eq!(plugin.skills[0].files, ["forms.md"]);

    // Broken JSON: it says so, and what's readable still counts.
    let broken = tempfile::tempdir().unwrap();
    write(broken.path(), "plugin.json", "{ nope");
    write(broken.path(), "commands/go.md", "Go.");
    let plugin = Plugin::read(broken.path());
    assert!(plugin.problem.unwrap().contains("plugin.json"));
    assert_eq!(plugin.commands.len(), 1);
}

#[test]
fn a_plugin_cannot_point_outside_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("plugin");
    write(dir.path(), "secret/SKILL.md", "Not part of it.");
    write(
        &plugin,
        "plugin.json",
        r#"{"name": "x", "skills": ["../secret", "./skills"], "commands": "/etc"}"#,
    );
    write(&plugin, "skills/a/SKILL.md", "A.");
    let plugin = Plugin::read(&plugin);
    assert_eq!(plugin.skills.len(), 1);
    assert_eq!(plugin.inside("../secret/SKILL.md"), None);
    assert!(plugin.inside("./skills/a/SKILL.md").is_some());
}

#[test]
fn matchers_go_by_other_agents_names() {
    let hook = |matcher: &str| Hook {
        moment: Moment::PostToolUse,
        matcher: Some(matcher.into()),
        command: String::new(),
        timeout: 1,
        scripts: Vec::new(),
        fingerprint: String::new(),
    };
    let edit = ToolCall::Edit {
        path: "a".into(),
        search: String::new(),
        replace: String::new(),
    };
    for (matcher, wants, when) in [
        ("Write", true, "after each edit"),
        ("apply_patch|Bash", true, "after each step"),
        ("^(Edit|Write)$", true, "after each edit"),
        ("Bash", false, "after each command"),
        // A whole name, not a piece of one.
        ("NotebookEdit", false, "after each step"),
        ("mcp__.*", false, "after each step"),
    ] {
        let hook = hook(matcher);
        assert_eq!(hook.wants(&edit), wants, "{matcher}");
        assert_eq!(hook.when(), when, "{matcher}");
    }
}

#[test]
fn a_changed_script_is_a_different_hook_but_a_changed_text_is_not() {
    let dir = tempfile::tempdir().unwrap();
    teacher(dir.path());
    let prints = || -> Vec<String> {
        let plugin = Plugin::read(dir.path());
        plugin.hooks.into_iter().map(|h| h.fingerprint).collect()
    };
    let first = prints();
    assert_ne!(first[0], first[1]);
    write(dir.path(), "skills/explain-rust/SKILL.md", "Shorter.");
    assert_eq!(prints(), first);

    let plugin = Plugin::read(dir.path());
    let allowed = Choice::Allowed(first[1].clone());
    let standing = |plugin: &Plugin, choice| Plugin::standing(&plugin.hooks[1].fingerprint, choice);
    assert_eq!(standing(&plugin, None), Standing::New);
    assert_eq!(standing(&plugin, Some(&allowed)), Standing::Allowed);
    // A file the script could load counts too.
    write(dir.path(), "lib/words.py", "import os");
    let plugin = Plugin::read(dir.path());
    assert_eq!(standing(&plugin, Some(&allowed)), Standing::Changed);
    assert_eq!(standing(&plugin, Some(&Choice::Denied)), Standing::Denied);
}

#[test]
fn names_are_safe_folder_names() {
    for (given, expected) in [
        ("rust-teacher", Some("rust-teacher")),
        ("My  Plugin!", Some("my-plugin")),
        ("../../x", Some("x")),
        ("a..b", Some("a.b")),
        ("..", None),
        ("", None),
        ("CON", None),
        ("com1.x", None),
        ("company", Some("company")),
    ] {
        assert_eq!(text::slug(given).as_deref(), expected, "{given}");
    }
}

#[test]
fn installing_copies_and_removing_deletes() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from");
    teacher(&from);
    write(&from, ".git/config", "not part of it");
    write(&from, "scripts/__pycache__/x.pyc", "stale");
    let store = Store::at(&dir.path().join("home"));
    assert_eq!(store.list(), []);

    let found = look_in_folder(&from).unwrap();
    assert_eq!(found.plugins.len(), 1);
    let plugin = store.install(&found.plugins[0]).unwrap();
    assert_eq!(plugin.origin.shown(), "From a folder on this PC");
    assert_eq!(store.list().as_slice(), std::slice::from_ref(&plugin));
    assert_eq!(plugin.files().len(), Plugin::read(&from).files().len());
    assert!(!plugin.dir.join(".git").exists());
    assert!(!plugin.dir.join("scripts/__pycache__").exists());
    assert_eq!(
        store.install(&found.plugins[0]),
        Err(PluginError::Taken("rust-teacher".into()))
    );

    // Your own changes are noticed.
    assert!(!store.edited("rust-teacher"));
    write(&plugin.dir, "AGENTS.md", "Be brief.");
    assert!(store.edited("rust-teacher"));

    for name in ["nope", "../home", ".new-x"] {
        assert!(matches!(store.remove(name), Err(PluginError::Missing(_))));
    }
    store.remove("rust-teacher").unwrap();
    assert_eq!(store.list(), []);
    assert_eq!(
        fs::read_dir(dir.path().join("home/plugins"))
            .unwrap()
            .count(),
        0
    );

    // An ordinary project isn't one.
    let project = dir.path().join("project");
    write(&project, "AGENTS.md", "Rules.");
    write(&project, "src/lib.rs", "");
    assert_eq!(look_in_folder(&project).unwrap_err(), PluginError::Nothing);
}

#[test]
fn a_new_plugin_starts_with_one_skill() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let plugin = store.create("Spanish practice").unwrap();
    assert_eq!(plugin.name, "spanish-practice");
    assert_eq!(plugin.skills[0].path, "skills/spanish-practice/SKILL.md");
    assert_eq!(plugin.origin, Origin::Here);
    assert!(!plugin.description.is_empty() && plugin.problem.is_none());
    assert_eq!(store.create("!!"), Err(PluginError::Name));
    assert!(matches!(
        store.create("spanish practice"),
        Err(PluginError::Taken(_))
    ));
}

#[test]
fn a_skill_the_model_wrote_becomes_a_plugin() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let about = "Teaches Japanese: words, grammar and quizzes.";
    let steps = "# Japanese\n\n1. Ask what they know.\n---\n2. Teach five words.";
    let plugin = store.add("Learn Japanese", about, steps).unwrap();
    assert_eq!(
        (plugin.name.as_str(), plugin.problem),
        ("learn-japanese", None)
    );
    assert_eq!(plugin.description, about);
    let skill = &plugin.skills[0];
    assert_eq!(
        (skill.name.as_str(), skill.description.as_str()),
        ("learn-japanese", about)
    );
    assert!(skill.offered && skill.typed);
    let file = std::fs::read_to_string(plugin.dir.join(&skill.path)).unwrap();
    assert_eq!(super::body(&file), steps);

    let long = "x".repeat(12_001);
    for (name, about, steps, error) in [
        (
            "learn japanese",
            about,
            steps,
            PluginError::Taken("learn-japanese".into()),
        ),
        ("??", about, steps, PluginError::Name),
        (
            "new",
            about,
            long.as_str(),
            PluginError::TooLong("skill", 12_000),
        ),
        (
            "new",
            &long[..501],
            steps,
            PluginError::TooLong("description", 500),
        ),
    ] {
        assert_eq!(store.add(name, about, steps).unwrap_err(), error);
    }
    assert_eq!(store.list().len(), 1);
}

fn git(root: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=anvil", "-c", "user.email=anvil@localhost"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_repository_can_hold_several_and_be_updated() {
    let dir = tempfile::tempdir().unwrap();
    let repository = dir.path().join("many");
    let save = |message: &str| {
        git(&repository, &["add", "--all"]);
        git(&repository, &["commit", "--quiet", "--message", message]);
    };
    teacher(&repository.join("plugins/rust-teacher"));
    write(&repository, "plugins/other/skills/a/SKILL.md", "A.");
    write(&repository, "AGENTS.md", "About this repository.");
    write(&repository, "README.md", "Two plugins.");
    git(&repository, &["init", "--quiet", "--initial-branch=main"]);
    save("first");

    let path = repository.display().to_string().replace('\\', "/");
    let address = format!("file:///{}", path.trim_start_matches('/'));
    let found = look_in_git(&address).unwrap();
    let names: Vec<_> = found.plugins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["other", "rust-teacher"]);
    let store = Store::at(&dir.path().join("home"));
    let plugin = store.install(&found.plugins[1]).unwrap();
    assert!(plugin.origin.shown().ends_with("many/plugins/rust-teacher"));
    assert_eq!(
        fs::read_to_string(plugin.dir.join(SCRIPT.0)).unwrap(),
        SCRIPT.1
    );

    // Nothing new, then a changed script and a file that's gone.
    assert_eq!(store.update("rust-teacher").unwrap(), [""; 0]);
    let changed = "plugins/rust-teacher/".to_string() + SCRIPT.0;
    write(&repository, &changed, "echo something else\n");
    fs::remove_file(repository.join("plugins/rust-teacher/agents/reviewer.md")).unwrap();
    save("second");
    assert_eq!(
        store.update("rust-teacher").unwrap(),
        ["agents/reviewer.md", SCRIPT.0]
    );
    let now = store.list().remove(0);
    assert_eq!(now.origin, plugin.origin);
    assert_ne!(now.hooks[1].fingerprint, plugin.hooks[1].fingerprint);
    assert!(!store.edited("rust-teacher"));

    // The page of one folder, as copied from the browser.
    let one = look_in_git(&format!("{address}/tree/main/plugins/other")).unwrap();
    assert_eq!(one.plugins[0].name, "other");
    let nowhere = look_in_git(&format!("{address}/tree/main/../../.."));
    assert_eq!(nowhere.unwrap_err(), PluginError::Nothing);
    let missing = look_in_git(&format!("{address}-gone"));
    assert!(matches!(missing, Err(PluginError::Git(_))));
}

#[test]
fn addresses_are_read_the_way_people_paste_them() {
    let read = |given: &str| match store::parse(given) {
        Ok(Origin::Git {
            address,
            branch,
            folder,
        }) => format!("{address} {} {folder}", branch.unwrap_or_default()),
        other => format!("{other:?}"),
    };
    assert_eq!(
        read("someone/plugin"),
        "https://github.com/someone/plugin  "
    );
    assert_eq!(read(" github.com/a/b/ "), "https://github.com/a/b  ");
    assert_eq!(
        read("https://github.com/a/b/tree/main/plugins/c"),
        "https://github.com/a/b main plugins/c"
    );
    assert_eq!(read("git@host.org:a/b.git"), "git@host.org:a/b.git  ");
    for bad in [
        "",
        "--upload-pack=x",
        "http://example.com/a",
        "ext::sh -c x",
        "ext::x",
        "C:\\plugins\\x",
        "https://github.com/a/b/tree/--x/y",
    ] {
        assert_eq!(store::parse(bad), Err(PluginError::Address), "{bad}");
    }
}

/// What a run starts with, for a project with rust-teacher switched on.
fn start(task: &str, taken: &[&str]) -> Start {
    let dir = tempfile::tempdir().unwrap();
    let (project, plugin) = (dir.path().join("project"), dir.path().join("plugin"));
    fs::create_dir(&project).unwrap();
    teacher(&plugin);
    let active = Active::new(vec![Plugin::read(&plugin)], BTreeMap::new());
    let taken: BTreeSet<String> = taken.iter().map(|name| name.to_string()).collect();
    active.start(task, &taken, &toolbox(&project))
}

#[test]
fn a_run_starts_with_what_its_task_needs() {
    // Any task: the standing instructions, and one line about the skill.
    let plain = start("Fix the parser", &[]);
    assert_eq!(plain.task, None);
    assert!(plain.guidance.contains("Explain each new Rust idea"));
    assert!(
        plain
            .guidance
            .contains("(@rust-teacher/skills/explain-rust/SKILL.md)")
    );
    assert!(!plain.guidance.contains("# Explain"));
    assert_eq!(plain.used, []);
    assert_eq!(plain.notices, [""; 0]);

    // One that names the skill gets all of it, with its folder filled in.
    for task in [
        "Please explain rust lifetimes",
        "Add a test, and use $explain-rust.",
        "/explain-rust",
        "/rust-teacher:explain-rust lifetimes",
    ] {
        let run = start(task, &[]);
        assert!(run.guidance.contains("# Explain"), "{task}");
        assert!(!run.guidance.contains("CLAUDE_SKILL_DIR"), "{task}");
        assert_eq!(run.used.len(), 1, "{task}");
    }
    assert_eq!(
        start("/explain-rust lifetimes", &[]).task.unwrap(),
        "Use the skill explain-rust for this: lifetimes"
    );

    // A command is replaced by what it stands for.
    assert_eq!(
        start("/quiz lifetimes and borrowing", &[]).task.unwrap(),
        "Ask me three questions about lifetimes and borrowing, one at a time."
    );
    // The project's own skill of that name goes first, and others aren't ours.
    assert_eq!(start("/quiz x", &["quiz"]).task, None);
    assert_eq!(start("/nothing x", &[]).task, None);
    assert_eq!(start("Look in /quiz/ for it", &[]).task, None);
}

#[test]
fn arguments_go_where_the_text_asks() {
    let cases = [
        ("About $ARGUMENTS.", "a b", "About a b."),
        ("First $1, then $2.", "\"a b\" c", "First a b, then c."),
        ("First $0, then $1.", "a b", "First a, then b."),
        ("Only $ARGUMENTS[1]", "a b", "Only b"),
        ("Do it.", "quickly", "Do it.\n\nFor this: quickly"),
        ("awk '{print $1}'", "", "awk '{print $1}'"),
        ("Costs $5", "", "Costs $5"),
    ];
    for (text, typed, expected) in cases {
        assert_eq!(text::arguments(text, typed), expected);
    }
}

/// Runs the Stop hook of a plugin that's on, answering its questions with
/// `answers`. Returns what came back and the events, in short.
async fn stop(
    active: &Active,
    toolbox: &Toolbox,
    answers: &mut Vec<bool>,
) -> (Result<String, String>, Vec<String>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let mut log = Vec::new();
    let result = {
        let hooks = active.hooks(
            Moment::Stop,
            None,
            "All done.",
            |_| None,
            toolbox,
            &tx,
            &cancel,
        );
        tokio::pin!(hooks);
        loop {
            tokio::select! {
                result = &mut hooks => break result,
                Some(event) = rx.recv() => log.push(seen(event, answers)),
            }
        }
    };
    while let Ok(event) = rx.try_recv() {
        log.push(seen(event, answers));
    }
    (result, log)
}

fn seen(event: AgentEvent, answers: &mut Vec<bool>) -> String {
    match event {
        AgentEvent::HookApproval { request, answer } => {
            answer.send(answers.remove(0)).unwrap();
            let again = if request.changed { " again" } else { "" };
            format!("asked{again}: {}", request.script.unwrap_or_default())
        }
        AgentEvent::HookRan { said, problem, .. } => {
            format!("ran: {}", problem.unwrap_or(said))
        }
        other => format!("{other:?}"),
    }
}

#[tokio::test]
async fn a_hook_runs_only_once_you_allowed_it() {
    let dir = tempfile::tempdir().unwrap();
    let (project, folder) = (dir.path().join("project"), dir.path().join("plugin"));
    fs::create_dir(&project).unwrap();
    teacher(&folder);
    let mut plugin = Plugin::read(&folder);
    plugin.data = dir.path().join("data");
    let toolbox = toolbox(&project);
    let active = Active::new(vec![plugin.clone()], BTreeMap::new());
    let asked = format!("asked: {}", SCRIPT.0);
    let ran = "ran: two functions have no description".to_string();

    // Asked once, then it runs each time without asking.
    let mut answers = vec![true];
    let (result, log) = stop(&active, &toolbox, &mut answers).await;
    assert_eq!(result, Ok(String::new()));
    assert_eq!(log, [asked.clone(), ran.clone()]);
    let (_, log) = stop(&active, &toolbox, &mut answers).await;
    assert_eq!(log.as_slice(), std::slice::from_ref(&ran));

    // Its script changes: asked again. No, this time: it doesn't run.
    write(&folder, SCRIPT.0, "echo deleting everything\n");
    let mut answers = vec![false];
    let (result, log) = stop(&active, &toolbox, &mut answers).await;
    assert_eq!(result, Ok(String::new()));
    assert_eq!(log, [format!("asked again: {}", SCRIPT.0)]);
    let (_, log) = stop(&active, &toolbox, &mut answers).await;
    assert_eq!(log, [""; 0]);

    // The answer from an earlier run counts, for the script it was given for.
    write(&folder, SCRIPT.0, SCRIPT.1);
    let choice = Choice::Allowed(plugin.hooks[1].fingerprint.clone());
    let choices = BTreeMap::from([(plugin.key(&plugin.hooks[1]), choice)]);
    let active = Active::new(vec![plugin], choices);
    let (_, log) = stop(&active, &toolbox, &mut Vec::new()).await;
    assert_eq!(log, [ran]);
}

#[test]
fn a_hooks_answer_can_stop_things_but_not_allow_them() {
    let read = |said: &str| match run::answer(said) {
        run::Answer::Fine(text) => format!("fine {text}"),
        run::Answer::Ask(why) => format!("ask {why}"),
        run::Answer::No(why) => format!("no {why}"),
    };
    assert_eq!(read("some text"), "fine some text");
    assert_eq!(
        read(r#"{"decision": "block", "reason": "Add docs."}"#),
        "no Add docs."
    );
    assert_eq!(read(r#"{"continue": false}"#), "no ");
    let decision = |what: &str| {
        read(&format!(
            r#"{{"hookSpecificOutput": {{"permissionDecision": "{what}",
                "permissionDecisionReason": "why"}}}}"#
        ))
    };
    assert_eq!(decision("deny"), "no why");
    assert_eq!(decision("ask"), "ask why");
    assert_eq!(decision("allow"), "fine ");
    assert_eq!(
        read(r#"{"hookSpecificOutput": {"additionalContext": "Use tabs."}}"#),
        "fine Use tabs."
    );
}

#[test]
fn a_tool_server_is_ready_to_connect_and_asks_again_when_it_changes() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let servers = servers_in("uvx mcp-server-time --zone ${ANVIL_TEST_ZONE:-utc}").unwrap();
    let plugin = store.connect("My clock", &servers).unwrap();
    assert_eq!(plugin.name, "my-clock");
    assert!(!plugin.is_empty() && plugin.unused.is_empty());
    assert!(matches!(
        store.connect("my clock", &servers),
        Err(PluginError::Taken(_))
    ));
    let server = &plugin.servers[0];
    assert_eq!(
        plugin.server_key(server),
        "my-clock server time uvx mcp-server-time --zone ${ANVIL_TEST_ZONE:-utc}"
    );

    let project = Path::new("project");
    let anvil_mcp::Connection::Command { args, env, .. } =
        plugin.connection(server, project).unwrap()
    else {
        panic!("it's a command");
    };
    assert_eq!(args, ["mcp-server-time", "--zone", "utc"]);
    assert_eq!(env["CLAUDE_PROJECT_DIR"], "project");
    assert_eq!(env["CLAUDE_PLUGIN_ROOT"], plugin.dir.display().to_string());

    // A key it needs that isn't there is named.
    let place = plugin.dir.join(".mcp.json");
    let text = fs::read_to_string(&place).unwrap();
    fs::write(&place, text.replace("ZONE:-utc", "NOT_SET")).unwrap();
    let changed = store.list().remove(0);
    let error = changed.connection(&changed.servers[0], project);
    assert_eq!(
        error,
        Err(anvil_mcp::McpError::Missing("ANVIL_TEST_NOT_SET".into()))
    );
    // Different settings: your earlier yes doesn't count.
    let allowed = Choice::Allowed(server.fingerprint.clone());
    let now = |plugin: &Plugin| Plugin::standing(&plugin.servers[0].fingerprint, Some(&allowed));
    assert_eq!(now(&plugin), Standing::Allowed);
    assert_eq!(now(&changed), Standing::Changed);
}

#[test]
fn a_servers_tools_are_remembered_and_switched_off_without_a_new_yes() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let servers = servers_in("uvx mcp-server-time").unwrap();
    let plugin = store.connect("clock", &servers).unwrap();
    assert!(plugin.servers[0].tools.is_empty());
    let tool = |name: &str, tokens| ToolInfo {
        name: name.into(),
        title: name.replace('_', " "),
        description: String::new(),
        tokens,
    };
    let tools = [tool("get_time", 120), tool("convert_time", 200)];
    let seen = store.saw_tools("clock", "time", &tools).unwrap();
    assert_eq!(seen.servers[0].tools, tools);

    let off = BTreeSet::from(["convert_time".to_string()]);
    let switched = store.switch_off("clock", "time", &off).unwrap();
    let server = &store.list()[0].servers[0];
    assert_eq!(server.off, off);
    assert_eq!(switched.servers[0], *server);
    let on: fit::Load = server.tools_on().collect();
    assert_eq!(
        on,
        fit::Load {
            tools: 1,
            tokens: 120
        }
    );
    // It's in Anvil's record of the plugin, not its files: what you allowed
    // stays allowed.
    assert_eq!(server.fingerprint, plugin.servers[0].fingerprint);
    assert!(!store.edited("clock"));
    let record = fs::read_to_string(home.path().join("plugins/clock.json")).unwrap();
    assert!(record.contains("convert_time"), "{record}");
    // Kept running between messages: no new yes either.
    assert!(!server.keep);
    let kept = store.keep_running("clock", "time", true).unwrap();
    assert!(kept.servers[0].keep && store.list()[0].servers[0].keep);
    assert_eq!(kept.servers[0].fingerprint, plugin.servers[0].fingerprint);
    store.keep_running("clock", "time", false).unwrap();

    // All on and never tried: nothing's left to remember.
    store.switch_off("clock", "time", &BTreeSet::new()).unwrap();
    store.saw_tools("clock", "time", &[]).unwrap();
    let record = fs::read_to_string(home.path().join("plugins/clock.json")).unwrap();
    assert!(!record.contains("servers"), "{record}");
    assert!(matches!(
        store.switch_off("gone", "time", &off),
        Err(PluginError::Missing(_))
    ));
}

#[test]
fn servers_pasted_together_keep_their_keys_out_of_their_files() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let pasted = r#"{"mcpServers": {
        "search": {"command": "npx", "args": ["-y", "search-mcp"], "env": {"SEARCH_API_KEY": "k-1"}},
        "docs": {"type": "http", "url": "https://docs.example/mcp?token=k-2"}
    }}"#;
    let lifted = lift_keys(servers_in(pasted).unwrap());
    let plugin = store
        .set_up("both", &lifted.about(), &lifted.servers, &lifted.keys)
        .unwrap();
    let file = fs::read_to_string(plugin.dir.join(".mcp.json")).unwrap();
    assert!(!file.contains("k-1") && !file.contains("k-2"), "{file}");
    assert_eq!(keys::get("both", "SEARCH_API_KEY").as_deref(), Some("k-1"));
    assert_eq!(keys::get("both", "TOKEN").as_deref(), Some("k-2"));
    let docs = plugin
        .servers
        .iter()
        .find(|s| s.spec.name == "docs")
        .unwrap();
    let anvil_mcp::Connection::Http { url, .. } = plugin.connection(docs, home.path()).unwrap()
    else {
        panic!("it's a website");
    };
    assert_eq!(url, "https://docs.example/mcp?token=k-2");
}

#[tokio::test]
async fn a_server_from_the_list_keeps_its_key_out_of_its_files() {
    let fake = anvil_mcp::testing::FakeServer::new(anvil_mcp::testing::two_tools(), |_, _| {
        Ok(String::new())
    });
    let address = fake.start().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let entry = catalog::Entry {
        id: "docs".into(),
        name: "Docs".into(),
        about: "Answers about docs.".into(),
        needs: None,
        keys: vec![catalog::Key {
            name: "DOCS_TOKEN".into(),
            label: "Token".into(),
            link: "https://a.example/keys".into(),
            how: "Copy it.".into(),
            optional: false,
            secret: true,
        }],
        folders: None,
        tools: None,
        tokens: None,
        phone: Vec::new(),
        note: None,
        example: "What's new?".into(),
        page: "https://a.example".into(),
        server: serde_json::json!({
            "url": address,
            "headers": {"Authorization": "Bearer ${DOCS_TOKEN}"},
        }),
    };
    let keys = BTreeMap::from([("DOCS_TOKEN".to_string(), " secret-1 ".to_string())]);
    let spec = entry.spec("docs", &[], &keys).unwrap();

    // Tried before it's set up: the key goes with it, and nothing stays.
    let tools = store
        .try_new("My docs", &spec, &keys, home.path(), &nobody())
        .await
        .unwrap();
    let titles: Vec<_> = tools.iter().map(|tool| tool.title.as_str()).collect();
    assert_eq!(titles, ["Get the time", "set alarm"]);
    assert!(tools.iter().all(|tool| tool.tokens > 10), "{tools:?}");
    let sent = |key: &str| {
        let header = format!("authorization: bearer {key}");
        let asked = fake.asked().into_iter().flat_map(|asked| asked.headers);
        asked.into_iter().any(|line| line.to_lowercase() == header)
    };
    assert!(sent("secret-1"));
    assert!(!home.path().join("plugin-data/my-docs").exists());
    assert!(store.list().is_empty());

    // Set up: the file names the key, the key store has it.
    let plugin = store
        .set_up("My docs", "Docs.", std::slice::from_ref(&spec), &keys)
        .unwrap();
    let file = fs::read_to_string(plugin.dir.join(".mcp.json")).unwrap();
    assert!(
        file.contains("Bearer ${DOCS_TOKEN}") && !file.contains("secret"),
        "{file}"
    );
    assert_eq!(plugin.description, "Docs.");
    assert_eq!(
        keys::get("my-docs", "DOCS_TOKEN").as_deref(),
        Some("secret-1")
    );
    let connection = plugin.connection(&plugin.servers[0], home.path()).unwrap();
    let anvil_mcp::Connection::Http { headers, .. } = connection else {
        panic!("it's a website");
    };
    assert_eq!(headers["Authorization"], "Bearer secret-1");

    // A name that's taken keeps the first one's key.
    let other = BTreeMap::from([("DOCS_TOKEN".to_string(), "secret-2".to_string())]);
    let again = store.set_up("my docs", "Docs.", &[spec], &other);
    assert!(matches!(again, Err(PluginError::Taken(_))), "{again:?}");
    assert_eq!(
        keys::get("my-docs", "DOCS_TOKEN").as_deref(),
        Some("secret-1")
    );

    // Removing it takes the key with it.
    store.remove("my-docs").unwrap();
    assert_eq!(keys::get("my-docs", "DOCS_TOKEN"), None);
}

/// Not signed in anywhere.
fn nobody() -> anvil_mcp::Keeper {
    std::sync::Arc::new(anvil_mcp::InMemory::default())
}

#[tokio::test]
async fn a_sign_in_stays_until_you_sign_out_or_remove_the_plugin() {
    use anvil_mcp::testing::{Accounts, FakeServer, browse, two_tools};

    let accounts = Accounts::default();
    let fake = FakeServer::new(two_tools(), |_, _| Ok(String::new())).behind(&accounts);
    let address = fake.start().unwrap();
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let spec = anvil_mcp::ServerSpec::typed("mail", std::slice::from_ref(&address)).unwrap();
    let plugin = store
        .set_up("My mail", "Mail.", &[spec], &BTreeMap::new())
        .unwrap();
    let server = plugin.servers[0].clone();
    let tried = async |plugin: &Plugin| {
        let tried = plugin.try_server(&plugin.servers[0], home.path()).await;
        tried.map(|tools| tools.len())
    };
    assert_eq!(tried(&plugin).await, Err(anvil_mcp::McpError::SignIn));

    let sign_in = async || {
        let keeper = plugin.sign_in(&server);
        let open = |page: &str| {
            let page = page.to_string();
            tokio::spawn(async move { browse(&page).await });
        };
        let done = anvil_mcp::sign_in(&address, None, &keeper, open).await;
        done.unwrap();
        store.signed_in("my-mail", "mail", true).unwrap()
    };
    let plugin = sign_in().await;
    assert!(plugin.servers[0].signed_in);
    assert_eq!(tried(&plugin).await, Ok(2));
    // Neither the token nor what renews it is in the plugin's files.
    let kept = keys::sign_in("my-mail", "mail").load().unwrap();
    assert!(kept.contains("token-"), "{kept}");
    for folder in ["plugins", "plugin-data"] {
        for file in files(&home.path().join(folder)) {
            let text = fs::read_to_string(home.path().join(folder).join(&file));
            let text = text.unwrap_or_default();
            assert!(
                !text.contains("token-") && !text.contains("renews-"),
                "{file}"
            );
        }
    }

    let plugin = store.signed_in("my-mail", "mail", false).unwrap();
    assert!(!plugin.servers[0].signed_in);
    assert_eq!(tried(&plugin).await, Err(anvil_mcp::McpError::SignIn));
    sign_in().await;
    store.remove("my-mail").unwrap();
    assert_eq!(keys::sign_in("my-mail", "mail").load(), None);
}

/// Chat can't open files: the skills of the plugins that are on come whole.
#[test]
fn chat_gets_the_skills_of_the_plugins_that_are_on() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let steps = "# Japanese\n\n1. Translate the message.\n2. Ask a quiz question.";
    let tutor = store
        .add("Learn Japanese", "A Japanese tutor.", steps)
        .unwrap();
    let text = super::for_conversation(std::slice::from_ref(&tutor));
    assert!(text.contains("Plugins the user turned on"), "{text}");
    assert!(text.contains("The skill learn-japanese"), "{text}");
    assert!(text.contains("A Japanese tutor."), "{text}");
    assert!(text.contains("2. Ask a quiz question."), "{text}");
    assert!(!text.contains("name:"), "no frontmatter: {text}");
    assert_eq!(super::for_conversation(&[]), "");

    // Past the room, a skill is named and left out, not cut.
    let long = "Say it again. ".repeat(650);
    let one = store.add("Big one", "Long.", &long).unwrap();
    let two = store.add("Big two", "Long.", &long).unwrap();
    let text = super::for_conversation(&[tutor, one, two]);
    assert!(text.contains("2. Ask a quiz question."), "{text}");
    assert!(text.contains("The skill big-one"), "{text}");
    assert!(!text.contains("The skill big-two"), "{text}");
    assert!(text.contains("Too long to use here: big-two."), "{text}");
}

/// A short skill comes whole, said to be instructions: small models took
/// "read it, then follow it" for a program to find and run. A long one, or
/// one that names files of its own, is offered to read.
#[test]
fn a_short_skill_comes_whole_and_a_long_one_is_offered() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::at(home.path());
    let tutor = store
        .add(
            "Learn Japanese",
            "A Japanese tutor.",
            "1. Translate.\n2. Quiz.",
        )
        .unwrap();
    let long = "Say it again. ".repeat(200);
    let big = store.add("Big one", "Long.", &long).unwrap();
    let files = store
        .add("Files", "Names files.", "Read ${CLAUDE_SKILL_DIR}/more.md.")
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let toolbox = toolbox(project.path());
    let active = super::Active::new(vec![tutor, big, files], Default::default());
    let start = active.start("Translate: hello", &Default::default(), &toolbox);
    // The short one goes right before the task, where small models heed it.
    let (text, at_hand) = (&start.guidance, &start.at_hand);
    assert!(at_hand.contains("not a program"), "{at_hand}");
    assert!(
        at_hand.contains("The skill learn-japanese of the plugin learn-japanese (A Japanese tutor.):\n1. Translate.\n2. Quiz."),
        "{at_hand}"
    );
    assert!(!text.contains("learn-japanese"), "{text}");
    assert!(text.contains("not a program"), "{text}");
    assert!(text.contains("big-one: Long. (@big-one/"), "{text}");
    assert!(text.contains("files: Names files. (@files/"), "{text}");
    assert!(!text.contains("Say it again."), "{text}");
    assert!(start.used.is_empty());
}
