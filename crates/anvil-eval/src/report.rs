//! What an eval run measured, saved as JSON, summed up, and compared.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{EvalError, io};

/// One run of one task.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    pub task: String,
    /// 1, 2, ... when a task runs more than once.
    pub run: u32,
    pub passed: bool,
    /// Why it failed; empty if it passed.
    pub problems: Vec<String>,
    /// How the agent's run ended: "finished", "stuck: ...", ...
    pub outcome: String,
    pub steps: u32,
    /// Model replies (a step can take more than one: retries).
    pub replies: u32,
    pub prompt_tokens: u64,
    /// Of the prompt tokens, how many the server had in its cache.
    pub cached_tokens: u64,
    pub generated_tokens: u64,
    /// The agent's run, from start to end (not the judging).
    pub seconds: f64,
    /// Of that, waiting for the model.
    pub model_seconds: f64,
    /// Commands refused because they would have needed your yes.
    pub refused: u32,
}

/// One `anvil eval`: what ran, where, and every result.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// Names the run in the file name and comparisons ("baseline", "gpt-oss-20b").
    pub label: String,
    pub profile: String,
    pub model: String,
    /// Anvil's commit, so a result can be traced to the code that made it.
    pub commit: String,
    /// When it started, in seconds since 1970.
    pub started: u64,
    pub results: Vec<RunResult>,
}

/// The numbers that matter, over a set of runs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Summary {
    pub runs: usize,
    pub passed: usize,
    /// Mean per run.
    pub steps: f64,
    pub tokens: f64,
    pub generated: f64,
    pub seconds: f64,
    /// Share of prompt tokens served from the server's cache (0 to 1).
    pub cached: f64,
}

impl Summary {
    fn of<'a>(results: impl IntoIterator<Item = &'a RunResult>) -> Self {
        let results: Vec<&RunResult> = results.into_iter().collect();
        let runs = results.len();
        if runs == 0 {
            return Self::default();
        }
        let n = runs as f64;
        let sum = |f: fn(&RunResult) -> f64| results.iter().map(|r| f(r)).sum::<f64>();
        let prompt = sum(|r| r.prompt_tokens as f64);
        let generated = sum(|r| r.generated_tokens as f64);
        Self {
            runs,
            passed: results.iter().filter(|r| r.passed).count(),
            steps: sum(|r| f64::from(r.steps)) / n,
            tokens: (prompt + generated) / n,
            generated: generated / n,
            seconds: sum(|r| r.seconds) / n,
            cached: if prompt > 0.0 {
                sum(|r| r.cached_tokens as f64) / prompt
            } else {
                0.0
            },
        }
    }

    /// Passed runs, as a share (0 to 1).
    pub fn rate(&self) -> f64 {
        if self.runs == 0 {
            0.0
        } else {
            self.passed as f64 / self.runs as f64
        }
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} of {} runs passed ({:.0}%) · per run: {:.1} steps, {:.0} tokens ({:.0} generated), \
             {:.0} s · {:.0}% of prompt tokens from the cache",
            self.passed,
            self.runs,
            self.rate() * 100.0,
            self.steps,
            self.tokens,
            self.generated,
            self.seconds,
            self.cached * 100.0
        )
    }
}

impl Report {
    pub fn summary(&self) -> Summary {
        Summary::of(&self.results)
    }

    /// Each task's results, by task name.
    fn by_task(&self) -> BTreeMap<&str, Vec<&RunResult>> {
        let mut tasks: BTreeMap<&str, Vec<&RunResult>> = BTreeMap::new();
        for result in &self.results {
            tasks.entry(&result.task).or_default().push(result);
        }
        tasks
    }

    /// Saves to `dir/<label>-<started>.json` and returns the path.
    pub fn save(&self, dir: &Path) -> Result<PathBuf, EvalError> {
        std::fs::create_dir_all(dir).map_err(io(dir))?;
        let safe: String = self
            .label
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = dir.join(format!("{safe}-{}.json", self.started));
        let json = serde_json::to_string_pretty(self).map_err(|source| EvalError::Json {
            path: path.clone(),
            source,
        })?;
        std::fs::write(&path, json + "\n").map_err(io(&path))?;
        Ok(path)
    }

    pub fn load(path: &Path) -> Result<Self, EvalError> {
        let text = std::fs::read_to_string(path).map_err(io(path))?;
        serde_json::from_str(&text).map_err(|source| EvalError::Json {
            path: path.to_path_buf(),
            source,
        })
    }

    /// This report next to an earlier one, task by task (only the tasks both ran).
    pub fn compare(&self, baseline: &Report) -> Comparison {
        let (before, after) = (baseline.by_task(), self.by_task());
        let mut rows = Vec::new();
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for (task, results) in &after {
            if let Some(earlier) = before.get(task) {
                rows.push(Row {
                    task: task.to_string(),
                    before: Summary::of(earlier.iter().copied()),
                    after: Summary::of(results.iter().copied()),
                });
                old.extend(earlier.iter().copied());
                new.extend(results.iter().copied());
            }
        }
        Comparison {
            baseline: baseline.label.clone(),
            rows,
            before: Summary::of(old),
            after: Summary::of(new),
        }
    }
}

/// One task in a comparison.
#[derive(Debug, Clone)]
pub struct Row {
    pub task: String,
    pub before: Summary,
    pub after: Summary,
}

#[derive(Debug, Clone)]
pub struct Comparison {
    pub baseline: String,
    pub rows: Vec<Row>,
    pub before: Summary,
    pub after: Summary,
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{:<20} {:>8} {:>8}   tokens per run",
            "task", "before", "after"
        )?;
        for row in &self.rows {
            let mark = match row.after.rate().total_cmp(&row.before.rate()) {
                std::cmp::Ordering::Greater => "better",
                std::cmp::Ordering::Less => "WORSE",
                std::cmp::Ordering::Equal => "",
            };
            writeln!(
                f,
                "{:<20} {:>8} {:>8}   {:>6.0} -> {:<6.0} {mark}",
                row.task,
                format!("{}/{}", row.before.passed, row.before.runs),
                format!("{}/{}", row.after.passed, row.after.runs),
                row.before.tokens,
                row.after.tokens,
            )?;
        }
        writeln!(f, "before ({}): {}", self.baseline, self.before)?;
        write!(f, "after:  {}", self.after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(task: &str, passed: bool, steps: u32, prompt: u64, cached: u64) -> RunResult {
        RunResult {
            task: task.to_string(),
            run: 1,
            passed,
            steps,
            prompt_tokens: prompt,
            cached_tokens: cached,
            generated_tokens: 100,
            seconds: 10.0,
            ..RunResult::default()
        }
    }

    fn report(label: &str, results: Vec<RunResult>) -> Report {
        Report {
            label: label.to_string(),
            started: 1_800_000_000,
            results,
            ..Report::default()
        }
    }

    #[test]
    fn the_summary_adds_up() {
        let summary = report(
            "x",
            vec![
                result("a", true, 4, 1000, 800),
                result("b", false, 8, 3000, 1200),
            ],
        )
        .summary();
        assert_eq!((summary.runs, summary.passed), (2, 1));
        assert_eq!(summary.rate(), 0.5);
        assert_eq!(summary.steps, 6.0);
        assert_eq!(summary.tokens, 2100.0);
        assert_eq!(summary.cached, 0.5);
        assert!(summary.to_string().starts_with("1 of 2 runs passed (50%)"));
        // Nothing ran: zeros, not a division by zero.
        assert_eq!(Report::default().summary().rate(), 0.0);
    }

    #[test]
    fn reports_compare_task_by_task() {
        let before = report(
            "base",
            vec![
                result("a", false, 5, 100, 0),
                result("b", true, 5, 100, 0),
                result("gone", true, 5, 100, 0),
            ],
        );
        let after = report(
            "new",
            vec![
                result("a", true, 5, 100, 0),
                result("b", false, 5, 100, 0),
                result("new", true, 5, 100, 0),
            ],
        );
        let comparison = after.compare(&before);
        // Only the tasks both ran.
        let tasks: Vec<&str> = comparison.rows.iter().map(|r| r.task.as_str()).collect();
        assert_eq!(tasks, ["a", "b"]);
        let text = comparison.to_string();
        assert!(text.contains("better"), "{text}");
        assert!(text.contains("WORSE"), "{text}");
        assert_eq!((comparison.before.passed, comparison.after.passed), (1, 1));
    }

    #[test]
    fn a_report_survives_saving() {
        let dir = tempfile::tempdir().unwrap();
        let saved = report("my label/1", vec![result("a", true, 3, 10, 5)]);
        let path = saved.save(dir.path()).unwrap();
        assert!(
            path.ends_with("my_label_1-1800000000.json"),
            "{}",
            path.display()
        );
        let loaded = Report::load(&path).unwrap();
        assert_eq!(loaded.results, saved.results);
        assert_eq!(loaded.label, "my label/1");
    }
}
