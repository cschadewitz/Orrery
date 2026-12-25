// What the guard lets through, takes out and refuses, over a table whose methods answer with everything
// they are given here, whoever asks: the second line behind the read models, which a real daemon never
// shows, since its models have already left out what the guard would.
import {
  Authorizer,
  MemoryAuditSink,
  OwnershipStore,
  OPERATIONS,
  bindPrincipal,
  orchestratorResolver,
} from "../../../packages/daemon/src/auth/index.js";
import { CALLERS as ISSUED } from "./world.mjs";
import { PRESETS } from "../../../packages/daemon/src/auth/principal.js";
import { OrreryError } from "@orrery/core";

const NOW = "2026-03-01T10:00:00.000Z";
const gated = (more) => ({ workflowId: "gated", ...more });
/** What the resolver tells of each run; a string is what it fails with. */
const RUNS = {
  mine: gated({ startedBy: "alice" }),
  "mine-child": gated({ parentRunId: "mine" }),
  "mine-grandchild": gated({ parentRunId: "mine-child", startedBy: "bob" }),
  "mine-dry": gated({ startedBy: "alice", dryRun: true }),
  "mine-before-actors": gated({}),
  "mine-other": { workflowId: "other", startedBy: "alice" },
  "mine-disputed": gated({ startedBy: "mallory" }),
  "mine-said-only": gated({ startedBy: "alice" }),
  "mine-borrowing": { workflowId: "consolidate", audienceRunId: "theirs" },
  theirs: gated({ startedBy: "bob" }),
  "theirs-child": { workflowId: "other", parentRunId: "theirs" },
  nobodys: gated({}),
  memory: { workflowId: "consolidate", audienceRunId: "mine" },
  "memory-child": { workflowId: "consolidate", parentRunId: "memory" },
  "memory-of-child": { workflowId: "consolidate", audienceRunId: "mine-child" },
  "memory-of-memory": { workflowId: "consolidate", audienceRunId: "memory" },
  "memory-of-nothing": { workflowId: "consolidate", audienceRunId: "gone" },
  "memory-of-itself": { workflowId: "consolidate", audienceRunId: "memory-of-itself" },
  "memory-of-nobody": { workflowId: "consolidate", audienceRunId: "nobodys" },
  "memory-of-theirs": { workflowId: "consolidate", audienceRunId: "theirs" },
  // As empty as a text can be: neither a parent nor an audience.
  "empty-parent": gated({ parentRunId: "", startedBy: "alice" }),
  "empty-audience": { workflowId: "consolidate", audienceRunId: "", startedBy: "alice" },
  "empty-starter": gated({ startedBy: "" }),
  orphan: gated({ parentRunId: "gone" }),
  "loop-a": gated({ parentRunId: "loop-b" }),
  "loop-b": gated({ parentRunId: "loop-a" }),
  itself: gated({ parentRunId: "itself" }),
  broken: "the log of this run cannot be read",
  "child-of-broken": gated({ parentRunId: "broken" }),
};
// Sixty-four runs are followed to their root, and one more is not.
for (let depth = 0; depth <= 65; depth++)
  RUNS[`deep-${depth}`] = gated(depth ? { parentRunId: `deep-${depth - 1}` } : { startedBy: "alice" });
const OWNERS = {
  mine: "alice",
  "mine-dry": "alice",
  "mine-before-actors": "alice",
  "mine-other": "alice",
  "mine-disputed": "alice",
  "mine-borrowing": "alice",
  "mine-child": "bob",
  theirs: "bob",
  "empty-parent": "alice",
  "empty-audience": "alice",
  "empty-starter": "alice",
  orphan: "alice",
  "loop-a": "alice",
  itself: "alice",
  broken: "alice",
  "child-of-broken": "alice",
  gone: "alice",
  "deep-0": "alice",
};
const INPUTS = {
  "ask-mine": "mine",
  "ask-grandchild": "mine-grandchild",
  "ask-theirs": "theirs",
  "ask-memory": "memory",
  "ask-gone": "gone",
};
const ARTIFACTS = { "art-mine": "mine", "art-theirs": "theirs", "art-memory": "memory", "art-gone": "gone" };
const CLAIMS = { "wi-mine": "mine", "wi-theirs": "theirs", "wi-memory": "memory" };
const PLANS = [
  { id: "plan-1", key: "ORC" },
  { id: "plan-2", key: "plan-1" },
];

const listed = Object.keys(RUNS).filter((id) => !id.startsWith("deep-"));
/** A row as the read model makes it of a run, and one that says less than the log does. */
const rows = [...listed, "gone"].map((id, index) => {
  const facts = typeof RUNS[id] === "object" ? RUNS[id] : gated({});
  return {
    id,
    workflowId: facts.workflowId,
    createdAt: new Date(Date.UTC(2026, 2, 1, 9, 0, 59 - index)).toISOString(),
    ...(facts.parentRunId === undefined ? {} : { parentRunId: facts.parentRunId }),
    ...(facts.startedBy === undefined ? {} : { startedBy: { principalId: facts.startedBy } }),
    ...(facts.dryRun ? { dryRun: { definitionRevision: "rev-1" } } : {}),
  };
});
const artifact = (id, name, version = 1) => ({ id, name, version, kind: "spec" });
/** The artifacts of each run, in no order. */
const artifactRows = {
  mine: [artifact("a-9", "zebra"), artifact("a-2", "spec", 2), artifact("a-10", "spec", 2), artifact("a-1", "spec")],
  "mine-child": [artifact("b-1", "Spec"), artifact("b-2", "éclair"), artifact("b-3", "eclair", 3)],
  "mine-dry": [artifact("c-1", "dry")],
  theirs: [artifact("d-1", "secret plan")],
  memory: [artifact("e-1", "memory")],
};
const refs = [
  { artifactId: "art-mine" },
  { artifactId: "art-mine", runId: "mine" },
  { artifactId: "art-mine", runId: "theirs" },
  { artifactId: "art-theirs", runId: "mine" },
  { artifactId: "art-theirs" },
  { artifactId: "art-memory", runId: "mine" },
  { artifactId: "art-gone", runId: "mine" },
  { artifactId: "art-nowhere", runId: "mine" },
];
const event = (seq, type, payload) => ({ id: `evt-${seq}`, seq, runId: "mine", at: NOW, type, payload });
const EVENTS = [
  event(0, "run.created", { workflowId: "gated", vars: {}, inputArtifactIds: ["art-mine"] }),
  event(1, "step.started", { stepRunId: "s-1", inputArtifactIds: ["art-mine", "art-theirs"] }),
  event(2, "artifact.created", { artifactId: "art-mine", name: "spec" }),
  event(3, "step.inputs", { stepRunId: "s-1", inputs: {} }),
  event(4, "step.completed", { stepRunId: "s-1", result: { outcome: "success", artifactIds: ["art-mine"], data: 1 } }),
  event(5, "plan.signals.rejected", { reason: "no" }),
  event(6, "run.created", {
    workflowId: "gated",
    checkpoint: {
      sourceRunId: "theirs",
      artifacts: [{ artifactId: "art-theirs" }],
      steps: [{ stepRunId: "s-0", result: { outcome: "success", artifactIds: ["art-theirs"] } }],
    },
  }),
  event(7, "human.requested", { stepRunId: "s-1", requestId: "ask-mine", context: { artifactIds: ["art-mine"] } }),
];
const item = (id, more) => ({ id, title: id, status: "ready", ...more });
const changes = { status: "done", produced: { spec: "art-mine" }, note: 'é\u2028"', estimate: 1e21 };
/** The entries of a plan's journal: what names a run, and what names an artifact. */
const JOURNAL = [
  ["work-item.updated", { origin: { runId: "theirs" } }, { changes: { status: "ready" } }, "nothing"],
  ["dispatch.started", {}, { runId: "theirs-child" }, "theirs-child began after theirs, not mine"],
  ["dispatch.finished", { runId: "mine" }, { update: [{ runId: "memory" }, { runId: "nobodys" }] }, "mine"],
  ["dispatch.deferred", {}, { runId: ["theirs"], nested: { runId: 7 } }, "nobodys and theirs"],
  ["work-item.added", { artifactId: "art-mine" }, { workItem: { id: "i-1", produced: { spec: "art-mine" } } }, "added"],
  ["work-item.updated", {}, { id: "i-1", changes }, `i-1: ${JSON.stringify(changes)}`],
  ["work-item.updated", {}, { id: "i-1", changes }, "a summary in other words"],
  ["dependency.added", {}, { dependency: { id: "d-1", origin: { kind: "run", artifactId: "art-mine" } } }, "d-1"],
  ["risk.raised", {}, { risk: { id: "r-1", origin: { runId: "theirs", artifactId: "art-mine" } } }, "r-1"],
  ["decision.opened", {}, { decision: { id: "q-1" } }, "q-1"],
  ["risk.updated", {}, { id: "r-1", changes: { origin: { artifactId: "x" }, level: 2 } }, 'r-1 {"level":2}'],
  ["risk.updated", {}, { id: "r-1", changes: { level: 3 } }, 'r-1 {"level":3}'],
  ["decision.updated", {}, { id: "q-1", changes: { origin: { runId: "theirs", artifactId: "x" } } }, "q-1 of theirs"],
  ["signals.rejected", {}, { artifactId: "art-mine" }, "art-mine"],
].map(([type, origin, payload, summary], index) => ({
  seq: index + 1,
  at: NOW,
  type,
  origin: { kind: "run", ...origin },
  payload,
  summary,
}));
const ok = { ok: true };
/** What each method answers with, whoever asks. */
const RESULTS = {
  hello: {
    protocol: { major: 2, minor: 1 },
    storeDir: "/srv/store",
    deployment: { kind: "container", image: "orrery:1" },
    capabilities: [
      ...["runs.read", "runs.subscribe", "runs.control", "config.read", "config.write", "agents.read", "plan.read"],
      ...["plan.write", "inputs.revise", "inputs.replaceRevision", "inputs.revisionPending", "operator.artifact"],
      ...["operator.context", "operator.start", "workflows.write", "secrets.read", "a.new.one"],
    ],
    methods: [...Object.keys(OPERATIONS), "no.such.method"],
  },
  "agents.list": {
    agents: [{ id: "claude" }],
    pools: [{ id: "builders", members: [] }],
    sessionSlots: { inUse: { total: 1, agents: {}, hosts: {}, remotes: { "box-a": 1 } }, max: 4 },
  },
  "plans.list": {
    plans: [...PLANS, { id: "plan-3", key: "ORB" }].map((plan) => ({ ...plan, name: plan.key })),
    total: 3,
  },
  "plan.get": { plan: { id: "plan-1", key: "ORC" } },
  "items.list": {
    items: [
      item("i-1", { runId: "mine", claim: { runId: "mine", branch: "one" } }),
      item("i-2", { runId: "theirs", claim: { runId: "mine-child", branch: "two" } }),
      item("i-3", { runId: "memory", claim: { runId: "theirs", branch: "three" } }),
      item("i-4", { runId: "gone" }),
      item("i-5", {}),
    ],
    total: 5,
  },
  "journal.list": { entries: JOURNAL, nextSeq: JOURNAL.length + 1 },
  search: {
    hits: [
      { kind: "event", runId: "mine", type: "run.created", excerpt: "one" },
      { kind: "event", runId: "mine", type: "artifact.created", excerpt: "two" },
      { kind: "artifact", runId: "mine", artifactId: "art-mine", name: "spec", excerpt: "three" },
      { kind: "event", runId: "theirs", type: "run.created", excerpt: "four" },
      { kind: "event", runId: "mine", type: "step.inputs", excerpt: "five" },
    ],
    scannedRuns: 2,
    asOf: NOW,
  },
  "runs.get": {
    run: { id: "mine", artifactIds: ["art-mine"], outputArtifactIds: ["art-mine"] },
    steps: [{ id: "s-1", inputArtifactIds: ["art-mine"], outputArtifactIds: ["art-mine"], artifactIds: ["art-mine"] }],
    artifacts: [artifact("art-mine", "spec")],
    pendingInputs: [{ id: "ask-mine", artifacts: [artifact("art-mine", "spec")], context: { artifactIds: ["x"] } }],
  },
  "runs.events": { events: EVENTS, nextSeq: 8, prevSeq: 0 },
  "peers.messages.get": { message: { id: "m-1", artifactRefs: refs, artifactRefCount: refs.length } },
  "inputs.list": {
    inputs: [...listed, "gone"].map((runId) => ({ id: `ask-${runId}`, runId, artifacts: [artifact("art-mine", "x")] })),
    waiting: 99,
    asOf: NOW,
  },
  "claims.list": {
    claims: [...listed, "gone"].map((runId) => ({ workItemId: `wi-${runId}`, owner: { runId } })),
    asOf: NOW,
  },
  "workflows.list": {
    workflows: ["gated", "gated::fan::docs", "other", "consolidate", "gate"].map((id) => ({ id })),
  },
};
/** What a method fails with for what its params name, in words that say more than a caller may know. */
const FAILURES = {
  "runs.get gone": ["RUN_NOT_FOUND", "run gone was removed by bob", { runId: "gone", by: "bob" }],
  "runs.get mine-dry": ["RUN_STATE", "a dry run", {}],
  "artifacts.get art-mine": [
    "ARTIFACT_MISSING",
    "its file /srv/store/art-mine is gone",
    { path: "/srv/store/art-mine" },
  ],
  "workflows.get gate": ["WORKFLOW_NOT_FOUND", "workflow 'gate' not found", { known: ["gated", "other"] }],
  "runs.start gated::nothing": ["WORKFLOW_NOT_FOUND", "workflow not found", { known: ["gated", "other"] }],
  "runs.cancel mine-child": ["RUN_STATE", "run mine-child is not running", { status: "completed" }],
};

const { owner, operator, viewer, "alice-gated": aliceGated } = ISSUED;
const CALLERS = {
  owner,
  operator,
  viewer,
  alice: { principal: "alice", preset: "client", scope: { workflows: "*", runs: "owned", plans: ["plan-1"] } },
  "alice-gated": aliceGated,
  bob: { principal: "bob", preset: "client" },
  mallory: { principal: "mallory", preset: "client" },
  "nobody by name": { principal: "", preset: "client" },
  "gated, all runs": { principal: "carol", preset: "client", scope: { workflows: ["gated"], runs: "all" } },
  "consolidate, own runs": {
    principal: "alice",
    preset: "client",
    scope: { workflows: ["consolidate"], runs: "owned" },
  },
  "no workflow": { principal: "alice", preset: "client", scope: { workflows: [], runs: "all" } },
  "alice, runs alone": { principal: "alice", permissions: ["runs.read"], scope: { workflows: "*", runs: "owned" } },
  "runs alone": { principal: "dave", permissions: ["runs.read"], scope: { workflows: "*", runs: "all" } },
  "artifacts alone": { principal: "dave", permissions: ["artifacts.read"], scope: { workflows: "*", runs: "all" } },
  // A record that says more than its scope lets it hold.
  "alice, over-granted": {
    principal: "alice",
    permissions: [...PRESETS.owner.permissions],
    scope: { workflows: "*", runs: "owned" },
  },
  planner: {
    principal: "petra",
    permissions: ["runs.read", "plan.read"],
    scope: { workflows: "*", runs: "all", plans: ["plan-2"] },
  },
  "planner by key": {
    principal: "erin",
    permissions: ["plan.read", "plan.write", "runs.read"],
    scope: { workflows: ["gated"], runs: "all", plans: ["ORC"] },
  },
  nothing: { principal: "dave", permissions: [], scope: { workflows: "*", runs: "all" } },
  // A device's record holds no permission of the others; one that does is still a device.
  "a device": {
    principal: "alice",
    permissions: [...PRESETS.owner.permissions],
    scope: { workflows: "*", runs: "owned" },
    device: { enrollmentId: "enrolled-1", audience: "mobile" },
    mobilePermissions: ["mobile.read"],
  },
  "a device that reads nothing": {
    principal: "alice",
    permissions: [],
    scope: { workflows: "*", runs: "all" },
    device: { enrollmentId: "enrolled-2", audience: "mobile" },
    mobilePermissions: ["mobile.command"],
  },
};
const principalOf = ({ principal, preset, permissions, scope, device, mobilePermissions }) => ({
  id: principal,
  kind: "credential",
  credentialId: "cred-1",
  permissions: new Set(permissions ?? PRESETS[preset].permissions),
  scope: scope ?? PRESETS[preset].scope,
  ...(device ? { device, mobilePermissions: new Set(mobilePermissions) } : {}),
});
const callers = Object.fromEntries(
  Object.entries(CALLERS).map(([name, caller]) => {
    const { id, permissions, scope, device, mobilePermissions } = principalOf(caller);
    const ofDevice = device ? { device, mobilePermissions: [...mobilePermissions] } : {};
    return [name, { id, permissions: [...permissions], scope, ...ofDevice }];
  }),
);

const run = (runId) => ({ runId });
const page = { offset: 0, limit: 50 };
const runsNamed = ["mine", "mine-grandchild", "theirs", "theirs-child", "memory", "mine-disputed", "gone", "broken"];
const CALLS = [
  ["hello", {}],
  ["agents.list", {}],
  ["agents.ping", { id: "claude" }],
  ["config.get", {}],
  ["config.set", { text: "private" }],
  ["runs.list", page],
  ["runs.list", { offset: 1, limit: 2 }],
  ["runs.list", { offset: 0, limit: 2, operations: true }],
  ["runs.list", { offset: 0, limit: 3, cursor: `${rows[1].createdAt}|${rows[1].id}` }],
  ["runs.list", { offset: 900, limit: 3 }],
  ["inputs.list", {}],
  ["claims.list", {}],
  ["artifacts.list", page],
  ["artifacts.list", { offset: 2, limit: 3 }],
  ["artifacts.list", { ...page, kind: "spec" }],
  ...["mine", "theirs", "memory", "gone"].map((runId) => ["artifacts.list", { ...page, runId }]),
  ...["art-mine", "art-theirs", "art-memory", "art-gone", "art-nowhere"].flatMap((artifactId) => [
    ["artifacts.get", { artifactId }],
    ["files.stat", { ref: { kind: "artifact", artifactId } }],
  ]),
  ["files.read", { ref: { kind: "artifact", artifactId: "art-mine" }, contentHash: "00", offset: 0, length: 1 }],
  ["artifacts.get", { runId: "mine", name: "spec" }],
  ["artifacts.get", { runId: "theirs", name: "spec" }],
  ...[...runsNamed, "mine-dry"].map((runId) => ["runs.get", run(runId)]),
  ["runs.events", run("mine")],
  ["search", { query: "words" }],
  ["search", { query: "words", runId: "mine" }],
  ["search", { query: "words", runId: "theirs" }],
  ["workflows.list", {}],
  ...["gated", "gated::fan::docs", "other", "gate"].map((id) => ["workflows.get", { id }]),
  ["runs.start", { workflowId: "gated" }],
  ["runs.start", { workflowId: "other", vars: { private: "yes" } }],
  ["runs.start", { workflowId: "gated::nothing" }],
  ["runs.start", { workflowId: "gated", requestId: "req-1" }],
  ["runs.start", { workflowId: "gated", workItemId: "wi-1" }],
  ...["mine", "mine-child", "memory", "theirs"].map((runId) => ["runs.cancel", { runId, reason: "private words" }]),
  ["inputs.answer", { requestId: "ask-mine", answer: "private" }],
  ["inputs.answer", { requestId: "ask-mine", answer: "private", always: true }],
  ["inputs.answer", { requestId: "ask-mine", runId: "mine", answer: "private" }],
  ["inputs.answer", { requestId: "ask-grandchild", runId: "mine", answer: "private" }],
  ["inputs.answer", { requestId: "ask-mine", runId: "mine-child", answer: "private" }],
  ["inputs.answer", { requestId: "ask-theirs", answer: "private" }],
  ["inputs.answer", { requestId: "ask-theirs", runId: "mine", answer: "private" }],
  ["inputs.answer", { requestId: "ask-mine", runId: "theirs", answer: "private" }],
  ["inputs.answer", { requestId: "ask-memory", answer: "private" }],
  ["inputs.answer", { requestId: "ask-before", answer: "private" }],
  ["inputs.answer", { requestId: "ask-before", runId: "mine", answer: "private" }],
  ...["wi-mine", "wi-theirs", "wi-memory", "wi-none"].map((workItemId) => ["claims.release", { workItemId }]),
  ["peers.messages.get", { ...run("mine"), messageId: "m-1" }],
  ["peers.messages.cancel", { ...run("mine-child"), messageId: "m-1" }],
  ["peers.messages.cancel", { ...run("memory"), messageId: "m-1" }],
  ["plans.list", {}],
  ...["plan-1", "ORC", "plan-2", "plan-9"].flatMap((planId) => [
    ["plan.get", { planId }],
    ["items.list", { planId }],
  ]),
  ["journal.list", { planId: "plan-1" }],
  ["decisions.decide", { planId: "plan-1", decisionId: "d-1", choice: "private" }],
  ["requests.list", {}],
  ["inputs.revise", { requestId: "ask-mine" }],
  ["secrets.list", {}],
  ["mobile.runs", {}],
  ["no.such.method", {}],
];

function setup(caller) {
  const asked = [];
  const resolver = {
    run: async (id) => {
      asked.push(`run ${id}`);
      const facts = Object.hasOwn(RUNS, id) ? RUNS[id] : undefined;
      if (typeof facts === "string") throw new Error(facts);
      return facts;
    },
    inputRun: async (id) => (asked.push(`input ${id}`), INPUTS[id]),
    artifactRun: async (id) => (asked.push(`artifact ${id}`), ARTIFACTS[id]),
    claimRun: async (id) => (asked.push(`claim ${id}`), CLAIMS[id]),
    plan: async (name) => (
      asked.push(`plan ${name}`),
      PLANS.find((plan) => plan.id === name) ?? PLANS.find((plan) => plan.key === name)
    ),
    workflowExists: () => true,
  };
  const ownership = new OwnershipStore();
  for (const [runId, owner] of Object.entries(OWNERS)) ownership.record(runId, owner);
  const audit = new MemoryAuditSink();
  const principal = principalOf(caller);
  const authorizer = new Authorizer({
    resolver,
    ownership,
    audit,
    now: () => new Date(NOW),
    currentPrincipal: () => principal,
  });
  const answers = (method) => async (params) => {
    asked.push(`${method} ${JSON.stringify(params)}`);
    const { offset = 0, limit = 50, runId } = params;
    const failure = FAILURES[`${method} ${params.workflowId ?? params.id ?? params.artifactId ?? runId}`];
    if (failure) throw new OrreryError(...failure);
    if (method === "runs.list") {
      const chosen = rows.filter((row) => params.runIds?.includes(row.id) ?? true);
      const told = params.operations ? chosen.map((row) => ({ ...row, operations: { cost: 1 } })) : chosen;
      return { runs: told.slice(offset, offset + limit), total: told.length, asOf: NOW, nextCursor: "the table's own" };
    }
    if (method === "artifacts.list") {
      const all = runId === undefined ? Object.values(artifactRows).flat() : (artifactRows[runId] ?? []);
      return { artifacts: all.slice(offset, offset + limit), total: all.length, asOf: `${NOW} ${runId}` };
    }
    return structuredClone(RESULTS[method] ?? ok);
  };
  const names = [...new Set([...CALLS.map(([method]) => method), "runs.list"])];
  const table = Object.fromEntries(names.map((name) => [name, { params: undefined, handle: answers(name) }]));
  return { authorizer, principal, asked, audit, table: authorizer.guard(table) };
}
const meta = { transport: "http", remote: "127.0.0.1" };
const told = (error) => ({
  code: error.code ?? error.name,
  message: error.message,
  ...(error.details ? { details: error.details } : {}),
});

async function guarded({ caller }) {
  const { principal, asked, audit, table } = setup(CALLERS[caller]);
  const steps = [];
  for (const [method, params] of CALLS) {
    asked.length = 0;
    audit.records.length = 0;
    const step = {};
    try {
      const ctx = bindPrincipal({ orreryVersion: "t", capabilities: [] }, principal, meta);
      step.result = await table[method].handle(structuredClone(params), ctx);
    } catch (error) {
      step.error = told(error);
    }
    steps.push({ ...step, ...(audit.records.length ? { audit: [...audit.records] } : {}), asked: summary(asked) });
  }
  return steps;
}
/** The questions in their order, runs in a row on one line. */
const summary = (asked) =>
  asked.reduce((lines, line) => {
    const last = lines.at(-1);
    if (line.startsWith("run ") && last?.startsWith("run ")) lines[lines.length - 1] = `${last} ${line.slice(4)}`;
    else lines.push(line);
    return lines;
  }, []);

/** Every run, to read and to act, one at a time and several at once. */
async function access({ caller }) {
  const { authorizer, principal, asked } = setup(CALLERS[caller]);
  const names = [...Object.keys(RUNS), "gone", ""];
  const may = {};
  for (const kind of ["read", "act"]) {
    may[kind] = [];
    for (const id of names) if (await authorizer.runs.allows(principal, id, kind)) may[kind].push(id);
  }
  const all = [];
  for (const [ids, kind] of [
    [[], "read"],
    [["mine", "mine-child"], "act"],
    [["mine", "memory"], "read"],
    [["mine", "memory"], "act"],
    [["mine", "theirs"], "read"],
    [["mine", "broken"], "read"],
    [may.read, "read"],
    [may.act, "act"],
  ])
    all.push(await authorizer.runs.allowsAll(principal, ids, kind));
  const dry = [];
  for (const id of names) if (await authorizer.runs.dryRun(id)) dry.push(id);
  return { ...may, all, dry, asked: summary(asked) };
}

const PAIRS = [
  ["mine", "mine"],
  ["mine-grandchild", "mine"],
  ["mine", "mine-grandchild"],
  ["theirs-child", "mine"],
  ["memory", "mine"],
  ["orphan", "gone"],
  ["loop-a", "loop-b"],
  ["loop-a", "mine"],
  ["itself", "itself"],
  ["broken", "broken"],
  ["child-of-broken", "broken"],
  ["empty-parent", ""],
  ["", ""],
  ["deep-63", "deep-0"],
  ["deep-64", "deep-0"],
  ["deep-65", "deep-0"],
];

const NOTIFIED = [
  ["event.appended", { runId: "mine", event: EVENTS[1] }],
  ["event.appended", { runId: "mine", event: EVENTS[2] }],
  ["event.appended", { runId: "mine", event: EVENTS[4] }],
  ["event.appended", { runId: "mine", event: EVENTS[6] }],
  ["event.appended", { runId: "mine", event: EVENTS[7] }],
  ["event.appended", { runId: "mine", event: {} }],
  ["event.appended", { runId: "mine" }],
  ["event.appended", { runId: "theirs", event: EVENTS[1] }],
  ["event.appended", { runId: "memory", event: EVENTS[1] }],
  ...["run.changed", "step.changed", "input.requested", "input.resolved"].flatMap((method) => [
    [method, { runId: "mine-child" }],
    [method, { runId: "theirs" }],
    [method, {}],
  ]),
  ["agent.changed", { id: "claude" }],
  ["config.changed", { document: "config" }],
  ["plan.changed", { planId: "plan-1" }],
  ["plan.changed", { planId: "ORC" }],
  ["plan.changed", { planId: "plan-2" }],
  ["plan.changed", { planId: "plan-9" }],
  ["workflows.changed", { id: "gated" }],
  ["workflows.changed", { id: "gated::fan::docs" }],
  ["workflows.changed", { id: "other" }],
  ...["memory.changed", "coordinator.changed", "coordinator.update", "triggers.changed", "ui.changed"].map((method) => [
    method,
    {},
  ]),
  ["hooks.changed", {}],
  ["dashboard.signin.changed", {}],
  ["something.new", { runId: "mine" }],
];

async function notified({ caller }) {
  const { authorizer, principal, audit } = setup(CALLERS[caller]);
  const sent = [];
  const invalidated = [];
  for (const [method, params] of NOTIFIED) {
    invalidated.push(await authorizer.allowsMobileInvalidation(principal, method, params));
    const message = await authorizer.projectNotification(principal, { kind: "notification", method, params });
    sent.push(message ? message.params : null);
  }
  const subscribed = [];
  for (const runId of [undefined, "mine", "mine-grandchild", "theirs", "memory", "gone"]) {
    try {
      subscribed.push(await authorizer.subscribeScope(principal, runId, { transport: "socket" }));
    } catch (error) {
      subscribed.push(told(error));
    }
  }
  return { sent, invalidated, subscribed, audit: audit.records };
}

/** The first event of a run, as the resolver of the daemon reads it. */
const FIRST = {
  "a run": { type: "run.created", payload: gated({}) },
  "a child": { type: "run.created", payload: gated({ parentRunId: "mine" }) },
  "a child of no name": { type: "run.created", payload: gated({ parentRunId: "" }) },
  "started by someone": { type: "run.created", payload: gated({ actor: { principalId: "alice", credentialId: "c" } }) },
  "an actor of no name": { type: "run.created", payload: gated({ actor: {} }) },
  "a dry run": { type: "run.created", payload: gated({ dryRun: { definitionRevision: "rev-1" } }) },
  "a dry run of nothing": { type: "run.created", payload: gated({ dryRun: {} }) },
  "not a dry run": { type: "run.created", payload: gated({ dryRun: false }) },
  "a consolidation": { type: "run.created", payload: gated({ vars: { consolidation: { runId: "mine" } } }) },
  "a consolidation of itself": { type: "run.created", payload: gated({ vars: { consolidation: { runId: "run-1" } } }) },
  "a consolidation of no name": { type: "run.created", payload: gated({ vars: { consolidation: { runId: "" } } }) },
  "a consolidation of a number": { type: "run.created", payload: gated({ vars: { consolidation: { runId: 7 } } }) },
  "a consolidation in a text": { type: "run.created", payload: gated({ vars: { consolidation: "mine" } }) },
  "a consolidation of null": { type: "run.created", payload: gated({ vars: { consolidation: null } }) },
  "a consolidation someone started": {
    type: "run.created",
    payload: gated({ actor: { principalId: "alice" }, vars: { consolidation: { runId: "mine" } } }),
  },
  "a consolidation with a parent": {
    type: "run.created",
    payload: gated({ parentRunId: "", vars: { consolidation: { runId: "mine" } } }),
  },
  ...Object.fromEntries(
    ["origin", "coordinator", "collaboration"].map((key) => [
      `a consolidation with ${key}`,
      { type: "run.created", payload: gated({ [key]: {}, vars: { consolidation: { runId: "mine" } } }) },
    ]),
  ),
  "not the run's beginning": { type: "run.started", payload: {} },
};

export default {
  given: {
    run: () => ({
      now: NOW,
      runs: RUNS,
      owners: OWNERS,
      inputs: INPUTS,
      artifacts: ARTIFACTS,
      claims: CLAIMS,
      plans: PLANS,
      rows,
      artifactRows,
      results: RESULTS,
      failures: FAILURES,
      callers,
      calls: CALLS,
      pairs: PAIRS,
      notified: NOTIFIED,
    }),
    cases: [{ name: "given", input: null }],
  },
  guarded: { run: guarded, cases: Object.keys(CALLERS).map((caller) => ({ name: caller, input: { caller } })) },
  access: { run: access, cases: Object.keys(CALLERS).map((caller) => ({ name: caller, input: { caller } })) },
  within: {
    run: async () => {
      const { authorizer } = setup(CALLERS.owner);
      const answers = [];
      for (const [runId, ancestor] of PAIRS) answers.push(await authorizer.runs.within(runId, ancestor));
      return answers;
    },
    cases: [{ name: "pairs", input: null }],
  },
  notified: { run: notified, cases: Object.keys(CALLERS).map((caller) => ({ name: caller, input: { caller } })) },
  facts: {
    run: async (event) => (await orchestratorResolver({ eventsRange: async () => [event] }).run("run-1")) ?? null,
    cases: Object.entries(FIRST).map(([name, first]) => ({ name, input: { runId: "run-1", seq: 0, ...first } })),
  },
};
