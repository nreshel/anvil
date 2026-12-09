//! Bringing a sandbox's changes into your project, and taking them back out.
//!
//! Applying copies each changed file over, byte for byte, instead of using
//! `git apply` with a patch: with Windows line endings (`core.autocrlf`) a
//! patch's lines often don't match the file's, and then nothing applies.
//!
//! Before writing anything it checks each file in your project is still as it
//! was when the sandbox started, using git's own fingerprint of the file (its
//! blob id, which ignores line-ending conversion). If you changed one meanwhile,
//! nothing is written: Anvil never overwrites your work.
//!
//! What your files were is kept in `.git/anvil/applied/<id>/`, so
//! [`undo_apply`] can put them back, again only if they haven't changed since.

use std::path::{Path, PathBuf};

use crate::git::git;
use crate::{Change, ChangeKind, Sandbox, SandboxError, io, locate};

/// What an apply (or an undo of one) changed in your project.
#[derive(Debug, Clone)]
pub struct Applied {
    pub id: String,
    pub changes: Vec<Change>,
}

const MANIFEST: &str = "manifest.txt";
const LOG: &str = "log.txt";
/// In the manifest: the file didn't exist (before) or doesn't (after).
const NONE: &str = "-";
const SAVED: &str = "saved";

impl Sandbox {
    /// Copies the sandbox's changes into your project, then removes the
    /// sandbox. Takes `self`: there's no sandbox left afterwards.
    pub fn apply(self) -> Result<Applied, SandboxError> {
        self.snapshot("Last changes")?;
        let changes = self.changes()?;

        // 1. Check everything before writing anything.
        let mut conflicts = Vec::new();
        for change in &changes {
            let started = blob(&self.worktree, &self.base, &change.path);
            if current(&self.repo, &change.path)? != started {
                conflicts.push(change.path.clone());
            }
        }
        if !conflicts.is_empty() {
            return Err(SandboxError::Conflict(conflicts));
        }

        // 2. Keep what's there now, for undo.
        let records = records(&self.repo)?;
        let record = records.join(&self.id);
        let mut manifest = String::new();
        for change in &changes {
            let target = under(&self.repo, &change.path);
            let before = if target.is_file() {
                copy(&target, &under(&record.join("before"), &change.path))?;
                SAVED
            } else {
                NONE
            };
            let after = blob(&self.worktree, "HEAD", &change.path);
            let after = after.as_deref().unwrap_or(NONE);
            manifest.push_str(&format!("{before}\t{after}\t{}\n", change.path));
        }
        write(&record.join(MANIFEST), &manifest)?;

        // 3. Write.
        for change in &changes {
            let target = under(&self.repo, &change.path);
            match change.kind {
                ChangeKind::Deleted => remove(&target)?,
                ChangeKind::Added | ChangeKind::Modified => {
                    copy(&under(&self.worktree, &change.path), &target)?;
                }
            }
        }
        let log = records.join(LOG);
        let mut ids = read(&log).unwrap_or_default();
        ids.push_str(&format!("{}\n", self.id));
        write(&log, &ids)?;

        let id = self.id.clone();
        self.discard()?;
        Ok(Applied { id, changes })
    }
}

/// Takes back the last apply in the repository `project` is in: each file
/// goes back to what it was, if it's still as the apply left it.
pub fn undo_apply(project: &Path) -> Result<Applied, SandboxError> {
    let (repo, _) = locate(project)?;
    let records = records(&repo)?;
    let log = records.join(LOG);
    let text = read(&log).unwrap_or_default();
    let mut ids: Vec<&str> = text.lines().filter(|id| !id.trim().is_empty()).collect();
    let id = ids.pop().ok_or(SandboxError::NothingToUndo)?.to_string();
    let record = records.join(&id);
    let manifest = read(&record.join(MANIFEST)).map_err(io(&record))?;

    // Each line: before, after, path, separated by tabs.
    let entries: Vec<(&str, &str, &str)> = manifest
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
        .collect();

    let mut changed = Vec::new();
    for (_, after, path) in &entries {
        let expected = (*after != NONE).then(|| after.to_string());
        if current(&repo, path)? != expected {
            changed.push(path.to_string());
        }
    }
    if !changed.is_empty() {
        return Err(SandboxError::ChangedSinceApply(changed));
    }

    let mut changes = Vec::new();
    for (before, after, path) in &entries {
        let target = under(&repo, path);
        if *before == SAVED {
            copy(&under(&record.join("before"), path), &target)?;
        } else {
            remove(&target)?;
        }
        // What the undo did: put back (Modified), re-created (Added), removed (Deleted).
        let kind = match (*before, *after) {
            (NONE, _) => ChangeKind::Deleted,
            (_, NONE) => ChangeKind::Added,
            _ => ChangeKind::Modified,
        };
        changes.push(Change {
            kind,
            path: path.to_string(),
        });
    }

    // Forget it, but keep the record (in `undone/`) in case you want it.
    let mut rest = ids.join("\n");
    rest.push('\n');
    write(&log, &rest)?;
    let undone = records.join("undone");
    std::fs::create_dir_all(&undone).map_err(io(&undone))?;
    std::fs::rename(&record, undone.join(&id)).map_err(io(&record))?;
    Ok(Applied { id, changes })
}

/// `.git/anvil/applied` of the repository (shared by all its worktrees).
fn records(repo: &Path) -> Result<PathBuf, SandboxError> {
    let common = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Ok(PathBuf::from(common.trim()).join("anvil").join("applied"))
}

/// git's id for a file at a commit, or `None` if it isn't there.
fn blob(dir: &Path, commit: &str, path: &str) -> Option<String> {
    let spec = format!("{commit}:{path}");
    git(dir, &["rev-parse", "--verify", "--quiet", &spec])
        .ok()
        .map(|id| id.trim().to_string())
}

/// git's id for the file in your project as it is now, or `None` if it's
/// missing. `hash-object` applies the same line-ending conversion as
/// `git add`, so a CRLF copy of an LF file gets the same id.
fn current(repo: &Path, path: &str) -> Result<Option<String>, SandboxError> {
    if !under(repo, path).is_file() {
        return Ok(None);
    }
    let id = git(repo, &["hash-object", "--", path])?;
    Ok(Some(id.trim().to_string()))
}

/// `root` joined with a path from git (always `/`-separated).
fn under(root: &Path, path: &str) -> PathBuf {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |full, part| full.join(part))
}

fn copy(from: &Path, to: &Path) -> Result<(), SandboxError> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::copy(from, to).map_err(io(from))?;
    Ok(())
}

fn remove(path: &Path) -> Result<(), SandboxError> {
    if path.exists() {
        std::fs::remove_file(path).map_err(io(path))?;
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, std::io::Error> {
    std::fs::read_to_string(path)
}

fn write(path: &Path, text: &str) -> Result<(), SandboxError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::write(path, text).map_err(io(path))
}
