//! Open from GitHub, as other agent apps work on a repository: its files come
//! into a project of their own, Anvil works on them there, and what changed
//! goes back as a branch with a pull request.
//!
//! All of it through GitHub's API, with no git program: so it works on a
//! phone too. What came is remembered in the project (`.anvil/github.json`):
//! the commit, and each file's checksum, to tell what changed since.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Where in a project what came from GitHub is remembered.
pub const RECORD: &str = ".anvil/github.json";
/// GitHub's API.
pub const API: &str = "https://api.github.com";
/// The most a repository's files may come to, packed.
const MOST_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GitHubError {
    #[error(
        "\"{0}\" isn't a GitHub repository: write it as owner/name, or paste its address from GitHub."
    )]
    Address(String),
    #[error("GitHub couldn't be reached: {0}")]
    Network(String),
    #[error("{0}")]
    Refused(String),
    /// GitHub can't do it as asked (422): a branch or a pull request that's
    /// there already, say.
    #[error("GitHub said no: {0}")]
    Unprocessable(String),
    #[error("This project didn't come from GitHub.")]
    NotFromGitHub,
    #[error("Nothing has changed since it came from GitHub.")]
    NothingChanged,
    #[error("The folder for it isn't empty: {0}")]
    NotEmpty(String),
    #[error("The repository is more than {} MB: too big to work on here.", MOST_BYTES / 1024 / 1024)]
    TooBig,
    #[error("There's a branch called {0} already: choose another name.")]
    BranchTaken(String),
    #[error("{0}")]
    Files(String),
}

impl From<std::io::Error> for GitHubError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.to_string())
    }
}

/// A repository on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    /// The branch in the address, if it named one (".../tree/dev").
    pub branch: Option<String>,
}

/// Reads "owner/name", "https://github.com/owner/name", with ".git" or
/// "/tree/branch" after it, or "git@github.com:owner/name.git".
pub fn parse(address: &str) -> Result<Repo, GitHubError> {
    let wrong = || GitHubError::Address(address.trim().to_string());
    let text = address.trim().trim_end_matches('/');
    let rest = ["https://", "http://", "git@", "ssh://git@"]
        .iter()
        .find_map(|start| text.strip_prefix(start))
        .unwrap_or(text);
    let rest = rest
        .strip_prefix("www.")
        .unwrap_or(rest)
        .strip_prefix("github.com")
        .map_or(rest, |after| after.trim_start_matches([':', '/']));
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|part| fits(part)).ok_or_else(wrong)?;
    let name = parts.next().map(|name| name.trim_end_matches(".git"));
    let name = name.filter(|part| fits(part)).ok_or_else(wrong)?;
    let branch = match (parts.next(), parts.collect::<Vec<_>>()) {
        (None, _) => None,
        (Some("tree"), branch) if !branch.is_empty() => Some(branch.join("/")),
        // An issue's or a file's page: the repository is what's wanted.
        (Some(_), _) => None,
    };
    Ok(Repo {
        owner: owner.to_string(),
        name: name.to_string(),
        branch,
    })
}

/// A name GitHub allows for an owner or a repository.
fn fits(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A branch's name for a change: "anvil/fix-the-readme".
pub fn branch_for(title: &str) -> String {
    let words: Vec<String> = title
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(6)
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        "anvil/changes".to_string()
    } else {
        format!("anvil/{}", words.join("-"))
    }
}

/// What came from GitHub, and what went back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub owner: String,
    pub repo: String,
    /// The branch it came from, where pull requests go.
    pub branch: String,
    /// What the files are now on GitHub: the commit they came at, or the
    /// last one sent back.
    pub commit: String,
    pub tree: String,
    /// Each file's checksum (sha256) and mode, as they were then.
    pub files: BTreeMap<String, Kept>,
    /// The branch the changes went to, and its pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<Sent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub sha256: String,
    /// "100644", or "100755" for a program.
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub branch: String,
    /// The pull request's page.
    pub url: String,
    /// How many files the last sending changed.
    #[serde(default)]
    pub files: usize,
}

impl Record {
    pub fn address(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// Whether `folder` came from GitHub: quicker than reading its [`record`].
pub fn is_from_github(folder: &Path) -> bool {
    folder.join(RECORD).is_file()
}

/// What came from GitHub into `folder`, if it did.
pub fn record(folder: &Path) -> Option<Record> {
    let text = std::fs::read_to_string(folder.join(RECORD)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save(folder: &Path, record: &Record) -> Result<(), GitHubError> {
    let path = folder.join(RECORD);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text =
        serde_json::to_string_pretty(record).map_err(|e| GitHubError::Files(e.to_string()))?;
    std::fs::write(path, text)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Added,
    Changed,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// With / between folders, from the project's top.
    pub path: String,
    pub kind: Kind,
}

/// What's different in `folder` from what's on GitHub, by path.
pub fn changes(folder: &Path) -> Result<Vec<Change>, GitHubError> {
    let record = record(folder).ok_or(GitHubError::NotFromGitHub)?;
    let now = files(folder)?;
    let mut changes = Vec::new();
    for (path, (sha256, _)) in &now {
        match record.files.get(path) {
            None => changes.push(Change {
                path: path.clone(),
                kind: Kind::Added,
            }),
            Some(kept) if &kept.sha256 != sha256 => changes.push(Change {
                path: path.clone(),
                kind: Kind::Changed,
            }),
            Some(_) => {}
        }
    }
    for path in record.files.keys().filter(|path| !now.contains_key(*path)) {
        changes.push(Change {
            path: path.clone(),
            kind: Kind::Deleted,
        });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// The project's files now: checksum and mode by path. Not the record, nor
/// what the system leaves about.
fn files(folder: &Path) -> Result<BTreeMap<String, (String, String)>, GitHubError> {
    let mut found = BTreeMap::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(relative) = folders.pop() {
        for entry in std::fs::read_dir(folder.join(&relative))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = relative.join(&name);
            let shown = path.to_string_lossy().replace('\\', "/");
            if shown == RECORD || name == ".git" || name == ".DS_Store" {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let bytes = std::fs::read(entry.path())?;
                found.insert(shown, (checksum(&bytes), mode_of(&entry.path())));
            }
        }
    }
    Ok(found)
}

fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(unix)]
fn mode_of(path: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let program = std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
    if program { "100755" } else { "100644" }.to_string()
}

#[cfg(not(unix))]
fn mode_of(_: &Path) -> String {
    "100644".to_string()
}

/// GitHub, with your token or without one (public repositories only, and
/// nothing can be sent back).
pub struct GitHub {
    client: reqwest::Client,
    api: String,
    token: Option<String>,
}

impl GitHub {
    pub fn new(token: Option<String>) -> Result<Self, GitHubError> {
        Self::at(API, token)
    }

    /// Another address for the API: a test's.
    pub fn at(api: &str, token: Option<String>) -> Result<Self, GitHubError> {
        let client = reqwest::Client::builder()
            .user_agent("Anvil")
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|error| GitHubError::Network(error.to_string()))?;
        Ok(Self {
            client,
            api: api.trim_end_matches('/').to_string(),
            token: token.filter(|token| !token.trim().is_empty()),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let request = self
            .client
            .request(method, format!("{}{path}", self.api))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        match &self.token {
            Some(token) => request.bearer_auth(token.trim()),
            None => request,
        }
    }

    /// Sends a request, and reads its JSON; GitHub's refusal in words.
    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, GitHubError> {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(network)?;
        let status = response.status();
        let text = response.text().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.refused(status.as_u16(), &text));
        }
        serde_json::from_str(&text).map_err(|error| GitHubError::Network(error.to_string()))
    }

    fn refused(&self, status: u16, text: &str) -> GitHubError {
        let said = serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|value| value["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        let words = match status {
            401 => "GitHub didn't take the token: make a new one in the GitHub plugin.".to_string(),
            403 | 404 if self.token.is_none() => {
                "GitHub didn't find it. A private repository needs your token: add the GitHub plugin with one."
                    .to_string()
            }
            403 | 404 => {
                "GitHub didn't find it, or your token can't reach it: give the token this repository, with Contents and Pull requests access."
                    .to_string()
            }
            422 => return GitHubError::Unprocessable(said),
            _ => format!("GitHub said no ({status}): {said}"),
        };
        GitHubError::Refused(words)
    }

    /// Brings the repository at `address` into `into`, an empty or new
    /// folder: its files as they are on `branch` (the address's, else the
    /// repository's own).
    pub async fn open(
        &self,
        address: &str,
        branch: Option<&str>,
        into: &Path,
    ) -> Result<Record, GitHubError> {
        let repo = parse(address)?;
        if into.exists() && std::fs::read_dir(into)?.next().is_some() {
            return Err(GitHubError::NotEmpty(into.display().to_string()));
        }
        let at = format!("/repos/{}/{}", repo.owner, repo.name);
        let branch = match branch
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .or(repo.branch.as_deref())
        {
            Some(branch) => branch.to_string(),
            None => {
                let about = self.call(reqwest::Method::GET, &at, None).await?;
                about["default_branch"]
                    .as_str()
                    .unwrap_or("main")
                    .to_string()
            }
        };
        let commit = self
            .call(
                reqwest::Method::GET,
                &format!("{at}/commits/{branch}"),
                None,
            )
            .await?;
        let sha = text(&commit["sha"])?;
        let tree = text(&commit["commit"]["tree"]["sha"])?;
        let response = self
            .request(reqwest::Method::GET, &format!("{at}/tarball/{sha}"))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        if !status.is_success() {
            let said = response.text().await.unwrap_or_default();
            return Err(self.refused(status.as_u16(), &said));
        }
        if response
            .content_length()
            .is_some_and(|bytes| bytes > MOST_BYTES)
        {
            return Err(GitHubError::TooBig);
        }
        let packed = response.bytes().await.map_err(network)?;
        std::fs::create_dir_all(into)?;
        let files = match unpack(&packed, into) {
            Ok(files) => files,
            Err(error) => {
                // Not half a project.
                let _ = std::fs::remove_dir_all(into);
                return Err(error);
            }
        };
        let record = Record {
            owner: repo.owner,
            repo: repo.name,
            branch,
            commit: sha,
            tree,
            files,
            sent: None,
        };
        save(into, &record)?;
        Ok(record)
    }

    /// Sends what changed in `folder` to `branch` (new, or the one the last
    /// changes went to), and opens a pull request into the branch it came
    /// from. Gives back the pull request's page.
    pub async fn send(
        &self,
        folder: &Path,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<Sent, GitHubError> {
        let mut record = record(folder).ok_or(GitHubError::NotFromGitHub)?;
        let changed = changes(folder)?;
        if changed.is_empty() {
            return Err(GitHubError::NothingChanged);
        }
        let branch = branch.trim().trim_start_matches("refs/heads/");
        if branch.is_empty() || branch.contains("..") || branch.contains(' ') {
            return Err(GitHubError::Refused(format!(
                "\"{branch}\" can't be a branch's name."
            )));
        }
        let title = if title.trim().is_empty() {
            "Changes made with Anvil"
        } else {
            title.trim()
        };
        let at = format!("/repos/{}/{}", record.owner, record.repo);
        let now = files(folder)?;
        let mut entries = Vec::new();
        for change in &changed {
            if change.kind == Kind::Deleted {
                let mode = record
                    .files
                    .get(&change.path)
                    .map_or("100644", |kept| kept.mode.as_str());
                entries.push(
                    json!({"path": change.path, "mode": mode, "type": "blob", "sha": Value::Null}),
                );
                continue;
            }
            let bytes = std::fs::read(folder.join(&change.path))?;
            let content = base64::engine::general_purpose::STANDARD.encode(bytes);
            let blob = self
                .call(
                    reqwest::Method::POST,
                    &format!("{at}/git/blobs"),
                    Some(json!({"content": content, "encoding": "base64"})),
                )
                .await?;
            let mode = now
                .get(&change.path)
                .map_or("100644", |(_, mode)| mode.as_str());
            entries.push(json!({"path": change.path, "mode": mode, "type": "blob", "sha": text(&blob["sha"])?}));
        }
        let tree = self
            .call(
                reqwest::Method::POST,
                &format!("{at}/git/trees"),
                Some(json!({"base_tree": record.tree, "tree": entries})),
            )
            .await?;
        let tree = text(&tree["sha"])?;
        let commit = self
            .call(
                reqwest::Method::POST,
                &format!("{at}/git/commits"),
                Some(json!({"message": title, "tree": tree, "parents": [record.commit]})),
            )
            .await?;
        let commit = text(&commit["sha"])?;
        let again = record
            .sent
            .as_ref()
            .filter(|sent| sent.branch == branch)
            .cloned();
        if again.is_some() {
            self.call(
                reqwest::Method::PATCH,
                &format!("{at}/git/refs/heads/{branch}"),
                Some(json!({"sha": commit, "force": false})),
            )
            .await?;
        } else {
            let made = self
                .call(
                    reqwest::Method::POST,
                    &format!("{at}/git/refs"),
                    Some(json!({"ref": format!("refs/heads/{branch}"), "sha": commit})),
                )
                .await;
            if let Err(GitHubError::Unprocessable(_)) = &made {
                return Err(GitHubError::BranchTaken(branch.to_string()));
            }
            made?;
        }
        let url = match again {
            // The pull request has the new commit already.
            Some(sent) => sent.url,
            None => self.pull_request(&record, &at, branch, title, body).await?,
        };
        let sent = Sent {
            branch: branch.to_string(),
            url,
            files: changed.len(),
        };
        record.commit = commit;
        record.tree = tree;
        record.files = now
            .into_iter()
            .map(|(path, (sha256, mode))| (path, Kept { sha256, mode }))
            .collect();
        record.sent = Some(sent.clone());
        save(folder, &record)?;
        Ok(sent)
    }

    async fn pull_request(
        &self,
        record: &Record,
        at: &str,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, GitHubError> {
        let made = self
            .call(
                reqwest::Method::POST,
                &format!("{at}/pulls"),
                Some(json!({"title": title, "head": branch, "base": record.branch, "body": body})),
            )
            .await;
        match made {
            Ok(pull) => text(&pull["html_url"]),
            // There's one for this branch already.
            Err(GitHubError::Unprocessable(words)) => {
                let open = self
                    .call(
                        reqwest::Method::GET,
                        &format!("{at}/pulls?state=open&head={}:{branch}", record.owner),
                        None,
                    )
                    .await?;
                open[0]["html_url"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or(GitHubError::Unprocessable(words))
            }
            Err(error) => Err(error),
        }
    }
}

fn network(error: reqwest::Error) -> GitHubError {
    GitHubError::Network(error.to_string())
}

fn text(value: &Value) -> Result<String, GitHubError> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| GitHubError::Network("GitHub's answer wasn't as expected".into()))
}

/// Unpacks GitHub's .tar.gz into `into`: its files, without the folder
/// GitHub puts them in. Links are left out, and nothing may land outside.
fn unpack(packed: &[u8], into: &Path) -> Result<BTreeMap<String, Kept>, GitHubError> {
    let bad = |error: std::io::Error| {
        GitHubError::Files(format!("The repository's files can't be read: {error}"))
    };
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(packed));
    let mut files = BTreeMap::new();
    let mut unpacked: u64 = 0;
    for entry in archive.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        let path = entry.path().map_err(bad)?.into_owned();
        let mut parts = Vec::new();
        for component in path.components().skip(1) {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
                Component::CurDir => {}
                // Outside the project: never.
                _ => {
                    return Err(GitHubError::Files(format!(
                        "{} points outside",
                        path.display()
                    )));
                }
            }
        }
        if parts.is_empty() || parts.first().is_some_and(|first| first == ".git") {
            continue;
        }
        let shown = parts.join("/");
        if shown == RECORD {
            continue;
        }
        let target = parts
            .iter()
            .fold(into.to_path_buf(), |path, part| path.join(part));
        let header = entry.header();
        if header.entry_type().is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if !header.entry_type().is_file() {
            continue;
        }
        let program = header.mode().is_ok_and(|mode| mode & 0o111 != 0);
        unpacked += header.size().unwrap_or(0);
        if unpacked > MOST_BYTES * 2 {
            return Err(GitHubError::TooBig);
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(bad)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, &bytes)?;
        #[cfg(unix)]
        if program {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
        }
        let mode = if program && cfg!(unix) {
            "100755"
        } else {
            "100644"
        };
        files.insert(
            shown,
            Kept {
                sha256: checksum(&bytes),
                mode: mode.to_string(),
            },
        );
    }
    Ok(files)
}

#[cfg(test)]
mod tests;
