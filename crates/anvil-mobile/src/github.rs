//! A project from a GitHub repository, and its changes sent back as a pull
//! request: `anvil-github`, with the GitHub plugin's token.
//!
//! These block, as the rest of this crate does: call them off the main thread.

use std::path::Path;

use anvil_github::{GitHub, Kind};

use crate::{MobileError, failed, runtime};

/// The GitHub plugin's token, if you added the plugin with one.
fn token() -> Option<String> {
    anvil_agent::keys::get("github", "GITHUB_TOKEN").filter(|token| !token.trim().is_empty())
}

fn github() -> Result<GitHub, MobileError> {
    GitHub::new(token()).map_err(failed)
}

/// Whether there's a token to send changes with: the GitHub plugin's.
#[uniffi::export]
pub fn github_has_token() -> bool {
    token().is_some()
}

/// The folder name for the repository at `address`: its own name. An error
/// says why it isn't an address of one.
#[uniffi::export]
pub fn github_name(address: String) -> Result<String, MobileError> {
    anvil_github::parse(&address)
        .map(|repo| repo.name)
        .map_err(failed)
}

/// A branch to send changes to, named after them.
#[uniffi::export]
pub fn github_branch_for(title: String) -> String {
    anvil_github::branch_for(&title)
}

/// Where a project came from on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GitHubOrigin {
    /// Such as "nreshel/anvil".
    pub address: String,
    /// The branch it came from, which a pull request goes into.
    pub branch: String,
    /// Where changes went last: its branch and pull request.
    pub sent_branch: Option<String>,
    pub pull_request: Option<String>,
}

/// Brings the repository at `address` into `folder`, which mustn't have
/// anything in it yet: as it is on `branch`, else on its own branch.
#[uniffi::export]
pub fn github_open(
    folder: String,
    address: String,
    branch: Option<String>,
) -> Result<GitHubOrigin, MobileError> {
    let github = github()?;
    let record = runtime()?
        .block_on(github.open(&address, branch.as_deref(), Path::new(&folder)))
        .map_err(failed)?;
    Ok(origin(record))
}

/// Where the project in `folder` came from, if from GitHub.
#[uniffi::export]
pub fn github_origin(folder: String) -> Option<GitHubOrigin> {
    anvil_github::record(Path::new(&folder)).map(origin)
}

fn origin(record: anvil_github::Record) -> GitHubOrigin {
    GitHubOrigin {
        address: record.address(),
        branch: record.branch.clone(),
        sent_branch: record.sent.as_ref().map(|sent| sent.branch.clone()),
        pull_request: record.sent.map(|sent| sent.url),
    }
}

/// How a file changed since it came from GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FileChange {
    Added,
    Changed,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChangedFile {
    /// With / between folders.
    pub path: String,
    pub change: FileChange,
}

/// What changed in `folder` since it came from GitHub, or was last sent.
#[uniffi::export]
pub fn github_changes(folder: String) -> Result<Vec<ChangedFile>, MobileError> {
    let changes = anvil_github::changes(Path::new(&folder)).map_err(failed)?;
    Ok(changes
        .into_iter()
        .map(|change| ChangedFile {
            path: change.path,
            change: match change.kind {
                Kind::Added => FileChange::Added,
                Kind::Changed => FileChange::Changed,
                Kind::Deleted => FileChange::Deleted,
            },
        })
        .collect())
}

/// Sends what changed in `folder` to `branch` on GitHub and opens a pull
/// request; to the branch changes went to last, it adds to that one. Gives
/// back the pull request's page.
#[uniffi::export]
pub fn github_send(
    folder: String,
    branch: String,
    title: String,
    body: String,
) -> Result<String, MobileError> {
    if token().is_none() {
        return Err(MobileError::Failed(
            "Sending changes needs your GitHub token: add the GitHub plugin with one.".into(),
        ));
    }
    let github = github()?;
    let sent = runtime()?
        .block_on(github.send(Path::new(&folder), &branch, &title, &body))
        .map_err(failed)?;
    Ok(sent.url)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_folder_not_from_github_has_no_origin_and_no_changes() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().display().to_string();
        assert_eq!(github_origin(path.clone()), None);
        assert!(github_changes(path).is_err());
        assert_eq!(
            github_name("https://github.com/a/b.git".into()).unwrap(),
            "b"
        );
        assert!(github_name("b".into()).is_err());
    }
}
