//! A sandbox for each task (Milestone 7).
//!
//! An agent that edits your files directly can leave a mess: half a fix, a
//! deleted test, a file it rewrote by mistake. So `anvil run` doesn't work in
//! your project. It works in a **git worktree**: a second folder with its own
//! checkout of your repository, on a branch of its own (`anvil/<id>`), that
//! shares the repository's history and objects. Nothing it does touches your
//! files until you say so.
//!
//! ```text
//!  your project ──create──► sandbox (worktree, branch anvil/<id>)
//!   (as it is,                 │  starting point (+ your uncommitted changes)
//!    uncommitted               │  step 2: edit src/lib.rs      ◄─ a snapshot
//!    changes too)              │  step 4: run cargo fmt           per step;
//!                              │  step 5: edit src/lib.rs         undo drops
//!       ◄──────apply───────────┘                                  the last ones
//!   (only if your files
//!    haven't changed since; `anvil undo` takes it back)
//! ```
//!
//! After every step that may change files, Anvil commits a **snapshot** in the
//! sandbox, so each step can be undone. At the end you **apply** the changes
//! (copied into your project, after checking you haven't changed the same
//! files meanwhile), keep the sandbox for later, or **discard** it.

mod apply;
mod git;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub use apply::{Applied, undo_apply};

use git::{git, git_bytes, paths};

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("git could not be started (is it installed and on the PATH?): {0}")]
    NoGit(#[source] std::io::Error),
    #[error("`{command}` failed: {message}")]
    Git { command: String, message: String },
    #[error("{} is not in a git repository: `git init` it, or run with --no-sandbox", .0.display())]
    NotARepo(PathBuf),
    #[error("the repository has no commits yet: commit something, or run with --no-sandbox")]
    NoCommits,
    #[error("no sandbox {0} in this repository (see `anvil sandbox list`)")]
    NotFound(String),
    #[error(
        "not applied: you changed {} in your project since the sandbox started. Nothing was \
         written. See the sandbox's changes with `anvil sandbox diff`",
        .0.join(", ")
    )]
    Conflict(Vec<String>),
    #[error(
        "not undone: {} changed since the sandbox's changes were applied. Nothing was written",
        .0.join(", ")
    )]
    ChangedSinceApply(Vec<String>),
    #[error("nothing to undo: no sandbox's changes have been applied here")]
    NothingToUndo,
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Wraps an I/O error with the path it happened on, for `map_err`.
pub(crate) fn io(path: &Path) -> impl FnOnce(std::io::Error) -> SandboxError + '_ {
    move |source| SandboxError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// One task's worktree.
///
/// `Clone`: the agent takes a snapshot on a blocking thread
/// (`spawn_blocking`), which needs a value of its own.
#[derive(Debug, Clone)]
pub struct Sandbox {
    id: String,
    /// Your repository's top folder.
    repo: PathBuf,
    /// The sandbox's top folder: a checkout of the same repository.
    worktree: PathBuf,
    /// The project's folder inside the repository ("" or "exercises/toml-peek/").
    prefix: String,
    /// The starting point's commit: changes are counted from here.
    base: String,
}

/// What kind of change a file had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// One changed file, with its path from the repository's top folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub path: String,
}

/// A sandbox, for `anvil sandbox list`.
#[derive(Debug, Clone)]
pub struct Info {
    pub id: String,
    pub path: PathBuf,
    /// Snapshots since the starting point.
    pub steps: u32,
    /// Files changed since the starting point.
    pub files: usize,
}

/// The message of a snapshot that holds your own edits, not the agent's.
const BY_HAND: &str = "Anvil: edited by hand";

/// The branch each sandbox works on.
pub fn branch(id: &str) -> String {
    format!("anvil/{id}")
}

/// Where the starting point is remembered: a ref of our own, outside
/// `refs/heads` so it isn't a branch you'd see.
fn base_ref(id: &str) -> String {
    format!("refs/anvil/base/{id}")
}

impl Sandbox {
    /// Makes a sandbox for the project at `project` (which may be a folder
    /// inside a repository), in a new folder under `dir`.
    pub fn create(project: &Path, dir: &Path) -> Result<Self, SandboxError> {
        let (repo, prefix) = locate(project)?;
        if git(&repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
            return Err(SandboxError::NoCommits);
        }
        std::fs::create_dir_all(dir).map_err(io(dir))?;
        let name = repo.file_name().map_or("project".to_string(), |name| {
            name.to_string_lossy().into_owned()
        });
        let (id, worktree) = free_id(&repo, dir, &name)?;
        let path = worktree.to_string_lossy().into_owned();
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &branch(&id),
                &path,
                "HEAD",
            ],
        )?;
        let mut sandbox = Self {
            id,
            repo,
            worktree,
            prefix,
            base: String::new(),
        };
        // The task starts from your files as you see them, not as last committed.
        if sandbox.carry_over()? > 0 {
            sandbox.snapshot("Starting point: your uncommitted changes")?;
        }
        sandbox.base = git(&sandbox.worktree, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        git(
            &sandbox.repo,
            &["update-ref", &base_ref(&sandbox.id), &sandbox.base],
        )?;
        tracing::debug!(id = %sandbox.id, path = %sandbox.worktree.display(), "sandbox created");
        Ok(sandbox)
    }

    /// An existing sandbox of the repository `project` is in.
    pub fn open(project: &Path, id: &str) -> Result<Self, SandboxError> {
        let (repo, prefix) = locate(project)?;
        let not_found = || SandboxError::NotFound(id.to_string());
        let (worktree, _) = worktrees(&repo)?
            .into_iter()
            .find(|(_, found)| found == id)
            .ok_or_else(not_found)?;
        let base = git(&repo, &["rev-parse", "--verify", "--quiet", &base_ref(id)])
            .map_err(|_| not_found())?
            .trim()
            .to_string();
        Ok(Self {
            id: id.to_string(),
            repo,
            worktree,
            prefix,
            base,
        })
    }

    /// Every sandbox of the repository `project` is in, oldest first.
    pub fn list(project: &Path) -> Result<Vec<Info>, SandboxError> {
        let (repo, _) = locate(project)?;
        let mut found = Vec::new();
        for (path, id) in worktrees(&repo)? {
            // A worktree on an anvil/ branch we didn't make (no base) is skipped.
            let Ok(sandbox) = Self::open(project, &id) else {
                continue;
            };
            found.push(Info {
                steps: sandbox.steps()?,
                files: sandbox.changes()?.len(),
                id,
                path,
            });
        }
        Ok(found)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The sandbox's top folder.
    pub fn root(&self) -> &Path {
        &self.worktree
    }

    /// The project's folder in the sandbox: where the agent works.
    pub fn project(&self) -> PathBuf {
        self.prefix
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(self.worktree.clone(), |path, part| path.join(part))
    }

    /// Commits what changed since the last snapshot. Returns the files it
    /// saved; none means nothing had changed.
    pub fn snapshot(&self, message: &str) -> Result<Vec<String>, SandboxError> {
        git(&self.worktree, &["add", "--all"])?;
        let staged = paths(&git_bytes(
            &self.worktree,
            &["diff", "--cached", "--name-only", "--no-renames", "-z"],
        )?);
        if !staged.is_empty() {
            git::commit(&self.worktree, message)?;
        }
        Ok(staged)
    }

    /// Record the exact worktree revision at the start of a conversation turn.
    pub fn checkpoint(&self) -> Result<String, SandboxError> {
        Ok(git(&self.worktree, &["rev-parse", "HEAD"])?
            .trim()
            .to_owned())
    }

    /// Only rewind commits belonging to this sandbox. An external edit must
    /// never be lost when an earlier chat message is resubmitted.
    pub fn restore_checkpoint(&self, revision: &str) -> Result<(), SandboxError> {
        let invalid = || SandboxError::Git {
            command: "restore checkpoint".into(),
            message: "The checkpoint no longer belongs to this sandbox.".into(),
        };
        if !matches!(revision.len(), 40 | 64) || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        if git(&self.worktree, &["branch", "--show-current"])?.trim() != branch(&self.id) {
            return Err(invalid());
        }
        for (older, newer) in [(self.base.as_str(), revision), (revision, "HEAD")] {
            git(
                &self.worktree,
                &["merge-base", "--is-ancestor", older, newer],
            )
            .map_err(|_| invalid())?;
        }
        let dirty = git(&self.worktree, &["status", "--porcelain"])?;
        if !dirty.is_empty() {
            return Err(SandboxError::Conflict(
                dirty.lines().map(str::to_owned).collect(),
            ));
        }
        git(&self.worktree, &["reset", "--keep", revision])?;
        Ok(())
    }

    /// Snapshots since the starting point.
    pub fn steps(&self) -> Result<u32, SandboxError> {
        let range = format!("{}..HEAD", self.base);
        let count = git(&self.worktree, &["rev-list", "--count", &range])?;
        Ok(count.trim().parse().unwrap_or(0))
    }

    /// The files changed since the starting point (as of the last snapshot).
    pub fn changes(&self) -> Result<Vec<Change>, SandboxError> {
        let out = git_bytes(
            &self.worktree,
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                &self.base,
                "HEAD",
            ],
        )?;
        // `-z` gives the kind and the path as separate pieces: "M", "src/lib.rs", ...
        let pieces = paths(&out);
        Ok(pieces
            .chunks(2)
            .filter_map(|pair| match pair {
                [kind, path] => Some(Change {
                    kind: match kind.as_str() {
                        "A" => ChangeKind::Added,
                        "D" => ChangeKind::Deleted,
                        _ => ChangeKind::Modified,
                    },
                    path: path.clone(),
                }),
                _ => None,
            })
            .collect())
    }

    /// The changes since the starting point, as a diff.
    pub fn diff(&self) -> Result<String, SandboxError> {
        git(&self.worktree, &["diff", "--no-color", &self.base, "HEAD"])
    }

    /// One line per changed file, with + and - counts.
    pub fn stat(&self) -> Result<String, SandboxError> {
        git(
            &self.worktree,
            &["diff", "--stat", "--no-color", &self.base, "HEAD"],
        )
    }

    /// Drops the last `steps` snapshots (never the starting point), and any
    /// change made since the last one. Returns how many were dropped.
    pub fn undo(&self, steps: u32) -> Result<u32, SandboxError> {
        let dropped = steps.min(self.steps()?);
        let target = format!("HEAD~{dropped}");
        git(&self.worktree, &["reset", "--quiet", "--hard", &target])?;
        Ok(dropped)
    }

    // --- Milestone 9: reviewing file by file (the window's Changes panel) ---

    /// A file's contents at the starting point. `path` is from the
    /// repository's top folder, as [`Sandbox::changes`] gives it.
    pub fn original(&self, path: &str) -> Result<Vec<u8>, SandboxError> {
        git_bytes(&self.worktree, &["show", &format!("{}:{path}", self.base)])
    }

    /// A file's contents as of the last snapshot.
    pub fn saved(&self, path: &str) -> Result<Vec<u8>, SandboxError> {
        git_bytes(&self.worktree, &["show", &format!("HEAD:{path}")])
    }

    /// Puts a file back as it was at the starting point (removes it if it
    /// didn't exist then). Takes effect in the next snapshot.
    pub fn revert(&self, path: &str) -> Result<(), SandboxError> {
        let existed = git(
            &self.worktree,
            &["cat-file", "-e", &format!("{}:{path}", self.base)],
        )
        .is_ok();
        if existed {
            git(&self.worktree, &["checkout", &self.base, "--", path])?;
        } else {
            let file = self.worktree.join(path);
            if file.exists() {
                std::fs::remove_file(&file).map_err(io(&file))?;
            }
        }
        Ok(())
    }

    /// Writes a file in the sandbox. Takes effect in the next snapshot.
    pub fn write(&self, path: &str, contents: &[u8]) -> Result<(), SandboxError> {
        let file = self.worktree.join(path);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(io(folder))?;
        }
        std::fs::write(&file, contents).map_err(io(&file))
    }

    // --- Your own edits in the sandbox (the window's Files tab) ---

    /// Saves files you edited yourself as a snapshot of their own, so they can
    /// be told from the agent's work. `files` are paths from the repository's
    /// top folder. Returns the ones git ignores: those stay in the sandbox and
    /// are never applied.
    pub fn save_by_hand(&self, files: &[String]) -> Result<Vec<String>, SandboxError> {
        // Literal: `pages/[id].tsx` is a name here, not a pattern.
        let command = ["--literal-pathspecs", "add", "--"];
        let (mut ignored, mut add) = (Vec::new(), command.to_vec());
        for file in files {
            // `check-ignore` says nothing about a file git tracks already.
            if git(&self.worktree, &["check-ignore", "--quiet", "--", file]).is_ok() {
                ignored.push(file.clone());
            } else {
                add.push(file);
            }
        }
        if add.len() == command.len() {
            return Ok(ignored);
        }
        git(&self.worktree, &add)?;
        let staged = git_bytes(
            &self.worktree,
            &["diff", "--cached", "--name-only", "--no-renames", "-z"],
        )?;
        if !staged.is_empty() {
            git::commit(&self.worktree, BY_HAND)?;
        }
        Ok(ignored)
    }

    /// The files you edited yourself since `since` (a [`Sandbox::checkpoint`]),
    /// or since the starting point.
    pub fn by_hand(&self, since: Option<&str>) -> Result<Vec<String>, SandboxError> {
        let range = format!("{}..HEAD", since.unwrap_or(&self.base));
        let mut files = paths(&git_bytes(
            &self.worktree,
            &[
                "log",
                "--format=",
                "--name-only",
                "--no-renames",
                "-z",
                "--fixed-strings",
                &format!("--grep={BY_HAND}"),
                &range,
            ],
        )?);
        files.sort();
        files.dedup();
        Ok(files)
    }

    /// Removes the sandbox: its folder, its branch and its starting point.
    pub fn discard(self) -> Result<(), SandboxError> {
        if self.worktree.exists() {
            let path = self.worktree.to_string_lossy().into_owned();
            git(&self.repo, &["worktree", "remove", "--force", &path])?;
        } else {
            // Someone deleted the folder: git still lists it until pruned.
            git(&self.repo, &["worktree", "prune"])?;
        }
        git(&self.repo, &["branch", "--quiet", "-D", &branch(&self.id)])?;
        git(&self.repo, &["update-ref", "-d", &base_ref(&self.id)])?;
        Ok(())
    }

    /// Copies your uncommitted changes (edits, new files, deletions) into the
    /// sandbox, byte for byte. Returns how many files it touched.
    fn carry_over(&self) -> Result<usize, SandboxError> {
        let status = git_bytes(
            &self.repo,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--no-renames",
                "-z",
            ],
        )?;
        let mut touched = 0;
        // Each entry is "XY path": two status letters, a space, the path.
        for entry in paths(&status) {
            let Some(path) = entry.get(3..) else {
                continue;
            };
            let (from, to) = (self.repo.join(path), self.worktree.join(path));
            if from.is_file() {
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent).map_err(io(parent))?;
                }
                std::fs::copy(&from, &to).map_err(io(&from))?;
                touched += 1;
            } else if !from.exists() && to.is_file() {
                std::fs::remove_file(&to).map_err(io(&to))?;
                touched += 1;
            }
            // A folder (a submodule, a nested repository) is left as it is.
        }
        Ok(touched)
    }
}

/// The repository `project` is in: its top folder, and the project's folder
/// inside it ("" at the top).
fn locate(project: &Path) -> Result<(PathBuf, String), SandboxError> {
    let top = match git(project, &["rev-parse", "--show-toplevel"]) {
        Ok(top) => PathBuf::from(top.trim()),
        Err(SandboxError::Git { .. }) => return Err(SandboxError::NotARepo(project.into())),
        Err(error) => return Err(error),
    };
    let prefix = git(project, &["rev-parse", "--show-prefix"])?;
    Ok((top, prefix.trim().to_string()))
}

/// A new sandbox id and folder. The id is the time in seconds, so ids sort by
/// age; a second sandbox in the same second gets "-1", "-2", ...
fn free_id(repo: &Path, dir: &Path, name: &str) -> Result<(String, PathBuf), SandboxError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    for n in 0..1000 {
        let id = if n == 0 {
            now.to_string()
        } else {
            format!("{now}-{n}")
        };
        let worktree = dir.join(format!("{name}-{id}"));
        let taken = git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", branch(&id)),
            ],
        )
        .is_ok();
        if !worktree.exists() && !taken {
            return Ok((id, worktree));
        }
    }
    Err(SandboxError::Io {
        path: dir.to_path_buf(),
        source: std::io::Error::other("no free sandbox name"),
    })
}

/// The worktrees on `anvil/` branches: each one's folder and id.
fn worktrees(repo: &Path) -> Result<Vec<(PathBuf, String)>, SandboxError> {
    let out = git_bytes(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let mut found = Vec::new();
    let mut folder: Option<PathBuf> = None;
    // Lines like "worktree C:/llm/sandboxes/Anvil-1765...", then "HEAD ...",
    // "branch refs/heads/anvil/1765...", one worktree after another.
    for line in paths(&out) {
        if let Some(path) = line.strip_prefix("worktree ") {
            folder = Some(PathBuf::from(path));
        } else if let Some(id) = line.strip_prefix("branch refs/heads/anvil/")
            && let Some(path) = folder.take()
        {
            found.push((path, id.to_string()));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
