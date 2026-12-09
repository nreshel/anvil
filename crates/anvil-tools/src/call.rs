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

/// The most levels one `list_dir` may show. It's part of the tool's contract
/// with the model (it's in the schema), like the probe plan's 8 steps, so it
/// lives in the code, not in anvil.toml.
pub const MAX_LIST_DEPTH: u32 = 3;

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
        // `deserialize_with`: serde reads this one field with our function
        // instead of its own rules (models often write "" for "not given").
        // `default` matters here: with `deserialize_with`, serde no longer
        // treats a missing `Option` field as `None` by itself.
        #[serde(
            default,
            deserialize_with = "empty_as_none",
            skip_serializing_if = "Option::is_none"
        )]
        path: Option<String>,
    },
    /// List the files and folders inside a folder.
    ListDir {
        /// Folder path, relative to the project folder. "." is the project folder.
        path: String,
        /// How many levels to show. Leave out (or 1) for the folder's own entries;
        /// 2 or 3 also show what's inside its subfolders.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1, max = MAX_LIST_DEPTH))]
        depth: Option<u32>,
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
            Self::ListDir { path, depth } => {
                require_text("path", path)?;
                // The schema says 1 to 3, but Milestone 2 showed Ollama ignores
                // schema limits, so check again here.
                match depth {
                    Some(0) => Err("depth starts at 1 (the folder's own entries)".into()),
                    Some(depth) if *depth > MAX_LIST_DEPTH => Err(format!(
                        "depth {depth} is too deep; use at most {MAX_LIST_DEPTH}, \
                         or list a subfolder"
                    )),
                    _ => Ok(()),
                }
            }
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

/// Reads an optional text field, treating `""` (or only spaces) as not given.
///
/// Only for optional fields where empty can't mean anything else. Required
/// fields keep `""`, so `check()` can tell the model what's missing; and in
/// `edit`, an empty `search` or `replace` means something real.
// The signature is the one serde expects for `deserialize_with`:
// - `D: Deserializer<'de>` is "wherever the data comes from" (a JSON string,
//   a `serde_json::Value`, ...); we never need to know which.
// - `'de` is how long that input lives; serde needs the name, we just pass it on.
fn empty_as_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Let serde do the normal reading (string, null or missing), then adjust.
    let value = Option::<String>::deserialize(deserializer)?;
    // `Option::filter` keeps `Some(text)` only if the test passes, else `None`.
    Ok(value.filter(|text| !text.trim().is_empty()))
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
    fn an_empty_optional_path_means_not_given() {
        for path in ["", "  "] {
            let call: ToolCall =
                serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": path}))
                    .unwrap();
            let expected = ToolCall::Search {
                pattern: "x".into(),
                path: None,
            };
            assert_eq!(call, expected, "path {path:?}");
            assert_eq!(call.check(), Ok(()));
        }

        // A real path is kept as it is.
        let given: ToolCall =
            serde_json::from_value(json!({"tool": "search", "pattern": "x", "path": "src"}))
                .unwrap();
        assert!(matches!(given, ToolCall::Search { path: Some(p), .. } if p == "src"));

        // A required field keeps "", so check() can tell the model it's missing.
        let required: ToolCall =
            serde_json::from_value(json!({"tool": "list_dir", "path": ""})).unwrap();
        assert!(required.check().is_err());
    }

    #[test]
    fn unknown_fields_and_tools_are_rejected() {
        // (This used `depth` until list_dir got a real `depth` field.)
        let extra = json!({"tool": "list_dir", "path": ".", "recursive": true});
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
    fn list_depth_is_one_to_three() {
        let list = |depth| ToolCall::ListDir {
            path: "src".into(),
            depth,
        };
        assert_eq!(list(None).check(), Ok(()));
        assert_eq!(list(Some(3)).check(), Ok(()));
        assert!(list(Some(0)).check().is_err());
        let error = list(Some(9)).check().unwrap_err();
        assert!(error.contains("at most 3"), "{error}");

        // The limit is in the schema too, for servers that obey it.
        let schema = serde_json::to_value(schemars::schema_for!(ToolCall)).unwrap();
        let depth = &schema["oneOf"][2]["properties"]["depth"];
        assert_eq!(
            (&depth["minimum"], &depth["maximum"]),
            (&json!(1), &json!(3))
        );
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
