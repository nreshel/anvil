//! The sandbox's tests, on real git repositories in temporary folders.

use std::path::Path;

use tempfile::TempDir;

use crate::git::{commit, git};
use crate::{Change, ChangeKind, Sandbox, SandboxError, undo_apply};

/// A repository with one commit: `a.txt` and `src/lib.rs`, and `target/`
/// ignored.
fn repo() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    git(path, &["init", "--quiet", "--initial-branch=main"]).unwrap();
    // The same line endings everywhere, whatever this machine's git config says.
    git(path, &["config", "core.autocrlf", "false"]).unwrap();
    write(path, "a.txt", "hello\n");
    write(path, "src/lib.rs", "pub fn one() -> u8 { 1 }\n");
    write(path, ".gitignore", "target/\n");
    git(path, &["add", "--all"]).unwrap();
    commit(path, "first").unwrap();
    dir
}

fn write(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, text).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

#[test]
fn a_task_runs_apart_and_is_applied_back() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    assert!(sandbox.root().starts_with(sandboxes.path()));
    assert_eq!(read(&sandbox.project(), "a.txt"), "hello\n");

    // The agent's work, in the sandbox only.
    write(&sandbox.project(), "a.txt", "bye\n");
    write(&sandbox.project(), "src/two.rs", "pub fn two() {}\n");
    assert_eq!(sandbox.snapshot("step 1").unwrap(), ["a.txt", "src/two.rs"]);
    std::fs::remove_file(sandbox.project().join("src/lib.rs")).unwrap();
    assert_eq!(sandbox.snapshot("step 2").unwrap(), ["src/lib.rs"]);
    // Nothing new: nothing saved.
    assert!(sandbox.snapshot("step 3").unwrap().is_empty());
    assert_eq!(sandbox.steps().unwrap(), 2);
    // Your project hasn't changed.
    assert_eq!(read(project.path(), "a.txt"), "hello\n");

    let root = sandbox.root().to_path_buf();
    let applied = sandbox.apply().unwrap();
    let kinds: Vec<(ChangeKind, &str)> = applied
        .changes
        .iter()
        .map(|change| (change.kind, change.path.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (ChangeKind::Modified, "a.txt"),
            (ChangeKind::Deleted, "src/lib.rs"),
            (ChangeKind::Added, "src/two.rs"),
        ]
    );
    assert_eq!(read(project.path(), "a.txt"), "bye\n");
    assert!(!project.path().join("src/lib.rs").exists());
    assert!(project.path().join("src/two.rs").exists());
    // The sandbox is gone: folder, branch, list entry.
    assert!(!root.exists());
    assert!(Sandbox::list(project.path()).unwrap().is_empty());
    assert!(
        git(
            project.path(),
            &["rev-parse", "--verify", "--quiet", "anvil/x"]
        )
        .is_err()
    );

    // And undo puts it all back.
    let undone = undo_apply(project.path()).unwrap();
    assert_eq!(undone.id, applied.id);
    assert_eq!(read(project.path(), "a.txt"), "hello\n");
    assert_eq!(
        read(project.path(), "src/lib.rs"),
        "pub fn one() -> u8 { 1 }\n"
    );
    assert!(!project.path().join("src/two.rs").exists());
    // Only once.
    assert!(matches!(
        undo_apply(project.path()),
        Err(SandboxError::NothingToUndo)
    ));
}

#[test]
fn uncommitted_changes_come_along() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    write(project.path(), "a.txt", "work in progress\n");
    write(project.path(), "notes/new.md", "untracked\n");
    write(project.path(), "target/big.bin", "ignored: not copied\n");
    std::fs::remove_file(project.path().join("src/lib.rs")).unwrap();

    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    assert_eq!(read(&sandbox.project(), "a.txt"), "work in progress\n");
    assert_eq!(read(&sandbox.project(), "notes/new.md"), "untracked\n");
    assert!(!sandbox.project().join("src/lib.rs").exists());
    assert!(!sandbox.project().join("target").exists());
    // That's the starting point: no changes yet, no steps.
    assert!(sandbox.changes().unwrap().is_empty());
    assert_eq!(sandbox.steps().unwrap(), 0);

    // Applying works against your uncommitted version.
    write(&sandbox.project(), "a.txt", "finished\n");
    sandbox.apply().unwrap();
    assert_eq!(read(project.path(), "a.txt"), "finished\n");
    assert_eq!(read(project.path(), "notes/new.md"), "untracked\n");
}

#[test]
fn apply_refuses_when_your_files_changed() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    write(&sandbox.project(), "a.txt", "from the agent\n");
    write(
        &sandbox.project(),
        "src/lib.rs",
        "pub fn one() -> u8 { 2 }\n",
    );
    // Meanwhile, you edit one of the same files.
    write(project.path(), "a.txt", "from you\n");

    let id = sandbox.id().to_string();
    let Err(SandboxError::Conflict(files)) = sandbox.apply() else {
        panic!("expected a conflict");
    };
    assert_eq!(files, ["a.txt"]);
    // Nothing was written, not even the file without a conflict ...
    assert_eq!(read(project.path(), "a.txt"), "from you\n");
    assert_eq!(
        read(project.path(), "src/lib.rs"),
        "pub fn one() -> u8 { 1 }\n"
    );
    // ... and the sandbox is still there.
    let kept = Sandbox::open(project.path(), &id).unwrap();
    assert_eq!(kept.changes().unwrap().len(), 2);
    kept.discard().unwrap();
}

#[test]
fn undo_refuses_when_you_changed_the_files_since() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    write(&sandbox.project(), "a.txt", "from the agent\n");
    sandbox.apply().unwrap();
    write(project.path(), "a.txt", "and then you\n");

    let Err(SandboxError::ChangedSinceApply(files)) = undo_apply(project.path()) else {
        panic!("expected a refusal");
    };
    assert_eq!(files, ["a.txt"]);
    assert_eq!(read(project.path(), "a.txt"), "and then you\n");
}

#[test]
fn steps_can_be_undone_in_the_sandbox() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    write(&sandbox.project(), "a.txt", "one\n");
    sandbox.snapshot("step 1").unwrap();
    write(&sandbox.project(), "a.txt", "two\n");
    sandbox.snapshot("step 2").unwrap();
    write(&sandbox.project(), "a.txt", "three, not saved\n");

    assert_eq!(sandbox.undo(1).unwrap(), 1);
    assert_eq!(read(&sandbox.project(), "a.txt"), "one\n");
    // Never past the starting point.
    assert_eq!(sandbox.undo(5).unwrap(), 1);
    assert_eq!(read(&sandbox.project(), "a.txt"), "hello\n");
    assert!(sandbox.changes().unwrap().is_empty());
    sandbox.discard().unwrap();
}

#[test]
fn a_project_in_a_subfolder() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let inner = project.path().join("src");
    let sandbox = Sandbox::create(&inner, sandboxes.path()).unwrap();
    assert!(sandbox.project().ends_with("src"));
    assert!(sandbox.project().join("lib.rs").is_file());
    write(&sandbox.project(), "lib.rs", "pub fn one() -> u8 { 3 }\n");
    let applied = sandbox.apply().unwrap();
    // Paths are from the repository's top, wherever the project is.
    assert_eq!(
        applied.changes,
        [Change {
            kind: ChangeKind::Modified,
            path: "src/lib.rs".into()
        }]
    );
    assert_eq!(read(&inner, "lib.rs"), "pub fn one() -> u8 { 3 }\n");
}

#[test]
fn sandboxes_are_listed_and_discarded() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let first = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    let second = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    assert_ne!(first.id(), second.id());
    write(&second.project(), "a.txt", "changed\n");
    second.snapshot("step 1").unwrap();

    let listed = Sandbox::list(project.path()).unwrap();
    let summary: Vec<(u32, usize)> = listed.iter().map(|info| (info.steps, info.files)).collect();
    assert_eq!(summary, [(0, 0), (1, 1)]);

    let root = first.root().to_path_buf();
    first.discard().unwrap();
    second.discard().unwrap();
    assert!(!root.exists());
    assert!(Sandbox::list(project.path()).unwrap().is_empty());
    let branches = git(project.path(), &["branch", "--list", "anvil/*"]).unwrap();
    assert!(branches.trim().is_empty(), "{branches}");
}

#[test]
fn windows_line_endings_survive_the_round_trip() {
    // core.autocrlf=true: files are LF in git, CRLF on disk (Windows' default).
    let project = tempfile::tempdir().unwrap();
    let path = project.path();
    git(path, &["init", "--quiet", "--initial-branch=main"]).unwrap();
    git(path, &["config", "core.autocrlf", "true"]).unwrap();
    write(path, "a.txt", "one\r\ntwo\r\n");
    git(path, &["add", "--all"]).unwrap();
    commit(path, "first").unwrap();

    let sandboxes = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::create(path, sandboxes.path()).unwrap();
    // The sandbox's checkout has CRLF too.
    assert_eq!(read(&sandbox.project(), "a.txt"), "one\r\ntwo\r\n");
    write(&sandbox.project(), "a.txt", "one\r\nTWO\r\n");
    // Your CRLF file matches git's LF version: no false conflict.
    sandbox.apply().unwrap();
    assert_eq!(read(path, "a.txt"), "one\r\nTWO\r\n");
}

#[test]
fn clear_errors_outside_a_repository() {
    let plain = tempfile::tempdir().unwrap();
    let sandboxes = tempfile::tempdir().unwrap();
    assert!(matches!(
        Sandbox::create(plain.path(), sandboxes.path()),
        Err(SandboxError::NotARepo(_))
    ));

    let empty = tempfile::tempdir().unwrap();
    git(empty.path(), &["init", "--quiet"]).unwrap();
    assert!(matches!(
        Sandbox::create(empty.path(), sandboxes.path()),
        Err(SandboxError::NoCommits)
    ));
}

#[test]
fn files_are_reviewed_one_by_one_before_applying() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    write(&sandbox.project(), "a.txt", "bye\n");
    write(&sandbox.project(), "src/two.rs", "pub fn two() {}\n");
    std::fs::remove_file(sandbox.project().join("src/lib.rs")).unwrap();
    sandbox.snapshot("step 1").unwrap();

    // Both versions of a file, for the side-by-side view.
    assert_eq!(sandbox.original("a.txt").unwrap(), b"hello\n");
    assert_eq!(sandbox.saved("a.txt").unwrap(), b"bye\n");

    // You reject the new file and the deletion, and keep only part of a.txt.
    sandbox.revert("src/two.rs").unwrap();
    sandbox.revert("src/lib.rs").unwrap();
    sandbox.write("a.txt", b"hello, bye\n").unwrap();
    sandbox.snapshot("review").unwrap();
    let changes = sandbox.changes().unwrap();
    assert_eq!(
        changes,
        [Change {
            kind: ChangeKind::Modified,
            path: "a.txt".into()
        }]
    );

    sandbox.apply().unwrap();
    assert_eq!(read(project.path(), "a.txt"), "hello, bye\n");
    assert!(project.path().join("src/lib.rs").exists());
    assert!(!project.path().join("src/two.rs").exists());
}

#[test]
fn rewind_turn_preserves_prior_edits_and_refuses_dirty_worktrees() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    write(&sandbox.project(), "a.txt", "first\n");
    sandbox.snapshot("first").unwrap();
    let revision = sandbox.checkpoint().unwrap();
    write(&sandbox.project(), "a.txt", "second\n");
    sandbox.snapshot("second").unwrap();
    write(&sandbox.project(), "a.txt", "external\n");
    assert!(sandbox.restore_checkpoint(&revision).is_err());
    assert_eq!(read(&sandbox.project(), "a.txt"), "external\n");
    write(&sandbox.project(), "a.txt", "second\n");
    sandbox.restore_checkpoint(&revision).unwrap();
    assert_eq!(read(&sandbox.project(), "a.txt"), "first\n");
    assert_eq!(read(project.path(), "a.txt"), "hello\n");
}

#[test]
fn your_own_edits_are_told_from_the_agents() {
    let (project, sandboxes) = (repo(), tempfile::tempdir().unwrap());
    let sandbox = Sandbox::create(project.path(), sandboxes.path()).unwrap();
    let root = sandbox.project();
    write(
        &root,
        "src/lib.rs",
        "agent
",
    );
    sandbox.snapshot("step 1: edit src/lib.rs").unwrap();
    assert!(sandbox.by_hand(None).unwrap().is_empty());

    // You edit two files; only the one you save is in your snapshot.
    write(
        &root, "a.txt", "mine
",
    );
    write(
        &root,
        "pages/[id].txt",
        "not a pattern
",
    );
    write(
        &root,
        "pages/d.txt",
        "matches [id]
",
    );
    write(
        &root,
        "left-over.txt",
        "a stopped step
",
    );
    write(
        &root,
        "target/out.txt",
        "ignored
",
    );
    let files = ["a.txt", "pages/[id].txt", "target/out.txt"].map(String::from);
    assert_eq!(sandbox.save_by_hand(&files).unwrap(), ["target/out.txt"]);
    assert_eq!(sandbox.by_hand(None).unwrap(), ["a.txt", "pages/[id].txt"]);
    // Saving the same text again is fine, and changes nothing.
    let steps = sandbox.steps().unwrap();
    sandbox.save_by_hand(&files).unwrap();
    assert_eq!(sandbox.steps().unwrap(), steps);

    // Since a checkpoint: only what came after it.
    sandbox.snapshot("step 2").unwrap();
    let checkpoint = sandbox.checkpoint().unwrap();
    assert!(sandbox.by_hand(Some(&checkpoint)).unwrap().is_empty());
    write(
        &root,
        "src/lib.rs",
        "agent, and me
",
    );
    sandbox.save_by_hand(&["src/lib.rs".to_string()]).unwrap();
    assert_eq!(sandbox.by_hand(Some(&checkpoint)).unwrap(), ["src/lib.rs"]);

    let mine = ["a.txt", "pages/[id].txt", "src/lib.rs"];
    assert_eq!(sandbox.by_hand(None).unwrap(), mine);

    // Both reach your project together, and undo takes both back.
    sandbox.apply().unwrap();
    assert_eq!(
        read(project.path(), "a.txt"),
        "mine
"
    );
    assert_eq!(
        read(project.path(), "src/lib.rs"),
        "agent, and me
"
    );
    assert!(!project.path().join("target/out.txt").exists());
    undo_apply(project.path()).unwrap();
    assert_eq!(
        read(project.path(), "a.txt"),
        "hello
"
    );
}
