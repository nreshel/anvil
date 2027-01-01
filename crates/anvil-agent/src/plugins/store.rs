//! Where installed plugins live, and how one gets there.
//!
//! `~/.anvil/plugins/<name>/` is Anvil's own copy: later changes to the folder
//! or repository it came from change nothing here. `<name>.json` next to it
//! says where it came from. `~/.anvil/plugin-data/<name>/` is for what its
//! hooks want to keep.
//!
//! Installing only copies files. Nothing from the plugin runs, git included:
//! no hooks, no submodules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use anvil_mcp::{Connection, Keeper, McpError, ServerSpec};

use super::servers::{self, ToolInfo};
use super::{MANIFESTS, MAX_BYTES, MAX_FILES, Plugin, files, keys, part, text};

/// Where a plugin came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "lowercase")]
pub enum Origin {
    /// Made in Anvil, or put in its folder by hand.
    Here,
    Folder {
        path: PathBuf,
    },
    Git {
        address: String,
        /// None: the repository's main one.
        #[serde(default)]
        branch: Option<String>,
        /// Where in the repository; "" is the top.
        #[serde(default)]
        folder: String,
    },
}

/// What `<name>.json` holds.
#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    origin: Origin,
    /// A hash of its files as they were installed, to notice your own changes.
    #[serde(default)]
    installed: String,
    /// What Anvil knows about its tool servers, by their names. Here, not in
    /// the plugin's files: changing it changes nothing you approved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    servers: BTreeMap<String, Notes>,
}

/// About one of a plugin's tool servers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Notes {
    /// The tools it had when it was last tried.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolInfo>,
    /// The ones you switched off.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    off: BTreeSet<String>,
    /// Kept running between messages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keep: bool,
    /// You signed in to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    signed_in: bool,
}

/// What went wrong, in words for you.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginError {
    #[error("Couldn't {action} {path}: {reason}")]
    Io {
        action: &'static str,
        path: String,
        reason: String,
    },
    #[error(
        "That doesn't look like a Git address. Use one like https://github.com/someone/plugin, \
         or someone/plugin for GitHub."
    )]
    Address,
    #[error(
        "Git couldn't get it: {0}. Is the address right? For a private repository, clone it \
         yourself and add the folder."
    )]
    Git(String),
    #[error("Git isn't installed, or can't be started: {0}")]
    NoGit(String),
    #[error(
        "There's no plugin in there: no skills, commands, hooks or tools, and no plugin.json. A \
         plugin has at least one of them."
    )]
    Nothing,
    #[error("{0} is installed already. Remove it first, or give the other one another name.")]
    Taken(String),
    #[error("A plugin's name needs letters or digits.")]
    Name,
    #[error("It's too big for a plugin (the limit is {MAX_FILES} files and 20 MB).")]
    TooBig,
    #[error("The {0} is too long: {1} characters at most.")]
    TooLong(&'static str, usize),
    #[error("That can't be used: {0}.")]
    Pasted(String),
    #[error("{0}")]
    Part(String),
    #[error("{0} isn't installed.")]
    Missing(String),
    #[error("{0} didn't come from Git, so there's no newer version to get.")]
    NotFromGit(String),
    #[error("Couldn't keep the key safe: {0}. You can set it as an environment variable instead.")]
    Keys(String),
}

pub(super) type Result<T> = std::result::Result<T, PluginError>;

/// The longest description of a skill: the model picks skills by those, and
/// reads all of them each time.
pub(super) const ABOUT: usize = 500;

pub(super) fn failed<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl Fn(io::Error) -> PluginError + 'a {
    move |error| PluginError::Io {
        action,
        path: path.display().to_string(),
        reason: error.to_string(),
    }
}

impl Origin {
    /// For people: "From github.com/someone/plugin".
    pub fn shown(&self) -> String {
        match self {
            Self::Here => "Made here".into(),
            Self::Folder { .. } => "From a folder on this PC".into(),
            Self::Git {
                address, folder, ..
            } => {
                let address = address
                    .split_once("://")
                    .map_or(address.as_str(), |(_, rest)| rest)
                    .trim_end_matches(".git");
                let slash = if folder.is_empty() { "" } else { "/" };
                format!("From {address}{slash}{folder}")
            }
        }
    }
}

/// The plugins found in one place, not installed yet.
#[derive(Debug, Clone)]
pub struct Found {
    pub plugins: Vec<Plugin>,
    /// A repository's copy, deleted when nobody needs it anymore.
    _copy: Option<Arc<TempDir>>,
}

/// The plugins in a folder: the folder itself, or else the ones inside it
/// (a repository with several).
pub fn look_in_folder(folder: &Path) -> Result<Found> {
    let mut plugins = find(folder)?;
    for plugin in &mut plugins {
        plugin.origin = Origin::Folder {
            path: plugin.dir.clone(),
        };
    }
    Ok(Found {
        plugins,
        _copy: None,
    })
}

/// The plugins in a Git repository. Gets a copy of it, which takes a while:
/// not for the window's thread.
pub fn look_in_git(address: &str) -> Result<Found> {
    fetch(&parse(address)?)
}

fn fetch(origin: &Origin) -> Result<Found> {
    let Origin::Git {
        address,
        branch,
        folder,
    } = origin
    else {
        return Err(PluginError::Address);
    };
    let copy = tempfile::Builder::new()
        .prefix("anvil-plugin-")
        .tempdir()
        .map_err(failed("make a folder in", &std::env::temp_dir()))?;
    // Its folder's name is the plugin's, if the plugin doesn't say one.
    let name = address.trim_end_matches('/').trim_end_matches(".git");
    let name = name.rsplit(['/', ':']).next().and_then(text::slug);
    let top = copy.path().join(name.unwrap_or_else(|| "plugin".into()));
    clone(address, branch.as_deref(), &top)?;

    let start = folder
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(top.clone(), |path, part| path.join(part));
    // `..` in the address would leave the copy.
    let inside = |start: &Path| {
        Some(
            start
                .canonicalize()
                .ok()?
                .starts_with(top.canonicalize().ok()?),
        )
    };
    if inside(&start) != Some(true) {
        return Err(PluginError::Nothing);
    }
    let mut plugins = find(&start)?;
    for plugin in &mut plugins {
        let folder = plugin.dir.strip_prefix(&top).unwrap_or(Path::new(""));
        plugin.origin = Origin::Git {
            address: address.clone(),
            branch: branch.clone(),
            folder: folder.to_string_lossy().replace('\\', "/"),
        };
    }
    Ok(Found {
        plugins,
        _copy: Some(Arc::new(copy)),
    })
}

/// Something Anvil can use. An AGENTS.md alone isn't enough: many projects
/// have one, for themselves.
fn usable(plugin: &Plugin) -> bool {
    let parts = !(plugin.skills.is_empty()
        && plugin.commands.is_empty()
        && plugin.hooks.is_empty()
        && plugin.servers.is_empty());
    parts || plugin.always.is_some() && plugin.dir.join(MANIFESTS[0]).is_file()
}

fn find(top: &Path) -> Result<Vec<Plugin>> {
    let whole = Plugin::read(top);
    if usable(&whole) {
        return Ok(vec![whole]);
    }
    // A repository with several plugins can list them.
    let mut found: Vec<Plugin> = Vec::new();
    let list = text::read(&top.join(".claude-plugin/marketplace.json"))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_default();
    for entry in list["plugins"].as_array().into_iter().flatten() {
        if let Some(dir) = entry["source"].as_str().and_then(|path| whole.inside(path)) {
            found.push(Plugin::read(&dir));
        }
    }
    found.retain(usable);
    if found.is_empty() {
        // Or they're a few folders down.
        let mut level = vec![top.to_path_buf()];
        for _ in 0..3 {
            let inside: Vec<PathBuf> = level
                .iter()
                .flat_map(|folder| text::children(folder))
                .filter(|path| path.is_dir() && !path.is_symlink())
                .filter(|path| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    !name.starts_with('.') && name != "node_modules" && name != "target"
                })
                .take(MAX_FILES)
                .collect();
            level.clear();
            for folder in inside {
                let plugin = Plugin::read(&folder);
                if usable(&plugin) {
                    found.push(plugin);
                } else {
                    level.push(folder);
                }
            }
        }
    }
    // Anvil can't use any of it, but it is a plugin: the review says so.
    if found.is_empty() && MANIFESTS.iter().any(|m| top.join(m).is_file()) {
        return Ok(vec![whole]);
    }
    if found.is_empty() {
        return Err(PluginError::Nothing);
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.dedup_by(|a, b| a.dir == b.dir);
    Ok(found)
}

/// Reads what you typed: an address, `someone/plugin` for GitHub, or the page
/// of a folder there (`https://github.com/someone/many/tree/main/one`).
pub(super) fn parse(given: &str) -> Result<Origin> {
    let given = given.trim().trim_end_matches('/');
    if given.is_empty() || given.starts_with('-') || given.contains(char::is_whitespace) {
        return Err(PluginError::Address);
    }
    let parts: Vec<&str> = given.split('/').collect();
    let plain = |part: &&str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let full = if let [owner, _] = parts.as_slice()
        && parts.iter().all(plain)
        && !owner.contains('.')
    {
        format!("https://github.com/{given}")
    } else if parts.len() > 2 && parts[0].contains('.') && parts.iter().all(plain) {
        format!("https://{given}")
    } else {
        given.to_string()
    };
    // Plain http:// and git:// could be changed on the way here.
    let known = ["https://", "ssh://", "git@", "file://"];
    if !known.iter().any(|start| full.starts_with(start)) {
        return Err(PluginError::Address);
    }
    let (address, rest) = match full.split_once("/tree/") {
        Some((address, rest)) => (address.trim_end_matches("/-").to_string(), rest),
        None => (full.clone(), ""),
    };
    let (branch, folder) = rest.split_once('/').unwrap_or((rest, ""));
    if branch.starts_with('-') {
        return Err(PluginError::Address);
    }
    Ok(Origin::Git {
        address,
        branch: (!branch.is_empty()).then(|| branch.to_string()),
        folder: folder.to_string(),
    })
}

fn clone(address: &str, branch: Option<&str>, to: &Path) -> Result<()> {
    let mut git = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        git.creation_flags(CREATE_NO_WINDOW);
    }
    for setting in [
        // Scripts keep the line ends they were written with: bash can't read
        // a script with Windows ones.
        "core.autocrlf=false",
        // A link arrives as a small text file, so it can't lead anywhere.
        "core.symlinks=false",
        "protocol.ext.allow=never",
        // Give up if nothing arrives for 30 seconds.
        "http.lowSpeedLimit=1000",
        "http.lowSpeedTime=30",
    ] {
        git.args(["-c", setting]);
    }
    git.args([
        "clone",
        "--quiet",
        "--depth",
        "1",
        "--single-branch",
        "--no-tags",
    ]);
    git.arg("--no-recurse-submodules");
    if let Some(branch) = branch {
        git.args(["--branch", branch]);
    }
    let output = git
        // After `--`, nothing is an option.
        .args(["--", address])
        .arg(to)
        // Never wait for a password: there's nobody to type it.
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .output()
        .map_err(|error| PluginError::NoGit(error.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let mut lines = said.lines().rev().map(str::trim);
    let why = lines.find(|line| line.starts_with("fatal:") || line.starts_with("error:"));
    let why = why
        .unwrap_or("no reason given")
        .trim_start_matches("fatal: ");
    Err(PluginError::Git(why.trim_end_matches('.').to_string()))
}

/// The installed plugins.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The store in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    pub fn at(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    fn folder(&self) -> PathBuf {
        self.root.join("plugins")
    }

    fn record(&self, name: &str) -> PathBuf {
        self.folder().join(format!("{name}.json"))
    }

    fn data(&self, name: &str) -> PathBuf {
        self.root.join("plugin-data").join(name)
    }

    /// Every installed plugin, by name.
    pub fn list(&self) -> Vec<Plugin> {
        let folders = text::children(&self.folder()).into_iter();
        folders
            .filter(|path| path.is_dir())
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?.to_string();
                // Others are half-finished copies, or not ours.
                (text::slug(&name).as_deref() == Some(&name)).then(|| self.read(&name))
            })
            .collect()
    }

    pub(crate) fn read(&self, name: &str) -> Plugin {
        let mut plugin = Plugin::read(&self.folder().join(name));
        // The folder decides, whatever its plugin.json says since you edited
        // it: your settings for it go by this name.
        plugin.name = name.to_string();
        plugin.data = self.data(name);
        if let Some(record) = self.recorded(name) {
            plugin.origin = record.origin;
            for server in &mut plugin.servers {
                if let Some(notes) = record.servers.get(&server.spec.name) {
                    server.tools.clone_from(&notes.tools);
                    server.off.clone_from(&notes.off);
                    server.keep = notes.keep;
                    server.signed_in = notes.signed_in;
                }
            }
        }
        plugin
    }

    fn recorded(&self, name: &str) -> Option<Record> {
        serde_json::from_str(&text::read(&self.record(name))?).ok()
    }

    pub fn has(&self, name: &str) -> bool {
        self.folder().join(name).exists()
    }

    /// Copies a plugin that was found into the store.
    pub fn install(&self, plugin: &Plugin) -> Result<Plugin> {
        let name = text::slug(&plugin.name).ok_or(PluginError::Name)?;
        if self.has(&name) {
            return Err(PluginError::Taken(name));
        }
        let new = self.copy(&plugin.dir, &name)?;
        let place = self.folder().join(&name);
        fs::rename(&new, &place).map_err(failed("write", &place))?;
        self.write_record(&name, &plugin.origin, BTreeMap::new())?;
        Ok(self.read(&name))
    }

    /// Copies a folder's files next to where they go, and returns where.
    fn copy(&self, from: &Path, name: &str) -> Result<PathBuf> {
        let to = self.folder().join(format!(".new-{name}"));
        // Left over from a time it was interrupted.
        if to.exists() {
            fs::remove_dir_all(&to).map_err(failed("delete", &to))?;
        }
        let files = files(from);
        let size = |file: &String| from.join(file).metadata().map_or(0, |meta| meta.len());
        if files.len() > MAX_FILES || files.iter().map(size).sum::<u64>() > MAX_BYTES {
            return Err(PluginError::TooBig);
        }
        fs::create_dir_all(&to).map_err(failed("make", &to))?;
        for file in files {
            let (from, to) = (from.join(&file), to.join(&file));
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(failed("make", parent))?;
            }
            if cfg!(windows) {
                // Only the content: a read-only file couldn't be updated.
                let bytes = fs::read(&from).map_err(failed("read", &from))?;
                fs::write(&to, bytes).map_err(failed("write", &to))?;
            } else {
                // With its mode: a script stays one you can run.
                fs::copy(&from, &to).map_err(failed("write", &to))?;
            }
        }
        Ok(to)
    }

    fn write_record(
        &self,
        name: &str,
        origin: &Origin,
        servers: BTreeMap<String, Notes>,
    ) -> Result<()> {
        let record = Record {
            origin: origin.clone(),
            installed: contents(&self.folder().join(name)),
            servers,
        };
        self.save_record(name, &record)
    }

    fn save_record(&self, name: &str, record: &Record) -> Result<()> {
        let path = self.record(name);
        let text = serde_json::to_string_pretty(record).unwrap_or_default();
        fs::write(&path, text).map_err(failed("write", &path))
    }

    /// Remembers the tools a plugin's server has, as trying it found them.
    pub fn saw_tools(&self, name: &str, server: &str, tools: &[ToolInfo]) -> Result<Plugin> {
        self.note(name, server, |notes| notes.tools = tools.to_vec())
    }

    /// Switches these tools of a plugin's server off, and the others on.
    /// `off` goes by the server's own names for them.
    pub fn switch_off(&self, name: &str, server: &str, off: &BTreeSet<String>) -> Result<Plugin> {
        self.note(name, server, |notes| notes.off.clone_from(off))
    }

    /// Keeps a plugin's server running between messages (`true`), or starts
    /// it for each one. Like the switches, it's no change to approve.
    pub fn keep_running(&self, name: &str, server: &str, keep: bool) -> Result<Plugin> {
        self.note(name, server, |notes| notes.keep = keep)
    }

    /// Remembers that you signed in to a plugin's server, or, with `false`,
    /// signs you out: what was kept of the sign-in is deleted.
    pub fn signed_in(&self, name: &str, server: &str, signed_in: bool) -> Result<Plugin> {
        let plugin = self.note(name, server, |notes| notes.signed_in = signed_in)?;
        if !signed_in {
            keys::sign_in(name, server).clear();
        }
        Ok(plugin)
    }

    fn note(&self, name: &str, server: &str, change: impl FnOnce(&mut Notes)) -> Result<Plugin> {
        self.check(name)?;
        let mut record = self.recorded(name).unwrap_or_else(|| Record {
            // Put in its folder by hand.
            origin: Origin::Here,
            installed: contents(&self.folder().join(name)),
            servers: BTreeMap::new(),
        });
        let notes = record.servers.entry(server.to_string()).or_default();
        change(notes);
        let tried = !notes.tools.is_empty() || !notes.off.is_empty();
        if !tried && !notes.keep && !notes.signed_in {
            record.servers.remove(server);
        }
        self.save_record(name, &record)?;
        Ok(self.read(name))
    }

    /// You changed files in it since it was installed: an update would
    /// replace them.
    pub fn edited(&self, name: &str) -> bool {
        self.recorded(name)
            .is_some_and(|record| record.installed != contents(&self.folder().join(name)))
    }

    /// Gets the newest version from Git. Returns the files that are different
    /// now. Takes a while: not for the window's thread.
    pub fn update(&self, name: &str) -> Result<Vec<String>> {
        self.check(name)?;
        let plugin = self.read(name);
        if !matches!(plugin.origin, Origin::Git { .. }) {
            return Err(PluginError::NotFromGit(name.into()));
        }
        // `found` holds the copy: it's deleted at the end of this function.
        let found = fetch(&plugin.origin)?;
        let newest = found.plugins.first().ok_or(PluginError::Nothing)?;

        let new = self.copy(&newest.dir, name)?;
        let place = self.folder().join(name);
        let old = self.folder().join(format!(".old-{name}"));
        if old.exists() {
            fs::remove_dir_all(&old).map_err(failed("delete", &old))?;
        }
        let changed = differences(&place, &new);
        fs::rename(&place, &old).map_err(failed("replace", &place))?;
        if let Err(error) = fs::rename(&new, &place) {
            // Put the old one back, so it isn't gone.
            let _ = fs::rename(&old, &place);
            return Err(failed("write", &place)(error));
        }
        if let Err(error) = fs::remove_dir_all(&old) {
            tracing::warn!(%error, name, "an old version of the plugin is left over");
        }
        // What you switched off stays off.
        let notes = self.recorded(name).map(|record| record.servers);
        self.write_record(name, &newest.origin, notes.unwrap_or_default())?;
        Ok(changed)
    }

    /// Deletes a plugin, what its hooks kept, and its servers' keys and
    /// sign-ins.
    pub fn remove(&self, name: &str) -> Result<()> {
        self.check(name)?;
        let servers = self.read(name).servers;
        let places = servers.iter().flat_map(|s| s.spec.connection.places());
        keys::forget(name, &places.collect::<Vec<_>>());
        for server in servers.iter().filter(|server| server.signed_in) {
            keys::sign_in(name, &server.spec.name).clear();
        }
        let place = self.folder().join(name);
        fs::remove_dir_all(&place).map_err(failed("delete", &place))?;
        for (path, folder) in [(self.record(name), false), (self.data(name), true)] {
            let done = if folder {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            if let Err(error) = done
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(failed("delete", &path)(error));
            }
        }
        Ok(())
    }

    /// Makes a plugin of your own, with one skill to start from. The skill's
    /// path is in `skills[0].path`.
    pub fn create(&self, name: &str) -> Result<Plugin> {
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        let skill = format!(
            "---\nname: {slug}\ndescription: What this how-to is for, and when to use it.\n---\n\n\
             # {name}\n\nWrite the steps here, the way you'd explain them to a person.\n\n\
             1. First ...\n2. Then ...\n",
            name = name.trim()
        );
        let files = [(format!("skills/{slug}/SKILL.md"), skill)];
        self.make(&slug, "What it's for, in one line.", &files)
    }

    /// Makes a plugin with this skill in it: what the model wrote and you
    /// approved.
    pub fn add(&self, name: &str, description: &str, instructions: &str) -> Result<Plugin> {
        self.can_add(name, description, instructions)?;
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        let skill = format!(
            "---\nname: {slug}\ndescription: {description}\n---\n\n{}\n",
            instructions.trim()
        );
        let files = [(format!("skills/{slug}/SKILL.md"), skill)];
        self.make(&slug, description, &files)
    }

    /// Why [`Store::add`] would say no, before you're asked about it.
    pub(crate) fn can_add(&self, name: &str, about: &str, instructions: &str) -> Result<()> {
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        if self.has(&slug) {
            return Err(PluginError::Taken(slug));
        }
        for (what, text, most) in [
            ("description", about, ABOUT),
            ("skill", instructions, super::run::SKILL),
        ] {
            if text.chars().count() > most {
                return Err(PluginError::TooLong(what, most));
            }
        }
        Ok(())
    }

    /// Makes a plugin that brings these tool servers, see [`super::servers_in`].
    pub fn connect(&self, name: &str, servers: &[ServerSpec]) -> Result<Plugin> {
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        let shown: Vec<_> = servers.iter().map(|s| s.connection.shown()).collect();
        let about = format!("Tools from {}", shown.join(", "));
        self.make(&slug, &about, &[mcp_json(servers)])
    }

    /// Makes a plugin that brings these tool servers, like [`Self::connect`],
    /// and keeps their keys in the system's key store. `keys` go by the name
    /// of their place: `GITHUB_TOKEN` for `${GITHUB_TOKEN}`.
    /// `about` says what it's for.
    pub fn set_up(
        &self,
        name: &str,
        about: &str,
        servers: &[ServerSpec],
        keys: &BTreeMap<String, String>,
    ) -> Result<Plugin> {
        let slug = text::slug(name).ok_or(PluginError::Name)?;
        if self.has(&slug) {
            return Err(PluginError::Taken(slug));
        }
        let given: Vec<(&String, &str)> = keys
            .iter()
            .map(|(place, key)| (place, key.trim()))
            .filter(|(_, key)| !key.is_empty())
            .collect();
        let names: Vec<String> = given.iter().map(|(place, _)| place.to_string()).collect();
        for (place, key) in &given {
            if let Err(why) = keys::save(&slug, place, key) {
                keys::forget(&slug, &names);
                return Err(PluginError::Keys(why));
            }
        }
        self.make(&slug, about, &[mcp_json(servers)])
            .inspect_err(|_| keys::forget(&slug, &names))
    }

    /// Starts a tool server that isn't set up yet, the way it will start once
    /// it is (as plugin `name`, in `folder`), with these keys. Asks for its
    /// tools, and ends it again. `signed_in` has your sign-in to it, if it
    /// wants one.
    pub async fn try_new(
        &self,
        name: &str,
        server: &ServerSpec,
        keys: &BTreeMap<String, String>,
        folder: &Path,
        signed_in: &Keeper,
    ) -> std::result::Result<Vec<ToolInfo>, McpError> {
        let connection = self.connection_of(name, server, keys, folder)?;
        let slug = text::slug(name).unwrap_or_default();
        let data = self.data(&slug);
        // Some write there when they start.
        let _ = fs::create_dir_all(&data);
        let tools = servers::tools_of(&server.name, &connection, folder, signed_in).await;
        if !self.has(&slug) {
            // Only if it's still empty.
            let _ = fs::remove_dir(&data);
        }
        tools
    }

    /// The connection of a tool server that isn't set up yet, see
    /// [`Self::try_new`].
    pub fn connection_of(
        &self,
        name: &str,
        server: &ServerSpec,
        keys: &BTreeMap<String, String>,
        folder: &Path,
    ) -> std::result::Result<Connection, McpError> {
        let slug = text::slug(name);
        let slug = slug.ok_or_else(|| McpError::Address(PluginError::Name.to_string()))?;
        let key = |place: &str| {
            let key = keys.get(place).map(|key| key.trim().to_string());
            key.filter(|key| !key.is_empty())
        };
        let (dir, data) = (self.folder().join(&slug), self.data(&slug));
        servers::filled(server, [&dir, &data, folder], &key)
    }

    fn make(&self, slug: &str, about: &str, files: &[(String, String)]) -> Result<Plugin> {
        if self.has(slug) {
            return Err(PluginError::Taken(slug.into()));
        }
        let place = self.folder().join(slug);
        let manifest = serde_json::json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
            "name": slug,
            "version": "0.1.0",
            "description": about,
        });
        let manifest = serde_json::to_string_pretty(&manifest).unwrap_or_default() + "\n";
        let manifest = ("plugin.json".to_string(), manifest);
        for (path, text) in std::iter::once(&manifest).chain(files) {
            let path = place.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(failed("make", parent))?;
            }
            fs::write(&path, text).map_err(failed("write", &path))?;
        }
        self.write_record(slug, &Origin::Here, BTreeMap::new())?;
        Ok(self.read(slug))
    }

    /// `name` is one the store made up, so it's a folder in it and not a path.
    fn check(&self, name: &str) -> Result<()> {
        let ours = text::slug(name).as_deref() == Some(name) && self.has(name);
        ours.then_some(())
            .ok_or_else(|| PluginError::Missing(name.into()))
    }
}

/// The `.mcp.json` of these servers, as a file to make.
fn mcp_json(servers: &[ServerSpec]) -> (String, String) {
    let settings = serde_json::to_string_pretty(&ServerSpec::to_json(servers));
    (".mcp.json".to_string(), settings.unwrap_or_default() + "\n")
}

/// A hash of every file in a folder.
fn contents(dir: &Path) -> String {
    let mut hash = Sha256::new();
    for file in files(dir) {
        part(&mut hash, file.as_bytes());
        part(&mut hash, &fs::read(dir.join(&file)).unwrap_or_default());
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The files that are new, gone or different.
fn differences(old: &Path, new: &Path) -> Vec<String> {
    let mut all = files(old);
    all.extend(files(new));
    all.sort();
    all.dedup();
    all.retain(|file| fs::read(old.join(file)).ok() != fs::read(new.join(file)).ok());
    all
}
