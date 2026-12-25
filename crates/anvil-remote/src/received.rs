//! The photos and files phones sent, on the computer: a folder for each chat,
//! with a name Anvil makes up, deleted with the chat.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::attachments::{file_name, split};
use crate::protocol::Attachment;
use crate::tls;

pub struct Received {
    dir: PathBuf,
}

impl Received {
    /// All of them are kept in `dir`, made when the first comes.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Keeps the files a message came with, in the chat's folder: `chat`, or
    /// a new one. Gives the folder's name, which the chat remembers, and
    /// where each file is. If one can't be kept, none is.
    pub fn keep(
        &self,
        chat: Option<&str>,
        files: &[Attachment],
    ) -> io::Result<(String, Vec<PathBuf>)> {
        let name = match chat.filter(|name| ours(name)) {
            Some(name) => name.to_string(),
            None => tls::random(16).map_err(io::Error::other)?,
        };
        let folder = self.dir.join(&name);
        private_folder(&folder)?;
        let mut kept = Vec::new();
        for file in files {
            let written = create(&folder, &file_name(&file.name)).and_then(|(path, mut to)| {
                kept.push(path);
                to.write_all(&file.data)
            });
            if let Err(error) = written {
                self.take_back(&kept);
                return Err(error);
            }
        }
        Ok((name, kept))
    }

    /// Deletes files just kept: their message never started.
    pub fn take_back(&self, files: &[PathBuf]) {
        for file in files.iter().filter(|file| file.starts_with(&self.dir)) {
            let _ = fs::remove_file(file);
            // Its folder too, if this was all it had: it stays otherwise.
            if let Some(folder) = file.parent() {
                let _ = fs::remove_dir(folder);
            }
        }
    }

    /// Deletes all a chat was sent, with the chat.
    pub fn forget(&self, chat: &str) {
        if !ours(chat) {
            return;
        }
        match fs::remove_dir_all(self.dir.join(chat)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                tracing::warn!(%error, "what a phone sent to a deleted chat stays");
            }
            _ => {}
        }
    }
}

/// A folder's name as `keep` makes it: never a path, whatever a saved chat
/// says.
fn ours(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A folder only you can open.
fn private_folder(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// A new file called `name`, or "notes 2.txt" if there's one already: an
/// earlier message's file stays as it was sent.
fn create(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let (stem, extension) = split(name);
    let mut number = 1;
    loop {
        let path = folder.join(match number {
            1 => name.to_string(),
            n => format!("{stem} {n}{extension}"),
        });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < 10_000 => {
                number += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn file(name: &str, text: &str) -> Attachment {
        Attachment {
            name: name.into(),
            data: text.into(),
        }
    }

    fn names(files: &[PathBuf]) -> Vec<&str> {
        files
            .iter()
            .map(|file| file.file_name().unwrap().to_str().unwrap())
            .collect()
    }

    #[test]
    fn a_chats_files_are_kept_together_and_go_with_it() {
        let home = tempfile::tempdir().unwrap();
        let received = Received::new(home.path().join("received"));
        let files = [
            file("../../../outside.txt", "one"),
            file("Photo.jpg", "two"),
            file("Photo.jpg", "three"),
        ];
        let (chat, first) = received.keep(None, &files).unwrap();
        let folder = home.path().join("received").join(&chat);
        assert_eq!(names(&first), ["outside.txt", "Photo.jpg", "Photo 2.jpg"]);
        assert!(first.iter().all(|file| file.parent() == Some(&*folder)));
        assert_eq!(fs::read_to_string(&first[2]).unwrap(), "three");

        // The next message's go with them, and change none of them.
        let (same, second) = received
            .keep(
                Some(&chat),
                &[file("photo.jpg", "four"), file("b.txt", "b")],
            )
            .unwrap();
        assert_eq!(same, chat);
        assert_eq!(fs::read_to_string(&first[1]).unwrap(), "two");
        assert_eq!(fs::read_to_string(&second[0]).unwrap(), "four");

        // A message that didn't start leaves nothing; the others' stay.
        received.take_back(&second);
        assert!(!second[0].exists() && !second[1].exists() && first[0].exists());
        let (other, alone) = received.keep(None, &files[..1]).unwrap();
        assert_ne!(other, chat);
        received.take_back(&alone);
        assert!(!home.path().join("received").join(other).exists());

        received.forget(&chat);
        assert!(!folder.exists());
        // Gone already: nothing to do.
        received.forget(&chat);
    }

    #[test]
    fn a_folder_that_isnt_ours_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let mine = home.path().join("mine");
        fs::create_dir(&mine).unwrap();
        let received = Received::new(home.path().join("received"));
        for name in ["../mine", "", ".", mine.to_str().unwrap()] {
            received.forget(name);
            let (made, _) = received.keep(Some(name), &[file("a.txt", "a")]).unwrap();
            assert!(ours(&made), "{made}");
        }
        fs::write(mine.join("a.txt"), "a").unwrap();
        received.take_back(&[mine.join("a.txt")]);
        assert!(mine.join("a.txt").exists());
    }
}
