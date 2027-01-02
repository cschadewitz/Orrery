/**
 * A sensitive value of one or two characters stands in ids, fixed words and counters too. Blacked out there,
 * the gap tells everyone who may read the run what the value is, and an event whose schema asks for a fixed
 * word or a number could not be recorded at all.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import type { z } from "zod";
import { OrreryEventSchema, reduceRun, type OrreryEvent, type OrreryEventInput } from "@orrery/core";
import { InMemoryEventStore, InMemoryExecutionStore, ProtectedEventStore, executionEvents } from "@orrery/store";

afterEach(() => vi.restoreAllMocks());

const runId = "run_01JD0000000000000000000001";

async function store(secrets: unknown[]) {
  const execution = new InMemoryExecutionStore();
  await execution.putInputs({ runId, workflowId: "wf", workflowVersion: "1", vars: {}, sensitiveNames: [], secrets });
  return { execution, events: new ProtectedEventStore(new InMemoryEventStore(), execution) };
}
async function shown<T extends OrreryEventInput["type"]>(
  type: T,
  payload: Extract<OrreryEvent, { type: T }>["payload"],
  ...secrets: unknown[]
): Promise<Extract<OrreryEvent, { type: T }>["payload"]> {
  const { execution, events } = await store(secrets);
  const event = { type, runId, payload } as OrreryEventInput;
  const stored = await events.append(event);
  // Whatever the public log shows, the interpreter has the original.
  const [restored] = await executionEvents([stored], execution);
  expect(restored!.payload).toEqual(payload);
  return stored.payload as never;
}

describe("the waits of a run with a short sensitive value", () => {
  const stepRunId = "step_01JD0000000000000000000000";
  const requestId = "input_a1b2c3";

  it("say what is waited for, and name the request and the child runs in whole", async () => {
    for (const secret of ["a", "1", 1, "n"]) {
      const human = { stepRunId, on: "human-input", detail: requestId };
      expect(await shown("step.waiting", human, secret)).toEqual(human);
      const child = { stepRunId, on: "child-run", detail: "run_a1,run_a2" };
      expect(await shown("step.waiting", child, secret)).toEqual(child);
    }
  });

  it("still hide the value in a wait that is told in words", async () => {
    const plan = { stepRunId, on: "dependencies", detail: "the key a1 is not there" };
    expect(await shown("step.waiting", plan, "a1")).toEqual({ ...plan, detail: "the key [REDACTED] is not there" });
  });

  it("leave the run waiting for a person", async () => {
    const { events } = await store(["a"]);
    const workspace = { hostId: "local", cwd: "/w" };
    await events.append({
      type: "run.created",
      runId,
      payload: { workflowId: "wf", workflowVersion: "1", workspace, vars: {}, executionInputsStored: true },
    });
    await events.append({ type: "run.started", runId, payload: {} });
    await events.append({
      type: "step.scheduled",
      runId,
      payload: { stepRunId, nodeId: "gate", nodeType: "gate", attempt: 1 },
    });
    await events.append({ type: "step.waiting", runId, payload: { stepRunId, on: "human-input", detail: requestId } });
    const [step] = Object.values(reduceRun(await events.read(runId)).steps);
    expect(step).toMatchObject({ status: "waiting", waitingOn: "human-input", waitingDetail: requestId });
  });
});

describe("a branch", () => {
  const stepRunId = "step_1";
  it("is shown in whole when the workflow names it, and redacted when an agent did", async () => {
    const own = { stepRunId, branch: "alpha", reason: "failFast" as const };
    expect(await shown("branch.skipped", own, "a")).toEqual(own);
    const spawned = { stepRunId, childRunId: "run_2", branch: "0" };
    expect(await shown("child.spawned", spawned, "0")).toEqual(spawned);
    const item = { stepRunId, childRunId: "run_2", branch: "use-hunter2", workItemId: "wi_1" };
    expect(await shown("child.spawned", item, "hunter2")).toEqual({ ...item, branch: "use-[REDACTED]" });
  });
});

describe("the id of a run's admission", () => {
  const admitted = (key: "requestAdmissionId" | "directAdmissionId") => ({
    workflowId: "wf",
    workflowVersion: "1",
    workspace: { hostId: "local", cwd: "/w" },
    vars: {},
    executionInputsStored: true as const,
    [key]: "admission_7afa6f2f",
  });
  it.each(["requestAdmissionId", "directAdmissionId"] as const)(
    "has no gaps, and stays hidden as a value: %s",
    async (key) => {
      expect(await shown("run.created", admitted(key), "a", 7)).toEqual(admitted(key));
      const own = await shown("run.created", admitted(key), "admission_7afa6f2f");
      expect(own).toEqual({ ...admitted(key), [key]: "[REDACTED]" });
    },
  );
});

describe("a permission that saves a rule", () => {
  it("names its step and its session, and can be read again, whatever is sensitive", async () => {
    const payload = {
      stepRunId: "step_1",
      sessionId: "sess_1",
      title: "create a scoped rule",
      decision: "scoped-rule-save-accepted",
      rule: { basis: "rule" as const, layer: "sidecar" as const, index: 1 },
      scopedApprovalRef: "approval",
      entry: { choice: "save" },
    };
    for (const secret of ["e", "s", 1, "1"]) {
      const { execution, events } = await store([secret]);
      const stored = await events.append({ type: "agent.permission", runId, payload });
      const { stepRunId, sessionId, rule } = payload;
      expect(OrreryEventSchema.parse(stored).payload).toMatchObject({ stepRunId, sessionId, rule });
      expect(stored.payload).not.toHaveProperty("entry");
      const [restored] = await executionEvents(await events.read(runId), execution);
      expect(restored!.payload).toEqual(payload);
    }
  });
});

describe("what a caller or an agent says in words", () => {
  const coordinator = {
    workspaceId: "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
    threadId: "thr_01JD0000000000000000000000",
    actionId: "act-hunter2",
  };
  const created = {
    workflowId: "wf",
    workflowVersion: "1",
    workspace: { hostId: "local", cwd: "/w" },
    vars: {},
    executionInputsStored: true as const,
  };
  it("stays redacted beside the structure", async () => {
    const stated = { ...created, coordinator: { ...coordinator, attribution: "caller-reported" as const } };
    expect((await shown("run.created", stated, "hunter2")).coordinator).toEqual({
      ...stated.coordinator,
      actionId: "act-[REDACTED]",
    });
    const verified = { ...created, coordinator: { ...coordinator, attribution: "verified" as const } };
    expect((await shown("run.created", verified, "2")).coordinator).toEqual(verified.coordinator);

    const plan = {
      stepRunId: "step_1",
      sessionId: "sess_1",
      update: {
        kind: "plan",
        planEntries: [{ content: "use hunter2", status: "pending", priority: "high" }],
        cost: { amount: 2, currency: "USD" },
      },
    };
    expect((await shown("agent.update", plan, "hunter2", 2, "h")).update).toEqual({
      ...plan.update,
      planEntries: [{ content: "use [REDACTED]", status: "pending", priority: "high" }],
    });
    const gone = { stepRunId: "step_1", kind: "analysis", path: "out/a1.md", reason: "a1 is missing" };
    expect(await shown("artifact.rejected", gone, "a1", "a")).toEqual({
      ...gone,
      path: "out/[REDACTED].md",
      reason: "[REDACTED] is missing",
    });
  });
});

/** Text that the schemas ask for, tried in turn. */
const TEXTS = [
  "text",
  "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
  "run_01JD0000000000000000000000",
  "step_01JD0000000000000000000000",
  "thr_01JD0000000000000000000000",
  "a".repeat(64),
  `sha256:${"b".repeat(64)}`,
  "2026-11-22T00:00:00.000Z",
  "daemon/alpha",
  "run.before",
  "hd_01JD0000000000000000000000",
];
interface Leaf {
  path: (string | number)[];
  value: unknown;
}
interface Made {
  value: unknown;
  /** Where the value holds a fixed word, a number or a flag that the schema itself asks for. */
  leaves: Leaf[];
}
type Schema = z.core.$ZodType;

/** Every value of `schema` with all its optional fields: one for each member of a union. */
function everyValue(schema: Schema): Made[] {
  const def = (schema as unknown as { _zod: { def: Record<string, never> & { type: string } } })._zod.def as never as {
    type: string;
    values: unknown[];
    entries: Record<string, unknown>;
    innerType: Schema;
    getter: () => Schema;
    in: Schema;
    out: Schema;
    options: Schema[];
    element: Schema;
    keyType: Schema;
    valueType: Schema;
    shape: Record<string, Schema>;
  };
  const accepts = (value: unknown) => (schema as unknown as z.ZodType).safeParse(value).success;
  const leaf = (value: unknown): Made => ({ value, leaves: [{ path: [], value }] });
  const below = (key: string | number, made: Made) =>
    made.leaves.map(({ path, value }) => ({ path: [key, ...path], value }));
  switch (def.type) {
    case "string": {
      const value = TEXTS.find(accepts);
      if (value === undefined) throw new Error("add a text that this schema accepts to TEXTS");
      return [{ value, leaves: [] }];
    }
    case "number":
      return [leaf([1, 0].find(accepts))];
    case "boolean":
      return [leaf(true)];
    case "null":
      return [{ value: null, leaves: [] }];
    case "literal":
      return [leaf(def.values[0])];
    case "enum":
      return Object.values(def.entries).map(leaf);
    case "optional":
    case "nullable":
    case "default":
    case "prefault":
    case "readonly":
    case "catch":
    case "nonoptional":
      return everyValue(def.innerType);
    case "lazy":
      return everyValue(def.getter());
    case "pipe":
      return everyValue(
        (def.in as unknown as { _zod: { def: { type: string } } })._zod.def.type === "transform" ? def.out : def.in,
      );
    case "union":
      return def.options.flatMap(everyValue);
    case "array":
      return everyValue(def.element).map((made) => ({ value: [made.value], leaves: below(0, made) }));
    case "record":
      return everyValue(def.valueType).map((made) => ({
        value: { [everyValue(def.keyType)[0]!.value as string]: made.value },
        leaves: below(everyValue(def.keyType)[0]!.value as string, made),
      }));
    case "object": {
      const fields = Object.entries(def.shape).map(([name, inner]) => [name, everyValue(inner)] as const);
      const most = Math.max(1, ...fields.map(([, values]) => values.length));
      // The n-th value of each field together, so each is there once without trying every combination.
      return Array.from({ length: most }, (_, n) => {
        const made = fields.map(([name, values]) => [name, values[n % values.length]!] as const);
        return {
          value: Object.fromEntries(made.map(([name, { value }]) => [name, value])),
          leaves: made.flatMap(([name, one]) => below(name, one)),
        };
      });
    }
    // The workflow's and the agents' own data, which no schema describes.
    case "unknown":
    case "any":
      return [{ value: "text", leaves: [] }];
    default:
      throw new Error(`no value for a ${def.type}`);
  }
}
const at = (value: unknown, path: (string | number)[]) =>
  path.reduce<unknown>((inner, key) => (inner as Record<string | number, unknown> | undefined)?.[key], value);

const PAYLOADS = OrreryEventSchema.options.map((option) => {
  const { type, payload } = option.shape as unknown as { type: z.ZodLiteral<OrreryEvent["type"]>; payload: z.ZodType };
  return [type.value, payload] as const;
});
/** The journals of corrections and continuations are sealed whole, by another way. */
const SEALED_WHOLE = new Set(["revision.recorded", "continuation.recorded"]);

describe("every kind of event", () => {
  it.each(PAYLOADS.filter(([type]) => !SEALED_WHOLE.has(type)))(
    "%s keeps each fixed word, number and flag of its schema whatever is sensitive",
    async (type, schema) => {
      for (const made of everyValue(schema)) {
        if (type === "agent.permission") {
          // An explicit Save is sealed whole as well.
          delete (made.value as Record<string, unknown>).scopedApprovalRef;
          delete (made.value as Record<string, unknown>).entry;
        }
        // A short form, such as an option that is only its name, is written out before it is recorded.
        const read = schema.safeParse(made.value);
        if (!read.success) continue;
        const payload = read.data;
        const words = new Set(made.leaves.map(({ value }) => value));
        const letters = [...words].flatMap((word) => (typeof word === "string" ? [...word] : []));
        for (const secrets of [[...words], [...new Set(letters)], [0, 1, "0", "1", true, false]]) {
          const { events } = await store(secrets);
          const stored = await events.append({ type, runId, payload } as OrreryEventInput);
          for (const { path, value } of made.leaves) {
            if (at(payload, path) === undefined) continue;
            expect(at(stored.payload, path), `${type} ${path.join(".")}`).toEqual(value);
          }
        }
      }
    },
  );
});
