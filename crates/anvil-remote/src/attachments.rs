//! Photos and files that go with a message: how they travel, and how much of
//! them may. Both ends check: the phone before it sends anything, and the
//! computer because it can't know what sent it.

use std::fmt;

use base64::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most files with one message.
pub const MOST_FILES: usize = 16;
/// The most bytes of them all: what the window takes with a message too.
pub const MOST_BYTES: usize = 16 << 20;

/// A photo or a file, whole.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// What it's called, to show. It's only a name: the computer chooses
    /// where the file goes, and makes the name one that's safe there.
    pub name: String,
    #[serde(serialize_with = "to_base64", deserialize_with = "from_base64")]
    pub data: Vec<u8>,
}

/// Its size, not its contents: this ends up in logs.
impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("name", &self.name)
            .field("bytes", &self.data.len())
            .finish()
    }
}

fn to_base64<S: Serializer>(data: &[u8], to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&BASE64_STANDARD.encode(data))
}

fn from_base64<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
    let text = String::deserialize(from)?;
    BASE64_STANDARD
        .decode(text)
        .map_err(serde::de::Error::custom)
}

/// Whether these can go with a message, or why not, in words to show.
pub(crate) fn check(attachments: &[Attachment]) -> Result<(), String> {
    if attachments.len() > MOST_FILES {
        return Err(format!(
            "Choose up to {MOST_FILES} photos and files per message."
        ));
    }
    let bytes: usize = attachments.iter().map(|file| file.data.len()).sum();
    if bytes > MOST_BYTES {
        return Err(format!(
            "Choose up to {} MiB of attachments per message.",
            MOST_BYTES >> 20
        ));
    }
    if let Some(empty) = attachments.iter().find(|file| file.data.is_empty()) {
        return Err(format!("{} is empty.", file_name(&empty.name)));
    }
    Ok(())
}

/// Longer names are cut: some folders take 255 bytes, and the folder's own
/// path counts too on Windows.
const LONGEST_NAME: usize = 80;

/// A name that's safe for a file here, whatever `name` says: no folders, and
/// nothing Windows, macOS or a terminal reads as something else.
pub(crate) fn file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !unseen(*c))
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '-'
            } else {
                c
            }
        })
        .collect();
    // A dot first hides a file; Windows drops dots and spaces at the end.
    let clean = clean
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    let (stem, extension) = split(clean);
    let extension: String = extension.chars().take(12).collect();
    let room = LONGEST_NAME - extension.chars().count();
    let stem: String = stem.chars().take(room).collect();
    let stem = match stem.trim_end() {
        "" => "file",
        stem => stem,
    };
    // Windows reads these as devices, with any extension: "con.txt".
    let device = stem.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_ascii_uppercase();
    let numbered = |of: &str| {
        device
            .strip_prefix(of)
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
    };
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT");
    let before = if reserved { "_" } else { "" };
    format!("{before}{stem}{extension}")
}

/// Characters that show nothing, or turn the text after them around: with
/// them "photo\u{202e}gpj.exe" reads as a picture.
fn unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// "notes.txt" as "notes" and ".txt".
pub(crate) fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn file(name: &str, bytes: usize) -> Attachment {
        Attachment {
            name: name.into(),
            data: vec![b'x'; bytes],
        }
    }

    #[test]
    fn a_name_never_says_where() {
        for (said, kept) in [
            ("notes.txt", "notes.txt"),
            ("Été à Paris.md", "Été à Paris.md"),
            ("../../.ssh/authorized_keys", "authorized_keys"),
            ("C:\\Windows\\win.ini", "win.ini"),
            ("C:evil.txt", "C-evil.txt"),
            ("notes.txt:stream", "notes.txt-stream"),
            ("..", "file"),
            ("", "file"),
            ("a/", "file"),
            (".bashrc", "bashrc"),
            ("notes.txt. . ", "notes.txt"),
            ("con.txt", "_con.txt"),
            ("NUL", "_NUL"),
            ("com1.tar.gz", "_com1.tar.gz"),
            ("LPT¹.txt", "_LPT¹.txt"),
            ("console.log", "console.log"),
            ("a\nb\0.txt", "ab.txt"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
        ] {
            assert_eq!(file_name(said), kept, "{said:?}");
        }
        let long = file_name(&format!("{}.txt", "é".repeat(500)));
        assert_eq!(long.chars().count(), LONGEST_NAME);
        assert!(long.ends_with("é.txt"));
    }

    #[test]
    fn only_so_much_goes_with_a_message() {
        assert_eq!(check(&[]), Ok(()));
        assert_eq!(check(&[file("a", MOST_BYTES)]), Ok(()));
        let much = check(&[file("a", MOST_BYTES), file("b", 1)]).unwrap_err();
        assert!(much.contains("16 MiB"), "{much}");
        let many = check(&vec![file("a", 1); MOST_FILES + 1]).unwrap_err();
        assert!(many.contains("16 photos and files"), "{many}");
        let empty = check(&[file("a", 1), file("in/notes.txt", 0)]).unwrap_err();
        assert_eq!(empty, "notes.txt is empty.");
    }

    #[test]
    fn a_file_travels_whole_and_stays_out_of_the_logs() {
        let sent = Attachment {
            name: "a.bin".into(),
            data: (0..=255).collect(),
        };
        let json = serde_json::to_string(&sent).unwrap();
        assert_eq!(serde_json::from_str::<Attachment>(&json).unwrap(), sent);
        assert_eq!(
            format!("{sent:?}"),
            r#"Attachment { name: "a.bin", bytes: 256 }"#
        );
        let wrong = r#"{"name": "a", "data": "not base64!"}"#;
        assert!(serde_json::from_str::<Attachment>(wrong).is_err());
    }
}
