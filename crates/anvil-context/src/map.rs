//! The repo map (design rule 5): the project's packages and its most relevant
//! definitions, one line each, cut to fit a token budget.
//!
//! ```text
//! Packages:
//! - crates/anvil-llm/Cargo.toml: Rust package anvil-llm
//!
//! crates/anvil-llm/src/lib.rs
//!   32: pub struct Message
//!   37: impl Message
//!   40:   pub fn system(content: impl Into<String>) -> Self
//! ```

use std::collections::HashSet;
use std::path::Path;

use anvil_llm::Backend;

use crate::lang::Lang;
use crate::manifest;
use crate::rank::{Scored, rank};
use crate::symbols::{Extractor, FileSymbols};
use crate::tokens::TokenCounts;

/// At most this many package lines: a monorepo with hundreds of packages
/// shouldn't spend the whole map on them.
const MAX_PACKAGES: usize = 40;

const HEADER: &str = "Repo map: the project's packages, and its most used definitions, with \
their line numbers when the task started. Bodies are left out; read_file shows them.";

/// Before the definitions that matter most for this task, and aren't above.
const FOR_TASK: &str = "For this task, also:";

/// The share of the map's budget for the part that's the same for every task.
/// That part comes first in the prompt, so llama-server keeps it cached from
/// one task to the next; only what follows it is read again.
const GENERAL_SHARE: f64 = 0.75;

/// Settings for [`RepoMap::scan`], from anvil.toml.
#[derive(Debug, Clone)]
pub struct MapSettings {
    /// Bigger files are skipped: usually generated or minified.
    pub max_file_bytes: u64,
    /// Longer signatures are cut.
    pub max_signature_chars: usize,
}

/// Everything the map could show, ranked for one task, and for none.
#[derive(Debug, Default)]
pub struct RepoMap {
    packages: Vec<String>,
    files: Vec<FileSymbols>,
    /// For this task.
    ranked: Vec<Scored>,
    /// By use alone: the same for every task, until the files change.
    general: Vec<Scored>,
}

/// The map as it goes into the prompt, and numbers about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fitted {
    /// Empty when the map is turned off or nothing fits.
    pub text: String,
    pub tokens: usize,
    /// Definitions shown, and how many there are in all.
    pub shown: usize,
    pub total: usize,
}

impl RepoMap {
    /// Reads every file the tools can see, parses the ones in a language we
    /// know, and ranks their definitions for `task`.
    ///
    /// This is plain blocking work (reading files, parsing), so the agent runs
    /// it with `spawn_blocking`, off the async threads.
    pub fn scan(project: &Path, task: &str, settings: &MapSettings) -> Self {
        let mut extractor = Extractor::new(settings.max_signature_chars);
        let mut packages = Vec::new();
        let mut files = Vec::new();
        for full in anvil_tools::project_files(project) {
            let shown = shown_path(project, &full);
            let file_name = shown.rsplit('/').next().unwrap_or(&shown);
            let lang = Lang::for_path(&full);
            let is_manifest = manifest::is_manifest(file_name) && packages.len() < MAX_PACKAGES;
            if lang.is_none() && !is_manifest {
                continue;
            }
            let too_big = full
                .metadata()
                .map_or(true, |meta| meta.len() > settings.max_file_bytes);
            if too_big {
                tracing::debug!(path = %shown, "repo map skips a big file");
                continue;
            }
            // Not UTF-8 (or unreadable): not source code we can show.
            let Ok(text) = std::fs::read_to_string(&full) else {
                continue;
            };
            if is_manifest && let Some(line) = manifest::describe(&shown, &text) {
                packages.push(line);
            }
            if let Some(lang) = lang {
                match extractor.extract(lang, &shown, &text) {
                    Ok(symbols) => files.push(symbols),
                    Err(error) => tracing::warn!(path = %shown, %error, "repo map skips a file"),
                }
            }
        }
        let ranked = rank(&files, task);
        let general = rank(&files, "");
        Self {
            packages,
            files,
            ranked,
            general,
        }
    }

    /// How many definitions there are in all.
    pub fn total(&self) -> usize {
        self.ranked.len()
    }

    /// The map with the `general` most used definitions, then the `task` best
    /// for this task that aren't among them (and the `impl`s or classes they
    /// sit in, so a method never shows up without its owner).
    ///
    /// Everything up to the task's part depends only on the project's files,
    /// never on the task: two tasks' prompts start the same.
    pub fn render(&self, general: usize, task: usize) -> String {
        self.rendered(general, task).0
    }

    /// The map, and how many definitions it shows.
    fn rendered(&self, general: usize, task: usize) -> (String, usize) {
        let mut out = String::from(HEADER);
        if !self.packages.is_empty() {
            out.push_str("\n\nPackages:");
            for package in &self.packages {
                out.push_str(&format!("\n- {package}"));
            }
        }
        let general = &self.general[..general.min(self.general.len())];
        let mut shown = HashSet::new();
        self.section(&mut out, general, &mut shown);
        let before = shown.len();
        let mut part = String::new();
        let extra: Vec<Scored> = self
            .ranked
            .iter()
            .filter(|scored| !shown.contains(&(scored.file, scored.def)))
            .take(task)
            .copied()
            .collect();
        self.section(&mut part, &extra, &mut shown);
        if shown.len() > before {
            out.push_str(&format!("\n\n{FOR_TASK}"));
            out.push_str(&part);
        }
        let hidden = self.total().saturating_sub(shown.len());
        if hidden > 0 {
            let what = if hidden == 1 {
                "definition"
            } else {
                "definitions"
            };
            out.push_str(&format!(
                "\n\n({hidden} more {what} not shown; search finds them.)"
            ));
        }
        (out, shown.len())
    }

    /// `picks` and the definitions they sit in, by file, in the order of each
    /// file's best pick. Leaves out what `shown` has, and adds what it shows.
    fn section(&self, out: &mut String, picks: &[Scored], shown: &mut HashSet<(usize, usize)>) {
        let mut chosen: HashSet<(usize, usize)> = HashSet::new();
        let mut file_order: Vec<usize> = Vec::new();
        for scored in picks {
            if !file_order.contains(&scored.file) {
                file_order.push(scored.file);
            }
            let defs = &self.files[scored.file].defs;
            let mut current = Some(scored.def);
            while let Some(index) = current {
                if !shown.contains(&(scored.file, index)) {
                    chosen.insert((scored.file, index));
                }
                current = defs[index].parent;
            }
        }
        for &file_index in &file_order {
            let file = &self.files[file_index];
            out.push_str(&format!("\n\n{}", file.path));
            for (index, def) in file.defs.iter().enumerate() {
                if chosen.contains(&(file_index, index)) {
                    let indent = "  ".repeat(depth(&file.defs, index));
                    out.push_str(&format!("\n  {}: {indent}{}", def.line, def.signature));
                }
            }
        }
        shown.extend(chosen);
    }

    /// The biggest map that fits in `budget` tokens: three quarters for the
    /// part every task shares, the rest for this task's. Binary search on
    /// how many definitions to show: each try renders the map and counts it,
    /// so a map of 1000 definitions takes about 11 counts, not 1000.
    pub async fn fit<B: Backend>(
        &self,
        budget: usize,
        counts: &mut TokenCounts,
        backend: &B,
    ) -> Fitted {
        let total = self.total();
        let empty = Fitted {
            total,
            ..Fitted::default()
        };
        if budget == 0 || (total == 0 && self.packages.is_empty()) {
            return empty;
        }
        // Small projects fit whole: one count, and the same for every task.
        // (Checking this first also matters because the "N more not shown"
        // line appears only below `total`, so one definition less can be
        // longer than all of them.)
        let everything = self.render(total, 0);
        if counts.count(backend, &everything).await <= budget {
            return self.fitted(everything, total, counts, backend).await;
        }
        if counts.count(backend, &self.render(0, 0)).await > budget {
            return empty; // not even the packages fit
        }
        let general_budget = (budget as f64 * GENERAL_SHARE) as usize;
        let general = self
            .most(
                total - 1,
                budget,
                counts,
                backend,
                |n| self.render(n, 0),
                general_budget,
            )
            .await;
        let task = self
            .most(
                total - general,
                budget,
                counts,
                backend,
                |n| self.render(general, n),
                budget,
            )
            .await;
        let (text, shown) = self.rendered(general, task);
        self.fitted(text, shown, counts, backend).await
    }

    /// The most `n` up to `high` whose `render(n)` fits in `limit` tokens
    /// (at most `budget`). 0 if none does.
    async fn most<B: Backend>(
        &self,
        high: usize,
        budget: usize,
        counts: &mut TokenCounts,
        backend: &B,
        render: impl Fn(usize) -> String,
        limit: usize,
    ) -> usize {
        let limit = limit.min(budget);
        // Invariant: `low` fit (0 is assumed to); more than `high` don't.
        let (mut low, mut high) = (0, high);
        while low < high {
            // Round up, or `low = middle` could loop forever.
            let middle = (low + high).div_ceil(2);
            if counts.count(backend, &render(middle)).await <= limit {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        low
    }

    async fn fitted<B: Backend>(
        &self,
        text: String,
        shown: usize,
        counts: &mut TokenCounts,
        backend: &B,
    ) -> Fitted {
        Fitted {
            tokens: counts.count(backend, &text).await,
            text,
            shown,
            total: self.total(),
        }
    }
}

/// How many definitions `index` sits inside.
fn depth(defs: &[crate::symbols::Def], index: usize) -> usize {
    let mut depth = 0;
    let mut current = defs[index].parent;
    while let Some(parent) = current {
        depth += 1;
        current = defs[parent].parent;
    }
    depth
}

/// `C:\p\src\main.rs` under `C:\p` -> `src/main.rs`, as the tools show paths.
fn shown_path(project: &Path, full: &Path) -> String {
    full.strip_prefix(project)
        .unwrap_or(full)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::fake::{FakeBackend, Mode};

    fn settings() -> MapSettings {
        MapSettings {
            max_file_bytes: 100_000,
            max_signature_chars: 200,
        }
    }

    /// A small project: a workspace with two crates.
    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        };
        write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
        write("crates/config/Cargo.toml", "[package]\nname = \"config\"\n");
        write(
            "crates/config/src/lib.rs",
            "pub struct Config {\n    pub name: String,\n}\n\nimpl Config {\n    pub fn parse_config(text: &str) -> Config {\n        todo!()\n    }\n\n    pub fn other(&self) {}\n}\n",
        );
        write("crates/app/Cargo.toml", "[package]\nname = \"app\"\n");
        write(
            "crates/app/src/main.rs",
            "use config::Config;\n\nfn main() {\n    let c = Config::parse_config(\"x\");\n}\n",
        );
        write("notes.md", "# not code\n");
        dir
    }

    #[test]
    fn the_map_shows_packages_and_ranked_definitions() {
        let dir = project();
        let map = RepoMap::scan(dir.path(), "parse_config is wrong", &settings());
        let text = map.render(0, 1);
        assert!(text.starts_with(HEADER), "{text}");
        assert!(
            text.contains(
                "Packages:\n- Cargo.toml: Rust workspace (members: crates/*)\n\
                 - crates/app/Cargo.toml: Rust package app\n\
                 - crates/config/Cargo.toml: Rust package config"
            ),
            "{text}"
        );
        // The best definition, with the impl it sits in. Nothing else.
        assert!(
            text.contains(
                "For this task, also:\n\ncrates/config/src/lib.rs\n  5: impl Config\n  6:   pub fn parse_config(text: &str) -> Config\n\n"
            ),
            "{text}"
        );
        assert!(!text.contains("fn other"), "{text}");
        // 5 definitions (struct, impl, its 2 methods, main); 2 shown.
        assert_eq!(map.total(), 5);
        assert!(
            text.ends_with("(3 more definitions not shown; search finds them.)"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn the_map_is_cut_to_the_budget() {
        let dir = project();
        let map = RepoMap::scan(dir.path(), "parse_config", &settings());
        let backend = FakeBackend::new(Mode::PerChar); // 1 token = 1 character
        let mut counts = TokenCounts::new();

        let everything = map.render(map.total(), 0);
        let all = map
            .fit(everything.chars().count(), &mut counts, &backend)
            .await;
        assert_eq!((all.shown, all.total), (5, 5));
        assert_eq!(all.text, everything);

        // One character less: the lowest-ranked definitions have to go, and
        // what's left fits.
        let budget = everything.chars().count() - 1;
        let less = map.fit(budget, &mut counts, &backend).await;
        assert!(less.shown < 5 && less.shown > 0, "{less:?}");
        assert!(less.tokens <= budget);
        assert!(less.text.starts_with(HEADER), "{}", less.text);

        // Too small for even the header: no map at all, rather than half of one.
        let none = map.fit(10, &mut counts, &backend).await;
        assert_eq!(none.text, "");
        assert_eq!(map.fit(0, &mut counts, &backend).await.text, "");
    }

    #[test]
    fn the_same_project_and_task_give_the_same_map() {
        let dir = project();
        let first = RepoMap::scan(dir.path(), "app", &settings()).render(2, 3);
        let second = RepoMap::scan(dir.path(), "app", &settings()).render(2, 3);
        assert_eq!(first, second);
    }

    /// The map's start doesn't depend on the task, so llama-server keeps it
    /// cached from one task to the next; the task's part comes after it.
    #[tokio::test]
    async fn two_tasks_maps_start_the_same() {
        let dir = project();
        let backend = FakeBackend::new(Mode::PerChar);
        let mut counts = TokenCounts::new();
        let fit = |task: &str| RepoMap::scan(dir.path(), task, &settings());
        let (a, b) = (fit("parse_config is wrong"), fit("main should print"));
        let whole = a.render(a.total(), 0).chars().count();
        let a = a.fit(whole - 1, &mut counts, &backend).await;
        let b = b.fit(whole - 1, &mut counts, &backend).await;
        let shared = |text: &str| text.split(FOR_TASK).next().unwrap_or(text).to_owned();
        assert!(
            a.text.contains(FOR_TASK) && b.text.contains(FOR_TASK),
            "{}\n---\n{}",
            a.text,
            b.text
        );
        assert_eq!(shared(&a.text), shared(&b.text));
        assert_ne!(a.text, b.text);
        // Each task's own best is shown, in its part.
        assert!(a.text.contains("parse_config"), "{}", a.text);
        assert!(
            b.text.split(FOR_TASK).nth(1).unwrap().contains("fn main"),
            "{}",
            b.text
        );
        // A project that fits whole is the same map for every task.
        let all = fit("anything").fit(whole, &mut counts, &backend).await;
        assert!(!all.text.contains(FOR_TASK));
        assert_eq!(all.shown, all.total);
    }

    #[test]
    fn big_files_are_skipped() {
        let dir = project();
        let small = MapSettings {
            max_file_bytes: 100,
            ..settings()
        };
        // lib.rs is bigger than 100 bytes; main.rs (74) isn't.
        let map = RepoMap::scan(dir.path(), "", &small);
        assert_eq!(map.total(), 1);
        assert!(
            map.render(1, 0)
                .contains("crates/app/src/main.rs\n  3: fn main()")
        );
    }
}
