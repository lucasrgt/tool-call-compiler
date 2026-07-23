# Benchmarks

The benchmark CLI compares a serial baseline against the compiled runtime:

```powershell
cargo run -p tool-compiler-cli -- bench examples/bench-compiled-tool-calls.json --iterations 3
```

For the full reproducible suite:

```powershell
npm run bench:suite
```

This reads `benchmarks/suite.json`, runs every deterministic case, and writes:

- `reports/benchmarks/summary.json`
- `reports/benchmarks/summary.md`
- one raw JSON file per case
- compiled temporary plans for recipe cases

Live integration cases are opt-in:

```powershell
npm run bench:suite -- --include-optional
```

The optional MCP filesystem case launches a real MCP stdio server and may use
network/package cache via `npx`, so it is excluded from the default suite.

Methodology: each side runs `--warmup` unmeasured iterations (default 1),
then the measured iterations are **interleaved** (baseline, compiled,
baseline, ...) so neither side systematically benefits from warmer OS
caches. The cache is cleared before every run, and the baseline is a
cacheless serial execution — the honest stand-in for an agent driving one
call per turn. `compile_ms` reports plan hydration + optimization separately
from execution.

The reported fields are intentionally host-facing:

- `baseline`/`compiled.runs_ms` with `mean_ms`, `min_ms`, `max_ms`,
  `stddev_ms`: the wall-clock distribution per side.
- `estimated_tool_calls`: model-visible tool calls after optimization.
- `estimated_llm_turns`: model feedback loops avoided by the composite call.
- `trace_events`: internal execution events for observability.
- `cache_hits`: reused cacheable outputs.
- `saved_ms` / `speedup`: computed from the mean wall times.

## Dogfood Targets

Use these before claiming a host integration is fast:

```powershell
npm run bench:suite
cargo run -p tool-compiler-cli -- run-recipe examples/dogfood-aerofortress-knowledge.json
cargo run -p tool-compiler-cli -- bench examples/mcp-filesystem-bench.json --runtime-config examples/runtime.config.example.json --iterations 1
```

The first models a harness knowledge fan-out without requiring the harness to be
running. The second exercises a real MCP stdio server while still returning one
compiled result to the caller.

## Interpreting Results

Wall-clock speed is only one metric. The research value is strongest when the
compiled run also reduces model-visible calls and LLM feedback turns. A slower
single run may still be a win if it removes multiple LLM round trips on the hot
path.

## Live model end-to-end benchmark

The host-only suite above isolates runtime behavior. The live benchmark adds
the model, schemas, plan generation, invalid-plan rate, result payload, turns,
and cost for 2, 5, 10, 25, and 100 calls:

```powershell
$env:TOOL_COMPILER_E2E_ADAPTER = "path/to/real-model-adapter"
$env:TOOL_COMPILER_E2E_MODEL = "provider/model-name"
npm run bench:e2e
```

There is intentionally no fake-model fallback. The adapter is an executable
that reads one JSON request from stdin and writes one JSON response:

```json
{
  "success": true,
  "wall_ms": 812,
  "input_tokens": 1200,
  "output_tokens": 180,
  "schema_tokens": 240,
  "turns": 1,
  "tool_calls": 1,
  "invalid_plans": 0,
  "cost_usd": 0.0021,
  "program": { "v": 1, "c": "runtime@...", "n": [], "o": {} }
}
```

It receives `mode: "native"` or `mode: "compiled"`. Native mode must drive
the real provider tool loop and report its end-to-end measurement. Compiled
mode must ask the real model for one WirePlan; the benchmark executes that
program itself and adds runtime wall time/result size. Reports land in
`reports/e2e/summary.{json,md}` with success rate, wall time, token usage,
turns, tool calls, invalid-plan rate, and cost.
