//! Tool calls without a template engine.
//!
//! llama-server shows the tools to the model in the format its chat template
//! was trained on. In-process, the tools are described in the system message
//! instead, and a grammar makes the reply one JSON object that names one of
//! them: `{"name": "...", "arguments": {...}}`.

use anvil_llm::{ToolCallReply, ToolSpec};
use serde_json::{Value, json};

/// The schema every reply must fit: one of the tools, with its arguments.
pub fn schema(tools: &[ToolSpec]) -> Value {
    let choices: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "type": "object",
                "properties": {
                    "name": {"const": tool.name},
                    "arguments": tool.parameters,
                },
                "required": ["name", "arguments"],
            })
        })
        .collect();
    match <[Value; 1]>::try_from(choices) {
        Ok([only]) => only,
        Err(choices) => json!({"oneOf": choices}),
    }
}

/// What the model is told about the tools, added to its system message.
pub fn instructions(tools: &[ToolSpec]) -> String {
    let mut text = String::from(
        "Reply with one JSON object that calls exactly one of these tools: \
         {\"name\": the tool's name, \"arguments\": its arguments}.\n\nTools:\n",
    );
    for tool in tools {
        text.push_str(&format!(
            "- {}: {}\n  arguments: {}\n",
            tool.name, tool.description, tool.parameters
        ));
    }
    text
}

/// The call in a reply that fits [`schema`].
pub fn parse(reply: &str) -> Result<ToolCallReply, String> {
    let value: Value = serde_json::from_str(reply.trim()).map_err(|error| error.to_string())?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or("the reply names no tool")?;
    let arguments = value.get("arguments").cloned().unwrap_or(json!({}));
    Ok(ToolCallReply {
        name: name.to_owned(),
        arguments: arguments.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: format!("Does {name}"),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }
    }

    #[test]
    fn one_tool_is_its_own_schema_and_more_are_a_choice() {
        assert_eq!(
            schema(&[tool("read")])["properties"]["name"]["const"],
            "read"
        );
        let both = schema(&[tool("read"), tool("write")]);
        assert_eq!(both["oneOf"].as_array().map(Vec::len), Some(2));
        let told = instructions(&[tool("read")]);
        assert!(
            told.contains("- read: Does read") && told.contains("\"path\""),
            "{told}"
        );
    }

    #[test]
    fn a_call_comes_back_with_its_arguments_as_json_text() {
        let call = parse(r#" {"name": "read", "arguments": {"path": "a.rs"}} "#).unwrap();
        assert_eq!(call.name, "read");
        assert_eq!(call.arguments, r#"{"path":"a.rs"}"#);
        assert!(parse(r#"{"arguments": {}}"#).is_err());
        assert!(parse("not json").is_err());
    }
}
