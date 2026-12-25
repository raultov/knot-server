//! Checks the arguments of a `tools/call` against the `inputSchema` that
//! `tools/list` advertises (issue #92). knot's tools read an argument of
//! another type as an absent one, and an absent `repo_name` is every
//! repository.
//!
//! Only types and `minItems` are checked. A missing argument, and a number or
//! a length out of its bounds, are left to the tool, which reports or clamps
//! them.

use rust_mcp_sdk::schema::CallToolRequestParams;
use serde_json::{Map, Value};

use crate::handlers::deps_response::json_type_name;

/// An error naming the first argument that the schema of its tool does not
/// allow. Unknown tools and arguments pass: they are the tool's to answer.
pub(super) fn check_arguments(call: &CallToolRequestParams) -> Result<(), String> {
    let Some(arguments) = &call.arguments else {
        return Ok(());
    };
    let properties = knot::mcp_handler::KnotMcpHandler::tools()
        .into_iter()
        .find(|tool| tool.name == call.name)
        .and_then(|tool| tool.input_schema.properties)
        .unwrap_or_default();
    for (name, value) in arguments {
        if let Some(schema) = properties.get(name)
            && !allows(schema, value)
        {
            return Err(format!(
                "Invalid '{name}': expected {}, got {}",
                describe(schema),
                json_type_name(value)
            ));
        }
    }
    Ok(())
}

/// Whether `schema` allows `value`, by its `anyOf`, `type`, `items` and
/// `minItems`.
fn allows(schema: &Map<String, Value>, value: &Value) -> bool {
    if let Some(forms) = any_of(schema) {
        return forms.into_iter().any(|form| allows(form, value));
    }
    let types = types(schema);
    if !types.is_empty() && !types.iter().any(|name| is_of_type(value, name)) {
        return false;
    }
    let Value::Array(items) = value else {
        return true;
    };
    items.len() as u64 >= min_items(schema)
        && item_schema(schema).is_none_or(|schema| items.iter().all(|item| allows(schema, item)))
}

/// `value` as JSON Schema types it: `1000.0` is an integer (knot#130).
fn is_of_type(value: &Value, name: &str) -> bool {
    match name {
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
        }
        "number" => value.is_number(),
        name => json_type_name(value) == name,
    }
}

/// What `schema` allows, in words: `string, non-empty array of string or null`.
fn describe(schema: &Map<String, Value>) -> String {
    let forms: Vec<String> = match any_of(schema) {
        Some(forms) => forms.into_iter().map(describe).collect(),
        None => types(schema)
            .into_iter()
            .map(|name| match (name, item_schema(schema)) {
                ("array", Some(items)) => {
                    let size = if min_items(schema) > 0 {
                        "non-empty "
                    } else {
                        ""
                    };
                    format!("{size}array of {}", describe(items))
                }
                _ => name.to_string(),
            })
            .collect(),
    };
    match forms.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => forms.concat(),
    }
}

fn any_of(schema: &Map<String, Value>) -> Option<Vec<&Map<String, Value>>> {
    let forms = schema.get("anyOf")?.as_array()?;
    Some(forms.iter().filter_map(Value::as_object).collect())
}

/// The names in `type`, a string or an array of them; none when absent.
fn types(schema: &Map<String, Value>) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name],
        _ => Vec::new(),
    }
}

fn item_schema(schema: &Map<String, Value>) -> Option<&Map<String, Value>> {
    schema.get("items")?.as_object()
}

fn min_items(schema: &Map<String, Value>) -> u64 {
    schema.get("minItems").and_then(Value::as_u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(tool: &str, arguments: Value) -> Result<(), String> {
        check_arguments(&CallToolRequestParams {
            name: tool.to_string(),
            arguments: arguments.as_object().cloned(),
            meta: None,
            task: None,
        })
    }

    #[test]
    fn a_repo_name_the_schema_forbids_is_refused_by_every_scoped_tool() {
        for tool in [
            "search_hybrid_context",
            "find_callers",
            "explore_file",
            "list_files",
            "list_endpoints",
        ] {
            for (value, got) in [
                (json!(5), "number"),
                (json!(true), "boolean"),
                (json!({}), "object"),
                (json!([]), "array"),
                (json!([{}]), "array"),
                (json!(["a", 42]), "array"),
            ] {
                assert_eq!(
                    check(tool, json!({"repo_name": value})).unwrap_err(),
                    format!(
                        "Invalid 'repo_name': expected string, non-empty array of string or null, \
                         got {got}"
                    ),
                    "{tool}: {value}"
                );
            }
            for value in [json!("a"), json!("a,b"), json!(["a", "b"]), json!(null)] {
                assert_eq!(check(tool, json!({"repo_name": value})), Ok(()), "{tool}");
            }
        }
    }

    #[test]
    fn any_argument_of_another_type_is_named() {
        for (tool, arguments, message) in [
            (
                "search_hybrid_context",
                json!({"query": "x", "max_results": "ten"}),
                "Invalid 'max_results': expected integer or null, got string",
            ),
            (
                "search_hybrid_context",
                json!({"query": "x", "max_results": 1.5}),
                "Invalid 'max_results': expected integer or null, got number",
            ),
            (
                "search_hybrid_context",
                json!({"query": 42}),
                "Invalid 'query': expected string, got number",
            ),
            (
                "list_files",
                json!({"path": 7}),
                "Invalid 'path': expected string or null, got number",
            ),
            (
                "find_callers",
                json!({"entity_name": "x", "include_tests": "yes"}),
                "Invalid 'include_tests': expected boolean or null, got string",
            ),
            (
                "list_repo_dependencies",
                json!({"repo_name": ["a"]}),
                "Invalid 'repo_name': expected string, got array",
            ),
        ] {
            assert_eq!(check(tool, arguments), Err(message.to_string()));
        }
    }

    /// What a tool clamps or reports itself still reaches it: numbers out of
    /// range, integral floats (knot#130), missing and unknown arguments.
    #[test]
    fn what_the_tools_answer_themselves_passes() {
        for limit in [
            json!(5),
            json!(1000.0),
            json!(-1),
            json!(u64::MAX),
            json!(null),
        ] {
            let arguments = json!({"query": "x", "max_results": limit});
            assert_eq!(check("search_hybrid_context", arguments), Ok(()), "{limit}");
        }
        assert_eq!(check("search_hybrid_context", json!({})), Ok(()));
        assert_eq!(check("list_files", json!({"unknown": 1})), Ok(()));
        assert_eq!(check("no_such_tool", json!({"repo_name": 5})), Ok(()));
        assert_eq!(check("list_files", json!(null)), Ok(()));
    }

    /// A schema keyword this module does not read would go unchecked.
    #[test]
    fn every_property_declares_a_type_this_module_reads() {
        for tool in knot::mcp_handler::KnotMcpHandler::tools() {
            for (name, schema) in tool.input_schema.properties.unwrap_or_default() {
                let forms = any_of(&schema).unwrap_or_else(|| vec![&schema]);
                for form in forms {
                    let types = types(form);
                    assert!(!types.is_empty(), "{}.{name}: {form:?}", tool.name);
                    for keyword in ["$ref", "oneOf", "allOf", "enum", "const"] {
                        assert!(!form.contains_key(keyword), "{}.{name}", tool.name);
                    }
                }
            }
        }
    }
}
