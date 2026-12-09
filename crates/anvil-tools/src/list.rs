//! list_dir: what's in a folder, skipping what .gitignore hides.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use ignore::WalkBuilder;

use crate::error::ToolError;
use crate::paths::{ProjectRoot, join_shown};
use crate::text::{count, human_size};
use crate::{Settings, ToolOutput};

pub(crate) fn list_dir(
    root: &ProjectRoot,
    settings: &Settings,
    path: &str,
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
    // max_depth 1: the folder's own entries, not what's inside its subfolders.
    for entry in walker(&path.full).max_depth(Some(1)).build() {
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
        let shown = join_shown(&path.shown, &entry.file_name().to_string_lossy());
        // A link's own type is "link"; `path().is_dir()` follows it, so a
        // linked folder is listed as a folder.
        let is_dir = entry
            .file_type()
            .is_some_and(|kind| kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()));
        if is_dir {
            folders.push(format!("{shown}/"));
        } else {
            let size = entry.metadata().map_or(0, |meta| meta.len());
            files.push(format!("{shown}  ({})", human_size(size)));
        }
    }

    // How many entries .gitignore hid: everything on disk, minus what we listed,
    // minus .git. The model should know `target/` exists even if it isn't shown.
    let on_disk = fs::read_dir(&path.full).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| !is_git_dir(&entry.file_name()))
            .count()
    });
    let hidden = on_disk.saturating_sub(folders.len() + files.len());

    let heading = format!(
        "{}: {}, {}",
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
        list_dir(fx.root(), fx.settings(), path).unwrap().text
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
    fn long_listings_are_cut() {
        let fx = Fixture::with(|s| s.list_max_entries = 3);
        let text = list(&fx, ".");
        assert!(text.contains("src/\n[... and 4 more;"), "{text}");
    }

    #[test]
    fn a_file_is_not_a_folder() {
        let fx = Fixture::new();
        let error = list_dir(fx.root(), fx.settings(), "README.md").unwrap_err();
        assert!(error.to_string().contains("use read_file"), "{error}");
    }
}
