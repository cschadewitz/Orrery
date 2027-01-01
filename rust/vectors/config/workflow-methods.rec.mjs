// `workflows.list`, `workflows.get` and the path that `runs.get` shows, over the workflows that ship and the runs
// of packages/daemon/test/fixture.ts, from packages/daemon/test/workflow-methods.test.ts: which definition an id
// and a version name, and which edge a run took to each step. Every step is asked for before and after the store
// has the older definitions. What a whole view and a whole run look like is in workflow-views and reads/read-model.
import { fileURLToPath } from "node:url";
import { loadWorkflows, OrreryEventSchema, parseWorkflow } from "@orrery/core";
import { dispatch, methods, ReadModel } from "@orrery/daemon";
import { fixture } from "../../../packages/daemon/test/fixture.js";

const ROOT = fileURLToPath(new URL("../../..", import.meta.url));
/** The workflow that the runs say they were started against. */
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
/** The definitions that a store may have, and no file. */
const STORED = {
  "sdlc 1": `
id: sdlc
name: SSO delivery loop
version: "1"
start: start
nodes:
  start: { type: start }
  build: { type: agent, agent: { role: builder }, template: sdlc/build }
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
`,
  // The one that run-gate would have been on: with its nodes, and the edge between them.
  "sdlc 2": `
id: sdlc
name: SSO delivery loop
version: "2"
start: start
nodes:
  start: { type: start }
  write: { type: agent, agent: { role: builder }, template: sdlc/build }
  approve: { type: gate, question: "Ship it?" }
  done: { type: end }
edges:
  - { from: start, to: write }
  - { from: write, to: approve }
  - { from: approve, to: done }
`,
  "nightly 1": `
id: nightly
name: nightly
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
`,
};
const STATES = [[], ["sdlc 1"], ["sdlc 1", "nightly 1"], ["sdlc 2"]];

const opened = new Map();
/** The daemon whose store has these definitions too. */
function open(stored) {
  const key = stored.join();
  if (!opened.has(key))
    opened.set(
      key,
      (async () => {
        const f = await fixture();
        for (const def of (await loadWorkflows(["workflows/*.yaml"], ROOT)).list())
          f.orchestrator.workflows.register(def);
        f.orchestrator.workflows.register(parseWorkflow(SDLC));
        for (const name of stored) await f.stores.workflows.put(parseWorkflow(STORED[name]));
        const reads = new ReadModel({ orchestrator: f.orchestrator });
        return { orreryVersion: "0.1.0-test", capabilities: ["runs.read"], storeDir: "/work", reads };
      })(),
    );
  return opened.get(key);
}

/** The part of an answer that depends on what is asked here. */
const PARTS = {
  "workflows.list": (result) => result,
  "workflows.get": ({ asOf, workflow: { id, version, pinned, versions, nodes, edges } }) => ({
    asOf,
    workflow: { id, version, pinned, versions, nodes: nodes.map((node) => node.id), edges },
  }),
  "runs.get": ({ asOf, run: { workflowVersion, workflowPinned }, steps, traversal }) => ({
    asOf,
    run: { workflowVersion, workflowPinned },
    steps: steps.map(({ id, startedAt, finishedAt }) => ({ id, startedAt, finishedAt })),
    traversal,
  }),
};

const get = (id, version) => ["workflows.get", { id, ...(version === undefined ? {} : { version }) }];
const CALLS = [
  ["workflows.list", {}],
  ...["sdlc", "nightly", "program", "program::decide", "ai-sdlc", "ai-sdlc::plan", "nope", "sdlc::fanout"].flatMap(
    (id) => [undefined, "1", "2", "9"].map((version) => get(id, version)),
  ),
  ...["run-parent", "run-child-ok", "run-child-gone", "run-gate", "run-lost", "run-old", "run-none"].map((runId) => [
    "runs.get",
    { runId },
  ]),
];

export default {
  given: {
    run: async () => {
      const { stores, asOf } = await fixture();
      const events = [];
      for (const runId of await stores.events.listRuns()) events.push(...(await stores.events.read(runId)));
      return {
        asOf,
        // Their own ids are random, and nothing here tells of them.
        events: events
          .map((event) => ({ ...OrreryEventSchema.parse(event), id: `evt-${event.runId}-${event.seq}` }))
          .sort((a, b) => Date.parse(a.at) - Date.parse(b.at)),
        workflow: SDLC,
        stored: STORED,
      };
    },
    cases: [{ name: "given", input: null }],
  },
  calls: {
    run: async ({ stored, method, params }) => {
      const envelope = JSON.stringify({ kind: "request", id: 7, method, params });
      const answer = await dispatch(envelope, methods, await open(stored));
      if (!answer.ok) return { error: { code: answer.error.code, message: answer.error.message } };
      return { result: PARTS[method](JSON.parse(JSON.stringify(answer.result))) };
    },
    cases: STATES.flatMap((stored) => CALLS.map(([method, params]) => ({ input: { stored, method, params } }))),
  },
};
