# Tool Call Compiler: Project Postmortem

**Status:** scientific research artifact; not production software

**Scope reviewed:** versions 0.1 through 0.3

**Date:** 2026-07-23

## Executive summary

Tool Call Compiler began with an attractive hypothesis: if repeated agent tool
calls could be compiled into a compact, optimized program, fast language models
would spend less time waiting on shell commands, filesystem operations, MCP
calls, and repeated model-to-tool round trips.

The repository successfully produced a substantial effect-aware compiler and
runtime:

- a canonical plan IR and compact wire representation;
- trusted tool catalogs and registry-authoritative capabilities;
- dependency graphs, validation, batching, parallel scheduling, and retries;
- effect and resource locks that prevent unsafe reordering;
- caching, deduplication, dead-node elimination, and partial results;
- filesystem, shell, HTTP, MCP, and local expression adapters;
- minimal result projection and a programmatic expression VM;
- Rust and TypeScript SDKs, schemas, examples, and an end-to-end benchmark
  harness.

That implementation validates several compiler and runtime techniques. It does
not validate the original product thesis.

As a wrapper around an existing agent CLI, the compiler usually sits at the
wrong control point. Codex, Claude, Kimi, and similar hosts select and dispatch
their native tools inside their own agent loops. An external harness commonly
observes those calls only during or after execution. At that point they cannot
be combined, reordered, or avoided. The compiler runs only when the model or
host explicitly chooses the compiler's separate program endpoint.

The result is a capable runtime that is not a transparent accelerator for the
dominant tool traffic it was intended to optimize. Claims of universal or
order-of-magnitude speedups would therefore be misleading.

## Original hypothesis

The initial idea was to recognize sequences such as:

```text
model -> read -> model -> search -> model -> read -> model -> test
```

and replace them with:

```text
model -> compiled program -> minimal result -> model
```

If the program were known in advance, the runtime could keep intermediate
results outside the model context, execute independent nodes in parallel, and
return only the fields required for the next judgment.

This mechanism is valid. The failed assumption was that a library outside an
existing host could apply it transparently to arbitrary calls.

## What worked

### Effect-aware execution

Optimization of tool calls is unsafe without trusted effect information.
Reads, writes, idempotence, cacheability, resource conflicts, retry behavior,
and concurrency limits must be owned by the runtime rather than supplied by an
untrusted model-authored plan. Version 0.3 makes the registry authoritative and
allows a plan to restrict capabilities, never enlarge them.

### Compact plans and deterministic lowering

A compact catalog plus `WirePlan` can represent a multi-tool graph with fewer
repeated schema tokens than embedding full tool definitions in every plan.
The canonical internal IR remains explicit and debuggable while the wire
format uses catalog fingerprints, numeric handles, references, projections,
and minimal output modes.

### Execution below judgment boundaries

When a host already knows that a segment is deterministic, the runtime can
execute fan-out, fan-in, transformations, and dependency chains without
returning to the model after every node. This is useful for systems that own
their dispatcher and deliberately integrate the compiler as an execution
primitive.

### Safety and testability

The project produced reusable work around partial failures, bounded outputs,
redaction, cancellation, adapter conformance, schema parity, and conservative
optimization. Those are valid engineering results independent of the failed
universal-acceleration thesis.

## Why the original thesis failed

### 1. A wrapper does not own the tool loop

The compiler must see a proposed set of operations before they execute. Agent
CLIs generally own native shell, filesystem, editing, search, test, and browser
tools themselves. A surrounding application receives events but cannot
retroactively turn completed calls into one program.

Observing forty calls and reporting that they "could compile to one" does not
save any time. The forty calls have already happened.

### 2. The gatekeeper needs the answer it is supposed to predict

A cheap classifier cannot reliably know the future dependency graph from the
user message alone. Tool selection often changes after search results, command
output, errors, or repository inspection.

A more capable gatekeeper is usually another language-model inference. Paying
for a model call to decide whether model calls can be saved creates a circular
optimization problem and can erase the expected gain.

### 3. Optional compilation is easy to bypass

If native tools and a compiler meta-tool are both exposed, the agent can simply
use the familiar native tools. Prompt instructions may encourage compiled
programs, but they do not make the compiler part of the execution substrate.

Forcing the meta-tool creates the opposite failure: trivial or uncertain work
is wrapped in a larger plan even when direct execution would be cheaper and
more reliable.

### 4. Unknown outputs create real semantic barriers

Many tool sequences are not predetermined mechanical workflows. A model reads
a result, interprets it, revises its hypothesis, and only then knows the next
operation. A deterministic DAG cannot remove those judgment boundaries
without moving model reasoning into the runtime or speculating about future
actions.

### 5. Shell and code mode already provide a universal program surface

For local engineering work, a model can often generate one shell, PowerShell,
Python, or JavaScript program containing loops, pipes, variables, and
parallelism. This existing execution surface is more expressive than a custom
tool-plan DSL and is already integrated with the host's permissions and
working environment.

A separate compiler is most differentiated for structured remote tools, but
that is a narrower use case than universal acceleration.

### 6. Representation savings are not end-to-end latency savings

Shorter schemas and calls can reduce tokens, but perceived latency also
includes time to first token, provider round trips, process startup, tool
execution, context prefill, result transfer, retries, and post-tool reasoning.

Optimizing the serialized call while leaving those boundaries unchanged cannot
deliver an order-of-magnitude improvement.

### 7. Recurrent traces are often not reusable programs

Repeated tool names do not imply repeated intent. Materializing a past trace
with frozen arguments creates a one-off recording, not a reusable
parameterized program. Recurrence must be structural, safe, and separable from
the original inputs; in real coding sessions, that threshold is reached less
often than raw call counts suggest.

## What the benchmarks can and cannot prove

The included benchmarks can measure compiler CPU time, scheduler behavior,
adapter execution, token representation, and end-to-end behavior when a real
model adapter deliberately uses the compiled endpoint.

They cannot prove transparent acceleration of tools that remain controlled by
another host. A benchmark that compares serial adapter calls with a
predeclared parallel graph demonstrates the value of knowing the graph, not
that an external wrapper can obtain that graph for free.

Any future evaluation should report at least:

- total wall time, time to first token, and tool critical-path time;
- compiler and planner CPU time;
- model-visible round trips and physical tool calls;
- input, output, schema, and intermediate-result tokens;
- plan-invalid and retry rates;
- correctness and side-effect equivalence;
- p50 and p95 results across realistic tasks;
- explicit accounting for any routing or gatekeeper inference.

## Production assessment

This repository should not be used as production infrastructure.

Reasons include:

- the universal integration thesis is not validated;
- benefits depend on a host-owned pre-dispatch control point;
- APIs and wire formats remain research surfaces;
- adapters have not received independent security review;
- shell, filesystem, HTTP, and MCP execution expand the attack surface;
- no production support or compatibility commitment is provided;
- the test suite validates implementation behavior, not operational fitness
  across arbitrary agent hosts.

Passing tests, coverage gates, schema validation, and deterministic examples
must not be interpreted as a production-readiness claim.

## Where the work may still be useful

The code may be useful to researchers or runtime authors who:

- own the model/tool loop and dispatcher;
- need an effect-aware DAG executor for declared tool programs;
- are studying compact tool schemas or model-authored intermediate
  representations;
- need conservative resource locking and partial-result semantics;
- want a benchmark substrate for programmatic tool calling.

Those are explicit integration scenarios, not transparent drop-in
acceleration.

## What a system capable of the original goal would require

A serious attempt at universal agent-tool acceleration would likely need to
own substantially more of the stack:

- the model inference or agent loop before dispatch;
- a persistent local executor for shell and filesystem operations;
- programmatic code execution close to the tools;
- stable references to intermediate results outside model context;
- async scheduling and streaming;
- permission, effect, and resource models shared with the host;
- provider-native constrained or speculative tool decoding;
- an escape boundary that returns to the model only when judgment is required.

That is closer to an agent execution substrate than a serialization or wrapper
library.

## Project disposition

Version 0.3 is retained as a public scientific artifact. The repository is
useful as source code, tests, benchmarks, and a record of both positive
engineering results and a negative architectural conclusion.

There is no promise of continued feature development, production hardening,
support, or API stability. Future work, if any, should be framed as research
into host-owned execution runtimes rather than as a universal tool-call
accelerator.

The most important conclusion is:

> Tool-call compilation can produce meaningful gains only when it controls the
> execution path before dispatch. Outside that control point, it is an optional
> orchestration mechanism, not a transparent performance layer.
