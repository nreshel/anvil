//! Read only files the user explicitly chose. The chat stores paths, not image data.
use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use std::path::PathBuf;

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
            } else {
                let text = std::str::from_utf8(&data)
                    .ok()
                    .filter(|s| !s.contains('\0'))
                    .with_context(|| {
                        format!("{name}: choose UTF-8 text, source code, PNG, JPEG or WebP.")
                    })?;
                ensure!(
                    files.text.len() + text.len() <= 24000,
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
