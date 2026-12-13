//! Your own files, outside Anvil. The assistant finds them by name or by
//! what's in them, and reads one when you agree: text, PDF, Word, RTF or a
//! web page. On a Mac, Spotlight finds them, PDFKit reads PDFs and
//! `textutil` the others; all three are part of macOS.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most of a file the model reads, in characters.
const READ: usize = 12_000;
/// Files found, at most.
const FOUND: usize = 20;
/// How long finding or reading may take.
const PATIENCE: Duration = Duration::from_secs(10);
/// Files and folders a search without Spotlight looks at, at most.
const WALK: usize = 50_000;
/// How deep it goes in the folders.
const DEPTH: usize = 6;

/// Where your files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    home: PathBuf,
    folders: Vec<PathBuf>,
    /// Ask Spotlight, which knows what's in them too.
    spotlight: bool,
}

impl Files {
    /// Desktop, Documents and Downloads, in your home folder.
    pub fn home() -> Option<Self> {
        let home = std::env::home_dir()?;
        let folders = ["Desktop", "Documents", "Downloads"]
            .iter()
            .map(|name| home.join(name))
            .collect();
        Some(Self {
            home,
            folders,
            spotlight: cfg!(target_os = "macos"),
        })
    }

    /// `folders`, searched by name only, with `home` as `~`.
    pub fn at(home: &Path, folders: Vec<PathBuf>) -> Self {
        Self {
            home: home.to_path_buf(),
            folders,
            spotlight: false,
        }
    }

    /// The folders, for the model: "~/Desktop, ~/Documents, ~/Downloads".
    pub fn named(&self) -> String {
        let named: Vec<String> = self.folders.iter().map(|f| self.shown(f)).collect();
        named.join(", ")
    }

    /// The files that match `query`, newest first. What's done, for you,
    /// and for the model.
    pub fn find(&self, query: &str) -> Result<(String, String), String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("query must not be empty".into());
        }
        let mut found = if self.spotlight {
            spotlight(query, &self.folders)
        } else {
            Vec::new()
        };
        if found.is_empty() {
            found = walk(query, &self.folders);
        }
        found.retain(|path| !self.hidden(path) && path.is_file());
        found.sort();
        found.dedup();
        let mut found: Vec<(PathBuf, u64, Option<SystemTime>)> = found
            .into_iter()
            .map(|path| {
                let meta = path.metadata().ok();
                let size = meta.as_ref().map_or(0, |meta| meta.len());
                let changed = meta.and_then(|meta| meta.modified().ok());
                (path, size, changed)
            })
            .collect();
        found.sort_by_key(|found| std::cmp::Reverse(found.2));
        if found.is_empty() {
            let summary = format!("Found no files for {query}");
            let text = format!(
                "No files in {} match {query}. Try other words, or ask the user where it is.",
                self.named()
            );
            return Ok((summary, text));
        }
        let more = found.len().saturating_sub(FOUND);
        found.truncate(FOUND);
        let lines: Vec<String> = found
            .iter()
            .map(|(path, size, changed)| {
                let mut line = format!("{} ({}", self.shown(path), size_words(*size));
                if let Some(day) = changed.and_then(day_words) {
                    line.push_str(&format!(", changed {day}"));
                }
                line + ")"
            })
            .collect();
        let count = found.len();
        let files = if count == 1 { "file" } else { "files" };
        let summary = format!("Found {count} {files} for {query}");
        let mut text = lines.join("\n");
        if more > 0 {
            text.push_str(&format!(
                "\n[And {more} more: use more words to narrow it.]"
            ));
        }
        Ok((summary, text))
    }

    /// The text of the file at `path`, the start of it if it's long.
    pub fn read(&self, path: &str) -> Result<(String, String), String> {
        let path = self.expand(path);
        let shown = self.shown(&path);
        if self.hidden(&path) {
            return Err("Anvil doesn't read hidden files or folders, like ~/.ssh.".into());
        }
        if !path.is_file() {
            return Err(format!(
                "There's no file at {shown}. find_files can look for it."
            ));
        }
        let text = read_document(&path)?;
        let text = text.trim();
        let name = file_name(&path);
        let summary = format!("Read {name}");
        let body = match text.char_indices().nth(READ) {
            Some((end, _)) => format!(
                "{}\n[It goes on: that's the first {READ} of {} characters.]",
                &text[..end],
                text.chars().count()
            ),
            None if text.is_empty() => "(empty)".to_string(),
            None => text.to_string(),
        };
        Ok((summary, format!("{shown}:\n{body}")))
    }

    /// `path` as the model wrote it: `~` is the home folder, and a relative
    /// path is in it.
    fn expand(&self, path: &str) -> PathBuf {
        let path = path.trim().trim_matches(['"', '\'']);
        if path == "~" {
            return self.home.clone();
        }
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => self.home.join(path),
        }
    }

    /// Whether `path` is a hidden file, or in a hidden folder, from the home
    /// folder down: like ~/.ssh.
    fn hidden(&self, path: &Path) -> bool {
        let inside = path.strip_prefix(&self.home).unwrap_or(path);
        inside.components().any(|part| match part {
            Component::Normal(name) => name.to_string_lossy().starts_with('.'),
            _ => false,
        })
    }

    /// `path`, with `~` for the home folder.
    fn shown(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}

/// The text of the file at `path`: text, PDF, Word, RTF or a web page.
pub fn read_document(path: &Path) -> Result<String, String> {
    let name = file_name(path);
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let converted = match extension.as_str() {
        "pdf" => return pdf(path, &name),
        "docx" | "doc" | "rtf" | "odt" | "html" | "htm" | "webarchive" | "wordml" => convert(path),
        _ => None,
    };
    if let Some(text) = converted {
        return Ok(text);
    }
    let data = std::fs::read(path).map_err(|error| format!("Anvil can't open {name}: {error}"))?;
    match String::from_utf8(data) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => Err(format!(
            "Anvil can't read {name}: it reads text, PDF, Word, RTF and web pages."
        )),
    }
}

/// The text of a PDF, with PDFKit.
#[cfg(target_os = "macos")]
fn pdf(path: &Path, name: &str) -> Result<String, String> {
    use objc2::AllocAnyThread;
    use objc2_foundation::{NSString, NSURL};
    use objc2_pdf_kit::PDFDocument;

    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: `url` is a file's URL, which is what PDFKit opens.
    let document = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) };
    let document = document.ok_or_else(|| format!("{name} isn't a PDF Anvil can open."))?;
    // SAFETY: these only read the document, which is open.
    let (locked, text) = unsafe { (document.isLocked(), document.string()) };
    if locked {
        return Err(format!("{name} is locked with a password."));
    }
    let text = text.map(|text| text.to_string()).unwrap_or_default();
    if text.trim().is_empty() {
        return Err(format!(
            "{name} has no text Anvil can read: it may be scanned pages, which are pictures."
        ));
    }
    Ok(text)
}

#[cfg(not(target_os = "macos"))]
fn pdf(_: &Path, name: &str) -> Result<String, String> {
    Err(format!(
        "Anvil reads PDFs on a Mac only, for now, so not {name}."
    ))
}

/// A Word, RTF or web page file as text, with macOS's `textutil`.
#[cfg(target_os = "macos")]
fn convert(path: &Path) -> Option<String> {
    let mut command = Command::new("/usr/bin/textutil");
    command.args(["-convert", "txt", "-stdout"]).arg(path);
    let text = String::from_utf8(output(&mut command)?).ok()?;
    Some(text)
}

#[cfg(not(target_os = "macos"))]
fn convert(_: &Path) -> Option<String> {
    None
}

/// The files in `folders` that Spotlight finds for `query`, by name or by
/// what's in them.
fn spotlight(query: &str, folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for folder in folders.iter().filter(|folder| folder.is_dir()) {
        let mut command = Command::new("/usr/bin/mdfind");
        command.arg("-onlyin").arg(folder).arg(query);
        let Some(output) = output(&mut command) else {
            continue;
        };
        let listed = String::from_utf8_lossy(&output);
        found.extend(
            listed
                .lines()
                .filter(|line| !line.is_empty())
                .map(PathBuf::from),
        );
    }
    found
}

/// The files in `folders` whose names have all of `query`'s words.
fn walk(query: &str, folders: &[PathBuf]) -> Vec<PathBuf> {
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    let start = Instant::now();
    let (mut found, mut seen) = (Vec::new(), 0);
    let mut waiting: Vec<(PathBuf, usize)> = folders.iter().map(|f| (f.clone(), 0)).collect();
    while let Some((folder, depth)) = waiting.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > WALK || start.elapsed() > PATIENCE {
                return found;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                if depth < DEPTH {
                    waiting.push((entry.path(), depth + 1));
                }
            } else if kind.is_file() && words.iter().all(|word| name.contains(word.as_str())) {
                found.push(entry.path());
            }
        }
    }
    found
}

/// What `command` prints, if it ends well within `PATIENCE`.
fn output(command: &mut Command) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read as it comes: a full pipe would stop the program.
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let bytes = reader.join().ok()?.ok()?;
    status.filter(|status| status.success()).map(|_| bytes)
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().to_string()
}

/// "820 bytes", "12 KB", "1.2 MB".
fn size_words(bytes: u64) -> String {
    const KB: u64 = 1000;
    match bytes {
        0..KB => format!("{bytes} bytes"),
        KB..1_000_000 => format!("{} KB", bytes.div_ceil(KB)),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// The day `time` was, where you are: "3 Mar 2026".
fn day_words(time: SystemTime) -> Option<String> {
    let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let at = jiff::Timestamp::from_second(i64::try_from(seconds).ok()?).ok()?;
    let at = at.to_zoned_datetime(jiff::tz::TimeZone::system());
    Some(at.strftime("%-d %b %Y").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> (tempfile::TempDir, Files) {
        let home = tempfile::tempdir().unwrap();
        let documents = home.path().join("Documents");
        std::fs::create_dir_all(documents.join("Flat/.private")).unwrap();
        std::fs::write(documents.join("Flat/Lease 2025.txt"), "Rent: 900 a month.").unwrap();
        std::fs::write(documents.join("Flat/.private/lease notes.txt"), "secret").unwrap();
        std::fs::write(documents.join("Shopping.md"), "- [ ] Milk").unwrap();
        let files = Files::at(home.path(), vec![documents, home.path().join("Desktop")]);
        (home, files)
    }

    #[test]
    fn files_are_found_by_the_words_in_their_names() {
        let (_home, files) = files();
        assert_eq!(files.named(), "~/Documents, ~/Desktop");
        let (summary, text) = files.find("lease").unwrap();
        assert_eq!(summary, "Found 1 file for lease");
        assert!(
            text.starts_with("~/Documents/Flat/Lease 2025.txt (18 bytes, changed "),
            "{text}"
        );
        let (summary, text) = files.find("tax return").unwrap();
        assert_eq!(summary, "Found no files for tax return");
        assert!(text.starts_with("No files in ~/Documents, ~/Desktop match tax return."));
    }

    #[test]
    fn a_file_is_read_but_never_a_hidden_one() {
        let (_home, files) = files();
        let (summary, text) = files.read("~/Documents/Flat/Lease 2025.txt").unwrap();
        assert_eq!(summary, "Read Lease 2025.txt");
        assert_eq!(text, "~/Documents/Flat/Lease 2025.txt:\nRent: 900 a month.");
        // A path in the home folder works without the ~ too.
        assert!(files.read("Documents/Shopping.md").is_ok());
        let hidden = files.read("~/Documents/Flat/.private/lease notes.txt");
        assert_eq!(
            hidden.unwrap_err(),
            "Anvil doesn't read hidden files or folders, like ~/.ssh."
        );
        let missing = files.read("~/Documents/Taxes.pdf").unwrap_err();
        assert_eq!(
            missing,
            "There's no file at ~/Documents/Taxes.pdf. find_files can look for it."
        );
    }

    #[test]
    fn a_long_file_is_read_from_the_start() {
        let (home, files) = files();
        let long = "word ".repeat(5000);
        std::fs::write(home.path().join("Documents/Long.txt"), &long).unwrap();
        let (_, text) = files.read("~/Documents/Long.txt").unwrap();
        assert!(
            text.ends_with("[It goes on: that's the first 12000 of 24999 characters.]"),
            "{}",
            &text[text.len() - 80..]
        );
        let picture = home.path().join("Documents/photo.jpg");
        std::fs::write(&picture, [0xff, 0xd8, 0xff, 0x00]).unwrap();
        assert_eq!(
            read_document(&picture).unwrap_err(),
            "Anvil can't read photo.jpg: it reads text, PDF, Word, RTF and web pages."
        );
        assert_eq!(size_words(12_345), "13 KB");
        assert_eq!(size_words(1_234_567), "1.2 MB");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pdfs_and_word_files_are_read_on_a_mac() {
        let folder = tempfile::tempdir().unwrap();
        let rtf = folder.path().join("Letter.rtf");
        std::fs::write(&rtf, r"{\rtf1\ansi Dear Dana, \b thank you\b0 .}").unwrap();
        assert_eq!(read_document(&rtf).unwrap().trim(), "Dear Dana, thank you.");
        let pdf = folder.path().join("Lease.pdf");
        std::fs::write(&pdf, tiny_pdf("Rent is due on the first")).unwrap();
        let text = read_document(&pdf).unwrap();
        assert!(text.contains("Rent is due on the first"), "{text:?}");
        let broken = folder.path().join("Broken.pdf");
        std::fs::write(&broken, "not a pdf").unwrap();
        assert_eq!(
            read_document(&broken).unwrap_err(),
            "Broken.pdf isn't a PDF Anvil can open."
        );
    }

    /// A one-page PDF that says `text`.
    #[cfg(target_os = "macos")]
    fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 18 Tf 20 60 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 144] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
        }
        let table = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        pdf.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        pdf
    }
}
