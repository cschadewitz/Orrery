// The store and the callers that the recorders of this folder ask the daemon about. One of everything
// that decides who sees a run: who started it by its log and by `ownership.json`, together and at odds,
// what its parent is, what its workflow is, whose readers it borrows, and whether it is a dry run.
import {
  AgentSpecSchema,
  FakeClock,
  HostSpecSchema,
  OrreryEventSchema,
  RequestSchema,
  WorkItemSchema,
  WorkflowDefinitionSchema,
  sha256,
} from "@orrery/core";
import { secretHostBinding } from "@orrery/agents";
import { InMemoryEventStore } from "@orrery/store";

export const START = Date.UTC(2026, 2, 1, 9, 0, 0);
const TICK = 1000;

const options = [
  { id: "ship", label: "Ship it" },
  { id: "hold", label: "Hold" },
];
/** Asks one question. */
const asking = (id, question) =>
  WorkflowDefinitionSchema.parse({
    id,
    name: `The ${id} workflow`,
    description: `Asks: ${question}`,
    start: "gate",
    nodes: {
      gate: { type: "gate", question, options },
      shipped: { type: "end" },
      held: { type: "end", outcome: "failure" },
    },
    edges: [
      { from: "gate", to: "shipped", when: "choice == 'ship'" },
      { from: "gate", to: "held" },
    ],
  });
/** Builds, fans out over an inline graph, then asks; `hold` sends the work back with a correction. */
const gated = (version) =>
  WorkflowDefinitionSchema.parse({
    id: "gated",
    name: "Gated delivery",
    version,
    description: "Build, then ask.",
    vars: { target: "main" },
    start: "build",
    nodes: {
      build: { type: "agent", agent: { id: "claude" }, template: "build" },
      fan: {
        type: "parallel",
        branches: {
          docs: {
            graph: {
              start: "ask",
              nodes: {
                ask: { type: "gate", question: "Docs?", options },
                over: { type: "end" },
              },
              edges: [{ from: "ask", to: "over" }],
            },
          },
          rest: { workflow: "other" },
        },
      },
      gate: {
        type: "gate",
        question: "Ship it?",
        options,
        revision: {
          actionId: "hold",
          destinationNodeId: "build",
          composition: "replace-revision-slot",
          payload: { kind: "text", maxBytes: 100 },
        },
      },
      shipped: { type: "end" },
    },
    edges: [
      { from: "build", to: "fan" },
      { from: "fan", to: "gate" },
      { from: "gate", to: "shipped", when: "choice == 'ship'" },
      { from: "gate", to: "build", when: "choice == 'hold'" },
    ],
  });

/** What is stored, as data: both daemons are made from it. */
export async function world() {
  const clock = new FakeClock(START);
  const events = new InMemoryEventStore(clock);
  const all = [];
  const artifacts = [];
  const leases = [];
  const ownership = {};
  const workspace = { hostId: "local", cwd: "/work/orrery", repo: "orrery", branch: "main" };

  const append = async (type, runId, payload) => {
    clock.advance(TICK);
    // A log holds what the schema takes: a mistake here must not become a vector.
    const parsed = OrreryEventSchema.parse({ type, runId, payload, id: "evt", seq: 0, at: clock.isoNow() });
    for (const key of Object.keys(payload)) if (!(key in parsed.payload)) throw new Error(`${type} has no ${key}`);
    const event = await events.append({ type, runId, payload });
    all.push({ ...event, id: `evt-${runId}-${event.seq}` });
  };
  const run = async (runId, workflowId, rest = {}, { owner, version = "1" } = {}) => {
    await append("run.created", runId, {
      workflowId,
      workflowVersion: version,
      workflowStored: true,
      workspace,
      vars: {},
      ...rest,
    });
    await append("run.started", runId, {});
    if (owner) ownership[runId] = owner;
  };
  const step = async (runId, stepRunId, nodeId, nodeType) => {
    await append("step.scheduled", runId, { stepRunId, nodeId, nodeType, attempt: 1 });
    await append("step.started", runId, { stepRunId, inputArtifactIds: [] });
  };
  const gate = async (runId, question, nodeId = "gate") => {
    const stepRunId = `${runId}-gate`;
    await step(runId, stepRunId, nodeId, "gate");
    await append("human.requested", runId, {
      stepRunId,
      requestId: `ask-${runId}`,
      kind: "decision",
      question,
      options,
      context: {},
    });
    await append("step.waiting", runId, { stepRunId, on: "human-input", detail: `ask-${runId}` });
  };
  const artifact = async (id, runId, body, rest = {}) => {
    clock.advance(TICK);
    const kept = {
      id,
      kind: "spec",
      name: "spec",
      path: `/work/orrery/${id}.md`,
      mediaType: "text/markdown",
      contentHash: sha256(body),
      size: Buffer.byteLength(body),
      version: 1,
      producedBy: { runId, stepRunId: `${runId}-gate`, agentId: "claude" },
      parents: [],
      data: {},
      createdAt: clock.isoNow(),
      ...rest,
    };
    artifacts.push({ artifact: kept, body: Buffer.from(body).toString("base64") });
    return kept;
  };
  const by = (principalId, rest) => ({ actor: { principalId, ...rest } });

  // Alice's: the log and `ownership.json` agree. It asks, it is driven, it spent, and it has children.
  await run(
    "run-alice",
    "gated",
    { ...by("alice"), vars: { branch: "feat/sso", needle: "in the vars" }, requestId: "req-1", workItemId: "wi-1" },
    { owner: "alice", version: "2" },
  );
  await step("run-alice", "run-alice-build", "build", "agent");
  await append("agent.session.opened", "run-alice", {
    stepRunId: "run-alice-build",
    sessionId: "sess-alice",
    agentId: "claude",
    hostId: "local",
    cwd: "/work/orrery",
    model: "opus",
  });
  for (const update of [
    { kind: "agent_message_chunk", text: "Alice's needle is here." },
    { kind: "usage_update", cost: { amount: 0.25, currency: "USD" } },
  ])
    await append("agent.update", "run-alice", {
      stepRunId: "run-alice-build",
      sessionId: "sess-alice",
      update,
    });
  const spec = await artifact("art-alice", "run-alice", "# Spec\n\nThe needle, as designed.\n");
  await append("artifact.recorded", "run-alice", { stepRunId: "run-alice-build", artifact: spec });
  await append("step.completed", "run-alice", {
    stepRunId: "run-alice-build",
    result: { artifactIds: ["art-alice"], data: {} },
  });
  await step("run-alice", "run-alice-fan", "fan", "parallel");
  await append("child.spawned", "run-alice", {
    stepRunId: "run-alice-fan",
    childRunId: "run-alice-docs",
    branch: "docs",
  });
  await append("child.spawned", "run-alice", {
    stepRunId: "run-alice-fan",
    childRunId: "run-alice-gone",
    branch: "rest",
  });
  await gate("run-alice", "Ship Alice's needle?");
  leases.push({ runId: "run-alice", holder: "holder-alice", ttlMs: 600_000, at: clock.now() });

  // Its children: one on an inline graph, a grandchild of another workflow, and one whose log is gone.
  await run(
    "run-alice-docs",
    "gated::fan::docs",
    { parentRunId: "run-alice", parentStepRunId: "run-alice-fan" },
    { version: "2" },
  );
  await gate("run-alice-docs", "Docs for the needle?", "ask");
  await artifact("art-alice-docs", "run-alice-docs", "Docs with a needle.\n", { name: "docs", kind: "report" });
  await run("run-alice-deep", "secret", { parentRunId: "run-alice-docs" });
  await gate("run-alice-deep", "Deep?");
  await artifact("art-alice-deep", "run-alice-deep", "Deep.\n");

  // Bob's, with a claim, a finished run and one that failed.
  await run("run-bob", "gated", { ...by("bob"), workItemId: "wi-2" }, { owner: "bob", version: "2" });
  await artifact("art-bob", "run-bob", "Bob's needle.\n");
  await gate("run-bob", "Ship Bob's needle?");
  await run("run-bob-old", "other", by("bob"), { owner: "bob" });
  await step("run-bob-old", "run-bob-old-build", "gate", "gate");
  await append("step.failed", "run-bob-old", {
    stepRunId: "run-bob-old-build",
    error: { code: "STEP_TIMEOUT", message: "never finished the needle" },
    willRetry: false,
  });
  await append("run.failed", "run-bob-old", { error: { code: "STEP_TIMEOUT", message: "never finished" } });
  leases.push({ runId: "run-bob", holder: "holder-bob", ttlMs: 1000, at: clock.now() });

  // Nobody's: from the CLI, or from before actors were recorded.
  await run("run-nobody", "other");
  await gate("run-nobody", "Whose needle?");
  await artifact("art-nobody", "run-nobody", "Nobody's needle.\n");
  // From before actors were recorded, but on file as Alice's.
  await run("run-legacy", "other", {}, { owner: "alice" });
  await artifact("art-legacy", "run-legacy", "A legacy needle.\n");
  // The log says Alice and nothing is on file; the log and the file name two people.
  await run("run-unfiled", "gated", by("alice"));
  await artifact("art-unfiled", "run-unfiled", "Unfiled.\n");
  await run("run-disputed", "gated", by("mallory"), { owner: "alice" });
  await gate("run-disputed", "Disputed needle?");
  await artifact("art-disputed", "run-disputed", "Disputed.\n");

  // A workflow that the scoped callers may not see, though Alice started it.
  await run("run-secret", "secret", by("alice"), { owner: "alice" });
  await gate("run-secret", "Open the vault needle?");
  await artifact("art-secret", "run-secret", "The vault needle.\n", { name: "vault" });

  // Written between #371 and #365: the credential of whoever acted is in the log.
  const old = { credentialId: "cred-written-before-365" };
  await run("run-actors", "other", by("alice", old), { owner: "alice" });
  await gate("run-actors", "Who?");
  await append("human.answered", "run-actors", {
    stepRunId: "run-actors-gate",
    requestId: "ask-run-actors",
    answer: "ship",
    ...by("bob", old),
  });
  await append("run.cancelled", "run-actors", { reason: "enough", ...by("alice", old) });

  // A dry run, and its artifact.
  const dryRun = { definitionRevision: "rev-1", fixtures: "fixtures-1", capabilities: "capabilities-1" };
  await run("run-dry", "gated", { ...by("alice"), dryRun }, { owner: "alice" });
  await artifact("art-dry", "run-dry", "A dry needle.\n");

  // Runs that Orrery started by itself for a request, which its readers may read: for a run of Alice's,
  // for one of Bob's, for one of these, and for none.
  for (const [id, audience] of [
    ["run-memory", "run-alice"],
    ["run-memory-bob", "run-bob"],
    ["run-memory-loop", "run-memory"],
    ["run-memory-lost", "run-none"],
  ]) {
    await run(id, "consolidate", { vars: { consolidation: { runId: audience } } });
    await gate(id, `Keep the needle of ${id}?`);
    await artifact(`art-${id}`, id, `${id} needle.\n`);
  }
  // Someone's own run of the same workflow with the same variable borrows nothing.
  await run(
    "run-memory-own",
    "consolidate",
    { ...by("bob"), vars: { consolidation: { runId: "run-alice" } } },
    { owner: "bob" },
  );

  // Its parent's log is gone.
  await run("run-orphan", "gated", { parentRunId: "run-none" });

  // Artifacts that `artifacts.get` has more to say about.
  await artifact("art-alice-2", "run-alice", "# Spec\n\nThe second needle.\n", { version: 2, parents: ["art-alice"] });
  await artifact("art-alice-shot", "run-alice", Buffer.from([0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe, 0, 1]), {
    name: "shot",
    kind: "generic",
    mediaType: "image/png",
  });
  await artifact("art-alice-json", "run-alice", '{"needle":["ü","\u2028"]}', {
    name: "report",
    kind: "report",
    mediaType: "application/json",
    data: { needle: ["ü", "\u2028"] },
  });

  const at = new Date(START).toISOString();
  const item = (id, slug, title) =>
    WorkItemSchema.parse({
      id,
      requestId: "req-1",
      slug,
      title,
      description: "",
      kind: "task",
      acceptanceCriteria: [],
      dependsOn: [],
      status: "in-progress",
      produced: {},
      priority: "normal",
      createdAt: at,
      updatedAt: at,
    });
  const claimed = (workItemId, runId, branch) => ({ workItemId, runId, branch, at: clock.isoNow() });
  clock.advance(TICK);
  return {
    now: clock.now(),
    events: all,
    requests: [
      RequestSchema.parse({
        id: "req-1",
        title: "SSO rollout",
        body: "Single sign-on, with a needle.",
        source: { kind: "manual" },
        status: "in-progress",
        labels: [],
        createdAt: at,
        updatedAt: at,
      }),
    ],
    workItems: [
      item("wi-1", "auth-api", "Add the SSO callback"),
      item("wi-2", "auth-ui", "Wire the login button"),
      item("wi-3", "auth-docs", "Document the rollout"),
      item("wi-4", "auth-vault", "Open the vault"),
    ],
    artifacts,
    claims: [
      claimed("wi-1", "run-alice", "auth-api"),
      claimed("wi-2", "run-bob", "auth-ui"),
      claimed("wi-3", "run-vanished", "auth-docs"),
      claimed("wi-4", "run-secret", "auth-vault"),
    ],
    leases,
    ownership,
    hosts: [
      { id: "local", type: "local" },
      { id: "build-box", type: "ssh", host: "build-box.internal" },
    ].map((host) => HostSpecSchema.parse(host)),
    box,
    agents: [
      { id: "claude", name: "Claude", hostId: "local", command: "claude-agent", env: { PATH: "/nonexistent" } },
      { id: "far", hostId: "build-box", command: "far-agent" },
      {
        id: "keyed",
        hostId: "local",
        command: "keyed-agent",
        env: { PATH: "/nonexistent", API_KEY: { secret: "key" } },
      },
    ].map((agent) => AgentSpecSchema.parse({ type: "acp", ...agent })),
    workflows: [
      gated("2"),
      asking("other", "Anything else?"),
      asking("secret", "Open the vault?"),
      asking("consolidate", "Keep it?"),
    ],
    stored: [
      gated("1"),
      gated("2"),
      asking("other", "Anything else?"),
      asking("secret", "Open the vault?"),
      asking("consolidate", "Keep it?"),
    ],
  };
}

const READS = ["runs.read", "artifacts.read", "workflows.read"];
const EVERY = { workflows: "*", runs: "all" };
const named = { workflows: ["gated", "other"], runs: "all" };
/** Where the secrets are: a host of the secrets' own, which no agent has. */
const box = HostSpecSchema.parse({ id: "box", type: "ssh", host: "box.example" });
/** Who asks: each of these is the only credential of its daemon, under this name. */
export const CALLERS = {
  owner: { principal: "owner", preset: "owner" },
  operator: { principal: "olga", preset: "operator" },
  viewer: { principal: "vera", preset: "viewer" },
  // Every run of two of the workflows.
  scoped: { principal: "sam", permissions: READS, scope: named },
  // An empty list of workflows is not every workflow.
  "scoped-to-none": { principal: "sam", permissions: READS, scope: { workflows: [], runs: "all" } },
  // The caller an app gets: its own runs.
  alice: { principal: "alice", preset: "client" },
  bob: { principal: "bob", preset: "client" },
  mallory: { principal: "mallory", preset: "client" },
  // Alice again, with less: of one workflow, runs without artifacts, artifacts without runs.
  "alice-gated": { principal: "alice", preset: "client", scope: { workflows: ["gated"], runs: "owned" } },
  "alice-runs": { principal: "alice", permissions: ["runs.read"], scope: { workflows: "*", runs: "owned" } },
  "alice-artifacts": { principal: "alice", permissions: ["artifacts.read"], scope: { workflows: "*", runs: "owned" } },
  "alice-workflows": {
    principal: "alice",
    permissions: ["workflows.read"],
    scope: { workflows: ["other"], runs: "owned" },
  },
  // One grant each, over everything.
  "runs-only": { principal: "rita", permissions: ["runs.read"], scope: EVERY },
  "artifacts-only": { principal: "rita", permissions: ["artifacts.read"], scope: EVERY },
  "agents-only": { principal: "rita", permissions: ["agents.read"], scope: EVERY },
  "agents-and-config": { principal: "rita", permissions: ["agents.read", "config.read"], scope: EVERY },
  "config-only": { principal: "rita", permissions: ["config.read"], scope: EVERY },
  // One of the two secrets, on the host as it is now.
  "one-secret": {
    principal: "ci-bot",
    permissions: ["secrets.read"],
    scope: EVERY,
    secrets: [{ secret: "key", provider: "file", host: "box", binding: secretHostBinding(box) }],
  },
  // The reads of the runs of a plan: a plan list does not narrow runs.
  planner: {
    principal: "petra",
    permissions: ["runs.read", "plan.read"],
    scope: { ...EVERY, plans: ["PLAN"] },
  },
};
