//! Built-in pure data tools available on every runtime.
//!
//! Registered under the [`crate::registry::BUILTIN_ADAPTER`] adapter name so
//! plans always have an aggregation/transform point without inventing a
//! host-specific adapter:
//!
//! - `collect`: returns its (resolved) input verbatim — the aggregation node.
//! - `pick`: `{ "value": ..., "path": "a.b.0" }` extracts a path.
//! - `merge`: `{ "objects": [{...}, {...}] }` shallow-merges left to right.
//! - `template`: interpolates `{key.path}` placeholders with scalar values.
//! - `map`, `filter`, `reduce`, `flatten`, `sort`, `limit`, and `join` form a
//!   deliberately small expression VM for processing intermediate results
//!   without another model round-trip.

use std::cmp::Ordering;

use serde_json::Value;

use async_trait::async_trait;
use tool_compiler_adapter_api::{ToolExecutionError, ToolExecutor};
use tool_compiler_ir::{Effects, resolve_resource_template};

use crate::registry::{BUILTIN_ADAPTER, ToolCapabilities, ToolRegistry};

/// Executor of the built-in pure data tools.
pub struct BuiltinExecutor;

/// The tool names served by [`BuiltinExecutor`].
pub const BUILTIN_TOOLS: [&str; 11] = [
    "collect", "pick", "merge", "template", "map", "filter", "reduce", "flatten", "sort", "limit",
    "join",
];

#[async_trait]
impl ToolExecutor for BuiltinExecutor {
    async fn call(&self, tool: &str, input: Value) -> Result<Value, ToolExecutionError> {
        match tool {
            "collect" => Ok(input),
            "pick" => pick(&input),
            "merge" => merge(&input),
            "template" => template(&input),
            "map" => map_values(&input),
            "filter" => filter_values(&input),
            "reduce" => reduce_values(&input),
            "flatten" => flatten(&input),
            "sort" => sort_values(&input),
            "limit" => limit(&input),
            "join" => join(&input),
            other => Err(
                ToolExecutionError::new(format!("unknown builtin tool '{other}'"))
                    .with_code("unknown_tool"),
            ),
        }
    }
}

pub(crate) fn register_builtin_capabilities(registry: &mut ToolRegistry) {
    for tool in BUILTIN_TOOLS {
        let (description, schema) = builtin_metadata(tool);
        registry.register_adapter_tool_capabilities(
            BUILTIN_ADAPTER,
            tool,
            ToolCapabilities::new()
                .with_effects(Effects::pure())
                .with_description(description)
                .with_tags(["builtin", "transform", "data"])
                .with_input_schema(schema),
        );
    }
}

fn builtin_metadata(tool: &str) -> (&'static str, Value) {
    let items = || {
        serde_json::json!({
            "type": "object",
            "required": ["items"],
            "properties": { "items": { "type": "array" } }
        })
    };
    match tool {
        "collect" => (
            "Return resolved input unchanged",
            serde_json::json!({ "type": "object" }),
        ),
        "pick" => (
            "Extract a dot path from a JSON value",
            serde_json::json!({
                "type": "object",
                "required": ["value", "path"],
                "properties": {
                    "value": {},
                    "path": { "type": "string" }
                }
            }),
        ),
        "merge" => (
            "Shallow merge objects from left to right",
            serde_json::json!({
                "type": "object",
                "required": ["objects"],
                "properties": {
                    "objects": { "type": "array", "items": { "type": "object" } }
                }
            }),
        ),
        "template" => (
            "Interpolate scalar values into a string template",
            serde_json::json!({
                "type": "object",
                "required": ["template", "values"],
                "properties": {
                    "template": { "type": "string" },
                    "values": {}
                }
            }),
        ),
        "map" => (
            "Project a dot path from every array item",
            serde_json::json!({
                "type": "object",
                "required": ["items"],
                "properties": {
                    "items": { "type": "array" },
                    "path": { "type": "string" }
                }
            }),
        ),
        "filter" => (
            "Keep array items matching a truthy or equality predicate",
            serde_json::json!({
                "type": "object",
                "required": ["items", "where"],
                "properties": {
                    "items": { "type": "array" },
                    "where": {
                        "type": "object",
                        "required": ["path"],
                        "properties": {
                            "path": { "type": "string" },
                            "equals": {},
                            "not": { "type": "boolean" }
                        }
                    }
                }
            }),
        ),
        "reduce" => (
            "Reduce an array with sum, count, merge, or concat",
            serde_json::json!({
                "type": "object",
                "required": ["items", "op"],
                "properties": {
                    "items": { "type": "array" },
                    "op": { "enum": ["sum", "count", "merge", "concat"] }
                }
            }),
        ),
        "flatten" => ("Flatten one array level", items()),
        "sort" => (
            "Sort an array by an optional dot path",
            serde_json::json!({
                "type": "object",
                "required": ["items"],
                "properties": {
                    "items": { "type": "array" },
                    "path": { "type": "string" },
                    "descending": { "type": "boolean" }
                }
            }),
        ),
        "limit" => (
            "Slice an array with offset and limit",
            serde_json::json!({
                "type": "object",
                "required": ["items", "limit"],
                "properties": {
                    "items": { "type": "array" },
                    "limit": { "type": "integer" },
                    "offset": { "type": "integer" }
                }
            }),
        ),
        "join" => (
            "Join scalar array items into a string",
            serde_json::json!({
                "type": "object",
                "required": ["items"],
                "properties": {
                    "items": { "type": "array" },
                    "separator": { "type": "string" }
                }
            }),
        ),
        _ => (
            "Transform JSON data",
            serde_json::json!({ "type": "object" }),
        ),
    }
}

fn pick(input: &Value) -> Result<Value, ToolExecutionError> {
    let value = input
        .get("value")
        .ok_or_else(|| missing_field("pick", "value"))?;
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("pick", "path"))?;

    let mut current = value;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        current = match current {
            Value::Object(map) => map.get(segment),
            Value::Array(items) => segment
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get(index)),
            _ => None,
        }
        .ok_or_else(|| {
            ToolExecutionError::new(format!("pick: path segment '{segment}' not found"))
                .with_code("missing_path")
        })?;
    }
    Ok(current.clone())
}

fn merge(input: &Value) -> Result<Value, ToolExecutionError> {
    let objects = input
        .get("objects")
        .and_then(Value::as_array)
        .ok_or_else(|| missing_field("merge", "objects"))?;

    let mut merged = serde_json::Map::new();
    for object in objects {
        let Value::Object(map) = object else {
            return Err(ToolExecutionError::new(
                "merge: every element of 'objects' must be an object",
            )
            .with_code("invalid_input"));
        };
        for (key, value) in map {
            merged.insert(key.clone(), value.clone());
        }
    }
    Ok(Value::Object(merged))
}

fn template(input: &Value) -> Result<Value, ToolExecutionError> {
    let template = input
        .get("template")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("template", "template"))?;
    let values = input
        .get("values")
        .ok_or_else(|| missing_field("template", "values"))?;

    let rendered = resolve_resource_template(template, values);
    if rendered == template && template.contains('{') && template.contains('}') {
        return Err(ToolExecutionError::new(
            "template: placeholders could not be resolved from 'values'",
        )
        .with_code("invalid_input"));
    }
    Ok(Value::String(rendered))
}

fn map_values(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("map", input)?;
    let path = input.get("path").and_then(Value::as_str).unwrap_or("");
    let mapped = items
        .iter()
        .map(|item| {
            value_at_path(item, path)
                .cloned()
                .ok_or_else(|| missing_path("map", path))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(mapped))
}

fn filter_values(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("filter", input)?;
    let predicate = input
        .get("where")
        .and_then(Value::as_object)
        .ok_or_else(|| missing_field("filter", "where"))?;
    let path = predicate
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("filter.where", "path"))?;
    let equals = predicate.get("equals");
    let negate = predicate
        .get("not")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let filtered = items
        .iter()
        .filter(|item| {
            let matched = value_at_path(item, path).is_some_and(|value| {
                equals.map_or_else(|| truthy(value), |expected| value == expected)
            });
            matched != negate
        })
        .cloned()
        .collect();
    Ok(Value::Array(filtered))
}

fn reduce_values(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("reduce", input)?;
    let op = input
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("reduce", "op"))?;
    match op {
        "count" => Ok(Value::from(items.len())),
        "sum" => {
            let sum = items.iter().try_fold(0.0, |sum, item| {
                item.as_f64().map(|value| sum + value).ok_or_else(|| {
                    ToolExecutionError::new("reduce sum requires numeric items")
                        .with_code("invalid_input")
                })
            })?;
            serde_json::Number::from_f64(sum)
                .map(Value::Number)
                .ok_or_else(|| {
                    ToolExecutionError::new("reduce sum produced a non-finite number")
                        .with_code("invalid_input")
                })
        }
        "merge" => merge(&serde_json::json!({ "objects": items })),
        "concat" => Ok(Value::Array(
            items
                .iter()
                .flat_map(|item| match item {
                    Value::Array(values) => values.clone(),
                    value => vec![value.clone()],
                })
                .collect(),
        )),
        other => Err(
            ToolExecutionError::new(format!("reduce: unsupported op '{other}'"))
                .with_code("invalid_input"),
        ),
    }
}

fn flatten(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("flatten", input)?;
    Ok(Value::Array(
        items
            .iter()
            .flat_map(|item| match item {
                Value::Array(values) => values.clone(),
                value => vec![value.clone()],
            })
            .collect(),
    ))
}

fn sort_values(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("sort", input)?;
    let path = input.get("path").and_then(Value::as_str).unwrap_or("");
    let descending = input
        .get("descending")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut sorted = items.to_vec();
    sorted.sort_by(|left, right| {
        let left = value_at_path(left, path).unwrap_or(&Value::Null);
        let right = value_at_path(right, path).unwrap_or(&Value::Null);
        let order = compare_json(left, right);
        if descending { order.reverse() } else { order }
    });
    Ok(Value::Array(sorted))
}

fn limit(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("limit", input)?;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| missing_field("limit", "limit"))?;
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(0);
    Ok(Value::Array(
        items.iter().skip(offset).take(limit).cloned().collect(),
    ))
}

fn join(input: &Value) -> Result<Value, ToolExecutionError> {
    let items = input_items("join", input)?;
    let separator = input.get("separator").and_then(Value::as_str).unwrap_or("");
    let values = items
        .iter()
        .map(|item| match item {
            Value::String(value) => Ok(value.clone()),
            Value::Null | Value::Bool(_) | Value::Number(_) => Ok(item.to_string()),
            _ => Err(ToolExecutionError::new(
                "join requires string, number, boolean, or null items",
            )
            .with_code("invalid_input")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::String(values.join(separator)))
}

fn input_items<'a>(tool: &str, input: &'a Value) -> Result<&'a [Value], ToolExecutionError> {
    input
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| missing_field(tool, "items"))
}

fn value_at_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(values) => values.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

fn compare_json(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left
            .as_f64()
            .partial_cmp(&right.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::String(left), Value::String(right)) => left.cmp(right),
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        _ => left.to_string().cmp(&right.to_string()),
    }
}

fn missing_path(tool: &str, path: &str) -> ToolExecutionError {
    ToolExecutionError::new(format!("{tool}: path '{path}' not found")).with_code("missing_path")
}

fn missing_field(tool: &str, field: &str) -> ToolExecutionError {
    ToolExecutionError::new(format!("{tool}: missing field '{field}'")).with_code("invalid_input")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn collect_echoes_resolved_input() {
        let output = BuiltinExecutor
            .call("collect", json!({ "a": 1, "b": [2] }))
            .await
            .unwrap();

        assert_eq!(output, json!({ "a": 1, "b": [2] }));
    }

    #[tokio::test]
    async fn pick_extracts_paths_across_objects_and_arrays() {
        let output = BuiltinExecutor
            .call(
                "pick",
                json!({ "value": { "items": [{ "id": 7 }] }, "path": "items.0.id" }),
            )
            .await
            .unwrap();

        assert_eq!(output, json!(7));
    }

    #[tokio::test]
    async fn merge_shallow_merges_left_to_right() {
        let output = BuiltinExecutor
            .call(
                "merge",
                json!({ "objects": [{ "a": 1, "b": 1 }, { "b": 2 }] }),
            )
            .await
            .unwrap();

        assert_eq!(output, json!({ "a": 1, "b": 2 }));
    }

    #[tokio::test]
    async fn template_interpolates_scalars() {
        let output = BuiltinExecutor
            .call(
                "template",
                json!({ "template": "Hi {user.name}", "values": { "user": { "name": "Ada" } } }),
            )
            .await
            .unwrap();

        assert_eq!(output, json!("Hi Ada"));
    }

    #[tokio::test]
    async fn unknown_builtin_tool_errors() {
        let error = BuiltinExecutor.call("nope", json!({})).await.unwrap_err();

        assert_eq!(error.code.as_deref(), Some("unknown_tool"));
    }

    #[tokio::test]
    async fn builtin_tools_reject_malformed_inputs() {
        for (tool, input, code) in [
            ("pick", json!({ "path": "x" }), "invalid_input"),
            ("pick", json!({ "value": {} }), "invalid_input"),
            (
                "pick",
                json!({ "value": { "a": 1 }, "path": "missing" }),
                "missing_path",
            ),
            (
                "pick",
                json!({ "value": [1], "path": "not_an_index" }),
                "missing_path",
            ),
            ("merge", json!({}), "invalid_input"),
            ("merge", json!({ "objects": [1] }), "invalid_input"),
            ("template", json!({ "values": {} }), "invalid_input"),
            ("template", json!({ "template": "x" }), "invalid_input"),
            (
                "template",
                json!({ "template": "{missing}", "values": {} }),
                "invalid_input",
            ),
            ("map", json!({}), "invalid_input"),
            ("filter", json!({ "items": [] }), "invalid_input"),
            (
                "reduce",
                json!({ "items": [], "op": "unknown" }),
                "invalid_input",
            ),
            ("limit", json!({ "items": [] }), "invalid_input"),
            ("join", json!({ "items": [{}] }), "invalid_input"),
        ] {
            let error = BuiltinExecutor.call(tool, input.clone()).await.unwrap_err();
            assert_eq!(error.code.as_deref(), Some(code), "{tool} {input}");
        }
    }

    #[tokio::test]
    async fn pick_walks_empty_paths_to_the_whole_value() {
        let output = BuiltinExecutor
            .call("pick", json!({ "value": { "a": 1 }, "path": "" }))
            .await
            .unwrap();

        assert_eq!(output, json!({ "a": 1 }));
    }

    #[tokio::test]
    async fn expression_vm_composes_common_result_transforms() {
        let filtered = BuiltinExecutor
            .call(
                "filter",
                json!({
                    "items": [
                        { "name": "b", "ok": true, "score": 2 },
                        { "name": "a", "ok": false, "score": 3 },
                        { "name": "c", "ok": true, "score": 1 }
                    ],
                    "where": { "path": "ok", "equals": true }
                }),
            )
            .await
            .unwrap();
        let sorted = BuiltinExecutor
            .call(
                "sort",
                json!({ "items": filtered, "path": "score", "descending": true }),
            )
            .await
            .unwrap();
        let names = BuiltinExecutor
            .call("map", json!({ "items": sorted, "path": "name" }))
            .await
            .unwrap();
        let joined = BuiltinExecutor
            .call("join", json!({ "items": names, "separator": "," }))
            .await
            .unwrap();

        assert_eq!(joined, json!("b,c"));
        assert_eq!(
            BuiltinExecutor
                .call("reduce", json!({ "items": [1, 2, 3], "op": "sum" }))
                .await
                .unwrap(),
            json!(6.0)
        );
        assert_eq!(
            BuiltinExecutor
                .call(
                    "limit",
                    json!({ "items": [1, 2, 3], "offset": 1, "limit": 1 })
                )
                .await
                .unwrap(),
            json!([2])
        );
    }
}
