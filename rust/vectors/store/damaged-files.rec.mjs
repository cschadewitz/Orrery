// Every kind of file the store keeps, damaged in one place at a time, with what TypeScript reads from each
// and what one more write leaves of it.
// See rust/crates/orrery-store/tests/store/damaged_files.rs.
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { FakeClock, isOrreryError, PlanSchema, RequestSchema, sealUiSpec, sha256, WorkItemSchema } from "@orrery/core";
import {
  EffectOutbox,
  FeedbackEffectRecordSchema,
  feedbackBatchId,
  feedbackLaneId,
  FileFeedbackBindingStore,
  fileStores,
  HookHttpEffectRecordSchema,
  hookJournalId,
  HookMcpEffectRecordSchema,
  InboxIntakeJournal,
  IntakeRecordSchema,
  JsonFileDocumentStore,
  JsonlCoordinatorJournal,
  JsonlDurableInbox,
  JsonlUiViewJournal,
  nextFeedbackFence,
  openHookJournal,
  openHookTrustStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackFenceSchema,
  StoredFeedbackIntentSchema,
  StoredFeedbackLaneSchema,
} from "@orrery/store";
import wholeStore, { artifact, participant, RUN, SCOPE, telemetry } from "./whole-store.rec.mjs";
import { at, inNewDirectory, tree } from "./written.mjs";

const digest = (c) => `sha256:${c.repeat(64)}`;
const lane = { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 };
const lines = (...records) => records.map((record) => `${JSON.stringify(record)}\n`).join("");
const document = (value) => `${JSON.stringify(value, null, 2)}\n`;

const binding = {
  v: 1,
  bindingId: "fb-0000000000000001",
  revision: 3,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [{ id: 5001, login: "reviewer-a" }],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  prepare: ["pnpm", "install"],
  verify: [["pnpm", "test"]],
  protectedBranches: ["main"],
  protectedPaths: [".github/**"],
  profileDigest: digest("d"),
  limits: { runsPerRepository: 2, batchesPerPrPerDay: 6, rounds: 3 },
  optOutLabelId: 9001,
  baseline: { maxPrNumber: 9, completedAt: at },
  principal: { id: "feedback-trigger.fb-1", credentialId: "cred_1" },
};

const accumulating = {
  v: 1,
  key: lane,
  generation: 1,
  fence: 1,
  state: "accumulating",
  lastSequence: 0,
  pending: ["fev_1"],
  pendingFirstAt: at,
  pendingLastAt: at,
  rounds: 0,
  quota: { day: "2026-12-01", batches: 0 },
  updatedAt: at,
};

const batchContent = {
  lane,
  sequence: 1,
  headSha: "a".repeat(40),
  bindingId: "fb-1",
  bindingRevision: 1,
  profileDigest: digest("d"),
  ruleVersion: 1,
  events: [{ eventId: "fev_1", kind: "review", nativeId: 1, contentDigest: digest("b") }],
};
const batch = { v: 1, batchId: feedbackBatchId(batchContent), ...batchContent, sealedAt: at };
const intent = {
  v: 1,
  batchId: batch.batchId,
  lane,
  idempotencyKey: "feedback-1",
  principalId: "feedback-trigger.fb-1",
  command: {
    workflowId: "address-feedback",
    expectedWorkflowRevision: "rev-1",
    gitRef: "refs/heads/feature",
    expectedGitRefObject: "a".repeat(40),
    vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: 42 },
  },
  createdAt: at,
  receipt: { operationId: "op_1", admissionId: "adm_1" },
};

const effect = { v: 1, batchId: batch.batchId, runId: "run-1", lane, createdAt: at };
const push = { effectId: "push-1", kind: "push" };
const effects = {
  async write(outbox) {
    const candidate = "c".repeat(40);
    const pushed = { ...effect, ...push, ref: "refs/heads/feature", expectedHead: "a".repeat(40), candidate };
    await outbox.recordIntent("github-7001", pushed);
    await outbox.recordIntent("github-7001", { ...effect, effectId: "c-1", kind: "comment", bodyDigest: digest("d") });
    await outbox.recordOutcome("github-7001", { v: 1, ...push, outcome: "success", remoteHead: candidate, at });
    const uncertain = { v: 1, effectId: "c-1", kind: "comment", outcome: "uncertain", reason: "effect-uncertain", at };
    await outbox.recordOutcome("github-7001", uncertain);
  },
};

const deliveryId = `hd_${"0".repeat(25)}1`;
const HOOK_JOURNAL = hookJournalId("run", RUN);
const hookIntent = { v: 1, effectId: `${deliveryId}.1`, deliveryId, attempt: 1, hookRef: "daemon/notify" };
const again = { ...hookIntent, effectId: `${deliveryId}.2`, attempt: 2, createdAt: at };
const sent = { kind: "hook.http", event: "run.finished", bodyDigest: digest("e"), bodyBytes: 12 };
const called = { kind: "hook.mcp", event: "run.finished", server: "notes", tool: "add", inputBytes: 2 };
const hookOutcome = { v: 1, effectId: `${deliveryId}.1`, outcome: "success", at };
const delivery = {
  deliveryId,
  hook: { ref: "daemon/notify", id: "notify" },
  event: "run.finished",
  cursor: { source: "run", key: RUN, seq: 1, index: 0 },
  runId: RUN,
};
const observation = {
  v: 1,
  source: { provider: "github", bindingId: "b1", repositoryId: 7001 },
  subject: { prNumber: 7, prNodeId: "PR_7" },
  kind: "review",
  nativeId: 1,
  reviewState: "CHANGES_REQUESTED",
  actor: { id: 101, login: "reviewer", type: "user" },
  headSha: "a".repeat(40),
  contentDigest: digest("1"),
  payloadRef: "payload-1",
  state: "accepted",
};
const trusted = (ref) => ({ ref, trustHash: digest("1"), trustedAt: at, by: "owner" });
const program = { programDigest: digest("2"), programPath: "/hooks/notify.sh", interpreterPath: "/bin/sh" };

const work = { title: "Two", createdAt: at, updatedAt: at };
const THREAD = "thr_01JF0000000000000000000000";
const VIEW = "view_01JF0000000000000000000000";
const [person, agent] = [
  { kind: "person", principal: "casey" },
  { kind: "agent", principal: "casey" },
];
const spec = (title) => sealUiSpec({ title, root: { id: "root", kind: "stack" } });

const inbox = (dir, schema) => new JsonlDurableInbox(dir, schema, { clock: new FakeClock() });
const intake = (dir) => new InboxIntakeJournal(inbox(join(dir, "intake"), IntakeRecordSchema));
const outbox = (dir, name, schema) => new EffectOutbox(inbox(join(dir, name), schema));
const trust = (dir) => openHookTrustStore(dir, { platform: "linux", clock: () => new Date(at) });
const coordinator = (dir) => {
  const features = { env: { ORRERY_EXPERIMENTAL: "coordinator" } };
  return new JsonlCoordinatorJournal(dir, { clock: new FakeClock(), features });
};
const views = (dir) => new JsonlUiViewJournal(dir, { clock: new FakeClock() });
const documents = (dir, name, schema) => new JsonFileDocumentStore(join(dir, name), schema);
const stores = (dir) => fileStores(dir, new FakeClock());

/**
 * `file`, how a store reads it, what is in it (its text, a way to write it, or the whole store's), and one
 * more write: what is written, and how.
 */
const kinds = {
  requests: {
    file: "requests.json",
    read: (dir) => stores(dir).requests.list(),
    add: RequestSchema.parse({ ...work, id: "req_2", body: "b" }),
    change: (dir, request) => stores(dir).requests.put(request),
  },
  "work-items": {
    file: "work-items.json",
    read: (dir) => stores(dir).workItems.list(),
    add: WorkItemSchema.parse({ ...work, id: "wi_2", slug: "two", requestId: "req_1" }),
    change: (dir, item) => stores(dir).workItems.put(item),
  },
  claims: {
    file: "claims/wi_1.json",
    read: (dir) => stores(dir).claims.list(),
    add: { workItemId: "wi_1", runId: "run_2", branch: "c", at },
    change: (dir, claim) => stores(dir).claims.claim(claim),
  },
  leases: { file: `leases/run%3A${RUN}.json`, read: (dir) => stores(dir).leases.list() },
  plans: {
    file: "plans.json",
    read: (dir) => stores(dir).plan.plans.list(),
    add: PlanSchema.parse({ id: "plan_2", key: "q", name: "Q", createdAt: at, updatedAt: at }),
    change: (dir, plan) => stores(dir).plan.plans.put(plan),
  },
  "plan-journal": {
    file: "plans/plan_1.jsonl",
    read: (dir) => stores(dir).plan.journal.read("plan_1"),
    add: { type: "request.linked", planId: "plan_1", origin: { kind: "api" }, payload: { requestId: "req_2" } },
    change: (dir, event) => stores(dir).plan.journal.append(event),
  },
  artifacts: {
    file: "artifacts/index.jsonl",
    read: (dir) => stores(dir).artifacts.list(),
    add: artifact(["art_two", "two", "spec", "text/plain"]),
    change: (dir, { artifact, body }) => stores(dir).artifacts.put(artifact, Buffer.from(body, "base64")),
  },
  telemetry: {
    file: `diagnostics/tool-calls/${RUN}/sess_1.jsonl`,
    read: (dir) => stores(dir).toolTelemetry.list({ runId: RUN }),
    add: [telemetry("sess_1", 2)],
    change: (dir, records) => stores(dir).toolTelemetry.append(records),
  },
  memory: {
    file: "memory/ws-1.jsonl",
    read: (dir) => stores(dir).memory.read("ws-1"),
    add: { type: "memory.forgotten", origin: { kind: "agent" }, payload: { entryId: "mem_1" } },
    change: (dir, event) => stores(dir).memory.append("ws-1", event),
  },
  "memory-usage": {
    file: "memory/usage/ws-1.json",
    read: async (dir) => {
      const { usage } = stores(dir).memory;
      return [await usage.read("ws-1"), await usage.declines("ws-1")];
    },
    add: ["mem_1"],
    change: (dir, ids) => stores(dir).memory.usage.record("ws-1", ids, at, new Set(["mem_1"])),
  },
  peers: {
    file: `peers/${SCOPE.toLowerCase()}.jsonl`,
    read: (dir) => stores(dir).peers.read(SCOPE),
    add: { type: "participant.registered", at, participant: participant("c") },
    change: (dir, event) => stores(dir).peers.append(SCOPE, () => event),
  },
  events: {
    file: "runs/run_1.jsonl",
    read: (dir) => stores(dir).events.read("run_1"),
    add: { type: "run.started", runId: "run_1", payload: {} },
    change: (dir, event) => stores(dir).events.append(event),
    write: async (dir) => {
      const { events } = stores(dir);
      const workspace = { hostId: "local", cwd: "/w" };
      const payload = { workflowId: "flow", workflowVersion: "1", workspace, vars: { title: "t", count: 3 } };
      await events.append({ type: "run.created", runId: "run_1", payload });
      await events.append({ type: "run.started", runId: "run_1", payload: {} });
      const started = { stepRunId: "step_1", nodeId: "n", visit: 0, attempt: 1, kind: "command" };
      await events.append({ type: "step.started", runId: "run_1", payload: started });
      await events.append({ type: "run.completed", runId: "run_1", payload: { outcome: "success" } });
    },
  },
  bindings: {
    file: "auth/feedback-bindings.json",
    text: document({ version: 1, bindings: [binding] }),
    read: (dir) => FileFeedbackBindingStore.forConfigDir(dir).list(),
    add: { ...binding, bindingId: "fb-0000000000000002", revision: 1, repositoryId: 7002 },
    change: (dir, binding) => FileFeedbackBindingStore.forConfigDir(dir).create(binding),
  },
  lanes: {
    file: "lanes.json",
    text: document([{ id: feedbackLaneId(lane), lane: accumulating }]),
    read: (dir) => documents(dir, "lanes.json", StoredFeedbackLaneSchema).list(),
    add: { id: "other", lane: accumulating },
    change: (dir, document) => documents(dir, "lanes.json", StoredFeedbackLaneSchema).put(document),
  },
  batches: {
    file: "batches.json",
    text: document([{ id: batch.batchId, batch }]),
    read: (dir) => documents(dir, "batches.json", StoredFeedbackBatchSchema).list(),
    add: { id: "other", batch },
    change: (dir, document) => documents(dir, "batches.json", StoredFeedbackBatchSchema).put(document),
  },
  intents: {
    file: "intents.json",
    text: document([{ id: batch.batchId, intent }]),
    read: (dir) => documents(dir, "intents.json", StoredFeedbackIntentSchema).list(),
    add: { id: "other", intent },
    change: (dir, document) => documents(dir, "intents.json", StoredFeedbackIntentSchema).put(document),
  },
  fence: {
    file: "fence.json",
    text: document([{ id: "dispatch", fence: 3 }]),
    read: (dir) => documents(dir, "fence.json", StoredFeedbackFenceSchema).list(),
    add: "dispatch",
    change: (dir) => nextFeedbackFence(documents(dir, "fence.json", StoredFeedbackFenceSchema)),
  },
  effects: {
    file: "effects/github-7001.jsonl",
    read: (dir) => outbox(dir, "effects", FeedbackEffectRecordSchema).list("github-7001"),
    add: { ...effect, effectId: "c-2", kind: "comment", bodyDigest: digest("e") },
    change: (dir, intent) => outbox(dir, "effects", FeedbackEffectRecordSchema).recordIntent("github-7001", intent),
    write: (dir) => effects.write(outbox(dir, "effects", FeedbackEffectRecordSchema)),
  },
  "hook-effects": {
    file: `hook-effects/${HOOK_JOURNAL}.jsonl`,
    read: (dir) => outbox(dir, "hook-effects", HookHttpEffectRecordSchema).list(HOOK_JOURNAL),
    add: { ...again, ...sent },
    change: (dir, intent) => outbox(dir, "hook-effects", HookHttpEffectRecordSchema).recordIntent(HOOK_JOURNAL, intent),
    write: async (dir) => {
      const effects = outbox(dir, "hook-effects", HookHttpEffectRecordSchema);
      await effects.recordIntent(HOOK_JOURNAL, { ...hookIntent, ...sent, createdAt: at });
      const answer = { httpStatus: 200, responseBytes: 2 };
      await effects.recordOutcome(HOOK_JOURNAL, { ...hookOutcome, kind: "hook.http", ...answer });
    },
  },
  "hook-mcp-effects": {
    file: `hook-mcp-effects/${HOOK_JOURNAL}.jsonl`,
    read: (dir) => outbox(dir, "hook-mcp-effects", HookMcpEffectRecordSchema).list(HOOK_JOURNAL),
    add: { ...again, ...called, inputDigest: digest("e") },
    change: (dir, intent) =>
      outbox(dir, "hook-mcp-effects", HookMcpEffectRecordSchema).recordIntent(HOOK_JOURNAL, intent),
    write: async (dir) => {
      const effects = outbox(dir, "hook-mcp-effects", HookMcpEffectRecordSchema);
      const intent = { ...hookIntent, ...called, inputDigest: digest("e"), createdAt: at };
      await effects.recordIntent(HOOK_JOURNAL, intent);
      await effects.recordOutcome(HOOK_JOURNAL, { ...hookOutcome, kind: "hook.mcp" });
    },
  },
  intake: {
    file: "intake/github-7001.jsonl",
    read: async (dir) => {
      const journal = intake(dir);
      const [events, checkpoint] = [await journal.events(7001), await journal.checkpoint(7001)];
      return [events, checkpoint, await journal.baseline(7001, "b1"), await journal.state(7001)];
    },
    add: { ...observation, nativeId: 2 },
    change: async (dir, observation) => {
      const { fence } = await intake(dir).state(7001);
      return intake(dir).observe(observation, { fence });
    },
    write: async (dir) => {
      const journal = intake(dir);
      await journal.observe(observation);
      const removed = { repositoryId: 7001, bindingId: "b1", kind: "review", nativeId: 1, reason: "event-deleted" };
      await journal.tombstone(removed);
      const prs = [{ number: 7, headSha: "a".repeat(40) }];
      await journal.writeCheckpoint({ repositoryId: 7001, bindingId: "b1", completedAt: at, prs }, 0);
      const baseline = { repositoryId: 7001, bindingId: "b1", completedAt: at, maxPrNumber: 9, prNumbers: [7, 9] };
      await journal.writeBaseline(baseline);
      await journal.adopt({ repositoryId: 7001, bindingId: "b1", prNumber: 8 });
      await journal.advance(7001, "dispatch", 0);
      await journal.acquireFence(7001, "daemon");
    },
  },
  "hook-journal": {
    file: `hook-journal/${HOOK_JOURNAL}.jsonl`,
    read: async (dir) => {
      const journal = openHookJournal(dir);
      const deliveries = await journal.deliveries(HOOK_JOURNAL);
      const states = deliveries.map(({ deliveryId, state, attempts }) => [deliveryId, state, attempts]);
      return [await journal.read(HOOK_JOURNAL), states];
    },
    add: { ...delivery, deliveryId: `hd_${"0".repeat(25)}2`, cursor: { ...delivery.cursor, seq: 2 } },
    change: (dir, delivery) => openHookJournal(dir, new FakeClock()).open(HOOK_JOURNAL, delivery),
    write: async (dir) => {
      const journal = openHookJournal(dir, new FakeClock());
      await journal.open(HOOK_JOURNAL, delivery);
      await journal.start(HOOK_JOURNAL, deliveryId, 1);
      const outcome = { completion: "not-started" };
      await journal.retry(HOOK_JOURNAL, deliveryId, 1, { reason: "spawn", notBefore: at, outcome });
      await journal.start(HOOK_JOURNAL, deliveryId, 2);
      await journal.settle(HOOK_JOURNAL, deliveryId, 2, { state: "succeeded", outcome: { durationMs: 3 } });
    },
  },
  trust: {
    file: "hooks/trust.json",
    text: document({ version: 1, seq: 2, records: [trusted("daemon/a"), { ...trusted("daemon/b"), ...program }] }),
    read: (dir) => trust(dir).records(),
    add: "daemon/b",
    change: (dir, ref) => trust(dir).revoke(ref, "owner"),
  },
  "trust-journal": {
    file: "hooks/trust.journal",
    text: lines(
      { seq: 1, op: "trust", record: { ...trusted("daemon/a"), ...program } },
      { seq: 2, op: "trust", record: trusted("daemon/b") },
      { seq: 3, op: "revoke", ref: "daemon/a", at, by: "owner" },
    ),
    read: (dir) => trust(dir).records(),
    add: "daemon/b",
    change: (dir, ref) => trust(dir).revoke(ref, "owner"),
  },
  coordinator: {
    file: `coordinator/${THREAD}.jsonl`,
    read: async (dir) => {
      const journal = coordinator(dir);
      return [await journal.read(THREAD), (await journal.state(THREAD)).nextSeq];
    },
    add: THREAD,
    change: (dir, thread) => coordinator(dir).purge(thread),
    write: async (dir) => {
      const journal = coordinator(dir);
      const [daemon, session] = [{ kind: "daemon" }, { kind: "agent", sessionId: "ses_1" }];
      const add = (type, origin, payload) => journal.append(THREAD, { type, origin, payload });
      await add("thread.opened", person, { threadId: THREAD, owner: "casey", title: "Nightly" });
      await add("message.user", person, { text: "What failed?" });
      await add("turn.started", daemon, { turnId: "turn_1", cause: "message", sessionId: "ses_1" });
      const call = { turnId: "turn_1", callId: "call_1", tool: "list_runs", argsDigest: digest("b") };
      await add("tool.called", session, call);
      const result = { callId: "call_1", outcome: "ok", resultDigest: digest("b"), refs: ["run_7"] };
      await add("tool.result", daemon, result);
      await add("message.agent", session, { turnId: "turn_1", text: "run_7 failed." });
      await add("turn.finished", daemon, { turnId: "turn_1", outcome: "completed" });
      await add("thread.closed", person, {});
    },
  },
  "ui-views": {
    file: `ui-views/${VIEW}.jsonl`,
    read: async (dir) => {
      const journal = views(dir);
      return [await journal.read(VIEW), (await journal.state(VIEW)).nextSeq];
    },
    add: VIEW,
    change: (dir, view) => views(dir).purge(view),
    write: async (dir) => {
      const journal = views(dir);
      const add = (type, author, payload) => journal.append(VIEW, { type, author, payload });
      await add("view.created", agent, { viewId: VIEW, owner: "casey", title: "Work", ...spec("Work") });
      await add("view.revised", agent, { number: 2, ...spec("Again"), note: "n" });
      await add("view.feedback.added", person, { revision: 2, text: "good" });
      await add("view.activated", person, { revision: 2 });
      await add("view.deleted", person, {});
    },
  },
};

/** What a value at one place becomes, by what it was: a field is also left out. */
function instead(value) {
  if (typeof value === "string") return ["", "zz", 1, null];
  if (typeof value === "number") return [-1, 0, 1.5, 2 ** 53, String(value), null];
  if (typeof value === "boolean") return [!value, String(value), null];
  if (Array.isArray(value)) return [[], {}, [...value, ...value], [...value, null], null];
  return value === null ? ["zz", 0] : [{}, [], { ...value, zz: 1 }, null];
}

/** `[path, values]` for every place in `value`: the first is `value` itself. */
function places(value, path = []) {
  const inside = value && typeof value === "object" ? Object.entries(value) : [];
  const key = (name) => (Array.isArray(value) ? Number(name) : name);
  return [[path, instead(value)], ...inside.flatMap(([name, item]) => places(item, [...path, key(name)]))];
}

/** `[start, removed, inserted]`, in bytes: what a crash, another program or an editor leaves. */
function splices(text) {
  const bytes = Buffer.from(text);
  const [size, middle, string] = [bytes.length, bytes.indexOf('":') - 1, bytes.indexOf('":"') + 3];
  // The first number, with what is in front of it.
  const [field = "", digits = ""] = /":\s?(\d+)/.exec(text) ?? [];
  const number = bytes.indexOf(field) + field.length - digits.length;
  const all = [
    ...["", "null", "[]", "{}", "\n", "0", "{", "\ufeff[]"].map((text) => [0, size, text]),
    ...[[size - 1, 1], [size - 2, 2], [middle, size - middle]].map((cut) => [...cut, ""]), // prettier-ignore
    ...["\n", "{", "{}\n", "null\n", "\n\n", "\r\n", "\0", [0xff], [0xff, 0x0a]].map((more) => [size, 0, more]),
    ...["\ufeff", "\n", " ", "\0"].map((first) => [0, 0, first]),
    ...["1.0", "1e0", "01", "-0", "1e400"].map((written) => [number, digits.length, written]),
    ...[[0xff], [0xed, 0xa0, 0x80], "\\ud800", "\\u0000", "\u2028", "\n", "é😀"].map((odd) => [string, 0, odd]),
    ...["\r", "\n", " \t"].map((space) => [bytes.indexOf("\n"), 0, space]),
  ];
  const there = all.filter(([start]) => start >= 0);
  return there.map(([start, removed, inserted]) => [start, removed, Buffer.from(inserted).toString("base64")]);
}

const canonical = (value) => {
  if (Array.isArray(value)) return `[${value.map(canonical)}]`;
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  const field = (name) => `${JSON.stringify(name)}:${canonical(value[name])}`;
  return `{${Object.keys(value).sort().map(field)}}`;
};

const digestOf = (value) => sha256(canonical(JSON.parse(JSON.stringify(value ?? null)))).slice(0, 16);

/** What came of reading or writing: a digest of what was read or is left, or the refusal. */
async function outcome(dir, work) {
  try {
    return digestOf(await work());
  } catch (error) {
    if (isOrreryError(error)) return `${error.code}: ${error.message.replaceAll(dir, "")}`;
    const issues = error.issues?.map(({ path, code }) => `${path.join(".")} ${code}`);
    return issues?.join(", ") ?? "not the JSON it should be";
  }
}

const parsed = (text) => {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
};

/** What is in the store's files: a document or a line is its value, and what is no JSON is itself.
 *  An id made at the fake clock's time is random after that time: it reads `new`. */
async function left(dir) {
  const files = (await tree(dir)).filter(({ bytes }) => bytes !== undefined);
  return files.map(({ path, bytes }) => {
    const text = Buffer.from(bytes, "base64")
      .toString("latin1")
      .replace(/01KDVDNA00[0-9A-Z]{16}/g, "new");
    return [path, isLines(path) ? text.split("\n").map(parsed) : parsed(text)];
  });
}

const isLines = (file) => !file.endsWith(".json");
const parse = (file, text) =>
  isLines(file)
    ? text
        .split("\n")
        .slice(0, -1)
        .map((line) => JSON.parse(line))
    : JSON.parse(text);
const print = (file, value) => (isLines(file) && Array.isArray(value) ? lines(...value) : JSON.stringify(value));

/** `value` with `change` at `path`: another value, or nothing where there was one. */
function changed(value, [name, ...rest], change) {
  if (name === undefined) return change[0];
  const copy = Array.isArray(value) ? [...value] : { ...value };
  if (rest.length > 0 || change.length > 0) copy[name] = changed(copy[name], rest, change);
  else if (Array.isArray(copy)) copy.splice(name, 1);
  else delete copy[name];
  return copy;
}

/** What is in a kind's file before anything is damaged. */
async function whole({ file, text, write }, store) {
  if (text) return text;
  const files = write ? await inNewDirectory(async (dir) => (await write(dir), tree(dir))) : store;
  return Buffer.from(files.find(({ path }) => path === file).bytes, "base64").toString();
}

const { files: store } = await wholeStore.file.run();
const cases = [];
for (const [name, kind] of Object.entries(kinds)) {
  const [file, text] = [kind.file, await whole(kind, store)];
  const input = { file, text, add: kind.add, places: places(parse(file, text)), splices: splices(text) };
  cases.push({ name, input });
}

export default {
  use: {
    /** Of each damaged file: what is read, and, where that is another answer, what one more write comes to. */
    run({ file, text, add, places, splices }) {
      return inNewDirectory(async (parent) => {
        const { read, change } = Object.values(kinds).find((kind) => kind.file === file);
        let count = 0;
        const use = async (contents) => {
          const dir = join(parent, String(count++));
          const path = join(dir, file);
          const put = () => writeFile(path, contents, { mode: 0o600 });
          await mkdir(dirname(path), { recursive: true, mode: 0o700 });
          await put();
          const was = await outcome(dir, () => read(dir));
          await put();
          const is = change ? await outcome(dir, async () => (await change(dir, add), left(dir))) : was;
          return is === was ? was : [was, is];
        };
        const answer = { whole: await use(text), places: [], splices: [] };
        const value = parse(file, text);
        for (const [at, values] of places) {
          const changes = [...(at.length > 0 ? [[]] : []), ...values.map((value) => [value])];
          const outcomes = [];
          for (const change of changes) outcomes.push(await use(print(file, changed(value, at, change))));
          answer.places.push(outcomes);
        }
        const bytes = Buffer.from(text);
        for (const [start, removed, inserted] of splices) {
          const parts = [bytes.subarray(0, start), Buffer.from(inserted, "base64"), bytes.subarray(start + removed)];
          answer.splices.push(await use(Buffer.concat(parts)));
        }
        return answer;
      });
    },
    cases,
  },
};
