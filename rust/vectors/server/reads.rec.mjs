// Every read method, asked by every kind of caller, over the store of world.mjs: what is answered, what
// is refused and written to the audit log, and which logs were read for it.
import { isDeepStrictEqual } from "node:util";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { OPERATIONS } from "../../../packages/daemon/src/auth/operations.js";
import { CONFIG, open, WORLD } from "./daemon.mjs";
import { CALLERS } from "./world.mjs";

const RUNS = [...new Set(WORLD.events.map((event) => event.runId)), "run-none", ""];
const ARTIFACTS = [...WORLD.artifacts.map(({ artifact }) => artifact.id), "art-none"];
const NAMED = [
  "run-alice",
  "run-alice-docs",
  "run-bob",
  "run-nobody",
  "run-secret",
  "run-dry",
  "run-memory",
  "run-none",
];
const page = { limit: 500 };
const listed = (...ids) => ({ ...page, runIds: ids });

/** The calls of a topic, made in turn of one daemon: the first is over cold caches. */
const TOPICS = {
  hello: [
    ["hello", { client: "app", protocol: PROTOCOL_VERSION }],
    ["hello", {}],
    ["runs.nothing", {}],
    ["constructor", {}],
  ],
  runs: [
    ["runs.list", {}],
    ["runs.list", { ...page, operations: true }],
    ["runs.list", { dryRuns: "include" }],
    ["runs.list", { dryRuns: "only" }],
    ["runs.list", { limit: 2 }],
    ["runs.list", { limit: 2, offset: 1 }],
    ["runs.list", { limit: 2, offset: 500 }],
    ["runs.list", { roots: true }],
    ["runs.list", { status: ["waiting"] }],
    ["runs.list", { status: ["cancelled", "failed"], operations: true }],
    ["runs.list", { outcome: ["failure"] }],
    ["runs.list", { workflowId: "gated" }],
    ["runs.list", { workflowId: "gated", workflowVersion: "2" }],
    ["runs.list", { requestId: "req-1" }],
    ["runs.list", { workItemId: "wi-2" }],
    ["runs.list", { createdFrom: "2026-03-01T09:00:30.000Z", createdTo: "2026-03-01T09:01:00.000Z" }],
    ["runs.list", listed(...NAMED)],
    ["runs.list", listed("run-disputed", "run-unfiled", "run-legacy")],
    ["runs.list", { parentRunId: "run-alice" }],
    ["runs.list", { parentRunId: "run-bob" }],
    ["runs.list", { parentRunId: "run-none" }],
    ["runs.list", { limit: 0 }],
    ["runs.list", { cursor: "x" }],
  ],
  waiting: [
    ["inputs.list", {}],
    ["inputs.list", {}],
    ["inputs.list", { kind: ["permission"] }],
    ["inputs.list", { kind: ["decision"] }],
    ["inputs.list", { revisionRunIds: ["run-alice", "run-bob"] }],
    ["inputs.list", { revisionRunIds: ["run-none"] }],
    ["inputs.list", { revisionRunIds: [] }],
    ["claims.list", {}],
    ["claims.list", {}],
    ["claims.list", { workItemId: "wi-1" }],
    ["claims.list", { workItemId: "wi-2" }],
    ["claims.list", { workItemId: "wi-none" }],
    ["claims.list", { runId: "run-alice", workItemId: "wi-2" }],
  ],
  one: RUNS.flatMap((runId) => [
    ["runs.get", { runId }],
    ["runs.events", { runId }],
    ["inputs.list", { runId }],
    ["claims.list", { runId }],
    ["artifacts.list", { runId }],
    ["search", { query: "needle", runId }],
  ]),
  more: [
    ...NAMED.flatMap((runId) => [
      ["runs.get", { runId, operations: true }],
      ["runs.events", { runId, limit: 2 }],
      ["runs.events", { runId, before: 4, limit: 2 }],
      ["runs.events", { runId, after: 1, types: ["step.started", "artifact.recorded"] }],
      ["runs.events", { runId, protocol: { major: 2, minor: 0 } }],
      ["runs.recovery", { runId }],
      ["runs.dryRunReport", { runId }],
    ]),
    ["runs.events", { runId: "run-alice", stepRunId: "run-alice-gate" }],
    ["runs.events", { runId: "run-alice", before: 4, after: 1 }],
    ["runs.events", { runId: "run-secret", before: 4, after: 1 }],
    ["runs.recovery", { runId: "run-bob-old", checkpoint: "run-bob-old-build" }],
  ],
  artifacts: [
    ["artifacts.list", {}],
    ["artifacts.list", {}],
    ["artifacts.list", { limit: 2, offset: 1 }],
    ["artifacts.list", { name: "spec" }],
    ["artifacts.list", { kind: "report" }],
    ["artifacts.list", { producedByStepRunId: "run-alice-gate" }],
    ["artifacts.list", { producedByStepRunId: "run-secret-gate" }],
    ...ARTIFACTS.map((artifactId) => ["artifacts.get", { artifactId }]),
    ...["run-alice", "run-bob", "run-secret", "run-none"].map((runId) => ["artifacts.get", { runId, name: "spec" }]),
    ["artifacts.get", { runId: "run-alice", name: "spec", version: 1 }],
    ["artifacts.get", { runId: "run-alice", name: "spec", version: 9 }],
    ["artifacts.get", { artifactId: "art-alice", maxBytes: 4 }],
    ["artifacts.get", { artifactId: "art-secret", maxBytes: 4 }],
    ["artifacts.get", { artifactId: "art-alice", runId: "run-alice", name: "spec" }],
    ["artifacts.get", {}],
  ],
  workflows: [
    ["workflows.list", {}],
    ...["gated", "gated::fan::docs", "gated::fan::none", "other", "secret", "secret::gate", "none", "", "../gated"].map(
      (id) => ["workflows.get", { id }],
    ),
    ["workflows.get", { id: "gated", version: "1" }],
    ["workflows.get", { id: "gated::fan::docs", version: "1" }],
    ["workflows.get", { id: "gated", version: "9" }],
    ["workflows.get", { id: "secret", version: "9" }],
  ],
  search: [
    ["search", { query: "needle", limit: 100 }],
    ["search", { query: "  NEEDLE ", limit: 100 }],
    ["search", { query: "needle", limit: 3 }],
    ["search", { query: "needle", kinds: ["artifact"], limit: 100 }],
    ["search", { query: "needle", kinds: ["event"], limit: 100 }],
    ["search", { query: "needle", kinds: ["artifact"], runId: "run-alice" }],
    ["search", { query: "needle", kinds: ["event"], runId: "run-alice" }],
    ["search", { query: "nothing like it" }],
    ["search", { query: "n" }],
  ],
  agents: [
    ["agents.list", {}],
    ["agents.detect", { agents: ["claude", "far", "keyed"] }],
    ["agents.detect", { agents: ["nobody"] }],
    ["agents.ping", { agentId: "keyed" }],
    ["agents.ping", { agentId: "claude" }],
    ["agents.ping", { agentId: "nobody" }],
    ["agents.list", {}],
  ],
  // Of a daemon that also writes. Nothing runs in it, so no step holds a session here.
  sessions: [
    ["hello", { client: "app", protocol: PROTOCOL_VERSION }],
    ...NAMED.flatMap((runId) => {
      const step = { runId, stepRunId: `${runId}-gate` };
      return [
        ["runs.liveSession", step],
        ["runs.controlSession", { ...step, sessionId: `sess-${runId}`, control: { kind: "steer", text: "Now." } }],
        ["runs.controlSession", { ...step, sessionId: `sess-${runId}`, control: { kind: "no such control" } }],
      ];
    }),
    ["runs.liveSession", { runId: "run-alice", stepRunId: "run-alice-build" }],
    ["runs.liveSession", { runId: "run-alice", stepRunId: "none" }],
    ["runs.liveSession", { runId: "run-alice" }],
    ...["gated", "other", "secret", "none"].map((workflowId) => ["runs.start", { workflowId, idempotencyKey: "once" }]),
  ],
  workspace: [
    ["config.get", { flatSchema: false }],
    ["config.set", { text: "version: 1\n" }],
    ["secrets.list", {}],
    ["secrets.check", { id: "key" }],
    ["secrets.check", { id: "other" }],
    ["secrets.check", { id: "none" }],
    ["secrets.check", { id: "../key" }],
    ["secrets.list", { id: "key" }],
  ],
};

const plain = (value) => JSON.stringify(value);
/** The two schemas of `config.get` are compared by the vectors of `config/schema`. */
export const shorten = (method, step) => {
  if (method !== "config.get" || !step.result) return step;
  const { schema, formSchema, ...result } = step.result;
  return { ...step, result: { ...result, schemas: [typeof schema, typeof formSchema] } };
};

async function play(caller, topic) {
  const daemon = await open(caller, { control: topic === "sessions" });
  try {
    const steps = [];
    for (const [method, params] of TOPICS[topic]) steps.push(shorten(method, await daemon.call(method, params)));
    return steps;
  } finally {
    await daemon.close();
  }
}

const METHODS = [...Object.keys(OPERATIONS), "runs.nothing", "", "__proto__", "Hello"];

const owners = new Map();
/** The owner's answers are recorded whole, and anyone else's where they are not the owner's. */
async function answers({ caller, topic }) {
  const steps = await play(caller, topic);
  if (caller === "owner") return steps;
  if (!owners.has(topic)) owners.set(topic, await play("owner", topic));
  return steps.map((step, index) => {
    const { result, ...rest } = step;
    return result !== undefined && isDeepStrictEqual(result, owners.get(topic)[index].result)
      ? { result: "the owner's", ...rest }
      : step;
  });
}

/** What each method there is says to this caller when its params are none of its own: the methods by answer. */
async function matrix({ caller, control }) {
  const daemon = await open(caller, { control });
  try {
    const answers = {};
    for (const method of METHODS) {
      const { result, error, status, audited, read } = await daemon.call(method, { "not a param": true });
      const said = [error ? `${error.code} ${error.message}` : "answered", ...(audited ?? [])];
      if (status) said.push(`status ${status}`);
      if (error?.details) said.push(`details ${Object.keys(error.details)}`);
      if (read) said.push(`read ${plain(read)}`);
      const say = said.join("; ").replaceAll(`'${method}'`, "'<method>'");
      (answers[say] ??= []).push(method);
    }
    return answers;
  } finally {
    await daemon.close();
  }
}

export default {
  world: {
    run: () => ({ ...WORLD, callers: CALLERS, config: CONFIG, methods: METHODS }),
    cases: [{ name: "world", input: null }],
  },
  answers: {
    run: answers,
    // The calls are written with the owner's case alone.
    cases: Object.entries(TOPICS).flatMap(([topic, calls]) =>
      Object.keys(CALLERS).map((caller) => ({
        name: `${topic} as ${caller}`,
        input: { caller, topic, ...(caller === "owner" ? { calls } : {}) },
      })),
    ),
  },
  matrix: {
    run: matrix,
    cases: Object.keys(CALLERS).flatMap((caller) => [
      { name: `${caller}, read only`, input: { caller, control: false } },
      { name: `${caller}, with control`, input: { caller, control: true } },
    ]),
  },
};
