//! Your documents: the folders you chose, read into an index on this
//! computer, so the assistant can find the passages that answer a question
//! and say which file they're from.
//!
//! [`Library`] keeps the index up to date on a thread of its own, and
//! answers searches with what it has read so far. It finds words, not
//! meanings: the model that asks thinks of other words when it finds nothing.

mod index;
mod split;
mod text;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

use index::{Hit, Index, Known, apart};
use text::Kind;

/// Files read at most, from all folders together.
const MOST_FILES: usize = 20_000;
/// A file that takes longer than this to read is left out.
const PATIENCE: Duration = Duration::from_secs(60);
/// The passages one search gives, and how many of them from one file.
const FOUND: usize = 6;
const OF_ONE_FILE: usize = 3;
/// For a message that may have nothing to do with the documents: how many
/// passages, and how much of the message (its rarer words count for more)
/// one has to have.
const SUGGESTED: usize = 4;
const SHARE: f64 = 0.35;
/// The text one reading gives, in bytes.
const AT_ONCE: usize = 7000;

#[derive(Debug, thiserror::Error)]
#[error("the documents' index couldn't be used: {0}")]
pub struct IndexError(#[from] rusqlite::Error);

/// How far Anvil is with your documents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Documents that can be searched.
    pub files: usize,
    /// Reading now: how many are done, of how many new or changed ones.
    pub reading: Option<(usize, usize)>,
    /// What couldn't be read, and why.
    pub problems: Vec<(PathBuf, String)>,
    /// The index itself has a problem.
    pub error: Option<String>,
}

/// A passage that has the words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// As people know it: the path from the folder you chose.
    pub name: String,
    /// "page 3", or empty.
    pub place: String,
    /// The heading it's under, or empty.
    pub heading: String,
    pub text: String,
}

/// A part of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub path: PathBuf,
    pub name: String,
    pub text: String,
    /// The first and last page in `text`, and how many there are.
    pub pages: (usize, usize, usize),
}

#[derive(Default)]
struct State {
    folders: Vec<PathBuf>,
    /// Something may have changed since the thread last looked.
    stale: bool,
    running: bool,
    looked: Option<Instant>,
    status: Status,
}

struct Shared {
    index: PathBuf,
    state: Mutex<State>,
    done: Condvar,
}

/// Your documents. Clones share the same ones.
#[derive(Clone)]
pub struct Library {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Library")
            .field("index", &self.shared.index)
            .finish_non_exhaustive()
    }
}

impl Library {
    /// The one in `home`, Anvil's own folder. Nothing is read before
    /// [`Library::set_folders`].
    pub fn at(home: &Path) -> Self {
        Self {
            shared: Arc::new(Shared {
                index: home.join("documents.sqlite"),
                state: Mutex::default(),
                done: Condvar::new(),
            }),
        }
    }

    /// The one in `~/.anvil`.
    pub fn home() -> Option<Self> {
        Some(Self::at(&std::env::home_dir()?.join(".anvil")))
    }

    /// Reads these folders, and forgets what was in others.
    pub fn set_folders(&self, folders: &[PathBuf]) {
        {
            let mut state = self.state();
            // Never made, and nothing to put in it.
            if folders.is_empty() && state.folders.is_empty() && !self.shared.index.exists() {
                return;
            }
            state.folders = folders.to_vec();
        }
        self.update();
    }

    pub fn folders(&self) -> Vec<PathBuf> {
        self.state().folders.clone()
    }

    pub fn status(&self) -> Status {
        self.state().status.clone()
    }

    /// Looks for new, changed and deleted files, on a thread of its own.
    pub fn update(&self) {
        let mut state = self.state();
        state.stale = true;
        if state.running {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let thread = std::thread::Builder::new().name("documents".into());
        match thread.spawn(move || shared.keep_up()) {
            Ok(_) => state.running = true,
            Err(error) => state.status.error = Some(error.to_string()),
        }
    }

    /// Waits until everything is read, or `most` has passed. Says whether
    /// everything is.
    pub fn wait(&self, most: Duration) -> bool {
        let state = self.state();
        let waited = self
            .shared
            .done
            .wait_timeout_while(state, most, |state| state.running);
        let (state, _) = waited.unwrap_or_else(PoisonError::into_inner);
        !state.running
    }

    /// Before the documents are used: what changed since is read first, if
    /// that's quick.
    fn freshen(&self) {
        let fresh = Duration::from_secs(5);
        if !(self.state().looked).is_some_and(|looked| looked.elapsed() < fresh) {
            self.update();
        }
        self.wait(Duration::from_secs(3));
    }

    /// The passages that fit `query` best, the best first.
    pub fn search(&self, query: &str) -> Result<Vec<Found>, IndexError> {
        self.freshen();
        let index = Index::open(&self.shared.index)?;
        let hits = index.search(&words(query), FOUND * 10)?;
        Ok(self.best(hits, FOUND))
    }

    /// The passages that a message seems to be about, and the words they
    /// were found by. None, for most messages that have nothing to do with
    /// your documents.
    pub fn suggest(&self, message: &str) -> Result<(String, Vec<Found>), IndexError> {
        // A long message has a word of everything.
        let words = words(message);
        if words.is_empty() || words.len() > 30 {
            return Ok(Default::default());
        }
        self.freshen();
        let index = Index::open(&self.shared.index)?;
        let mut hits = index.search(&words, FOUND * 10)?;
        let these: Vec<_> = hits.iter().map(|hit| hit.passage).collect();
        let all = index.passage_count()? as f64;
        let (mut total, mut used) = (0.0, Vec::new());
        let mut shares: HashMap<i64, f64> = HashMap::new();
        for word in &words {
            let (count, have) = index.having(word, &these)?;
            // As BM25 weighs them: a word that's everywhere says little.
            let weight = (1.0 + (all + 0.5) / (count as f64 + 0.5)).ln();
            total += weight;
            if !have.is_empty() {
                used.push(word.as_str());
            }
            for passage in have {
                *shares.entry(passage).or_default() += weight;
            }
        }
        hits.retain(|hit| shares.get(&hit.passage).copied().unwrap_or(0.0) >= total * SHARE);
        Ok((used.join(" "), self.best(hits, SUGGESTED)))
    }

    /// The first `most` of these, but not too many of one file.
    fn best(&self, hits: Vec<Hit>, most: usize) -> Vec<Found> {
        let folders = self.folders();
        let mut found: Vec<Found> = Vec::new();
        let mut of_file: HashMap<i64, usize> = HashMap::new();
        for hit in hits {
            let count = of_file.entry(hit.file).or_default();
            // The same text again, from a copy of the file, says nothing new.
            if *count == OF_ONE_FILE || found.iter().any(|other| other.text == hit.text) {
                continue;
            }
            *count += 1;
            found.push(Found {
                name: name_in(&folders, &hit.path),
                path: hit.path,
                place: hit.place,
                heading: hit.heading,
                text: hit.text,
            });
            if found.len() == most {
                break;
            }
        }
        found
    }

    /// The document called `name`, from page `page` on (from 1). For one
    /// without pages, a page is as much as fits in one reading. None: there's
    /// no document like that.
    pub fn read(&self, name: &str, page: usize) -> Result<Option<Reading>, IndexError> {
        self.freshen();
        let index = Index::open(&self.shared.index)?;
        let folders = self.folders();
        let files: Vec<_> = index
            .files()?
            .into_iter()
            .map(|(id, path)| (id, name_in(&folders, &path), path))
            .collect();
        let names: Vec<_> = files.iter().map(|(_, name, _)| name.as_str()).collect();
        let Some((id, name, path)) = best_name(&names, name).map(|at| files[at].clone()) else {
            return Ok(None);
        };
        let pages = pages(index.passages(id)?);
        let first = page.clamp(1, pages.len().max(1));
        let (mut text, mut last) = (String::new(), first);
        for (number, page) in pages.iter().enumerate().skip(first - 1) {
            if !text.is_empty() && text.len() + page.len() > AT_ONCE {
                break;
            }
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            let end = page.floor_char_boundary(AT_ONCE * 2);
            text.push_str(&page[..end]);
            last = number + 1;
        }
        Ok(Some(Reading {
            path,
            name,
            text,
            pages: (first, last, pages.len()),
        }))
    }

    /// The names of the documents, the newest first.
    pub fn names(&self, most: usize) -> Result<Vec<String>, IndexError> {
        let folders = self.folders();
        let files = Index::open(&self.shared.index)?.files()?;
        let names = files.iter().take(most);
        Ok(names.map(|(_, path)| name_in(&folders, path)).collect())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread: reads until nothing is left to read.
    fn keep_up(&self) {
        loop {
            let folders = {
                let mut state = self.state();
                if !state.stale {
                    state.running = false;
                    state.status.reading = None;
                    self.done.notify_all();
                    return;
                }
                state.stale = false;
                state.folders.clone()
            };
            let result = self.look(&folders);
            let mut state = self.state();
            state.looked = Some(Instant::now());
            state.status.error = result.err().map(|error| {
                tracing::warn!(%error, "the documents couldn't be read");
                error.to_string()
            });
        }
    }

    fn look(&self, folders: &[PathBuf]) -> rusqlite::Result<()> {
        let mut index = Index::open(&self.index)?;
        let known = index.known()?;
        let known: HashMap<_, _> = known.iter().map(|file| (&file.path, file)).collect();
        let there = documents(folders);
        let paths: BTreeSet<_> = there.iter().map(|file| &file.path).collect();
        // A folder that isn't there now is probably on a disk that isn't
        // plugged in: what's known of it stays, until you remove it.
        let away: Vec<_> = folders.iter().filter(|folder| !folder.is_dir()).collect();
        let gone: Vec<_> = known
            .values()
            .filter(|file| !paths.contains(&file.path))
            .filter(|file| !away.iter().any(|folder| file.path.starts_with(folder)))
            .map(|file| file.id)
            .collect();
        index.remove(&gone)?;
        self.count(&index, None)?;
        let new: Vec<_> = there
            .iter()
            .filter(|file| {
                let same =
                    |known: &&Known| known.modified == file.modified && known.size == file.size;
                !known.get(&file.path).is_some_and(same)
            })
            .collect();
        for (done, file) in new.iter().enumerate() {
            // You changed the folders: start again with those.
            if self.state().folders != folders {
                return Ok(());
            }
            self.state().status.reading = Some((done, new.len()));
            let about = (file.path.as_path(), file.modified, file.size);
            let name = words_of_name(&name_in(folders, &file.path));
            // If this file brings Anvil down, it isn't tried again.
            index.put(about, "", &[], Some("Anvil stopped while it read this"))?;
            match read(&file.path, file.kind, file.size) {
                Ok(pages) => index.put(about, &name, &split::passages(&pages), None)?,
                Err(why) => index.put(about, "", &[], Some(&why))?,
            }
            if done % 20 == 0 {
                self.count(&index, Some((done + 1, new.len())))?;
            }
        }
        self.count(&index, None)
    }

    fn count(&self, index: &Index, reading: Option<(usize, usize)>) -> rusqlite::Result<()> {
        let (files, problems) = (index.files()?.len(), index.problems()?);
        let status = &mut self.state().status;
        status.files = files;
        status.problems = problems;
        status.reading = reading;
        Ok(())
    }
}

/// A document in one of the folders.
struct Document {
    path: PathBuf,
    kind: Kind,
    modified: i64,
    size: i64,
}

/// The documents in the folders, without the hidden ones, and without what
/// programs keep for themselves.
fn documents(folders: &[PathBuf]) -> Vec<Document> {
    const PROGRAMS: &[&str] = &["node_modules", "__pycache__", "target", "venv"];
    let mut all = Vec::new();
    let mut seen = BTreeSet::new();
    for folder in folders {
        let walk = ignore::WalkBuilder::new(folder)
            .standard_filters(false)
            .hidden(true)
            .filter_entry(|entry| {
                let name = entry.file_name().to_string_lossy();
                let folder = entry.file_type().is_some_and(|kind| kind.is_dir());
                // "Photos.photoslibrary" and "Mail.app" are folders to a Mac.
                let package = [".app", ".photoslibrary", ".bundle", ".framework"];
                !folder
                    || !(PROGRAMS.contains(&&*name) || package.iter().any(|p| name.ends_with(p)))
            })
            .build();
        for entry in walk.flatten() {
            let Some(kind) = Kind::of(entry.path()) else {
                continue;
            };
            // What Office keeps next to a file that's open.
            let temporary = entry.file_name().to_string_lossy().starts_with("~$");
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || temporary || in_the_cloud(&meta) {
                continue;
            }
            // One folder can be inside the other.
            if !seen.insert(entry.path().to_path_buf()) {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .and_then(|time| i64::try_from(time.as_millis()).ok());
            all.push(Document {
                path: entry.into_path(),
                kind,
                modified: modified.unwrap_or(0),
                size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
            });
            if all.len() == MOST_FILES {
                tracing::warn!(MOST_FILES, "there are more documents than Anvil reads");
                return all;
            }
        }
    }
    all
}

/// Only its name is on this Mac, and the rest in iCloud: opening it would
/// download it. (`SF_DATALESS`)
#[cfg(target_os = "macos")]
fn in_the_cloud(meta: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    meta.st_flags() & 0x4000_0000 != 0
}

#[cfg(not(target_os = "macos"))]
fn in_the_cloud(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Reads one file on a thread of its own: some PDFs send the reader around
/// in circles, or bring it down.
fn read(path: &Path, kind: Kind, size: i64) -> Result<Vec<text::Page>, String> {
    if size as u64 > text::BIGGEST {
        return Err("it's too big: Anvil reads files up to 50 MB".into());
    }
    let (send, result) = mpsc::channel();
    let own = path.to_path_buf();
    let started = std::thread::Builder::new()
        .name("document".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let _ = send.send(text::read(&own, kind));
        });
    started.map_err(|error| error.to_string())?;
    match result.recv_timeout(PATIENCE) {
        Ok(pages) => pages,
        Err(mpsc::RecvTimeoutError::Timeout) => Err("it took too long to read".into()),
        // It panicked, and never sent anything.
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("it's damaged, or a kind of file that Anvil can't read".into())
        }
    }
}

/// "Notes/car.md": the path from the folder you chose, with that folder's
/// name, and `/` on every system.
fn name_in(folders: &[PathBuf], path: &Path) -> String {
    let inside = |folder: &PathBuf| path.strip_prefix(folder).ok().map(Path::to_path_buf);
    // The shortest: of two folders inside each other, the inner one.
    let short = folders
        .iter()
        .filter_map(inside)
        .min_by_key(|rest| rest.components().count());
    let parts: Vec<_> = short
        .as_deref()
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// A file's name as words: "Lease_2026-final.pdf" is about a lease.
fn words_of_name(name: &str) -> String {
    let name = name.rsplit_once('.').map_or(name, |(name, _)| name);
    let mut words = String::new();
    let mut before = ' ';
    for c in name.chars() {
        if before.is_lowercase() && c.is_uppercase() {
            words.push(' ');
        }
        words.push(if c.is_alphanumeric() { c } else { ' ' });
        before = c;
    }
    words
}

/// What to look for: the query's words, in its order, without the ones every
/// text or question has.
fn words(query: &str) -> Vec<String> {
    const EVERYWHERE: &str = "a about after all also am an and any anything are as at be been \
        before but by can could did do does doing don done explain file files document documents \
        find for from get gets getting give go going got had has have he help her here him his \
        how i if in into is it its just know let like ll look make many may me might more much \
        must my need new no not now of on one or our out please re s say says see she should \
        show so some something t tell than thanks that the their them then there these they \
        thing things think this those to too up us ve very want was we were what when where \
        which who why will with would write yes you your";
    let mut all: Vec<String> = Vec::new();
    for word in apart(query)
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
    {
        if !word.is_empty() && !all.iter().any(|other| other == word) {
            all.push(word.to_string());
        }
    }
    let everywhere: BTreeSet<_> = EVERYWHERE.split_whitespace().collect();
    let telling = |word: &&String| !everywhere.contains(word.as_str());
    let words: Vec<_> = all.iter().filter(telling).cloned().collect();
    if words.is_empty() { all } else { words }
}

/// Which of `names` the model means: it may leave out the folder or the
/// extension, or write it in other capitals.
fn best_name(names: &[&str], asked: &str) -> Option<usize> {
    let plain = |name: &str| {
        name.trim()
            .trim_matches(['"', '`', '\''])
            .replace('\\', "/")
    };
    let asked = plain(asked).to_lowercase();
    if asked.is_empty() {
        return None;
    }
    let names: Vec<_> = names.iter().map(|name| name.to_lowercase()).collect();
    let file = |name: &str| name.rsplit('/').next().unwrap_or(name).to_string();
    let bare = |name: &str| {
        let name = file(name);
        name.rsplit_once('.')
            .map_or(name.clone(), |(name, _)| name.to_string())
    };
    let first = |same: &dyn Fn(&str) -> bool| names.iter().position(|name| same(name));
    first(&|name| name == asked)
        .or_else(|| first(&|name| file(name) == file(&asked)))
        .or_else(|| first(&|name| bare(name) == file(&asked)))
        // "lease" for "Lease 2026.pdf", if there's only one like it.
        .or_else(|| {
            let wanted = bare(&asked);
            let mut like = (0..names.len()).filter(|at| bare(&names[*at]).contains(&wanted));
            like.next().filter(|_| like.next().is_none())
        })
}

/// A document's pages, from its passages; or as if it had pages, if it has
/// none.
fn pages(passages: Vec<(String, String)>) -> Vec<String> {
    let mut pages: Vec<String> = Vec::new();
    let mut now = None;
    for (place, text) in passages {
        let new = if place.is_empty() {
            pages
                .last()
                .is_none_or(|page| page.len() + text.len() > AT_ONCE)
        } else {
            now.as_ref() != Some(&place)
        };
        // Pages without text still count: "page 3" is page 3.
        let number = place.rsplit(' ').next().and_then(|n| n.parse().ok());
        while number.is_some_and(|number: usize| pages.len() + 1 < number) {
            pages.push(String::new());
        }
        if new {
            pages.push(text);
        } else if let Some(page) = pages.last_mut() {
            page.push('\n');
            page.push_str(&text);
        }
        now = Some(place);
    }
    pages
}

#[cfg(test)]
mod tests;
