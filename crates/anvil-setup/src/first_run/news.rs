//! What the daily list has that's new for this computer: a newer file of a
//! model downloaded here (its makers fix a chat template, or quantize it
//! again), and a model clearly better than the one setup chose.

use std::path::{Path, PathBuf};

use super::*;

/// What separates one model from the next, in points: as `out_of_reach`.
const CLEARLY: f64 = 15.0;

/// A model file downloaded here, and the newer one the list has.
#[derive(Clone)]
pub struct Update {
    /// The file here.
    pub file: PathBuf,
    pub bytes: u64,
    /// The list's: same name, other contents. Downloading it replaces the
    /// file once it's whole and checked.
    pub newer: Candidate,
}

impl Assessment {
    /// Models setup downloaded (into `root/models`) whose file the list has
    /// in another version.
    pub fn updates(&self) -> Vec<Update> {
        let ours = self.root.join("models");
        let mut updates = Vec::new();
        for model in &self.list.models {
            for files in &model.files {
                let Some(first) = files.parts.first() else {
                    continue;
                };
                let newer = Candidate::Download(Download::new(model, files));
                let here = self.local.iter().find(|local| {
                    local.path.starts_with(&ours)
                        && local
                            .path
                            .file_name()
                            .is_some_and(|name| *name == *first.name)
                });
                if let Some(local) = here.filter(|local| local.bytes != newer.bytes()) {
                    updates.push(Update {
                        file: local.path.clone(),
                        bytes: local.bytes,
                        newer,
                    });
                }
            }
        }
        updates
    }

    /// A model in the list clearly better for `purpose` on this computer, as
    /// it is now, than the file at `current`. Only one that runs here now.
    pub fn better_than(&self, current: &Path, purpose: Purpose) -> Option<Candidate> {
        let local = self.local.iter().find(|local| local.path == current)?;
        // A file from the list is rated as the list rates it; another
        // compression of the same model isn't a better model.
        let listed = self.list.models.iter().find_map(|model| {
            let files = model.files.iter().find(|files| {
                let first = files.parts.first();
                first.is_some_and(|first| {
                    local
                        .path
                        .file_name()
                        .is_some_and(|name| *name == *first.name)
                })
            })?;
            Some((model.name.as_str(), Download::new(model, files)))
        });
        let (family, current) = match listed {
            Some((family, download)) => (Some(family), Candidate::Download(download)),
            None => (None, Candidate::Existing(local.clone())),
        };
        let best = self
            .choices(purpose)
            .into_iter()
            .filter(|candidate| !candidate.existing() && Some(candidate.name()) != family)
            .find(|candidate| self.problem(candidate).is_none())?;
        let gain = self.outlook(&best, purpose).score - self.outlook(&current, purpose).score;
        (gain >= CLEARLY).then_some(best)
    }
}
