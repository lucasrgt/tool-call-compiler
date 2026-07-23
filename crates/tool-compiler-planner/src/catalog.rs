//! Trusted catalog compilation, retrieval, and schema shorthand.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tool_compiler_ir::{ToolSpec, canonical_json_string};

use crate::wire::WireError;

/// Host-owned source metadata used to compile a deterministic catalog.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CatalogSource {
    /// Actual tool name passed to the adapter.
    pub name: String,
    /// Trusted canonical tool declaration.
    pub spec: ToolSpec,
    /// Human description used for retrieval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Input JSON Schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
    /// Output JSON Schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// Retrieval hints.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub tags: BTreeSet<String>,
}

impl CatalogSource {
    /// Creates a source from an actual tool name and trusted spec.
    pub fn new(name: impl Into<String>, spec: ToolSpec) -> Self {
        Self {
            name: name.into(),
            spec,
            description: None,
            input_schema: None,
            output_schema: None,
            tags: BTreeSet::new(),
        }
    }

    /// Attaches a human description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Attaches an input schema.
    pub fn with_input_schema(mut self, schema: Value) -> Self {
        self.input_schema = Some(schema);
        self
    }

    /// Attaches an output schema.
    pub fn with_output_schema(mut self, schema: Value) -> Self {
        self.output_schema = Some(schema);
        self
    }

    /// Attaches retrieval tags.
    pub fn with_tags(mut self, tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.tags = tags.into_iter().map(Into::into).collect();
        self
    }
}

/// One trusted tool in a compiled catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    /// Stable numeric handle used by wire plans.
    pub id: u16,
    /// Actual adapter tool name.
    pub name: String,
    /// Trusted canonical declaration.
    pub spec: ToolSpec,
    /// Human description.
    pub description: Option<String>,
    /// Input JSON Schema.
    pub input_schema: Option<Value>,
    /// Output JSON Schema.
    pub output_schema: Option<Value>,
    /// Retrieval hints.
    pub tags: BTreeSet<String>,
}

/// Deterministic host-owned catalog. The id fingerprints its full contents.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCatalog {
    id: String,
    entries: Vec<CatalogEntry>,
}

impl ToolCatalog {
    /// Sorts and fingerprints sources, assigning stable numeric handles.
    pub fn compile(
        namespace: impl AsRef<str>,
        mut sources: Vec<CatalogSource>,
    ) -> Result<Self, WireError> {
        sources.sort_by(|left, right| {
            (&left.spec.adapter, &left.name).cmp(&(&right.spec.adapter, &right.name))
        });
        for pair in sources.windows(2) {
            if pair[0].name == pair[1].name && pair[0].spec.adapter == pair[1].spec.adapter {
                return Err(WireError::DuplicateCatalogTool {
                    adapter: pair[0].spec.adapter.clone(),
                    tool: pair[0].name.clone(),
                });
            }
        }
        if sources.len() > usize::from(u16::MAX) + 1 {
            return Err(WireError::CatalogTooLarge(sources.len()));
        }

        let canonical = canonical_json_string(
            &serde_json::to_value((&namespace.as_ref(), &sources))
                .expect("catalog sources serialize"),
        );
        let id = format!(
            "{}@{:016x}",
            namespace.as_ref(),
            fnv1a(canonical.as_bytes())
        );
        let entries = sources
            .into_iter()
            .enumerate()
            .map(|(index, source)| CatalogEntry {
                id: u16::try_from(index).expect("catalog size checked"),
                name: source.name,
                spec: source.spec,
                description: source.description,
                input_schema: source.input_schema,
                output_schema: source.output_schema,
                tags: source.tags,
            })
            .collect();
        Ok(Self { id, entries })
    }

    /// Fingerprinted catalog id required by every wire plan.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Trusted catalog entries in numeric-id order.
    pub fn entries(&self) -> &[CatalogEntry] {
        &self.entries
    }

    /// Retrieves a token-tight catalog slice while preserving global ids.
    pub fn retrieve(&self, query: &str, limit: usize) -> CompactCatalog {
        let terms = terms(query);
        let mut ranked: Vec<(u32, &CatalogEntry)> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let score = retrieval_score(entry, &terms);
                (terms.is_empty() || score > 0).then_some((score, entry))
            })
            .collect();
        ranked.sort_by_key(|(score, entry)| (Reverse(*score), entry.id));

        CompactCatalog {
            catalog: self.id.clone(),
            tools: ranked
                .into_iter()
                .take(limit.clamp(1, 64))
                .map(|(_, entry)| CompactTool {
                    id: entry.id,
                    name: entry.name.clone(),
                    description: entry.description.clone(),
                    arguments: entry
                        .input_schema
                        .as_ref()
                        .map(compact_schema)
                        .unwrap_or_else(|| "(object)".to_owned()),
                })
                .collect(),
        }
    }

    pub(crate) fn entry(&self, id: u16) -> Option<&CatalogEntry> {
        self.entries
            .get(usize::from(id))
            .filter(|entry| entry.id == id)
    }
}

/// Retrieved model-facing catalog slice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactCatalog {
    /// Catalog fingerprint; copy into [`crate::WirePlan::catalog`].
    #[serde(rename = "c")]
    pub catalog: String,
    /// Selected tool handles.
    #[serde(rename = "t")]
    pub tools: Vec<CompactTool>,
}

/// One compact model-facing tool declaration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactTool {
    /// Numeric tool handle.
    #[serde(rename = "i")]
    pub id: u16,
    /// Actual tool name.
    #[serde(rename = "n")]
    pub name: String,
    /// Short description.
    #[serde(rename = "d", default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Schema compiled to a compact textual signature.
    #[serde(rename = "a")]
    pub arguments: String,
}

fn terms(value: &str) -> Vec<String> {
    value
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn retrieval_score(entry: &CatalogEntry, query: &[String]) -> u32 {
    let name = entry.name.to_lowercase();
    let adapter = entry.spec.adapter.to_lowercase();
    let description = entry.description.as_deref().unwrap_or("").to_lowercase();
    let tags = entry
        .tags
        .iter()
        .map(|tag| tag.to_lowercase())
        .collect::<Vec<_>>();

    query
        .iter()
        .map(|term| {
            let mut score = 0;
            if name == *term {
                score += 80;
            } else if name.contains(term) {
                score += 30;
            }
            if tags.iter().any(|tag| tag == term) {
                score += 24;
            } else if tags.iter().any(|tag| tag.contains(term)) {
                score += 12;
            }
            if adapter.contains(term) {
                score += 8;
            }
            if description.contains(term) {
                score += 5;
            }
            score
        })
        .sum()
}

fn compact_schema(schema: &Value) -> String {
    let mut rendered = render_schema(schema, 0);
    if rendered.chars().count() > 512 {
        rendered = rendered.chars().take(511).collect();
        rendered.push('…');
    }
    rendered
}

fn render_schema(schema: &Value, depth: usize) -> String {
    if depth > 4 {
        return "json".into();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("|");
    }
    if let Some(variants) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
    {
        return variants
            .iter()
            .map(|variant| render_schema(variant, depth + 1))
            .collect::<Vec<_>>()
            .join("|");
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") | None if schema.get("properties").is_some() => {
            let required: BTreeSet<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let fields = schema
                .get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, field)| {
                    let marker = if required.contains(name.as_str()) {
                        "!"
                    } else {
                        "?"
                    };
                    format!("{name}{marker}:{}", render_schema(field, depth + 1))
                })
                .collect::<Vec<_>>();
            format!("({})", fields.join(","))
        }
        Some("array") => format!(
            "[{}]",
            schema
                .get("items")
                .map(|items| render_schema(items, depth + 1))
                .unwrap_or_else(|| "json".into())
        ),
        Some("integer") => "int".into(),
        Some("number") => "number".into(),
        Some("boolean") => "bool".into(),
        Some("null") => "null".into(),
        Some(kind) => kind.to_owned(),
        None => "json".into(),
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn source(name: &str, adapter: &str) -> CatalogSource {
        CatalogSource::new(name, ToolSpec::new(adapter))
    }

    #[test]
    fn builders_preserve_host_metadata_and_duplicate_bindings_fail() {
        let output = json!({"type": "string"});
        let entry = source("read", "fs")
            .with_description("Read a file")
            .with_input_schema(json!({"type": "object"}))
            .with_output_schema(output.clone())
            .with_tags(["read", "filesystem"]);
        assert_eq!(entry.output_schema, Some(output));
        assert_eq!(entry.tags.len(), 2);

        let error = ToolCatalog::compile(
            "duplicate",
            vec![source("same", "fs"), source("same", "fs")],
        )
        .unwrap_err();
        assert_eq!(
            error,
            WireError::DuplicateCatalogTool {
                adapter: "fs".into(),
                tool: "same".into(),
            }
        );
    }

    #[test]
    fn retrieval_scores_every_hint_and_handles_empty_or_missing_queries() {
        let catalog = ToolCatalog::compile(
            "ranking",
            vec![
                source("read_file", "filesystem")
                    .with_description("Open repository contents")
                    .with_tags(["source-code"]),
                source("search", "index")
                    .with_description("Find symbols")
                    .with_tags(["code-search"]),
                source("ping", "network"),
            ],
        )
        .unwrap();

        assert_eq!(catalog.retrieve("", 0).tools.len(), 1);
        assert_eq!(catalog.retrieve("read", 5).tools[0].name, "read_file");
        assert_eq!(catalog.retrieve("source", 5).tools[0].name, "read_file");
        assert_eq!(catalog.retrieve("filesystem", 5).tools[0].name, "read_file");
        assert_eq!(catalog.retrieve("repository", 5).tools[0].name, "read_file");
        assert!(catalog.retrieve("unrelated", 5).tools.is_empty());
        assert_eq!(catalog.retrieve("ping", 100).tools[0].arguments, "(object)");
    }

    #[test]
    fn schema_shorthand_covers_json_schema_shapes_and_caps_size() {
        assert_eq!(
            render_schema(&json!({"enum": ["a", "b"]}), 0),
            "\"a\"|\"b\""
        );
        assert_eq!(
            render_schema(
                &json!({"oneOf": [{"type": "integer"}, {"type": "boolean"}]}),
                0
            ),
            "int|bool"
        );
        assert_eq!(
            render_schema(&json!({"anyOf": [{"type": "number"}, {"type": "null"}]}), 0),
            "number|null"
        );
        assert_eq!(render_schema(&json!({"type": "array"}), 0), "[json]");
        assert_eq!(
            render_schema(&json!({"type": "array", "items": {"type": "string"}}), 0),
            "[string]"
        );
        assert_eq!(render_schema(&json!({"type": "custom"}), 0), "custom");
        assert_eq!(render_schema(&json!({}), 0), "json");
        assert_eq!(render_schema(&json!({"type": "string"}), 5), "json");

        let long_properties = (0..100)
            .map(|index| (format!("field_{index:03}"), json!({"type": "string"})))
            .collect::<serde_json::Map<_, _>>();
        let compact = compact_schema(&json!({
            "type": "object",
            "properties": long_properties
        }));
        assert_eq!(compact.chars().count(), 512);
        assert!(compact.ends_with('…'));
    }
}
