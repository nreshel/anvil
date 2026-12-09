//! What the model may reply in the agent loop: first a [`Plan`], then one
//! [`Action`] per step.
//!
//! An action is either one of the five tools ([`ToolCall`], from anvil-tools)
//! or one of two ways to stop ([`Finish`]). On the wire they all look alike:
//! `{"tool": "read_file", "path": "..."}` or `{"tool": "done", "summary": "..."}`.
//! That keeps one tagged schema, so both structured-output strategies (a JSON
//! grammar, or native tool calls) work unchanged.

use std::borrow::Cow;

use anvil_tools::ToolCall;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Your plan for the task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The steps in order, each one short and without a number. Start by looking
    /// at the code involved.
    #[schemars(length(min = 1))]
    pub steps: Vec<String>,
}

/// The two ways to end the work, written like tool calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum Finish {
    /// The task is complete.
    Done {
        /// What you changed, in a sentence or two. If the task was a question,
        /// the answer.
        summary: String,
    },
    /// Stop and ask the user: you need a decision or information, or you are stuck.
    AskUser {
        /// The question, with what you tried if you are stuck.
        question: String,
    },
}

/// One step: a tool call, or a way to finish.
///
/// `#[serde(untagged)]` on Serialize: write the inner value as it is, with no
/// wrapper around it, so an action looks exactly like a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Action {
    Tool(ToolCall),
    Finish(Finish),
}

/// Reading an action by hand instead of `#[derive(Deserialize)]`.
///
/// The derive for an untagged enum tries each variant in turn, and if none fits
/// it says only "data did not match any variant", which tells the model
/// nothing. We look at the `tool` field first and pick the one type that should
/// fit, so its precise error ("missing field `path`") is what the model sees.
impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Any JSON becomes a `Value` first; that can't fail on valid JSON.
        let value = Value::deserialize(deserializer)?;
        let finishing = matches!(
            value.get("tool").and_then(Value::as_str),
            Some("done" | "ask_user")
        );
        // A `Value` is itself a deserializer, so the derived code reads from it.
        // Its errors are serde_json's; `custom` turns them into `D`'s error type.
        let action = if finishing {
            Finish::deserialize(value).map(Action::Finish)
        } else {
            ToolCall::deserialize(value).map(Action::Tool)
        };
        action.map_err(serde::de::Error::custom)
    }
}

/// The schema, by hand too: one `oneOf` list with the five tools and the two
/// finishes side by side. (The derive would nest two lists inside a third,
/// and the "tools" strategy only understands one flat list.)
impl JsonSchema for Action {
    fn schema_name() -> Cow<'static, str> {
        "Action".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut variants: Vec<Value> = Vec::new();
        // Anvil's generator writes nested types out in full (no `$ref` links),
        // so each of these is `{"oneOf": [...]}` and we can take the lists apart.
        for schema in [
            generator.subschema_for::<ToolCall>(),
            generator.subschema_for::<Finish>(),
        ] {
            if let Some(list) = schema.get("oneOf").and_then(Value::as_array) {
                variants.extend(list.iter().cloned());
            }
        }
        json_schema!({
            "description": "The single next step: one tool call, or done, or ask_user.",
            "oneOf": variants,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_read_like_tool_calls() {
        let read: Action =
            serde_json::from_str(r#"{"tool": "read_file", "path": "src/main.rs"}"#).unwrap();
        assert!(matches!(read, Action::Tool(ToolCall::ReadFile { .. })));

        let done: Action = serde_json::from_str(r#"{"tool": "done", "summary": "ok"}"#).unwrap();
        assert_eq!(
            done,
            Action::Finish(Finish::Done {
                summary: "ok".into()
            })
        );
        // Written back, it has the same shape: no wrapper.
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"tool":"done","summary":"ok"}"#
        );
    }

    #[test]
    fn a_bad_action_gets_a_precise_error() {
        let error = serde_json::from_str::<Action>(r#"{"tool": "read_file"}"#).unwrap_err();
        assert!(
            error.to_string().contains("missing field `path`"),
            "{error}"
        );
        let error = serde_json::from_str::<Action>(r#"{"tool": "done"}"#).unwrap_err();
        assert!(
            error.to_string().contains("missing field `summary`"),
            "{error}"
        );
    }

    #[test]
    fn the_schema_is_one_flat_list_of_seven() {
        let schema = anvil_llm::structured::schema_of::<Action>().unwrap();
        let names: Vec<&str> = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|variant| variant["properties"]["tool"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "read_file",
                "search",
                "list_dir",
                "edit",
                "run_command",
                "done",
                "ask_user"
            ]
        );
    }
}
