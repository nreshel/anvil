//! Structured replies: ask for a Rust type, get a value of that type back.
//!
//! [`chat_json`] derives the type's JSON schema (schemars), makes the server force
//! the reply into that shape, and parses the reply into the type (serde). The
//! schema and the parser come from the same Rust type, so they can't disagree.
//!
//! [`chat_form`] is the same for a shape that's only known while the program
//! runs: the agent's actions, when plugins add tools of their own.
//!
//! There are two ways to make the server force the shape, see [`Strategy`];
//! `anvil probe` measures which one works better for a model.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::{
    Backend, CancellationToken, ChatRequest, ChatResponse, FinishReason, LlmError, Message, Output,
    Role, StreamEvent, ToolCallReply, ToolSpec,
};

/// How to make the server force the reply into the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// `response_format: json_schema`: a grammar covers the whole answer. The
    /// schema is also written into the system prompt, so the model knows what's
    /// expected and doesn't have to discover it token by token.
    Schema,
    /// The server's native tool calling. An enum with `#[serde(tag = "...")]`
    /// becomes one tool per variant; any other type becomes a single tool. The
    /// chat template shows the tools to the model in the format it was trained on.
    Tools,
}

/// A reply, parsed.
#[derive(Debug)]
pub struct Structured<T> {
    pub value: T,
    /// The JSON the value was parsed from. For [`Strategy::Tools`] that's the
    /// call's arguments with the tag (the tool's name) added back.
    pub json: String,
    pub response: ChatResponse,
}

/// Why no value came back. The failed reply is kept (boxed, because it's big)
/// so callers can still show what the model did and how long it took.
#[derive(Debug, thiserror::Error)]
pub enum StructuredError {
    /// The request itself failed: no server, HTTP error, broken stream...
    #[error(transparent)]
    Llm(#[from] LlmError),

    /// It stopped at `max_tokens` (or was cancelled) before answering.
    #[error("the model did not finish its answer (ended with {:?})", .0.finish)]
    Unfinished(Box<ChatResponse>),

    /// It finished, but without the kind of answer asked for: no JSON
    /// ([`Strategy::Schema`]) or no tool call ([`Strategy::Tools`]). Seen with
    /// gpt-oss on Ollama: it sometimes calls a made-up tool instead of writing JSON.
    #[error("the model finished without giving {expected}")]
    NoAnswer {
        expected: &'static str,
        response: Box<ChatResponse>,
    },

    /// There is an answer, but it doesn't parse into the type. Under a grammar
    /// this should never happen; if it does, the grammar didn't cover something.
    #[error("the reply does not match the schema: {error}")]
    Mismatch {
        json: String,
        error: String,
        response: Box<ChatResponse>,
    },

    #[error("could not make a JSON schema for the type: {0}")]
    Schema(String),
}

impl StructuredError {
    /// The reply that failed, if there was one.
    pub fn response(&self) -> Option<&ChatResponse> {
        match self {
            Self::Unfinished(response) => Some(response),
            Self::NoAnswer { response, .. } | Self::Mismatch { response, .. } => Some(response),
            Self::Llm(_) | Self::Schema(_) => None,
        }
    }
}

/// Makes a `T` of a reply's JSON, or says what's wrong with it.
type Reader<'a, T> = Box<dyn Fn(&str) -> Result<T, String> + Send + Sync + 'a>;

/// The shape of a reply, and how to read one.
///
/// `'a`: the reader may borrow what it needs, so a form can't outlive that.
pub struct Form<'a, T> {
    pub name: String,
    pub schema: Value,
    read: Reader<'a, T>,
}

impl<'a, T> Form<'a, T> {
    /// `read` gets the reply's JSON. Its error is shown to the model.
    pub fn new(
        name: &str,
        schema: Value,
        read: impl Fn(&str) -> Result<T, String> + Send + Sync + 'a,
    ) -> Self {
        Self {
            name: name.to_string(),
            schema,
            read: Box::new(read),
        }
    }

    /// The form that belongs to a type.
    pub fn of_type() -> Result<Self, StructuredError>
    where
        T: JsonSchema + DeserializeOwned,
    {
        Ok(Self::new(
            &T::schema_name().to_lowercase(),
            schema_of::<T>()?,
            |json| serde_json::from_str(json).map_err(|err| err.to_string()),
        ))
    }

    pub fn read(&self, json: &str) -> Result<T, String> {
        (self.read)(json)
    }

    /// What asking for this form adds to the prompt, for counting it against
    /// the context. [`Strategy::Schema`]: exactly the text [`chat_form`] adds
    /// to the system prompt. [`Strategy::Tools`]: the schema, about what the
    /// server's chat template shows of the tools.
    pub fn instructions(&self, strategy: Strategy) -> Result<String, StructuredError> {
        let compact = serde_json::to_string(&self.schema)
            .map_err(|err| StructuredError::Schema(err.to_string()))?;
        Ok(match strategy {
            Strategy::Schema => format!(
                "Reply with one JSON object that matches this JSON schema, \
                 and nothing else:\n{compact}"
            ),
            Strategy::Tools => compact,
        })
    }
}

/// Sends `request` and returns the reply as a `T`, forced into `T`'s schema.
///
/// `T: JsonSchema + DeserializeOwned` reads: "any type that can describe itself
/// as a JSON schema and can be built from JSON". `DeserializeOwned` (instead of
/// `Deserialize<'de>`) means the value owns its data, so it may outlive the JSON
/// text it came from.
pub async fn chat_json<T, B>(
    backend: &B,
    request: &ChatRequest,
    strategy: Strategy,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Structured<T>, StructuredError>
where
    T: JsonSchema + DeserializeOwned,
    B: Backend,
{
    let form = Form::of_type()?;
    chat_form(backend, request, &form, strategy, cancel, on_event).await
}

/// Sends `request` and returns the reply, forced into `form`.
pub async fn chat_form<T, B: Backend>(
    backend: &B,
    request: &ChatRequest,
    form: &Form<'_, T>,
    strategy: Strategy,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Structured<T>, StructuredError> {
    let (name, schema) = (form.name.clone(), form.schema.clone());

    // Our own copy of the request, so we can add the output settings.
    let mut request = request.clone();
    let tag = match strategy {
        Strategy::Schema => {
            add_to_system_prompt(&mut request.messages, &form.instructions(strategy)?);
            request.output = Output::Json { name, schema };
            None
        }
        Strategy::Tools => {
            let (tools, tag) = tools_for(&name, &schema);
            request.output = Output::ToolCall(tools);
            tag
        }
    };

    let response = backend.chat(&request, cancel, on_event).await?;
    if matches!(
        response.finish,
        FinishReason::Length | FinishReason::Cancelled
    ) {
        return Err(StructuredError::Unfinished(Box::new(response)));
    }

    let json = match strategy {
        Strategy::Schema if response.content.trim().is_empty() => {
            // A server that holds the reply to the schema from its first
            // token, for a model whose template opened its thinking, files
            // the JSON as the thinking.
            match json_in(&response.reasoning) {
                Some(json) => json,
                None => {
                    return Err(StructuredError::NoAnswer {
                        expected: "a JSON object",
                        response: Box::new(response),
                    });
                }
            }
        }
        Strategy::Schema => response.content.clone(),
        Strategy::Tools => {
            let Some(call) = response.tool_calls.first() else {
                return Err(StructuredError::NoAnswer {
                    expected: "a tool call",
                    response: Box::new(response),
                });
            };
            match tool_call_json(call, tag.as_deref()) {
                Ok(json) => json,
                Err(error) => {
                    let json = call.arguments.clone();
                    let response = Box::new(response);
                    return Err(StructuredError::Mismatch {
                        json,
                        error,
                        response,
                    });
                }
            }
        }
    };

    match form.read(&json) {
        Ok(value) => Ok(Structured {
            value,
            json,
            response,
        }),
        Err(error) => Err(StructuredError::Mismatch {
            json,
            error,
            response: Box::new(response),
        }),
    }
}

/// The JSON object `text` is, or ends with: the whole of it if it parses,
/// else its last `{...}` that does.
fn json_in(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let parses =
        |candidate: &str| serde_json::from_str::<Value>(candidate).is_ok_and(|v| v.is_object());
    if parses(text) {
        return Some(text.to_string());
    }
    let end = text.rfind('}')? + 1;
    text.match_indices('{')
        .map(|(start, _)| &text[start..end])
        .find(|candidate| parses(candidate))
        .map(str::to_string)
}

/// `T`'s JSON schema, ready to send.
pub fn schema_of<T: JsonSchema>() -> Result<Value, StructuredError> {
    // `inline_subschemas`: write nested types out in full instead of linking to
    // them with `$ref`. Links would break when we cut the schema into tools.
    let schema = schemars::generate::SchemaSettings::draft2020_12()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>();
    let mut schema = schema.to_value();
    let Some(object) = schema.as_object_mut() else {
        return Err(StructuredError::Schema(
            "the schema is not an object".into(),
        ));
    };
    // These describe the schema document itself; the model doesn't need them.
    // `shift_remove` keeps the other keys in order (plain `remove` may reorder).
    object.shift_remove("$schema");
    object.shift_remove("title");
    Ok(schema)
}

/// Appends `text` to the system prompt, or starts one if there is none.
fn add_to_system_prompt(messages: &mut Vec<Message>, text: &str) {
    match messages.first_mut() {
        Some(first) if first.role == Role::System => {
            first.content.push_str("\n\n");
            first.content.push_str(text);
        }
        _ => messages.insert(0, Message::system(text)),
    }
}

/// The tools for a schema, and the tag property if it's a tagged enum.
fn tools_for(name: &str, schema: &Value) -> (Vec<ToolSpec>, Option<String>) {
    if let Some(tag) = tag_property(schema) {
        let variants = schema["oneOf"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let tools = variants
            .iter()
            .filter_map(|variant| variant_tool(variant, &tag))
            .collect();
        return (tools, Some(tag));
    }
    let tool = ToolSpec {
        name: name.to_string(),
        description: description(schema),
        parameters: schema.clone(),
    };
    (vec![tool], None)
}

/// For an enum with `#[serde(tag = "tool")]`, schemars writes
/// `{"oneOf": [variant, variant, ...]}`, where every variant is an object with a
/// `tool` property holding a fixed string (`"const": "read_file"`). This finds
/// that property's name, or returns `None` if the schema isn't shaped like that.
fn tag_property(schema: &Value) -> Option<String> {
    let variants = schema.get("oneOf")?.as_array()?;
    let first = variants.first()?.get("properties")?.as_object()?;
    // `?` works on `Option` too: if `find` gives `None`, return `None` right away.
    let (tag, _) = first
        .iter()
        .find(|(_, property)| property.get("const").is_some_and(Value::is_string))?;
    // Indexing a `Value` with `[]` gives `Null` for anything missing; it never panics.
    let all_tagged = variants
        .iter()
        .all(|variant| variant["properties"][tag.as_str()]["const"].is_string());
    all_tagged.then(|| tag.clone())
}

/// One variant of a tagged enum as a tool: the tag's value is the tool's name,
/// and the other properties are its arguments.
fn variant_tool(variant: &Value, tag: &str) -> Option<ToolSpec> {
    let name = variant["properties"][tag]["const"].as_str()?.to_string();
    let mut parameters = variant.clone();
    let object = parameters.as_object_mut()?;
    // The tool's description travels separately, not inside its arguments.
    object.shift_remove("description");
    if let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) {
        properties.shift_remove(tag);
    }
    if let Some(required) = object.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|field| field.as_str() != Some(tag));
    }
    Some(ToolSpec {
        name,
        description: description(variant),
        parameters,
    })
}

fn description(schema: &Value) -> String {
    schema["description"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Rebuilds the JSON for `T` from a tool call: for a tagged enum, the tool's name
/// goes back in as the tag, in front of the arguments.
fn tool_call_json(call: &ToolCallReply, tag: Option<&str>) -> Result<String, String> {
    let Some(tag) = tag else {
        return Ok(call.arguments.clone());
    };
    let arguments: Value = serde_json::from_str(&call.arguments).map_err(|err| err.to_string())?;
    let Value::Object(arguments) = arguments else {
        return Err("the tool's arguments are not a JSON object".into());
    };
    let mut object = Map::new();
    object.insert(tag.to_string(), Value::String(call.name.clone()));
    object.extend(arguments);
    Ok(Value::Object(object).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    /// A small stand-in for anvil-tools' `ToolCall` (this crate can't depend on it).
    #[derive(Debug, PartialEq, Deserialize, JsonSchema)]
    #[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
    enum Action {
        /// Read a file.
        Read {
            /// Which file.
            path: String,
        },
        /// Run a command.
        Run { command: String },
    }

    /// A plain struct: becomes a single tool.
    #[derive(Debug, Deserialize, JsonSchema)]
    struct Plan {
        steps: Vec<String>,
    }

    #[test]
    fn json_filed_as_thinking_is_found() {
        assert_eq!(
            json_in(" {\"tool\": \"answer\"} ").as_deref(),
            Some(r#"{"tool": "answer"}"#)
        );
        let thought = r#"I should search. {"tool": "web_search", "query": "a {b}"}"#;
        assert_eq!(
            json_in(thought).as_deref(),
            Some(r#"{"tool": "web_search", "query": "a {b}"}"#)
        );
        assert_eq!(json_in("just thinking"), None);
        assert_eq!(json_in(""), None);
    }

    #[test]
    fn schema_drops_the_document_keys_and_keeps_field_order() {
        let schema = schema_of::<Action>().unwrap();
        assert!(schema.get("$schema").is_none());
        assert!(schema.get("title").is_none());
        let first: Vec<&String> = schema["oneOf"][0]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(first, ["tool", "path"]);
    }

    #[test]
    fn a_tagged_enum_becomes_one_tool_per_variant() {
        let schema = schema_of::<Action>().unwrap();
        let (tools, tag) = tools_for("action", &schema);
        assert_eq!(tag.as_deref(), Some("tool"));
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["read", "run"]);
        assert_eq!(tools[0].description, "Read a file.");
        // The tag is gone from the arguments; the rest is untouched.
        assert_eq!(
            tools[0].parameters,
            json!({
                "type": "object",
                "properties": {"path": {"description": "Which file.", "type": "string"}},
                "additionalProperties": false,
                "required": ["path"]
            })
        );
    }

    #[test]
    fn a_struct_becomes_a_single_tool() {
        let schema = schema_of::<Plan>().unwrap();
        let (tools, tag) = tools_for("plan", &schema);
        assert_eq!(tag, None);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "plan");
        assert_eq!(tools[0].parameters, schema);
        // Without a tag, the arguments are the whole value.
        let call = ToolCallReply {
            name: "plan".into(),
            arguments: r#"{"steps":["one"]}"#.into(),
        };
        let plan: Plan = serde_json::from_str(&tool_call_json(&call, None).unwrap()).unwrap();
        assert_eq!(plan.steps, ["one"]);
    }

    #[test]
    fn a_tool_call_turns_back_into_the_enum() {
        let call = ToolCallReply {
            name: "run".into(),
            arguments: r#"{"command":"cargo test"}"#.into(),
        };
        let json = tool_call_json(&call, Some("tool")).unwrap();
        assert_eq!(json, r#"{"tool":"run","command":"cargo test"}"#);
        let action: Action = serde_json::from_str(&json).unwrap();
        assert_eq!(
            action,
            Action::Run {
                command: "cargo test".into()
            }
        );

        let broken = ToolCallReply {
            name: "run".into(),
            arguments: "[1, 2]".into(),
        };
        assert!(tool_call_json(&broken, Some("tool")).is_err());
    }

    #[test]
    fn the_schema_goes_into_the_system_prompt() {
        let mut with_system = vec![Message::system("Be brief."), Message::user("hi")];
        add_to_system_prompt(&mut with_system, "Use JSON.");
        assert_eq!(with_system[0].content, "Be brief.\n\nUse JSON.");
        assert_eq!(with_system.len(), 2);

        let mut without = vec![Message::user("hi")];
        add_to_system_prompt(&mut without, "Use JSON.");
        assert_eq!(without[0], Message::system("Use JSON."));
        assert_eq!(without.len(), 2);
    }
}
