//! Which definitions matter most for a task: "task words + usage" (your choice).
//!
//! A definition scores for four things, all visible in [`score`]:
//!
//! | what | points |
//! |------|--------|
//! | the task names it exactly (`parse_config`, `parseConfig`) | 10 |
//! | the task uses words of its name ("parse", "config") | up to 6, by the share of its words |
//! | the task mentions its file (`config.rs`), or a word of its path | 4, or 2 |
//! | other files use its name | up to 5 |
//!
//! Names are matched as text, not resolved: `parse` in two files counts as one
//! name. Aider's repo map does the same; it's simple and works well enough.

use std::collections::{HashMap, HashSet};

use crate::symbols::{Def, FileSymbols};

/// One definition's place in the ranking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scored {
    pub file: usize,
    pub def: usize,
    pub score: f64,
}

/// Words too common in tasks or names to say anything about relevance.
///
/// "run" is here because "run the tests of the anvil-llm crate" made every
/// `fn run` in Anvil outrank the crate it named (the first `anvil map` try).
const STOP_WORDS: [&str; 48] = [
    "the", "and", "for", "with", "that", "this", "from", "into", "make", "sure", "add", "fix",
    "use", "new", "get", "set", "all", "any", "are", "not", "but", "can", "should", "when", "then",
    "what", "how", "does", "has", "have", "test", "tests", "code", "file", "files", "function",
    "bug", "error", "change", "src", "run", "crate", "crates", "project", "please", "why", "where",
    "which",
];

/// Most points for usage, so a helper used everywhere can't outrank what the
/// task asks about.
const MAX_USAGE: f64 = 5.0;

/// Every definition of every file, best first. Ties go to the path, then the
/// line, so the same project and task always give the same order (and the
/// same map, which keeps the cache valid).
pub fn rank(files: &[FileSymbols], task: &str) -> Vec<Scored> {
    let task = Task::new(task);
    let usage = Usage::new(files);
    let mut scored: Vec<Scored> = files
        .iter()
        .enumerate()
        .flat_map(|(file_index, file)| {
            // `move`: the inner closure takes its own copy of `file_index`.
            let (task, usage) = (&task, &usage);
            file.defs
                .iter()
                .enumerate()
                .map(move |(def_index, def)| Scored {
                    file: file_index,
                    def: def_index,
                    score: score(def, &file.path, task, usage),
                })
        })
        .collect();
    scored.sort_by(|a, b| {
        // `total_cmp` orders f64s (NaN included); `then_with` breaks ties.
        b.score
            .total_cmp(&a.score)
            .then_with(|| files[a.file].path.cmp(&files[b.file].path))
            .then_with(|| a.def.cmp(&b.def))
    });
    scored
}

/// The four scores of the table at the top, added up.
fn score(def: &Def, path: &str, task: &Task, usage: &Usage) -> f64 {
    let all_parts = name_parts(&def.name);
    // 1. Named exactly. Only for names of two or more words: a one-word name
    //    like `add` is too easily an ordinary word in the task.
    let exact = if all_parts.len() >= 2 && task.tokens.contains(&def.name.to_lowercase()) {
        10.0
    } else {
        0.0
    };
    // 2. The share of the name's words that the task uses.
    let parts: Vec<&String> = all_parts.iter().filter(|part| meaningful(part)).collect();
    let matched = parts
        .iter()
        .filter(|part| task.words.contains(**part))
        .count();
    let words = if parts.is_empty() {
        0.0
    } else {
        6.0 * matched as f64 / parts.len() as f64
    };
    // 3. The file: by name ("config.rs") or by a word of its path ("config").
    let file_name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let in_path = if task.text.contains(&file_name) {
        4.0
    } else if name_parts(path)
        .iter()
        .any(|part| meaningful(part) && task.words.contains(part))
    {
        2.0
    } else {
        0.0
    };
    exact + words + in_path + usage.of(&def.name)
}

/// What the task says, prepared for matching.
struct Task {
    /// The whole task in lowercase, for finding file names.
    text: String,
    /// Identifier-like pieces, lowercase: "parse_config", "src", "rs".
    tokens: HashSet<String>,
    /// Their meaningful words: "parse", "config".
    words: HashSet<String>,
}

impl Task {
    fn new(text: &str) -> Self {
        let raw: Vec<&str> = text
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|token| !token.is_empty())
            .collect();
        Self {
            text: text.to_lowercase(),
            tokens: raw.iter().map(|token| token.to_lowercase()).collect(),
            words: raw
                .iter()
                .flat_map(|token| name_parts(token))
                .filter(|word| meaningful(word))
                .collect(),
        }
    }
}

/// How widely each name is used.
struct Usage {
    /// Name -> how many files mention it.
    mentioned: HashMap<String, usize>,
    /// Name -> how many files define it.
    defined: HashMap<String, usize>,
}

impl Usage {
    fn new(files: &[FileSymbols]) -> Self {
        let mut mentioned: HashMap<String, usize> = HashMap::new();
        let mut defined: HashMap<String, usize> = HashMap::new();
        for file in files {
            for name in &file.idents {
                *mentioned.entry(name.clone()).or_default() += 1;
            }
            // Each name once per file, however often the file defines it.
            let names: HashSet<&String> = file.defs.iter().map(|def| &def.name).collect();
            for name in names {
                *defined.entry(name.clone()).or_default() += 1;
            }
        }
        Self { mentioned, defined }
    }

    /// Files that use the name without defining it, per file that defines it:
    /// `fmt` or `new`, defined in many files, gets little from each.
    fn of(&self, name: &str) -> f64 {
        if name.chars().count() < 3 {
            return 0.0;
        }
        let mentioned = self.mentioned.get(name).copied().unwrap_or(0);
        let defined = self.defined.get(name).copied().unwrap_or(1).max(1);
        let users = mentioned.saturating_sub(defined);
        (users as f64 / defined as f64).min(MAX_USAGE)
    }
}

/// At least 3 letters and not a stop word.
fn meaningful(word: &str) -> bool {
    word.chars().count() >= 3 && !STOP_WORDS.contains(&word)
}

/// The words of a name, lowercase: `parse_config`, `parseConfig` and
/// `ParseConfig` all give ["parse", "config"]; `HTTPServer` gives ["http",
/// "server"]; a path `src/config.rs` gives ["src", "config", "rs"].
pub fn name_parts(name: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for chunk in name.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = chunk.chars().collect();
        let mut current = String::new();
        for (i, &c) in chars.iter().enumerate() {
            // A new word starts at an uppercase letter after a lowercase one
            // (parse|Config), or at the last capital of a run (HTTP|Server).
            let after_lower = i > 0 && chars[i - 1].is_lowercase();
            let ends_capitals = i > 0
                && chars[i - 1].is_uppercase()
                && chars.get(i + 1).is_some_and(|next| next.is_lowercase());
            if c.is_uppercase() && (after_lower || ends_capitals) && !current.is_empty() {
                parts.push(current.to_lowercase());
                current.clear();
            }
            current.push(c);
        }
        if !current.is_empty() {
            parts.push(current.to_lowercase());
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str) -> Def {
        Def {
            name: name.into(),
            signature: format!("fn {name}()"),
            line: 1,
            parent: None,
        }
    }

    fn file(path: &str, defs: &[&str], idents: &[&str]) -> FileSymbols {
        FileSymbols {
            path: path.into(),
            defs: defs.iter().map(|name| def(name)).collect(),
            idents: idents.iter().map(|name| name.to_string()).collect(),
        }
    }

    /// The ranked names, best first.
    fn names(files: &[FileSymbols], task: &str) -> Vec<String> {
        rank(files, task)
            .iter()
            .map(|s| files[s.file].defs[s.def].name.clone())
            .collect()
    }

    #[test]
    fn names_split_into_words() {
        assert_eq!(name_parts("parse_config"), ["parse", "config"]);
        assert_eq!(name_parts("parseConfig"), ["parse", "config"]);
        assert_eq!(name_parts("HTTPServer"), ["http", "server"]);
        assert_eq!(name_parts("src/config.rs"), ["src", "config", "rs"]);
    }

    #[test]
    fn what_the_task_names_comes_first() {
        let files = [
            // `helper` is used by three other files; `parse_config` by none.
            file("src/util.rs", &["helper"], &["helper"]),
            file(
                "src/config.rs",
                &["parse_config", "load"],
                &["parse_config"],
            ),
            file("src/a.rs", &[], &["helper"]),
            file("src/b.rs", &[], &["helper"]),
            file("src/c.rs", &[], &["helper"]),
        ];
        // parse_config: 10 (named) + 6 (both its words) + 2 (path word "config").
        // helper: 3 (three files use it). load: 2 (only the path word).
        assert_eq!(
            names(&files, "parse_config returns the wrong name"),
            ["parse_config", "helper", "load"]
        );
    }

    #[test]
    fn without_task_words_usage_decides() {
        let files = [
            file("a.rs", &["rarely_used"], &["rarely_used"]),
            file("b.rs", &["widely_used"], &["widely_used"]),
            file("c.rs", &[], &["widely_used", "rarely_used"]),
            file("d.rs", &[], &["widely_used"]),
        ];
        assert_eq!(
            names(&files, "make cargo test pass"),
            ["widely_used", "rarely_used"]
        );
    }

    #[test]
    fn common_words_and_short_names_score_nothing() {
        let files = [file("x.rs", &["add", "fix_test"], &[])];
        for scored in rank(&files, "add a test and fix it") {
            assert_eq!(scored.score, 0.0, "{scored:?}");
        }
    }

    #[test]
    fn the_order_is_the_same_every_time() {
        // All score 0: the path, then the line decides.
        let files = [
            file("b.rs", &["two", "one"], &[]),
            file("a.rs", &["three"], &[]),
        ];
        assert_eq!(names(&files, ""), ["three", "two", "one"]);
    }
}
