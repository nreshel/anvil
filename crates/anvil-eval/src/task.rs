//! One eval task: its folder, its `task.toml`, and the files it starts with.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{EvalError, io};

/// `task.toml`, as written. Every field is explained in evals/README.md.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFile {
    prompt: String,
    #[serde(default)]
    verify: String,
    check: String,
    #[serde(default)]
    unchanged: Vec<String>,
    #[serde(default)]
    answer_contains: Vec<String>,
    #[serde(default)]
    allow: Vec<String>,
    max_steps: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Task {
    /// The folder's name: "fix-off-by-one".
    pub name: String,
    pub dir: PathBuf,
    pub prompt: String,
    /// The agent's check after each edit; `None` for none.
    pub verify: Option<String>,
    /// Judges the result: exit code 0 is success.
    pub check: String,
    pub unchanged: Vec<String>,
    pub answer_contains: Vec<String>,
    pub allow: Vec<String>,
    pub max_steps: Option<u32>,
}

/// Every task in `tasks` (evals/tasks), sorted by name.
pub fn load_all(tasks: &Path) -> Result<Vec<Task>, EvalError> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(tasks).map_err(io(tasks))? {
        let dir = entry.map_err(io(tasks))?.path();
        if dir.join("task.toml").is_file() {
            found.push(Task::load(&dir)?);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

impl Task {
    pub fn load(dir: &Path) -> Result<Self, EvalError> {
        let path = dir.join("task.toml");
        let text = std::fs::read_to_string(&path).map_err(io(&path))?;
        let file: TaskFile = toml::from_str(&text).map_err(|source| EvalError::Toml {
            path: path.clone(),
            source,
        })?;
        let invalid = |problem: &str| EvalError::Invalid {
            path: path.clone(),
            problem: problem.to_string(),
        };
        if file.prompt.trim().is_empty() {
            return Err(invalid("prompt is empty"));
        }
        if file.check.trim().is_empty() {
            return Err(invalid("check is empty: nothing would judge the result"));
        }
        if !dir.join("repo").is_dir() {
            return Err(invalid("there is no repo/ folder next to it"));
        }
        let name = dir
            .file_name()
            .map_or(String::new(), |name| name.to_string_lossy().into_owned());
        let verify = file.verify.trim();
        Ok(Self {
            name,
            dir: dir.to_path_buf(),
            prompt: file.prompt,
            verify: (!verify.is_empty()).then(|| verify.to_string()),
            check: file.check,
            unchanged: file.unchanged,
            answer_contains: file.answer_contains,
            allow: file.allow,
            max_steps: file.max_steps,
        })
    }

    /// Copies the starting project (`repo/`) into the empty folder `into`.
    pub fn prepare(&self, into: &Path) -> Result<(), EvalError> {
        copy_tree(&self.dir.join("repo"), into)
    }

    /// Copies the hidden tests over the result, before the check.
    pub fn add_hidden(&self, into: &Path) -> Result<(), EvalError> {
        copy_tree(&self.dir.join("hidden"), into)
    }

    /// Copies the reference solution over the project (`--self-test`).
    pub fn add_solution(&self, into: &Path) -> Result<(), EvalError> {
        copy_tree(&self.dir.join("solution"), into)
    }

    /// The `unchanged` files that aren't byte-for-byte as in `repo/`.
    pub fn changed(&self, work: &Path) -> Vec<String> {
        self.unchanged
            .iter()
            .filter(|path| {
                let before = std::fs::read(self.dir.join("repo").join(path)).ok();
                let after = std::fs::read(work.join(path)).ok();
                before.is_none() || before != after
            })
            .cloned()
            .collect()
    }

    /// The `answer_contains` the summary is missing (ignoring case).
    pub fn missing_answers(&self, summary: &str) -> Vec<String> {
        let summary = summary.to_lowercase();
        self.answer_contains
            .iter()
            .filter(|answer| !summary.contains(&answer.to_lowercase()))
            .cloned()
            .collect()
    }
}

/// Copies every file under `from` into `to` (which may already have files).
/// No `from` folder: nothing to copy.
///
/// Read and written, not `fs::copy`: on Windows `fs::copy` keeps the file's
/// old modification time. Cargo compares those times with its build's, so an
/// old time can make it reuse a binary from an earlier run of the same task
/// (Milestone 6 found that). Written files get the time of writing.
fn copy_tree(from: &Path, to: &Path) -> Result<(), EvalError> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to).map_err(io(to))?;
    for entry in std::fs::read_dir(from).map_err(io(from))? {
        let source = entry.map_err(io(from))?.path();
        let Some(name) = source.file_name() else {
            continue;
        };
        let target = to.join(name);
        if source.is_dir() {
            copy_tree(&source, &target)?;
        } else {
            let bytes = std::fs::read(&source).map_err(io(&source))?;
            std::fs::write(&target, bytes).map_err(io(&target))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real suite, in evals/tasks: every task must load. A typo in a
    /// task.toml fails here, not in the middle of an eval run.
    #[test]
    fn every_eval_task_loads() {
        let tasks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/tasks");
        let all = load_all(&tasks).unwrap();
        assert!(all.len() >= 10, "{} tasks", all.len());
        for task in &all {
            assert!(
                task.dir.join("solution").is_dir(),
                "{}: no solution/",
                task.name
            );
            for path in &task.unchanged {
                assert!(
                    task.dir.join("repo").join(path).is_file(),
                    "{}: unchanged file {path} isn't in repo/",
                    task.name
                );
            }
        }
    }

    fn task_in(dir: &Path, toml: &str) -> Task {
        std::fs::create_dir_all(dir.join("repo/src")).unwrap();
        std::fs::write(dir.join("repo/src/a.txt"), "one\n").unwrap();
        std::fs::create_dir_all(dir.join("hidden/tests")).unwrap();
        std::fs::write(dir.join("hidden/tests/h.txt"), "hidden\n").unwrap();
        std::fs::write(dir.join("task.toml"), toml).unwrap();
        Task::load(dir).unwrap()
    }

    #[test]
    fn a_task_is_prepared_judged_and_checked() {
        let root = tempfile::tempdir().unwrap();
        let task = task_in(
            &root.path().join("t"),
            "prompt = \"p\"\ncheck = \"true\"\nunchanged = [\"src/a.txt\"]\n\
             answer_contains = [\"28\", \"Divisors\"]\n",
        );
        assert_eq!(task.name, "t");
        assert_eq!(task.verify, None);

        let work = root.path().join("work");
        task.prepare(&work).unwrap();
        assert!(work.join("src/a.txt").is_file());
        assert!(!work.join("tests").exists());
        assert!(task.changed(&work).is_empty());

        std::fs::write(work.join("src/a.txt"), "two\n").unwrap();
        assert_eq!(task.changed(&work), ["src/a.txt"]);

        task.add_hidden(&work).unwrap();
        assert!(work.join("tests/h.txt").is_file());
        // No solution/ folder: nothing happens.
        task.add_solution(&work).unwrap();

        assert_eq!(
            task.missing_answers("It returns 28 (the divisors' sum)."),
            Vec::<String>::new()
        );
        assert_eq!(task.missing_answers("It returns 27"), ["28", "Divisors"]);
    }

    #[test]
    fn mistakes_in_a_task_are_caught() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("bad");
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        for (toml, expected) in [
            ("prompt = \"p\"\ncheck = \"  \"\n", "check is empty"),
            ("prompt = \"\"\ncheck = \"true\"\n", "prompt is empty"),
            (
                "prompt = \"p\"\ncheck = \"true\"\ncheckk = 1\n",
                "unknown field",
            ),
        ] {
            std::fs::write(dir.join("task.toml"), toml).unwrap();
            let error = Task::load(&dir).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}
