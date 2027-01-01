// A daemon on loopback, which takes anyone for the owner of it, over the stores of the TypeScript's own
// tests: packages/daemon/test/read-methods.test.ts, workflow-methods.test.ts and search.test.ts. The
// calls are theirs, and some more of what a client may send.
import { fileURLToPath } from "node:url";
import {
  HostSpecSchema,
  OrreryEventSchema,
  WorkflowDefinitionSchema,
  loadWorkflows,
  parseWorkflow,
} from "@orrery/core";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { artifactFixture, emptyFixture, fixture, STEP_MS } from "../../../packages/daemon/test/fixture.js";
import { CONFIG, open, WORLD } from "./daemon.mjs";
import { CALLERS } from "./world.mjs";

const ROOT = fileURLToPath(new URL("../../..", import.meta.url));

/** The workflow that the runs of the fixture were started on, as workflow-methods.test.ts has it. */
const SDLC = `
id: sdlc
name: SSO delivery loop
version: "2"
start: start
nodes:
  start: { type: start }
  build: { type: agent, agent: { role: builder }, template: sdlc/build }
  fanout: { type: parallel, branches: { "auth-ui": { workflow: sdlc-item } } }
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: fanout }
  - { from: fanout, to: done }
`;
const nightly = `
id: nightly
name: nightly
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
`;

/** A store as data, for the daemon of either language to be opened over. */
async function worldOf({ stores, orchestrator, clock }, more = {}) {
  const runs = await stores.events.listRuns();
  const events = (await Promise.all(runs.map((runId) => stores.events.read(runId)))).flat();
  const artifacts = await stores.artifacts.list({});
  const leases = await orchestrator.listLeases();
  return {
    ...WORLD,
    now: clock.now(),
    events: events.map((event) => ({ ...event, id: `evt-${event.runId}-${event.seq}` })),
    requests: await stores.requests.list(),
    workItems: await stores.workItems.list(),
    artifacts: await Promise.all(
      artifacts.map(async (artifact) => ({
        artifact,
        body: Buffer.from(await stores.artifacts.bytes(artifact.id)).toString("base64"),
      })),
    ),
    claims: await stores.claims.list(),
    leases: leases.map(({ runId, holder, acquiredAt, ttlMs }) => ({
      runId,
      holder,
      ttlMs,
      at: Date.parse(acquiredAt),
    })),
    ownership: {},
    workflows: [],
    stored: [],
    ...more,
  };
}

/** One run whose agent asks for leave and whose gate waits too. */
async function blocked(hosts) {
  const f = emptyFixture();
  const say = async (type, payload) => {
    f.clock.advance(STEP_MS);
    // A log holds what the schema takes: a mistake here must not become a vector.
    OrreryEventSchema.parse({ type, runId: "run-ask", payload, id: "evt", seq: 0, at: f.clock.isoNow() });
    await f.stores.events.append({ type, runId: "run-ask", payload });
  };
  const workspace = { hostId: "build-box", cwd: "/work/orrery", repo: "orrery", branch: "main" };
  await say("run.created", { workflowId: "sdlc", workflowVersion: "1", workspace, vars: {} });
  await say("run.started", {});
  await say("step.scheduled", { stepRunId: "s-build", nodeId: "build", nodeType: "agent", attempt: 1 });
  await say("step.started", { stepRunId: "s-build", inputArtifactIds: [] });
  await say("agent.session.opened", {
    stepRunId: "s-build",
    sessionId: "sess",
    agentId: "remote",
    hostId: "build-box",
    cwd: "/work/orrery",
  });
  await say("human.requested", {
    stepRunId: "s-build",
    requestId: "hi-perm",
    kind: "permission",
    question: "Run `rm -rf build`?",
    options: [
      { id: "allow", label: "Allow" },
      { id: "reject", label: "Reject", destructive: true },
    ],
    agent: { id: "remote", hostId: "build-box" },
    context: { toolCall: { toolCallId: "tc-1", title: "rm -rf build", toolKind: "execute" } },
  });
  await say("step.waiting", { stepRunId: "s-build", on: "human-input", detail: "hi-perm" });
  await say("step.scheduled", { stepRunId: "s-gate", nodeId: "approve", nodeType: "gate", attempt: 1 });
  await say("step.started", { stepRunId: "s-gate", inputArtifactIds: [] });
  await say("human.requested", {
    stepRunId: "s-gate",
    requestId: "hi-gate",
    kind: "decision",
    question: "Ship it?",
    options: [{ id: "ship", label: "Ship" }],
    context: {},
  });
  await say("step.waiting", { stepRunId: "s-gate", on: "human-input", detail: "hi-gate" });
  await say("run.paused", { reason: "human input" });
  return worldOf(f, { hosts, agents: [] });
}

/** The store of search.test.ts, without the launch inputs that the store protects. */
async function searchable() {
  const f = await artifactFixture();
  const append = async (event) => {
    f.clock.advance(STEP_MS);
    await f.stores.events.append(event);
  };
  const created = { workflowId: "sdlc", workflowVersion: "2", workspace: { hostId: "local", cwd: "/w" }, vars: {} };
  await append({
    type: "step.failed",
    runId: "run-art",
    payload: {
      stepRunId: "s-spec-2",
      error: { code: "AGENT", message: "Upstream refused the Connection" },
      willRetry: true,
    },
  });
  await append({ type: "run.created", runId: "run-new", payload: created });
  await append({
    type: "run.failed",
    runId: "run-new",
    payload: { error: { code: "X", message: "connection reset" } },
  });
  return worldOf(f);
}

const local = [HostSpecSchema.parse({ id: "local", type: "local" })];
const STORES = {
  delivery: async () =>
    worldOf(await fixture(), {
      workflows: [...(await loadWorkflows(["workflows/*.yaml"], ROOT)).list(), parseWorkflow(SDLC, "sdlc.yaml")],
    }),
  artifacts: searchable,
  empty: async () => worldOf(emptyFixture()),
  blocked: () =>
    blocked([...local, HostSpecSchema.parse({ id: "build-box", type: "ssh", host: "build-box.internal" })]),
  "blocked, its host gone": () => blocked(local),
};
const worlds = Object.fromEntries(
  await Promise.all(Object.entries(STORES).map(async ([name, make]) => [name, await make()])),
);

const hello = ["hello", { client: "test/1", protocol: PROTOCOL_VERSION }];
const shipped = worlds.delivery.workflows.map(({ id }) => id).filter((id) => id !== "sdlc");
const nested = worlds.delivery.workflows.flatMap(({ id, nodes }) =>
  Object.entries(nodes)
    .filter(([, node]) => node.body?.graph || node.graph)
    .map(([node]) => `${id}::${node}`),
);
const v1 = parseWorkflow(SDLC.replace('version: "2"', 'version: "1"').replace(/\s+fanout:.*\n/, "\n"), "v1.yaml");
const SCRIPTS = {
  "the runs of a store": [
    "delivery",
    [
      hello,
      ["runs.list"],
      ["runs.list", { limit: 100 }],
      ["runs.list", { status: ["waiting"] }],
      ["runs.list", { status: ["stale", "running"] }],
      ["runs.list", { status: [] }],
      ["runs.list", { status: ["asleep"] }],
      ["runs.list", { parentRunId: "run-parent" }],
      ["runs.list", { roots: true }],
      ["runs.list", { workItemId: "wi-3" }],
      ["runs.list", { requestId: "req-1" }],
      ["runs.list", { limit: 2, offset: 2 }],
      ["runs.list", { operations: true }],
      ...["run-parent", "run-child-ok", "run-gate", "run-lost", "run-old", "run-child-gone", "run-nope"].flatMap(
        (runId) => [
          ["runs.get", { runId }],
          ["runs.events", { runId, limit: 3 }],
        ],
      ),
      ["runs.get", {}],
      ["runs.get", { runId: "" }],
      ["runs.get", { runId: 7 }],
      ["runs.get", { runId: null }],
      ["runs.get", []],
      ["runs.get", "run-parent"],
      ["runs.get", null],
      ["runs.get", { runId: "run-parent", operations: { usage: true } }],
      ["runs.get", { runId: "run-\u{1F600}é" }],
      ["runs.events", { runId: "run-parent", limit: 5 }],
      ["runs.events", { runId: "run-parent", after: 4, limit: 5 }],
      ["runs.events", { runId: "run-parent", before: 6, limit: 3 }],
      ["runs.events", { runId: "run-parent", before: 0 }],
      ["runs.events", { runId: "run-parent", after: 900 }],
      ["runs.events", { runId: "run-parent", types: ["step.failed", "no.such.type"] }],
      ["runs.events", { runId: "run-parent", types: ["no.such.type"] }],
      ["runs.events", { runId: "run-parent", stepRunId: "s-build-1" }],
      ["runs.events", { runId: "run-parent", stepRunId: "s-build-1", types: ["agent.update"] }],
      ["runs.events", { runId: "run-parent", stepRunId: "s-none" }],
      ["runs.events", { runId: "run-parent", stepRunId: "s-build-1", limit: 2 }],
      ["runs.events", { runId: "run-parent", stepRunId: "s-build-1", limit: 2, before: 7 }],
      ["runs.events", { runId: "run-parent", after: 1, before: 5 }],
      ["runs.events", { runId: "run-parent", limit: 0 }],
      ["runs.events", { runId: "run-parent", limit: 100000 }],
      ["runs.events", { runId: "run-parent", after: 1.5 }],
      ["inputs.list"],
      ["inputs.list", { runId: "run-parent" }],
      ["inputs.list", { runId: "run-gate", kind: ["decision"] }],
      ["inputs.list", { kind: ["permission"] }],
      ["inputs.list", { kind: ["anything"] }],
      ["claims.list"],
      ["claims.list", { runId: "run-parent" }],
      ["claims.list", { runId: "run-nope" }],
    ],
  ],
  "the workflows of a store": [
    "delivery",
    [
      ["workflows.list"],
      ...[...shipped, ...nested].map((id) => ["workflows.get", { id }]),
      ["workflows.get", { id: "sdlc" }],
      ["workflows.get", { id: "sdlc", version: "2" }],
      ["workflows.get", { id: "sdlc", version: "1" }],
      ["runs.get", { runId: "run-lost" }],
      // What the start of a run on version 1 would have kept.
      {
        define: WorkflowDefinitionSchema.parse({
          ...v1,
          edges: [
            { from: "start", to: "build" },
            { from: "build", to: "done" },
          ],
        }),
      },
      ["workflows.get", { id: "sdlc", version: "1" }],
      ["workflows.get", { id: "sdlc" }],
      ["runs.get", { runId: "run-lost" }],
      ["runs.get", { runId: "run-parent" }],
      ["runs.get", { runId: "run-old" }],
      ["workflows.get", { id: "nightly", version: "1" }],
      // Only the store has it.
      { define: parseWorkflow(nightly, "nightly.yaml") },
      ["workflows.get", { id: "nightly", version: "1" }],
      ["workflows.get", { id: "nightly" }],
      ["runs.get", { runId: "run-old" }],
      ["workflows.list"],
      ...["nope", "ai-sdlc::plan", "program::decide::matrix", "sdlc::", "::sdlc"].map((id) => [
        "workflows.get",
        { id },
      ]),
      ["workflows.get", { id: "sdlc", version: "" }],
      ["workflows.get", { id: "program::decide", version: "1" }],
      ["workflows.get", {}],
    ],
  ],
  "the artifacts of a store": [
    "artifacts",
    [
      ["artifacts.list"],
      ["artifacts.list", { runId: "run-art" }],
      ["artifacts.list", { runId: "run-nope" }],
      ["artifacts.list", { name: "spec" }],
      ["artifacts.list", { name: "spec", limit: 1, offset: 1 }],
      ["artifacts.list", { kind: "screenshot" }],
      ["artifacts.list", { producedByStepRunId: "s-spec-2" }],
      ...worlds.artifacts.artifacts.map(({ artifact }) => ["artifacts.get", { artifactId: artifact.id }]),
      ["artifacts.get", { runId: "run-art", name: "spec" }],
      ["artifacts.get", { runId: "run-art", name: "spec", version: 1 }],
      ["artifacts.get", { runId: "run-art", name: "spec", version: 9 }],
      ["artifacts.get", { artifactId: "art-spec-v1", maxBytes: 1 }],
      ["artifacts.get", { artifactId: "art-nope" }],
      ["artifacts.get", {}],
      ["artifacts.get", { runId: "run-art" }],
      ["artifacts.get", { artifactId: "art-spec-v1", runId: "run-art", name: "spec" }],
      ["search", { query: "CONNECTION", kinds: ["event"] }],
      ["search", { query: "  connection " }],
      ["search", { query: "connection", limit: 1 }],
      ["search", { query: "connection", runId: "run-art" }],
      ["search", { query: "spec v2", kinds: ["artifact"] }],
      ["search", { query: "PNG", kinds: ["artifact"] }],
      ["search", { query: "s-spec-2" }],
      ["search", { query: " c " }],
      ["search", { query: "" }],
      ["search", {}],
      ["search", { query: "x".repeat(201) }],
      ["search", { query: "é\u{1F600}" }],
      ["search", { query: "connection", limit: 0 }],
      ["search", { query: "connection", kinds: ["log"] }],
    ],
  ],
  "a store with nothing in it": [
    "empty",
    [
      hello,
      ["runs.list"],
      ["inputs.list"],
      ["claims.list"],
      ["artifacts.list"],
      ["workflows.list"],
      ["search", { query: "anything" }],
      ["runs.get", { runId: "run-parent" }],
      ["runs.events", { runId: "run-parent" }],
      ["artifacts.get", { artifactId: "art-spec" }],
    ],
  ],
  "who is blocked": [
    "blocked",
    [["inputs.list"], ["inputs.list", { kind: ["permission"] }], ["runs.get", { runId: "run-ask" }], ["runs.list"]],
  ],
  "who is blocked, on a host that is gone": [
    "blocked, its host gone",
    [["inputs.list"], ["inputs.list", { kind: ["permission"] }], ["runs.get", { runId: "run-ask" }]],
  ],
};

export default {
  worlds: {
    run: (name) => ({ ...worlds[name], callers: CALLERS, config: CONFIG, methods: [] }),
    cases: Object.keys(STORES).map((name) => ({ name, input: name })),
  },
  scripts: {
    run: async ({ store, steps }) => {
      const auth = () => ({ mode: "loopback-unauthenticated" });
      const daemon = await open("owner", { auth, world: worlds[store] });
      try {
        const told = [];
        for (const step of steps)
          if (Array.isArray(step)) told.push(await daemon.call(step[0], step[1], "nobody"));
          else daemon.happen(step);
        return told;
      } finally {
        await daemon.close();
      }
    },
    cases: Object.entries(SCRIPTS).map(([name, [store, steps]]) => ({ name, input: { store, steps } })),
  },
};
