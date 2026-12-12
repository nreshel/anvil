//! Sorting a task before it starts: does it need the coding model, or will
//! the everyday one do? One short question to the model that's open now
//! (per-task routing; the switch itself is in anvil-setup).

use std::path::Path;

use anvil_llm::{
    Backend, CancellationToken, ChatRequest, Message, Sampling, Strategy, StructuredError,
    chat_json,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::plugins::{Plugin, ToolServer};

/// Enough for a short reasoning and the answer. A model that needs more is
/// lost, and the caller then stays on the everyday model.
const MAX_TOKENS: u32 = 1024;
/// A pasted log says no more about the task after this many characters.
const MAX_TASK_CHARS: usize = 4000;

/// The two kinds of task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Everyday,
    Coding,
}

/// What kind of task this is.
///
/// The reason comes first: the model writes the fields in this order, so it
/// says what the task is before it decides (like `tool` before its arguments).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sorted {
    /// What the task asks for, in at most ten words.
    pub reason: String,
    pub kind: TaskKind,
}

const SYSTEM: &str = "You sort tasks for Anvil, a coding agent. You don't do the task; you \
     only say which kind it is.\n\
     \n\
     coding: source code or tests have to be written or changed, and it takes thought. \
     Fixing a bug or a failing test, implementing or changing a function, refactoring, \
     renaming across files.\n\
     everyday: everything else. Questions and explanations (also about code), summaries, \
     looking something up, running a command, git chores, editing notes or a README, and \
     tiny code edits that need no thought, such as a typo, a comment or a version number.";

/// The question itself. (`anvil probe --sort` asks it too, to measure it.)
pub fn sort_request(task: &str, sampling: Sampling) -> ChatRequest {
    let task: String = task.chars().take(MAX_TASK_CHARS).collect();
    ChatRequest {
        messages: vec![
            Message::system(SYSTEM),
            // Marked off, so a task that reads like an order isn't taken as one.
            Message::user(format!("<task>\n{task}\n</task>\n\nWhich kind is it?")),
        ],
        max_tokens: Some(MAX_TOKENS),
        sampling,
        ..ChatRequest::default()
    }
}

/// Asks the model which kind of task `task` is.
pub async fn sort<B: Backend>(
    backend: &B,
    task: &str,
    strategy: Strategy,
    sampling: Sampling,
    cancel: &CancellationToken,
) -> Result<Sorted, StructuredError> {
    let request = sort_request(task, sampling);
    let reply = chat_json::<Sorted, _>(backend, &request, strategy, cancel, &mut |_| {}).await?;
    Ok(reply.value)
}

/// What answering a message takes (Auto mode): words alone, which Chat
/// gives, or the agent and its tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Needs {
    Words,
    Tools,
}

/// What a message needs, and why: the reason first, as in [`Sorted`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Weighed {
    /// What the message asks for, in at most ten words.
    pub reason: String,
    pub needs: Needs,
}

/// The end of the chat so far that the question shows: enough for "and
/// now the next one", not the whole chat again.
const EARLIER_CHARS: usize = 1500;
/// Tools named for each server, and the characters of what each one does:
/// enough to tell what a server is for, without a long prompt.
const TOOLS_SHOWN: usize = 6;
const TOOL_CHARS: usize = 70;

const NEEDS: &str = "You sort messages for Anvil, an assistant app on the user's computer. You \
     don't answer the message; you only say what answering it needs.\n\
     \n\
     words: it can be answered in words alone, from the chat and what you know. Translations, \
     explanations, writing or rewriting a text, advice, general questions, small talk, questions \
     about what was said earlier in the chat, and anything a skill below is for.\n\
     tools: Anvil has to act on the computer. Looking at, making or changing files in the user's \
     project folder, running a command, using a plugin's tool, or adding or changing a plugin. \
     Also any question about the project's own files or code, such as \"what does src/main.rs \
     do?\": answering it means reading them first.";

/// Whether a message needs tools, without asking: a typed `/command` is for
/// the agent, which knows the plugins' commands, and so is a message that
/// names a file or folder in `project` ("what does src/main.rs do?").
pub fn needs_tools_anyway(task: &str, project: &Path) -> bool {
    if task.trim_start().starts_with('/') {
        return true;
    }
    task.split_whitespace().any(|word| {
        // `@src/main.rs`, "main.rs?", (Cargo.toml)
        let word = word.trim_matches(|c: char| !(c.is_alphanumeric() || "./_-".contains(c)));
        let word = word.trim_end_matches('.');
        let like_a_path = word.contains('.') || word.contains('/');
        like_a_path && word.chars().any(char::is_alphanumeric) && project.join(word).exists()
    })
}

/// The question. `earlier`: the chat so far. `plugins`: the ones switched on;
/// their skills are things to answer in words, their tool servers aren't.
pub fn needs_request(
    task: &str,
    earlier: &str,
    plugins: &[Plugin],
    sampling: Sampling,
) -> ChatRequest {
    let mut about = String::new();
    // A skill with files of its own (a script, a reference) needs the agent:
    // in words alone, the model only sees the skill's own text.
    let (mut whole, mut with_files) = (Vec::new(), Vec::new());
    for skill in plugins.iter().flat_map(|plugin| &plugin.skills) {
        if !skill.offered {
            continue;
        }
        let description: String = skill.description.chars().take(160).collect();
        let line = format!("- {}: {description}", skill.name);
        if skill.files.is_empty() {
            whole.push(line);
        } else {
            with_files.push(line);
        }
    }
    if !whole.is_empty() {
        about.push_str(&format!(
            "Skills the user turned on (instructions for answering, not tools):\n{}\n\n",
            whole.join("\n")
        ));
    }
    if !with_files.is_empty() {
        about.push_str(&format!(
            "Skills that work with their own files or scripts. A message one of these is for \
             needs tools:\n{}\n\n",
            with_files.join("\n")
        ));
    }
    // What their tools do: "time" alone says less than "get_current_time
    // (the time in a time zone)".
    let servers: Vec<String> = plugins
        .iter()
        .flat_map(|plugin| {
            plugin
                .servers
                .iter()
                .map(|server| server_line(plugin, server))
        })
        .collect();
    if !servers.is_empty() {
        about.push_str(&format!(
            "Plugins with tools. A message one of their tools is for needs tools:\n{}\n\n",
            servers.join("\n")
        ));
    }
    let earlier = end_of(earlier.trim(), EARLIER_CHARS);
    if !earlier.is_empty() {
        about.push_str(&format!("<chat>\n{earlier}\n</chat>\n\n"));
    }
    let task: String = task.chars().take(MAX_TASK_CHARS).collect();
    ChatRequest {
        messages: vec![
            Message::system(NEEDS),
            Message::user(format!(
                "{about}<message>\n{task}\n</message>\n\nWhat does the message need?"
            )),
        ],
        max_tokens: Some(MAX_TOKENS),
        sampling,
        ..ChatRequest::default()
    }
}

/// One line about a tool server: its tools that are on and what they do, as
/// far as Anvil knows them (it was tried, or set up), or else what its plugin
/// is for.
fn server_line(plugin: &Plugin, server: &ToolServer) -> String {
    let name = &server.spec.name;
    let tools: Vec<String> = server
        .tools_on()
        .take(TOOLS_SHOWN)
        .map(|tool| match first_sentence(&tool.description, TOOL_CHARS) {
            about if about.is_empty() => tool.name.clone(),
            about => format!("{} ({about})", tool.name),
        })
        .collect();
    if tools.is_empty() {
        let about = first_sentence(&plugin.description, 160);
        return match about.is_empty() {
            true => format!("- {name}"),
            false => format!("- {name}: {about}"),
        };
    }
    let more = server.tools_on().count() - tools.len();
    let more = match more {
        0 => String::new(),
        more => format!("; and {more} more"),
    };
    format!("- {name}: {}{more}", tools.join("; "))
}

/// The first sentence of `text`, at most `max` characters, on one line.
fn first_sentence(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = line.find(". ").map_or(line.len(), |at| at + 1);
    let sentence = &line[..end];
    if sentence.chars().count() <= max {
        return sentence.to_string();
    }
    let cut: String = sentence.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

/// Asks the model what `task` needs. Use [`needs_tools_anyway`] first.
pub async fn needs<B: Backend>(
    backend: &B,
    request: &ChatRequest,
    strategy: Strategy,
    cancel: &CancellationToken,
) -> Result<Weighed, StructuredError> {
    let reply = chat_json::<Weighed, _>(backend, request, strategy, cancel, &mut |_| {}).await?;
    Ok(reply.value)
}

/// The last `max` characters of `text`, from the start of a line.
fn end_of(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    let start = text.char_indices().nth(count - max).map_or(0, |(at, _)| at);
    let rest = &text[start..];
    rest.split_once('\n').map_or(rest, |(_, after)| after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tools_description_is_cut_to_its_first_sentence() {
        assert_eq!(
            first_sentence("Reads a file. Then more.", 70),
            "Reads a file."
        );
        assert_eq!(first_sentence("Version 1.2 of it", 70), "Version 1.2 of it");
        assert_eq!(
            first_sentence("Searches   the\nweb", 70),
            "Searches the web"
        );
        assert_eq!(first_sentence("abcdef ghij", 6), "abcdef…");
        assert_eq!(first_sentence("", 6), "");
    }

    #[test]
    fn the_question_names_skills_and_tools() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("tutor");
        std::fs::create_dir_all(skill.join("skills/tutor")).unwrap();
        std::fs::write(
            skill.join("skills/tutor/SKILL.md"),
            "---\nname: tutor\ndescription: Teaches Japanese.\n---\nTeach.",
        )
        .unwrap();
        std::fs::write(
            skill.join(".mcp.json"),
            r#"{"mcpServers": {"clock": {"command": "clock-server"}}}"#,
        )
        .unwrap();
        let filled = dir.path().join("forms");
        std::fs::create_dir_all(filled.join("skills/pdf")).unwrap();
        std::fs::write(
            filled.join("skills/pdf/SKILL.md"),
            "---\nname: pdf\ndescription: Fills in PDF forms.\n---\nRun fill.py.",
        )
        .unwrap();
        std::fs::write(filled.join("skills/pdf/fill.py"), "").unwrap();
        let mut plugins = [Plugin::read(&skill), Plugin::read(&filled)];
        // What it said its tools are, the last time it was tried.
        let tool = |name: &str, description: &str| crate::ToolInfo {
            name: name.into(),
            title: name.into(),
            description: description.into(),
            tokens: 100,
        };
        let clock = &mut plugins[0].servers[0];
        clock.tools = vec![
            tool(
                "get_time",
                "The time in a city.\nGive its   name. Or a zone.",
            ),
            tool("set_alarm", "Wakes you."),
        ];
        clock.off.insert("set_alarm".into());
        let earlier = format!("{}\nUser: hi\nAssistant: hello", "x".repeat(3000));
        let request = needs_request("Translate: hi", &earlier, &plugins, Sampling::default());
        let asked = &request.messages[1].content;
        assert!(asked.contains("- tutor: Teaches Japanese."), "{asked}");
        assert!(
            asked.contains("needs tools:\n- clock: get_time (The time in a city.)\n"),
            "{asked}"
        );
        assert!(!asked.contains("set_alarm"), "{asked}");
        // The skill with a script of its own is one that needs tools.
        let files = asked.find("own files or scripts").unwrap();
        assert!(
            asked.find("- pdf: Fills in PDF forms.").unwrap() > files,
            "{asked}"
        );
        assert!(asked.find("- tutor:").unwrap() < files, "{asked}");
        // Only the end of the chat, from a line's start.
        assert!(
            asked.contains("<chat>\nUser: hi\nAssistant: hello\n</chat>"),
            "{asked}"
        );
        assert!(asked.contains("<message>\nTranslate: hi\n</message>"));
        // Nothing to name: no empty sections.
        let bare = needs_request("hi", "", &[], Sampling::default());
        assert!(!bare.messages[1].content.contains("Skills"));
        assert!(!bare.messages[1].content.contains("<chat>"));
    }

    #[test]
    fn a_command_or_a_file_of_the_project_is_for_the_agent() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(project.join("Cargo.toml"), "").unwrap();
        assert!(needs_tools_anyway("  /quiz lifetimes", project));
        assert!(needs_tools_anyway("what does src/main.rs do?", project));
        assert!(needs_tools_anyway("explain @src/main.rs.", project));
        assert!(needs_tools_anyway("Look at (Cargo.toml)", project));
        assert!(needs_tools_anyway("what's in src/", project));
        // Words that aren't its files.
        assert!(!needs_tools_anyway("Translate: a/b", project));
        assert!(!needs_tools_anyway(
            "What does main.py do? And e.g. this...",
            project
        ));
        assert!(!needs_tools_anyway(
            "src is short for source. ./ .. /",
            project
        ));
    }

    #[test]
    fn the_end_of_a_long_chat() {
        assert_eq!(end_of("short", 10), "short");
        assert_eq!(end_of("aaaa\nbb\ncc", 6), "bb\ncc");
        assert_eq!(end_of("aaaa\nbb\ncc", 4), "cc");
        assert_eq!(end_of("ééééé\nàà", 4), "àà");
    }
}
