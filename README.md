# Tool Call Compiler

> [!WARNING]
> **Scientific research project — not production software.**
>
> This repository is an experimental study of effect-aware compilation and
> execution of agent tool-call graphs. It is not a transparent accelerator for
> Codex, Claude, Kimi, or other existing agent CLIs, and it should not be used
> in production. A wrapper cannot optimize calls that a host has already
> dispatched; meaningful end-to-end gains require control of the agent loop
> before tool execution. The implementation has not been independently
> security-audited or validated for production reliability.
>
> Read the [project postmortem](POSTMORTEM.md) before evaluating or using the
> code.

An effect-aware optimizing compiler/runtime built as a scientific study of
agent tool calls.

## Research status

The compiler, planner, adapters, schemas, and test suite are working research
artifacts. They demonstrate how a trusted host can lower a model-authored
program into a validated DAG and apply conservative optimizations.

They do **not** demonstrate that an external wrapper can make arbitrary agent
tool use faster. Native tools owned by an agent CLI — shell, filesystem,
search, editing, tests, browser actions — do not pass through this runtime
unless the host explicitly delegates them to it. Calling the compiler is
otherwise an optional extra path whose planning and retrieval overhead may
erase the benefit.

No production support, stability guarantee, security assurance, or universal
speedup claim is provided. The repository remains public so the implementation,
benchmarks, and negative architectural result can be studied and reproduced.

The project retrieves a small trusted tool catalog, lowers a compact
model-authored program into a validated execution graph, applies safe
optimization passes, executes through adapters with a dependency-driven
scheduler, and returns one minimal structured result.

In a host that deliberately integrates it before dispatch, the experimental
flow is one composite tool call between two LLM turns:

```text
LLM -> retrieve catalog -> compact program -> compiled graph -> minimal result
```

From the LLM's perspective this replaces repeated loops like:

```text
LLM -> tool -> LLM -> tool -> LLM
```

Internally the runtime still executes many operations — in parallel, in
batches, cached, deduplicated, retried — but the model sees one call and one
compact result. The compiler removes tool micro-orchestration when the
segment can be expressed as a safe plan; it does not remove the LLM from
decisions that require judgment.

## Why

Agent systems become slow because a model loop drives many tiny, serial,
context-heavy tool calls. This project moves the safe execution decisions
into a deterministic runtime:

```text
compact catalog + WirePlan -> canonical Plan -> validation -> optimization -> DAG execution
```

Batching and parallelism are table stakes. The core is **effect-safe
compilation**: knowing when a call may be reordered, batched, cached,
retried, deduplicated — or must be left alone. Execution properties come
from the host-owned registry/catalog; a model cannot promote a tool to
`pure`, `cacheable`, `batchable`, or `idempotent`. Declarations support
per-node resource templates (`file:{path}`), missing or vacuous metadata
blocks optimization, and failures return partial results. See
[docs/effects.md](docs/effects.md) and
[docs/result-format.md](docs/result-format.md).

## Workspace

- `crates/tool-compiler-ir` — plan IR: nodes, effects, `$ref`/`$literal`,
  resource templates, `for_each`, `when`.
- `crates/tool-compiler-graph` — validation, per-node resolved effects,
  conservative parallel layers.
- `crates/tool-compiler-optimizer` — dedup/CSE, dead-node elimination,
  batch grouping, cost estimates, explain diagnostics.
- `crates/tool-compiler-planner` — trusted catalogs, lexical tool retrieval,
  compact `WirePlan` lowering, intents, recipes, opportunity mining.
- `crates/tool-compiler-runtime` — dependency-driven scheduler, resource
  locks, retry/timeout policies, write-aware cache, partial results,
  built-in data/expression tools (`map`, `filter`, `reduce`, `flatten`,
  `sort`, `limit`, `join`).
- `crates/tool-compiler-adapter-api` — the executor contract adapters
  implement.
- `crates/tool-compiler-adapter-{fs,shell,http,mcp}` — built-in adapters.
- `crates/tool-compiler-cli` — CLI + the compiler as an MCP server.
- `sdk/node` — TypeScript builder SDK, parity-tested against the Rust
  planner.
- `schemas/` — public JSON Schemas (single source of truth).

## Try it

These commands exercise the research implementation locally. They are not
deployment instructions.

```powershell
cargo run -p tool-compiler-cli -- run examples/sequential-ref.json
cargo run -p tool-compiler-cli -- run-intent examples/dogfood-aerofortress-intent.json
cargo run -p tool-compiler-cli -- run-recipe examples/recipe-fanout.json
cargo run -p tool-compiler-cli -- explain examples/write-conflict.json
cargo run -p tool-compiler-cli -- bench examples/bench-compiled-tool-calls.json --iterations 3
cargo run -p tool-compiler-cli -- catalog --runtime-config benchmarks/e2e.runtime.json --query "read repository"
cargo run -p tool-compiler-cli -- serve-mcp
```

The CLI ships a deterministic `local` adapter for examples (`const`, `echo`,
`write`, `fail`; unknown tools are errors) plus the always-available
`builtin` adapter (`collect`, `pick`, `merge`, `template`, `map`, `filter`,
`reduce`, `flatten`, `sort`, `limit`, `join`) for pure data reshaping
between calls.

Useful flags on the run commands: `--result-mode minimal` (status + declared
outputs/errors only), `--result-mode compact` (adds metrics/report),
`--on-error continue`, `--timeout-ms`, `--max-output-bytes`,
`--param key=value` (recipes), and `-` to read the plan from stdin.

## MCP server

`serve-mcp` advertises only two MCP tools:

- `retrieve_compiled_tools` — select relevant tools and return numeric ids,
  compact argument signatures, and a catalog fingerprint.
- `run_compiled_program` — execute a catalog-bound DAG as one
  model-visible call.

The former graph/intent/recipe/explain methods remain callable for
compatibility but are hidden from `tools/list`; model-authored legacy plans
must resolve every tool through registry-authoritative capabilities.
Failures come back with partial results, malformed input never kills the
server, and nested compiler composition is refused beyond depth 2
(`TOOL_COMPILER_DEPTH`).

For a live MCP filesystem benchmark:

```powershell
cargo run -p tool-compiler-cli -- bench examples/mcp-filesystem-bench.json --runtime-config examples/runtime.config.example.json --iterations 1
```

## Embedding

```rust
use tool_compiler_planner::{CatalogSource, ToolCatalog, compile_wire_plan};
use tool_compiler_runtime::{Runtime, RunConfig, ToolRegistry};

let runtime = Runtime::from_registry(
    ToolRegistry::new().with_adapter("native", my_executor),
);
let catalog = ToolCatalog::compile("repo", vec![
    CatalogSource::new("search", trusted_search_spec),
])?;
let plan = compile_wire_plan(wire_program, &catalog)?;
let prepared = runtime.prepare(plan)?;          // compile once
let result = runtime.run_prepared(&prepared).await?; // run many times
```

`RunConfig` controls failure mode, `minimal`/`compact`/`full` results,
per-output projection, caching, concurrency, timeouts, output budgets,
redaction, cancellation, and a live trace sink. See
[docs/getting-started.md](docs/getting-started.md).

## Adapter contract

Adapters implement `call(tool, input)` and optionally a native
`call_batch(tool, inputs)` (`tool-compiler-adapter-api`). The runtime
provides caching (write-aware invalidation, single-flight), retry/timeout
policies, per-tool and global concurrency limits, and conformance checks
(`check_adapter_conformance_with`) that drive the executor directly.

## Quality gates

```powershell
cargo run -p xtask -- check   # loc, fmt, clippy, examples, release-check, tests, coverage (>=95%)
npm test                      # SDK: schema generation, cross-language parity, ajv validation
npm run bench:e2e             # requires a real-model adapter; never fakes one
```

## License

MIT OR Apache-2.0, at your option. See [LICENSE-MIT](LICENSE-MIT) and
[LICENSE-APACHE](LICENSE-APACHE).
