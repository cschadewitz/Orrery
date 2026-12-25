// The read model over five stores: the ones of packages/daemon/test/fixture.ts, one with the rest of
// what a log can hold (checkpoints, actors, protected values, live questions, stored definitions), and
// one to search.
import { AgentRegistry, LocalHost, SshHost } from "@orrery/agents";
import {
  FakeClock,
  OrreryEventSchema,
  SshHostSchema,
  TemplateRegistry,
  WorkflowDefinitionSchema,
  WorkflowRegistry,
  sha256,
  silentLogger,
} from "@orrery/core";
import { ReadModel } from "@orrery/daemon";
import { Orchestrator, runLeaseResource } from "@orrery/engine";
import {
  ArtifactsGetParamsSchema,
  ArtifactsListParamsSchema,
  ClaimsListParamsSchema,
  InputsListParamsSchema,
  RunsEventsParamsSchema,
  RunsGetParamsSchema,
  RunsListParamsSchema,
  SearchParamsSchema,
  WorkflowsGetParamsSchema,
} from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { artifactFixture, emptyFixture, fixture, START, STEP_MS } from "../../../packages/daemon/test/fixture.js";

const agent = (id) => ({ type: "agent", agent: { id: "claude" }, template: id });
const sdlc = (version) =>
  WorkflowDefinitionSchema.parse({
    id: "sdlc",
    name: "Software delivery",
    version,
    description: "Build, review, ship.",
    vars: { target: "main" },
    start: "build",
    nodes: {
      build: agent("build"),
      again: { type: "loop", mode: "while", condition: "vars.more", body: { graph: inline(version) } },
      fan: {
        type: "parallel",
        branches: { "auth-ui": { graph: inline(version) }, "auth-docs": { workflow: "nightly" } },
      },
      each: {
        type: "parallel",
        forEach: { items: "vars.items", body: { graph: inline(version) } },
      },
      approve: {
        type: "gate",
        question: "Ship it?",
        options: [
          { id: "ship", label: "Ship" },
          { id: "changes", label: "Ask for changes" },
        ],
        revision: {
          actionId: "changes",
          destinationNodeId: "build",
          composition: "replace-revision-slot",
          payload: { kind: "text", maxBytes: 100 },
        },
      },
      done: { type: "end", outcome: "success" },
    },
    edges: [
      { from: "build", to: "again" },
      { from: "again", to: "fan" },
      { from: "fan", to: "each" },
      { from: "each", to: "approve" },
      { from: "approve", to: "done", when: "choice == 'ship'" },
      { from: "approve", to: "build", when: "choice == 'changes'" },
    ],
  });
const inline = (version) => ({
  start: "ask",
  nodes: {
    ask: { type: "gate", question: `Inline ${version}?`, options: [{ id: "yes", label: "Yes" }] },
    over: { type: "end", outcome: "success" },
  },
  edges: [{ from: "ask", to: "over" }],
});
const nightly = WorkflowDefinitionSchema.parse({
  id: "nightly",
  name: "Nightly",
  version: "10",
  start: "only",
  nodes: { only: { type: "end", outcome: "success" } },
  edges: [],
});

const WORKSPACE = "01234567-89ab-4cde-8f01-23456789abcd";
const THREAD = "thr_01KJMA0GK8HVB3X8PE9ZS8WZSG";
const ACTION = "act_01KJMA0GK8HVB3X8PE9ZS8WZSH";
const SECRET = "s3cret-value-1234";

async function rich() {
  const clock = new FakeClock(START);
  const stores = memoryStores(clock);
  const agents = new AgentRegistry(clock)
    .addHost(new LocalHost({ id: "local", type: "local" }))
    .addHost(new SshHost(SshHostSchema.parse({ id: "build-box", type: "ssh", host: "build-box.internal" })));
  const workflows = new WorkflowRegistry();
  for (const def of [sdlc("3"), nightly]) workflows.register(def);
  for (const version of ["1", "2", "3"]) await stores.workflows.put(sdlc(version));
  const orchestrator = new Orchestrator({
    stores,
    clock,
    agents,
    workflows,
    templates: new TemplateRegistry(),
    logger: silentLogger,
  });
  const at =
    (runId) =>
    async (type, payload, tick = STEP_MS) => {
      clock.advance(tick);
      // A log holds what the schema takes: a mistake here must not become a vector.
      const parsed = OrreryEventSchema.parse({ type, runId, payload, id: "evt", seq: 0, at: clock.isoNow() });
      for (const key of Object.keys(payload)) if (!(key in parsed.payload)) throw new Error(`${type} has no ${key}`);
      return stores.events.append({ type, runId, payload });
    };
  const workspace = { hostId: "local", cwd: "/work/orrery", repo: "orrery", branch: "main" };
  const actor = (principalId, via) => ({ principalId, credentialId: "cred-1", ...(via ? { via } : {}) });
  const created = (rest) => ({ workflowId: "sdlc", workflowVersion: "2", workspace, vars: {}, ...rest });
  const artifact = (id, runId, rest) => ({
    id,
    kind: "spec",
    name: id,
    mediaType: "text/markdown",
    contentHash: sha256(id),
    size: 20,
    version: 1,
    producedBy: { runId },
    parents: [],
    data: {},
    createdAt: clock.isoNow(),
    ...rest,
  });

  // A first run with every actor route, reused and reviewed steps, spending, and a lease that lapsed.
  const full = at("run-full");
  await full(
    "run.created",
    created({
      actor: actor("casey", { coordinator: THREAD, action: ACTION, mandate: "m-1" }),
      vars: { b: 1, 10: "ten", 2: "two", nested: { x: [1.5, null, true] } },
      workflowStored: true,
      origin: {
        workspaceId: WORKSPACE,
        runId: "run_01KJMA0GK8HVB3X8PE9ZS8WZSJ",
        stepRunId: "step_01KJMA0GK8HVB3X8PE9ZS8WZSK",
      },
      coordinator: { workspaceId: WORKSPACE, threadId: THREAD, actionId: ACTION, attribution: "verified" },
      checkpoint: {
        runId: "run-source",
        stepRunId: "s-src",
        vars: { carried: true },
        artifacts: [artifact("art-carried", "run-source")],
        steps: [
          {
            stepRunId: "s-reused",
            nodeId: "build",
            nodeType: "agent",
            attempt: 1,
            iteration: 0,
            result: { artifactIds: ["art-carried"], data: {}, choice: "ship", message: "kept" },
            children: [{ runId: "run-gone", branch: "auth-ui", status: "completed", outcome: "success" }],
            completedAt: new Date(START - 5000).toISOString(),
            from: { runId: "run-source", stepRunId: "s-src" },
          },
        ],
      },
    }),
  );
  await full("run.started", {});
  await full("step.scheduled", { stepRunId: "s-again", nodeId: "again", nodeType: "loop", attempt: 1, iteration: 2 });
  await full("step.started", { stepRunId: "s-again", inputArtifactIds: ["art-carried"] });
  const opened = (stepRunId, sessionId, rest) => ({
    stepRunId,
    sessionId,
    agentId: "claude",
    hostId: "build-box",
    cwd: "/work",
    ...rest,
  });
  await full("agent.session.opened", opened("s-again", "sess-1", { model: "opus" }));
  await full("agent.turn.started", {
    stepRunId: "s-again",
    sessionId: "sess-1",
    promptHash: "h",
    promptPreview: "p",
    followUp: 0,
  });
  const spent = (stepRunId, sessionId, amount, currency = "USD") => ({
    stepRunId,
    sessionId,
    update: { kind: "usage_update", cost: { amount, currency } },
  });
  await full("agent.update", spent("s-again", "sess-1", 0.1));
  await full("agent.update", spent("s-again", "sess-1", 0.30000000000000004));
  await full("agent.update", spent("s-again", "sess-1", 2, "EUR"));
  await full("child.spawned", { stepRunId: "s-again", childRunId: "run-child", workItemId: "", resumed: true });
  await full("step.failed", {
    stepRunId: "s-again",
    error: { code: "AGENT_TRANSPORT", message: "gone", details: { hidden: true } },
    willRetry: true,
  });
  await full("step.effect.reviewed", {
    stepRunId: "s-again",
    decision: "run-again",
    note: "looked at it",
    actor: actor("casey"),
  });
  await full("step.scheduled", { stepRunId: "s-skip", nodeId: "fan", nodeType: "parallel", attempt: 1 });
  await full("step.skipped", { stepRunId: "s-skip", reason: "not needed" });
  await full("step.scheduled", { stepRunId: "s-cancel", nodeId: "each", nodeType: "parallel", attempt: 1 });
  await full("step.cancelled", { stepRunId: "s-cancel" });
  await full("step.scheduled", { stepRunId: "s-wait", nodeId: "approve", nodeType: "gate", attempt: 1 });
  await full("step.started", { stepRunId: "s-wait", inputArtifactIds: [] });
  await full("step.waiting", { stepRunId: "s-wait", on: "agent-slot", detail: "" });
  await stores.leases.acquire({ resource: runLeaseResource("run-full"), holder: "dead-holder", ttlMs: 1000 });

  // Its child, started by a hook and cancelled by a person.
  const child = at("run-child");
  await child(
    "run.created",
    created({
      workflowId: "sdlc::again",
      parentRunId: "run-full",
      actor: actor("casey", { hook: "daemon/notify", delivery: "hd_01KJMA0GK8HVB3X8PE9ZS8WZSM" }),
    }),
  );
  await child("run.cancelled", { reason: "enough", actor: actor("robin") });

  // Two pending gates of a run on a stored definition, one of them in an inline graph.
  const gate = at("run-gate");
  await gate("run.created", created({ workflowStored: true }));
  await gate("run.started", {});
  await gate("step.scheduled", { stepRunId: "s-gate", nodeId: "approve", nodeType: "gate", attempt: 1 });
  await gate("step.started", { stepRunId: "s-gate", inputArtifactIds: [] });
  await gate("human.requested", {
    stepRunId: "s-gate",
    requestId: "hi-gate",
    kind: "decision",
    question: "Ship it?",
    options: [
      { id: "ship", label: "Ship" },
      { id: "changes", label: "Ask for changes" },
    ],
    context: { z: 1, a: { 3: "c", 1: "a" } },
  });
  await gate("step.waiting", { stepRunId: "s-gate", on: "human-input", detail: "hi-gate" });
  await gate("child.spawned", { stepRunId: "s-gate", childRunId: "run-inline" });
  const inner = at("run-inline");
  await inner(
    "run.created",
    created({ workflowId: "sdlc::fan::auth-ui", workflowStored: true, parentRunId: "run-gate" }),
  );
  await inner("run.started", {});
  await inner("step.scheduled", { stepRunId: "s-ask", nodeId: "ask", nodeType: "gate", attempt: 1 });
  await inner("step.started", { stepRunId: "s-ask", inputArtifactIds: [] });
  const ask = (stepRunId, requestId, rest) => ({
    stepRunId,
    requestId,
    kind: "decision",
    question: "Yes?",
    options: [{ id: "yes", label: "Yes" }],
    context: {},
    ...rest,
  });
  await inner("human.requested", ask("s-ask", "hi-inline"));
  await inner("step.waiting", { stepRunId: "s-ask", on: "human-input", detail: "hi-inline" });

  // A gate nobody pinned, an agent's own question, and a live one with and without its owner's lease.
  for (const [runId, nodeType, live, lease] of [
    ["run-unpinned", "gate"],
    ["run-agent-ask", "agent"],
    ["run-live", "agent", true, true],
    ["run-live-lost", "agent", true, false],
  ]) {
    const run = at(runId);
    await run("run.created", created());
    await run("run.started", {});
    await run("step.scheduled", { stepRunId: `${runId}-s`, nodeId: "build", nodeType, attempt: 1 });
    await run("step.started", { stepRunId: `${runId}-s`, inputArtifactIds: [] });
    if (nodeType === "agent") await run("agent.session.opened", opened(`${runId}-s`, `${runId}-sess`));
    await run(
      "human.requested",
      ask(
        `${runId}-s`,
        `${runId}-hi`,
        live
          ? {
              kind: "question",
              liveDecision: { instanceId: "i", sessionId: "s", turnId: "t", invocationId: "v" },
            }
          : {},
      ),
    );
    await run("step.waiting", { stepRunId: `${runId}-s`, on: "human-input", detail: `${runId}-hi` });
    if (lease) await stores.leases.acquire({ resource: runLeaseResource(runId), holder: "h", ttlMs: 60_000_000 });
  }

  // A run whose inputs are protected: its artifacts are shown without the secret.
  const guarded = at("run-guarded");
  await stores.execution.putInputs({
    runId: "run-guarded",
    workflowId: "sdlc",
    workflowVersion: "2",
    vars: { token: SECRET },
    sensitiveNames: ["token"],
    secrets: [SECRET],
  });
  await guarded("run.created", created({ executionInputsStored: true, requestId: "req-gone" }));
  await guarded("run.started", {});
  await guarded("run.paused", { reason: "human input" });
  const body = `The token is ${SECRET}.\n`;
  for (const a of [
    artifact("art-secret", "run-guarded", {
      name: `notes ${SECRET}`,
      path: `/work/${SECRET}/notes.md`,
      size: Buffer.byteLength(body),
      contentHash: sha256(body),
    }),
    artifact("art-clean", "run-guarded", { path: "", size: 6, contentHash: sha256("clean\n") }),
    artifact("art-old-1", "run-full", { name: "report", mediaType: "application/json; charset=utf-8", size: 2 }),
    artifact("art-old-2", "run-full", { name: "report", version: 2, mediaType: "application/json", size: 2 }),
    artifact("art-old-3", "run-full", { name: "Report", version: 3, mediaType: "application/octet-stream" }),
  ])
    await stores.artifacts.put(a, a.id === "art-secret" ? body : a.id === "art-clean" ? "clean\n" : "{}");

  // Runs made in the same millisecond, of versions only the store or the file has, and a dry run.
  for (const [runId, rest] of [
    ["run-tie-a", { workflowVersion: "1" }],
    ["run-tie-B", { workflowVersion: "2" }],
    ["run-tie-b", { workflowVersion: "3" }],
    ["run-unknown", { workflowId: "retired", workflowVersion: "7" }],
    ["run-lost-version", { workflowVersion: "99" }],
    [
      "run-dry",
      {
        workflowVersion: "50",
        dryRun: { definitionRevision: "r1", draftRevision: 4, fixtures: "f", capabilities: "c" },
      },
    ],
  ]) {
    const run = at(runId);
    await run("run.created", created(rest), 0);
    await run("run.started", {}, 0);
    await run("step.scheduled", { stepRunId: `${runId}-b`, nodeId: "build", nodeType: "agent", attempt: 1 }, 0);
    await run("step.completed", { stepRunId: `${runId}-b`, result: { artifactIds: [], data: {} } }, 0);
    await run("step.scheduled", { stepRunId: `${runId}-a`, nodeId: "again", nodeType: "loop", attempt: 1 }, 0);
    await run("step.completed", { stepRunId: `${runId}-a`, result: { artifactIds: [], data: {}, message: "" } }, 0);
    await run("run.completed", { outcome: runId === "run-tie-a" ? "failure" : "success" }, 0);
  }
  clock.advance(12_345);
  return { clock, stores, orchestrator, agents, workflows };
}

/** The store of packages/daemon/test/search.test.ts, and what its cases leave out. */
async function searchable() {
  const f = await artifactFixture();
  const append = async (type, runId, payload) => {
    f.clock.advance(STEP_MS);
    await f.stores.events.append({ type, runId, payload });
  };
  const created = { workflowId: "sdlc", workflowVersion: "2", workspace: { hostId: "local", cwd: "/w" }, vars: {} };
  await append("step.failed", "run-art", {
    stepRunId: "s-spec-2",
    error: { code: "AGENT", message: "Upstream refused the Connection" },
    willRetry: true,
  });
  await append("run.created", "run-new", created);
  await append("run.failed", "run-new", { error: { code: "X", message: "connection reset" } });
  await append("run.created", "run-text", { ...created, vars: { note: "İSTANBUL ΟΔΟΣ", list: ["a", { deep: "Ⓐ" }] } });
  await append("step.scheduled", "run-text", { stepRunId: "s-t", nodeId: "build", nodeType: "agent", attempt: 1 });
  const says = (text) =>
    append("agent.update", "run-text", {
      stepRunId: "s-t",
      sessionId: "session",
      update: { kind: "agent_message_chunk", text },
    });
  await says(`${"😀".repeat(60)}\u00a0\n\t needle  \ufeff\u0085 x ${"é".repeat(200)}`);
  await says(`x${"😀".repeat(60)}needle${"😀".repeat(60)}`);
  await says("İİİ needle in a text that grows when lower-cased");
  await says("needle NEEDLE Needle");
  await says(`   needle ${" ".repeat(90)}`);
  await f.stores.execution.putInputs({
    runId: "run-new",
    workflowId: "sdlc",
    workflowVersion: "2",
    vars: {},
    sensitiveNames: ["token"],
    secrets: ["hunter2-secret"],
  });
  const artifact = (id, rest) => ({
    id,
    kind: "notes",
    name: "notes",
    path: "/w/notes.md",
    mediaType: "text/markdown",
    contentHash: `sha256:${id}`,
    size: 64,
    version: 1,
    producedBy: { runId: "run-new", stepRunId: "s-n", agentId: "claude" },
    parents: [],
    data: {},
    createdAt: f.clock.isoNow(),
    ...rest,
  });
  const notes = "Deploy notes: the token is hunter2-secret, and the connection is pooled.\n";
  await f.stores.artifacts.put(artifact("art-notes"), notes);
  await f.stores.artifacts.put(artifact("art-notes-2", { version: 2 }), `${notes}Again: pooled.`);
  await f.stores.artifacts.put(artifact("art-about", { name: "About hunter2-secret" }), "pooled, too");
  await f.stores.artifacts.put(artifact("art-large", { name: "large", size: 256_001 }), "pooled in a large body");
  await f.stores.artifacts.put(artifact("art-largest", { name: "large", version: 2, size: 256_000 }), "pooled at most");
  await f.stores.artifacts.put(artifact("art-binary", { name: "shot", mediaType: "image/png" }), "pooled PNG");
  return f;
}

/** Two trials of an evaluation beside a run that is somebody's work (#2465), all alike. */
async function trials() {
  const f = emptyFixture();
  const at = (runId) => (type, payload) => {
    f.clock.advance(STEP_MS);
    return f.stores.events.append({ type, runId, payload });
  };
  const evalTrial = (repeat) => ({
    experimentId: "exp_1",
    trialId: `trial_${repeat}`,
    caseId: "null-check",
    variantId: "baseline",
    repeat,
  });
  const workspace = { hostId: "local", cwd: "/work/orrery" };
  const start = async (runId, rest) => {
    const run = at(runId);
    await run("run.created", { workflowId: "sdlc", workflowVersion: "2", workspace, vars: {}, ...rest });
    await run("run.started", {});
    return run;
  };
  const ask = async (run, runId) => {
    const stepRunId = `s-${runId}`;
    await run("step.scheduled", { stepRunId, nodeId: "approve", nodeType: "gate", attempt: 1, iteration: 0 });
    await run("step.started", { stepRunId, inputArtifactIds: [] });
    await run("human.requested", {
      requestId: `ask-${runId}`,
      stepRunId,
      kind: "decision",
      question: "Ship the needle?",
      options: [{ id: "ship", label: "Ship" }],
    });
    await run("step.waiting", { stepRunId, on: "human" });
    await run("run.paused", {});
  };
  const write = async (runId) => {
    const body = "# needle\n";
    await f.stores.artifacts.put(
      {
        id: `art-${runId}`,
        kind: "spec",
        name: "spec",
        mediaType: "text/markdown",
        contentHash: sha256(body),
        size: body.length,
        version: 1,
        producedBy: { runId },
        parents: [],
        data: {},
        createdAt: f.clock.isoNow(),
      },
      body,
    );
  };
  for (const [runId, rest] of [
    ["run-real", { requestId: "req-1" }],
    ["run-trial", { requestId: "req-1", evalTrial: evalTrial(1) }],
    ["run-trial-child", { parentRunId: "run-trial", evalTrial: evalTrial(1) }],
  ]) {
    const run = await start(runId, rest);
    if (runId === "run-trial") {
      const step = { stepRunId: "s-sub", nodeId: "sub", nodeType: "subworkflow", attempt: 1, iteration: 0 };
      await run("step.scheduled", step);
      await run("step.started", { stepRunId: "s-sub", inputArtifactIds: [] });
      await run("child.spawned", { stepRunId: "s-sub", childRunId: "run-trial-child" });
    }
    await ask(run, runId);
    await write(runId);
  }
  const failed = await start("run-trial-failed", { evalTrial: evalTrial(2) });
  await failed("run.failed", { error: { code: "X", message: "the needle broke" } });
  // A trial of a workflow that is only simulated: both filters have a say.
  await start("run-trial-dry", {
    evalTrial: evalTrial(3),
    dryRun: { definitionRevision: "r1", fixtures: "f1", capabilities: "c1" },
  });
  return f;
}

const STORES = {
  empty: async () => emptyFixture(),
  runs: fixture,
  artifacts: artifactFixture,
  rich,
  search: searchable,
  trials,
};

const opened = new Map();
/** One store for all cases: the read model changes nothing. */
async function open(name) {
  let store = opened.get(name);
  if (!store) {
    store = STORES[name]().then(async (made) => {
      // Event ids and references are random. In the vectors an event is named after its place.
      const named = new Map();
      for (const runId of await made.stores.events.listRuns())
        for (const event of await made.stores.events.read(runId)) {
          named.set(event.id, `evt-${runId}-${event.seq}`);
          // As a log on disk gives them: with the fields in the schema's order, which is the order a search
          // reads them in.
          event.payload = OrreryEventSchema.parse(event).payload;
        }
      const settle = (answer) =>
        JSON.parse(
          JSON.stringify(answer)
            .replaceAll(/evt_[0-9A-Z]{26}/g, (id) => named.get(id))
            .replaceAll(/"executionPayloadRef":"[^"]*"/g, '"executionPayloadRef":"ref"')
            .replaceAll(/"host":"[^"]*","since"/g, '"host":"host","since"'),
        );
      return { ...made, settle, reads: new ReadModel({ orchestrator: made.orchestrator }) };
    });
    opened.set(name, store);
  }
  return store;
}

const METHODS = {
  "runs.list": [RunsListParamsSchema, (reads, params, scope) => reads.runsList(params, scope)],
  "runs.get": [RunsGetParamsSchema, (reads, params) => reads.runsGet(params)],
  "runs.events": [RunsEventsParamsSchema, (reads, params) => reads.runsEvents(params)],
  "inputs.list": [InputsListParamsSchema, (reads, params, scope) => reads.inputsList(params, scope)],
  "claims.list": [ClaimsListParamsSchema, (reads, params, scope) => reads.claimsList(params, scope)],
  "artifacts.list": [ArtifactsListParamsSchema, (reads, params, scope) => reads.artifactsList(params, scope)],
  "artifacts.get": [ArtifactsGetParamsSchema, (reads, params) => reads.artifactsGet(params)],
  "workflows.list": [undefined, (reads) => reads.workflowsList({})],
  "workflows.get": [WorkflowsGetParamsSchema, (reads, params) => reads.workflowsGet(params)],
  // `inputRevisionActionId` of every question listed, or why there is none.
  revisions: [
    undefined,
    async (reads) => {
      const out = {};
      for (const input of (await reads.inputsList({})).inputs)
        out[input.id] = await reads.inputRevisionActionId(input).then(
          (id) => id ?? null,
          (e) => `${e.code}: ${e.message}`,
        );
      return out;
    },
  ],
};

const calls = {
  empty: [
    ["runs.list", {}],
    ["inputs.list", {}],
    ["claims.list", {}],
    ["artifacts.list", {}],
    ["workflows.list", {}],
  ],
  runs: [
    ["runs.list", {}],
    ["runs.list", { operations: true }],
    ["runs.list", { status: ["waiting"] }],
    ["runs.list", { status: ["stale", "failed"], operations: true }],
    ["runs.list", { parentRunId: "run-parent" }],
    ["runs.list", { roots: true }],
    ["runs.list", { workItemId: "wi-3" }],
    ["runs.list", { limit: 2, offset: 2 }],
    ["runs.list", { limit: 2 }],
    ["runs.list", { requestId: "req-1", outcome: ["success", "failure"] }],
    ["runs.list", {}, ["run-gate", "run-old"]],
    ["runs.get", { runId: "run-parent" }],
    ["runs.get", { runId: "run-parent", operations: true }],
    ["runs.get", { runId: "run-gate", operations: true }],
    ["runs.get", { runId: "run-lost" }],
    ["runs.get", { runId: "run-old", operations: true }],
    ["runs.events", { runId: "run-parent", limit: 5 }],
    ["runs.events", { runId: "run-parent", after: 13, limit: 5 }],
    ["runs.events", { runId: "run-parent", before: 16, limit: 3 }],
    ["runs.events", { runId: "run-parent", before: 2, limit: 5 }],
    ["runs.events", { runId: "run-parent", types: ["step.scheduled"] }],
    ["runs.events", { runId: "run-parent", types: ["no.such.event"] }],
    ["runs.events", { runId: "run-parent", types: ["run.created"] }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-build-1" }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-nope" }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-build-1", types: ["step.failed"] }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-build-1", types: ["run.started"] }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-fan", limit: 2 }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-fan", after: 12, limit: 2 }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-fan", after: 14, limit: 10 }],
    ["runs.events", { runId: "run-parent", stepRunId: "s-fan", before: 13, limit: 2 }],
    ["runs.events", { runId: "run-nope" }],
    ["inputs.list", {}],
    ["inputs.list", { runId: "run-parent" }],
    ["inputs.list", { runId: "run-gate" }],
    ["inputs.list", { kind: ["permission"] }],
    ["inputs.list", { kind: ["decision"] }],
    ["inputs.list", {}, ["run-gate"]],
    ["claims.list", {}],
    ["claims.list", { runId: "run-parent" }],
    ["claims.list", { workItemId: "wi-3" }],
    ["claims.list", {}, ["run-parent"]],
    ["artifacts.list", {}],
    ["artifacts.list", { runId: "run-gate" }],
    ["artifacts.list", { kind: "spec" }],
    ["artifacts.list", { producedByStepRunId: "s-build-2" }],
    ["artifacts.list", { name: "nothing" }],
    ["artifacts.list", {}, ["run-gate"]],
    ["artifacts.get", { artifactId: "art-spec" }],
    ["artifacts.get", { artifactId: "art-spec", maxBytes: 8 }],
    ["artifacts.get", { artifactId: "art-nope" }],
    ["artifacts.get", { runId: "run-parent", name: "spec", version: 9 }],
    ["artifacts.get", { runId: "run-parent", name: "nothing" }],
  ],
  artifacts: [
    ["artifacts.list", { runId: "run-art", name: "spec" }],
    ["artifacts.list", { runId: "run-art", name: "spec", limit: 2, offset: 1 }],
    ["artifacts.list", { limit: 2, offset: 9 }],
    ["artifacts.get", { runId: "run-art", name: "spec", version: 2 }],
    ["artifacts.get", { runId: "run-art", name: "spec" }],
    ["artifacts.get", { artifactId: "art-shot" }],
    ["artifacts.get", { runId: "run-art", name: "nothing", maxBytes: 1 }],
    ["runs.get", { runId: "run-art", operations: true }],
  ],
  rich: [
    ["runs.list", {}],
    ["runs.list", { operations: true }],
    ["runs.list", { dryRuns: "include" }],
    ["runs.list", { dryRuns: "only", operations: true }],
    ["runs.list", { runIds: ["run-dry", "run-tie-a", "run-nope"] }],
    ["runs.list", { parentRunId: "run-full" }],
    ["runs.list", { workflowId: "sdlc", workflowVersion: "2", limit: 3 }],
    ["runs.list", { outcome: ["failure"], operations: true }],
    ["runs.list", { createdFrom: "2026-03-01T09:00:30.000Z", createdTo: "2026-03-01T09:01:30Z" }],
    ["runs.list", { limit: 2 }],
    ...["run-tie-b", "run-tie-B", "run-tie-a", "run-guarded"].map((id) => ["runs.list", { limit: 2, after: id }]),
    ["runs.list", { roots: true }, ["run-full", "run-tie-b"]],
    ...[
      "run-full",
      "run-child",
      "run-gate",
      "run-inline",
      "run-live",
      "run-guarded",
      "run-tie-a",
      "run-tie-B",
      "run-tie-b",
      "run-unknown",
      "run-lost-version",
    ].map((runId) => ["runs.get", { runId, operations: true }]),
    ["runs.events", { runId: "run-full" }],
    ["runs.events", { runId: "run-child" }],
    ["runs.events", { runId: "run-full", limit: 1, before: 1 }],
    ["inputs.list", {}],
    ["inputs.list", { runId: "run-gate" }],
    ["inputs.list", { runId: "run-gate" }, ["run-gate"]],
    ["inputs.list", { runId: "run-gate" }, ["run-inline"]],
    ["inputs.list", { kind: ["question"] }],
    ["inputs.list", {}, ["run-live", "run-gate"]],
    ["artifacts.list", {}],
    ["artifacts.list", { runId: "run-guarded" }, ["run-guarded"]],
    ["artifacts.list", {}, ["run-guarded"]],
    ["artifacts.get", { artifactId: "art-secret" }],
    ["artifacts.get", { artifactId: "art-secret", maxBytes: 40 }],
    ["artifacts.get", { artifactId: "art-clean" }],
    ["artifacts.get", { artifactId: "art-old-1" }],
    ["artifacts.get", { runId: "run-full", name: "report" }],
    ["artifacts.get", { artifactId: "art-old-3" }],
    ["workflows.list", {}],
    ["workflows.get", { id: "sdlc" }],
    ["workflows.get", { id: "sdlc", version: "2" }],
    ["workflows.get", { id: "sdlc", version: "3" }],
    ["workflows.get", { id: "nightly" }],
    ["workflows.get", { id: "nightly", version: "10" }],
    ["revisions", {}],
  ],
  trials: [
    ["runs.list", {}],
    ["runs.list", { status: ["failed"] }],
    ["runs.list", { requestId: "req-1" }],
    ...["exclude", "include", "only"].flatMap((evalTrials) => [
      ["runs.list", { evalTrials }],
      ["runs.list", { evalTrials, dryRuns: "only" }],
      ["runs.list", { evalTrials, runIds: ["run-real", "run-trial"] }],
      ["runs.list", { evalTrials }, ["run-trial"]],
      ["inputs.list", { evalTrials }],
      ["inputs.list", { evalTrials }, ["run-trial"]],
      ["inputs.list", { evalTrials, runId: "run-trial" }],
      ["inputs.list", { evalTrials, runId: "run-real" }],
      ["inputs.list", { evalTrials, runId: "run-trial" }, ["run-trial-child"]],
    ]),
    ["runs.list", { runIds: ["run-trial-dry", "run-trial"] }],
    ["runs.list", { parentRunId: "run-trial" }],
    ["runs.list", { parentRunId: "" }],
    ["runs.get", { runId: "run-trial" }],
    ["inputs.list", {}],
    ["inputs.list", {}, ["run-real"]],
    ["inputs.list", { runId: "run-trial" }],
    ["inputs.list", { runId: "run-trial" }, ["run-trial"]],
    ["artifacts.list", {}],
    ["artifacts.list", {}, ["run-real"]],
    ["artifacts.list", { name: "spec" }, ["run-trial"]],
    ["artifacts.list", { runId: "run-trial" }],
    ["workflows.list", {}],
  ],
};

/** `after: <run>` becomes the cursor of that run's row, and the schema fills the defaults in. */
async function parsed(store, method, params) {
  const [schema] = METHODS[method];
  if (!schema) return params;
  const { after, ...rest } = params;
  if (typeof after !== "string") return schema.parse(params);
  const { reads } = await open(store);
  const { runs } = await reads.runsList({ runIds: [after], limit: 1, offset: 0 });
  return schema.parse({ ...rest, cursor: `${runs[0].createdAt}|${after}` });
}

const searches = {
  empty: [["anything"]],
  runs: [["spec"], ["BUILD", { kinds: ["event"] }], ["build", { runId: "run-parent", limit: 3 }], ["run-parent"]],
  artifacts: [["spec v2"], ["v1", { kinds: ["artifact"] }]],
  // An old log's `cred-1` is in no answer, so a search does not tell that it is there either.
  rich: [
    ["ship", { limit: 100 }],
    ["s3cret"],
    ["report"],
    ["claude", { limit: 100 }],
    ["casey", { limit: 5 }],
    ["cred-1"],
  ],
  search: [
    ["CONNECTION", { kinds: ["event"] }],
    ["connection"],
    ["connection", { limit: 1 }],
    ["connection", { limit: 2 }],
    ["connection", { limit: 4 }],
    ["connection", { runId: "run-art" }],
    ["connection", { runId: "run-nope" }],
    ["connection", { runId: "run-art" }, { runs: "named", artifacts: false }],
    ["connection", {}, { runs: "named", artifacts: true }],
    ["spec v2", { kinds: ["artifact"] }],
    ["spec v2", {}, { runs: "all", artifacts: false }],
    ["notes", {}, { runs: "all", artifacts: false }],
    ["PNG", { kinds: ["artifact"] }],
    ["hunter2"],
    ["pooled", { kinds: ["artifact"] }],
    ["s-spec-2"],
    ["needle"],
    ["needle", { runId: "run-text", limit: 2 }],
    ["i̇stanbul"],
    ["οδος"],
    ["οδοσ"],
    ["  a · ⓐ "],
  ],
  trials: [
    ["needle"],
    ["needle", { limit: 1 }],
    ["broke"],
    ["needle", { runId: "run-trial" }],
    ["broke", { runId: "run-trial-failed" }, { runs: "named", artifacts: true }],
  ],
};
const recordedSearches = [];
for (const [store, list] of Object.entries(searches))
  for (const [query, rest, scope] of list)
    recordedSearches.push({
      input: { store, params: SearchParamsSchema.parse({ query, ...rest }), ...(scope && { scope }) },
    });

const recorded = [];
for (const [store, list] of Object.entries(calls))
  for (const [method, params, hidden] of list)
    recorded.push({ input: { store, method, params: await parsed(store, method, params), ...(hidden && { hidden }) } });

export default {
  /** What each store holds, for the Rust test to make the same one. */
  stores: {
    run: async (name) => {
      const { stores, orchestrator, agents, workflows, clock, settle } = await open(name);
      const runs = await stores.events.listRuns();
      const artifacts = await stores.artifacts.list({});
      return {
        now: clock.now(),
        events: settle(await Promise.all(runs.map((id) => stores.events.read(id)))),
        requests: await stores.requests.list(),
        workItems: await stores.workItems.list(),
        artifacts: await Promise.all(
          artifacts.map(async (artifact) => ({
            artifact,
            body: Buffer.from(await stores.artifacts.bytes(artifact.id)).toString("base64"),
          })),
        ),
        claims: await stores.claims.list(),
        leases: (await orchestrator.listLeases()).map(({ runId, lapsed, ...lease }) => ({
          runId,
          lapsed,
          lease: {
            ...lease,
            host: "host",
            pid: 1,
            ...(lease.guardedHost && { guardedHost: "host" }),
            ...(lease.guardedId && { guardedId: "guard" }),
          },
        })),
        inputs: (await Promise.all(runs.map((id) => stores.execution.getInputs(id)))).filter(Boolean),
        hosts: agents ? ["local", "build-box"].map((id) => agents.host(id).spec) : [],
        workflows: workflows?.list() ?? [],
        stored: (await Promise.all(["1", "2", "3"].map((version) => stores.workflows.get("sdlc", version)))).filter(
          Boolean,
        ),
      };
    },
    cases: Object.keys(STORES).map((input) => ({ name: input, input })),
  },
  calls: {
    run: async ({ store, method, params, hidden }) => {
      const { reads, settle } = await open(store);
      const scope = hidden && {
        visible: async (id) => !hidden.includes(id),
        artifactsVisible: async (id) => !hidden.includes(id),
      };
      const answer = settle(await METHODS[method][1](reads, params, scope));
      return { answer, ...(scope ? { applied: scope.applied === true } : {}) };
    },
    cases: recorded,
  },
  /** `search`, by the clock of this process: its deadline is never reached here. */
  searches: {
    run: async ({ store, params, scope }) => {
      const { reads, settle } = await open(store);
      return settle(await reads.search(params, scope));
    },
    cases: recordedSearches,
  },
};
