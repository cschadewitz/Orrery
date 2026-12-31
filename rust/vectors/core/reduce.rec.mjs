// What a run's events add up to: the state, the summary, and what is read from the state.
import {
  artifactsByName,
  latestStepForNode,
  OrreryEventSchema,
  pendingHumanInputs,
  publicActors,
  publicEvent,
  reduceRun,
  reduceRunSummary,
  runSummary,
} from "@orrery/core";

const UUID = "0b8f7c1e-6a50-4d0c-9b7e-2f1a3c4d5e6f";
const via = [undefined, undefined, { hook: "workflow/review/gate", delivery: "hd_01ARZ3NDEKTSV4RRFFQ69G5FAV" }];

function maker(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const maybe = (value, chance = 0.4) => (random() < chance ? value : undefined);
  const steps = ["s1", "s2", "7", "3", "constructor"];
  const nodes = ["plan", "build", "gate"];
  const asked = ["r1", "r2", "9"];
  const artifacts = ["a1", "a2", "a3", "12"];
  const ids = () => artifacts.filter(() => random() < 0.4);
  const actor = () => maybe({ principalId: pick(["alice", "bob"]), credentialId: maybe("cred"), via: pick(via) }, 0.6);
  const vars = () =>
    Object.fromEntries(
      ["a", "b", "2", "1"].filter(() => random() < 0.5).map((k) => [k, pick([1, "x", null, [1], { z: 1 }])]),
    );
  const at = () => `2026-01-01T00:0${Math.floor(random() * 10)}:00.000Z`;
  const outcome = () => pick(["success", "failure", "cancelled"]);
  const checkpoint = { id: UUID, session: UUID };
  const result = () => ({
    choice: maybe("ship"),
    outcome: maybe(outcome()),
    message: maybe("done"),
    artifactIds: ids(),
    data: maybe({ k: 1 }) ?? {},
  });
  const artifact = () => ({
    id: pick(artifacts),
    kind: "doc",
    name: pick(["spec", "review"]),
    mediaType: "text/markdown",
    contentHash: "h",
    size: 1,
    version: 1 + Math.floor(random() * 2),
    producedBy: { runId: "run_1" },
    parents: [],
    data: {},
    createdAt: at(),
  });
  const child = () => ({
    runId: pick(["c1", "c2"]),
    branch: maybe("x"),
    workItemId: maybe(pick(["", "w1"])),
    status: maybe("completed"),
  });

  const created = () => ({
    actor: actor(),
    workflowId: "wf",
    workflowVersion: "1",
    requestId: maybe(pick(["", "req"])),
    workItemId: maybe(pick(["", "w1"])),
    parentRunId: maybe(pick(["", "run_0"])),
    parentStepRunId: maybe(pick(["", "step_0"])),
    workspace: { hostId: "local", cwd: "/w", branch: maybe("main") },
    vars: vars(),
    overrides: maybe({ roles: { reviewer: "claude" }, model: pick(["m", { claude: "m" }]) }),
    provenance: maybe({
      configGeneration: "g",
      workflow: { id: "wf", version: "1", revision: "d" },
      inputs: [],
      selections: [],
    }),
    checkpoint: maybe(
      {
        runId: "run_0",
        stepRunId: "step_0",
        steps: ["s1", "s9"].map((stepRunId) => ({
          stepRunId,
          from: { runId: "run_0", stepRunId: "step_0" },
          nodeId: pick(nodes),
          nodeType: "agent",
          attempt: 1,
          iteration: maybe(0),
          result: result(),
          children: random() < 0.5 ? [child()] : [],
          completedAt: at(),
        })),
        artifacts: [artifact()],
        vars: vars(),
      },
      0.25,
    ),
    dryRun: maybe({ definitionRevision: "d", fixtures: "f", capabilities: "c" }, 0.2),
    collaboration: maybe({ group: "team", workspaceId: "w", scopeId: "s" }, 0.2),
  });

  const payloads = {
    "run.started": () => ({}),
    "run.paused": () => ({ reason: maybe("gate") }),
    "run.resumed": () => ({}),
    "run.completed": () => ({ outcome: outcome(), message: maybe("bye") }),
    "run.failed": () => ({ error: { code: "STEP_FAILED", message: "boom" } }),
    "run.cancelled": () => ({ reason: maybe("stop"), actor: actor() }),
    "vars.set": () => ({ vars: vars() }),
    "step.scheduled": (s) => ({
      stepRunId: s,
      nodeId: pick(nodes),
      nodeType: "agent",
      attempt: 1 + Math.floor(random() * 3),
      iteration: maybe(Math.floor(random() * 3)),
    }),
    "step.started": (s) => ({ stepRunId: s, inputArtifactIds: ids() }),
    "step.inputs": (s) => ({ stepRunId: s, artifactIds: ids() }),
    "step.waiting": (s) => ({ stepRunId: s, on: "human-input", detail: maybe(pick(["", "r1"])) }),
    "step.completed": (s) => ({ stepRunId: s, result: result() }),
    "step.failed": (s) => ({
      stepRunId: s,
      error: { code: "X", message: "no", details: maybe({ a: 1 }) },
      willRetry: random() < 0.5,
      effect: maybe("none"),
    }),
    "step.cancelled": (s) => ({ stepRunId: s }),
    "step.skipped": (s) => ({ stepRunId: s, reason: "why" }),
    // Without a `via`: the state's own type has no place for it.
    "step.effect.reviewed": (s) => ({
      stepRunId: s,
      decision: pick(["run-again", "abandon"]),
      note: maybe(pick(["", "looked"])),
      actor: maybe({ principalId: "alice", credentialId: maybe("cred") }),
    }),
    "step.files.restore.started": (s) => ({ stepRunId: s, checkpoint, files: ["a.ts"], actor: actor() }),
    "step.files.restored": (s) => ({
      stepRunId: s,
      outcome: pick(["restored", "partial", "uncertain", "failed", "withdrawn"]),
      checkpoint,
      files: [{ path: "a.ts", status: "restored" }],
      skippedLinks: maybe(0),
      notRestored: maybe([{ title: "Run ls", command: "ls" }]),
      reason: maybe("lost"),
    }),
    "agent.session.opened": (s) => ({
      stepRunId: s,
      sessionId: pick(["x", "y"]),
      agentId: "claude",
      hostId: "local",
      cwd: "/w",
      fork: maybe({
        fromStepRunId: "s1",
        fromSessionId: "x",
        point: maybe(pick(["start", "end"])),
        empty: maybe(true),
      }),
    }),
    "agent.turn.started": (s) => ({
      stepRunId: s,
      sessionId: "x",
      promptHash: "h",
      promptPreview: "p",
      followUp: 0,
      forkPoint: maybe(null),
      fileCheckpoint: maybe({ id: UUID.replace("0b", pick(["1b", "2b"])), session: UUID }),
    }),
    "agent.update": (s) => ({ stepRunId: s, sessionId: "x", update: { kind: "agent_message_chunk", text: "hi" } }),
    "artifact.recorded": (s) => ({ stepRunId: s, artifact: artifact() }),
    "decision.resolved": (s) => ({ stepRunId: s, choice: pick(["ship", "hold"]), source: "agent" }),
    "loop.iteration": (s) => ({ stepRunId: s, iteration: 1 }),
    "child.spawned": (s) => ({
      stepRunId: s,
      childRunId: pick(["c1", "c2", "c3"]),
      branch: maybe(pick(["x", "y"]), 0.7),
      workItemId: maybe(pick(["", "w1"])),
      resumed: maybe(random() < 0.5),
    }),
    "child.finished": (s) => ({
      stepRunId: s,
      childRunId: pick(["c1", "c2", "c3"]),
      status: pick(["completed", "failed"]),
      outcome: maybe(outcome()),
    }),
    "branch.skipped": (s) => ({
      stepRunId: s,
      branch: pick(["x", "y"]),
      reason: pick(["dependency", "failFast", "claimed"]),
      workItemId: maybe(pick(["", "w1"])),
    }),
    "human.requested": (s) => ({
      stepRunId: s,
      requestId: pick(asked),
      kind: pick(["decision", "permission", "question"]),
      question: "?",
      options: ["yes", { id: "no", label: "No", destructive: true }],
      liveDecision: maybe({ instanceId: "i", sessionId: "x", turnId: "t", invocationId: "v" }),
      context: maybe({ a: 1 }),
    }),
    "human.answered": (s) => ({ stepRunId: s, requestId: pick(asked), answer: pick(["", "yes"]), actor: actor() }),
    "continuation.recorded": (s) => ({ continuationId: "k", state: "accepted", decision: decision(s) }),
    "revision.recorded": (s) => ({ destinationId: "d", decision: decision(s) }),
  };
  // Mostly wrong on purpose: a decision has to match a request that nobody answered yet.
  const decision = (s) =>
    maybe({ requestId: pick(asked), stepRunId: s, answer: "yes", actor: { principalId: "a", credentialId: "c" } }, 0.3);

  const event = (seq, type, payload) =>
    OrreryEventSchema.parse(
      JSON.parse(JSON.stringify({ id: `evt_${seq}`, seq, runId: "run_1", at: at(), type, payload })),
    );
  /** A log of `length` events. Steps are scheduled first, so that most logs reach their end. */
  const log = (length) => {
    const known = steps.filter(() => random() < 0.6);
    if (known.length === 0) known.push("s1");
    const events = [event(0, "run.created", created())];
    const add = (type, step) => events.push(event(events.length, type, payloads[type](step)));
    if (random() < 0.9) add("run.started");
    for (const step of known) add("step.scheduled", step);
    while (events.length < length) add(pick(Object.keys(payloads)), pick(random() < 0.995 ? known : steps));
    return events;
  };
  return { pick, event, log, payloads, created };
}

const read = (events) => {
  // The TypeScript reducer adds to lists that belong to the events.
  const fresh = () => structuredClone(events);
  const state = reduceRun(fresh());
  return {
    state,
    summary: reduceRunSummary(fresh()),
    narrowed: runSummary(state),
    pending: pendingHumanInputs(state).map((request) => request.id),
    latest: ["plan", "build", "gate", "none"].map((node) => latestStepForNode(state, node)?.id ?? null),
    named: [...artifactsByName(state)].map(([name, artifact]) => [name, artifact.id, artifact.version]),
  };
};

export default {
  run: {
    run: read,
    *cases({ random }) {
      const { log, event } = maker(random);
      yield { name: "empty", input: [] };
      yield { name: "not created", input: [event(4, "run.started", {})] };
      for (let i = 0; i < 40; i++) yield { input: log(4 + Math.floor(random() * 26)) };
    },
  },
  // What a public reader sees of an event, and of a payload that no schema has read.
  public: {
    run: (event) => ({ event: publicEvent(event), payload: publicActors(event.payload) }),
    *cases({ random }) {
      const { event, payloads, created } = maker(random);
      for (let i = 0; i < 4; i++) yield { input: event(0, "run.created", created()) };
      for (const [type, payload] of Object.entries(payloads))
        for (let i = 0; i < 2; i++) yield { input: event(1, type, payload("s1")) };
    },
  },
};
