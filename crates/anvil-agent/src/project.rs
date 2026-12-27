//! Per-turn project customization. Commands need approval before a hook runs.
use crate::plugins::text::read;
use crate::plugins::{Active, Choice, Moment, Plugin, Skill, ToolServer};
use crate::{AgentEvent, Events};
use anvil_llm::CancellationToken;
use anvil_mcp::Connection;
use anvil_tools::{ToolCall, Toolbox, WebCall};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Project {
    pub guidance: String,
    /// Short skills from plugins, whole: they go right before the task.
    pub(crate) at_hand: String,
    pub notices: Vec<String>,
    rules: Vec<Rule>,
    hooks: Vec<Hook>,
    /// The names of its own skills.
    skills: BTreeSet<String>,
    plugins: Active,
    /// Hooks that failed this run: you hear about each one once.
    failed: std::sync::Mutex<BTreeSet<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Decision {
    Allow,
    Prompt,
    Forbidden,
}

struct Rule {
    pattern: Vec<Vec<String>>,
    decision: Decision,
    global: bool,
}

struct Hook {
    event: String,
    matcher: Option<Regex>,
    command: String,
    timeout: u64,
    source: PathBuf,
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

fn rules(dir: &Path) -> impl Iterator<Item = PathBuf> {
    children(&dir.join("rules"))
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "rules"))
}

fn skills(root: &Path) -> impl Iterator<Item = PathBuf> {
    [".agents/skills", ".codex/skills"]
        .into_iter()
        .flat_map(|dir| children(&root.join(dir)))
        .map(|path| path.join("SKILL.md"))
        .filter(|p| p.is_file())
}

pub fn project_files(root: &Path) -> Vec<PathBuf> {
    skills(root)
        .chain(rules(&root.join(".codex")).filter(|p| !p.ends_with("default.rules")))
        .chain([root.join("AGENTS.override.md")])
        .filter(|p| p.is_file())
        .collect()
}

/// Where your own skills are: your folder, and Codex's.
fn homes() -> (Option<PathBuf>, Option<PathBuf>) {
    let home = std::env::home_dir();
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".codex")));
    (home, codex)
}

/// The repository `root` is in, or `root`.
fn repository(root: &Path) -> &Path {
    root.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(root)
}

/// The folders from the repository down to `root`.
pub(crate) fn layers(root: &Path) -> Vec<&Path> {
    let repo = repository(root);
    let mut layers: Vec<_> = root
        .ancestors()
        .take_while(|p| p.starts_with(repo))
        .collect();
    layers.reverse();
    layers
}

/// Every skill a run in `root` can use, by name. A folder closer to `root`
/// goes first.
fn available(root: &Path, home: Option<&Path>, codex: Option<&Path>) -> BTreeMap<String, PathBuf> {
    let own = home.into_iter().flat_map(skills);
    let codex = codex
        .into_iter()
        .flat_map(|codex| children(&codex.join("skills")))
        .map(|path| path.join("SKILL.md"))
        .filter(|path| path.is_file());
    let project = layers(root).into_iter().flat_map(skills);
    own.chain(codex)
        .chain(project)
        .map(|path| (skill_name(&path), path))
        .collect()
}

/// The skills you can type as `/name` in `root` without any plugin, and
/// whether each is the project's (or else yours, for every project).
pub fn project_skills(root: &Path) -> Vec<(Skill, bool)> {
    let (home, codex) = homes();
    let repo = repository(root);
    available(root, home.as_deref(), codex.as_deref())
        .into_iter()
        .filter_map(|(name, path)| {
            let mut skill = Skill::parse(&read(&path)?, &name);
            skill.name = name;
            Some((skill, path.starts_with(repo)))
        })
        .collect()
}

impl Project {
    pub fn load(root: &Path, task: &str) -> Self {
        let (home, codex) = homes();
        Self::discover(root, task, home.as_deref(), codex.as_deref())
    }

    pub(crate) fn discover(
        root: &Path,
        task: &str,
        home: Option<&Path>,
        codex: Option<&Path>,
    ) -> Self {
        let mut project = Self::default();
        let repo = repository(root);
        if let Some(codex) = codex {
            project.layer(codex, codex, true);
        }
        for dir in layers(root) {
            project.layer(dir, &dir.join(".codex"), false);
        }
        let available = available(root, home, codex);
        project.skills = available.keys().cloned().collect();
        let mut catalog = Vec::new();
        let lower_task = task.to_lowercase();
        let words: Vec<_> = lower_task.split_whitespace().collect();
        for (name, path) in available {
            let named = task
                .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '$' | '/'))
                .any(|word| word.strip_prefix(['$', '/']) == Some(name.as_str()));
            let implied = name.len() >= 4
                && words.windows(name.split('-').count()).any(|words| {
                    words.join("-").trim_matches(|c: char| !c.is_alphanumeric())
                        == name.to_lowercase()
                });
            if named || implied {
                if let Some(body) = read(&path) {
                    project.include(&path, &body);
                }
            } else if path.starts_with(repo)
                && let Some(body) = read(&path)
            {
                let desc = body
                    .lines()
                    .find_map(|line| line.strip_prefix("description:"))
                    .unwrap_or("");
                catalog.push(format!(
                    "{}: {} ({})",
                    name,
                    desc.chars().take(160).collect::<String>(),
                    path.strip_prefix(root).unwrap_or(&path).display()
                ));
            }
        }
        if !catalog.is_empty() {
            project
                .guidance
                .push_str("\nAvailable skills: read the relevant SKILL.md before using a skill.\n");
            project
                .guidance
                .extend(catalog.join("\n").chars().take(2000));
        }
        project
    }

    /// Adds the plugins that are switched on to what the prompt says.
    /// Returns what the task is, if `task` is one of their commands.
    pub(crate) fn plug_in(
        &mut self,
        plugins: Vec<Plugin>,
        choices: BTreeMap<String, Choice>,
        task: &str,
        toolbox: &Toolbox,
        events: &Events,
    ) -> Option<String> {
        self.plugins = Active::new(plugins, choices);
        let start = self.plugins.start(task, &self.skills, toolbox);
        self.guidance.push_str(&start.guidance);
        self.at_hand = start.at_hand;
        for notice in start.notices {
            let _ = events.send(AgentEvent::Problem(notice));
        }
        for (skill, plugin) in start.used {
            let _ = events.send(AgentEvent::SkillUsed { skill, plugin });
        }
        start.task
    }

    /// Runs the hooks of the plugins that are switched on.
    pub(crate) async fn plugin_hooks(
        &self,
        moment: Moment,
        call: Option<&ToolCall>,
        detail: &str,
        toolbox: &Toolbox,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let rule = |command: &str| self.decision(command);
        self.plugins
            .hooks(moment, call, detail, rule, toolbox, events, cancel)
            .await
    }

    /// The plugins' tool servers that may be used, and what's wrong with the
    /// others.
    pub(crate) async fn servers(
        &self,
        project: &Path,
        events: &Events,
        cancel: &CancellationToken,
    ) -> (Vec<(String, ToolServer, Connection)>, Vec<String>) {
        self.plugins.servers(project, events, cancel).await
    }

    /// Completes what the model read, if it's a plugin's file.
    pub(crate) fn after_reading(&self, path: &str, shown: &mut String, toolbox: &Toolbox) {
        self.plugins.after_reading(path, shown, toolbox);
    }

    fn include(&mut self, path: &Path, body: &str) {
        let limit = 14000usize.saturating_sub(self.guidance.chars().count());
        let part: String = body.chars().take(limit).collect();
        if part.len() < body.len() {
            self.notices
                .push(format!("Instruction limit reached in {}.", path.display()));
        }
        if !part.is_empty() {
            self.guidance
                .push_str(&format!("\n{}\n{part}\n", path.display()));
            self.notices.push(format!("Loaded {}", path.display()));
        }
    }

    fn layer(&mut self, dir: &Path, config: &Path, global: bool) {
        for name in ["AGENTS.override.md", "AGENTS.md", "agents.md"] {
            let path = dir.join(name);
            if let Some(body) = read(&path)
                && !body.trim().is_empty()
            {
                self.include(&path, &body);
                break;
            }
        }
        for path in rules(config) {
            if let Some(rules) = read(&path).and_then(|s| parse_rules(&s, global)) {
                self.rules.extend(rules);
            } else {
                self.notices.push(format!(
                    "Unsupported rule in {}. Commands require approval.",
                    path.display()
                ));
                self.rules.push(Rule {
                    pattern: vec![],
                    decision: Decision::Prompt,
                    global,
                });
            }
        }
        for path in [config.join("hooks.json"), config.join("config.toml")] {
            let Some(text) = read(&path) else {
                continue;
            };
            let value = if path.ends_with("config.toml") {
                toml::from_str::<toml::Value>(&text)
                    .ok()
                    .and_then(|v| serde_json::to_value(v).ok())
            } else {
                serde_json::from_str(&text).ok()
            };
            let Some(value) = value else {
                self.notices.push(format!("Invalid {}", path.display()));
                continue;
            };
            if let Some(instructions) = value["developer_instructions"].as_str() {
                self.include(&path, instructions);
            }
            let Some(groups) = value["hooks"].as_object() else {
                continue;
            };
            for (event, groups) in groups {
                for group in groups.as_array().into_iter().flatten() {
                    let matcher = match group["matcher"].as_str() {
                        None | Some("*" | "") => None,
                        Some(pattern) => match Regex::new(pattern) {
                            Ok(re) => Some(re),
                            Err(_) => {
                                self.notices
                                    .push(format!("Invalid hook matcher in {}", path.display()));
                                continue;
                            }
                        },
                    };
                    for hook in group["hooks"].as_array().into_iter().flatten() {
                        if hook["type"] != "command" {
                            continue;
                        }
                        if let Some(command) = hook["command"].as_str() {
                            self.hooks.push(Hook {
                                event: event.clone(),
                                matcher: matcher.clone(),
                                command: command.into(),
                                timeout: hook["timeout"].as_u64().unwrap_or(30).clamp(1, 300),
                                source: path.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    pub fn decision(&self, command: &str) -> Option<Decision> {
        if self.rules.is_empty() {
            return None;
        }
        let Some(words) = shlex::split(command) else {
            return Some(Decision::Prompt);
        };
        let complex = command.contains([';', '&', '|', '$', '<', '>', '\n', char::from(96)]);
        self.rules
            .iter()
            .filter(|rule| {
                rule.pattern.len() <= words.len()
                    && rule
                        .pattern
                        .iter()
                        .zip(&words)
                        .all(|(choices, word)| choices.contains(word))
            })
            .map(|rule| {
                if rule.decision == Decision::Allow && (!rule.global || complex) {
                    // Project files cannot grant themselves permission.
                    Decision::Prompt
                } else {
                    rule.decision
                }
            })
            .chain(complex.then_some(Decision::Prompt))
            .max()
    }

    pub async fn hooks(
        &self,
        event: &str,
        call: Option<&ToolCall>,
        detail: &str,
        toolbox: &Toolbox,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let extra;
        let name = match call {
            Some(ToolCall::RunCommand { .. }) => "Bash",
            Some(ToolCall::Edit { .. }) => "Edit",
            Some(ToolCall::ReadFile { .. }) => "Read",
            Some(ToolCall::ListDir { .. }) => "Glob",
            Some(ToolCall::Search { .. }) => "Grep",
            Some(ToolCall::Web(WebCall::WebSearch { .. })) => "WebSearch",
            Some(ToolCall::Web(WebCall::WebRead { .. })) => "WebFetch",
            Some(call @ ToolCall::Plugin(_)) => call.name(),
            Some(ToolCall::Memory(_)) => "remember",
            Some(
                call @ (ToolCall::Documents(_) | ToolCall::Reminders(_) | ToolCall::Flashcards(_)),
            ) => call.name(),
            Some(ToolCall::Delegate(_)) => "Task",
            Some(ToolCall::Extra(call)) => {
                extra = format!("mcp__{}", call.name);
                &extra
            }
            None => "",
        };
        let mut context = String::new();
        for hook in self.hooks.iter().filter(|h| h.event == event) {
            if let Some(re) = &hook.matcher
                && !re.is_match(name)
                && !call.is_some_and(|c| re.is_match(c.name()))
            {
                continue;
            }
            if self.decision(&hook.command) == Some(Decision::Forbidden) {
                return Err("Hook forbidden by command rules.".into());
            }
            let text = format!(
                "{} hook from {}\n{}",
                event,
                hook.source.display(),
                hook.command
            );
            if !confirm(events, cancel, text).await {
                return Err(format!("{event} hook declined."));
            }
            let mut input = json!({"hook_event_name": event, "cwd": toolbox.project(), "tool_name": name, "tool_input":call});
            if event == "UserPromptSubmit" {
                input["prompt"] = json!(detail);
            }
            if event == "PostToolUse" {
                input["tool_response"] = json!(detail);
            }
            if event == "Stop" {
                input["last_assistant_message"] = json!(detail);
            }
            let output = toolbox
                .hook(
                    &hook.command,
                    input.to_string().into_bytes(),
                    hook.timeout,
                    &[],
                    cancel,
                )
                .await
                .map_err(|e| e.to_string())?;
            // As in Claude Code and Codex: 2 blocks, and any other failure
            // (a program that isn't installed, a bug) is no reason to stop.
            if output.exit_code == Some(2) {
                return Err(format!("{event}: {} {}", output.summary, output.text));
            }
            if output.exit_code != Some(0) {
                let first = self
                    .failed
                    .lock()
                    .is_ok_and(|mut failed| failed.insert(hook.command.clone()));
                if first {
                    let said = output.text.lines().find(|line| !line.trim().is_empty());
                    let _ = events.send(AgentEvent::Problem(format!(
                        "The {event} hook `{}` from {} failed ({}{}), so Anvil goes on without \
                         it.",
                        hook.command,
                        hook.source.display(),
                        output.summary,
                        said.map_or(String::new(), |said| format!(": {}", said.trim()))
                    )));
                }
                continue;
            }
            if let Ok(result) = serde_json::from_str::<Value>(&output.text) {
                let specific = &result["hookSpecificOutput"];
                if result["continue"] == false
                    || result["decision"] == "block"
                    || specific["permissionDecision"] == "deny"
                {
                    return Err(result["reason"]
                        .as_str()
                        .or(specific["permissionDecisionReason"].as_str())
                        .unwrap_or("Blocked by hook")
                        .into());
                }
                if let Some(text) = specific["additionalContext"].as_str() {
                    context.push_str(text);
                }
            } else {
                context.push_str(&output.text);
            }
        }
        Ok(context.chars().take(3000).collect())
    }
}

pub async fn confirm(events: &Events, cancel: &CancellationToken, text: String) -> bool {
    let (answer, rx) = tokio::sync::oneshot::channel();
    let _ = events.send(AgentEvent::Confirm { text, answer });
    tokio::select! { _ = cancel.cancelled() => false, result = rx => result.unwrap_or(false) }
}

fn skill_name(path: &Path) -> String {
    if let Ok(file) = fs::File::open(path) {
        use std::io::{BufRead, BufReader};
        let mut lines = BufReader::new(file).lines().map_while(Result::ok);
        if lines.next().as_deref() == Some("---") {
            for line in lines.take(32).take_while(|line| line.trim() != "---") {
                if let Some(name) = line.strip_prefix("name:") {
                    let name = name.trim().trim_matches(['"', char::from(39)]);
                    if !name.is_empty() {
                        return name.to_owned();
                    }
                }
            }
        }
    }
    path.parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

// Parse literal prefix_rule calls without evaluating Starlark. Convert the
// keyword arguments to a TOML table, preserving quoted text and nested lists.
fn parse_rules(text: &str, global: bool) -> Option<Vec<Rule>> {
    let mut rules = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut comment = false;
    let mut depth = 0usize;
    let mut body = String::new();
    let mut in_rule = false;
    for c in text.chars() {
        if comment {
            comment = c != '\n';
            continue;
        }
        if let Some(q) = quote {
            body.push(c);
            if !escaped && c == q {
                quote = None;
            }
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '#' => comment = true,
            '\'' | '"' => {
                quote = Some(c);
                body.push(c);
            }
            '(' if !in_rule && body.trim() == "prefix_rule" => {
                body.clear();
                in_rule = true;
            }
            '[' => {
                depth += 1;
                body.push(c);
            }
            ']' => {
                depth = depth.checked_sub(1)?;
                body.push(c);
            }
            ',' if depth == 0 => body.push('\n'),
            ')' if in_rule && depth == 0 => {
                let table: toml::Table = toml::from_str(&body).ok()?;
                let mut pattern = Vec::new();
                for entry in table.get("pattern")?.as_array()? {
                    let choices = if let Some(s) = entry.as_str() {
                        vec![s.to_string()]
                    } else {
                        entry
                            .as_array()?
                            .iter()
                            .map(|v| v.as_str().map(String::from))
                            .collect::<Option<Vec<_>>>()?
                    };
                    if choices.is_empty() {
                        return None;
                    }
                    pattern.push(choices);
                }
                if pattern.is_empty() {
                    return None;
                }
                let decision = match table
                    .get("decision")
                    .and_then(|d| d.as_str())
                    .unwrap_or("allow")
                {
                    "allow" => Decision::Allow,
                    "prompt" => Decision::Prompt,
                    "forbidden" => Decision::Forbidden,
                    _ => return None,
                };
                rules.push(Rule {
                    pattern,
                    decision,
                    global,
                });
                body.clear();
                in_rule = false;
            }
            _ => body.push(c),
        }
    }
    (!in_rule && body.trim().is_empty()).then_some(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_skill_saved_with_windows_line_endings_is_described() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        let folder = root.path().join(".agents/skills/crlf-skill");
        fs::create_dir_all(&folder).unwrap();
        let text = "---\r\nname: crlf-skill\r\ndescription: Checks it.\r\n---\r\nSteps.\r\n";
        fs::write(folder.join("SKILL.md"), text).unwrap();
        let skills = project_skills(root.path());
        let (skill, own) = skills.iter().find(|(s, _)| s.name == "crlf-skill").unwrap();
        assert_eq!(skill.description, "Checks it.");
        assert!(own);
    }

    #[test]
    fn restrictive_prefix_wins_over_a_broader_rule() {
        let rules = parse_rules(
            r#"
            prefix_rule(pattern=["git"], decision="allow")
            prefix_rule(
                pattern = ["git", ["push", "reset"]], # include both commands
                decision = "forbidden",
                justification = "Use a review, please.",
            )
        "#,
            true,
        )
        .unwrap();
        let project = Project {
            rules,
            ..Default::default()
        };
        assert_eq!(
            project.decision("git push origin"),
            Some(Decision::Forbidden)
        );
        assert_eq!(project.decision("git status"), Some(Decision::Allow));
        assert_eq!(
            project.decision("git status && test"),
            Some(Decision::Prompt)
        );
        assert_eq!(project.decision("gitx push"), None);
    }
}
