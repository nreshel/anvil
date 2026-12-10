//! The side panel: Changes, Files, Terminal and Setup, one tab each. It
//! follows the selected chat. File browsing uses its worktree.
//! Project instructions are edited in the real project and read on the next turn.
use super::App;
use crate::changes::Request;
use crate::terminal::Terminal;
use crate::theme;
use crate::thread::Item;
use crate::widgets::{self, Icon};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Align, Frame, Label, Layout, Margin, RichText, ScrollArea, Ui};
use std::fs;
use std::path::{Path, PathBuf};

/// The side panel's tabs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    Changes,
    Files,
    Terminal,
    Setup,
}

impl Panel {
    pub const ALL: [Panel; 4] = [Panel::Changes, Panel::Files, Panel::Terminal, Panel::Setup];

    fn name(self) -> &'static str {
        match self {
            Panel::Changes => "Changes",
            Panel::Files => "Files",
            Panel::Terminal => "Terminal",
            Panel::Setup => "Setup",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Panel::Changes => Icon::Check,
            Panel::Files => Icon::FolderOpen,
            Panel::Terminal => Icon::Terminal,
            Panel::Setup => Icon::Sliders,
        }
    }

    fn help(self) -> &'static str {
        match self {
            Panel::Changes => "What this chat changed, to review and apply",
            Panel::Files => "The project's files",
            Panel::Terminal => "A shell, and the commands Anvil ran",
            Panel::Setup => "Instructions, skills, rules and hooks",
        }
    }
}

/// A panel narrower than this shows only icons for the tabs you're not on.
const TIGHT: f32 = 470.0;

#[derive(Default)]
pub(super) struct Workspace {
    pub panel: Panel,
    /// The panel is open on the New chat screen.
    pub on_new_chat: bool,
    dir: PathBuf,
    entries: Vec<(String, bool)>,
    loaded: Option<PathBuf>,
    preview: Option<Preview>,
    pub terminal: Option<Terminal>,
    commands: bool,
    skill: String,
    message: Option<String>,
}

struct Preview {
    path: PathBuf,
    text: String,
    original: Option<String>,
    editable: bool,
}

impl Preview {
    fn read(path: PathBuf, template: Option<&str>) -> Result<Self> {
        let original = match fs::metadata(&path) {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && meta.len() <= 2_000_000,
                    "Preview supports files up to 2 MB."
                );
                let content =
                    fs::read_to_string(&path).context("Choose a UTF-8 text file to preview.")?;
                ensure!(
                    !content.contains('\0'),
                    "Binary file. Choose a text file to preview."
                );
                Some(content)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && template.is_some() => None,
            Err(e) => return Err(e.into()),
        };
        let text = original
            .clone()
            .unwrap_or_else(|| template.unwrap_or_default().to_string());
        Ok(Self {
            path,
            text,
            original,
            editable: template.is_some(),
        })
    }

    fn save(&mut self, project: &Path) -> Result<()> {
        let parent = self.path.parent().context("Missing folder")?;
        let root = project.canonicalize()?;
        let ancestor = parent
            .ancestors()
            .find(|p| p.exists())
            .context("Missing project")?;
        ensure!(
            ancestor.canonicalize()?.starts_with(&root),
            "Choose a path inside this project."
        );
        ensure!(!self.path.is_symlink(), "Choose a regular file.");
        if let Some(original) = &self.original {
            ensure!(
                fs::read_to_string(&self.path)? == *original,
                "File changed externally. Reopen before saving."
            );
        } else {
            ensure!(
                !self.path.exists(),
                "File already exists. Reopen before saving."
            );
        }
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut file, self.text.as_bytes())?;
        if self.original.is_none() {
            file.persist_noclobber(&self.path)?;
        } else {
            file.persist(&self.path)?;
        }
        self.original = Some(self.text.clone());
        Ok(())
    }
}

impl Workspace {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn follow_chat(&mut self) {
        self.dir.clear();
        self.loaded = None;
        self.preview = None;
        self.message = None;
    }

    fn preview(&mut self, path: PathBuf, template: Option<&str>) {
        match Preview::read(path, template) {
            Ok(preview) => {
                self.preview = Some(preview);
                self.message = None;
            }
            Err(error) => self.message = Some(format!("{error:#}")),
        }
    }

    fn files(&mut self, ui: &mut Ui, root: &Path) -> Option<PathBuf> {
        let folder = root.join(&self.dir);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.dir.as_os_str().is_empty(), egui::Button::new("Up"))
                .clicked()
            {
                self.dir.pop();
            }
            if widgets::icon_button(ui, Icon::Reload, "Refresh files").clicked() {
                self.loaded = None;
            }
            ui.add(egui::Label::new(folder.display().to_string()).truncate())
                .on_hover_text(folder.display().to_string());
        });
        if self.loaded.as_ref() != Some(&folder) {
            self.entries.clear();
            self.loaded = Some(folder.clone());
            match fs::read_dir(&folder) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name == ".git" {
                            continue;
                        }
                        if let Ok(kind) = entry.file_type()
                            && (kind.is_dir() || kind.is_file())
                        {
                            self.entries.push((name, kind.is_dir()));
                        }
                    }
                    self.entries
                        .sort_by_key(|(name, dir)| (!*dir, name.to_lowercase()));
                }
                Err(error) => self.message = Some(error.to_string()),
            }
        }
        let mut open = None;
        ScrollArea::vertical().id_salt("folder").show_rows(
            ui,
            26.0,
            self.entries.len(),
            |ui, range| {
                for (name, dir) in &self.entries[range] {
                    let icon = if *dir { Icon::Folder } else { Icon::File };
                    let item = egui::Button::new((widgets::atom(icon, 15.0), name.as_str()))
                        .frame(false)
                        .truncate();
                    if ui
                        .add_sized([ui.available_width(), 26.0], item)
                        .on_hover_text(name)
                        .clicked()
                    {
                        if *dir {
                            self.dir.push(name);
                        } else {
                            open = Some(folder.join(name));
                        }
                    }
                }
            },
        );
        open
    }

    fn setup(&mut self, ui: &mut Ui, project: &Path) {
        ui.label("Open or create project instructions. Changes take effect on the next message.");
        ui.add_space(8.0);
        for (path, template) in [
            ("AGENTS.md", "# Project instructions\n\n"),
            (
                ".codex/rules/default.rules",
                "# Example: ask before pushing\nprefix_rule(pattern = [\"git\", \"push\"], decision = \"prompt\")\n",
            ),
            (
                ".codex/hooks.json",
                "{\n  \"hooks\": {\n    \"PreToolUse\": [],\n    \"PostToolUse\": []\n  }\n}\n",
            ),
            (
                ".codex/config.toml",
                "# Anvil reads [hooks] and project instructions.\n",
            ),
        ] {
            if ui.button(path).clicked() {
                self.preview(project.join(path), Some(template));
            }
        }
        ui.add_space(12.0);
        widgets::section(ui, "Skills");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.skill)
                    .desired_width((ui.available_width() - 90.0).max(50.0))
                    .hint_text("skill-name"),
            );
            if ui.button("Add skill").clicked() {
                let name = self.skill.trim();
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                {
                    let template = format!(
                        "---\nname: {name}\ndescription: Describe when to use this skill.\n---\n\n"
                    );
                    self.preview(
                        project.join(".agents/skills").join(name).join("SKILL.md"),
                        Some(&template),
                    );
                } else {
                    self.message = Some("Use letters, numbers, hyphens or underscores.".into());
                }
            }
        });
        ui.label("Use $skill-name in a message to load its instructions.");
        ScrollArea::vertical().show(ui, |ui| {
            for path in anvil_agent::project_files(project) {
                let label = path
                    .strip_prefix(project)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                if ui
                    .add(egui::Button::new(&label).truncate())
                    .on_hover_text(&label)
                    .clicked()
                {
                    self.preview(path, Some(""));
                }
            }
        });
    }
}

impl App {
    pub(super) fn add_files(&mut self, files: Vec<PathBuf>) {
        for path in files {
            if path.is_file() && !self.attachments.contains(&path) {
                self.attachments.push(path);
            }
        }
        self.focus_composer = true;
    }

    pub(super) fn accept_drops(&mut self, ctx: &egui::Context) {
        let files: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_owned())
                .collect()
        });
        if !files.is_empty() {
            self.add_files(files);
        }
    }

    /// Opens or closes the side panel, on the tab it was on.
    pub(super) fn toggle_panel(&mut self) {
        let show = !*self.panel_shown();
        *self.panel_shown() = show;
        // A new chat has no changes: its files say more.
        if show && self.current.is_none() && self.workspace.panel == Panel::Changes {
            self.workspace.panel = Panel::Files;
        }
    }

    /// Opens the side panel on `panel`.
    pub(super) fn show_panel(&mut self, panel: Panel) {
        *self.panel_shown() = true;
        if self.workspace.panel != panel {
            self.workspace.panel = panel;
            self.workspace.message = None;
            self.workspace.preview = None;
        }
    }

    /// The strip at the top of the side panel: its tabs, and the button that
    /// closes it.
    fn panel_tabs(&mut self, ui: &mut Ui) {
        let t = theme::of(ui);
        let tight = ui.available_width() < TIGHT;
        let on = self.workspace.panel;
        let task = self.current.and_then(|index| self.tasks.get(index));
        let waiting = task
            .filter(|task| task.to_review())
            .map_or(0, |task| task.review.files.len());
        let busy = task.is_some_and(|task| task.review.busy());
        let reviewing = on == Panel::Changes
            && task.is_some_and(|task| !task.settled && (task.sandbox.is_some() || task.demo));
        let mut chosen = None;
        let (mut hide, mut reload) = (false, false);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            hide = widgets::icon_button(ui, Icon::ChevronsRight, "Hide the side panel").clicked();
            if reviewing && busy {
                ui.add_space(7.0);
                ui.add(egui::Spinner::new().size(15.0).color(t.accent));
                ui.add_space(8.0);
            } else if reviewing {
                reload = widgets::icon_button(ui, Icon::Reload, "Reload the changes").clicked();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                for panel in Panel::ALL {
                    let count = if panel == Panel::Changes { waiting } else { 0 };
                    let words = !tight || panel == on;
                    if widgets::tab(ui, panel.icon(), panel.name(), words, count, panel == on)
                        .on_hover_text(panel.help())
                        .clicked()
                    {
                        chosen = Some(panel);
                    }
                }
            });
        });
        if let Some(panel) = chosen {
            self.show_panel(panel);
        }
        if hide {
            *self.panel_shown() = false;
        }
        if reload {
            self.review(Request::Reload);
        }
    }

    pub(super) fn workspace_panel(&mut self, ui: &mut Ui) {
        egui::Panel::top("panel-tabs")
            .exact_size(54.0)
            .frame(Frame::new().inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| self.panel_tabs(ui));
        let panel = self.workspace.panel;
        let Some(project) = self.prefs.project.clone() else {
            hint(
                ui,
                Icon::FolderOpen,
                "No project",
                "Open a folder on the left first.",
            );
            return;
        };
        let task = self.current.and_then(|i| self.tasks.get(i));
        if panel == Panel::Changes
            && let Some(task) = task
            && (task.sandbox.is_some()
                || task.demo
                || task.settled
                || task.thread.changed.is_empty())
        {
            self.changes(ui);
            return;
        }
        let root = task
            .and_then(|t| t.sandbox.as_ref())
            .map_or_else(|| project.clone(), |s| s.project());
        Frame::new().inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let w = &mut self.workspace;
            if let Some(error) = &w.message {
                ui.colored_label(theme::of(ui).bad, error);
            }
            if let Some(file) = &mut w.preview {
                let mut back = false;
                ui.horizontal(|ui| {
                    back = ui.button("Back").clicked();
                    if file.editable && ui.button("Save").clicked() {
                        w.message = file.save(&project).err().map(|e| e.to_string());
                        if w.message.is_none() {
                            back = true;
                            w.loaded = None;
                        }
                    }
                    if !file.editable
                        && ui.button("Attach").clicked()
                        && !self.attachments.contains(&file.path)
                    {
                        self.attachments.push(file.path.clone());
                    }
                    ui.add(
                        egui::Label::new(
                            file.path.file_name().unwrap_or_default().to_string_lossy(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(file.path.display().to_string());
                });
                ScrollArea::both().id_salt(&file.path).show(ui, |ui| {
                    if file.editable {
                        ui.add(
                            egui::TextEdit::multiline(&mut file.text)
                                .code_editor()
                                .desired_rows(22)
                                .desired_width(ui.available_width()),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(RichText::new(&file.text).monospace().size(12.0))
                                .extend()
                                .selectable(true),
                        );
                    }
                });
                if back {
                    w.preview = None;
                    w.message = None;
                }
                return;
            }
            match panel {
                Panel::Setup => w.setup(ui, &project),
                Panel::Files => {
                    if let Some(path) = w.files(ui, &root) {
                        w.preview(path, None);
                    }
                }
                Panel::Terminal => {
                    ui.horizontal(|ui| {
                        let views = [
                            (false, "Shell", ""),
                            (true, "Agent commands", "What Anvil ran in this chat"),
                        ];
                        widgets::segmented(ui, &mut w.commands, &views);
                        if w.commands {
                            return;
                        }
                        let Some(term) = &w.terminal else {
                            return;
                        };
                        let (mut add, mut end) = (false, false);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            end = ui.button("End").on_hover_text("Close this shell").clicked();
                            let words = (widgets::atom(Icon::Plus, 13.0), "Add output to chat");
                            add = ui.button(words).clicked();
                        });
                        if add {
                            self.composer.push_str(&format!(
                                "
Terminal output:
{}
",
                                term.contents()
                            ));
                            self.focus_composer = true;
                        }
                        if end {
                            w.terminal = None;
                        }
                    });
                    ui.add_space(4.0);
                    if w.commands {
                        ScrollArea::vertical()
                            .id_salt("agent-commands")
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                let mut empty = true;
                                for item in task.into_iter().flat_map(|task| &task.thread.items) {
                                    match item {
                                        Item::Card(card) if card.tool == "run_command" => {
                                            ui.monospace(&card.title);
                                            ui.monospace(&card.detail);
                                        }
                                        Item::Check { summary, .. } => {
                                            ui.monospace(summary);
                                        }
                                        _ => continue,
                                    }
                                    empty = false;
                                    ui.separator();
                                }
                                if empty {
                                    ui.weak(
                                        "Commands the agent runs in this chat will appear here.",
                                    );
                                }
                            });
                        return;
                    }
                    if let Some(term) = &mut w.terminal {
                        if term.root != root {
                            ui.label(
                                "This shell started in another folder. End it to start one here.",
                            );
                        }
                        term.show(ui);
                    } else {
                        let folder = root.display().to_string();
                        hint(ui, Icon::Terminal, "No shell open", &folder);
                        ui.add_space(12.0);
                        let start =
                            ui.vertical_centered(|ui| ui.button("Start terminal").clicked());
                        if start.inner {
                            match Terminal::open(&root, ui.ctx().clone()) {
                                Ok(term) => {
                                    w.terminal = Some(term);
                                    w.message = None;
                                }
                                Err(e) => w.message = Some(e.to_string()),
                            }
                        }
                    }
                }
                Panel::Changes => {
                    if let Some(task) = task {
                        ui.weak("Edits made directly in your project");
                        ScrollArea::vertical().show(ui, |ui| {
                            for (index, item) in task.thread.items.iter().enumerate().rev() {
                                if let Item::Card(card) = item
                                    && card.tool == "edit"
                                    && card.state == crate::thread::CardState::Ok
                                {
                                    ui.push_id(index, |ui| {
                                        ui.collapsing(&card.title, |ui| {
                                            ui.monospace(&card.detail);
                                        });
                                    });
                                }
                            }
                        });
                    } else {
                        hint(
                            ui,
                            Panel::Changes.icon(),
                            "No chat open",
                            "What a chat changes shows up here, to review and apply.",
                        );
                    }
                }
            }
        });
    }

    pub(super) fn restore_dialog(&mut self, ctx: &egui::Context) {
        let Some((chat, index, edit)) = self.restore else {
            return;
        };
        let task = &mut self.tasks[chat];
        let Some(Item::User(text)) = task.thread.items.get(index) else {
            self.restore = None;
            return;
        };
        let message = text.clone();
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("rewind")).show(ctx, |ui| {
            ui.set_max_width(400.0);
            ui.heading(if edit { "Edit this message?" } else { "Restore this point?" });
            ui.label("This removes the selected message and all later turns from this chat.");
            if task.sandbox.is_some() {
                ui.label("Pending sandbox edits will return to the state before this message.");
            } else {
                ui.label("Only the conversation will rewind. Direct or applied project edits stay in place.");
            }
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                confirm = ui.button(if edit { "Restore and edit" } else { "Restore chat" }).clicked();
            });
        });
        if cancel || modal.should_close() {
            self.restore = None;
        }
        if confirm {
            let files = task
                .turns
                .iter()
                .find(|t| t.index == index)
                .map(|t| t.files.clone())
                .unwrap_or_default();
            self.restore = None;
            match task.rewind(index) {
                Ok(()) => {
                    self.composer = if edit { message } else { String::new() };
                    self.attachments = if edit { files } else { Vec::new() };
                    self.focus_composer = true;
                    self.workspace.follow_chat();
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }
}

/// What an empty tab says: an icon, what's missing, what to do.
pub(super) fn hint(ui: &mut Ui, icon: Icon, title: &str, text: &str) {
    let t = theme::of(ui);
    ui.add_space(ui.available_height() * 0.28);
    ui.vertical_centered(|ui| {
        widgets::icon(ui, icon, 28.0, t.border_strong);
        ui.add_space(10.0);
        ui.label(theme::semibold(title).size(14.0).color(t.text_2));
        ui.add_space(2.0);
        ui.set_max_width(270.0);
        ui.add(Label::new(RichText::new(text).size(13.0).color(t.text_3)).wrap());
    });
}
