/**
 * Who may do what to whose: every operation that names something, asked with valid parameters by
 * principals of every kind, about what is theirs, what is another's and what is not there. `principals`
 * shows who may call a method at all; this shows what the call then lets them reach, over HTTP and over a
 * socket, before and after their rights change, and what the audit log says of each.
 */
import { createHash } from "node:crypto";
import { readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { OPERATIONS } from "../../../../packages/daemon/dist/auth/operations.js";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { prepare as coordinated } from "./coordinator.mjs";
import { prepare as collaborating } from "./peers.mjs";

export const about = "every operation on what is one's own, another's and not there, as principals of every kind";

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const UNKNOWN = "00000000-0000-4000-8000-000000000001";
const ZERO = "0".repeat(26);

/**
 * What nobody is asked here, and why. Every other operation of the TypeScript daemon must have a row in
 * `reads` or `writes`, so a new one cannot be forgotten.
 */
const LEFT_OUT = {
  "agents.detect": "it looks for programs on the machine, and has no resource",
  "operator.hostResources": "it samples the machine; its target is the same check as every operator method's",
  "scopedPermissions.review": "no daemon answers it yet",
  "scopedPermissions.choose": "no daemon answers it yet",
  "scopedPermissions.inspect": "no daemon answers it yet",
  "scopedPermissions.cancel": "no daemon answers it yet",
  "coordinator.tools.call": "an agent's own call in its turn: `coordinator`",
  "coordinator.stop": "it ends every thread's turn, and names nothing: `coordinator`",
  "coordinator.relay.offer": "an app's own connection, and names nothing of another's",
  "coordinator.relay.result": "an app's own connection, and names nothing of another's",
  "coordinator.relay.credential": "it issues a credential for the app's own daemon, and names no resource",
  "dashboard.watch": "a browser's own connection: `dashboard`",
  "dashboard.signin.approve": "a browser that waits: `dashboard`",
  "dashboard.signin.deny": "a browser that waits: `dashboard`",
  "dashboard.sessions.revoke": "a browser's session: `dashboard`",
  // A phone proves its key, which `devices` does. Here everyone else is turned away from its methods.
  ...Object.fromEntries(
    Object.keys(OPERATIONS)
      .filter((name) => /^(devices|mobile)\./.test(name))
      .map((name) => [name, "a phone's, or about one: `devices`"]),
  ),
  // They need suites and agents that play them. Principals of every kind ask for each other's experiments there.
  ...Object.fromEntries(
    Object.keys(OPERATIONS)
      .filter((name) => name.startsWith("evals."))
      .map((name) => [name, "of an experiment, or its suite: `wire-evals`, `evals-suites`"]),
  ),
};

const OPTIONS = [
  { id: "approve", label: "Accept" },
  { id: "reject", label: "Refuse" },
];
/** Workflows without an agent: a gate, the same gate in a child run, and one that fails after its first step. */
const GATED = {
  start: "start",
  nodes: {
    start: { type: "start" },
    ask: { type: "gate", question: "Accept?", options: OPTIONS },
    done: { type: "end", outcome: "success" },
    refused: { type: "end", outcome: "failure", message: "Refused." },
  },
  edges: [
    { from: "start", to: "ask" },
    { from: "ask", to: "done", when: "choice == 'approve'" },
    { from: "ask", to: "refused" },
  ],
};
const SIDE = { id: "side", name: "Side", version: "1", ...GATED };
const FAMILY = {
  id: "family",
  name: "Family",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    one: { type: "parallel", branches: { child: { graph: GATED } } },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "one" },
    { from: "one", to: "done" },
  ],
};
const BROKEN = {
  id: "broken",
  name: "Broken",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    names: { type: "set", vars: { name: "set" } },
    which: { type: "decision", source: { kind: "expression", expr: "'neither'" }, options: OPTIONS },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "names" },
    { from: "names", to: "which" },
    { from: "which", to: "done" },
  ],
};

export function prepare(workspace, home) {
  coordinated(workspace, home);
  const config = join(workspace, "orrery.config.yaml");
  let text = readFileSync(config, "utf8");
  for (const workflow of [SIDE, FAMILY, BROKEN]) {
    const file = join(workspace, `${workflow.id}.yaml`);
    writeFileSync(file, JSON.stringify(workflow, undefined, 2));
    text = text.replace(/^workflows:\n/m, `workflows:\n  - ${file}\n`);
  }
  writeFileSync(config, text);
}

/**
 * What the TypeScript daemon says it answers. It is played first, and both are asked the same: a method
 * that the Rust daemon does not name must still be asked of it.
 */
let answered;

const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function session(session) {
  const { cli, workspace, transcript, record } = session;
  const auth = (name) => join(workspace, "auth", name);
  const owners = () => JSON.parse(readFileSync(auth("ownership.json"), "utf8"));
  /** Replace a file the way its owner does, so that no reader sees half of it. */
  const rewrite = (name, text) => {
    writeFileSync(`${auth(name)}.new`, text, { mode: 0o600 });
    renameSync(`${auth(name)}.new`, auth(name));
  };

  // ---------------------------------------------------------------- who asks

  const issue = async (name, principal, ...options) => {
    const text = await cli(["auth", "issue", principal, ...options, "--json"]);
    try {
      const { token, credential } = JSON.parse(text);
      return { name, principal, as: { as: token }, id: credential.id };
    } catch {
      return undefined; // Refused: an option of a flag that is off.
    }
  };
  const only = (...permissions) => permissions.flatMap((permission) => ["--permission", permission]);
  const CLIENT = ["runs.read", "artifacts.read", "workflows.read", "runs.start", "runs.control", "inputs.answer"];
  const client = (...options) => ["--preset", "client", ...options];
  // The command line made the demo, as the principal of whoever runs it.
  const [demoRun, demoOwner] = Object.entries(owners().runs)[0];

  // From those who may least: a run that several may end is asked for by strangers first.
  const who = {};
  for (const [name, principal, ...options] of [
    ["nothing", "nothing", ...client(...only("host.telemetry.read"))],
    ["reader", "reader", ...client("--runs-scope", "all", ...only("runs.read"))],
    ["alice reads", "alice", ...client(...only("runs.read"))],
    ["watcher", "watcher", "--preset", "viewer"],
    ["planner", "planner", ...client("--plan-scope", "demo")],
    ["planner reads", "planner", ...client("--plan-scope", "demo", ...only("runs.read"))],
    ["narrow", "narrow", ...client("--workflow-scope", "side")],
    ["bob", "bob", ...client()],
    ["alice", "alice", ...client()],
    [
      "demo's own",
      demoOwner,
      ...client(...only("runs.read", "artifacts.read", "runs.control", "inputs.answer", "claims.release")),
    ],
    ["warden", "warden", ...client("--runs-scope", "all", "--workflow-scope", "compare")],
    // Reads the plans too, and changes none: enough to start a run about a request, not one about an item.
    ["everyones", "everyones", ...client("--runs-scope", "all", ...only(...CLIENT, "plan.read"))],
    ["alice at large", "alice", "--preset", "operator"],
    ["olga", "olga", "--preset", "operator"],
    ["second owner", "second-owner", "--preset", "owner"],
  ])
    who[name] = await issue(name, principal, ...options);

  // The flag that peers are behind decides whether a workflow with peers may be registered at all.
  const collaborator = await issue("collaborator", "alice", ...client("--peers"));
  if (collaborator) {
    who.collaborator = collaborator;
    collaborating(workspace, session.home);
    who.proposer = await issue("proposer", "second-owner", ...client(...only("ui.read", "ui.propose")));
    who.viewer = await issue("viewer", "second-owner", ...client(...only("ui.read", "ui.data.read")));
  }

  const daemon = await session.start();
  const { until, must } = daemon;
  who["the owner"] = { name: "the owner", as: {} };
  const everyone = () => Object.values(who).filter(Boolean);

  const created = new Map();
  /**
   * Put the rows of a list in the order their runs were made in. Searches, and pages of what is found by
   * its run, go by the ids of the runs, which are random, so two plays may have another order.
   */
  const BY_RUN = ["runs", "inputs", "requests", "items"];
  const inOrder = async (rows) => {
    if (!rows.every(({ runId }) => created.has(runId))) {
      const { result } = await daemon.call("runs.list", { dryRuns: "include" }, { quiet: true });
      for (const { id, createdAt } of result.runs) created.set(id, createdAt);
    }
    const of = ({ runId }) => created.get(runId) ?? "";
    rows.sort((a, b) => (of(a) < of(b) ? -1 : of(a) > of(b) ? 1 : 0));
  };

  const asked = new Set();
  /** Call as somebody, who is named in the step. A name that was cut short could end within an id. */
  const ask = async (someone, method, params) => {
    asked.add(method);
    const answer = await daemon.call(method, params, someone.as);
    const shown = (key, value) =>
      value === target || key === "spec" ? undefined : value === elsewhere ? "another daemon" : value;
    const noted = transcript.at(-1);
    noted.step = `${method} ${JSON.stringify(params, shown)} as ${someone.name}`;
    const { items, hits } = (typeof noted.value.body === "object" && noted.value.body.result) || {};
    if (method === "search" && hits) await inOrder(hits);
    if (method === "operator.page" && BY_RUN.includes(params.collection) && items) await inOrder(items);
    return answer;
  };
  const need = async (someone, method, params) => {
    const answer = await ask(someone, method, params);
    if (!answer.ok) throw new Error(`${method} should have succeeded for ${someone.name}: ${JSON.stringify(answer)}`);
    return answer.result;
  };
  const { alice, bob, olga, narrow, planner } = who;
  const owner = who["the owner"];
  const others = everyone().filter(({ name }) => !["the owner", "second owner"].includes(name));

  const { methods, identity } = await must("hello", HELLO);
  answered ??= new Set(methods);
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const elsewhere = { ...target, instanceId: UNKNOWN };

  // ---------------------------------------------------------- what there is

  /**
   * Until a run has noted that it waits: the question is there a moment before. The end of the log is read
   * before the events are, so it may still be the one before that note.
   */
  const paused = (runId) =>
    until("runs.events", { runId, types: ["run.paused"] }, ({ events, lastSeq }) => lastSeq >= events.at(-1)?.seq);
  const waiting = async (runId) => {
    await paused(runId);
    return (await must("inputs.list", { runId })).inputs[0];
  };
  const settle = (runId) => until("runs.get", { runId }, ended);
  /** A run of somebody's, once it waits for a person. One at a time, so that their order is fixed. */
  const begin = async (someone, workflowId, slug, more = {}) => {
    const vars = { topic: { slug, title: `the ${slug} one` } };
    const { runId } = await need(someone, "runs.start", { workflowId, vars, ...more });
    const input = await waiting(runId);
    const { result } = await daemon.call("runs.get", { runId }, { quiet: true });
    const made = result.artifacts[0];
    const stepRunId = result.steps.at(-1).id;
    const boundary = result.continuation?.expectedBoundary;
    return { runId, childId: input.runId, requestId: input.id, input, stepRunId, artifactId: made?.id, boundary };
  };

  const hers = await begin(alice, "compare", "hers");
  const his = await begin(bob, "compare", "his");
  const done = await begin(alice, "compare", "done");
  await need(alice, "inputs.answer", { requestId: done.requestId, optionId: "approve" });
  await settle(done.runId);
  const family = await begin(alice, "family", "family");
  const narrows = await begin(narrow, "side", "narrows");
  const mine = await begin(owner, "side", "mine");

  const { items } = await must("items.list", { planId: "demo" });
  const wide = who["alice at large"];
  // What a run is about, an item or a request, is the plan's: only who holds the plan may name it.
  const about = await begin(wide, "side", "about", { workItemId: items[0].id });

  /** Olga's request makes a second plan, with items, risks and decisions named as the first one's are. */
  const requested = await need(olga, "requests.submit", {
    title: "Second",
    body: "Another plan.",
    workflowId: "program",
    vars: { plan: "second", maxAutoApproveItems: 0 },
    idempotencyKey: "shared",
  });
  await waiting(requested.runId);
  const plans = [];
  for (const { id: planId, key } of (await must("plans.list", {})).plans) {
    const { items } = await must("items.list", { planId });
    const { decisions } = await must("decisions.list", { planId });
    const { risks } = await must("risks.list", { planId });
    const { dependencies } = await must("dependencies.list", { planId });
    plans.push({ planId, key, items, decisions, risks, dependencies });
  }
  plans.sort((a, b) => (a.key < b.key ? -1 : 1));
  const [demo, second] = plans;
  // Named by its id this time, not its key.
  who["second planner"] = await issue("second planner", "planner", ...client("--plan-scope", second.planId));

  /** The same key from three callers is three admissions. */
  const admissions = {};
  for (const someone of [alice, bob, owner]) {
    const admitted = await need(someone, "runs.admit", { workflowId: "side", vars: {}, idempotencyKey: "shared" });
    await waiting(admitted.runId);
    admissions[someone.name] = admitted;
  }
  /** A run that went on from its gate, and the receipt of that. */
  const goOn = async (someone, method, more, slug) => {
    const run = await begin(someone, "side", slug);
    const command = {
      runId: run.runId,
      expectedBoundary: run.boundary,
      decision: { requestId: run.requestId, optionId: "approve" },
    };
    for (const stranger of everyone())
      if (stranger !== someone)
        await ask(stranger, method, {
          ...more,
          command: { ...command, expectedBoundary: "none" },
          retry: { idempotencyKey: "shared" },
        });
    const { continuationId } = (await need(someone, method, { ...more, command, retry: { idempotencyKey: "shared" } }))
      .result;
    // It is noted in the run's log after the run has ended.
    await until("continuations.get", { continuationId }, ({ state }) => state === "settled");
    await settle(run.runId);
    return { ...run, command, continuationId };
  };
  const continued = await goOn(alice, "runs.continue", {}, "continued");
  const operated = await goOn(bob, "operator.continueRun", { target }, "operated");

  /** What the flags add: notes, views and threads of two owners, and agents that wrote to each other. */
  const flagged = {};
  if (answered.has("memory.add"))
    for (const someone of [owner, who["second owner"]]) {
      const note = { kind: "preference", text: `Short answers, says ${someone.name}.`, owner: "user" };
      (flagged.notes ??= []).push((await need(someone, "memory.add", note)).entry.id);
    }
  if (answered.has("memory.add"))
    flagged.notes.push((await need(owner, "memory.add", { kind: "convention", text: "Tabs." })).entry.id);
  if (answered.has("ui.views.save"))
    for (const someone of [owner, who["second owner"]]) {
      const { view } = await need(someone, "ui.views.save", { spec: UI_EXAMPLE_SPEC });
      await need(someone, "ui.views.activate", { viewId: view.id, revision: 1 });
      const comment = { viewId: view.id, revision: 1, text: "Wider, please." };
      const { feedback } = await need(someone, "ui.feedback.add", comment);
      (flagged.views ??= []).push({ viewId: view.id, feedbackId: feedback.id });
    }
  if (answered.has("coordinator.threads.open"))
    for (const someone of [owner, who["second owner"]]) {
      const { thread } = await need(someone, "coordinator.threads.open", { title: `Of ${someone.name}` });
      (flagged.threads ??= []).push(thread.id);
    }
  if (answered.has("peers.messages.list")) flagged.peers = await talk();

  /** The run of `peers`, as somebody whose runs may have peers, up to its end but for one gate. */
  async function talk() {
    const { runId } = await need(who.collaborator, "runs.admit", { workflowId: "peers", vars: {} });
    await until("peers.participants.list", { runId }, ({ participants }) =>
      participants.some(({ label, presence }) => label === "answers" && presence === "listening"),
    );
    // The other agent still works: the run itself does not wait yet.
    const asked = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    const requestId = asked.result.inputs[0].id;
    await need(who.collaborator, "inputs.answer", { requestId, optionId: "yes" });
    const { result } = await until("peers.messages.list", { runId }, ({ messages }) => messages.length === 3);
    // Who asked is gone, and who answers works for some seconds more: the last message is still to be read.
    await until("peers.participants.list", { runId }, ({ participants }) =>
      participants.some(({ label, state }) => label === "asks" && state === "closed"),
    );
    const [{ messageId: late }] = (await must("peers.messages.list", { runId, state: "pending" })).messages;
    for (const asking of everyone()) await ask(asking, "peers.messages.cancel", { runId, messageId: late });
    await paused(runId);
    const { participants } = await must("peers.participants.list", { runId });
    return { runId, messageId: result.messages[0].messageId, participants };
  }

  // -------------------------------------------------------------- asking for it

  const all = [hers, his, done, family, narrows, mine, about, continued].map(({ runId }) => runId);
  all.push(family.childId, demoRun, items[0].runId, requested.runId, "run_none");
  // One of each kind: whose it is, a child's, one of a narrower scope's, the plan's, and one that is not there.
  const RUNS = [hers.runId, his.runId, family.childId, narrows.runId, demoRun, "run_none"];
  const demoArtifacts = (await must("artifacts.list", { runId: demoRun })).artifacts;
  const artifacts = [hers.artifactId, his.artifactId, demoArtifacts[0].id, "art_none"];
  const eachRun = (more = {}) => RUNS.map((runId) => ({ runId, ...more }));
  const eachPlan = (more = {}) =>
    [demo.key, demo.planId, second.key, second.planId, "none"].map((planId) => ({ planId, ...more }));
  const inWorkspace = (runId, more) => ({ kind: "workspace", runId, path: "README.md", ...more });
  const files = [
    ...artifacts.map((artifactId) => ({ kind: "artifact", artifactId })),
    ...RUNS.map((runId) => inWorkspace(runId)),
    inWorkspace(hers.runId, { stepRunId: his.stepRunId }),
    inWorkspace(hers.runId, { path: "auth/credentials.json" }),
    { kind: "media", runId: hers.runId, mediaId: "none" },
    { kind: "media", runId: his.runId, mediaId: "none" },
  ];
  const readme = createHash("sha256")
    .update(readFileSync(join(workspace, "README.md")))
    .digest("hex");
  const operations = [...Object.values(admissions).map(({ operationId }) => operationId), `retry_${UNKNOWN}`];
  const continuations = [continued.continuationId, operated.continuationId, `ct_${UNKNOWN}`];
  const scope = (principalId) => ({ workspaceId: identity.workspaceId, principalId });
  const pages = {
    runs: [{}, { runId: his.runId }, { workflowId: "side" }],
    graph: [{ workflowId: "side" }, { workflowId: "compare" }, { workflowId: "none" }],
    workflows: [{}, { workflowId: "side" }, { workflowId: "compare" }],
    requests: [{}, { runId: demoRun }, { requestId: requested.requestId }],
    items: [{}, { runId: demoRun }],
    choices: [{}],
    agents: [{}],
    plans: [{}],
    planItems: [{ planId: demo.key }],
    schedule: [{ planId: demo.key }],
  };
  // The coordinator's flag answers those four, and takes the questions of every run at once.
  if (answered.has("coordinator.threads.list"))
    Object.assign(pages, {
      inputs: [{}],
      plans: [{}, { planId: demo.key }, { planId: second.planId }, { planId: "none" }],
      planItems: eachPlan(),
      schedule: [
        ...eachPlan(),
        { planId: demo.planId, itemId: demo.items[0].id },
        { planId: second.planId, itemId: second.items[0].id },
        { planId: demo.planId, itemId: second.items[0].id },
      ],
    });
  for (const collection of ["steps", "children", "events", "inputs", "artifacts", "provenance"])
    pages[collection] = [
      ...(pages[collection] ?? []),
      ...[hers.runId, his.runId, family.childId, demoRun, "run_none"].map((runId) => ({ runId })),
      { runId: hers.runId, stepRunId: his.stepRunId },
    ];

  /** What changes nothing, whoever asks. */
  const reads = {
    hello: [HELLO],
    "runs.list": [
      { roots: true },
      { operations: true, limit: 4, offset: 1 },
      { runIds: all },
      { parentRunId: family.runId },
      { requestId: requested.requestId },
      { workItemId: items[0].id },
      { workflowId: "side", status: ["waiting"], dryRuns: "include" },
    ],
    "runs.get": [...eachRun(), { runId: hers.runId, operations: true }],
    "runs.events": [
      ...eachRun({ limit: 3 }),
      { runId: hers.runId },
      { runId: demoRun, types: ["artifact.recorded", "human.requested"] },
      { runId: hers.runId, stepRunId: his.stepRunId },
      { runId: his.runId, stepRunId: hers.stepRunId },
    ],
    "runs.recovery": eachRun(),
    "runs.dryRunReport": eachRun(),
    "runs.liveSession": [
      ...[hers, his].map(({ runId, stepRunId }) => ({ runId, stepRunId })),
      { runId: hers.runId, stepRunId: his.stepRunId },
      { runId: "run_none", stepRunId: his.stepRunId },
    ],
    "inputs.list": [
      {},
      ...[hers.runId, his.runId, family.childId, "run_none"].map((runId) => ({ runId })),
      { revisionRunIds: [hers.runId, his.runId, "run_none"] },
      { runId: hers.runId, revisionRunIds: [his.runId] },
    ],
    "inputs.revisionPending": [hers, his, { runId: "run_none" }].map(({ runId }) => ({
      target: { runId, revisionId: "revision_1", destinationId: "write", attemptId: "attempt_1" },
    })),
    "claims.list": [
      {},
      { runId: demoRun },
      { runId: hers.runId },
      { workItemId: items[0].id },
      { runId: hers.runId, workItemId: items[0].id },
    ],
    "artifacts.list": [
      {},
      { limit: 2, offset: 1 },
      { name: "note" },
      { producedByStepRunId: his.input.stepRunId },
      ...eachRun(),
      { runId: hers.runId, name: "nothing" },
    ],
    "artifacts.get": [
      ...artifacts.map((artifactId) => ({ artifactId })),
      ...[hers, his, done, { runId: demoRun }, { runId: "run_none" }].map(({ runId }) => ({ runId, name: "note" })),
      { runId: hers.runId, name: "note", version: 1 },
      { runId: his.runId, name: "note", version: 9 },
      { runId: hers.runId, artifactId: his.artifactId },
    ],
    "files.stat": [
      ...files.map((ref) => ({ ref })),
      // Nobody hears that a file is still the same who may not read it.
      ...files.map((ref) => ({ ref, knownHash: ref.kind === "workspace" ? readme : demoArtifacts[0].contentHash })),
    ],
    // Whoever may read another file than the demo's first is told that it is another version.
    "files.read": files.map((ref) => ({
      ref,
      contentHash: ref.kind === "workspace" ? readme : demoArtifacts[0].contentHash,
      offset: 0,
      length: 8,
    })),
    "files.list": [
      ...eachRun(),
      ...eachRun({ limit: 1 }),
      { runId: hers.runId, stepRunId: hers.stepRunId },
      { runId: hers.runId, stepRunId: his.stepRunId },
      { runId: his.runId, stepRunId: hers.stepRunId },
      { runId: hers.runId, cursor: "bm9uZQ" },
    ],
    "workflows.list": [{}],
    "workflows.get": ["side", "compare", "family", "family::one::child", "ai-sdlc", "none"].map((id) => ({ id })),
    "workflows.validateInputs": ["side", "compare", "none"].map((workflowId) => ({ workflowId, vars: {} })),
    // Whoever sees some runs only searches one of them, by its name.
    search: [
      { query: "login-api", kinds: ["artifact"] },
      { query: "the hers one" },
      ...[demoRun, hers.runId, his.runId, "run_none"].map((runId) => ({ query: "the", runId })),
      { query: "the", runId: hers.runId, kinds: ["artifact"] },
    ],

    "plans.list": [{}],
    "plan.get": eachPlan(),
    "items.list": [...eachPlan(), { planId: demo.planId, requestId: requested.requestId }],
    "schedule.get": eachPlan(),
    "schedule.explain": [
      { planId: demo.planId, workItemId: demo.items[0].id },
      { planId: second.planId, workItemId: second.items[0].id },
      { planId: demo.planId, workItemId: second.items[0].id },
      { planId: second.planId, workItemId: demo.items[0].id },
      { planId: demo.key, workItemId: demo.items[0].slug },
    ],
    "dependencies.list": [...eachPlan(), { planId: demo.key, workItemId: second.items[0].id }],
    "risks.list": [...eachPlan(), { planId: demo.key, workItemId: second.items[0].id }],
    "decisions.list": eachPlan(),
    "journal.list": eachPlan(),
    "requests.admission": [requested.admissionId, `admission_${UNKNOWN}`].map((admissionId) => ({ admissionId })),
    "requests.admissions": [{}],

    "admissions.get": [
      ...operations.map((operationId) => ({ operationId })),
      { operationId: admissions.alice.operationId, expectedScope: scope("alice") },
      { operationId: admissions.alice.operationId, expectedScope: scope("bob") },
    ],
    "admissions.find": [
      { idempotencyKey: "shared" },
      { idempotencyKey: "never" },
      { idempotencyKey: "shared", expectedScope: scope("alice") },
    ],
    "continuations.get": continuations.map((continuationId) => ({ continuationId })),

    "operator.discover": [{}],
    "operator.page": [
      ...Object.entries(pages).flatMap(([collection, list]) =>
        list.map((more) => ({ target, collection, limit: 100, ...more })),
      ),
      { target: elsewhere, collection: "runs" },
    ],
    "operator.config": [{ target }, { target: elsewhere }],
    "operator.preflight": [
      ...["side", "compare", "none"].map((workflowId) => ({ target, purpose: "workflow", workflowId, vars: {} })),
      { target: elsewhere, purpose: "workflow", workflowId: "side" },
    ],
    "operator.artifact": [
      { target, runId: hers.runId, artifactId: hers.artifactId },
      { target, runId: his.runId, artifactId: his.artifactId },
      { target, runId: hers.runId, artifactId: his.artifactId },
      { target, runId: his.runId, artifactId: hers.artifactId },
      { target, runId: hers.runId, artifactId: "art_none" },
      { target: elsewhere, runId: hers.runId, artifactId: hers.artifactId },
    ],
    "operator.admission": [
      ...operations.map((operationId) => ({ target, operationId })),
      { target: elsewhere, operationId: operations[0] },
    ],
    "operator.continuation": continuations.map((continuationId) => ({ target, continuationId })),
    "operator.liveSession": [hers, his, { runId: "run_none", stepRunId: "step_none" }].map(({ runId, stepRunId }) => ({
      target,
      runId,
      stepRunId,
    })),

    // Names no run, and sums those of whoever asks: the groups show whose they are.
    "usage.summary": [{}, { by: "workflow" }, { by: "agent" }, { to: "2020-01-01T00:00:00Z" }],

    "agents.list": [{}],
    "secrets.list": [{}],
    "secrets.check": [{ id: "none" }],
    "judge.status": [{}],
    "remotes.list": [{}],
    "remotes.binding": [{ id: "none" }],
    "remotes.tailnetBinding": [{ id: "none" }],
    "config.get": [{ flatSchema: false }],
    "templates.get": [{}],
    "templates.history": [{ target, key: "none" }],
    "templates.preview": [
      {
        target,
        expectedCatalogRevision: "none",
        expectedConfigGeneration: "none",
        id: "none",
        fixtures: { values: {}, artifacts: {} },
      },
    ],
    "workflowDrafts.get": ["side", "none"].map((workflowId) => ({ workflowId })),
    "workflowDrafts.listNew": [{}],

    // Only a socket has subscriptions: over HTTP both are refused, whatever they name.
    subscribe: [{}, { runId: hers.runId }],
    unsubscribe: [{ subscriptionId: "sub-1" }],

    "memory.list": [{}],
    "memory.get": [...(flagged.notes ?? []), "mem_none"].map((id) => ({ id })),
    "memory.history": [...(flagged.notes ?? []), "mem_none"].map((id) => ({ id })),
    "memory.digest": [{}],
    "ui.catalog": [{}],
    "ui.views.validate": [{ spec: UI_EXAMPLE_SPEC }],
    "ui.views.list": [{}],
    "ui.views.get": eachView(),
    "ui.feedback.list": eachView(),
    "ui.data.query": eachView({ revision: 1 }),
    "coordinator.threads.list": [{}],
    "coordinator.threads.get": eachThread(),
    "coordinator.tools.list": eachThread(),
    "coordinator.actions.list": [{}, ...eachThread()],
    "coordinator.mandates.list": [{}, ...eachThread()],
    "coordinator.daemons.list": [{}],
    "peers.participants.list": peerRuns(),
    "peers.messages.list": [...peerRuns(), ...peerRuns({ state: "pending" })],
    "peers.messages.get": [...peerRuns(messageOf()), { runId: hers.runId, ...messageOf() }],
    "peers.inbox": peerRuns(),
    "peers.bridge.participants": peerRuns({ group: "builders" }),
    "peers.bridge.counterparts": peerRuns({ group: "builders" }),
    "triggers.list": [{}],
    "triggers.get": [{ bindingId: "none" }],
    "intake.list": [{ bindingId: "none" }],
    "intake.get": [{ bindingId: "none", eventId: "none" }],
    "hooks.list": [{}],
    "hooks.get": [{ hookRef: "daemon/none" }],
    "hooks.deliveries.list": [{ runId: hers.runId }, { runId: "run_none" }],
    "dashboard.session": [{}],
    "dashboard.overview": [{}],
    "dashboard.runs": [{}, { limit: 2 }],
    "dashboard.run": eachRun(),
    "dashboard.attention": [{}],
    "dashboard.agents": [{}],
    "dashboard.fleet": [{}],
    "dashboard.files": eachRun(),
    "dashboard.status": [{}],
    "dashboard.sessions.list": [{}],
    "dashboard.signin.pending": [{}],
  };
  function eachView(more = {}) {
    const ids = [...(flagged.views ?? []).map(({ viewId }) => viewId), `view_${ZERO}`];
    return ids.map((viewId) => ({ viewId, ...more }));
  }
  function eachThread(more = {}) {
    return [...(flagged.threads ?? []), `thr_${ZERO}`].map((threadId) => ({ threadId, ...more }));
  }
  function peerRuns(more = {}) {
    return [flagged.peers?.runId ?? "run_none", his.runId, "run_none"].map((runId) => ({ runId, ...more }));
  }
  function messageOf() {
    return { messageId: flagged.peers?.messageId ?? `msg_${ZERO}` };
  }

  const read = async (someone, chosen = Object.keys(reads)) => {
    for (const method of chosen)
      if (answered.has(method)) for (const params of reads[method]) await ask(someone, method, params);
  };
  // The second owner may do all that the first may: only what is a person's own can be different.
  const personal = Object.keys(reads).filter((name) =>
    /admission|continuation|Drafts|^(memory|ui|coordinator)\./.test(name),
  );
  for (const someone of everyone()) await read(someone, someone.name === "second owner" ? personal : undefined);

  // A page's cursor is its reader's own: another who sends it starts again, or sees its own rows after it.
  const page = { target, collection: "events", runId: hers.runId, limit: 1 };
  const first = await need(alice, "operator.page", page);
  const listed = await need(alice, "runs.list", { limit: 1 });
  for (const someone of everyone()) {
    await ask(someone, "operator.page", { ...page, cursor: first.nextCursor });
    for (let cursor = listed.nextCursor; cursor !== undefined;)
      cursor = (await ask(someone, "runs.list", { limit: 6, cursor })).result?.nextCursor;
  }

  // ------------------------------------------------------------ changing it

  /** Rows of `writes` that an allowed caller can carry out end the run they name. */
  const over = async (answer, runId) => {
    if (answer.ok) await settle(runId);
  };
  const again = (idempotencyKey) => ({ retry: { idempotencyKey } });
  const answerTo = ({ runId, requestId, input }, more = {}) => ({
    target,
    decision: {
      lifetime: "durable",
      runId,
      stepRunId: input.stepRunId,
      requestId,
      optionId: "approve",
      resume: false,
      ...more,
    },
  });
  /** A template edit against nothing. A template is the configuration's: nobody's own. */
  const noTemplate = {
    target,
    expectedCatalogRevision: "none",
    expectedConfigGeneration: "none",
    key: "none",
    expectedSourceRevision: "none",
  };
  const candidate = { ...noTemplate, draftSequence: 1, text: "Text." };
  const revised = ({ runId, stepRunId, requestId }) => ({
    command: {
      target: { runId, stepRunId, requestId, destinationId: "write", expectedRevision: "revision_1" },
      payload: { kind: "text", text: "Better." },
      actionId: "revise",
    },
    ...again("revise"),
  });
  const mirror = {
    group: "builders",
    as: { scopeId: "scope_none", participantId: `ppt_${ZERO}`, generation: 1 },
  };

  /** What only a wrong id, a stale revision or the wrong state keeps from changing something. */
  const vain = {
    "inputs.answer": [
      // Every pair of an open question and a run that is not its own.
      ...[hers, his, family, narrows].flatMap(({ requestId }, index) =>
        [hers.runId, his.runId, narrows.runId, "run_none"]
          .filter((_, other) => other !== [0, 1, 9, 2][index])
          .map((runId) => ({ requestId, runId, optionId: "approve" })),
      ),
      ...[hers, his].map(({ requestId }) => ({ requestId, optionId: "nonsense" })),
      ...[hers, his].map(({ requestId }) => ({ requestId, optionId: "approve", always: { decision: "allow" } })),
      { requestId: "hi_none", optionId: "approve" },
      { requestId: done.requestId, optionId: "approve" },
      { requestId: done.requestId, runId: done.runId, optionId: "approve" },
      {
        requestId: hers.requestId,
        optionId: "approve",
        live: {
          instanceId: target.instanceId,
          sessionId: "none",
          turnId: "none",
          invocationId: "none",
          runId: hers.runId,
          stepRunId: hers.input.stepRunId,
          requestId: hers.requestId,
        },
      },
    ],
    "inputs.revise": [hers, his, { runId: "run_none", stepRunId: "step_none", requestId: "hi_none" }].map(revised),
    "inputs.replaceRevision": [hers, his].map(({ runId }) => ({
      command: {
        target: { runId, revisionId: "revision_1", destinationId: "write", attemptId: "attempt_1" },
        expectedRevision: "revision_1",
        payload: { kind: "text", text: "Better." },
      },
      ...again("replace"),
    })),
    "runs.reviewEffect": [
      ...[hers, his].map(({ runId, stepRunId }) => ({ runId, stepRunId, decision: "abandon" })),
      { runId: hers.runId, stepRunId: his.stepRunId, decision: "abandon" },
      { runId: "run_none", stepRunId: his.stepRunId, decision: "abandon" },
    ],
    "runs.restoreFiles": [
      ...[hers, his].map(({ runId, stepRunId }) => ({ runId, stepRunId })),
      { runId: hers.runId, stepRunId: his.stepRunId },
      { runId: "run_none", stepRunId: his.stepRunId },
    ],
    "runs.controlSession": [
      ...[hers, his].map(({ runId, stepRunId }) => ({ runId, stepRunId })),
      { runId: hers.runId, stepRunId: his.stepRunId },
      { runId: "run_none", stepRunId: "step_none" },
    ].map((step) => ({ ...step, sessionId: "none", control: { kind: "steer", text: "Say less." } })),
    "runs.recover": [
      ...[done, his, { runId: demoRun }, { runId: "run_none" }].map(({ runId }) => ({ runId, checkpoint: "none" })),
      { runId: done.runId, checkpoint: "write" },
      { runId: done.runId, checkpoint: "none", idempotencyKey: "recover", expectedScope: scope("alice") },
    ],
    "runs.resume": [family, done, { runId: "run_none" }].map(({ runId }) => ({ runId })),
    "runs.cancel": [{ runId: "run_none" }],
    "claims.release": [{ workItemId: "wi_none" }, { workItemId: second.items[0].id, force: true }],
    "runs.start": [{ workflowId: "none" }],
    "runs.admit": [
      { workflowId: "none", idempotencyKey: "none" },
      { workflowId: "side", expectedScope: scope("alice"), workflowVersion: "none" },
      { workflowId: "compare", expectedScope: scope("somebody") },
    ],
    "admissions.fence": [
      { idempotencyKey: "fenced", workflowId: "side", expectedScope: scope("somebody") },
      { idempotencyKey: "shared", workflowId: "side", expectedScope: scope("alice") },
      { idempotencyKey: "fenced", workflowId: "none", expectedScope: scope("alice") },
    ],
    "admissions.reconcile": operations.map((operationId) => ({ operationId })),
    "continuations.reconcile": continuations.map((continuationId) => ({ continuationId })),
    "runs.continue": [hers, his, { runId: "run_none" }].map(({ runId }) => ({
      command: { runId, expectedBoundary: "none" },
      ...again("vain"),
    })),
    "requests.reconcile": [{ admissionId: requested.admissionId }, { admissionId: `admission_${UNKNOWN}` }],
    "requests.submit": [{ title: "None", body: "None.", workflowId: "none", idempotencyKey: "none" }],
    "decisions.decide": crossed("decisions", (decision) => ({ key: decision.id, option: decision.options[0].key })),
    "decisions.reopen": crossed("decisions", ({ id }) => ({ key: id })),
    "dependencies.waive": crossed("dependencies", ({ id }) => ({ dependencyId: id })),
    "risks.update": crossed("risks", ({ id }) => ({ key: id, status: "accepted" })),

    "operator.submitRequest": [
      {
        target,
        command: {
          title: "None",
          body: "None.",
          workflowId: "side",
          workflowVersion: "1",
          expectedWorkflowRevision: "none",
          expectedConfigGeneration: "none",
        },
        ...again("none"),
      },
    ],
    "operator.admitRun": ["side", "compare"].map((workflowId) => ({
      target,
      command: {
        workflowId,
        workflowVersion: "1",
        expectedWorkflowRevision: "none",
        expectedConfigGeneration: "none",
        vars: {},
      },
      ...again("none"),
    })),
    "operator.reconcileAdmission": operations.map((operationId) => ({ target, operationId })),
    "operator.reconcileContinuation": continuations.map((continuationId) => ({ target, continuationId })),
    "operator.continueRun": [hers, his].map(({ runId }) => ({
      target,
      command: { runId, expectedBoundary: "none" },
      ...again("vain"),
    })),
    "operator.cancel": [
      { target, runId: "run_none" },
      { target: elsewhere, runId: hers.runId },
      { target, runId: "run_none", ...again("vain") },
    ],
    "operator.answer": [
      { ...answerTo(hers), target: elsewhere },
      answerTo(hers, { requestId: his.requestId }),
      answerTo(his, { runId: hers.runId }),
      answerTo(his, { presentationRevision: hers.input.presentationRevision }),
      { ...answerTo(his, { requestId: hers.requestId }), ...again("vain") },
    ],
    "operator.commandStatus": ["answer", "cancel"].map((command) => ({ target, command, idempotencyKey: "vain" })),
    "operator.revise": [hers, his].map((run) => ({ target, ...revised(run) })),
    "operator.controlSession": [
      ...[hers, his].map(({ runId, stepRunId }) => ({ runId, stepRunId })),
      { runId: "run_none", stepRunId: "step_none" },
    ].map((step) => ({ target, ...step, sessionId: "none", text: "Say less." })),

    "agents.ping": [{ agentId: "none" }],
    "remotes.enroll": [{ id: "none" }],
    "config.set": [{ document: "config", expectedRevision: "none", patch: [], validateOnly: true }],
    "config.apply": [{ expectedRevision: "none", expectedGeneration: "none", validateOnly: true }],
    "permissions.saveJudgedRule": [{ agentId: "none", match: { kind: "read" }, criterion: "Only code." }],
    maintenance: [{ action: "resume", token: "none" }],
    "maintenance.runtime": [{ action: "resume", token: "none", target: { ...elsewhere, processId: 1 } }],
    "templates.validate": [candidate],
    "templates.variant": [{ ...noTemplate, pack: "none" }],
    "templates.create": [{ ...noTemplate, key: undefined, expectedSourceRevision: undefined, id: "new", name: "New" }],
    "templates.save": [{ candidate, candidateRevision: "none" }],
    "templates.delete": [{ ...noTemplate, validateOnly: true }],
    "templates.rename": [{ ...noTemplate, newId: "new", validateOnly: true }],
    "templates.publish": [
      { target, expectedCatalogRevision: "none", expectedConfigRevision: "none", expectedConfigGeneration: "none" },
    ],
    "workflowDrafts.apply": [
      { workflowId: "side", expectedRevision: 9, ops: [{ op: "setStart", graph: [], id: "ask" }] },
    ],
    "workflowDrafts.undo": [{ workflowId: "side", expectedRevision: 9 }],
    "workflowDrafts.redo": [{ workflowId: "side", expectedRevision: 9 }],
    "workflowDrafts.review": [{ workflowId: "side", expectedRevision: 9 }],
    "workflowDrafts.publish": [{ workflowId: "side", expectedRevision: 9, reviewToken: "none" }],
    "workflowDrafts.dryRun": ["side", "compare", "none"].map((workflowId) => ({ workflowId, expectedRevision: 9 })),
    "workflowDrafts.discard": [{ workflowId: "none", expectedRevision: 0 }],
    "workflowDrafts.deleteWorkflow": [{ workflowId: "side", validateOnly: true }],
    "workflowDrafts.renameWorkflow": [{ workflowId: "side", newId: "aside", validateOnly: true }],
    "workflowDrafts.create": [{ workflowId: "side", name: "Again" }],

    "memory.accept": [{ id: "mem_none" }],
    "memory.reject": [{ id: "mem_none" }],
    "memory.undo": [{ id: "mem_none" }],
    "memory.declinePin": [{ id: "mem_none" }],
    "ui.views.activate": eachView({ revision: 9 }),
    "ui.feedback.add": eachView({ revision: 9, text: "Where?" }),
    // What to a stranger's thread is a message would, to one's own, start its agent.
    "coordinator.send": [{ threadId: `thr_${ZERO}`, text: "Hello." }],
    "coordinator.cancelTurn": eachThread({ turnId: "none" }),
    "coordinator.actions.decide": eachThread({ actionId: "none", decision: "deny" }),
    "coordinator.mandates.revoke": eachThread({ mandateId: "none" }),
    "coordinator.watches.cancel": eachThread({ watchId: "none" }),
    "peers.steer": peerRuns({ stepRunId: "step_none", text: "Say less." }),
    "peers.join": peerRuns({ groups: ["builders"] }),
    "peers.send": peerRuns({ to: [`ppt_${ZERO}`], body: "Hello." }),
    "peers.ack": peerRuns({ messageIds: [messageOf().messageId] }),
    "peers.bridge.mirror": peerRuns({
      group: "builders",
      of: { participantId: `ppt_${ZERO}`, label: "far", can: [] },
      fromWorkspaceId: identity.workspaceId,
    }),
    "peers.bridge.closeMirror": peerRuns({ group: "builders", mirror: mirror.as }),
    "peers.bridge.claim": peerRuns({ ...mirror, maxMessages: 1, maxBytes: 1024 }),
    "peers.bridge.confirm": peerRuns({ ...mirror, claimId: `pcl_${ZERO}` }),
    "peers.bridge.release": peerRuns({ ...mirror, claimId: `pcl_${ZERO}`, mayHaveReached: false }),
    "peers.bridge.send": peerRuns({ ...mirror, input: { to: [`ppt_${ZERO}`], body: "Hello.", idempotencyKey: "x" } }),
    "triggers.setEnabled": [{ bindingId: "none", revision: 1, enabled: false }],
    "triggers.settleEffect": [{ bindingId: "none", effectId: "push-none", reason: "effect-uncertain" }],
    "hooks.trust": [{ hookRef: "daemon/none" }],
    "hooks.revoke": [{ hookRef: "daemon/none" }],
    "hooks.test": [{ hookRef: "daemon/none" }],
    "hooks.deliveries.retry": [{ deliveryId: "none" }],
  };
  /** One plan with what belongs to the other, both ways, and a plan that is not there. */
  function crossed(kind, named) {
    const [here, there] = [named(demo[kind][0]), named(second[kind][0])];
    return [
      { planId: demo.key, ...there },
      { planId: second.key, ...here },
      { planId: "none", ...here },
    ];
  }

  /** What changes something for whoever may: strangers first, then those who may, until it is done. */
  const writes = {
    "runs.cancel": async () => {
      for (const someone of [alice, bob, owner]) {
        const { runId } = await begin(someone, "side", "cancelled");
        for (const asking of everyone())
          await over(await ask(asking, "runs.cancel", { runId, reason: `Says ${asking.name}.` }), runId);
      }
    },
    "operator.cancel": async () => {
      for (const [someone, retry] of [
        [alice, {}],
        [bob, again("cancel")],
      ]) {
        const { runId } = await begin(someone, "side", "cancelled");
        for (const asking of everyone())
          await over(await ask(asking, "operator.cancel", { target, runId, ...retry }), runId);
      }
    },
    "inputs.answer": async () => {
      // One's own, a child's question by the name of its parent, and one that only those see who see all.
      for (const [someone, workflowId, more] of [
        [alice, "side", () => ({})],
        [bob, "family", ({ runId }) => ({ runId })],
        [narrow, "side", ({ childId }) => ({ runId: childId })],
        [owner, "compare", () => ({})],
      ]) {
        const run = await begin(someone, workflowId, "answered");
        for (const asking of everyone())
          await over(
            await ask(asking, "inputs.answer", { requestId: run.requestId, optionId: "approve", ...more(run) }),
            run.runId,
          );
      }
    },
    "operator.answer": async () => {
      for (const [someone, retry] of [
        [alice, {}],
        [bob, again("answer")],
      ]) {
        const run = await begin(someone, "side", "answered");
        const { presentationRevision } = run.input;
        for (const asking of everyone())
          await ask(asking, "operator.answer", { ...answerTo(run, { presentationRevision }), ...retry });
        // The answer is recorded, and the run waits for somebody who may to take it further.
        for (const asking of everyone()) await over(await ask(asking, "runs.resume", { runId: run.runId }), run.runId);
      }
    },
    "operator.commandStatus": async () => {
      for (const asking of everyone())
        for (const command of ["answer", "cancel"])
          await ask(asking, "operator.commandStatus", { target, command, idempotencyKey: command });
    },
    // Only a failed run has something to recover, and only for who started it, whatever others may do to it.
    "runs.recover": async () => {
      const { runId: failed } = await need(alice, "runs.start", { workflowId: "broken", vars: {} });
      await settle(failed);
      for (const asking of everyone()) {
        const params = { runId: failed, checkpoint: "names", idempotencyKey: "recovered" };
        const answer = await ask(asking, "runs.recover", params);
        if (!answer.ok) continue;
        const { runId } = answer.result;
        await settle(runId);
        for (const other of [bob, alice, who.everyones]) await ask(other, "runs.get", { runId });
      }
    },
    "claims.release": async () => {
      for (const { id: workItemId } of demo.items)
        for (const asking of everyone())
          if (asking.name !== "demo's own" || workItemId !== demo.items[0].id)
            await ask(asking, "claims.release", { workItemId });
    },
    "decisions.decide": () =>
      eachOf("decisions", async (asking, planId, { key, options }) => {
        await ask(asking, "decisions.decide", { planId, key, option: options[0].key });
        await ask(asking, "decisions.reopen", { planId, key });
      }),
    "dependencies.waive": () =>
      eachOf("dependencies", (asking, planId, { id }) =>
        ask(asking, "dependencies.waive", { planId, dependencyId: id, rationale: `Says ${asking.name}.` }),
      ),
    "risks.update": () =>
      eachOf("risks", (asking, planId, { key }) => ask(asking, "risks.update", { planId, key, status: "mitigating" })),
    "runs.start": async () => {
      // A run about a plan's request or item is for who holds the plan, whatever runs they may start.
      for (const asking of everyone()) {
        const more = asking === olga ? { requestId: requested.requestId } : { workItemId: items[1].id };
        const answer = await ask(asking, "runs.start", { workflowId: "side", ...more });
        if (answer.ok) await waiting(answer.result.runId);
      }
      for (const asking of [bob, alice, planner, who.everyones]) {
        const answer = await ask(asking, "runs.start", { workflowId: "side", requestId: requested.requestId });
        if (answer.ok) await waiting(answer.result.runId);
      }
    },
    "runs.admit": async () => {
      const admitted = [];
      for (const asking of everyone()) {
        const answer = await ask(asking, "runs.admit", { workflowId: "side", vars: {}, idempotencyKey: "own" });
        if (!answer.ok) continue;
        await waiting(answer.result.runId);
        admitted.push(answer.result.operationId);
      }
      for (const asking of others)
        for (const operationId of admitted) await ask(asking, "admissions.get", { operationId });
    },
    "requests.submit": async () => {
      const command = { title: "A request", body: "Its body.", workflowId: "side", vars: {} };
      const submitted = [];
      for (const asking of everyone()) {
        const answer = await ask(asking, "requests.submit", { ...command, idempotencyKey: "own" });
        if (!answer.ok) continue;
        await waiting(answer.result.runId);
        submitted.push(answer.result.admissionId);
      }
      for (const asking of everyone())
        for (const admissionId of submitted)
          for (const method of ["requests.admission", "requests.reconcile"]) await ask(asking, method, { admissionId });
    },
    "operator.admitRun": () => byOperator("operator.admitRun", "workflow", {}),
    "operator.submitRequest": () =>
      byOperator("operator.submitRequest", "request", { title: "A request", body: "Its body." }, "own request"),
    "workflowDrafts.open": async () => {
      // A draft is its author's. Another who may write the configuration reads it, and cannot change it.
      const workflowId = "side";
      const asks = [owner, who["second owner"]];
      const ops = [{ op: "updateNode", graph: [], id: "ask", set: { question: "Really?" } }];
      for (const someone of [who["second owner"], olga, owner])
        await ask(someone, "workflowDrafts.open", { workflowId });
      for (const asking of asks) await ask(asking, "workflowDrafts.apply", { workflowId, expectedRevision: 0, ops });
      for (const method of ["get", "undo", "redo", "review", "dryRun", "discard", "get"])
        for (const asking of asks) {
          const drafted = await daemon.call("workflowDrafts.get", { workflowId }, { quiet: true });
          const expectedRevision = drafted.result?.draft?.revision ?? 0;
          const params = { workflowId, ...(method !== "get" && { expectedRevision }) };
          await ask(asking, `workflowDrafts.${method}`, params);
        }
    },
    "memory.add": async () => {
      for (const id of flagged.notes)
        for (const asking of everyone()) {
          await ask(asking, "memory.pin", { id, reason: "It matters." });
          await ask(asking, "memory.unpin", { id });
          const more = { kind: "preference", text: `Long answers, says ${asking.name}.`, owner: "user" };
          if (id !== flagged.notes[2]) await ask(asking, "memory.supersede", { id, ...more });
          await ask(asking, "memory.forget", { id });
        }
      for (const asking of everyone())
        await ask(asking, "memory.add", { kind: "convention", text: `Spaces, says ${asking.name}.` });
      // By now each note is superseded or forgotten, by whoever may.
      for (const asking of everyone())
        await read(asking, ["memory.list", "memory.digest", "memory.get", "memory.history"]);
    },
    "ui.views.save": async () => {
      for (const { viewId, feedbackId } of flagged.views)
        for (const asking of everyone()) {
          const spec = { ...UI_EXAMPLE_SPEC, title: `Of ${asking.name}` };
          await ask(asking, "ui.views.save", { viewId, expectedRevision: 1, spec });
          await ask(asking, "ui.views.pin", { viewId });
          await ask(asking, "ui.views.unpin", { viewId });
          await ask(asking, "ui.views.rename", { viewId, title: `Of ${asking.name}` });
          await ask(asking, "ui.feedback.resolve", { viewId, feedbackId });
        }
      for (const asking of everyone()) await read(asking, ["ui.views.list", "ui.views.get", "ui.data.query"]);
      for (const { viewId } of flagged.views)
        for (const asking of everyone()) await ask(asking, "ui.views.delete", { viewId });
    },
    "coordinator.threads.open": async () => {
      for (const threadId of flagged.threads)
        for (const asking of everyone()) await ask(asking, "coordinator.threads.close", { threadId });
      // To a thread that is closed no agent answers.
      for (const threadId of flagged.threads)
        for (const asking of everyone()) await ask(asking, "coordinator.send", { threadId, text: "Still there?" });
      for (const asking of everyone()) await read(asking, ["coordinator.threads.list", "coordinator.threads.get"]);
    },
    "peers.messages.cancel": async () => {
      const { runId, messageId } = flagged.peers;
      // This one was read long ago. Another was taken back while it could be, in `talk`.
      for (const named of [his.runId, runId])
        for (const asking of everyone()) await ask(asking, "peers.messages.cancel", { runId: named, messageId });
      await need(who.collaborator, "runs.resume", { runId });
      await settle(runId);
    },
  };
  /** The first of a kind in each plan, changed by everyone in turn. */
  async function eachOf(kind, change) {
    for (const plan of [demo, second]) for (const asking of everyone()) await change(asking, plan.key, plan[kind][0]);
  }
  /** What a check says to send, sent by each who is told it. */
  async function byOperator(method, purpose, more, key = "own run") {
    for (const asking of everyone()) {
      const about = purpose === "request" ? { request: more } : {};
      const checked = await ask(asking, "operator.preflight", {
        target,
        purpose,
        workflowId: "side",
        vars: {},
        ...about,
      });
      const { workflowId, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked.result ?? {
        workflowId: "side",
        workflowVersion: "1",
        expectedWorkflowRevision: "x",
        expectedConfigGeneration: "x",
      };
      const command = {
        workflowId,
        workflowVersion,
        expectedWorkflowRevision,
        expectedConfigGeneration,
        vars: {},
        ...more,
      };
      const answer = await ask(asking, method, { target, command, ...again(key) });
      if (answer.ok) await waiting(answer.result.result.runId);
    }
  }

  const known = new Set([...Object.keys(reads), ...Object.keys(vain), ...Object.keys(writes)]);
  for (const name of ["memory.pin", "memory.unpin", "memory.supersede", "memory.forget"]) known.add(name);
  for (const name of ["pin", "unpin", "rename", "delete"]) known.add(`ui.views.${name}`);
  known.add("ui.feedback.resolve").add("coordinator.threads.close");
  const forgotten = Object.keys(OPERATIONS).filter((name) => !known.has(name) && !Object.hasOwn(LEFT_OUT, name));
  if (forgotten.length > 0) throw new Error(`nobody is asked ${forgotten.join(", ")}: add a row, or say why not`);

  for (const [method, list] of Object.entries(vain))
    if (answered.has(method))
      for (const params of list) for (const asking of everyone()) await ask(asking, method, params);
  for (const [method, change] of Object.entries(writes)) if (answered.has(method)) await change();
  const unasked = [...answered].filter((name) => known.has(name) && !asked.has(name));
  if (unasked.length > 0) throw new Error(`their rows ask nobody: ${unasked.join(", ")}`);
  // What is not answered here must not be told apart by who asks, or only by what they were given.
  for (const method of Object.keys(OPERATIONS))
    if (!answered.has(method)) for (const asking of [alice, olga, owner]) await ask(asking, method, {});

  // What is left of it all, for each.
  for (const method of [
    "runs.list",
    "inputs.list",
    "claims.list",
    "artifacts.list",
    "plans.list",
    "requests.admissions",
  ])
    for (const asking of everyone()) await ask(asking, method, {});

  // ------------------------------------------------------------- over a socket

  /** A socket of somebody's, asked one thing after another. */
  const connect = async (someone) => {
    const token = someone.as.as ?? daemon.token;
    const socket = await daemon.socket(`a socket of ${someone.name}`, {
      headers: { authorization: `Bearer ${token}` },
    });
    let id = 0;
    const heard = (step) => socket.drain(`the socket of ${someone.name}: ${step}`);
    const say = async (method, params) => {
      const answer = await socket.request(++id, method, params);
      heard(`${method} ${JSON.stringify(params)}`);
      return answer;
    };
    const closed = async (step) => {
      await socket.wait((message) => message.closed !== undefined, 20_000);
      heard(step);
    };
    return { ...socket, name: someone.name, say, heard, closed };
  };
  /** Until a socket has everything of a run up to its end; what a stranger's socket must not have is with it. */
  const quiet = () => new Promise((resolve) => setTimeout(resolve, 300));

  const listening = [];
  for (const name of ["reader", "alice reads", "planner", "narrow", "bob", "alice", "watcher", "second owner"]) {
    const socket = await connect(who[name]);
    listening.push(socket);
    for (const [method, params] of [
      ["runs.get", { runId: hers.runId }],
      ["runs.get", { runId: "run_none" }],
      ["inputs.answer", { requestId: hers.requestId, runId: his.runId, optionId: "approve" }],
      ["runs.list", { limit: 2 }],
    ])
      await socket.say(method, params);
    await socket.say("subscribe", {});
    // Replayed only to who may read it. For the others it is a subscription to nothing.
    for (const runId of [hers.runId, his.runId, narrows.runId, "run_none"])
      await socket.say("subscribe", { runId, since: -1, methods: ["event.appended"] });
    // A subscription is its own connection's: another's, by its name, is none.
    if (listening.length > 1) await socket.say("unsubscribe", { subscriptionId: listening[0].own });
    const own = await socket.say("subscribe", { runId: his.runId });
    socket.own = own.result?.subscriptionId ?? "none";
  }
  // One thing happens after another, and each socket hears of what its principal may see.
  for (const [someone, workflowId] of [
    [alice, "side"],
    [bob, "family"],
    [narrow, "side"],
  ]) {
    const run = await begin(someone, workflowId, "heard");
    await need(someone, "inputs.answer", { requestId: run.requestId, optionId: "approve" });
    await settle(run.runId);
  }
  await need(owner, "risks.update", { planId: demo.key, key: demo.risks[0].key, status: "accepted" });
  await need(owner, "risks.update", { planId: second.key, key: second.risks[0].key, status: "accepted" });
  if (flagged.notes) await need(owner, "memory.add", { kind: "preference", text: "Mine alone.", owner: "user" });
  if (flagged.views) await need(who["second owner"], "ui.views.save", { spec: UI_EXAMPLE_SPEC });
  if (flagged.threads) await need(who["second owner"], "coordinator.threads.open", { title: "Heard" });
  await quiet();
  for (const socket of listening) socket.heard("what it was told");
  for (const socket of listening) {
    await socket.say("unsubscribe", { subscriptionId: socket.own });
    socket.close();
    await socket.closed("closed by its own side");
  }

  // ------------------------------------------------------------ losing rights

  /** The same calls, before and after somebody's rights change. */
  const compared = async (someone, socket) => {
    for (const { runId } of [hers, his]) {
      await ask(someone, "runs.get", { runId });
      if (socket) await socket.say("runs.get", { runId });
    }
    await ask(someone, "runs.list", { limit: 2 });
    await ask(someone, "artifacts.list", {});
    await ask(someone, "operator.page", { target, collection: "runs", limit: 100 });
  };
  /** Something for the subscriptions to hear: a run of `someone`'s that ends. */
  const happens = async (someone) => {
    const { runId } = await begin(someone, "side", "after");
    await must("runs.cancel", { runId });
    await settle(runId);
    await quiet();
  };
  const credentials = () => JSON.parse(readFileSync(auth("credentials.json"), "utf8"));
  /** Change a credential where it is kept. The command line only replaces and revokes one. */
  const change = (id, edit) => {
    const file = credentials();
    edit(file.credentials.find((credential) => credential.id === id));
    rewrite("credentials.json", `${JSON.stringify(file, null, 2)}\n`);
  };

  // Who has a run is read again for every call: taken from alice, and given to bob, who did not start it.
  const ownership = readFileSync(auth("ownership.json"), "utf8");
  const without = owners();
  delete without.runs[hers.runId];
  const given = { ...without, runs: { ...without.runs, [hers.runId]: "bob" } };
  const open = await connect(alice);
  await open.say("subscribe", { runId: hers.runId });
  for (const text of [JSON.stringify(without), JSON.stringify(given), ownership]) {
    rewrite("ownership.json", text);
    await compared(alice, open);
    await ask(bob, "runs.get", { runId: hers.runId });
    await ask(bob, "runs.cancel", { runId: hers.runId, reason: "Not his." });
  }
  open.close();
  await open.closed("closed by its own side");

  // Narrowed while it is open, a connection keeps its subscriptions and hears less.
  const narrowed = await issue("alice, narrowed", "alice", ...client());
  const held = await connect(narrowed);
  await held.say("subscribe", { methods: ["event.appended", "input.opened", "input.answered"] });
  await compared(narrowed, held);
  for (const [step, edit] of [
    ["workflow", ({ scope }) => (scope.workflows = ["compare"])],
    ["permission", (credential) => (credential.permissions = ["runs.read"])],
    ["everything", (credential) => (credential.permissions = ["workflows.read"])],
  ]) {
    change(narrowed.id, edit);
    record("a credential keeps less", step);
    await compared(narrowed, held);
    await happens(alice);
    held.heard(`after it lost ${step}`);
  }
  held.close();
  await held.closed("closed by its own side");

  // Replaced, revoked, out of date or unreadable: nothing more is answered or told, and the socket closes.
  const rotated = await issue("alice, replaced", "alice", ...client());
  const revoked = await issue("alice, revoked", "alice", ...client());
  const unread = await issue("alice, unread", "alice", ...client());
  for (const [someone, lose] of [
    [rotated, () => cli(["auth", "rotate", rotated.id, "--json"])],
    [revoked, () => cli(["auth", "revoke", revoked.id])],
  ]) {
    const [asking, idle] = [await connect(someone), await connect(someone)];
    for (const socket of [asking, idle]) await socket.say("subscribe", {});
    await compared(someone, asking);
    const replacement = await lose();
    await ask(someone, "runs.get", { runId: hers.runId });
    asking.send({ kind: "request", id: 99, method: "runs.get", params: { runId: hers.runId } });
    await asking.closed("asked after its credential was gone");
    // The other says nothing. It is found by the check that goes round, or by what would be sent to it.
    await idle.closed("idle after its credential was gone");
    if (someone === rotated)
      await compared({ name: "alice, replaced again", as: { as: JSON.parse(replacement).token } });
  }
  const file = readFileSync(auth("credentials.json"), "utf8");
  const blind = await connect(unread);
  await blind.say("subscribe", {});
  rewrite("credentials.json", "{");
  await ask(unread, "runs.get", { runId: hers.runId });
  await ask(owner, "runs.get", { runId: hers.runId });
  await blind.closed("the credentials cannot be read");
  rewrite("credentials.json", file);
  await compared(unread);

  const soon = new Date(Date.now() + 8_000).toISOString();
  const brief = await issue("alice, briefly", "alice", ...client("--expires-at", soon));
  const expiring = await connect(brief);
  await expiring.say("subscribe", {});
  await ask(brief, "runs.get", { runId: hers.runId });
  await expiring.closed("its credential went out of date");
  await ask(brief, "runs.get", { runId: hers.runId });
  await cli(["auth", "list"]);

  // ----------------------------------------------------------- what was noted

  await daemon.stop();
  // Every five seconds the daemon looks for continuations to finish, and tries again later if a call holds
  // their lock for 100 ms just then. That is chance: any other reason not to look stays in the comparison.
  const missed = /Continuation recovery (could not run.*"STORE_LOCK_TIMEOUT"|is running again)/;
  const end = transcript.at(-1).value;
  end.stderr = end.stderr.filter((line) => !missed.test(line));
  record("who owns which run", owners());
  record("the credentials", credentials());
  // One step a line, so that one line too many shows as that line.
  const lines = readFileSync(auth("audit.jsonl"), "utf8")
    .trimEnd()
    .split("\n")
    .map((line) => JSON.parse(line));
  // A credential that is gone closes its connections and has its next question refused. Which is noted first is
  // chance: the check that goes round can come between the loss and the question. That each is noted is not.
  const gone = (line) => line?.code === "AUTH_INVALID" && line.reason === "revoked";
  for (let from = 0; from < lines.length; from++) {
    let to = from;
    while (gone(lines[to])) to++;
    const noted = lines
      .slice(from, to)
      .sort((one, other) => Number(one.event > other.event) - Number(one.event < other.event));
    lines.splice(from, noted.length, ...noted);
    from = to;
  }
  lines.forEach(({ event, operation, outcome, code, actor }, index) =>
    record(`audit ${index + 1}: ${[event, operation, outcome, code, actor?.principal].join(" ")}`, lines[index]),
  );
}
