//! Text out of the files people keep: plain text, Markdown, web pages, PDFs,
//! Word, PowerPoint and OpenDocument.

use std::io::{Cursor, Read};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// The biggest file that's read. Reading one takes several times its size in
/// memory, and a phone needs that for the model.
pub const BIGGEST: u64 = if cfg!(any(target_os = "ios", target_os = "android")) {
    20 * 1024 * 1024
} else {
    50 * 1024 * 1024
};
/// The most text kept of one file, in bytes: about 1,000 pages.
const MOST_TEXT: usize = 4 * 1024 * 1024;

/// A page, a slide, or all of a file that has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// "page 3", "slide 2"; empty for a file without pages.
    pub place: String,
    pub text: String,
}

/// How a file is read, from its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Html,
    Pdf,
    Word,
    Slides,
    OpenDocument,
}

impl Kind {
    /// None: not a document Anvil reads.
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "txt" | "text" | "md" | "markdown" | "mdown" | "rst" | "org" | "adoc" | "tex"
            | "csv" | "tsv" => Self::Text,
            "html" | "htm" | "xhtml" => Self::Html,
            "pdf" => Self::Pdf,
            "docx" | "docm" | "dotx" => Self::Word,
            "pptx" | "pptm" | "ppsx" => Self::Slides,
            "odt" | "ott" => Self::OpenDocument,
            _ => return None,
        })
    }
}

/// The text of a file, or why there is none, in words for the user.
pub fn read(path: &Path, kind: Kind) -> Result<Vec<Page>, String> {
    let bytes = std::fs::read(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => "Anvil isn't allowed to open it".to_string(),
        _ => format!("it couldn't be opened: {error}"),
    })?;
    let mut pages = match kind {
        Kind::Text => vec![whole(decoded(&bytes))],
        Kind::Html => vec![whole(from_html(&decoded(&bytes)))],
        Kind::Pdf => from_pdf(&bytes)?,
        Kind::Word => vec![whole(from_word(&bytes)?)],
        Kind::Slides => from_slides(&bytes)?,
        Kind::OpenDocument => vec![whole(from_open_document(&bytes)?)],
    };
    let mut room = MOST_TEXT;
    for page in &mut pages {
        page.text = tidy(&page.text);
        let end = page.text.floor_char_boundary(room);
        page.text.truncate(end);
        room -= page.text.len();
    }
    // Any other file without text is just empty.
    if kind == Kind::Pdf && pages.iter().all(|page| page.text.is_empty()) {
        return Err("there's no text in it: it's probably a scan".into());
    }
    Ok(pages)
}

fn whole(text: String) -> Page {
    Page {
        place: String::new(),
        text,
    }
}

/// UTF-8, or UTF-16 with its mark, or else what older Windows programs wrote.
fn decoded(bytes: &[u8]) -> String {
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode(bytes).0.into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
    }
}

/// Without the spaces and empty lines that only make it longer, and without
/// characters that show nothing.
fn tidy(text: &str) -> String {
    let mut tidied = String::with_capacity(text.len());
    let mut empty = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim_start().is_empty() {
            empty += 1;
            continue;
        }
        if !tidied.is_empty() {
            tidied.push_str(if empty > 0 { "\n\n" } else { "\n" });
        }
        empty = 0;
        // Spaces at the start of a line can mean something (lists, code).
        let start = line.len() - line.trim_start().len();
        tidied.extend(line[..start].chars().filter(|c| c.is_whitespace()));
        let mut space = false;
        for c in line[start..].chars() {
            if c.is_whitespace() || c == '\u{a0}' {
                space = true;
            } else if !c.is_control() && !matches!(c, '\u{200b}' | '\u{feff}' | '\u{ad}') {
                if space {
                    tidied.push(' ');
                }
                space = false;
                tidied.push(c);
            }
        }
    }
    tidied
}

fn from_pdf(bytes: &[u8]) -> Result<Vec<Page>, String> {
    let pages = pdf_extract::extract_text_from_mem_by_pages(bytes).map_err(|error| {
        let error = error.to_string();
        if error.to_lowercase().contains("crypt") || error.to_lowercase().contains("password") {
            "it needs a password".to_string()
        } else {
            tracing::debug!(error, "a PDF couldn't be read");
            "it's damaged, or a kind of PDF that Anvil can't read".to_string()
        }
    })?;
    Ok(pages
        .into_iter()
        .enumerate()
        .map(|(index, text)| Page {
            place: format!("page {}", index + 1),
            text: joined(&text),
        })
        .collect())
}

/// Printed lines break words: "danger-" and "ous" on the next line are one
/// word to search for.
fn joined(text: &str) -> String {
    let mut whole = String::with_capacity(text.len());
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim_end();
        let broken = line
            .strip_suffix('-')
            .filter(|start| start.ends_with(char::is_lowercase))
            .filter(|_| {
                let next = lines.peek().map(|next| next.trim_start());
                next.is_some_and(|next| next.starts_with(char::is_lowercase))
            });
        if let Some(start) = broken {
            whole.push_str(start);
            if let Some(next) = lines.peek_mut() {
                *next = next.trim_start();
            }
        } else {
            whole.push_str(line);
            whole.push('\n');
        }
    }
    whole
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn unzipped(bytes: &[u8]) -> Result<Zip<'_>, String> {
    // An old .doc with a new name, or a file with a password, isn't a zip.
    zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| "it's damaged, or it needs a password".to_string())
}

/// One file inside a zip, up to a size: a small zip can hold a huge file.
fn member(zip: &mut Zip<'_>, name: &str) -> Option<String> {
    let file = zip.by_name(name).ok()?;
    let mut bytes = Vec::new();
    file.take(BIGGEST).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn from_word(bytes: &[u8]) -> Result<String, String> {
    let mut zip = unzipped(bytes)?;
    let xml = member(&mut zip, "word/document.xml")
        .ok_or_else(|| "it isn't a Word document".to_string())?;
    Ok(from_xml(&xml))
}

fn from_open_document(bytes: &[u8]) -> Result<String, String> {
    let mut zip = unzipped(bytes)?;
    let xml = member(&mut zip, "content.xml")
        .ok_or_else(|| "it isn't an OpenDocument text".to_string())?;
    Ok(from_xml(&xml))
}

fn from_slides(bytes: &[u8]) -> Result<Vec<Page>, String> {
    let mut zip = unzipped(bytes)?;
    let mut slides: Vec<(usize, String)> = zip
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let number = name
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?;
            Some((number.parse().ok()?, name.to_string()))
        })
        .collect();
    slides.sort();
    if slides.is_empty() {
        return Err("it isn't a PowerPoint presentation".into());
    }
    Ok(slides
        .into_iter()
        .filter_map(|(number, name)| {
            Some(Page {
                place: format!("slide {number}"),
                text: from_xml(&member(&mut zip, &name)?),
            })
        })
        .collect())
}

/// The text of a Word, PowerPoint or OpenDocument part. They name things
/// differently, but all have paragraphs with runs of text in them; headings
/// become Markdown's.
fn from_xml(xml: &str) -> String {
    let mut reader = Reader::from_str(xml);
    let mut text = String::new();
    // Inside an element whose text counts, and inside one that was deleted.
    let (mut inside, mut deleted) = (0_u32, 0_u32);
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => match tag.name().as_ref() {
                b"w:t" | b"a:t" | b"text:p" => inside += 1,
                b"text:h" => {
                    text.push_str(&hashes(attribute(&tag, "text:outline-level").as_deref()));
                    inside += 1;
                }
                b"w:del" | b"text:tracked-changes" => deleted += 1,
                b"w:pStyle" => heading_style(&tag, &mut text),
                _ => {}
            },
            Ok(Event::End(tag)) => match tag.name().as_ref() {
                b"w:t" | b"a:t" => inside = inside.saturating_sub(1),
                b"text:p" | b"text:h" => {
                    inside = inside.saturating_sub(1);
                    text.push('\n');
                }
                b"w:p" | b"a:p" => text.push('\n'),
                b"w:tc" | b"a:tc" | b"table:table-cell" => {
                    // A row's cells side by side, not one under the other.
                    text.truncate(text.trim_end_matches('\n').len());
                    text.push_str(" | ");
                }
                b"w:tr" | b"a:tr" | b"table:table-row" => text.push('\n'),
                b"w:del" | b"text:tracked-changes" => deleted = deleted.saturating_sub(1),
                _ => {}
            },
            Ok(Event::Empty(tag)) => match tag.name().as_ref() {
                b"w:tab" | b"text:tab" | b"text:s" => text.push(' '),
                b"w:br" | b"w:cr" | b"a:br" | b"text:line-break" => text.push('\n'),
                b"w:p" | b"text:p" => text.push('\n'),
                b"w:pStyle" => heading_style(&tag, &mut text),
                _ => {}
            },
            Ok(Event::Text(words)) if inside > 0 && deleted == 0 => {
                text.push_str(&String::from_utf8_lossy(&words));
            }
            Ok(Event::GeneralRef(name)) if inside > 0 && deleted == 0 => {
                text.push_str(&entity(&String::from_utf8_lossy(&name)));
            }
            // What came before the damage is still worth having.
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    text
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> Option<String> {
    let found = tag.try_get_attribute(name).ok()??;
    Some(String::from_utf8_lossy(&found.value).into_owned())
}

/// `<w:pStyle w:val="Heading2"/>`, at the start of a paragraph.
fn heading_style(tag: &BytesStart<'_>, text: &mut String) {
    let style = attribute(tag, "w:val").unwrap_or_default();
    if style.eq_ignore_ascii_case("title") {
        text.push_str("# ");
    } else if let Some(level) = style.to_ascii_lowercase().strip_prefix("heading") {
        text.push_str(&hashes(Some(level)));
    }
}

fn hashes(level: Option<&str>) -> String {
    let level = level.and_then(|level| level.trim().parse().ok());
    format!("{} ", "#".repeat(level.unwrap_or(1).clamp(1, 6)))
}

/// What `&name;` stands for.
fn entity(name: &str) -> String {
    let number = name.strip_prefix('#').and_then(|number| {
        let hex = number.strip_prefix(['x', 'X']);
        let code = hex.map_or_else(
            || number.parse().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        );
        char::from_u32(code?)
    });
    if let Some(c) = number {
        return c.to_string();
    }
    match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" | "rsquo" | "lsquo" => "'",
        "nbsp" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "ldquo" | "rdquo" => "\"",
        "hellip" => "…",
        "euro" => "€",
        "pound" => "£",
        "copy" => "©",
        "eacute" => "é",
        "egrave" => "è",
        "auml" => "ä",
        "ouml" => "ö",
        "uuml" => "ü",
        "szlig" => "ß",
        _ => return format!("&{name};"),
    }
    .to_string()
}

/// A web page's text: enough for saved articles and exported notes. Pages
/// are often not proper XML, so this only looks for tags.
fn from_html(html: &str) -> String {
    const BLOCKS: &[&str] = &[
        "p",
        "div",
        "br",
        "li",
        "ul",
        "ol",
        "tr",
        "table",
        "section",
        "article",
        "blockquote",
        "pre",
        "hr",
        "dt",
        "dd",
        "title",
        "header",
        "footer",
    ];
    const HIDDEN: &[&str] = &["script", "style", "noscript", "svg", "template"];
    let mut text = String::new();
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        text.push_str(&rest[..at].replace(['\n', '\r'], " "));
        rest = &rest[at..];
        if let Some(name) = rest.strip_prefix('&') {
            let end = name.find(';').filter(|end| *end <= 10);
            let Some(end) = end else {
                text.push('&');
                rest = name;
                continue;
            };
            text.push_str(&entity(&name[..end]));
            rest = &name[end + 1..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let inside = &rest[1..];
        // "a < b" isn't a tag.
        if !inside.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') {
            text.push('<');
            rest = inside;
            continue;
        }
        let Some(end) = inside.find('>') else {
            rest = "";
            break;
        };
        let (tag, after) = (&inside[..end], &inside[end + 1..]);
        rest = after;
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        if !closing && HIDDEN.contains(&name.as_str()) && !tag.ends_with('/') {
            let close = format!("</{name}");
            rest = find_ignoring_case(rest, &close).map_or("", |at| &rest[at..]);
            continue;
        }
        let level = name.strip_prefix('h').and_then(|n| n.parse::<u8>().ok());
        if level.is_some_and(|level| (1..=6).contains(&level)) {
            text.push_str("\n\n");
            if !closing {
                text.push_str(&hashes(name.strip_prefix('h')));
            }
        } else if BLOCKS.contains(&name.as_str()) {
            text.push('\n');
            if name == "li" && !closing {
                text.push_str("- ");
            }
        } else if matches!(name.as_str(), "td" | "th") && closing {
            text.push_str(" | ");
        }
    }
    text.push_str(rest);
    // Spaces at the start of a line only show how the page was written.
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    lines.join("\n")
}

fn find_ignoring_case(text: &str, what: &str) -> Option<usize> {
    let what = what.as_bytes();
    text.as_bytes()
        .windows(what.len())
        .position(|window| window.eq_ignore_ascii_case(what))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_word_document_keeps_its_headings_and_tables() {
        let xml = r#"<w:document><w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Rent</w:t></w:r></w:p>
            <w:p><w:r><w:t xml:space="preserve">Smith &amp; </w:t></w:r><w:r><w:t>Jones</w:t></w:r>
              <w:del><w:r><w:t>gone</w:t></w:r></w:del></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>May</w:t></w:r></w:p></w:tc>
              <w:tc><w:p><w:r><w:t>900</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            </w:body></w:document>"#;
        let text = from_word(&zipped(&[("word/document.xml", xml)])).unwrap();
        assert_eq!(tidy(&text), "## Rent\nSmith & Jones\nMay | 900 |");
        assert!(from_word(b"not a zip").unwrap_err().contains("damaged"));
    }

    #[test]
    fn slides_come_in_their_order() {
        let slide = |text: &str| format!("<p:sld><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:sld>");
        let names: Vec<_> = [10, 2, 1].map(|n| (n, slide(&format!("Slide {n}")))).into();
        let files: Vec<_> = names
            .iter()
            .map(|(n, text)| (format!("ppt/slides/slide{n}.xml"), text.as_str()))
            .collect();
        let files: Vec<_> = files.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let pages = from_slides(&zipped(&files)).unwrap();
        let places: Vec<_> = pages.iter().map(|page| page.place.as_str()).collect();
        assert_eq!(places, ["slide 1", "slide 2", "slide 10"]);
        assert_eq!(pages[2].text.trim(), "Slide 10");
    }

    #[test]
    fn an_open_document_is_read() {
        let xml = r#"<office:text><text:h text:outline-level="1">Trip</text:h>
            <text:p>Pack <text:span>warm</text:span><text:s/>socks</text:p></office:text>"#;
        let text = from_open_document(&zipped(&[("content.xml", xml)])).unwrap();
        assert_eq!(tidy(&text), "# Trip\nPack warm socks");
    }

    #[test]
    fn a_web_page_loses_its_tags_and_scripts() {
        let html = "<html><head><title>Bread</title><STYLE>p {}</STYLE></head><body>\
            <h1>Bread</h1><p>Flour &amp; water,\n5 &lt; 6 h&eacute;</p><script>if (a < b) x()</script>\
            <ul><li>500 g<li>300 ml</ul><!-- <p>no</p> --> 3 < 4 & done";
        assert_eq!(
            tidy(&from_html(html)),
            "Bread\n\n# Bread\n\nFlour & water, 5 < 6 hé\n\n- 500 g\n- 300 ml\n3 < 4 & done"
        );
        // Cut off in the middle of a tag or a script.
        assert_eq!(tidy(&from_html("<p>one <a hre")), "one");
        assert_eq!(tidy(&from_html("one<script>two")), "one");
    }

    #[test]
    fn words_broken_over_two_lines_are_whole_again() {
        assert_eq!(joined("dan-\n gerous to a\nman"), "dangerous to a\nman\n");
        assert_eq!(
            joined("pages 3-\n5, A-\nb -\nc"),
            "pages 3-\n5, A-\nb -\nc\n"
        );
    }

    #[test]
    fn older_text_files_are_read_too() {
        assert_eq!(decoded(b"caf\xe9"), "café");
        assert_eq!(decoded(b"\xff\xfeh\0i\0"), "hi");
        assert_eq!(decoded("\u{feff}hi".as_bytes()), "hi");
    }
}
