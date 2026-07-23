# AeroFortress Integration

AeroFortress should embed the Rust core directly, not call Tool Call Compiler
through an external MCP server by default.

Why:

- The harness already owns MCP routing and session state.
- A compiler-as-MCP wrapper would add one extra model-visible tool hop before it
  fans back into other tools.
- Direct embedding lets the harness call its internal tool dispatcher from a
  native adapter and keep one compact result for the LLM.

## Versioning Strategy

Open source packages remain the implementation boundary:

1. Publish Rust crates and the TypeScript SDK from this repo.
2. Pin AeroFortress to released crate versions when the crates are public.
3. Use git dependencies only for pre-release dogfood.

This keeps the open source library standalone while letting the harness consume
the same artifact external users get.

## Harness Dogfood Recipes

Primary flows:

- Knowledge fan-out: query/read/store groups that currently appear as several
  consecutive MCP calls.
- CodeGraph fan-out: repeated `search`/`node` lookups collapsed into one recipe.
- Shell/filesystem verification: read many files, run checks, collect compact
  trace.

Name recipes with `RecipePlan.name`. `recipe` is the execution shape; `name` is
the human label the harness should show in transcripts, opportunity reports, and
benchmark tables.

The Harness should build one trusted `ToolCatalog` from its native/MCP
registry, retrieve only relevant tools for the current request, and expose
`run_compiled_program` as the normal multi-call path. A compact WirePlan
replaces repeated model/tool loops; recipe mining remains a diagnostic for
discovering recurring shapes, not the primary execution mechanism.

The host adapter must register precise capabilities for every catalog tool:
effects, cacheability, batchability, limits, cost, schemas, description, and
tags. Model-authored legacy plans go through `run_untrusted_with`; catalog
programs receive trusted specs during lowering.
