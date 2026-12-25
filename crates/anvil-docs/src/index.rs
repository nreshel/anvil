//! The index: one SQLite file with the passages of every document, and
//! which words are in them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use crate::split::Passage;

/// Changes when the tables do: an older index is made again.
const VERSION: u32 = 1;

pub(crate) struct Index {
    db: Connection,
}

/// A document as the index knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Known {
    pub id: i64,
    pub path: PathBuf,
    pub modified: i64,
    pub size: i64,
    /// Why there's nothing of it.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hit {
    pub passage: i64,
    pub file: i64,
    pub path: PathBuf,
    pub place: String,
    pub heading: String,
    pub text: String,
}

impl Index {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let db = Connection::open(path)?;
        private(path);
        db.busy_timeout(Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // What's removed is gone from the file too.
        db.pragma_update(None, "secure_delete", "ON")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != VERSION {
            db.execute_batch(&format!(
                "BEGIN IMMEDIATE;
                 DROP TABLE IF EXISTS words;
                 DROP TABLE IF EXISTS passages;
                 DROP TABLE IF EXISTS files;
                 CREATE TABLE files (
                     id INTEGER PRIMARY KEY,
                     path TEXT NOT NULL UNIQUE,
                     modified INTEGER NOT NULL,
                     size INTEGER NOT NULL,
                     problem TEXT
                 );
                 CREATE TABLE passages (
                     id INTEGER PRIMARY KEY,
                     file INTEGER NOT NULL REFERENCES files (id) ON DELETE CASCADE,
                     place TEXT NOT NULL,
                     heading TEXT NOT NULL,
                     text TEXT NOT NULL
                 );
                 CREATE INDEX passages_of ON passages (file, id);
                 CREATE VIRTUAL TABLE words USING fts5 (
                     title, text, content = '', contentless_delete = 1,
                     tokenize = 'porter unicode61 remove_diacritics 2'
                 );
                 PRAGMA user_version = {VERSION};
                 COMMIT;"
            ))?;
        }
        Ok(Self { db })
    }

    pub fn known(&self) -> rusqlite::Result<Vec<Known>> {
        let mut query = self
            .db
            .prepare("SELECT id, path, modified, size, problem FROM files")?;
        let rows = query.query_map([], |row| {
            Ok(Known {
                id: row.get(0)?,
                path: PathBuf::from(row.get::<_, String>(1)?),
                modified: row.get(2)?,
                size: row.get(3)?,
                problem: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// Puts a document in, in place of what was there of it. `problem`: why
    /// there's nothing of it; it isn't tried again until the file changes.
    pub fn put(
        &mut self,
        (path, modified, size): (&Path, i64, i64),
        name: &str,
        passages: &[Passage],
        problem: Option<&str>,
    ) -> rusqlite::Result<()> {
        let change = self.db.transaction()?;
        let path = path.to_string_lossy();
        let old = change
            .query_row("SELECT id FROM files WHERE path = ?1", [&path], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(old) = old {
            remove(&change, old)?;
        }
        change.execute(
            "INSERT INTO files (path, modified, size, problem) VALUES (?1, ?2, ?3, ?4)",
            params![path, modified, size, problem],
        )?;
        let file = change.last_insert_rowid();
        {
            let mut passage = change.prepare_cached(
                "INSERT INTO passages (file, place, heading, text) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut words = change
                .prepare_cached("INSERT INTO words (rowid, title, text) VALUES (?1, ?2, ?3)")?;
            for part in passages {
                passage.execute(params![file, part.place, part.heading, part.text])?;
                let title = format!("{name} {}", part.heading);
                words.execute(params![
                    change.last_insert_rowid(),
                    apart(&title),
                    apart(&part.text)
                ])?;
            }
        }
        change.commit()
    }

    pub fn remove(&mut self, files: &[i64]) -> rusqlite::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let change = self.db.transaction()?;
        for file in files {
            remove(&change, *file)?;
        }
        change.commit()?;
        // The words of what's gone, and the pages that held it.
        self.db
            .execute("INSERT INTO words (words) VALUES ('optimize')", [])?;
        self.db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
    }

    /// The passages with the most, and the rarest, of these words.
    pub fn search(&self, words: &[String], most: usize) -> rusqlite::Result<Vec<Hit>> {
        let words: Vec<_> = words.iter().map(|word| wanted(word)).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = self.db.prepare_cached(
            "SELECT passages.id, files.id, files.path, place, heading, passages.text
             FROM words
             JOIN passages ON passages.id = words.rowid
             JOIN files ON files.id = passages.file
             WHERE words MATCH ?1
             ORDER BY bm25(words, 3.0, 1.0), passages.id
             LIMIT ?2",
        )?;
        let most = i64::try_from(most).unwrap_or(i64::MAX);
        let rows = query.query_map(params![words.join(" OR "), most], |row| {
            Ok(Hit {
                passage: row.get(0)?,
                file: row.get(1)?,
                path: PathBuf::from(row.get::<_, String>(2)?),
                place: row.get(3)?,
                heading: row.get(4)?,
                text: row.get(5)?,
            })
        })?;
        rows.collect()
    }

    pub fn passage_count(&self) -> rusqlite::Result<i64> {
        self.db
            .query_row("SELECT count(*) FROM passages", [], |row| row.get(0))
    }

    /// How many passages have this word, and which of `these` do.
    pub fn having(&self, word: &str, these: &[i64]) -> rusqlite::Result<(i64, BTreeSet<i64>)> {
        let word = wanted(word);
        let count = self
            .db
            .prepare_cached("SELECT count(*) FROM words WHERE words MATCH ?1")?
            .query_row([&word], |row| row.get(0))?;
        let mut one = self
            .db
            .prepare_cached("SELECT 1 FROM words WHERE words MATCH ?1 AND rowid = ?2")?;
        let mut have = BTreeSet::new();
        for passage in these {
            if one.exists(params![word, passage])? {
                have.insert(*passage);
            }
        }
        Ok((count, have))
    }

    /// All of a document's passages, in order: place and text.
    pub fn passages(&self, file: i64) -> rusqlite::Result<Vec<(String, String)>> {
        let mut query = self
            .db
            .prepare_cached("SELECT place, text FROM passages WHERE file = ?1 ORDER BY id")?;
        let rows = query.query_map([file], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    /// The documents that could be read, the newest first.
    pub fn files(&self) -> rusqlite::Result<Vec<(i64, PathBuf)>> {
        let mut query = self.db.prepare_cached(
            "SELECT id, path FROM files WHERE problem IS NULL ORDER BY modified DESC, path",
        )?;
        let rows = query.query_map([], |row| {
            Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
        })?;
        rows.collect()
    }

    /// The ones that couldn't, and why.
    pub fn problems(&self) -> rusqlite::Result<Vec<(PathBuf, String)>> {
        let mut query = self.db.prepare_cached(
            "SELECT path, problem FROM files WHERE problem IS NOT NULL ORDER BY path",
        )?;
        let rows = query.query_map([], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
        })?;
        rows.collect()
    }
}

/// A word to look for, as FTS5 wants it. Quoted, so nothing in it is an
/// operator. The last part of a long word is free: "insurance" finds
/// "insurances" in any language.
fn wanted(word: &str) -> String {
    let any_end = if word.chars().count() >= 4 { "*" } else { "" };
    format!("\"{}\"{any_end}", word.replace('"', ""))
}

fn remove(db: &Connection, file: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM words WHERE rowid IN (SELECT id FROM passages WHERE file = ?1)",
        [file],
    )?;
    db.execute("DELETE FROM files WHERE id = ?1", [file])?;
    Ok(())
}

/// Chinese and Japanese don't put spaces between words, and the index takes
/// what has none for one long word: each of their characters becomes one.
pub(crate) fn apart(text: &str) -> String {
    if !text.chars().any(alone) {
        return text.to_string();
    }
    let mut spaced = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if alone(c) {
            spaced.extend([' ', c, ' ']);
        } else {
            spaced.push(c);
        }
    }
    spaced
}

fn alone(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}')
}

/// Only you can open it: it has your documents' text in it.
#[cfg(unix)]
fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn private(_path: &Path) {}
