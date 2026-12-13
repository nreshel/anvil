//! The command palette (Ctrl+K): every action by name, filtered as you type.

use crate::widgets::Icon;

/// Everything the palette can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTask,
    DeleteChat,
    Stop,
    TogglePanel,
    ShowChanges,
    ShowFiles,
    ShowTerminal,
    ShowSetup,
    GoToFile,
    SaveFile,
    Apply,
    Discard,
    UndoApply,
    LoadModel,
    CloseModel,
    Plugins,
    Settings,
    ToggleTheme,
    ToggleDeveloper,
    ModeAsk,
    ModeAgent,
    ModeAuto,
}

pub const COMMANDS: &[(Command, &str)] = &[
    (Command::NewTask, "New chat"),
    (Command::DeleteChat, "Delete this chat"),
    (Command::Stop, "Stop the agent"),
    (Command::TogglePanel, "Show or hide the side panel"),
    (Command::ShowChanges, "Show the changes"),
    (Command::ShowFiles, "Show the files"),
    (Command::ShowTerminal, "Show the terminal"),
    (
        Command::ShowSetup,
        "Show the setup (instructions, skills, rules, hooks)",
    ),
    (Command::GoToFile, "Go to a file"),
    (Command::SaveFile, "Save the open file"),
    (Command::Apply, "Apply the changes to my project"),
    (Command::Discard, "Discard the sandbox"),
    (Command::UndoApply, "Undo the last apply"),
    (Command::LoadModel, "Load the model now"),
    (Command::CloseModel, "Close the open model (frees the GPU)"),
    (Command::ModeAsk, "Mode: Ask (read-only)"),
    (
        Command::ModeAgent,
        "Mode: Agent (edits; asks before commands)",
    ),
    (Command::ModeAuto, "Mode: Auto (allowed commands run too)"),
    (Command::Plugins, "Manage plugins"),
    (Command::Settings, "Settings"),
    (Command::ToggleTheme, "Switch between dark and light"),
    (
        Command::ToggleDeveloper,
        "Switch between Everyday and Developer mode",
    ),
];

impl Command {
    /// The heading it's under in the palette.
    pub fn group(self) -> &'static str {
        use Command::*;
        match self {
            NewTask | DeleteChat | Stop => "Task",
            TogglePanel | ShowChanges | ShowFiles | ShowTerminal | ShowSetup => "Side panel",
            GoToFile | SaveFile => "Files",
            Apply | Discard | UndoApply => "Changes",
            LoadModel | CloseModel => "Model",
            ModeAsk | ModeAgent | ModeAuto => "Mode",
            Plugins | Settings | ToggleTheme | ToggleDeveloper => "Window",
        }
    }

    pub fn icon(self) -> Icon {
        use Command::*;
        match self {
            NewTask => Icon::Plus,
            Stop | CloseModel => Icon::Stop,
            TogglePanel => Icon::Panel,
            ShowChanges | Apply => Icon::Check,
            ShowFiles => Icon::FolderOpen,
            GoToFile => Icon::Search,
            SaveFile => Icon::File,
            ShowTerminal => Icon::Terminal,
            ShowSetup => Icon::Sliders,
            Discard | DeleteChat => Icon::Trash,
            UndoApply => Icon::Undo,
            LoadModel => Icon::Server,
            ModeAsk => Icon::Search,
            ModeAgent => Icon::Pencil,
            ModeAuto => Icon::Terminal,
            Plugins => Icon::Plug,
            Settings => Icon::Gear,
            ToggleTheme => Icon::Sun,
            ToggleDeveloper => Icon::Terminal,
        }
    }

    /// Only there in Developer mode: the side panel, files, the changes and
    /// the coding modes.
    pub fn for_developers(self) -> bool {
        use Command::*;
        matches!(
            self,
            TogglePanel
                | ShowChanges
                | ShowFiles
                | ShowTerminal
                | ShowSetup
                | GoToFile
                | SaveFile
                | Apply
                | Discard
                | UndoApply
                | ModeAsk
                | ModeAgent
                | ModeAuto
        )
    }

    /// The keys that do the same, without the palette.
    pub fn shortcut(self) -> Option<String> {
        let letter = match self {
            Command::NewTask => 'N',
            Command::TogglePanel => 'B',
            Command::GoToFile => 'P',
            Command::SaveFile => 'S',
            Command::Stop => return Some("Esc".into()),
            _ => return None,
        };
        Some(keys(letter).replace('+', " "))
    }
}

/// A shortcut the way this system writes it: "Ctrl+K", or "⌘K" on a Mac.
pub fn keys(letter: char) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{letter}")
    } else {
        format!("Ctrl+{letter}")
    }
}

/// The commands whose name has every word of `query` (any case, any order).
pub fn matching(query: &str) -> Vec<(Command, &'static str)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    COMMANDS
        .iter()
        .filter(|(_, name)| {
            let name = name.to_lowercase();
            words.iter().all(|word| name.contains(word))
        })
        .copied()
        .collect()
}

/// The palette while it's open.
#[derive(Debug, Default)]
pub struct Palette {
    pub query: String,
    /// Index into `matching(query)`.
    pub selected: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_must_match() {
        assert_eq!(matching("").len(), COMMANDS.len());
        let found: Vec<Command> = matching("model CLOSE").iter().map(|(c, _)| *c).collect();
        assert_eq!(found, [Command::CloseModel]);
        assert!(matching("nothing like this").is_empty());
    }
}
