/**
 * #1968, the canary: secrets planted in launch variables, agent output, artifact bodies, error
 * text, completion messages, wait details, plan decisions and risks, and an agent's command line
 * never appear in any binding's answer, for any source, as the principal who may read everything.
 *
 * And the allowlist itself: an answer carries the fields its catalog entry declares and nothing
 * else, whatever the read model holds beside them.
 */
import { beforeAll, describe, expect, it } from "vitest";
import { sha256, type Artifact } from "@orrery/core";
import {
  UI_DATA_LIMITS,
  UI_DATA_SOURCES,
  UiDataQueryResultSchema,
  type UiBinding,
  type UiBindingResult,
  type UiDataSourceId,
} from "@orrery/protocol";
import { projectRow, typedCell, valueAt } from "../src/ui/data/index.js";
import { CANARIES, uiDataFixture, type UiDataFixture } from "./ui-data-fixture.js";

const everySource = (f: UiDataFixture): Record<string, UiBinding> => ({
  runs: { source: "runs.list", limit: 100 },
  failed: { source: "runs.list", params: { status: ["failed"] } },
  byStatus: { source: "runs.countByStatus" },
  byWorkflow: { source: "runs.countByWorkflow" },
  steps: { source: "run.steps", params: { runId: f.runs.alice } },
  canarySteps: { source: "run.steps", params: { runId: "run-canary" } },
  inputs: { source: "inputs.list" },
  agents: { source: "agents.list" },
  slots: { source: "agents.sessionSlots" },
  claims: { source: "claims.list" },
  plans: { source: "plans.list" },
  items: { source: "plan.items", params: { planId: f.plans.sso } },
  schedule: { source: "plan.schedule", params: { planId: f.plans.sso } },
  workflows: { source: "workflows.list" },
  // Spec 1.1 (#1976).
  perHour: { source: "runs.countByTime", params: { window: "P1D" } },
  finishedPerDay: { source: "runs.countByTime", params: { window: "P30D", by: "finished" } },
  dependencies: { source: "plan.dependencies", params: { planId: f.plans.sso } },
  nodes: { source: "workflow.nodes", params: { workflowId: "gated" } },
  edges: { source: "workflow.edges", params: { workflowId: "gated" } },
});

describe("nothing a source does not declare leaves the daemon through a view (#1968)", () => {
  let f: UiDataFixture;
  let results: Record<string, UiBindingResult>;
  let directText: string;

  beforeAll(async () => {
    f = await uiDataFixture();
    // A run with a secret wherever its log and its artifacts can hold one.
    const runId = "run-canary";
    const stepRunId = "step-canary";
    await f.append({
      type: "run.created",
      runId,
      payload: {
        workflowId: "gated",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: `/tmp/${CANARIES.launchVar}` },
        vars: { apiKey: CANARIES.launchVar, nested: { token: CANARIES.launchVar } },
      },
    });
    await f.append({ type: "run.started", runId, payload: {} });
    await f.append({ type: "vars.set", runId, payload: { vars: { later: CANARIES.launchVar } } });
    await f.append({
      type: "step.scheduled",
      runId,
      payload: { stepRunId, nodeId: "gate", nodeType: "agent", attempt: 1 },
    });
    await f.append({ type: "step.started", runId, payload: { stepRunId, inputArtifactIds: [] } });
    await f.append({
      type: "agent.update",
      runId,
      payload: { stepRunId, sessionId: "sess-1", update: { kind: "agent_message_chunk", text: CANARIES.agentOutput } },
    });
    await f.append({
      type: "step.waiting",
      runId,
      payload: { stepRunId, on: "human-input", detail: CANARIES.waitingDetail },
    });
    const body = `# ${CANARIES.artifactBody}\n`;
    const artifact: Artifact = {
      id: "art-canary",
      kind: "spec",
      name: "spec",
      path: "/tmp/art-canary.md",
      mediaType: "text/markdown",
      contentHash: sha256(body),
      size: Buffer.byteLength(body),
      version: 1,
      producedBy: { runId, stepRunId, agentId: "builder" },
      parents: [],
      data: { note: CANARIES.artifactBody },
      createdAt: f.clock.isoNow(),
    };
    await f.stores.artifacts.put(artifact, body);
    await f.append({ type: "artifact.recorded", runId, payload: { stepRunId, artifact } });

    ({ results } = await f.query(f.principals.owner, everySource(f)));
    // What the owner's own direct calls return, for comparison: the secrets are really there.
    const direct = await Promise.all([
      f.call(f.principals.owner, "runs.get", { runId }),
      f.call(f.principals.owner, "runs.get", { runId: f.runs.aliceFailed }),
      f.call(f.principals.owner, "runs.get", { runId: f.runs.bobDone }),
      f.call(f.principals.owner, "runs.events", { runId }),
      f.call(f.principals.owner, "artifacts.get", { artifactId: "art-canary" }),
      f.call(f.principals.owner, "risks.list", { planId: f.plans.sso }),
      f.call(f.principals.owner, "decisions.list", { planId: f.plans.sso }),
      f.call(f.principals.owner, "workflows.get", { id: "gated" }),
      f.call(f.principals.owner, "dependencies.list", { planId: f.plans.sso }),
    ]);
    directText = JSON.stringify(direct);
  });

  it("the secrets are really in the store, where the owner's direct reads find them", () => {
    for (const name of [
      "launchVar",
      "agentOutput",
      "artifactBody",
      "errorText",
      "waitingDetail",
      "decisionQuestion",
      "riskMitigation",
      "nodeDescription",
      "edgeLabel",
      "workflowVar",
      "dependencyRationale",
    ] as const)
      expect(directText, name).toContain(CANARIES[name]);
  });

  it("answers every source, and no answer holds a canary", () => {
    expect(Object.values(results).map((result) => result.state)).toEqual(Object.keys(results).map(() => "ok"));
    const text = JSON.stringify(results);
    for (const [name, canary] of Object.entries(CANARIES)) expect(text, name).not.toContain(canary);
    expect(text).not.toContain("CANARY");
    // The canary run itself is there: by id, status and step, never by what it said.
    expect(text).toContain("run-canary");
    expect(text).toContain("step-canary");
    // The failed run shows its code and not its message.
    const failed = results["failed"]!;
    expect(failed.state === "ok" && failed.rows!.items.map((row) => row["errorCode"])).toEqual(["AGENT_TRANSPORT"]);
  });

  it("is a result the wire schema takes, within the result's byte bound", () => {
    const result = {
      viewId: "view_01JEXAMP1E0000000000000000",
      revision: 1,
      bindings: results,
      asOf: f.clock.isoNow(),
    };
    expect(UiDataQueryResultSchema.safeParse(result).success).toBe(true);
    expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThan(UI_DATA_LIMITS.resultBytes);
  });

  it("carries only the fields each source declares, each a value of its declared type", () => {
    for (const [id, binding] of Object.entries(everySource(f))) {
      const result = results[id]!;
      if (result.state !== "ok") throw new Error(`${id} is ${result.state}`);
      const shapes = UI_DATA_SOURCES[binding.source as UiDataSourceId].shapes as Record<
        string,
        { fields: Record<string, { type: string; idKind?: string }> } | undefined
      >;
      for (const shape of ["rows", "record", "groups"] as const) {
        const answered = result[shape];
        expect(answered === undefined, `${id}.${shape}`).toBe(shapes[shape] === undefined);
        if (!answered) continue;
        const declared = shapes[shape]!.fields;
        expect(Object.keys(answered.fields).sort()).toEqual(Object.keys(declared).sort());
        const rows = "items" in answered ? answered.items : [answered.values];
        for (const row of rows)
          for (const [name, value] of Object.entries(row)) {
            const field = declared[name];
            expect(field, `${id}.${shape}.${name} is not a declared field`).toBeDefined();
            if (field!.type === "id")
              expect(
                Object.keys(value as object)
                  .sort()
                  .join(),
              ).toMatch(/^id(,name)?$/);
            else if (["duration", "count"].includes(field!.type)) expect(typeof value).toBe("number");
            else expect(typeof value).toBe("string");
          }
      }
    }
  });
});

describe("projection by allowlist", () => {
  const shape = UI_DATA_SOURCES["runs.list"].shapes.rows;

  it("drops everything the shape does not name, whatever the model holds", () => {
    const row = projectRow(shape, {
      id: "run_1",
      name: "Checkout",
      status: "running",
      workflowId: "ai-sdlc",
      waitingDetail: "secret detail",
      error: { code: "E_X", message: "secret message" },
      vars: { token: "secret" },
      operations: { cancel: true },
      __proto__: { polluted: true },
    });
    expect(row).toEqual({
      run: { id: "run_1", name: "Checkout" },
      status: "running",
      workflowId: "ai-sdlc",
      errorCode: "E_X",
    });
  });

  it("leaves out a value that does not fit its declared type instead of passing it along", () => {
    const row = projectRow(shape, {
      id: { toString: () => "run_1" },
      status: "exploded",
      workflowId: 7,
      createdAt: "not a time",
      startedAt: "2026-12-10T00:00:00.000Z",
      durationMs: -5,
      workItem: { id: "", title: "x" },
    });
    expect(row).toEqual({ startedAt: "2026-12-10T00:00:00.000Z" });
    expect(typedCell({ type: "count" }, 1.5)).toBeUndefined();
    expect(typedCell({ type: "count" }, Number.MAX_SAFE_INTEGER + 2)).toBeUndefined();
    expect(typedCell({ type: "duration" }, Infinity)).toBeUndefined();
    expect(typedCell({ type: "id" }, "x".repeat(513))).toBeUndefined();
    expect(typedCell({ type: "health" }, "running")).toBeUndefined();
    expect(typedCell({ type: "schedule" }, "ready")).toBe("ready");
  });

  it("makes engine-recorded text inert: one line, no invisible characters, cut to the bound", () => {
    const hostile = `line one\nline two\u202e\u200b\u0007 ${"x".repeat(400)}`;
    const text = typedCell({ type: "text" }, hostile) as string;
    expect(text.length).toBeLessThanOrEqual(UI_DATA_LIMITS.cellChars);
    for (const bad of ["\n", "\u202e", "\u200b", "\u0007"]) expect(text).not.toContain(bad);
    expect(text.startsWith("line one line two")).toBe(true);
    const named = typedCell({ type: "id" }, "run_1", `Deploy\u202e\n${"y".repeat(400)}`) as {
      id: string;
      name: string;
    };
    expect(named.id).toBe("run_1");
    expect(named.name.length).toBeLessThanOrEqual(UI_DATA_LIMITS.cellChars);
    expect(named.name).not.toMatch(/[\n\u202e]/u);
    // A name that is nothing but invisible characters is no name.
    expect(typedCell({ type: "id" }, "run_1", "\u200b\u200b")).toEqual({ id: "run_1" });
  });

  it("reads own properties only: a path through a prototype or an array answers nothing", () => {
    expect(valueAt({ a: { b: 1 } }, "a.b")).toBe(1);
    expect(valueAt({}, "constructor.name")).toBeUndefined();
    expect(valueAt({}, "__proto__")).toBeUndefined();
    expect(valueAt({ a: [1, 2] }, "a.length")).toBeUndefined();
    expect(valueAt("text", "length")).toBeUndefined();
    expect(valueAt(null, "a")).toBeUndefined();
  });
});
