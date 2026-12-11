//! Makes a tool's schema small and plain.
//!
//! Two reasons. The server that runs the model turns the schema into a grammar
//! and knows only part of JSON Schema: one keyword it doesn't know, and it
//! refuses the whole request. And the model reads the schema in every request,
//! where a 16K budget has no room for long explanations.
//!
//! What's dropped is never lost: the tool's own server still checks the
//! arguments against the full schema and says what's wrong.

use serde_json::{Map, Value, json};

use crate::start_of;

/// Characters of a tool's description, and of one argument's.
const DESCRIPTION: usize = 400;
const ARGUMENT: usize = 160;
/// Levels of objects inside objects. Deeper ones become "any object"; that
/// also ends a schema that contains itself.
const DEPTH: usize = 5;

/// A description on one line, cut at the end of a sentence if possible.
pub fn describe(text: &str) -> String {
    short(text, DESCRIPTION)
}

fn short(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (start, left) = start_of(&line, max);
    if left == 0 {
        return line;
    }
    // A sentence that ends in the second half of what fits: stop there.
    match start.rfind(". ").filter(|end| *end >= max / 2) {
        Some(end) => start[..=end].to_string(),
        None => format!("{}...", start.trim_end()),
    }
}

/// The schema of a tool's arguments: always an object, with only the keywords
/// every grammar knows.
pub fn simplify(schema: &Value) -> Value {
    let mut plain = part(schema, schema, 0);
    // "Either these arguments or those": all of them, none required.
    if let Some(choices) = plain["anyOf"].as_array() {
        plain = together(choices);
        plain["required"] = json!([]);
    }
    if plain["type"] != "object" {
        plain = json!({"type": "object"});
    }
    if let Some(object) = plain.as_object_mut() {
        object.shift_remove("description");
        // At the top even "no arguments" is spelled out: the model would make
        // some up for an object that may hold anything.
        if !object.contains_key("properties") {
            object.insert("properties".into(), json!({}));
        }
        object.insert("additionalProperties".into(), json!(false));
    }
    plain
}

/// One part of a schema. `root`: the whole, where `$ref`s point into.
fn part(schema: &Value, root: &Value, depth: usize) -> Value {
    let mut plain = kind(schema, root, depth);
    let mut about = schema["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    // Two things worth words, because they'd be lost otherwise.
    if let Some(default) = schema.get("default").filter(|d| !d.is_null() && *d != "") {
        about = format!("{about} Default: {default}.");
    }
    let about = short(&about, ARGUMENT);
    if let Some(object) = plain.as_object_mut()
        && !about.is_empty()
    {
        object.insert("description".into(), json!(about));
    }
    plain
}

fn kind(schema: &Value, root: &Value, depth: usize) -> Value {
    if depth > DEPTH {
        return json!({"type": "object"});
    }
    if let Some(target) = schema["$ref"].as_str() {
        // "#/$defs/User": a path from the top of the schema.
        let found = target.strip_prefix('#').and_then(|path| root.pointer(path));
        return match found {
            Some(found) => part(found, root, depth + 1),
            None => anything(),
        };
    }
    if let Some(value) = schema.get("const") {
        return json!({ "const": value });
    }
    if let Some(values) = schema["enum"].as_array().filter(|list| !list.is_empty()) {
        return json!({ "enum": values });
    }
    // Before the choices below: an object often adds "a or b has to be there".
    if schema["properties"].is_object() {
        return typed("object", schema, root, depth);
    }
    for key in ["anyOf", "oneOf"] {
        let Some(choices) = schema[key].as_array() else {
            continue;
        };
        // "text or nothing" is how an optional argument is often written.
        // Leaving it out says the same.
        let real = choices.iter().filter(|choice| choice["type"] != "null");
        let mut real: Vec<Value> = real.map(|choice| part(choice, root, depth + 1)).collect();
        return match real.len() {
            0 => anything(),
            1 => real.remove(0),
            _ => json!({ "anyOf": real }),
        };
    }
    if let Some(parts) = schema["allOf"].as_array() {
        let parts: Vec<Value> = parts
            .iter()
            .map(|each| part(each, root, depth + 1))
            .collect();
        return match parts.as_slice() {
            [one] => one.clone(),
            parts => together(parts),
        };
    }
    match &schema["type"] {
        Value::String(name) => typed(name, schema, root, depth),
        Value::Array(names) => {
            let real: Vec<&str> = names
                .iter()
                .filter_map(Value::as_str)
                .filter(|name| *name != "null")
                .collect();
            match real.as_slice() {
                [] => anything(),
                [one] => typed(one, schema, root, depth),
                _ => {
                    let each = real.iter().map(|name| typed(name, schema, root, depth));
                    json!({ "anyOf": each.collect::<Vec<_>>() })
                }
            }
        }
        _ => anything(),
    }
}

/// No `{}` here: llama.cpp reads that as "an object", not as "anything".
fn anything() -> Value {
    json!({"type": ["string", "number", "boolean", "object", "array"]})
}

fn typed(name: &str, schema: &Value, root: &Value, depth: usize) -> Value {
    match name {
        "object" => {
            let mut plain = Map::new();
            plain.insert("type".into(), json!("object"));
            let given = schema["properties"].as_object();
            if let Some(given) = given.filter(|given| !given.is_empty()) {
                let properties: Map<String, Value> = given
                    .iter()
                    .map(|(name, value)| (name.clone(), part(value, root, depth + 1)))
                    .collect();
                let required: Vec<&Value> = schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|name| name.as_str().is_some_and(|n| properties.contains_key(n)))
                    .collect();
                plain.insert("required".into(), json!(required));
                plain.insert("properties".into(), Value::Object(properties));
                plain.insert("additionalProperties".into(), json!(false));
            } else if schema["additionalProperties"].is_object() {
                // Any names, with one kind of value.
                let value = part(&schema["additionalProperties"], root, depth + 1);
                plain.insert("additionalProperties".into(), value);
            }
            Value::Object(plain)
        }
        "array" => {
            let items = &schema["items"];
            if !items.is_object() {
                return json!({"type": "array"});
            }
            json!({"type": "array", "items": part(items, root, depth + 1)})
        }
        "string" | "number" | "integer" | "boolean" => json!({ "type": name }),
        _ => anything(),
    }
}

/// The fields of several objects in one.
fn together(parts: &[Value]) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for each in parts {
        properties.extend(each["properties"].as_object().cloned().unwrap_or_default());
        required.extend(each["required"].as_array().cloned().unwrap_or_default());
    }
    if properties.is_empty() {
        return anything();
    }
    json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_keywords_go_and_the_shape_stays() {
        let plain = simplify(&json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "title": "Args",
            "type": "object",
            "properties": {
                "city": {"type": "string", "minLength": 1, "pattern": "^\\S", "description": "A city."},
                "days": {"type": "integer", "minimum": 1, "maximum": 9007199254740991u64, "default": 3},
                "unit": {"enum": ["c", "f"], "type": "string"},
                "near": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": null},
                "tags": {"type": ["array", "null"], "items": {"type": "string", "format": "uri"}},
                "extra": {"type": "object", "additionalProperties": {"type": "number"}},
            },
            "required": ["city", "gone"],
            "x-vendor": {"a": 1},
        }));
        assert_eq!(
            plain,
            json!({
                "type": "object",
                "required": ["city"],
                "properties": {
                    "city": {"type": "string", "description": "A city."},
                    "days": {"type": "integer", "description": "Default: 3."},
                    "unit": {"enum": ["c", "f"]},
                    "near": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "extra": {"type": "object", "additionalProperties": {"type": "number"}},
                },
                "additionalProperties": false,
            })
        );
    }

    #[test]
    fn links_are_written_out_and_a_circle_ends() {
        let plain = simplify(&json!({
            "type": "object",
            "properties": {"user": {"$ref": "#/$defs/User"}, "tree": {"$ref": "#/$defs/Tree"}},
            "$defs": {
                "User": {"type": "object", "properties": {"name": {"type": "string"}}},
                "Tree": {"type": "object", "properties": {"left": {"$ref": "#/$defs/Tree"}}},
            },
        }));
        assert_eq!(
            plain["properties"]["user"]["properties"]["name"],
            json!({"type": "string"})
        );
        let text = plain.to_string();
        assert!(!text.contains("$ref") && text.len() < 2000, "{text}");
    }

    #[test]
    fn no_arguments_is_an_empty_object() {
        let none = json!({"type": "object", "properties": {}, "additionalProperties": false});
        assert_eq!(simplify(&json!({"type": "object"})), none);
        assert_eq!(simplify(&json!({})), none);
        assert_eq!(simplify(&Value::Null), none);
    }

    #[test]
    fn parts_that_belong_together_are_joined() {
        let plain = simplify(
            &json!({"type": "object", "properties": {"where": {"allOf": [
                {"type": "object", "properties": {"x": {"type": "number"}}, "required": ["x"]},
                {"type": "object", "properties": {"y": {"type": "number"}}},
            ]}}}),
        );
        let place = &plain["properties"]["where"];
        assert_eq!(place["required"], json!(["x"]));
        assert_eq!(place["properties"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn either_these_or_those() {
        // Written next to the fields, and as two whole objects.
        let beside = simplify(&json!({
            "type": "object",
            "properties": {"id": {"type": "integer"}, "name": {"type": "string"}},
            "anyOf": [{"required": ["id"]}, {"required": ["name"]}],
        }));
        let whole = simplify(&json!({"oneOf": [
            {"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]},
            {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
        ]}));
        assert_eq!(beside["required"], json!([]));
        assert_eq!(beside, whole);
    }

    #[test]
    fn long_descriptions_end_at_a_sentence() {
        let text = format!(
            "{} Second one. {}",
            "First, rather long. ".repeat(15),
            "x".repeat(500)
        );
        let short = describe(&text);
        assert!(
            short.ends_with('.') && short.chars().count() <= 401,
            "{short}"
        );
        assert_eq!(describe("  Two\n  lines. "), "Two lines.");
        assert!(describe(&"y".repeat(900)).ends_with("y..."));
    }
}
