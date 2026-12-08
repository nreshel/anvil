//! What can go wrong when a tool runs.

/// A tool that could not do what was asked.
///
/// The message (`Display`) is written **for the model**: the agent (Milestone 4)
/// sends it back as the tool's result, so it says what went wrong *and* what to
/// try instead. That's also why `Io` carries the reason as text instead of a
/// `#[source]` error: `to_string()` must include it, because the model sees only
/// that string.
///
/// The variants are the categories the agent reacts to differently.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    /// The call can't be done as given: a missing file, an edit whose search
    /// text isn't in the file, a range past the end. The model can fix it.
    #[error("{0}")]
    Rejected(String),

    /// The path is outside the project folder or inside `.git`. Never allowed.
    #[error("{0}")]
    Forbidden(String),

    /// The file system failed on our side (no permission, disk full, ...).
    #[error("could not {action} {path}: {reason}")]
    Io {
        action: &'static str,
        path: String,
        reason: String,
    },

    /// The shell from anvil.toml `[tools] shell` could not be started. That's a
    /// setup problem for the user, not something the model can fix.
    #[error("could not start {program} ([tools] shell in anvil.toml): {reason}")]
    Shell { program: String, reason: String },

    /// The user stopped the tool (Ctrl+C).
    #[error("stopped by the user")]
    Cancelled,
}

impl ToolError {
    /// Shorthand for `Io` from a `std::io::Error`.
    pub(crate) fn io(action: &'static str, path: &str, error: &std::io::Error) -> Self {
        ToolError::Io {
            action,
            path: path.to_string(),
            reason: error.to_string(),
        }
    }
}
