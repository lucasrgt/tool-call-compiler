// Live end-to-end benchmark. It deliberately has no fake model fallback:
// TOOL_COMPILER_E2E_ADAPTER must invoke a real model and implement the JSON
// stdin/stdout contract documented in docs/benchmarks.md.

import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { performance } from "node:perf_hooks";

const root = process.cwd();
const adapter = process.env.TOOL_COMPILER_E2E_ADAPTER;
if (!adapter) {
    throw new Error(
        "TOOL_COMPILER_E2E_ADAPTER is required; the e2e benchmark never substitutes a fake model",
    );
}
const adapterArgs = JSON.parse(process.env.TOOL_COMPILER_E2E_ADAPTER_ARGS ?? "[]");
const counts = (process.env.TOOL_COMPILER_E2E_COUNTS ?? "2,5,10,25,100")
    .split(",")
    .map(Number)
    .filter((value) => Number.isInteger(value) && value > 0);
const iterations = Math.max(1, Number(process.env.TOOL_COMPILER_E2E_ITERATIONS ?? "1"));
const runtimeConfig = path.resolve(
    root,
    process.env.TOOL_COMPILER_E2E_RUNTIME ?? "benchmarks/e2e.runtime.json",
);
const outDir = path.resolve(root, process.env.TOOL_COMPILER_E2E_OUT ?? "reports/e2e");
mkdirSync(outDir, { recursive: true });

run("cargo", ["build", "--quiet", "-p", "tool-compiler-cli"]);
const executable = path.resolve(
    root,
    "target",
    "debug",
    process.platform === "win32" ? "tool-compiler.exe" : "tool-compiler",
);
const compactCatalog = runJson(executable, [
    "catalog",
    "--runtime-config",
    runtimeConfig,
    "--query",
    "echo independent benchmark items",
    "--limit",
    "8",
]);
const wireSchema = JSON.parse(
    readFileSync(path.resolve(root, "schemas/wire-plan.schema.json"), "utf8"),
);
const echoTool = compactCatalog.t.find((tool) => tool.n === "echo");
if (!echoTool) {
    throw new Error("e2e runtime catalog did not expose local echo");
}

const cases = [];
for (const count of counts) {
    const samples = [];
    for (let iteration = 0; iteration < iterations; iteration += 1) {
        const common = {
            protocol: "tool-call-compiler-e2e-v1",
            case_id: `independent-${count}`,
            count,
            task: `Process ${count} independent items with echo. Use index 0..${count - 1}, value item-<index>, and sleep_ms 10. Return every result.`,
        };
        const native = callAdapter({
            ...common,
            mode: "native",
            tool: {
                name: "echo",
                description: "Echo one independent item",
                input_schema: {
                    type: "object",
                    required: ["index", "value", "sleep_ms"],
                    properties: {
                        index: { type: "integer" },
                        value: { type: "string" },
                        sleep_ms: { const: 10 },
                    },
                    additionalProperties: false,
                },
            },
            expected_tool_calls: count,
        });
        const compiled = callAdapter({
            ...common,
            mode: "compiled",
            tools: [
                {
                    name: "run_compiled_program",
                    description:
                        "Execute one compact catalog-bound tool DAG as one model-visible call",
                    input_schema: {
                        type: "object",
                        required: ["program"],
                        properties: { program: wireSchema },
                    },
                },
            ],
            compact_catalog: compactCatalog,
            echo_tool_id: echoTool.i,
            expected_model_visible_calls: 1,
        });

        let runtime = {
            success: false,
            wall_ms: 0,
            result_bytes: 0,
            result_tokens_estimated: 0,
            error: undefined,
        };
        if (compiled.program) {
            const programPath = path.join(
                outDir,
                `program-${count}-${iteration + 1}.json`,
            );
            writeFileSync(programPath, JSON.stringify(compiled.program));
            const started = performance.now();
            try {
                const result = runJson(executable, [
                    "run-program",
                    programPath,
                    "--runtime-config",
                    runtimeConfig,
                    "--result-mode",
                    "minimal",
                ]);
                const serialized = JSON.stringify(result);
                runtime = {
                    success: result.status === "success",
                    wall_ms: performance.now() - started,
                    result_bytes: Buffer.byteLength(serialized),
                    result_tokens_estimated: estimateTokens(serialized),
                    error: undefined,
                };
            } catch (error) {
                runtime = {
                    ...runtime,
                    wall_ms: performance.now() - started,
                    error: String(error.message ?? error),
                };
            }
        }

        const programText = JSON.stringify(compiled.program ?? null);
        samples.push({
            native,
            compiled: {
                ...compiled,
                program_bytes: Buffer.byteLength(programText),
                program_tokens_estimated: estimateTokens(programText),
                runtime,
                success: Boolean(compiled.success && runtime.success),
                wall_ms: Number(compiled.wall_ms ?? 0) + runtime.wall_ms,
            },
        });
    }
    cases.push(summarize(count, samples));
}

const report = {
    generated_at: new Date().toISOString(),
    protocol: "tool-call-compiler-e2e-v1",
    adapter,
    model: process.env.TOOL_COMPILER_E2E_MODEL ?? null,
    iterations,
    counts,
    catalog_bytes: Buffer.byteLength(JSON.stringify(compactCatalog)),
    catalog_tokens_estimated: estimateTokens(JSON.stringify(compactCatalog)),
    cases,
};
writeFileSync(path.join(outDir, "summary.json"), JSON.stringify(report, null, 2));
writeFileSync(path.join(outDir, "summary.md"), markdown(report));
console.log(markdown(report));

function callAdapter(request) {
    const started = performance.now();
    const result = runJson(adapter, adapterArgs, JSON.stringify(request));
    return {
        success: Boolean(result.success),
        wall_ms: Number(result.wall_ms ?? performance.now() - started),
        input_tokens: numberOrNull(result.input_tokens),
        output_tokens: numberOrNull(result.output_tokens),
        schema_tokens: numberOrNull(result.schema_tokens),
        turns: numberOrNull(result.turns),
        tool_calls: numberOrNull(result.tool_calls),
        invalid_plans: Number(result.invalid_plans ?? 0),
        cost_usd: numberOrNull(result.cost_usd),
        error: result.error ?? null,
        ...(result.program ? { program: result.program } : {}),
    };
}

function summarize(count, samples) {
    const side = (name) => {
        const rows = samples.map((sample) => sample[name]);
        return {
            success_rate: mean(rows.map((row) => (row.success ? 1 : 0))),
            wall_ms: mean(rows.map((row) => Number(row.wall_ms ?? 0))),
            input_tokens: meanNullable(rows.map((row) => row.input_tokens)),
            output_tokens: meanNullable(rows.map((row) => row.output_tokens)),
            schema_tokens: meanNullable(rows.map((row) => row.schema_tokens)),
            turns: meanNullable(rows.map((row) => row.turns)),
            tool_calls: meanNullable(rows.map((row) => row.tool_calls)),
            invalid_plan_rate: mean(
                rows.map((row) => (Number(row.invalid_plans ?? 0) > 0 ? 1 : 0)),
            ),
            cost_usd: sumNullable(rows.map((row) => row.cost_usd)),
        };
    };
    const native = side("native");
    const compiled = side("compiled");
    return {
        count,
        native,
        compiled,
        speedup:
            compiled.wall_ms > 0
                ? Number((native.wall_ms / compiled.wall_ms).toFixed(3))
                : null,
        samples,
    };
}

function runJson(command, args, input) {
    const result = run(command, args, input);
    try {
        return JSON.parse(result.stdout);
    } catch (error) {
        throw new Error(
            `${command} returned invalid JSON: ${error.message}\n${result.stdout}`,
        );
    }
}

function run(command, args, input) {
    const result = spawnSync(command, args, {
        cwd: root,
        input,
        encoding: "utf8",
        stdio: ["pipe", "pipe", "pipe"],
        maxBuffer: 128 * 1024 * 1024,
    });
    if (result.status !== 0) {
        throw new Error(
            `${command} ${args.join(" ")} failed\n${result.stderr || result.stdout}`,
        );
    }
    return result;
}

function estimateTokens(value) {
    return Math.ceil(Buffer.byteLength(value) / 4);
}

function numberOrNull(value) {
    if (value === null || value === undefined || value === "") {
        return null;
    }
    return Number.isFinite(Number(value)) ? Number(value) : null;
}

function mean(values) {
    return values.reduce((sum, value) => sum + value, 0) / Math.max(values.length, 1);
}

function meanNullable(values) {
    const present = values.filter((value) => value !== null);
    return present.length ? mean(present) : null;
}

function sumNullable(values) {
    const present = values.filter((value) => value !== null);
    return present.length ? present.reduce((sum, value) => sum + value, 0) : null;
}

function markdown(report) {
    const lines = [
        "# Agent end-to-end benchmark",
        "",
        `Generated: ${report.generated_at}`,
        `Model: ${report.model ?? "adapter did not report model"}`,
        "",
        "| Calls | Native success | Compiled success | Native ms | Compiled ms | Speedup | Native turns | Compiled turns | Invalid plans |",
        "| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ];
    for (const row of report.cases) {
        lines.push(
            `| ${row.count} | ${(row.native.success_rate * 100).toFixed(0)}% | ${(row.compiled.success_rate * 100).toFixed(0)}% | ${row.native.wall_ms.toFixed(1)} | ${row.compiled.wall_ms.toFixed(1)} | ${row.speedup?.toFixed(2) ?? "-"}x | ${row.native.turns ?? "-"} | ${row.compiled.turns ?? "-"} | ${(row.compiled.invalid_plan_rate * 100).toFixed(0)}% |`,
        );
    }
    lines.push("");
    return `${lines.join("\n")}\n`;
}
