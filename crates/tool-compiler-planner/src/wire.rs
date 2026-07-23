//! Compact model-facing wire plan.
//!
//! The canonical [`tool_compiler_ir::Plan`] remains the debuggable internal
//! IR. Models receive a retrieved catalog of numeric tool handles and emit a
//! [`WirePlan`] containing only fresh arguments, dependencies, and outputs.
//! Lowering restores trusted adapter/effect metadata from the catalog.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tool_compiler_ir::{Node, Plan, ValueRef, When, validate_node_id};

use crate::catalog::ToolCatalog;

/// Current compact wire protocol version.
pub const WIRE_VERSION: u8 = 1;

/// Compact model-authored program lowered into a canonical plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePlan {
    /// Wire protocol version.
    #[serde(rename = "v")]
    pub version: u8,
    /// Catalog fingerprint.
    #[serde(rename = "c")]
    pub catalog: String,
    /// Optional program label.
    #[serde(rename = "m", default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Program nodes.
    #[serde(rename = "n", default)]
    pub nodes: Vec<WireNode>,
    /// Named output refs. `node.path` is shorthand for
    /// `node.output.path`.
    #[serde(rename = "o", default)]
    pub outputs: BTreeMap<String, String>,
}

/// One compact program node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNode {
    /// Node id.
    #[serde(rename = "i")]
    pub id: String,
    /// Numeric catalog tool handle.
    #[serde(rename = "t")]
    pub tool: u16,
    /// Fresh call arguments. `{"$":"node.path"}` is a compact reference.
    #[serde(rename = "a", default = "empty_object")]
    pub input: Value,
    /// Explicit ordering dependencies.
    #[serde(rename = "d", default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Dynamic fan-out source.
    #[serde(rename = "e", default, skip_serializing_if = "Option::is_none")]
    pub for_each: Option<String>,
    /// Runtime condition.
    #[serde(rename = "w", default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WireWhen>,
}

/// Compact runtime condition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWhen {
    /// Value reference.
    #[serde(rename = "r")]
    pub target: String,
    /// Optional equality value; absence means truthiness.
    #[serde(rename = "e", default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
    /// Invert the verdict.
    #[serde(rename = "n", default, skip_serializing_if = "std::ops::Not::not")]
    pub not: bool,
}

/// Lowers a compact model program using only host-owned catalog metadata.
pub fn compile_wire_plan(wire: WirePlan, catalog: &ToolCatalog) -> Result<Plan, WireError> {
    if wire.version != WIRE_VERSION {
        return Err(WireError::UnsupportedVersion(wire.version));
    }
    if wire.catalog != catalog.id() {
        return Err(WireError::CatalogMismatch {
            expected: catalog.id().to_owned(),
            actual: wire.catalog,
        });
    }

    let mut plan = Plan::new();
    plan.name = wire.name;
    let mut seen_nodes = BTreeSet::new();
    for wire_node in wire.nodes {
        validate_node_id(&wire_node.id).map_err(|error| WireError::InvalidNode {
            node: wire_node.id.clone(),
            message: error.to_string(),
        })?;
        if !seen_nodes.insert(wire_node.id.clone()) {
            return Err(WireError::DuplicateNode(wire_node.id));
        }
        let entry = catalog
            .entry(wire_node.tool)
            .ok_or(WireError::UnknownToolId(wire_node.tool))?;
        if let Some(existing) = plan.tools.get(&entry.name)
            && existing != &entry.spec
        {
            return Err(WireError::AmbiguousToolName(entry.name.clone()));
        }
        plan.tools.insert(entry.name.clone(), entry.spec.clone());
        plan.nodes.push(Node {
            id: wire_node.id,
            tool: entry.name.clone(),
            input: expand_compact_refs(wire_node.input)?,
            depends_on: wire_node.depends_on,
            for_each: wire_node
                .for_each
                .map(|value| parse_ref(&value))
                .transpose()?,
            when: wire_node
                .when
                .map(|when| {
                    Ok::<_, WireError>(When {
                        target: parse_ref(&when.target)?,
                        equals: when.equals,
                        not: when.not,
                    })
                })
                .transpose()?,
        });
    }
    plan.outputs = wire
        .outputs
        .into_iter()
        .map(|(name, value)| Ok((name, parse_ref(&value)?)))
        .collect::<Result<_, WireError>>()?;
    Ok(plan)
}

/// Compact wire/catalog failures.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WireError {
    /// Unsupported wire protocol version.
    #[error("unsupported wire version '{0}'")]
    UnsupportedVersion(u8),
    /// Program was authored against another catalog.
    #[error("catalog mismatch: expected '{expected}', got '{actual}'")]
    CatalogMismatch {
        /// Active catalog id.
        expected: String,
        /// Program catalog id.
        actual: String,
    },
    /// Numeric tool handle does not exist.
    #[error("unknown catalog tool id '{0}'")]
    UnknownToolId(u16),
    /// Two catalog entries bind the same adapter/tool pair.
    #[error("duplicate catalog tool '{adapter}:{tool}'")]
    DuplicateCatalogTool {
        /// Adapter name.
        adapter: String,
        /// Tool name.
        tool: String,
    },
    /// Catalog exceeds the u16 wire handle space.
    #[error("catalog has {0} tools; maximum is 65536")]
    CatalogTooLarge(usize),
    /// One program cannot currently bind the same dispatch name to different
    /// adapters.
    #[error("program uses ambiguous tool name '{0}' from multiple adapters")]
    AmbiguousToolName(String),
    /// Duplicate node id.
    #[error("duplicate wire node id '{0}'")]
    DuplicateNode(String),
    /// Invalid node id.
    #[error("wire node '{node}' has an invalid id: {message}")]
    InvalidNode {
        /// Offending node.
        node: String,
        /// Validation detail.
        message: String,
    },
    /// Invalid compact or canonical reference.
    #[error("invalid wire reference '{value}': {message}")]
    InvalidRef {
        /// Offending reference.
        value: String,
        /// Parse detail.
        message: String,
    },
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn parse_ref(value: &str) -> Result<ValueRef, WireError> {
    let canonical = if value.contains(".output") {
        value.to_owned()
    } else if let Some((node, path)) = value.split_once('.') {
        format!("{node}.output.{path}")
    } else {
        format!("{value}.output")
    };
    canonical.parse().map_err(
        |error: tool_compiler_ir::RefParseError| WireError::InvalidRef {
            value: value.to_owned(),
            message: error.to_string(),
        },
    )
}

fn expand_compact_refs(value: Value) -> Result<Value, WireError> {
    match value {
        Value::Object(mut map) => {
            if map.len() == 1 {
                if let Some(reference) = map.remove("$") {
                    let reference = reference.as_str().ok_or_else(|| WireError::InvalidRef {
                        value: reference.to_string(),
                        message: "compact '$' reference must be a string".into(),
                    })?;
                    return Ok(json!({ "$ref": parse_ref(reference)?.to_string() }));
                }
                if map.contains_key("$literal") {
                    return Ok(Value::Object(map));
                }
            }
            map.into_iter()
                .map(|(key, value)| Ok((key, expand_compact_refs(value)?)))
                .collect::<Result<Map<_, _>, _>>()
                .map(Value::Object)
        }
        Value::Array(values) => values
            .into_iter()
            .map(expand_compact_refs)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        scalar => Ok(scalar),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tool_compiler_ir::{Effects, ToolSpec};

    use super::*;
    use crate::catalog::CatalogSource;

    fn catalog() -> ToolCatalog {
        ToolCatalog::compile(
            "repo",
            vec![
                CatalogSource::new(
                    "read_file",
                    ToolSpec::new("fs").with_effects(Effects::read_only(["file:{path}"])),
                )
                .with_description("Read a repository file")
                .with_input_schema(json!({
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "start": { "type": "integer" }
                    }
                }))
                .with_tags(["filesystem", "read"]),
                CatalogSource::new(
                    "search",
                    ToolSpec::new("code").with_effects(Effects::read_only(["repo"])),
                )
                .with_description("Search code symbols"),
            ],
        )
        .unwrap()
    }

    #[test]
    fn catalog_ids_are_deterministic_and_retrieval_is_compact() {
        let first = catalog();
        let second = catalog();
        assert_eq!(first.id(), second.id());

        let found = first.retrieve("read repository file", 5);
        assert_eq!(found.catalog, first.id());
        assert_eq!(found.tools[0].name, "read_file");
        assert_eq!(found.tools[0].arguments, "(path!:string,start?:int)");
        assert!(!serde_json::to_string(&found).unwrap().contains("effects"));
    }

    #[test]
    fn wire_plan_lowers_ids_refs_and_trusted_specs() {
        let catalog = catalog();
        let read_id = catalog
            .entries()
            .iter()
            .find(|entry| entry.name == "read_file")
            .unwrap()
            .id;
        let search_id = catalog
            .entries()
            .iter()
            .find(|entry| entry.name == "search")
            .unwrap()
            .id;
        let wire: WirePlan = serde_json::from_value(json!({
            "v": 1,
            "c": catalog.id(),
            "n": [
                { "i": "s", "t": search_id, "a": { "q": "Runtime" } },
                { "i": "r", "t": read_id, "a": { "path": { "$": "s.path" } } }
            ],
            "o": { "result": "r" }
        }))
        .unwrap();

        let plan = compile_wire_plan(wire, &catalog).unwrap();

        assert_eq!(plan.nodes[1].input["path"]["$ref"], "s.output.path");
        assert_eq!(plan.outputs["result"].to_string(), "r.output");
        assert_eq!(plan.tools["read_file"].adapter, "fs");
        assert!(plan.tools["read_file"].effects.as_ref().unwrap().cacheable);
    }

    #[test]
    fn wire_plan_rejects_stale_catalog_and_unknown_handles() {
        let catalog = catalog();
        let stale = WirePlan {
            version: WIRE_VERSION,
            catalog: "repo@stale".into(),
            name: None,
            nodes: Vec::new(),
            outputs: BTreeMap::new(),
        };
        assert!(matches!(
            compile_wire_plan(stale, &catalog),
            Err(WireError::CatalogMismatch { .. })
        ));

        let unknown = WirePlan {
            version: WIRE_VERSION,
            catalog: catalog.id().into(),
            name: None,
            nodes: vec![WireNode {
                id: "a".into(),
                tool: u16::MAX,
                input: json!({}),
                depends_on: Vec::new(),
                for_each: None,
                when: None,
            }],
            outputs: BTreeMap::new(),
        };
        assert_eq!(
            compile_wire_plan(unknown, &catalog).unwrap_err(),
            WireError::UnknownToolId(u16::MAX)
        );
    }

    #[test]
    fn wire_plan_rejects_bad_versions_nodes_and_ambiguous_names() {
        let catalog = catalog();
        let bad_version: WirePlan = serde_json::from_value(json!({
            "v": 9, "c": catalog.id(), "n": [], "o": {}
        }))
        .unwrap();
        assert_eq!(
            compile_wire_plan(bad_version, &catalog).unwrap_err(),
            WireError::UnsupportedVersion(9)
        );

        let read_id = catalog
            .entries()
            .iter()
            .find(|entry| entry.name == "read_file")
            .unwrap()
            .id;
        let invalid: WirePlan = serde_json::from_value(json!({
            "v": 1, "c": catalog.id(),
            "n": [{"i": "", "t": read_id}]
        }))
        .unwrap();
        assert!(matches!(
            compile_wire_plan(invalid, &catalog),
            Err(WireError::InvalidNode { .. })
        ));

        let duplicate: WirePlan = serde_json::from_value(json!({
            "v": 1, "c": catalog.id(),
            "n": [
                {"i": "same", "t": read_id},
                {"i": "same", "t": read_id}
            ]
        }))
        .unwrap();
        assert_eq!(
            compile_wire_plan(duplicate, &catalog).unwrap_err(),
            WireError::DuplicateNode("same".into())
        );

        let ambiguous = ToolCatalog::compile(
            "ambiguous",
            vec![
                CatalogSource::new("same", ToolSpec::new("one")),
                CatalogSource::new("same", ToolSpec::new("two")),
            ],
        )
        .unwrap();
        let ambiguous_plan: WirePlan = serde_json::from_value(json!({
            "v": 1, "c": ambiguous.id(),
            "n": [
                {"i": "one", "t": 0},
                {"i": "two", "t": 1}
            ]
        }))
        .unwrap();
        assert_eq!(
            compile_wire_plan(ambiguous_plan, &ambiguous).unwrap_err(),
            WireError::AmbiguousToolName("same".into())
        );
    }

    #[test]
    fn wire_plan_lowers_conditions_fanout_literals_and_nested_refs() {
        let catalog = catalog();
        let search_id = catalog
            .entries()
            .iter()
            .find(|entry| entry.name == "search")
            .unwrap()
            .id;
        let wire: WirePlan = serde_json::from_value(json!({
            "v": 1,
            "c": catalog.id(),
            "m": "control flow",
            "n": [{
                "i": "transform",
                "t": search_id,
                "a": {
                    "nested": [{"$": "seed.output.items"}, 7],
                    "literal": {"$literal": {"$": "not-a-reference"}}
                },
                "e": "seed.items",
                "w": {"r": "gate.output", "e": true, "n": true}
            }],
            "o": {"result": "transform.output.value"}
        }))
        .unwrap();

        let plan = compile_wire_plan(wire, &catalog).unwrap();
        let node = &plan.nodes[0];
        assert_eq!(
            node.for_each.as_ref().unwrap().to_string(),
            "seed.output.items"
        );
        assert_eq!(
            node.when.as_ref().unwrap().target.to_string(),
            "gate.output"
        );
        assert!(node.when.as_ref().unwrap().not);
        assert_eq!(node.input["nested"][0]["$ref"], "seed.output.items");
        assert_eq!(node.input["literal"]["$literal"]["$"], "not-a-reference");
    }

    #[test]
    fn wire_plan_rejects_malformed_references() {
        let catalog = catalog();
        let search_id = catalog
            .entries()
            .iter()
            .find(|entry| entry.name == "search")
            .unwrap()
            .id;
        let non_string: WirePlan = serde_json::from_value(json!({
            "v": 1, "c": catalog.id(),
            "n": [{"i": "a", "t": search_id, "a": {"value": {"$": 3}}}]
        }))
        .unwrap();
        assert!(matches!(
            compile_wire_plan(non_string, &catalog),
            Err(WireError::InvalidRef { .. })
        ));

        let bad_output: WirePlan = serde_json::from_value(json!({
            "v": 1, "c": catalog.id(), "n": [], "o": {"bad": ".missing"}
        }))
        .unwrap();
        assert!(matches!(
            compile_wire_plan(bad_output, &catalog),
            Err(WireError::InvalidRef { .. })
        ));
    }
}
