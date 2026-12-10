//! The file tree: folders that open in place, with a mark on what changed and
//! faint names for what git ignores.
//!
//! Reading folders happens in the background ([`look`]): a slow disk then
//! makes the tree a moment late, but never freezes the window.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anvil_sandbox::ChangeKind;
use eframe::egui::{self, Align, Color32, Label, Layout, RichText, ScrollArea, Stroke, Ui, pos2};

use crate::code::{Language, Paint};
use crate::theme;
use crate::widgets::{self, Icon};

/// The height of a row, and how far each folder moves its contents in.
pub const ROW: f32 = 26.0;
const STEP: f32 = 14.0;

/// Something in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    /// git ignores it: build output, dependencies, secrets.
    pub ignored: bool,
}

/// What's in `folder`: folders first, then by name. Links and `.git` are left
/// out.
pub fn look(folder: &Path) -> std::io::Result<Vec<Entry>> {
    // ripgrep's walker knows every `.gitignore` above and in the folder: what
    // it doesn't list is ignored.
    let shown: HashSet<_> = ignore::WalkBuilder::new(folder)
        .hidden(false)
        .ignore(false)
        .max_depth(Some(1))
        .build()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_os_string())
        .collect();
    let mut entries: Vec<Entry> = std::fs::read_dir(folder)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let name = entry.file_name();
            if name == ".git" || !(kind.is_dir() || kind.is_file()) {
                return None;
            }
            Some(Entry {
                ignored: !shown.contains(&name),
                name: name.to_string_lossy().into_owned(),
                folder: kind.is_dir(),
            })
        })
        .collect();
    entries.sort_by_key(|entry| (!entry.folder, entry.name.to_lowercase()));
    Ok(entries)
}

/// Every file in the project that git doesn't ignore, with `/` between
/// folders, for Go to file.
pub fn all_files(root: &Path, max: usize) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path().strip_prefix(root).ok()?;
            Some(path.to_string_lossy().replace('\\', "/"))
        })
        .take(max)
        .collect()
}

/// The folders you opened, and what was last found in them.
#[derive(Debug, Default)]
pub struct Tree {
    pub open: BTreeSet<PathBuf>,
    pub folders: HashMap<PathBuf, Vec<Entry>>,
}

/// A row as it's drawn.
#[derive(Debug, Clone, Default)]
pub struct Row {
    pub path: PathBuf,
    /// The file's name, or its path in a flat list.
    pub name: String,
    pub depth: usize,
    /// None: a file. Some: a folder, open or closed.
    pub folder: Option<bool>,
    pub change: Option<ChangeKind>,
    /// Something in this folder changed.
    pub dot: bool,
    /// Ignored by git, or not there yet.
    pub faint: bool,
    /// Said under the pointer, instead of the path.
    pub help: Option<String>,
}

impl Tree {
    /// Opens or closes a folder.
    pub fn toggle(&mut self, folder: &Path) {
        if !self.open.remove(folder) {
            self.open.insert(folder.to_path_buf());
        }
    }

    /// Opens every folder on the way to a file.
    pub fn reveal(&mut self, root: &Path, file: &Path) {
        for folder in file.ancestors().skip(1) {
            if folder == root || !folder.starts_with(root) {
                break;
            }
            self.open.insert(folder.to_path_buf());
        }
    }

    /// The folders to read: the root and every open one you can see.
    pub fn visible(&self, root: &Path) -> Vec<PathBuf> {
        let mut folders = vec![root.to_path_buf()];
        folders.extend(
            self.open
                .iter()
                .filter(|folder| {
                    folder
                        .ancestors()
                        .skip(1)
                        .take_while(|above| *above != root)
                        .all(|above| self.open.contains(above))
                })
                .cloned(),
        );
        folders
    }

    /// The tree as rows, top to bottom. `changes`: what changed, by path.
    pub fn rows(&self, root: &Path, changes: &HashMap<PathBuf, ChangeKind>) -> Vec<Row> {
        let dots: HashSet<&Path> = changes
            .keys()
            .flat_map(|path| path.ancestors().skip(1))
            .collect();
        let mut rows = Vec::new();
        self.add(root, 0, false, changes, &dots, &mut rows);
        rows
    }

    fn add(
        &self,
        folder: &Path,
        depth: usize,
        faint: bool,
        changes: &HashMap<PathBuf, ChangeKind>,
        dots: &HashSet<&Path>,
        rows: &mut Vec<Row>,
    ) {
        for entry in self.folders.get(folder).into_iter().flatten() {
            let path = folder.join(&entry.name);
            let open = entry.folder.then(|| self.open.contains(&path));
            // Inside an ignored folder, everything is.
            let faint = faint || entry.ignored;
            rows.push(Row {
                name: entry.name.clone(),
                depth,
                folder: open,
                change: changes.get(&path).copied(),
                dot: entry.folder && dots.contains(path.as_path()),
                faint,
                help: None,
                path: path.clone(),
            });
            if open == Some(true) {
                self.add(&path, depth + 1, faint, changes, dots, rows);
            }
        }
    }
}

/// Draws the rows. Returns the one you clicked.
pub fn show(ui: &mut Ui, salt: &str, rows: &[Row], current: Option<&Path>) -> Option<usize> {
    let mut clicked = None;
    // Without folders, nothing needs room for their arrows.
    let flat = rows.iter().all(|row| row.folder.is_none());
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical()
        .id_salt(salt)
        .auto_shrink([false, false])
        .show_rows(ui, ROW, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for index in range {
                let row = &rows[index];
                let selected = row.folder.is_none() && current == Some(row.path.as_path());
                if draw(ui, row, selected, flat) {
                    clicked = Some(index);
                }
            }
        });
    clicked
}

fn draw(ui: &mut Ui, row: &Row, selected: bool, flat: bool) -> bool {
    let t = theme::of(ui);
    let fade = |color: Color32| {
        if row.faint {
            color.gamma_multiply(0.55)
        } else {
            color
        }
    };
    let (response, ()) = widgets::row(ui, selected, ROW, &row.name, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        // A thin line under each open folder, to see what's inside what.
        let rect = ui.max_rect();
        for level in 0..row.depth {
            let x = rect.left() + 4.5 + level as f32 * STEP;
            ui.painter().line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.0, t.border),
            );
        }
        ui.add_space(row.depth as f32 * STEP);
        match row.folder {
            Some(open) => {
                let (chevron, folder) = if open {
                    (Icon::ChevronDown, Icon::FolderOpen)
                } else {
                    (Icon::ChevronRight, Icon::Folder)
                };
                widgets::icon(ui, chevron, 9.0, fade(t.text_3));
                widgets::icon(ui, folder, 14.0, fade(t.text_2));
            }
            None => {
                if !flat {
                    ui.add_space(9.0 + 6.0);
                }
                widgets::icon(ui, Icon::File, 14.0, fade(file_color(ui, &row.path)));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(kind) = row.change {
                let (letter, color, word) = widgets::change(&t, kind);
                ui.label(theme::semibold(letter).size(11.0).color(color))
                    .on_hover_text(word);
            } else if row.dot {
                widgets::icon(ui, Icon::Bullet, 12.0, t.warn);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let color = if selected { t.text } else { t.text_2 };
                if row.name.contains('/') {
                    let mut name = widgets::path_text(ui, &row.name, 13.0);
                    // As bright as a name without folders in front.
                    if let Some(last) = name.sections.last_mut() {
                        last.format.color = color;
                    }
                    for part in &mut name.sections {
                        part.format.color = fade(part.format.color);
                    }
                    ui.add(Label::new(name).truncate());
                } else {
                    let name = RichText::new(&row.name).size(13.0).color(fade(color));
                    ui.add(Label::new(name).truncate());
                }
            });
        });
    });
    response.widget_info(|| {
        let role = egui::Role::TreeItem;
        egui::WidgetInfo::selected(role, true, selected, &row.name)
    });
    let help = match &row.help {
        Some(help) => help.clone(),
        None if row.faint => format!("{}\nIgnored by git", row.path.display()),
        None => row.path.display().to_string(),
    };
    response.on_hover_text(help).clicked()
}

/// A hint of color on the file icons: code, documents, the rest.
fn file_color(ui: &Ui, path: &Path) -> Color32 {
    let t = theme::of(ui);
    match Language::of(path) {
        Language::Parsed(_) => t.paint(Paint::Number),
        Language::Markdown => t.paint(Paint::Type),
        Language::Json | Language::Scanned(..) => t.paint(Paint::Function),
        Language::Plain => t.text_3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| {
                let mut name = format!("{}{}", "  ".repeat(row.depth), row.name);
                if row.faint {
                    name.push_str(" (ignored)");
                }
                if row.dot {
                    name.push_str(" *");
                }
                if let Some(kind) = row.change {
                    name.push_str(&format!(" {kind:?}"));
                }
                name
            })
            .collect()
    }

    #[test]
    fn folders_open_in_place() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        // The walker only reads `.gitignore` inside a repository.
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join(".gitignore"), "/target\n*.log\n").unwrap();
        for file in ["src/lib.rs", "src/deep/a.rs", "src/b.log", "Readme.md"] {
            std::fs::write(root.join(file), "").unwrap();
        }

        let mut tree = Tree::default();
        let read = |tree: &mut Tree| {
            for folder in tree.visible(root) {
                let entries = look(&folder).unwrap();
                tree.folders.insert(folder, entries);
            }
        };
        read(&mut tree);
        let changes = HashMap::from([(root.join("src/lib.rs"), ChangeKind::Modified)]);
        assert_eq!(
            names(&tree.rows(root, &changes)),
            ["src *", "target (ignored)", ".gitignore", "Readme.md"]
        );

        tree.toggle(&root.join("src"));
        tree.toggle(&root.join("target"));
        read(&mut tree);
        assert_eq!(
            names(&tree.rows(root, &changes)),
            [
                "src *",
                "  deep",
                "  b.log (ignored)",
                "  lib.rs Modified",
                "target (ignored)",
                "  debug (ignored)",
                ".gitignore",
                "Readme.md"
            ]
        );
        // Closed folders aren't read, nor what's open inside them.
        tree.reveal(root, &root.join("src/deep/a.rs"));
        assert!(tree.visible(root).contains(&root.join("src/deep")));
        tree.toggle(&root.join("src"));
        assert!(!tree.visible(root).contains(&root.join("src/deep")));

        let mut all = all_files(root, 100);
        all.sort();
        assert_eq!(
            all,
            [".gitignore", "Readme.md", "src/deep/a.rs", "src/lib.rs"]
        );
    }
}
