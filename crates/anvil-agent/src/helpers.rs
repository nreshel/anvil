//! Helpers: other agents this one can hand a job to (`delegate`). Each starts
//! with an empty context and the same tools, works on its own, and reports
//! back in a few lines, so the agent that asked keeps only what it found.
//!
//! There's always a general helper. Your own agents add to it: a Markdown
//! file each in `.agents/agents/` (`reviewer.md`), in your home folder for
//! every project or in the project's folders, the one closest to the project
//! first, as skills are found. Its head says what it's for; its body is what
//! the helper is told:
//!
//! ```markdown
//! ---
//! name: reviewer
//! description: Reviews a change for bugs and missing tests. Use after an edit.
//! edits: false
//! steps: 12
//! ---
//! You review code changes. Read the changed files and the code that calls
//! them. Report real bugs first, then missing tests.
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::plugins::text;
use crate::project;

/// Where your own agents are, in your home folder and in the project's.
const FOLDER: &str = ".agents/agents";
/// The most steps a helper takes, unless its file says otherwise.
pub const STEPS: u32 = 12;
/// Your agents listed in the system prompt, at most: each costs tokens in
/// every request.
const LISTED: usize = 12;

/// One of your own agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper {
    /// What the agent names it by: one word.
    pub name: String,
    /// What it's for, and when to use it.
    pub description: String,
    /// What it's told, after Anvil's own instructions.
    pub instructions: String,
    /// It may change files, if the task may.
    pub edits: bool,
    /// The most steps it takes.
    pub steps: u32,
    /// Its file.
    pub path: PathBuf,
}

impl Helper {
    /// An agent from its file. `None` without a description: the agent
    /// couldn't tell when to use it.
    pub fn parse(text: &str, path: &Path) -> Option<Self> {
        let (head, body) = text::split(text);
        let get = |key: &str| head.get(key).map(|value| value.trim().to_string());
        let own = path.file_stem()?.to_string_lossy().into_owned();
        let name =
            get("name").filter(|name| !name.is_empty() && !name.contains(char::is_whitespace));
        let description = get("description").filter(|text| !text.is_empty())?;
        let steps = get("steps")
            .and_then(|steps| steps.parse().ok())
            .filter(|&steps| steps > 0);
        Some(Self {
            name: name.unwrap_or(own),
            description,
            instructions: body.trim().to_string(),
            edits: get("edits").is_some_and(|edits| edits == "true"),
            steps: steps.unwrap_or(STEPS),
            path: path.to_owned(),
        })
    }
}

/// Your agents for a run in `root`, by name: yours from `home`, then the
/// project's folders from the repository down, a closer one replacing one
/// of the same name.
pub fn helpers(root: &Path, home: Option<&Path>) -> Vec<Helper> {
    let folders = home.into_iter().chain(project::layers(root));
    let mut found = BTreeMap::new();
    for folder in folders {
        let mut files: Vec<_> = std::fs::read_dir(folder.join(FOLDER))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
            .collect();
        files.sort();
        for file in files {
            let helper = text::read(&file).and_then(|text| Helper::parse(&text, &file));
            if let Some(helper) = helper {
                found.insert(helper.name.clone(), helper);
            }
        }
    }
    found.into_values().collect()
}

/// Your agents for a run in `root`, with your home folder's.
pub fn find(root: &Path) -> Vec<Helper> {
    helpers(root, std::env::home_dir().as_deref())
}

/// For the system prompt: what `delegate` is for, and your agents.
pub(crate) fn guidance(helpers: &[Helper]) -> String {
    let mut text = String::from(
        "\ndelegate hands one job to a helper: another agent that starts with an empty \
         context, uses the same tools, and reports back in a few lines. Use it for a job \
         that takes many reads, such as finding where something is done across the \
         project, so your own context keeps only the answer. Give it everything it needs \
         in the task; it sees nothing else. Don't delegate what one or two reads do.\n",
    );
    if !helpers.is_empty() {
        text.push_str("Helpers you can name as its agent (leave agent out for a general one):\n");
        for helper in helpers.iter().take(LISTED) {
            let description: String = helper.description.chars().take(200).collect();
            text.push_str(&format!("- {}: {description}\n", helper.name));
        }
    }
    text
}

/// What a helper is told, before the project's own instructions: who asked,
/// and that its summary is its report. Then your agent's instructions.
pub(crate) fn role(helper: Option<&Helper>) -> String {
    let mut text = String::from(
        "\nYou are a helper: another agent handed you this task. Work on it alone; nobody \
         else sees your steps. When you have what was asked, use done: its summary is \
         your whole report to that agent, so put your findings there, short and exact, \
         with file paths and line numbers.\n",
    );
    if let Some(helper) = helper
        && !helper.instructions.is_empty()
    {
        text.push_str(&format!(
            "\nYour instructions, as {}:\n{}\n",
            helper.name, helper.instructions
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(folder: &Path, name: &str, text: &str) {
        let dir = folder.join(FOLDER);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    const REVIEWER: &str = "---\nname: reviewer\ndescription: Reviews a change.\nedits: false\nsteps: 5\n---\nRead the changed files.\n";

    #[test]
    fn this_repository_s_reviewer_is_found_as_written() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let found = helpers(&root, None);
        let reviewer = found
            .iter()
            .find(|helper| helper.name == "reviewer")
            .unwrap();
        assert!(reviewer.description.starts_with("Reviews changed code"));
        assert!(!reviewer.edits);
        assert_eq!(reviewer.steps, 12);
        assert!(
            reviewer
                .instructions
                .starts_with("You review a code change.")
        );
        assert!(reviewer.instructions.ends_with("list the files you read."));
    }

    #[test]
    fn an_agent_is_read_from_its_file() {
        let helper = Helper::parse(REVIEWER, Path::new("x/reviewer.md")).unwrap();
        assert_eq!(helper.name, "reviewer");
        assert_eq!(helper.description, "Reviews a change.");
        assert_eq!(helper.instructions, "Read the changed files.");
        assert_eq!((helper.edits, helper.steps), (false, 5));

        // The file's name, the usual steps, no edits; none without a description.
        let plain = "---\ndescription: Finds things.\n---\nLook.\n";
        let finder = Helper::parse(plain, Path::new("x/finder.md")).unwrap();
        assert_eq!(
            (finder.name.as_str(), finder.edits, finder.steps),
            ("finder", false, STEPS)
        );
        let editor = Helper::parse("---\ndescription: d\nedits: true\n---\n", Path::new("e.md"));
        assert!(editor.unwrap().edits);
        assert_eq!(Helper::parse("Just text.", Path::new("x/nothing.md")), None);
    }

    #[test]
    fn an_agent_saved_with_windows_line_endings_is_found() {
        let project = tempfile::tempdir().unwrap();
        write(
            project.path(),
            "reviewer.md",
            &format!("\u{feff}{REVIEWER}Then report.\n").replace('\n', "\r\n"),
        );
        let found = helpers(project.path(), None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].description, "Reviews a change.");
        assert_eq!(found[0].steps, 5);
        assert_eq!(
            found[0].instructions,
            "Read the changed files.\nThen report."
        );
    }

    #[test]
    fn the_project_s_agent_goes_before_yours_of_the_same_name() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join(".git")).unwrap();
        write(
            home.path(),
            "reviewer.md",
            "---\nname: reviewer\ndescription: Yours.\n---\n",
        );
        write(
            home.path(),
            "writer.md",
            "---\ndescription: Writes docs.\n---\n",
        );
        write(project.path(), "review.md", REVIEWER);
        write(project.path(), "notes.txt", "not an agent");
        let found = helpers(project.path(), Some(home.path()));
        let named: Vec<_> = found
            .iter()
            .map(|helper| (helper.name.as_str(), helper.description.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("reviewer", "Reviews a change."),
                ("writer", "Writes docs.")
            ]
        );
    }

    #[test]
    fn the_prompt_lists_your_agents_and_tells_a_helper_how_to_report() {
        let reviewer = Helper::parse(REVIEWER, Path::new("reviewer.md")).unwrap();
        let text = guidance(std::slice::from_ref(&reviewer));
        assert!(
            text.contains("delegate hands one job to a helper"),
            "{text}"
        );
        assert!(text.contains("- reviewer: Reviews a change."), "{text}");
        assert!(!guidance(&[]).contains("Helpers you can name"));
        let role = role(Some(&reviewer));
        assert!(role.contains("its summary is your whole report"), "{role}");
        assert!(
            role.ends_with("Your instructions, as reviewer:\nRead the changed files.\n"),
            "{role}"
        );
    }
}
