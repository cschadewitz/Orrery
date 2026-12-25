// A store that TypeScript wrote, file by file, with what TypeScript reads from it: `file_stores` opens the
// same files. See rust/crates/orrery-store/tests/store/whole_store.rs.
import crypto from "node:crypto";
import { syncBuiltinESMExports } from "node:module";
import { chmod, mkdtemp, readdir, readFile, rm, stat } from "node:fs/promises";
import os from "node:os";
import { join } from "node:path";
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

const SECRET = "sk-synthetic-1234";
const at = "2026-12-01T00:00:00.000Z";
const RUN = "run_01JEXAMP1E0000000000000000";
const SCOPE = peerRunScopeId(RUN);

/** Random numbers, the time, this process and this computer, the same on every run. */
async function sameEveryTime(work) {
  const real = { ...crypto };
  const { hostname } = os;
  const { random } = Math;
  let count = 0;
  const bytes = (size) => {
    const out = [];
    while (out.length < size) out.push(...crypto.createHash("sha256").update(`random ${count++}`).digest());
    return Buffer.from(out.slice(0, size));
  };
  const uuid = () => {
    const raw = bytes(16);
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    const hex = raw.toString("hex");
    return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
  };
  const pid = Object.getOwnPropertyDescriptor(process, "pid");
  const RealDate = Date;
  globalThis.Date = class extends RealDate {
    constructor(...args) {
      super(...(args.length ? args : [RealDate.parse(at)]));
    }
    static now() {
      return RealDate.parse(at);
    }
  };
  Object.defineProperty(process, "pid", { value: 4_000_000, configurable: true, enumerable: true });
  crypto.randomBytes = bytes;
  crypto.randomUUID = uuid;
  os.hostname = () => "vectors";
  Math.random = () => bytes(4).readUInt32LE() / 2 ** 32;
  syncBuiltinESMExports();
  try {
    return await work();
  } finally {
    crypto.randomBytes = real.randomBytes;
    crypto.randomUUID = real.randomUUID;
    os.hostname = hostname;
    Math.random = random;
    globalThis.Date = RealDate;
    Object.defineProperty(process, "pid", pid);
    syncBuiltinESMExports();
  }
}

async function tree(dir, prefix = "") {
  const out = [];
  for (const name of (await readdir(join(dir, prefix))).sort()) {
    const path = prefix ? `${prefix}/${name}` : name;
    const info = await stat(join(dir, path));
    const mode = info.mode & 0o777;
    if (info.isDirectory()) out.push({ path, mode }, ...(await tree(dir, path)));
    else out.push({ path, mode, bytes: (await readFile(join(dir, path))).toString("base64") });
  }
  return out;
}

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

const participant = (name) => ({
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

const telemetry = (session, seq) => ({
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

async function populate(stores, clock) {
  const { events, execution, workflows, plan, memory, peers } = stores;
  await workflows.put(workflow);
  await execution.putInputs({
    runId: RUN,
    workflowId: "flow",
    workflowVersion: "1",
    vars: { password: SECRET, title: "a title", count: 3 },
    sensitiveNames: ["password"],
    secrets: [SECRET],
  });
  await events.append({
    type: "run.created",
    runId: RUN,
    payload: {
      workflowId: "flow",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: { password: SECRET, title: "a title", count: 3 },
    },
  });
  clock.advance(1_500);
  await events.append({ type: "run.started", runId: RUN, payload: {} });
  const update = { kind: "agent_message_chunk", text: `The password is ${SECRET} é😀` };
  await events.append({
    type: "agent.update",
    runId: RUN,
    payload: { stepRunId: "step_1", sessionId: "sess_1", update },
  });
  await events.append({ type: "run.completed", runId: RUN, payload: { outcome: "success" } });

  await stores.requests.put(
    RequestSchema.parse({ id: "req_1", title: "A request", body: "b", createdAt: at, updatedAt: at }),
  );
  await stores.workItems.put(
    WorkItemSchema.parse({
      id: "wi_1",
      slug: "an-item",
      requestId: "req_1",
      title: "An item",
      createdAt: at,
      updatedAt: at,
    }),
  );
  await stores.claims.claim({ workItemId: "wi_1", runId: RUN, branch: "b", at });
  await stores.leases.acquire({ resource: `run:${RUN}`, holder: "h", ttlMs: 60_000, note: "why" });
  await plan.plans.put(PlanSchema.parse({ id: "plan_1", key: "p", name: "P", createdAt: at, updatedAt: at }));
  await plan.journal.append({
    type: "request.linked",
    planId: "plan_1",
    origin: { kind: "api" },
    payload: { requestId: "req_1" },
  });
  const png = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe, 0x00]);
  for (const [id, body, kind, mediaType] of [
    ["art_text", "hello é😀", "spec", "text/plain"],
    ["art_png", png, "image", "image/png"],
  ])
    await stores.artifacts.put(
      {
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
      body,
    );
  await stores.toolTelemetry.append([telemetry("sess_1", 0), telemetry("sess_1", 1)]);
  await stores.toolTelemetry.append([telemetry("sess_2", 0)]);
  await stores.toolTelemetry.delete({ runId: RUN, sessionId: "sess_2" });

  const agent = { kind: "agent" };
  for (const id of ["mem_1", "mem_2"])
    await memory.append(
      "ws-1",
      { type: "memory.added", origin: agent, payload: { entry: entry(id) } },
      { secrets: ["so"] },
    );
  await memory.append("ws-1", { type: "memory.activated", origin: agent, payload: { entryId: "mem_1" } });
  await memory.append("ws-1", { type: "memory.forgotten", origin: agent, payload: { entryId: "mem_2" } });
  await memory.purge("ws-1", "mem_2");
  await memory.usage.record("ws-1", ["mem_1"], at, new Set(["mem_1"]));
  await memory.usage.decline("ws-1", "mem_1", { at, confirmations: 1 }, new Set(["mem_1"]));

  const drafts = [
    { type: "scope.opened", at, version: 1, scope: { kind: "run", scopeId: SCOPE, rootRunId: RUN } },
    { type: "participant.registered", at, participant: participant("a") },
    { type: "participant.registered", at, participant: participant("b") },
  ];
  for (const draft of drafts) await peers.append(SCOPE, () => draft);
  await peers.append(SCOPE, (state) => {
    const [a, b] = Object.keys(state.participants);
    return {
      type: "message.admitted",
      at,
      envelope: {
        v: 1,
        messageId: keyedId("msg", "vectors"),
        scopeId: SCOPE,
        sender: { participantId: a, generation: 1 },
        recipients: [b],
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
      deliveries: [{ recipient: b, seq: 0 }],
    };
  });
}

async function readAll(stores) {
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
      return sameEveryTime(async () => {
        const dir = await mkdtemp(join(os.tmpdir(), "orrery-vectors-"));
        try {
          await chmod(dir, 0o700);
          const clock = new FakeClock();
          await enterStoreFormat(dir, { appVersion: "0.11.0", mode: "write", clock });
          await populate(fileStores(dir, clock), clock);
          return { run: RUN, scope: SCOPE, files: await tree(dir), reads: await readAll(fileStores(dir, clock)) };
        } finally {
          await rm(dir, { recursive: true, force: true });
        }
      });
    },
    cases: [{ name: "something of everything", input: null }],
  },
};
