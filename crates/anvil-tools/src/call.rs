//! What the model may ask for: one tool call, as a Rust type (Milestone 2).
//!
//! schemars derives a JSON schema from [`ToolCall`]; the server uses that schema
//! to force the model's reply into this exact shape (design rule 1), and serde
//! reads the reply back into the same type.
//!
//! The `///` doc comments are not just for us: schemars copies them into the
//! schema as `description`s, and those are what the model reads to pick a tool.
//! Design rule 2: few tools, short and plain descriptions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One tool call: the single next step the model wants to take.
//
// How this looks as JSON:
// - `tag = "tool"` puts the variant's name *inside* the object, next to its
//   fields: `{"tool": "read_file", "path": "src/main.rs"}`. schemars turns the
//   enum into a `oneOf` schema: one object shape per variant.
// - `rename_all = "snake_case"`: the variant `ReadFile` becomes "read_file".
// - `deny_unknown_fields`: an extra field is an error, not silently ignored.
//   schemars turns it into `"additionalProperties": false`, so the grammar
//   forbids extra fields too.
// (Plain `//` comments like these stay out of the schema.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolCall {
    /// Show the contents of a file, or only some of its lines.
    ReadFile {
        /// File path, relative to the project folder.
        path: String,
        /// First line to show, counting from 1. Leave out to start at the top.
        // `skip_serializing_if`: when we turn a call back into JSON, leave
        // `None` out instead of writing `null`. (Reading accepts both.)
        // `range(min = 1)` becomes `"minimum": 1` in the schema.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1))]
        start_line: Option<u32>,
        /// Last line to show. Leave out to read to the end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1))]
        end_line: Option<u32>,
    },
    /// Find text in the project's files.
    Search {
        /// The text or regular expression to look for.
        pattern: String,
        /// Folder or file to search in. Leave out to search the whole project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// List the files and folders inside a folder.
    ListDir {
        /// Folder path, relative to the project folder. "." is the project folder.
        path: String,
    },
    /// Change a file: replace one exact piece of its text with new text.
    Edit {
        /// File path, relative to the project folder.
        path: String,
        /// The exact text to replace, copied from the file, including indentation.
        /// Leave empty to create a new file.
        search: String,
        /// The new text that takes its place (or the new file's content).
        replace: String,
    },
    /// Run a command in the project folder, e.g. to build or test.
    RunCommand {
        /// The command line to run.
        command: String,
    },
}

impl ToolCall {
    /// The tool's name as the model sees it, e.g. "read_file".
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadFile { .. } => "read_file",
            Self::Search { .. } => "search",
            Self::ListDir { .. } => "list_dir",
            Self::Edit { .. } => "edit",
            Self::RunCommand { .. } => "run_command",
        }
    }

    /// Rules a JSON schema can't express, checked after the reply is parsed.
    ///
    /// The schema guarantees the *shape* ("start_line is a whole number"); this
    /// checks the *meaning* ("start_line comes before end_line"). The error is
    /// written for the model: it says what's wrong and what to do instead, so
    /// the agent (Milestone 4) can send it back and let the model correct itself.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::ReadFile {
                path,
                start_line,
                end_line,
            } => {
                require_text("path", path)?;
                if *start_line == Some(0) || *end_line == Some(0) {
                    return Err("line numbers start at 1, not 0".into());
                }
                // `if let` with two patterns at once: both must be `Some`.
                if let (Some(start), Some(end)) = (start_line, end_line)
                    && start > end
                {
                    return Err(format!(
                        "start_line {start} is after end_line {end}; \
                         did you mean start_line {end}, end_line {start}?"
                    ));
                }
                Ok(())
            }
            Self::Search { pattern, path } => {
                require_text("pattern", pattern)?;
                // `Option::map_or`: no path is fine; a given path must not be blank.
                path.as_deref()
                    .map_or(Ok(()), |path| require_text("path", path))
            }
            Self::ListDir { path } => require_text("path", path),
            Self::Edit {
                path,
                search,
                replace,
            } => {
                require_text("path", path)?;
                // Empty means "create a new file". Anything else must be real text:
                // only spaces would match almost anywhere.
                if !search.is_empty() {
                    require_text("search", search)?;
                    if search == replace {
                        return Err(
                            "search and replace are the same, so nothing would change".into()
                        );
                    }
                }
                Ok(())
            }
            Self::RunCommand { command } => require_text("command", command),
        }
    }
}

/// Errors if `value` is empty or only spaces.
fn require_text(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{field} must not be empty"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_round_trip_uses_the_tool_tag() {
        let call = ToolCall::ReadFile {
            path: "src/main.rs".into(),
            start_line: Some(1),
            end_line: None,
        };
        let value = serde_json::to_value(&call).unwrap();
        assert_eq!(
            value,
            json!({"tool": "read_file", "path": "src/main.rs", "start_line": 1})
        );
        assert_eq!(serde_json::from_value::<ToolCall>(value).unwrap(), call);
    }

    #[test]
    fn null_and_missing_optional_fields_both_mean_none() {
        let missing: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x"})).unwrap();
        let null: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": null}))
                .unwrap();
        assert_eq!(missing, null);
    }

    #[test]
    fn unknown_fields_and_tools_are_rejected() {
        let extra = json!({"tool": "list_dir", "path": ".", "depth": 2});
        assert!(serde_json::from_value::<ToolCall>(extra).is_err());
        let unknown = json!({"tool": "delete_everything", "path": "."});
        assert!(serde_json::from_value::<ToolCall>(unknown).is_err());
    }

    #[test]
    fn check_catches_what_the_schema_cannot() {
        let backwards = ToolCall::ReadFile {
            path: "a.rs".into(),
            start_line: Some(90),
            end_line: Some(70),
        };
        let error = backwards.check().unwrap_err();
        assert!(error.contains("start_line 70, end_line 90"), "{error}");

        let blank = ToolCall::RunCommand {
            command: "  ".into(),
        };
        assert!(blank.check().is_err());

        let no_change = ToolCall::Edit {
            path: "a.rs".into(),
            search: "x".into(),
            replace: "x".into(),
        };
        assert!(no_change.check().is_err());

        let fine = ToolCall::Search {
            pattern: "parse_config".into(),
            path: None,
        };
        assert_eq!(fine.check(), Ok(()));
    }

    #[test]
    fn an_empty_search_creates_a_file_but_blank_search_is_wrong() {
        let create = |search: &str| ToolCall::Edit {
            path: "src/new.rs".into(),
            search: search.into(),
            replace: "fn new() {}\n".into(),
        };
        assert_eq!(create("").check(), Ok(()));
        // Only spaces would match almost anywhere.
        assert!(create("   \n").check().is_err());
    }

    #[test]
    fn the_schema_has_one_shape_per_tool_with_descriptions() {
        let schema = serde_json::to_value(schemars::schema_for!(ToolCall)).unwrap();
        let variants = schema["oneOf"].as_array().unwrap();
        assert_eq!(variants.len(), 5);
        // The doc comment became the description the model will read.
        assert_eq!(
            variants[0]["description"],
            "Show the contents of a file, or only some of its lines."
        );
        assert_eq!(variants[0]["properties"]["tool"]["const"], "read_file");
        assert_eq!(variants[0]["additionalProperties"], false);
    }
}
