//! The project folder, and the rule that no tool leaves it.
//!
//! Every path the model gives goes through [`ProjectRoot::resolve`] before any
//! tool touches the disk. Two checks:
//! 1. **The text of the path** ("lexical"): `..` may not climb above the project,
//!    an absolute path must point inside it, and `.git` is off limits.
//! 2. **The disk**: a link inside the project (a symlink, or a junction on
//!    Windows) can point anywhere, and its text can't show that. So we ask the
//!    disk where the path really leads (`canonicalize`).
//!
//! Plugins have folders of their own, outside the project. A tool may read in
//! the ones that are switched on, as `@rust-teacher/skills/...`, with the same
//! two checks, and never write there.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::ToolError;
use crate::shell::shell_path;
use crate::text::similarity;

/// The project folder.
#[derive(Debug, Clone)]
pub struct ProjectRoot {
    /// The folder as an absolute path. We build every tool path from this one,
    /// and commands run in it.
    dir: PathBuf,
    /// The same folder with every link followed. Only for the "is it inside?"
    /// check. (On Windows it looks like `\\?\C:\...`, which some programs don't
    /// accept as a working folder; that's why we keep `dir` too.)
    real: PathBuf,
    /// Plugins' folders, to read from only.
    folders: Vec<Folder>,
}

/// A folder besides the project: the model reads it as `@name/...`.
#[derive(Debug, Clone)]
struct Folder {
    /// With its `@`.
    name: String,
    dir: PathBuf,
    real: PathBuf,
    /// How commands write it ("/mnt/c/..." in WSL). A script's message may
    /// name a file that way, and the model then asks to read it.
    in_shell: String,
}

/// A path the model gave, checked and made absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPath {
    /// Where it is on disk.
    pub full: PathBuf,
    /// How the model sees it: relative to the project, with forward slashes
    /// ("src/main.rs"), or "." for the project folder itself.
    pub shown: String,
}

impl ProjectRoot {
    pub fn new(dir: &Path) -> Result<Self, ToolError> {
        let name = dir.display().to_string();
        let open = |error: std::io::Error| ToolError::io("open the project folder", &name, &error);
        let real = dir.canonicalize().map_err(open)?;
        if !real.is_dir() {
            return Err(ToolError::Rejected(format!("{name} is not a folder")));
        }
        // `absolute` turns a relative path into a full one using the current
        // folder, without following links.
        let dir = std::path::absolute(dir).map_err(open)?;
        Ok(Self {
            dir,
            real,
            folders: Vec::new(),
        })
    }

    /// Lets the tools read in `dir` as `@name/...`.
    pub(crate) fn add_folder(
        &mut self,
        name: &str,
        dir: &Path,
        shell: &[String],
    ) -> Result<(), ToolError> {
        let Self { dir, real, .. } = Self::new(dir)?;
        self.folders.push(Folder {
            name: format!("@{name}"),
            in_shell: shell_path(shell, &dir),
            dir,
            real,
        });
        Ok(())
    }

    /// The plugin folder `slashed` leads into, and the rest of the path.
    fn folder(&self, slashed: &str) -> Option<(&Folder, String)> {
        let after = |start: &str| {
            let rest = slashed.strip_prefix(start)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| rest.to_string())
        };
        self.folders.iter().find_map(|folder| {
            let rest = after(&folder.name)
                .or_else(|| after(&folder.in_shell))
                .or_else(|| {
                    let rest = strip_folder(Path::new(slashed), &folder.dir)?;
                    Some(rest.to_string_lossy().replace('\\', "/"))
                })?;
            Some((folder, rest))
        })
    }

    /// Refuses a path in a plugin's folder: those are only for reading.
    pub(crate) fn may_write(&self, path: &ProjectPath) -> Result<(), ToolError> {
        match self.folders.iter().find(|f| path.full.starts_with(&f.dir)) {
            Some(folder) => Err(ToolError::Forbidden(format!(
                "{} belongs to the plugin {}, which you can only read; change files in \
                 the project instead",
                path.shown,
                folder.name.trim_start_matches('@')
            ))),
            None => Ok(()),
        }
    }

    /// The project folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Checks a path the model gave and turns it into a [`ProjectPath`].
    pub fn resolve(&self, given: &str) -> Result<ProjectPath, ToolError> {
        let given = given.trim();
        // Models write both / and \. Windows accepts both, but on Linux a
        // backslash is a normal character in a file name, so we use / everywhere.
        let slashed = given.replace('\\', "/");
        if let Some((folder, rest)) = self.folder(&slashed) {
            let parts = walk(&rest, given)?;
            let full = join(&folder.dir, &parts);
            check_links(&folder.real, &full, given)?;
            let shown = if parts.is_empty() {
                folder.name.clone()
            } else {
                format!("{}/{}", folder.name, parts.join("/"))
            };
            return Ok(ProjectPath { full, shown });
        }
        let path = Path::new(&slashed);

        // An absolute path ("C:\..." or "/...") is fine if it points inside the
        // project; we keep only the part after the project folder.
        let rooted = matches!(
            path.components().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        );
        let relative = if rooted {
            let inside = strip_folder(path, &self.dir)
                .or_else(|| strip_folder(path, &self.real))
                .map(|inside| inside.to_string_lossy().replace('\\', "/"));
            match inside {
                Some(inside) => inside,
                // Small models take the project for a container's: "/",
                // "/app", "/workspace". They mean the project itself.
                None => as_if_root(&slashed).ok_or_else(|| outside(given))?,
            }
        } else {
            slashed.clone()
        };

        let parts = walk(&relative, given)?;
        let shown = if parts.is_empty() {
            ".".to_string()
        } else {
            parts.join("/")
        };
        let full = join(&self.dir, &parts);
        check_links(&self.real, &full, given)?;
        Ok(ProjectPath { full, shown })
    }

    /// [`Self::resolve`], for reading: small models leave out the `@` of a
    /// plugin's file. If the project has no such file, they mean the plugin's.
    pub(crate) fn resolve_to_read(&self, given: &str) -> Result<ProjectPath, ToolError> {
        let path = self.resolve(given)?;
        if path.full.exists() {
            return Ok(path);
        }
        let plugins = self.resolve(&format!("@{}", path.shown));
        let plugins = plugins.ok().filter(|path| {
            let in_one = self.folders.iter().any(|f| path.full.starts_with(&f.dir));
            in_one && path.full.exists()
        });
        Ok(plugins.unwrap_or(path))
    }

    /// How the model sees a path that a tool found on disk (search results).
    pub fn shown_for(&self, full: &Path) -> String {
        for folder in &self.folders {
            if let Ok(rest) = full.strip_prefix(&folder.dir) {
                let rest = rest.to_string_lossy().replace('\\', "/");
                return join_shown(&folder.name, &rest);
            }
        }
        let relative = full.strip_prefix(&self.dir).unwrap_or(full);
        let shown = relative.to_string_lossy().replace('\\', "/");
        if shown.is_empty() {
            ".".to_string()
        } else {
            shown
        }
    }

    /// "src/mian.rs does not exist. Similar names: src/main.rs." Small models
    /// often get a name slightly wrong; offering the real one saves a step.
    /// `advice` is added at the end ("To create a new file, ...").
    pub fn not_found(&self, path: &ProjectPath, advice: &str) -> ToolError {
        let (folder, wanted) = match path.shown.rsplit_once('/') {
            Some((folder, name)) => (folder, name),
            None => (".", path.shown.as_str()),
        };
        let mut message = format!("{} does not exist.", path.shown);
        match path.full.parent().map(fs::read_dir) {
            Some(Ok(entries)) => {
                let wanted = wanted.to_lowercase();
                let mut close: Vec<(f64, String)> = entries
                    .filter_map(Result::ok)
                    .filter(|entry| !entry.file_name().eq_ignore_ascii_case(".git"))
                    .filter_map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let score = similarity(&wanted, &name.to_lowercase());
                        (score >= 0.6).then(|| (score, join_shown(folder, &name)))
                    })
                    .collect();
                // Most similar first. `total_cmp` orders f64s (a plain `<` can't
                // sort them, because NaN isn't less or greater than anything).
                close.sort_by(|a, b| b.0.total_cmp(&a.0));
                if !close.is_empty() {
                    let names: Vec<String> = close.into_iter().take(3).map(|(_, n)| n).collect();
                    message.push_str(&format!(" Similar names: {}.", names.join(", ")));
                }
            }
            _ => message.push_str(&format!(" The folder {folder} doesn't exist either.")),
        }
        if !advice.is_empty() {
            message.push(' ');
            message.push_str(advice);
        }
        ToolError::Rejected(message)
    }
}

/// The path's parts, with `..` applied as we go. This is how the path *reads*;
/// nothing on disk is touched yet.
fn walk<'a>(relative: &'a str, given: &str) -> Result<Vec<&'a str>, ToolError> {
    let mut parts: Vec<&str> = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                // `pop` returns None when there's nothing left to go up from:
                // the `..` would leave the folder.
                if parts.pop().is_none() {
                    return Err(outside(given));
                }
            }
            // Windows quietly drops trailing dots and spaces from a name, so
            // ".git." and ".git " open the real .git folder there.
            name if windows_name(name).eq_ignore_ascii_case(".git") => {
                return Err(ToolError::Forbidden(
                    "Anvil doesn't read or change anything inside .git; \
                     use git commands with run_command instead"
                        .to_string(),
                ));
            }
            // On Windows "file.txt:hidden" opens a hidden stream inside the
            // file, and "C:" alone means a drive. Neither belongs in a path here.
            name if cfg!(windows) && name.contains(':') => {
                return Err(ToolError::Rejected(format!(
                    "{given}: a file name can't contain ':'"
                )));
            }
            name => parts.push(name),
        }
    }
    Ok(parts)
}

/// `fold` starts with the folder and adds one part at a time.
fn join(dir: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// The disk check: find the deepest part of `full` that exists, follow its
/// links, and make sure it's still inside `real`. Parts that don't exist yet
/// (a file about to be created) can't be links, so they can't escape.
fn check_links(real: &Path, full: &Path, given: &str) -> Result<(), ToolError> {
    // `ancestors()` yields the path itself, then its parent, and so on. The
    // project folder is one of them and always exists, so the loop finds one.
    for existing in full.ancestors() {
        match existing.canonicalize() {
            Ok(found) => {
                return if found.starts_with(real) {
                    Ok(())
                } else {
                    Err(outside(given))
                };
            }
            // Something is there (`symlink_metadata` doesn't follow links)
            // but it can't be followed: a link to a missing target. Writing
            // through it would create the target, wherever that is. Refuse.
            Err(_) if existing.symlink_metadata().is_ok() => {
                return Err(ToolError::Forbidden(format!(
                    "{given}: goes through a link whose target doesn't exist"
                )));
            }
            Err(_) => {}
        }
    }
    Err(outside(given))
}

/// "src" + "main.rs" -> "src/main.rs"; "." + "main.rs" -> "main.rs".
pub(crate) fn join_shown(folder: &str, name: &str) -> String {
    if folder == "." {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// Where a container keeps the project, as models imagine it: "/app/src"
/// is "src". None for any other absolute path.
fn as_if_root(slashed: &str) -> Option<String> {
    const ROOTS: [&str; 5] = ["/app", "/workspace", "/project", "/repo", "/code"];
    if slashed.trim_end_matches('/').is_empty() {
        return Some(String::new());
    }
    ROOTS.iter().find_map(|root| {
        let rest = slashed.strip_prefix(root)?;
        (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/').to_string())
    })
}

fn outside(given: &str) -> ToolError {
    ToolError::Forbidden(format!(
        "{given} is outside the project folder; use a path inside it, relative to the \
         project, like src/main.rs"
    ))
}

/// `path` with the leading `folder` removed, or None if it doesn't start
/// with it. Windows paths ignore letter case ("c:\Users" is "C:\users"), so
/// there the parts are compared without it.
fn strip_folder<'a>(path: &'a Path, folder: &Path) -> Option<&'a Path> {
    let mut rest = path.components();
    for want in folder.components() {
        let got = rest.next()?;
        let same = if cfg!(windows) {
            got.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&want.as_os_str().to_string_lossy())
        } else {
            got == want
        };
        if !same {
            return None;
        }
    }
    Some(rest.as_path())
}

/// The name Windows actually opens: it drops trailing dots and spaces.
/// Elsewhere a name is what it says.
fn windows_name(name: &str) -> &str {
    if cfg!(windows) {
        name.trim_end_matches(['.', ' '])
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use crate::error::ToolError;
    use crate::fixture::Fixture;

    #[test]
    fn relative_paths_are_cleaned_up() {
        let fx = Fixture::new();
        let root = fx.root();
        for given in [
            "src/main.rs",
            "src\\main.rs",
            "./src/../src/main.rs",
            " src//main.rs ",
        ] {
            let path = root.resolve(given).unwrap();
            assert_eq!(path.shown, "src/main.rs", "{given}");
            assert_eq!(
                path.full,
                fx.dir.path().join("src").join("main.rs"),
                "{given}"
            );
        }
        assert_eq!(root.resolve(".").unwrap().shown, ".");
    }

    #[test]
    fn climbing_out_is_forbidden() {
        let fx = Fixture::new();
        for given in [
            "..",
            "../secret.txt",
            "src/../../secret.txt",
            "..\\..\\Windows",
        ] {
            let error = fx.root().resolve(given).unwrap_err();
            assert!(matches!(error, ToolError::Forbidden(_)), "{given}: {error}");
        }
    }

    #[test]
    fn absolute_paths_must_point_inside() {
        let fx = Fixture::new();
        let inside = fx.dir.path().join("src").join("main.rs");
        let path = fx.root().resolve(&inside.display().to_string()).unwrap();
        assert_eq!(path.shown, "src/main.rs");

        let elsewhere = tempfile::tempdir().unwrap();
        let error = fx
            .root()
            .resolve(&elsewhere.path().display().to_string())
            .unwrap_err();
        assert!(matches!(error, ToolError::Forbidden(_)), "{error}");
    }

    /// "/" and a container's "/app" are what small models call the project.
    #[cfg(unix)]
    #[test]
    fn a_containers_root_is_the_project() {
        let fx = Fixture::new();
        for (given, shown) in [
            ("/", "."),
            ("/app", "."),
            ("/app/src/main.rs", "src/main.rs"),
            ("/workspace/src", "src"),
        ] {
            assert_eq!(fx.root().resolve(given).unwrap().shown, shown, "{given}");
        }
        for given in ["/etc/passwd", "/application", "/app/../.."] {
            assert!(fx.root().resolve(given).is_err(), "{given}");
        }
    }

    #[test]
    fn git_internals_are_off_limits() {
        let fx = Fixture::new();
        for given in [".git", ".git/HEAD", "src/../.GIT/config"] {
            let error = fx.root().resolve(given).unwrap_err();
            assert!(error.to_string().contains(".git"), "{given}: {error}");
        }
    }

    /// Makes `link` point at the folder `target`. Windows: a junction (a
    /// folder link) needs no admin rights, unlike a symlink. `#[cfg]` picks
    /// the code for the system we're compiling for.
    fn folder_link(link: &std::path::Path, target: &std::path::Path) {
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn a_link_pointing_outside_is_caught() {
        let fx = Fixture::new();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("secret.txt"), "not yours").unwrap();
        folder_link(&fx.dir.path().join("sneaky"), elsewhere.path());

        // The text "sneaky/secret.txt" looks harmless; only the disk shows where it goes.
        let error = fx.root().resolve("sneaky/secret.txt").unwrap_err();
        assert!(matches!(error, ToolError::Forbidden(_)), "{error}");
        // A file that doesn't exist yet, behind the link, is caught too.
        assert!(fx.root().resolve("sneaky/new.txt").is_err());
    }

    #[test]
    fn a_link_to_nowhere_is_caught() {
        let fx = Fixture::new();
        let elsewhere = tempfile::tempdir().unwrap();
        let gone = elsewhere.path().join("gone");
        std::fs::create_dir(&gone).unwrap();
        folder_link(&fx.dir.path().join("dangling"), &gone);
        // Now the target disappears; the link stays behind, pointing nowhere.
        std::fs::remove_dir(&gone).unwrap();

        for given in ["dangling", "dangling/new.txt"] {
            let error = fx.root().resolve(given).unwrap_err();
            assert!(matches!(error, ToolError::Forbidden(_)), "{given}: {error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_name_tricks_are_caught() {
        let fx = Fixture::new();
        // Windows drops trailing dots and spaces, so these all open .git.
        for given in [".git.", ".git ", ".git. ./HEAD"] {
            let error = fx.root().resolve(given).unwrap_err();
            assert!(error.to_string().contains(".git"), "{given}: {error}");
        }
        // Letter case doesn't matter in a Windows path.
        let inside = fx.dir.path().join("src").join("main.rs");
        let shouting = inside.display().to_string().to_uppercase();
        let path = fx.root().resolve(&shouting).unwrap();
        assert_eq!(path.shown.to_lowercase(), "src/main.rs");
    }

    #[tokio::test]
    async fn a_plugins_folder_can_be_read_but_not_changed() {
        let fx = Fixture::new();
        let plugin = tempfile::tempdir().unwrap();
        std::fs::create_dir(plugin.path().join("skills")).unwrap();
        std::fs::write(plugin.path().join("skills/tips.md"), "use lifetimes\n").unwrap();
        let tools = fx.toolbox.clone().with_folder("teacher", plugin.path());

        // By its name, by its path on disk, and not with a name it doesn't have.
        let full = plugin.path().join("skills").join("tips.md");
        for given in ["@teacher/skills/tips.md", &full.display().to_string()] {
            let path = tools.root.resolve(given).unwrap();
            assert_eq!(path.shown, "@teacher/skills/tips.md", "{given}");
            assert_eq!(path.full, full, "{given}");
        }
        assert_eq!(tools.root.resolve("@teacher").unwrap().shown, "@teacher");
        // Without the `@`: only to read, and only if the project has no such file.
        let short = "teacher/skills/tips.md";
        assert_eq!(tools.shown(short), "@teacher/skills/tips.md");
        assert_eq!(
            tools.shown("teacher/skills/other.md"),
            "teacher/skills/other.md"
        );
        assert_eq!(tools.root.resolve(short).unwrap().shown, short);
        std::fs::create_dir_all(fx.dir.path().join("teacher/skills")).unwrap();
        std::fs::write(fx.dir.path().join(short), "mine").unwrap();
        assert_eq!(tools.shown(short), short);
        assert_eq!(
            tools.root.resolve("@teachers/x").unwrap().full,
            fx.dir.path().join("@teachers").join("x")
        );
        // It's a folder of its own: no way out of it, not even to the project.
        for given in ["@teacher/..", "@teacher/skills/../../x"] {
            let error = tools.root.resolve(given).unwrap_err();
            assert!(matches!(error, ToolError::Forbidden(_)), "{given}: {error}");
        }

        let run = async |call| tools.run(&call, &Default::default()).await;
        let found = run(crate::ToolCall::Search {
            pattern: "lifetimes".into(),
            path: Some("@teacher".into()),
        });
        let text = found.await.unwrap().text;
        assert!(text.contains("@teacher/skills/tips.md:1:"), "{text}");
        let listed = run(crate::ToolCall::ListDir {
            path: "@teacher".into(),
            depth: Some(2),
        });
        let text = listed.await.unwrap().text;
        assert!(text.contains("@teacher/skills/tips.md"), "{text}");
        // A change, and a new file.
        for (path, search) in [("@teacher/skills/tips.md", "use"), ("@teacher/new.md", "")] {
            let edit = run(crate::ToolCall::Edit {
                path: path.into(),
                search: search.into(),
                replace: "changed".into(),
            });
            let error = edit.await.unwrap_err();
            assert!(matches!(error, ToolError::Forbidden(_)), "{path}: {error}");
        }
        assert!(!plugin.path().join("new.md").exists());
    }

    #[test]
    fn a_missing_file_gets_similar_names() {
        let fx = Fixture::new();
        let path = fx.root().resolve("src/confg.rs").unwrap();
        let message = fx.root().not_found(&path, "").to_string();
        assert_eq!(
            message,
            "src/confg.rs does not exist. Similar names: src/config.rs."
        );

        let path = fx.root().resolve("nope/file.rs").unwrap();
        let message = fx.root().not_found(&path, "Try list_dir.").to_string();
        assert!(
            message.contains("The folder nope doesn't exist either. Try list_dir."),
            "{message}"
        );
    }
}
