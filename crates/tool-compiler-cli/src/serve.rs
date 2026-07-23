//! The compiler as an MCP stdio server.
//!
//! The default model surface is deliberately small:
//!
//! - `retrieve_compiled_tools` returns a relevant compact catalog slice.
//! - `run_compiled_program` lowers one compact wire program through the
//!   trusted catalog and executes its complete graph.
//!
//! Legacy graph/intent/recipe tools remain callable for compatibility but
//! are not advertised in `tools/list`; their model-authored plans execute
//! only when every tool has registry-authoritative capabilities.
//!
//! Robustness rules: malformed JSON gets a `-32700` response instead of
//! killing the server; requests are handled concurrently; notifications are
//! ignored; `ping` is supported; failures of the *plan* come back as tool
//! results with `isError: true` and the partial `RunResult` in
//! `structuredContent` — never as protocol errors.
//!
//! Recursion guard: the server reads [`DEPTH_ENV_VAR`] (set by the MCP
//! adapter when it spawns children) and refuses `tools/call` beyond depth 2.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tool_compiler_adapter_mcp::DEPTH_ENV_VAR;
use tool_compiler_ir::{Plan, ToolSpec};
use tool_compiler_optimizer::explain;
use tool_compiler_planner::{
    CatalogSource, IntentPlan, RecipePlan, ToolCatalog, WirePlan, compile_intent,
    compile_recipe_with_params, compile_wire_plan,
};
use tool_compiler_runtime::{ErrorMode, OutputProjection, ResultMode, RunConfig, Runtime};

use crate::CliError;

/// Model-visible tool names served (and blocked inside the runtime to stop
/// self-recursion through a misconfigured adapter).
pub const SERVED_TOOLS: [&str; 6] = [
    "retrieve_compiled_tools",
    "run_compiled_program",
    "run_compiled_tool_graph",
    "run_compiled_tool_intent",
    "run_compiled_tool_recipe",
    "explain_tool_plan",
];

/// Maximum nested compiler depth allowed for `tools/call`.
pub const MAX_DEPTH: u32 = 2;

/// Server state shared across concurrent requests.
pub struct ServeState {
    runtime: Runtime,
    catalog: ToolCatalog,
    depth: u32,
}

impl ServeState {
    /// Wraps a runtime, reading the composition depth from the environment.
    pub fn new(runtime: Runtime) -> Self {
        let depth = std::env::var(DEPTH_ENV_VAR)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let catalog = catalog_from_runtime(&runtime);
        Self {
            runtime,
            catalog,
            depth,
        }
    }

    #[cfg(test)]
    fn with_depth(runtime: Runtime, depth: u32) -> Self {
        let catalog = catalog_from_runtime(&runtime);
        Self {
            runtime,
            catalog,
            depth,
        }
    }
}

/// Serves MCP over stdio until stdin closes.
pub async fn serve(runtime: Runtime) -> Result<(), CliError> {
    let state = Arc::new(ServeState::new(runtime));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<String>();

    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = receiver.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdout.write_all(b"\n").await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    });

    eprintln!("tool-compiler serve-mcp ready (depth {})", state.depth);
    serve_lines(state, BufReader::new(tokio::io::stdin()), sender).await;
    let _ = writer.await;
    Ok(())
}

/// Reads JSON-RPC lines from `reader` until EOF, handling each request
/// concurrently and pushing responses into `sender`.
pub(crate) async fn serve_lines<R>(
    state: Arc<ServeState>,
    reader: R,
    sender: tokio::sync::mpsc::UnboundedSender<String>,
) where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut lines = reader.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let state = state.clone();
        let sender = sender.clone();
        tokio::spawn(async move {
            if let Some(response) = handle_line(&state, &line).await
                && let Ok(serialized) = serde_json::to_string(&response)
            {
                let _ = sender.send(serialized);
            }
        });
    }
}

/// Handles one raw input line; malformed JSON produces a parse-error
/// response instead of terminating the server.
pub async fn handle_line(state: &ServeState, line: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(message) => handle_message(state, message).await,
        Err(error) => Some(jsonrpc_error(
            Value::Null,
            -32700,
            format!("parse error: {error}"),
        )),
    }
}

/// Handles one JSON-RPC message.
pub async fn handle_message(state: &ServeState, message: Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");

    match method {
        "initialize" => Some(jsonrpc_result(id, initialize_result(message.get("params")))),
        "ping" => Some(jsonrpc_result(id, json!({}))),
        "tools/list" => Some(jsonrpc_result(id, tools_list())),
        "tools/call" => Some(jsonrpc_result(id, call_tool(state, &message).await)),
        other => Some(jsonrpc_error(
            id,
            -32601,
            format!("unknown method '{other}'"),
        )),
    }
}

fn initialize_result(params: Option<&Value>) -> Value {
    // Echo the client's revision when it looks like a dated MCP revision;
    // otherwise answer with ours.
    let requested = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .filter(|version| {
            version.len() == 10 && version.chars().filter(|c| *c == '-').count() == 2
        });
    json!({
        "protocolVersion": requested.unwrap_or(tool_compiler_adapter_mcp::PROTOCOL_VERSION),
        "capabilities": {
            "tools": { "listChanged": false }
        },
        "serverInfo": {
            "name": "tool-call-compiler",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn run_options_properties() -> serde_json::Map<String, Value> {
    json!({
        "result_mode": {
            "description": "How much detail the result carries.",
            "enum": ["minimal", "compact", "full"]
        },
        "on_error": {
            "description": "Failure handling: stop scheduling (fail_fast) or keep independent branches running (continue).",
            "enum": ["fail_fast", "continue"]
        },
        "projections": {
            "description": "Optional output projections keyed by declared output name; '*' is the fallback.",
            "type": "object",
            "additionalProperties": {
                "type": "object",
                "properties": {
                    "select": { "type": "array", "items": { "type": "string" } },
                    "limit": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            }
        }
    })
    .as_object()
    .expect("object")
    .clone()
}

fn tools_list() -> Value {
    let mut program_properties = json!({
        "program": {
            "type": "object",
            "required": ["v", "c", "n"],
            "properties": {
                "v": { "const": 1 },
                "c": { "type": "string" },
                "m": { "type": "string" },
                "n": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["i", "t"],
                        "properties": {
                            "i": { "type": "string" },
                            "t": { "type": "integer", "minimum": 0, "maximum": 65535 },
                            "a": {},
                            "d": { "type": "array", "items": { "type": "string" } },
                            "e": { "type": "string" },
                            "w": {
                                "type": "object",
                                "required": ["r"],
                                "properties": {
                                    "r": { "type": "string" },
                                    "e": {},
                                    "n": { "type": "boolean" }
                                },
                                "additionalProperties": false
                            }
                        },
                        "additionalProperties": false
                    }
                },
                "o": {
                    "type": "object",
                    "additionalProperties": { "type": "string" }
                }
            },
            "additionalProperties": false
        }
    });
    program_properties
        .as_object_mut()
        .expect("object")
        .extend(run_options_properties());

    json!({
        "tools": [{
            "name": "retrieve_compiled_tools",
            "title": "Retrieve compiled tools",
            "description": "Retrieve the smallest relevant catalog slice. Returns numeric tool ids and compact argument signatures for run_compiled_program.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 64 }
                },
                "additionalProperties": false
            }
        }, {
            "name": "run_compiled_program",
            "title": "Run compiled program",
            "description": "Execute a compact catalog-bound DAG as one model-visible call. Use {'$':'node.path'} refs; builtin map/filter/reduce/flatten/sort/limit/join keep intermediates outside model context.",
            "inputSchema": {
                "type": "object",
                "required": ["program"],
                "properties": program_properties
            }
        }]
    })
}

pub(crate) fn catalog_from_runtime(runtime: &Runtime) -> ToolCatalog {
    let sources = runtime
        .registry()
        .registered_tools()
        .into_iter()
        .map(|registered| {
            let capabilities = registered.capabilities;
            CatalogSource {
                name: registered.tool,
                spec: ToolSpec {
                    adapter: registered.adapter,
                    effects: capabilities.effects,
                    limits: capabilities.limits,
                    cost: capabilities.cost,
                    version: capabilities.version,
                },
                description: capabilities.description,
                input_schema: capabilities.input_schema,
                output_schema: capabilities.output_schema,
                tags: capabilities.tags,
            }
        })
        .collect();
    ToolCatalog::compile("runtime", sources)
        .expect("registry cannot contain duplicate scoped tools")
}

async fn call_tool(state: &ServeState, message: &Value) -> Value {
    if state.depth >= MAX_DEPTH {
        return tool_failure(format!(
            "maximum compiler composition depth ({MAX_DEPTH}) exceeded; \
             flatten the plan instead of nesting compilers"
        ));
    }

    match try_call_tool(state, message).await {
        Ok(result) => result,
        Err(message) => tool_failure(message),
    }
}

async fn try_call_tool(state: &ServeState, message: &Value) -> Result<Value, String> {
    let params = message
        .get("params")
        .ok_or("tools/call missing params".to_owned())?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or("tools/call missing name".to_owned())?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if name == "retrieve_compiled_tools" {
        let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(8);
        let catalog = state.catalog.retrieve(query, limit);
        return Ok(json!({
            "content": [{
                "type": "text",
                "text": format!("catalog={} tools={}", catalog.catalog, catalog.tools.len())
            }],
            "structuredContent": catalog,
            "isError": false
        }));
    }

    let (plan, untrusted): (Plan, bool) = match name {
        "run_compiled_program" => {
            let program = arguments
                .get("program")
                .cloned()
                .ok_or("run_compiled_program requires arguments.program".to_owned())?;
            let program: WirePlan =
                serde_json::from_value(program).map_err(|error| error.to_string())?;
            (
                compile_wire_plan(program, &state.catalog).map_err(|error| error.to_string())?,
                false,
            )
        }
        "run_compiled_tool_graph" | "explain_tool_plan" => {
            let plan = arguments
                .get("plan")
                .cloned()
                .ok_or_else(|| format!("{name} requires arguments.plan"))?;
            (
                serde_json::from_value(plan).map_err(|error| error.to_string())?,
                true,
            )
        }
        "run_compiled_tool_intent" => {
            let intent = arguments
                .get("intent")
                .cloned()
                .ok_or("run_compiled_tool_intent requires arguments.intent".to_owned())?;
            let intent: IntentPlan =
                serde_json::from_value(intent).map_err(|error| error.to_string())?;
            (
                compile_intent(intent).map_err(|error| error.to_string())?,
                true,
            )
        }
        "run_compiled_tool_recipe" => {
            let recipe = arguments
                .get("recipe")
                .cloned()
                .ok_or("run_compiled_tool_recipe requires arguments.recipe".to_owned())?;
            let recipe: RecipePlan =
                serde_json::from_value(recipe).map_err(|error| error.to_string())?;
            let params = match arguments.get("params") {
                Some(Value::Object(map)) => map
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
                _ => Default::default(),
            };
            (
                compile_recipe_with_params(recipe, params).map_err(|error| error.to_string())?,
                true,
            )
        }
        other => return Err(format!("unknown tool '{other}'")),
    };

    if name == "explain_tool_plan" {
        let report = explain(plan).map_err(|error| error.to_string())?;
        return Ok(json!({
            "content": [{
                "type": "text",
                "text": format!(
                    "{} layers; {} diagnostics",
                    report.layers.len(),
                    report.diagnostics.len()
                )
            }],
            "structuredContent": report,
            "isError": false
        }));
    }

    let default_mode = if name == "run_compiled_program" {
        ResultMode::Minimal
    } else {
        ResultMode::Full
    };
    let config = run_config_from(&arguments, default_mode)?;
    let result = if untrusted {
        state.runtime.run_untrusted_with(plan, config).await
    } else {
        state.runtime.run_with(plan, config).await
    }
    .map_err(|error| error.to_string())?;

    let is_error = result.status == tool_compiler_runtime::RunStatus::Failed;
    let summary = format!(
        "status={:?} nodes={} ok={} failed={} skipped={} wall={}ms",
        result.status,
        result.metrics.nodes_total,
        result.metrics.nodes_succeeded,
        result.metrics.nodes_failed,
        result.metrics.nodes_skipped,
        result.metrics.wall_ms,
    );
    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": result,
        "isError": is_error
    }))
}

fn run_config_from(arguments: &Value, default_mode: ResultMode) -> Result<RunConfig, String> {
    let mode = match arguments.get("result_mode").and_then(Value::as_str) {
        Some("full") => ResultMode::Full,
        Some("compact") => ResultMode::Compact,
        Some("minimal") => ResultMode::Minimal,
        None => default_mode,
        Some(other) => return Err(format!("unknown result_mode '{other}'")),
    };
    let mut config = RunConfig::new().with_result_mode(mode);
    if arguments.get("on_error").and_then(Value::as_str) == Some("continue") {
        config = config.with_on_error(ErrorMode::Continue);
    }
    if let Some(projections) = arguments.get("projections") {
        let projections: BTreeMap<String, OutputProjection> =
            serde_json::from_value(projections.clone()).map_err(|error| error.to_string())?;
        for (output, projection) in projections {
            config = config.with_output_projection(output, projection);
        }
    }
    Ok(config)
}

fn tool_failure(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

#[cfg(test)]
mod tests {
    use tool_compiler_ir::Effects;
    use tool_compiler_runtime::{Runtime, ToolCapabilities, ToolRegistry};

    use super::*;
    use crate::local::LocalExecutor;

    fn state() -> ServeState {
        let mut registry = ToolRegistry::new().with_adapter("local", LocalExecutor);
        for tool in ["echo", "fail"] {
            registry.register_adapter_tool_capabilities(
                "local",
                tool,
                ToolCapabilities::new().with_effects(Effects::pure()),
            );
        }
        ServeState::new(Runtime::from_registry(registry))
    }

    fn plan_json() -> Value {
        json!({
            "version": "0",
            "tools": {
                "echo": {
                    "adapter": "local",
                    "effects": { "pure": true, "idempotent": true, "cacheable": true }
                }
            },
            "nodes": [{ "id": "a", "tool": "echo", "input": { "v": 1 } }],
            "outputs": { "a": "a.output" }
        })
    }

    fn call(name: &str, arguments: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
    }

    #[tokio::test]
    async fn malformed_json_yields_parse_error_response() {
        let response = handle_line(&state(), "{not json").await.unwrap();

        assert_eq!(response["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn serve_lines_processes_a_stream_of_requests() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
            "\n",
            "definitely not json\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        );
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();

        serve_lines(
            Arc::new(state()),
            tokio::io::BufReader::new(input.as_bytes()),
            sender,
        )
        .await;

        let mut responses = Vec::new();
        while let Some(line) =
            tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
                .await
                .ok()
                .flatten()
        {
            responses.push(serde_json::from_str::<Value>(&line).unwrap());
        }

        // One ping result + one parse error; the notification is silent.
        assert_eq!(responses.len(), 2);
        assert!(responses.iter().any(|r| r["result"] == json!({})));
        assert!(responses.iter().any(|r| r["error"]["code"] == -32700));
    }

    #[tokio::test]
    async fn notifications_get_no_response() {
        let response = handle_message(
            &state(),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;

        assert!(response.is_none());
    }

    #[tokio::test]
    async fn ping_and_initialize_are_answered() {
        let ping = handle_message(
            &state(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await
        .unwrap();
        assert_eq!(ping["result"], json!({}));

        let init = handle_message(
            &state(),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }),
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    }

    #[tokio::test]
    async fn tools_list_exposes_only_the_compact_frontend() {
        let response = handle_message(
            &state(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await
        .unwrap();

        let tools = response["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "retrieve_compiled_tools");
        assert_eq!(tools[1]["name"], "run_compiled_program");
        assert!(serde_json::to_string(tools).unwrap().len() < 5_000);
    }

    #[tokio::test]
    async fn retrieves_tools_and_runs_a_compact_program_with_minimal_feedback() {
        let state = state();
        let retrieved = handle_message(
            &state,
            call(
                "retrieve_compiled_tools",
                json!({ "query": "filter map join arrays", "limit": 8 }),
            ),
        )
        .await
        .unwrap();
        let compact = &retrieved["result"]["structuredContent"];
        assert_eq!(compact["c"], state.catalog.id());
        assert!(
            compact["t"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["n"] == "filter")
        );
        assert!(!compact.to_string().contains("effects"));

        let id = |name: &str| {
            state
                .catalog
                .entries()
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
                .id
        };
        let response = handle_message(
            &state,
            call(
                "run_compiled_program",
                json!({
                    "program": {
                        "v": 1,
                        "c": state.catalog.id(),
                        "n": [
                            {
                                "i": "f", "t": id("filter"),
                                "a": {
                                    "items": [
                                        { "name": "Ada", "ok": true },
                                        { "name": "Bob", "ok": false },
                                        { "name": "Lin", "ok": true }
                                    ],
                                    "where": { "path": "ok", "equals": true }
                                }
                            },
                            {
                                "i": "m", "t": id("map"),
                                "a": { "items": { "$": "f" }, "path": "name" }
                            },
                            {
                                "i": "j", "t": id("join"),
                                "a": { "items": { "$": "m" }, "separator": ", " }
                            }
                        ],
                        "o": { "answer": "j" }
                    }
                }),
            ),
        )
        .await
        .unwrap();

        let result = &response["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["outputs"]["answer"], "Ada, Lin");
        assert!(result["structuredContent"].get("metrics").is_none());
        assert!(result["structuredContent"].get("optimization").is_none());
        assert!(result["structuredContent"].get("trace").is_none());
    }

    #[tokio::test]
    async fn runs_plans_and_returns_structured_results() {
        let response = handle_message(
            &state(),
            call("run_compiled_tool_graph", json!({ "plan": plan_json() })),
        )
        .await
        .unwrap();

        let result = &response["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["outputs"]["a"]["v"], 1);
    }

    #[tokio::test]
    async fn plan_failures_are_tool_errors_with_partial_results() {
        let plan = json!({
            "version": "0",
            "tools": { "fail": { "adapter": "local", "effects": { "pure": true } } },
            "nodes": [{ "id": "bad", "tool": "fail" }]
        });
        let response = handle_message(
            &state(),
            call("run_compiled_tool_graph", json!({ "plan": plan })),
        )
        .await
        .unwrap();

        let result = &response["result"];
        assert_eq!(result["isError"], true);
        assert!(result["structuredContent"]["errors"]["bad"]["message"].is_string());
    }

    #[tokio::test]
    async fn runs_recipes_with_params() {
        let recipe = json!({
            "version": "0",
            "params": { "query": null },
            "tools": { "echo": { "adapter": "local", "effects": { "pure": true } } },
            "recipe": {
                "kind": "fan_out",
                "tool": "echo",
                "items": [{ "$param": "query" }],
                "input_key": "q"
            }
        });
        let response = handle_message(
            &state(),
            call(
                "run_compiled_tool_recipe",
                json!({ "recipe": recipe, "params": { "query": "hello" } }),
            ),
        )
        .await
        .unwrap();

        let result = &response["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(
            result["structuredContent"]["node_outputs"]["item_1"]["q"],
            "hello"
        );
    }

    #[tokio::test]
    async fn explains_without_executing() {
        let response = handle_message(
            &state(),
            call("explain_tool_plan", json!({ "plan": plan_json() })),
        )
        .await
        .unwrap();

        let result = &response["result"];
        assert_eq!(result["isError"], false);
        assert!(result["structuredContent"]["optimization"]["passes"].is_array());
    }

    #[tokio::test]
    async fn depth_guard_refuses_nested_composition() {
        let deep =
            ServeState::with_depth(Runtime::single_adapter("local", LocalExecutor), MAX_DEPTH);
        let response = handle_message(
            &deep,
            call("run_compiled_tool_graph", json!({ "plan": plan_json() })),
        )
        .await
        .unwrap();

        assert_eq!(response["result"]["isError"], true);
    }

    #[tokio::test]
    async fn unknown_tools_and_methods_error() {
        let unknown_tool = handle_message(&state(), call("nope", json!({})))
            .await
            .unwrap();
        assert_eq!(unknown_tool["result"]["isError"], true);

        let unknown_method = handle_message(
            &state(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "bogus" }),
        )
        .await
        .unwrap();
        assert_eq!(unknown_method["error"]["code"], -32601);
    }
}
