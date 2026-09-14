---
id: 189bda2b-6934-428f-8e5e-3f82dedcc3ad
slug: geral
type: fact
title: Pin da harness JÁ está no 0.2.0 — f989663 é o tip final (o range 422907e..ed90cf8 do relatório era pré-rebase)
tags: pin, 0.2.0, harness-integration, recipes, shell.safe
provenance: observado
evidence: git ls-remote origin main = f989663; tool-call-compiler/Cargo.toml version 0.2.0 + crates/ (12); aerofortress-harness/src-tauri/src/tool_compiler.rs (ResultMode, errors/skipped/metrics, SafeShellExecutor, workspace_recipe_catalog)
decay: seasonal
created: 2026-07-02T04:16:58.471749300+00:00
updated: 2026-07-02T04:16:58.471749300+00:00
validated: 2026-07-02T04:16:58.471749300+00:00
links: 
---

Verificação real (2026-07-02): `git ls-remote origin main` = **f989663** = exatamente o rev pinado na harness (5 crates em src-tauri/Cargo.toml). O f989663 É o workspace **0.2.0 completo**: 12 crates incluindo tool-compiler-adapter-api/http/shell, runtime, optimizer, graph — a arquitetura final do mutirão dos 155 pontos.

**Correções sobre relatos anteriores:**
1. O relatório do loop-155 (inbox 2026-07-01) citava "11 commits 422907e..ed90cf8 pushados na main" — esses shas NÃO existem no repo (histórico foi rebased/squashed antes do push final; o conteúdo aterrissou, os shas do relatório eram do estado pré-rebase).
2. A "pendência pós-loop" (item 6ad863c9: "ao atualizar o pin para 0.2, revisar with_metadata/telemetria") **já foi cumprida**: tool_compiler.rs da harness usa a API 0.2 por inteiro — ResultMode compact/full, RunResult com status/errors/skipped/metrics (telemetria lê os campos novos, "auditoria ponto 51"), fan-out fs/mcp adapters, sessão MCP 0.2 self-healing. cargo check verde 2× em 2026-07-02.
3. Item antigo 2d83ff1d ("pinned at v1.6.6, bumps require explicit updates") descrevia o pin quando a harness estava em v1.6.6 — o REV pinado é o mesmo f989663, que hoje é o tip 0.2.0. Nenhum bump necessário.

**Estado operacional dos recipes na harness (recon 2026-07-02):** custom recipes = `.aerofortress/recipes/<id>.json` por workspace (manifest {id,name,description,status,recipe}) — lidos FRESCOS do disco a cada list/run (file-based, sem rebuild). Adapters vivos: harness (tools da rede), fs (read_file/list_dir, jailed, writes bloqueados), mcp.<plugin>, **shell.safe** (allowlist builtin: cargo check/test/build/fmt, npm run/test/ci, git read-only, rg; extensível por workspace via `.aerofortress/shell-allowlist.json` {"allow": [...]}). run_shell é write-effect → nós shell SERIALIZAM por design (effect lock). Timeout por nó default 120s — caller passa timeout_ms na chamada pra builds longos.
