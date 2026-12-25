//! Your documents on the phone: the folders you picked in Files, read into an
//! index of its own, for the assistant to answer from. The app opens the
//! folders, since iOS lets it in only through what you picked.

use std::path::PathBuf;
use std::sync::Arc;

use anvil_agent::Library;

/// Your documents. Pass it in `ReplyOptions::documents`.
#[derive(uniffi::Object)]
pub struct Documents {
    pub(crate) library: Library,
    /// Where the index is.
    pub(crate) home: PathBuf,
}

impl std::fmt::Debug for Documents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.library.fmt(f)
    }
}

impl PartialEq for Documents {
    fn eq(&self, other: &Self) -> bool {
        self.home == other.home
    }
}

/// How far Anvil is with your documents.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DocumentsStatus {
    /// Documents to ask about.
    pub files: u32,
    /// Set while it reads.
    pub reading: Option<DocumentsReading>,
    /// What couldn't be read, and why.
    pub problems: Vec<DocumentProblem>,
    /// The paths of those that aren't on this device, only in iCloud Drive or
    /// the like. They're read once they are.
    pub waiting: Vec<String>,
    /// The index itself has a problem.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DocumentsReading {
    pub done: u32,
    /// How many are new or changed.
    pub all: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DocumentProblem {
    pub path: String,
    pub reason: String,
}

#[uniffi::export]
impl Documents {
    /// The one whose index is in `folder`. Nothing is read before
    /// `set_folders`.
    #[uniffi::constructor]
    pub fn new(folder: String) -> Arc<Self> {
        let home = PathBuf::from(folder);
        Arc::new(Self {
            library: Library::at(&home),
            home,
        })
    }

    /// Reads these folders, on a thread of its own, and forgets what was in
    /// others. Of one that can't be opened now, it keeps what it knows.
    pub fn set_folders(&self, folders: Vec<String>) {
        let folders: Vec<_> = folders.into_iter().map(PathBuf::from).collect();
        self.library.set_folders(&folders);
    }

    /// Looks for new, changed and deleted files, and goes on after `pause`.
    pub fn update(&self) {
        self.library.update();
    }

    /// Stops reading after the file it's at: the app is going to the
    /// background.
    pub fn pause(&self) {
        self.library.pause();
    }

    pub fn status(&self) -> DocumentsStatus {
        let status = self.library.status();
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        DocumentsStatus {
            files: count(status.files),
            reading: status.reading.map(|(done, all)| DocumentsReading {
                done: count(done),
                all: count(all),
            }),
            problems: status
                .problems
                .into_iter()
                .map(|(path, reason)| DocumentProblem {
                    path: text(path),
                    reason,
                })
                .collect(),
            waiting: status.waiting.into_iter().map(text).collect(),
            error: status.error,
        }
    }
}
