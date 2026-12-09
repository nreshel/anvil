//! The command palette (Ctrl+K): every action by name, filtered as you type.

/// Everything the palette can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTask,
    Stop,
    ToggleChanges,
    Apply,
    Discard,
    UndoApply,
    LoadModel,
    CloseModel,
    Settings,
    ToggleTheme,
    ModeAsk,
    ModeAgent,
    ModeAuto,
}

pub const COMMANDS: &[(Command, &str)] = &[
    (Command::NewTask, "New task"),
    (Command::Stop, "Stop the agent (Esc)"),
    (Command::ToggleChanges, "Show or hide the Changes panel"),
    (Command::Apply, "Apply the changes to my project"),
    (Command::Discard, "Discard the sandbox"),
    (Command::UndoApply, "Undo the last apply"),
    (Command::LoadModel, "Load the model now"),
    (Command::CloseModel, "Close the open model (frees the GPU)"),
    (Command::Settings, "Settings"),
    (Command::ToggleTheme, "Switch between dark and light"),
    (Command::ModeAsk, "Mode: Ask (read-only)"),
    (
        Command::ModeAgent,
        "Mode: Agent (edits; asks before commands)",
    ),
    (Command::ModeAuto, "Mode: Auto (allowed commands run too)"),
];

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
