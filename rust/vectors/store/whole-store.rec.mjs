// A store that TypeScript wrote, file by file, with what TypeScript reads from it: `file_stores` opens the
// same files. See rust/crates/orrery-store/tests/store/whole_store.rs.
import {
  FakeClock,
  keyedId,
  parseWorkflow,
  peerParticipantId,
  peerRunScopeId,
  PlanSchema,
  RequestSchema,
  sha256,
  WorkItemSchema,
} from "@orrery/core";
import { enterStoreFormat, fileStores } from "@orrery/store";
import { at, inNewDirectory, tree } from "./written.mjs";

const SECRET = "sk-synthetic-1234";
export const RUN = "run_01JEXAMP1E0000000000000000";
export const SCOPE = peerRunScopeId(RUN);

const workflow = parseWorkflow(`
id: flow
name: Flow
version: "1"
vars: { password: "" }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
`);

const entry = (id) => ({
  id,
  kind: "convention",
  owner: { kind: "shared" },
  place: { kind: "everywhere" },
  text: `text of ${id}`,
  why: "It says so \u2028 here.",
  sources: [{ kind: "run", ref: RUN, quote: "é😀" }],
  trust: "inferred",
  level: "L1",
  status: "proposed",
  visibility: "private",
  validFrom: at,
  supersedes: [],
  copies: [],
  origin: { kind: "agent" },
  createdAt: at,
  updatedAt: at,
});

export const participant = (name) => ({
  participantId: peerParticipantId(SCOPE, name),
  scopeId: SCOPE,
  groups: ["team"],
  binding: { kind: "step", runId: RUN, delegationId: name, nodeId: "n" },
  label: name,
  ownerPrincipalId: "owner",
  generation: 1,
  attempt: { stepRunId: name },
  can: ["discover", "send", "receive"],
  deliveryMode: "tools",
  steer: false,
  inboxTurns: 1,
  state: "registered",
  registeredAt: at,
});

export const telemetry = (session, seq) => ({
  v: 1,
  id: `${session}:${seq}`,
  runId: RUN,
  sessionId: session,
  stepRunId: "step_1",
  agentId: "claude",
  seq,
  source: "hook-reported",
  receivedAt: at,
  expiresAt: "2100-01-01T00:00:00.000Z",
  reportedAt: at,
  tool: { text: "Bash", length: 4 },
  title: { text: "npm test", length: 8 },
  decision: "allow",
  latencyMs: 3,
});

const png = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe, 0x00]);
export const artifact = ([id, body, kind, mediaType]) => ({
  artifact: {
    id,
    kind,
    name: id,
    mediaType,
    contentHash: sha256(body),
    size: Buffer.byteLength(body),
    version: 1,
    producedBy: { runId: RUN },
    parents: [],
    data: {},
    createdAt: at,
  },
  body: Buffer.from(body).toString("base64"),
});

const agent = { kind: "agent" };
const [A, B] = ["a", "b"].map((name) => peerParticipantId(SCOPE, name));

/** Every write, in order: `[what, input]`. The test makes the same ones in Rust. */
export const writes = [
  ["workflows.put", workflow],
  [
    "execution.putInputs",
    {
      runId: RUN,
      workflowId: "flow",
      workflowVersion: "1",
      vars: { password: SECRET, title: "a title", count: 3 },
      sensitiveNames: ["password"],
      secrets: [SECRET],
    },
  ],
  [
    "events.append",
    {
      type: "run.created",
      runId: RUN,
      payload: {
        workflowId: "flow",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/w" },
        vars: { password: SECRET, title: "a title", count: 3 },
      },
    },
  ],
  ["clock.advance", 1_500],
  ["events.append", { type: "run.started", runId: RUN, payload: {} }],
  [
    "events.append",
    {
      type: "agent.update",
      runId: RUN,
      payload: {
        stepRunId: "step_1",
        sessionId: "sess_1",
        update: { kind: "agent_message_chunk", text: `The password is ${SECRET} é😀` },
      },
    },
  ],
  ["events.append", { type: "run.completed", runId: RUN, payload: { outcome: "success" } }],
  ["requests.put", RequestSchema.parse({ id: "req_1", title: "A request", body: "b", createdAt: at, updatedAt: at })],
  [
    "workItems.put",
    WorkItemSchema.parse({
      id: "wi_1",
      slug: "an-item",
      requestId: "req_1",
      title: "An item",
      createdAt: at,
      updatedAt: at,
    }),
  ],
  ["claims.claim", { workItemId: "wi_1", runId: RUN, branch: "b", at }],
  ["leases.acquire", { resource: `run:${RUN}`, holder: "h", ttlMs: 60_000, note: "why" }],
  ["plans.put", PlanSchema.parse({ id: "plan_1", key: "p", name: "P", createdAt: at, updatedAt: at })],
  [
    "planJournal.append",
    { type: "request.linked", planId: "plan_1", origin: { kind: "api" }, payload: { requestId: "req_1" } },
  ],
  ["artifacts.put", artifact(["art_text", "hello é😀", "spec", "text/plain"])],
  ["artifacts.put", artifact(["art_png", png, "image", "image/png"])],
  ["telemetry.append", [telemetry("sess_1", 0), telemetry("sess_1", 1)]],
  ["telemetry.append", [telemetry("sess_2", 0)]],
  ["telemetry.delete", { runId: RUN, sessionId: "sess_2" }],
  ["memory.append", { type: "memory.added", origin: agent, payload: { entry: entry("mem_1") } }],
  ["memory.append", { type: "memory.added", origin: agent, payload: { entry: entry("mem_2") } }],
  ["memory.append", { type: "memory.activated", origin: agent, payload: { entryId: "mem_1" } }],
  ["memory.append", { type: "memory.forgotten", origin: agent, payload: { entryId: "mem_2" } }],
  ["memory.purge", "mem_2"],
  ["memory.record", ["mem_1"]],
  ["memory.decline", { at, confirmations: 1 }],
  ["peers.append", { type: "scope.opened", at, version: 1, scope: { kind: "run", scopeId: SCOPE, rootRunId: RUN } }],
  ["peers.append", { type: "participant.registered", at, participant: participant("a") }],
  ["peers.append", { type: "participant.registered", at, participant: participant("b") }],
  [
    "peers.append",
    {
      type: "message.admitted",
      at,
      envelope: {
        v: 1,
        messageId: keyedId("msg", "vectors"),
        scopeId: SCOPE,
        sender: { participantId: A, generation: 1 },
        recipients: [B],
        kind: "note",
        priority: "normal",
        intent: "inbox",
        createdAt: at,
        expiresAt: "2026-12-01T01:00:00.000Z",
        body: "hello",
        artifactRefs: [],
        idempotencyKey: "k",
        contentHash: "a".repeat(64),
        provenance: { workflowId: "flow", workflowVersion: "1", configurationGeneration: "g", group: "team" },
      },
      deliveries: [{ recipient: B, seq: 0 }],
    },
  ],
];

/** How each write is made. */
export const calls = (stores, clock) => {
  const live = new Set(["mem_1"]);
  const { memory } = stores;
  return {
    "workflows.put": (input) => stores.workflows.put(input),
    "execution.putInputs": (input) => stores.execution.putInputs(input),
    "events.append": (input) => stores.events.append(input),
    "clock.advance": async (ms) => clock.advance(ms),
    "requests.put": (input) => stores.requests.put(input),
    "workItems.put": (input) => stores.workItems.put(input),
    "claims.claim": (input) => stores.claims.claim(input),
    "leases.acquire": (input) => stores.leases.acquire(input),
    "plans.put": (input) => stores.plan.plans.put(input),
    "planJournal.append": (input) => stores.plan.journal.append(input),
    "artifacts.put": (input) => stores.artifacts.put(input.artifact, Buffer.from(input.body, "base64")),
    "telemetry.append": (input) => stores.toolTelemetry.append(input),
    "telemetry.delete": (input) => stores.toolTelemetry.delete(input),
    "memory.append": (input) => memory.append("ws-1", input, { secrets: ["so"] }),
    "memory.purge": (id) => memory.purge("ws-1", id),
    "memory.record": (ids) => memory.usage.record("ws-1", ids, at, live),
    "memory.decline": (decline) => memory.usage.decline("ws-1", "mem_1", decline, live),
    "peers.append": (input) => stores.peers.append(SCOPE, () => input),
  };
};

export async function readAll(stores) {
  const { events, execution, plan, artifacts, workflows, toolTelemetry, memory, peers } = stores;
  const texts = {};
  for (const { id } of await artifacts.list()) texts[id] = Buffer.from(await artifacts.bytes(id)).toString("base64");
  return {
    runs: await events.listRuns(),
    events: await events.read(RUN),
    lastSeq: await events.lastSeq(RUN),
    inputs: await execution.getInputs(RUN),
    requests: await stores.requests.list(),
    workItems: await stores.workItems.list(),
    claims: await stores.claims.list(),
    leases: await stores.leases.list(),
    plans: await plan.plans.list(),
    planEvents: await plan.journal.read("plan_1"),
    artifacts: await artifacts.list(),
    bodies: texts,
    workflow: await workflows.get("flow", "1"),
    workflowVersions: await workflows.versions("flow"),
    telemetry: await toolTelemetry.list({ runId: RUN }),
    telemetryRuns: await toolTelemetry.runs(),
    memories: await memory.list(),
    memoryEvents: await memory.read("ws-1"),
    memoryReads: await memory.usage.read("ws-1"),
    memoryDeclines: await memory.usage.declines("ws-1"),
    scopes: await peers.list(),
    peerEvents: await peers.read(SCOPE),
  };
}

export default {
  file: {
    async run() {
      return inNewDirectory(async (dir) => {
        const clock = new FakeClock();
        await enterStoreFormat(dir, { appVersion: "0.11.0", mode: "write", clock });
        const call = calls(fileStores(dir, clock), clock);
        for (const [what, input] of writes) await call[what](input);
        return { run: RUN, scope: SCOPE, writes, files: await tree(dir), reads: await readAll(fileStores(dir, clock)) };
      });
    },
    cases: [{ name: "something of everything", input: null }],
  },
};
