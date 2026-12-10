//! A file you can read and edit: its text, what's on disk, and the code view
//! with its line numbers and colors.
//!
//! Two promises: nothing you typed is lost without you saying so, and a file
//! that changed on disk after it was opened is never overwritten silently.
//! So a [`Document`] keeps the file as it was last read next to your text,
//! and compares both before it writes.

use std::collections::HashSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use eframe::egui::text::{ByteIndex, CCursor, CCursorRange, LayoutJob, TextFormat};
use eframe::egui::{
    Align2, Color32, Event, FontId, Frame, Id, Key, Margin, Modifiers, Rect, ScrollArea, Sense,
    TextBuffer, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use crate::code::{Entry, Language, MAX_COLORED};
use crate::diff::{self, Kind};
use crate::theme;

const MAX_SIZE: u64 = 2_000_000;
/// The height of a line of code, and the size of its letters.
const LINE: f32 = 20.0;
const LETTERS: f32 = 12.5;
/// Typing that stops this long is a pause: the colors and the outline catch
/// up. A file smaller than `SMALL` (in bytes) is colored at every key.
const PAUSE: Duration = Duration::from_millis(250);
const SMALL: usize = 12_000;
/// How many files were opened: each gets its own cursor and undo steps.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// A file, open in a tab.
pub struct Document {
    pub path: PathBuf,
    /// What you see and edit, with `\n` line ends.
    pub text: String,
    /// The file exactly as last read or written. None: it's not there (yet).
    disk: Option<String>,
    /// `disk` as the editor shows it; for a new file, what it starts from.
    /// Text that differs from this is unsaved.
    base: String,
    /// The file uses Windows line ends, or starts with a byte order mark:
    /// saving keeps both.
    crlf: bool,
    bom: bool,
    /// What happened to the file on disk while you had unsaved edits.
    pub news: Option<News>,
    /// Counts reads and writes, so a look at the disk that started before one
    /// of them isn't taken for news.
    pub version: u64,
    pub language: Language,
    /// You saved it here since it was opened.
    pub saved: bool,
    id: Id,
    /// The line the cursor is on, from 1.
    pub line: usize,
    /// A line, or a distance from the top, to scroll to on the next frame.
    jump: Option<usize>,
    scroll: Option<f32>,
    shown: Shown,
}

/// The file changed under your unsaved edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    Changed(String),
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Yes,
    /// Nothing was written: the file isn't what you opened. See `news`.
    ChangedOnDisk,
}

/// What's worked out from the text, again only when that changes.
#[derive(Default)]
struct Shown {
    job: LayoutJob,
    dark: bool,
    ready: bool,
    /// When you typed last. Reading a long file anew takes a few hundredths
    /// of a second, so that waits for a pause.
    typed: Option<Instant>,
    outline: Vec<Entry>,
    /// What the green marks compare to, and the lines that differ from it.
    against: String,
    changed: HashSet<usize>,
    /// What one Tab adds.
    indent: String,
    width: f32,
}

/// The file's text, or None if there's no such file. An error: it can't be
/// shown as text.
pub fn read(path: &Path) -> Result<Option<String>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(meta.is_file(), "This is not a file.");
    ensure!(
        meta.len() <= MAX_SIZE,
        "This file is too big to show here (the limit is 2 MB)."
    );
    let text = String::from_utf8(fs::read(path)?)
        .ok()
        .filter(|text| !text.contains('\0'))
        .context("This isn't a text file, so there's nothing to show.")?;
    Ok(Some(text))
}

/// A file's text as the editor shows it, with what it takes to put it back:
/// Windows line ends, a byte order mark.
fn plain(raw: &str) -> (String, bool, bool) {
    let (text, bom) = match raw.strip_prefix('\u{feff}') {
        Some(rest) => (rest, true),
        None => (raw, false),
    };
    // Only if every line ends that way. A file with both kinds is left as it
    // is, so saving changes the lines you changed and no others.
    let ends = text.matches('\n').count();
    let crlf = ends > 0 && text.matches("\r\n").count() == ends;
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    };
    (text, crlf, bom)
}

impl Document {
    /// Opens `path`. A file that isn't there is an error, unless there's a
    /// `template` to start it from.
    pub fn open(path: PathBuf, template: Option<&str>) -> Result<Self> {
        let disk = read(&path)?;
        let raw = match (&disk, template) {
            (Some(raw), _) => raw.as_str(),
            (None, Some(template)) => template,
            (None, None) => bail!("This file isn't there anymore."),
        };
        let (text, crlf, bom) = plain(raw);
        Ok(Self {
            language: Language::of(&path),
            path,
            base: text.clone(),
            text,
            disk,
            crlf,
            bom,
            news: None,
            version: 0,
            saved: false,
            id: Id::unique(("code", OPENED.fetch_add(1, Ordering::Relaxed))),
            line: 1,
            jump: None,
            scroll: None,
            shown: Shown::default(),
        })
    }

    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// You typed something that isn't saved.
    pub fn unsaved(&self) -> bool {
        self.text != self.base
    }

    /// It's only a starting text so far: saving creates the file.
    pub fn new_file(&self) -> bool {
        self.disk.is_none()
    }

    pub fn revert(&mut self) {
        self.text.clone_from(&self.base);
    }

    /// Takes the file's content as the new starting point, keeping your text.
    fn rebase(&mut self, disk: Option<String>) {
        if let Some(raw) = &disk {
            (self.base, self.crlf, self.bom) = plain(raw);
        }
        self.disk = disk;
        self.news = None;
        self.version += 1;
    }

    /// What a look at the disk found. False: the file is gone and you had
    /// nothing unsaved in it, so its tab can close.
    pub fn look(&mut self, now: Option<String>) -> bool {
        if now == self.disk {
            self.news = None;
            return true;
        }
        match now {
            // Nothing of yours to lose, or the same text: just take it.
            Some(now) if !self.unsaved() || plain(&now).0 == self.text => {
                self.rebase(Some(now));
                self.revert();
            }
            Some(now) => self.news = Some(News::Changed(now)),
            None if !self.unsaved() => return false,
            None => self.news = Some(News::Deleted),
        }
        true
    }

    /// Goes on with your text: the next save replaces what's on disk.
    pub fn keep_mine(&mut self) {
        match self.news.take() {
            Some(News::Changed(now)) => self.rebase(Some(now)),
            Some(News::Deleted) => self.rebase(None),
            None => {}
        }
    }

    /// Drops your text for what's on disk.
    pub fn take_theirs(&mut self) {
        if let Some(News::Changed(now)) = self.news.take() {
            self.rebase(Some(now));
            self.revert();
        }
    }

    /// Writes the file, which must be inside `root`. If it changed on disk
    /// since it was read, nothing is written.
    pub fn save(&mut self, root: &Path) -> Result<Saved> {
        let parent = self.path.parent().context("Missing folder")?;
        let there = parent
            .ancestors()
            .find(|folder| folder.exists())
            .context("Missing project")?;
        ensure!(
            there.canonicalize()?.starts_with(root.canonicalize()?),
            "This file is outside the project."
        );
        ensure!(
            !self.path.is_symlink(),
            "This is a link to another file. Open that one instead."
        );
        let now = read(&self.path)?;
        if now != self.disk {
            self.news = Some(match now {
                Some(now) => News::Changed(now),
                None => News::Deleted,
            });
            return Ok(Saved::ChangedOnDisk);
        }

        let mut raw = String::with_capacity(self.text.len() + 8);
        if self.bom {
            raw.push('\u{feff}');
        }
        if self.crlf {
            raw.push_str(&self.text.replace("\r\n", "\n").replace('\n', "\r\n"));
        } else {
            raw.push_str(&self.text);
        }
        fs::create_dir_all(parent)?;
        if self.disk.is_some() {
            // Into a file next to it, which then takes its place: a full disk
            // or a crash halfway can't leave half a file.
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(raw.as_bytes())?;
            let permissions = fs::metadata(&self.path)?.permissions();
            file.as_file().set_permissions(permissions)?;
            file.persist(&self.path)?;
        } else {
            // `create_new` fails if someone made the file this very moment.
            let mut file = fs::File::options()
                .write(true)
                .create_new(true)
                .open(&self.path)?;
            file.write_all(raw.as_bytes())?;
        }
        self.base.clone_from(&self.text);
        self.saved = true;
        self.disk = Some(raw);
        self.news = None;
        self.version += 1;
        Ok(Saved::Yes)
    }

    /// Scrolls to a line and puts the cursor there.
    pub fn go_to(&mut self, line: usize) {
        self.jump = Some(line);
    }

    /// Scrolls to a line, and leaves the cursor and the keyboard alone.
    pub fn go_to_quietly(&mut self, line: usize) {
        self.scroll = Some(offset(line));
        self.line = line;
    }

    pub fn outline(&self) -> &[Entry] {
        &self.shown.outline
    }

    /// The editor widget's id, where egui keeps its cursor and its undo steps.
    pub fn id(&self) -> Id {
        self.id
    }

    /// Colors, outline and marks, if the text (or the theme) changed.
    /// `against`: what the green marks compare to, else what's saved.
    pub fn refresh(&mut self, dark: bool, against: Option<&str>) {
        let against = against.unwrap_or(&self.base);
        let shown = &mut self.shown;
        // Not typed here: opened, reloaded, reverted.
        let other = shown.job.text != self.text;
        if other || !shown.ready || shown.against != against {
            shown.against = against.to_string();
            shown.changed = changed_lines(against, &self.text);
        }
        let paused = shown.typed.is_none_or(|at| at.elapsed() >= PAUSE);
        if other || (!shown.ready && paused) {
            shown.outline = self.language.outline(&self.text);
            shown.indent = indent(&self.text);
            shown.job = colored(self.language, &self.text, dark);
            (shown.dark, shown.ready, shown.typed) = (dark, true, None);
        } else if shown.dark != dark {
            shown.job = colored(self.language, &self.text, dark);
            shown.dark = dark;
        }
    }

    /// The code view, in all the room there is.
    pub fn show(&mut self, ui: &mut Ui, writable: bool) {
        let t = theme::of(ui);
        let id = self.id();
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        ui.painter().rect_filled(full, 0.0, t.code);

        let lines = self.text.matches('\n').count() + 1;
        let digits = lines.to_string().len().max(2) as f32;
        let numbers = (digits * 7.6 + 30.0).min(full.width() / 3.0);
        let (gutter, body) = full.split_left_right_at_x(full.left() + numbers);

        if writable && ui.memory(|memory| memory.has_focus(id)) {
            self.keys(ui, id);
        }
        let dark = self.shown.dark;
        let mut area = ScrollArea::both()
            .id_salt(id)
            .auto_shrink([false, false])
            .max_height(body.height());
        if let Some(top) = self.scroll.take() {
            area = area.vertical_scroll_offset(top);
        }
        if let Some(line) = self.jump.take() {
            let line = line.clamp(1, lines);
            area = area.vertical_scroll_offset(offset(line));
            let start = self.text.split_inclusive('\n').take(line - 1);
            let at = start.map(|line| line.chars().count()).sum::<usize>();
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let cursor = CCursorRange::one(CCursor::new(at));
            state.cursor.set_char_range(Some(cursor));
            TextEdit::store_state(ui.ctx(), id, state);
            ui.memory_mut(|memory| memory.request_focus(id));
            self.line = line;
        }

        let Self {
            text,
            shown,
            language,
            ..
        } = self;
        let mut child = ui.new_child(UiBuilder::new().max_rect(body));
        let scrolled = area.show(&mut child, |ui| {
            // As wide as the longest line, so the view scrolls sideways
            // instead of wrapping.
            let size = vec2(body.width().max(shown.width + 28.0), body.height());
            // Typing lays the text out again inside the widget, within the
            // same frame. The colors that are there will do for a moment.
            let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _wrap: f32| {
                if shown.job.text != text.as_str() {
                    let patched = if text.as_str().len() > SMALL {
                        patched(&shown.job, text.as_str())
                    } else {
                        None
                    };
                    shown.job = patched.unwrap_or_else(|| colored(*language, text.as_str(), dark));
                    (shown.ready, shown.typed) = (false, Some(Instant::now()));
                }
                ui.fonts_mut(|fonts| fonts.layout_job(shown.job.clone()))
            };
            let margin = Margin {
                left: 4,
                right: 24,
                top: 8,
                bottom: 40,
            };
            // A `&str` can be selected and copied, but not typed into.
            let mut fixed;
            let buffer: &mut dyn TextBuffer = if writable {
                text
            } else {
                fixed = text.as_str();
                &mut fixed
            };
            TextEdit::multiline(buffer)
                .id(id)
                .code_editor()
                // Tab indents here; in a text you can only read, it moves on.
                .lock_focus(writable)
                .frame(Frame::NONE.inner_margin(margin))
                .desired_width(size.x)
                .min_size(size)
                .layouter(&mut layouter)
                .show(ui)
        });
        let output = scrolled.inner;
        let width = output.galley.size().x;
        if (width - self.shown.width).abs() > 0.5 {
            self.shown.width = width;
            ui.ctx().request_repaint();
        }
        if !self.shown.ready {
            ui.ctx().request_repaint_after(PAUSE);
        }
        if let Some(range) = output.cursor_range {
            self.line = output.galley.layout_from_cursor(range.primary).row + 1;
        }
        let label = format!("Editor: {}", self.name());
        ui.ctx()
            .accesskit_node_builder(id, |node| node.set_label(label));

        // The numbers stay in place when the code scrolls sideways. The wheel
        // works over them too.
        let painter = ui.painter().with_clip_rect(gutter);
        let first = ((gutter.top() - output.galley_pos.y) / LINE).max(0.0) as usize;
        for (index, row) in output.galley.rows.iter().enumerate().skip(first) {
            let row = row.rect().translate(output.galley_pos.to_vec2());
            if row.top() > gutter.bottom() {
                break;
            }
            let line = index + 1;
            let color = if line == self.line { t.text } else { t.text_3 };
            let middle = row.center().y;
            painter.text(
                pos2(gutter.right() - 12.0, middle),
                Align2::RIGHT_CENTER,
                line,
                FontId::monospace(11.5),
                color,
            );
            if self.shown.changed.contains(&line) {
                let corner = pos2(gutter.left(), middle - LINE / 2.0);
                let bar = Rect::from_min_size(corner, vec2(3.0, LINE));
                painter.rect_filled(bar, 0.0, t.good);
            }
        }
        if ui.rect_contains_pointer(gutter) {
            let wheel = ui.input(|input| input.smooth_scroll_delta().y);
            if wheel != 0.0 {
                let most = (scrolled.content_size.y - scrolled.inner_rect.height()).max(0.0);
                self.scroll = Some((scrolled.state.clamped_offset().y - wheel).clamp(0.0, most));
                ui.ctx().request_repaint();
            }
        }
    }

    /// Tab indents, Shift+Tab takes that back, Enter keeps the line's indent.
    fn keys(&mut self, ui: &Ui, id: Id) {
        let Some(mut state) = TextEdit::load_state(ui.ctx(), id) else {
            return;
        };
        let Some(range) = state.cursor.char_range() else {
            return;
        };
        let [from, to] = range.sorted_cursors().map(|cursor| cursor.index.0);
        let unit = self.shown.indent.clone();
        let (back, tab) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::SHIFT, Key::Tab),
                input.consume_key(Modifiers::NONE, Key::Tab),
            )
        });
        if back || (tab && from != to) {
            let (text, [from, to]) = shift_lines(&self.text, [from, to], &unit, back);
            self.text = text;
            let range = CCursorRange::two(CCursor::new(from), CCursor::new(to));
            state.cursor.set_char_range(Some(range));
            TextEdit::store_state(ui.ctx(), id, state);
        } else if tab {
            ui.input_mut(|input| input.events.push(Event::Text(unit)));
        } else if from == to {
            let next = next_line(&self.text, from, &unit);
            // A bare new line is what the widget does by itself.
            if next == "\n" {
                return;
            }
            ui.input_mut(|input| {
                for event in &mut input.events {
                    let enter = matches!(
                        event,
                        Event::Key { key: Key::Enter, pressed: true, modifiers, .. }
                            if modifiers.is_none()
                    );
                    if enter {
                        *event = Event::Text(next.clone());
                    }
                }
            });
        }
    }
}

/// How far down a line is, with a few above it to see where you are.
fn offset(line: usize) -> f32 {
    ((line as f32 - 4.0) * LINE).max(0.0)
}

/// The text with its colors, ready to lay out, one row per line.
fn colored(language: Language, text: &str, dark: bool) -> LayoutJob {
    let t = theme::tokens(dark);
    let mut job = LayoutJob {
        keep_trailing_whitespace: true,
        ..LayoutJob::default()
    };
    job.wrap.max_width = f32::INFINITY;
    let mut add = |part: &str, color: Color32| {
        let format = TextFormat {
            line_height: Some(LINE),
            ..TextFormat::simple(FontId::monospace(LETTERS), color)
        };
        job.append(part, 0.0, format);
    };
    let mut at = 0;
    for piece in language.pieces(text) {
        if at < piece.range.start {
            add(&text[at..piece.range.start], t.text);
        }
        at = piece.range.end;
        add(&text[piece.range], t.paint(piece.paint));
    }
    if at < text.len() || text.is_empty() {
        add(&text[at..], t.text);
    }
    job
}

/// `job` with its text replaced by `text`: what's typed gets the color of
/// what's before it, the rest keeps its own.
fn patched(job: &LayoutJob, text: &str) -> Option<LayoutJob> {
    let old = &job.text;
    let same = |pairs: &mut dyn Iterator<Item = (char, char)>| -> usize {
        pairs
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum()
    };
    let start = same(&mut old.chars().zip(text.chars()));
    let (rest, new) = (&old[start..], &text[start..]);
    let end = same(&mut rest.chars().rev().zip(new.chars().rev()));
    let (old_end, new_end) = (old.len() - end, text.len() - end);
    let place = |at: ByteIndex| match at.0 {
        at if at < start => ByteIndex(at),
        at if at >= old_end => ByteIndex(at - old_end + new_end),
        _ => ByteIndex(new_end),
    };
    let mut patched = LayoutJob {
        text: text.to_string(),
        sections: Vec::with_capacity(job.sections.len()),
        ..job.clone()
    };
    for section in &job.sections {
        let range = place(section.byte_range.start)..place(section.byte_range.end);
        if range.start < range.end {
            let mut section = section.clone();
            section.byte_range = range;
            patched.sections.push(section);
        }
    }
    // Nothing before it: the first piece takes what's typed at the top.
    patched.sections.first_mut()?.byte_range.start = ByteIndex(0);
    Some(patched)
}

/// The lines of `text` that aren't in `against`.
fn changed_lines(against: &str, text: &str) -> HashSet<usize> {
    if against == text || text.len().max(against.len()) > MAX_COLORED {
        return HashSet::new();
    }
    diff::hunks(against, text, 0)
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.kind == Kind::Added)
        .filter_map(|line| line.new)
        .collect()
}

/// What the file indents with: a tab, two spaces or four.
fn indent(text: &str) -> String {
    for line in text.lines() {
        let code = line.trim_start();
        // ` * ` in a block comment isn't an indent.
        if code.is_empty() || code.starts_with('*') || code.len() == line.len() {
            continue;
        }
        if line.starts_with('\t') {
            return "\t".to_string();
        }
        return if line.len() - code.len() == 2 {
            "  ".to_string()
        } else {
            "    ".to_string()
        };
    }
    "    ".to_string()
}

/// What Enter adds at letter `at`: a new line with the same indent, one step
/// deeper after an opening bracket (or Python's colon).
fn next_line(text: &str, at: usize, unit: &str) -> String {
    let before: String = text.chars().take(at).collect();
    let line = before.rsplit('\n').next().unwrap_or_default();
    let blank = line.len() - line.trim_start().len();
    let mut next = format!("\n{}", &line[..blank]);
    if line.trim_end().ends_with(['{', '(', '[', ':']) {
        next.push_str(unit);
    }
    next
}

/// The lines that letters `from..to` touch, one indent deeper (or less deep
/// if `back`), and where the selection ends up.
fn shift_lines(text: &str, [from, to]: [usize; 2], unit: &str, back: bool) -> (String, [usize; 2]) {
    let mut shifted = String::with_capacity(text.len() + 64);
    let (mut first, mut last) = (from, to);
    // Letters before this line, in the old text.
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.chars().count();
        let after = from >= end && (line.ends_with('\n') || from > end);
        // A selection that ends at a line's start doesn't include that line.
        let before = to < at || (to == at && from != to);
        if after || before {
            shifted.push_str(line);
        } else if back {
            let blank = line.len() - line.trim_start_matches(' ').len();
            let gone = if line.starts_with('\t') {
                1
            } else {
                blank.min(if unit == "\t" { 4 } else { unit.len() })
            };
            shifted.push_str(&line[gone..]);
            if at < from {
                first -= gone.min(from - at);
            }
            last -= gone.min(to - at);
        } else if line.trim().is_empty() {
            shifted.push_str(line);
        } else {
            shifted.push_str(unit);
            shifted.push_str(line);
            if at < from {
                first += unit.len();
            }
            last += unit.len();
        }
        at = end;
    }
    (shifted, [first, last])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn saving_keeps_line_ends_and_the_byte_order_mark() {
        let folder = project();
        let path = folder.path().join("a.txt");
        for (raw, typed, saved) in [
            ("one\r\ntwo\r\n", "one\n2\n3\n", "one\r\n2\r\n3\r\n"),
            ("\u{feff}one\n", "1\n", "\u{feff}1\n"),
            // Both kinds in one file: the rest of it stays as it was.
            ("one\r\ntwo\n", "one\r\n2\n", "one\r\n2\n"),
        ] {
            fs::write(&path, raw).unwrap();
            let mut document = Document::open(path.clone(), None).unwrap();
            assert!(!document.unsaved());
            document.text = typed.to_string();
            assert!(document.unsaved());
            assert_eq!(document.save(folder.path()).unwrap(), Saved::Yes);
            assert!(!document.unsaved());
            assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        }
    }

    #[test]
    fn a_file_changed_on_disk_is_not_overwritten() {
        let folder = project();
        let path = folder.path().join("a.txt");
        fs::write(&path, "one\n").unwrap();
        let mut document = Document::open(path.clone(), None).unwrap();
        document.text = "mine\n".to_string();
        fs::write(&path, "theirs\n").unwrap();
        assert_eq!(document.save(folder.path()).unwrap(), Saved::ChangedOnDisk);
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs\n");
        assert_eq!(document.text, "mine\n");

        // Only after you say so.
        document.keep_mine();
        assert!(document.unsaved());
        assert_eq!(document.save(folder.path()).unwrap(), Saved::Yes);
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine\n");

        // Deleted meanwhile: the same, and saving makes it again.
        document.text = "again\n".to_string();
        fs::remove_file(&path).unwrap();
        assert_eq!(document.save(folder.path()).unwrap(), Saved::ChangedOnDisk);
        assert!(!path.exists());
        assert_eq!(document.news, Some(News::Deleted));
        document.keep_mine();
        assert_eq!(document.save(folder.path()).unwrap(), Saved::Yes);
        assert_eq!(fs::read_to_string(&path).unwrap(), "again\n");
    }

    #[test]
    fn a_look_at_the_disk_takes_only_what_costs_you_nothing() {
        let folder = project();
        let path = folder.path().join("a.txt");
        fs::write(&path, "one\n").unwrap();
        let mut document = Document::open(path, None).unwrap();
        // No edits of yours: it follows the file.
        assert!(document.look(Some("two\r\n".into())));
        assert_eq!(document.text, "two\n");
        // Yours stay, until you pick one.
        document.text = "mine\n".to_string();
        assert!(document.look(Some("three\n".into())));
        assert_eq!(document.text, "mine\n");
        assert_eq!(document.news, Some(News::Changed("three\n".into())));
        document.take_theirs();
        assert_eq!(document.text, "three\n");
        assert!(!document.unsaved());
        // Gone: the tab closes, but not over your edits.
        document.text = "mine\n".to_string();
        assert!(document.look(None));
        assert_eq!(document.news, Some(News::Deleted));
        // Back as it was: no more news.
        assert!(document.look(Some("three\n".into())));
        assert_eq!(document.news, None);
        document.revert();
        assert!(!document.look(None));
    }

    #[test]
    fn a_new_file_starts_from_a_template() {
        let folder = project();
        let path = folder.path().join("deep/er/SKILL.md");
        assert!(Document::open(path.clone(), None).is_err());
        let mut document = Document::open(path.clone(), Some("# Start\n")).unwrap();
        assert!(document.new_file() && !document.unsaved());
        assert_eq!(document.save(folder.path()).unwrap(), Saved::Yes);
        assert!(!document.new_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# Start\n");
    }

    #[test]
    fn only_files_inside_the_project_are_written() {
        let (folder, other) = (project(), project());
        let path = other.path().join("a.txt");
        let mut document = Document::open(path.clone(), Some("x")).unwrap();
        assert!(document.save(folder.path()).is_err());
        assert!(!path.exists());
        fs::write(&path, [0xff, 0x00]).unwrap();
        assert!(Document::open(path, None).is_err(), "not a text");
    }

    #[test]
    fn enter_keeps_the_indent() {
        assert_eq!(next_line("fn a() {", 8, "    "), "\n    ");
        assert_eq!(next_line("  x;", 4, "  "), "\n  ");
        assert_eq!(next_line("\tif é {", 7, "\t"), "\n\t\t");
        assert_eq!(next_line("x", 1, "    "), "\n");
        // In the middle of the indent: no more than what's before the cursor.
        assert_eq!(next_line("    x", 2, "    "), "\n  ");
        assert_eq!(indent("a\n  b\n"), "  ");
        assert_eq!(indent("/*\n * a\n */\n\tb\n"), "\t");
        assert_eq!(indent("a\n"), "    ");
    }

    #[test]
    fn tab_moves_the_selected_lines() {
        let text = "é\nb\n\n  c\nd";
        // From after "é" to after "c".
        let (deeper, range) = shift_lines(text, [1, 8], "    ", false);
        assert_eq!(deeper, "    é\n    b\n\n      c\nd");
        assert_eq!(range, [5, 20]);
        let (back, range) = shift_lines(&deeper, range, "    ", true);
        assert_eq!(back, text);
        assert_eq!(range, [1, 8]);
        // Two spaces where four would go: only what's there.
        let (back, _) = shift_lines(text, [6, 6], "    ", true);
        assert_eq!(back, "é\nb\n\nc\nd");
        // The last line, with nothing selected.
        let (back, range) = shift_lines("a\n    b", [7, 7], "    ", true);
        assert_eq!((back.as_str(), range), ("a\nb", [3, 3]));
        // Whole lines: the one after them stays.
        let (deeper, _) = shift_lines("a\nb\nc\n", [0, 4], "  ", false);
        assert_eq!(deeper, "  a\n  b\nc\n");
    }

    /// Patched colors always cover the text, piece after piece: egui would
    /// panic, or leave out what isn't covered.
    #[test]
    fn typing_keeps_the_colors_in_place() {
        let rust = Language::of(Path::new("a.rs"));
        let text = "fn é() {\n    let a = \"ü\"; // x\n}\n";
        let before = colored(rust, text, true);
        for (at, len) in text.char_indices().map(|(at, c)| (at, c.len_utf8())) {
            for new in ["", "é", "a\nb", "\"", "é\n"] {
                // Typed before this letter, and in its place.
                for end in [at, at + len] {
                    let edited = format!("{}{new}{}", &text[..at], &text[end..]);
                    let job = patched(&before, &edited).unwrap();
                    assert_eq!(job.text, edited);
                    let mut covered = 0;
                    for section in &job.sections {
                        assert_eq!(section.byte_range.start.0, covered);
                        covered = section.byte_range.end.0;
                        assert!(edited.is_char_boundary(covered));
                    }
                    assert_eq!(covered, edited.len());
                }
            }
        }
        assert!(patched(&before, "").is_none());
    }

    #[test]
    fn changed_lines_are_the_new_ones() {
        let found = changed_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(found, HashSet::from([2, 4]));
        assert!(changed_lines("a\r\n", "a\n").is_empty());
    }
}
