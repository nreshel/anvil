//! Read only files the user explicitly chose. The chat stores paths, not image data.
use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use std::path::PathBuf;

/// The most text a message's attachments may add, in bytes.
const TEXT: usize = 24_000;

/// Files read for their text, not as they are: PDFs, Word files and others.
fn is_document(path: &std::path::Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    matches!(
        extension.as_deref(),
        Some("pdf" | "docx" | "doc" | "rtf" | "odt" | "html" | "htm" | "webarchive" | "wordml")
    )
}

/// `text`, cut to at most `room` bytes, and a note if it was.
fn fit(text: &str, room: usize) -> (&str, String) {
    if text.len() <= room {
        return (text, String::new());
    }
    let mut end = room;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let note = format!("[Cut short: the first {end} of {} bytes.]\n", text.len());
    (&text[..end], note)
}

#[derive(Default)]
pub struct Attachments {
    pub text: String,
    pub images: Vec<String>,
}

impl Attachments {
    pub fn read(paths: &[PathBuf]) -> Result<Self> {
        let mut files = Self::default();
        let mut bytes = 0;
        for path in paths {
            let meta = path
                .metadata()
                .with_context(|| format!("Can't open {}", path.display()))?;
            ensure!(meta.is_file(), "Choose a file: {}", path.display());
            bytes += meta.len();
            ensure!(
                bytes <= 16 * 1024 * 1024,
                "Choose up to 16 MiB of attachments per message."
            );
            let data = std::fs::read(path)?;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let mime = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                Some("image/png")
            } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
                Some("image/jpeg")
            } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
                Some("image/webp")
            } else {
                None
            };
            if let Some(mime) = mime {
                files.images.push(format!(
                    "data:{mime};base64,{}",
                    BASE64_STANDARD.encode(data)
                ));
                files.text.push_str(&format!("\nAttached image: {name}\n"));
            } else if is_document(path) {
                // A PDF or a Word file: its text, cut to fit if it's long.
                let text = anvil_agent::read_document(path).map_err(anyhow::Error::msg)?;
                let room = TEXT.saturating_sub(files.text.len() + 200);
                ensure!(
                    room > 500,
                    "Text attachments exceed 24 KB. Attach fewer files at once."
                );
                let (text, cut) = fit(text.trim(), room);
                files.text.push_str(&format!(
                    "\n--- Attachment: {name} ---\n{text}\n{cut}--- End attachment ---\n"
                ));
            } else {
                let text = std::str::from_utf8(&data)
                    .ok()
                    .filter(|s| !s.contains('\0'))
                    .with_context(|| {
                        format!(
                            "{name}: choose text, a PDF, a Word or RTF file, or a PNG, JPEG or \
                             WebP picture."
                        )
                    })?;
                ensure!(
                    files.text.len() + text.len() <= TEXT,
                    "Text attachments exceed 24 KB. Attach a smaller excerpt or use @ to reference project files."
                );
                files.text.push_str(&format!(
                    "\n--- Attachment: {name} ---\n{text}\n--- End attachment ---\n"
                ));
            }
        }
        Ok(files)
    }
}

#[test]
fn sends_text_and_images_and_rejects_binary_data() {
    let folder = tempfile::tempdir().unwrap();
    let text = folder.path().join("notes.txt");
    let png = folder.path().join("image.png");
    std::fs::write(&text, "test file").unwrap();
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let files = Attachments::read(&[text.clone(), png]).unwrap();
    assert!(files.text.contains("test file"));
    assert_eq!(files.images, ["data:image/png;base64,iVBORw0KGgo="]);
    std::fs::write(&text, [0, 0, 0]).unwrap();
    assert!(Attachments::read(&[text]).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn reads_word_files_and_cuts_long_documents_to_fit() {
    let folder = tempfile::tempdir().unwrap();
    let letter = folder.path().join("Letter.rtf");
    std::fs::write(&letter, r"{\rtf1\ansi Dear Dana, thank you.}").unwrap();
    let files = Attachments::read(&[letter]).unwrap();
    assert!(
        files
            .text
            .contains("--- Attachment: Letter.rtf ---\nDear Dana, thank you.")
    );
    let long = folder.path().join("Long.html");
    let body = "<p>A sentence that goes on.</p>".repeat(2000);
    std::fs::write(&long, format!("<html><body>{body}</body></html>")).unwrap();
    let files = Attachments::read(&[long]).unwrap();
    assert!(files.text.len() <= TEXT, "{}", files.text.len());
    assert!(
        files.text.contains("[Cut short: the first "),
        "{}",
        &files.text[..200]
    );
}
