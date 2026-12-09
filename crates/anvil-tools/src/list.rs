//! list_dir: what's in a folder, skipping what .gitignore hides.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use crate::error::ToolError;
use crate::paths::ProjectRoot;
use crate::text::{count, human_size};
use crate::{Settings, ToolOutput};

/// Lists `path` and, for `depth` 2 or more, what's inside its subfolders too.
/// `depth` 1 is the folder's own entries.
pub(crate) fn list_dir(
    root: &ProjectRoot,
    settings: &Settings,
    path: &str,
    depth: usize,
) -> Result<ToolOutput, ToolError> {
    let path = root.resolve(path)?;
    match fs::metadata(&path.full) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(root.not_found(&path, ""));
        }
        Err(error) => return Err(ToolError::io("list", &path.shown, &error)),
        Ok(meta) if !meta.is_dir() => {
            return Err(ToolError::Rejected(format!(
                "{} is a file, not a folder; use read_file to see it",
                path.shown
            )));
        }
        Ok(_) => {}
    }

    let mut folders = Vec::new();
    let mut files = Vec::new();
    // For the ".gitignore hid N" count: every folder whose entries we listed,
    // and how many entries we listed in each.
    let mut opened = vec![path.full.clone()];
    let mut listed_in: HashMap<PathBuf, usize> = HashMap::new();
    // max_depth 1 is the folder's own entries; 2 adds its subfolders' entries.
    for entry in walker(&path.full).max_depth(Some(depth)).build() {
        // A walker entry is a `Result`: one unreadable entry shouldn't stop the list.
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::debug!(%error, "list_dir skipped an entry");
                continue;
            }
        };
        if entry.depth() == 0 {
            continue; // the folder itself
        }
        // Full project paths ("src/util/", not "util/"): the model can pass them
        // straight to the next tool, without joining folder and name itself.
        // Made from the entry's whole path: folder + name would turn
        // src/util/mod.rs into src/mod.rs once we go deeper than one level.
        let shown = root.shown_for(entry.path());
        if let Some(parent) = entry.path().parent() {
            // `entry` API: get the count for this key, inserting 0 first if missing.
            *listed_in.entry(parent.to_path_buf()).or_default() += 1;
        }
        let kind = entry.file_type();
        // The walker doesn't follow links, so only a real folder gets opened.
        if kind.is_some_and(|kind| kind.is_dir()) && entry.depth() < depth {
            opened.push(entry.path().to_path_buf());
        }
        // A link's own type is "link"; `path().is_dir()` follows it, so a
        // linked folder is listed as a folder.
        let is_dir =
            kind.is_some_and(|kind| kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()));
        if is_dir {
            folders.push(format!("{shown}/"));
        } else {
            let size = entry.metadata().map_or(0, |meta| meta.len());
            files.push(format!("{shown}  ({})", human_size(size)));
        }
    }

    // How many entries .gitignore hid: in each folder we opened, everything on
    // disk, minus what we listed, minus .git. The model should know `target/`
    // exists even if it isn't shown.
    let hidden: usize = opened
        .iter()
        .map(|folder| {
            let listed = listed_in.get(folder).copied().unwrap_or(0);
            on_disk(folder).saturating_sub(listed)
        })
        .sum();

    let levels = if depth > 1 {
        format!(" ({depth} levels)")
    } else {
        String::new()
    };
    let heading = format!(
        "{}: {}, {}{levels}",
        path.shown,
        count(folders.len(), "folder", "folders"),
        count(files.len(), "file", "files")
    );
    let summary = format!("Listed {heading}");
    // Folders first, then files; each group sorted by the walker.
    let entries: Vec<String> = folders.into_iter().chain(files).collect();
    let mut out = if entries.is_empty() {
        vec![format!("{} is empty.", path.shown)]
    } else {
        vec![heading]
    };
    out.extend(entries.iter().take(settings.list_max_entries).cloned());
    if entries.len() > settings.list_max_entries {
        out.push(format!(
            "[... and {} more; list a subfolder, or search for a name]",
            entries.len() - settings.list_max_entries
        ));
    }
    if hidden > 0 {
        out.push(format!("[{hidden} more hidden by .gitignore]"));
    }
    Ok(ToolOutput {
        exit_code: None,
        summary,
        text: out.join("\n"),
    })
}

/// Every file in the project that list_dir and search would show: .gitignore
/// obeyed, .git skipped, links not followed. Sorted by name in each folder, so
/// the order is the same every run. The repo map (Milestone 5) uses this.
pub fn project_files(dir: &Path) -> Vec<PathBuf> {
    walker(dir)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(ignore::DirEntry::into_path)
        .collect()
}

/// How many entries a folder has on disk, not counting .git.
fn on_disk(folder: &Path) -> usize {
    fs::read_dir(folder).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| !is_git_dir(&entry.file_name()))
            .count()
    })
}

/// ripgrep's walker with Anvil's rules, for list_dir and search:
/// - obey .gitignore, even before `git init` (`require_git(false)`);
/// - ignore the user's global gitignore, so results are the same on every machine;
/// - show dotfiles such as .gitignore (`hidden(false)`), but never enter .git;
/// - sort by name, so the output is the same every time (good for the KV cache).
pub(crate) fn walker(start: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(start);
    builder
        .hidden(false)
        .require_git(false)
        .git_global(false)
        .filter_entry(|entry| !is_git_dir(entry.file_name()))
        .sort_by_file_name(|a, b| a.cmp(b));
    builder
}

pub(crate) fn is_git_dir(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

#[cfg(test)]
mod tests {
    use super::list_dir;
    use crate::fixture::Fixture;

    fn list(fx: &Fixture, path: &str) -> String {
        list_deep(fx, path, 1)
    }

    fn list_deep(fx: &Fixture, path: &str, depth: usize) -> String {
        list_dir(fx.root(), fx.settings(), path, depth)
            .unwrap()
            .text
    }

    #[test]
    fn the_project_folder_without_ignored_files() {
        let fx = Fixture::new();
        let text = list(&fx, ".");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                ".: 3 folders, 4 files",
                "assets/",
                "notes/",
                "src/",
                ".gitignore  (14 B)",
                "Cargo.toml  (59 B)",
                "README.md  (50 B)",
                "windows.txt  (37 B)",
                "[2 more hidden by .gitignore]",
            ]
        );
    }

    #[test]
    fn a_subfolder_shows_full_paths() {
        let fx = Fixture::new();
        let text = list(&fx, "src");
        assert!(
            text.starts_with("src: 1 folder, 2 files\nsrc/util/\nsrc/config.rs"),
            "{text}"
        );
    }

    #[test]
    fn deeper_levels_keep_their_full_paths() {
        let fx = Fixture::new();
        let two = list_deep(&fx, "src", 2);
        let lines: Vec<&str> = two.lines().collect();
        assert_eq!(lines[0], "src: 1 folder, 3 files (2 levels)", "{two}");
        // Folder + name would have made this "src/mod.rs".
        assert!(lines.contains(&"src/util/mod.rs  (43 B)"), "{two}");

        // One level less: the subfolder is listed, but not what's inside it.
        let text = list_deep(&fx, ".", 2);
        assert!(text.contains("\nsrc/util/\n"), "{text}");
        assert!(!text.contains("src/util/mod.rs"), "{text}");
    }

    #[test]
    fn hidden_entries_are_counted_in_every_opened_folder() {
        let fx = Fixture::new();
        // *.log is ignored everywhere, so this one is hidden too.
        std::fs::write(fx.dir.path().join("src/debug.log"), "x").unwrap();
        // One level: only the project folder's target/ and build.log.
        assert!(list(&fx, ".").ends_with("[2 more hidden by .gitignore]"));
        // Two levels: src/ was opened, so its debug.log counts as well.
        let text = list_deep(&fx, ".", 2);
        assert!(text.ends_with("[3 more hidden by .gitignore]"), "{text}");
    }

    #[test]
    fn project_files_skips_what_list_dir_hides() {
        let fx = Fixture::new();
        let shown: Vec<String> = super::project_files(fx.dir.path())
            .iter()
            .map(|path| fx.root().shown_for(path))
            .collect();
        assert!(shown.contains(&"src/util/mod.rs".to_string()), "{shown:?}");
        // .gitignore hides target/ and *.log; .git is never entered.
        assert!(
            !shown.iter().any(|path| path.starts_with("target")
                || path.ends_with(".log")
                || path.starts_with(".git/")),
            "{shown:?}"
        );
    }

    #[test]
    fn long_listings_are_cut() {
        let fx = Fixture::with(|s| s.list_max_entries = 3);
        let text = list(&fx, ".");
        assert!(text.contains("src/\n[... and 4 more;"), "{text}");
    }

    #[test]
    fn a_file_is_not_a_folder() {
        let fx = Fixture::new();
        let error = list_dir(fx.root(), fx.settings(), "README.md", 1).unwrap_err();
        assert!(error.to_string().contains("use read_file"), "{error}");
    }
}
