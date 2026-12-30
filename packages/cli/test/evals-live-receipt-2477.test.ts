/**
 * What the evals acceptance run leaves behind when it goes wrong (#2477, evals-live-receipt.ts). A
 * scripted command stands in for `orrery eval` and a local server for the model, so each failure is
 * made on purpose and nothing is spent.
 */
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { evalReport, EvalSuiteSchema, type ExperimentState } from "@orrery/core";
import { boundedRun, cleanText, collect, EvalsReceipt } from "./evals-live-receipt.js";
import { listen, liveProxy } from "./live-model-proxy.js";

const KEY = "the-key-this-run-holds";
const DIGEST = `sha256:${"a".repeat(64)}`;
const EXPERIMENT = "exp_01MB23FRNDJPZDBRJHE4YWY7HF";

/** An experiment with one trial that passed, one whose run failed, and a judge that said too much. */
function experiment(root: string): ExperimentState {
  const suite = EvalSuiteSchema.parse({
    id: "s",
    target: { workflow: "w" },
    cases: [{ id: "one", vars: { change: "CASE-INPUT-CANARY" }, expected: "EXPECTED-CANARY" }],
    variants: [{ id: "baseline" }, { id: "weaker" }],
    repeats: 1,
    graders: [
      { id: "finished", type: "outcome" },
      { id: "judged", type: "judge", agent: "claude", rubric: "RUBRIC-CANARY", artifacts: ["review"], required: false },
    ],
  });
  const trial = (variantId: string) => ({
    plan: { trialId: `one.${variantId}.1`, caseId: "one", variantId, repeat: 1 },
    attempt: 1,
    runId: `run_${variantId}`,
    status: "finished" as const,
    durationMs: 5,
    round: 1,
  });
  return {
    experimentId: EXPERIMENT,
    createdAt: "2026-12-30T00:00:00.000Z",
    suite,
    pins: { suiteRevision: DIGEST, workflows: { baseline: { id: "w", version: "1", revision: DIGEST } } },
    trials: [
      {
        ...trial("baseline"),
        outcome: "success",
        grades: [
          { graderId: "finished", verdict: "pass", reason: "it ended in success" },
          {
            graderId: "judged",
            verdict: "pass",
            reason: `${KEY} sk-ant-abcdef123456 ${root}/secret-place \u001b[31m${"long ".repeat(200)}`,
            judge: { agentId: "claude", model: "m", rubricRevision: DIGEST },
          },
        ],
      },
      {
        ...trial("weaker"),
        outcome: "failure",
        grades: [{ graderId: "finished", verdict: "fail", reason: "it ended in failure" }],
      },
    ],
    ended: { at: "2026-12-30T00:01:00.000Z", outcome: "completed" },
    spent: [],
    seq: 9,
  };
}

interface Receipt {
  status: string;
  accepted: boolean;
  problems: string[];
  about: Record<string, unknown>;
  spend: { estimatedUsd: number; inFlightUsd: number; atMostUsd: number; usage: { calls: number } };
  experiment?: {
    pins: unknown;
    judge: unknown;
    trials: { trialId: string; attempt: number; outcome?: string; grades: { verdict: string; reason: string }[] }[];
  };
}

describe.runIf(process.platform !== "win32")("the evals acceptance receipt (#2477)", () => {
  let root: string;
  let dir: string;
  let upstream: Server;
  let proxy: Awaited<ReturnType<typeof liveProxy>>;
  let receipt: EvalsReceipt;

  beforeEach(async () => {
    root = mkdtempSync(join(tmpdir(), "orrery-evals-receipt-"));
    dir = join(root, "out");
    // A model that never answers: a call to it stays in flight until the test ends.
    upstream = createServer(() => {});
    proxy = await liveProxy(KEY, { maxCalls: 5, maxUsd: 1, maxTokens: 100, upstream: await listen(upstream) });
    receipt = new EvalsReceipt({
      dir,
      about: { source: "abc123", model: "m", adapter: "1.2.3" },
      modelName: "m",
      usage: () => proxy.usage,
      judge: "judged",
      secrets: [KEY],
      root,
    });
  });
  afterEach(async () => {
    for (const server of [upstream, proxy.server]) {
      server.closeAllConnections();
      server.close();
    }
    await receipt.finish(0);
    rmSync(root, { recursive: true, force: true });
  });

  const saved = () => JSON.parse(readFileSync(join(dir, "evidence.json"), "utf8")) as Receipt;

  /** `orrery eval`, as a script: `run`, `list`, `show` and `page` are the bodies for each call. */
  function cli(script: Partial<Record<"run" | "list" | "show" | "page", string>>) {
    const state = experiment(root);
    writeFileSync(join(root, "result.json"), JSON.stringify({ ...state, report: evalReport(state) }));
    const file = join(root, "cli.mjs");
    writeFileSync(
      file,
      `import { readFileSync } from "node:fs";
const [command, a, b] = process.argv.slice(2);
const result = readFileSync(${JSON.stringify(join(root, "result.json"))}, "utf8");
const which = command === "run" ? "run" : a === "--json" ? "list" : b === "--json" ? "show" : "page";
if (which === "run") { ${script.run ?? "process.stdout.write(result);"} }
if (which === "list") { ${script.list ?? `console.log(JSON.stringify({ experiments: [{ experimentId: "${EXPERIMENT}" }] }));`} }
if (which === "show") { ${script.show ?? "process.stdout.write(result);"} }
if (which === "page") { ${script.page ?? 'console.log("# Eval: s");'} }
`,
    );
    return (timeoutMs: number, ...args: string[]) =>
      boundedRun(process.execPath, [file, ...args], { cwd: root, env: {}, timeoutMs, graceMs: 200 });
  }
  const run = (script: Parameters<typeof cli>[0], runTimeoutMs = 20_000) =>
    collect(cli(script), "s", { runTimeoutMs }, receipt);

  it("exists before anything is run, and claims nothing", () => {
    expect(saved()).toMatchObject({ status: "running", accepted: false, about: { source: "abc123" } });
    expect(readFileSync(join(dir, "usage.txt"), "utf8")).toContain("0 calls");
  });

  it("keeps each trial, its grades and the pins, and is complete and accepted only at the end", async () => {
    await run({});
    receipt.accept();
    expect(saved()).toMatchObject({ status: "running", accepted: false });
    await receipt.finish();
    const { status, accepted, problems, experiment: e } = saved();
    expect({ status, accepted, problems }).toEqual({ status: "complete", accepted: true, problems: [] });
    expect(e).toMatchObject({
      pins: { suiteRevision: DIGEST, workflows: { baseline: { id: "w", version: "1", revision: DIGEST } } },
      judge: { asked: 1, ungraded: 0, agreedWithTheChecks: 1 },
      trials: [
        { trialId: "one.baseline.1", attempt: 1, outcome: "success" },
        {
          trialId: "one.weaker.1",
          attempt: 1,
          outcome: "failure",
          grades: [{ graderId: "finished", verdict: "fail", reason: "it ended in failure" }],
        },
      ],
    });
  });

  it("is complete but not accepted when a check fails after the result was read", async () => {
    await run({});
    await receipt.finish();
    expect(saved()).toMatchObject({ status: "complete", accepted: false });
  });

  it("holds no key, path, case input, expected result or rubric, and cuts a judge's words short", async () => {
    await run({ page: `console.log("a line with ${KEY} and " + process.cwd());` });
    await receipt.finish();
    const all = readdirSync(dir).map((name) => readFileSync(join(dir, name), "utf8"));
    expect(all).toHaveLength(3);
    for (const text of all)
      for (const secret of [KEY, "sk-ant-", root, "\u001b", "INPUT-CANARY", "EXPECTED-CANARY", "RUBRIC-CANARY"])
        expect(text).not.toContain(secret);
    const { reason } = saved().experiment!.trials[0]!.grades[1]!;
    expect(reason).toMatch(/^\[key\] \[key\] <root>\/secret-place /);
    expect(reason.length).toBeLessThanOrEqual(301);
  });

  it("reads the trials from the journal when the run's own output is cut off", async () => {
    await run({ run: "process.stdout.write(result.slice(0, 200)); process.exitCode = 1;" });
    receipt.accept();
    await receipt.finish();
    const { status, accepted, problems, experiment: e } = saved();
    expect({ status, accepted }).toEqual({ status: "incomplete", accepted: false });
    expect(problems[0]).toContain("eval run (exit 1) printed no readable JSON");
    expect(e!.trials.map((t) => t.grades.length)).toEqual([2, 1]);
    expect(e!.pins).toMatchObject({ suiteRevision: DIGEST });
  });

  it("keeps the trials when the report cannot be printed", async () => {
    await run({ page: 'console.error("no report"); process.exitCode = 1;' });
    await receipt.finish();
    expect(saved()).toMatchObject({
      status: "incomplete",
      problems: [expect.stringContaining("the report could not be printed (exit 1): no report")],
      experiment: { trials: [{ trialId: "one.baseline.1" }, { trialId: "one.weaker.1" }] },
    });
  });

  it("says that nothing was recorded when the command cannot start", async () => {
    const missing = (timeoutMs: number) => boundedRun(join(root, "missing"), [], { cwd: root, env: {}, timeoutMs });
    await collect(missing, "s", { runTimeoutMs: 1_000 }, receipt);
    await receipt.finish();
    const { status, problems, experiment: e } = saved();
    expect(status).toBe("incomplete");
    expect(e).toBeUndefined();
    expect(problems[0]).toContain("eval run could not start");
    expect(problems).toContain("no experiment was recorded");
  });

  it("stops a run at its limit, even one that ignores being asked, and counts the call in flight", async () => {
    const call = fetch(`${proxy.url}/v1/messages`, {
      method: "POST",
      body: JSON.stringify({ model: "claude-haiku-5-5", max_tokens: 100, messages: [] }),
    }).catch(() => undefined);
    await expect.poll(() => proxy.usage.reservedUsd).toBeGreaterThan(0);
    const { ran } = await run({ run: 'process.on("SIGTERM", () => {}); setInterval(() => {}, 1000);' }, 500);
    expect(ran).toMatchObject({ timedOut: true, signal: "SIGKILL" });
    await receipt.finish(100);
    const { status, problems, spend, experiment: e } = saved();
    expect(status).toBe("incomplete");
    expect(problems).toContain("eval run was stopped at its time limit");
    expect(problems.some((p) => p.includes("still in flight"))).toBe(true);
    expect(spend).toMatchObject({ estimatedUsd: 0, usage: { calls: 1 } });
    expect(spend.inFlightUsd).toBeGreaterThan(0);
    expect(spend.atMostUsd).toBe(spend.inFlightUsd);
    expect(e!.trials).toHaveLength(2);
    upstream.closeAllConnections();
    await call;
  });

  it("cleans a text by itself", () => {
    expect(cleanText("a\nb\u202e sk-live_123456 ok", {})).toBe("a b  [key] ok");
  });
});
