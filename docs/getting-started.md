# Getting Started

Tool Call Compiler gives a host application one composite tool surface while
the runtime executes the internal DAG deterministically. There are three
entry points, from tightest to loosest integration.

## 1. Embed the Rust runtime

```rust
use tool_compiler_ir::{Effects, ToolLimits, ToolSpec};
use tool_compiler_planner::{CatalogSource, ToolCatalog, compile_wire_plan};
use tool_compiler_runtime::{
    ErrorMode, KeyRedactor, ResultMode, RunConfig, Runtime, ToolCapabilities, ToolRegistry,
};

// Register adapters and per-tool capabilities once.
let mut registry = ToolRegistry::new().with_adapter("native", my_executor);
registry.register_adapter_tool_capabilities(
    "native",
    "search_docs",
    ToolCapabilities::new()
        .with_effects(Effects {
            batchable: true,
            ..Effects::read_only(["docs:{corpus}"])
        })
        .with_limits(ToolLimits {
            batch_size: Some(16),
            max_concurrency: Some(8),
        })
        .with_version("v1"),
);
let runtime = Runtime::from_registry(registry);

// Build the model-facing catalog from the same trusted metadata.
let catalog = ToolCatalog::compile("docs", vec![
    CatalogSource::new(
        "search_docs",
        ToolSpec::new("native").with_effects(Effects {
            batchable: true,
            ..Effects::read_only(["docs:{corpus}"])
        }),
    )
    .with_description("Search documentation")
    .with_input_schema(serde_json::json!({
        "type": "object",
        "required": ["query"],
        "properties": { "query": { "type": "string" } }
    })),
])?;
let plan = compile_wire_plan(wire_program, &catalog)?;

// Compile once, run many times.
let prepared = runtime.prepare(plan)?;
let result = runtime
    .run_prepared_with(
        &prepared,
        RunConfig::new()
            .with_on_error(ErrorMode::Continue)
            .with_result_mode(ResultMode::Minimal)
            .with_default_timeout_ms(30_000)
            .with_max_output_bytes(16 * 1024)
            .with_redactor(KeyRedactor::default_secret_keys()),
    )
    .await?;
```

Canonical Plans are a trusted internal IR. For any raw plan authored by a
model, use `prepare_untrusted` / `run_untrusted_with`: every tool must exist
in the registry and its execution metadata is replaced authoritatively.
WirePlan lowering is safer by construction because it contains no adapter or
effect fields. Failures still return a partial `RunResult`.

## 2. TypeScript SDK

```ts
import { tc } from "@tool-compiler/sdk-node";

const catalog = tc.compileCatalog("repo", [
  {
    name: "read_file",
    spec: tc.effects.readOnly("fs.repo", ["file:{path}"]),
    description: "Read a repository file",
    input_schema: {
      type: "object",
      required: ["path"],
      properties: { path: { type: "string" } },
    },
  },
]);
const tools = tc.retrieveCatalog(catalog, "read repository file");
const plan = tc.compileWirePlan(
  {
    v: 1,
    c: tools.c,
    n: [{ i: "r", t: tools.t[0].i, a: { path: "README.md" } }],
    o: { result: "r" },
  },
  catalog,
);
```

The SDK builds catalogs and compact programs plus plans/intents/recipes
(shared golden fixtures under `tests/parity/`), exposes the generated JSON
Schemas, and can execute plans through an installed CLI via
`tc.runPlanViaCli(plan)`.

## 3. MCP server wrapper

```powershell
cargo run -p tool-compiler-cli -- serve-mcp --runtime-config examples/runtime.config.example.json
```

Advertises `retrieve_compiled_tools` and `run_compiled_program`. The first
returns a compact relevant catalog; the second executes the whole DAG as one
model-visible call. Use MCP when the host cannot embed Rust directly.

The runtime config file binds adapters (`mcp` with optional
`hydrate: true` to derive capabilities from the server's `tools/list`,
`fs`, `shell`, `http`) and registers capabilities, optionally
adapter-scoped. See `examples/runtime.config.example.json`.

## Quality gates

```powershell
cargo run -p xtask -- check
npm test
```
