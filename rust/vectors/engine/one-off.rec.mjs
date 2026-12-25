/**
 * Launches made up at random around a workflow that Orrery wrote for one use (#2444): what `validateStartRun` and
 * `startRun` say of each, and what the run that starts is marked with. Most name the recorded workflow of an
 * approved action, and have a thing or two that such a launch may not have, or lack one that it needs.
 */
import { AgentRegistry } from "@orrery/agents";
import {
  FakeClock,
  oneOffRevision,
  oneOffWorkflowId,
  parseWorkflow,
  TemplateRegistry,
  unlistedWorkflowId,
  WorkflowGraphSchema,
  WorkflowRegistry,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, workflowRevision } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

/** `MADE_UP_CASES` asks for more, to look further. */
const CASES = Number(process.env.MADE_UP_CASES ?? 200);

/* ---- made up ---- */

const graphOf = (more) => ({
  start: "s",
  nodes: { s: { type: "start" }, x: { type: "set", vars: { made: more } }, e: { type: "end" } },
  edges: [
    { from: "s", to: "x" },
    { from: "x", to: "e" },
  ],
});
const GRAPHS = [
  graphOf(1),
  { ...graphOf("é"), vars: { b: 1, a: [2, { d: 1, c: null }] } },
  { ...graphOf(true), inputSchema: { fields: { area: { type: "string", required: true } } } },
];
const parsed = (id, version, graph) => parseWorkflow(JSON.stringify({ id, name: id, version, ...graph }));
/** As the daemon does: the digest is of the graph as Orrery reads it. */
const revisionOf = (graph) => {
  const { start, nodes, edges, vars, inputSchema } = parsed("any", "1", graph);
  return oneOffRevision({ start, nodes, edges, vars, ...(inputSchema ? { inputSchema } : {}) });
};

const LOOKALIKE = `orrery-one-off-${"0".repeat(32)}`;
const PROMPT_TEST = unlistedWorkflowId("eval-prompt", "a prompt");
const ORIGIN = {
  workspaceId: "00000000-0000-4000-8000-000000000009",
  runId: "run_00000000-0000-4000-8000-000000000009",
};
const TRIAL = { experimentId: "e", trialId: "t", caseId: "c", variantId: "v", repeat: 1 };
const CHECKPOINT = {
  runId: "run_00000000-0000-4000-8000-000000000008",
  seed: {
    runId: "run_00000000-0000-4000-8000-000000000007",
    stepRunId: "step_1",
    steps: [
      {
        ...{ stepRunId: "step_1", nodeId: "s", nodeType: "start", attempt: 1, children: [] },
        from: { runId: "run_00000000-0000-4000-8000-000000000007", stepRunId: "step_0" },
        result: { artifactIds: [], data: {} },
        completedAt: "2026-03-01T09:00:00.000Z",
      },
    ],
    artifacts: [],
    vars: {},
  },
};

function* cases({ random }) {
  const chance = (of) => random() < of;
  const one = (list) => list[Math.floor(random() * list.length)];
  for (let i = 0; i < CASES; i++) {
    const graph = one(GRAPHS);
    const revision = revisionOf(graph);
    const own = oneOffWorkflowId("act_1", revision);
    const named = chance(0.75) ? own : one([LOOKALIKE, PROMPT_TEST, "child", own.toUpperCase(), `${own}0`]);
    const other = { ...graph, vars: { other: i } };
    const stored = [];
    if (chance(0.95)) stored.push([own, "1", graph]);
    if (chance(0.2)) stored.push([own, "2", other]);
    for (const id of [LOOKALIKE, PROMPT_TEST]) if (chance(0.5)) stored.push([id, "2", other]);
    const registered = [["child", "1", GRAPHS[0]]];
    if (chance(0.2)) registered.push([own, "1", one([graph, other])]);
    for (const id of [LOOKALIKE, PROMPT_TEST]) if (chance(0.6)) registered.push([id, "1", graph]);

    const launch = { workflowId: named };
    if (chance(0.85)) launch.workflowVersion = chance(0.9) ? "1" : "2";
    if (graph.inputSchema ? chance(0.9) : chance(0.2)) launch.vars = { area: "app" };
    const marked = named === own ? chance(0.85) : chance(0.3);
    if (marked)
      launch.oneOff = {
        task: chance(0.95) ? "Tidy up" : one(["", "a\nb", "x".repeat(400)]),
        graphRevision: chance(0.92) ? revision : one([revisionOf(other), "", "sha256:00", revision.toUpperCase()]),
      };
    if (chance(0.9)) {
      const actionId = chance(0.92) ? "act_1" : one(["act_2", "", "act_1 "]);
      launch.coordinator = { workspaceId: ORIGIN.workspaceId, threadId: "thr_1", actionId, attribution: "verified" };
    }
    if (chance(0.7)) launch.turnLimit = { max: 1 + Math.floor(random() * 50) };
    if (chance(0.05)) launch.parentRunId = chance(0.8) ? "$PARENT" : "";
    if (chance(0.05)) launch.requestId = chance(0.8) ? "req_1" : one(["", "req_2"]);
    if (chance(0.05)) launch.workItemId = chance(0.5) ? "" : "wi_1";
    if (chance(0.05)) launch.origin = ORIGIN;
    if (chance(0.05)) launch.evalTrial = TRIAL;
    if (chance(0.05)) launch.inline = { id: one([own, "own::inline"]), graph };
    if (chance(0.06)) launch.checkpoint = CHECKPOINT;
    if (chance(0.08))
      launch.expectedWorkflowRevision = chance(0.6) ? workflowRevision(parsed(own, "1", graph)) : "sha256:00";
    const unrecorded = chance(0.08)
      ? one([
          [own, "1", graph],
          [own, "1", other],
          ["child", "3", graph],
        ])
      : null;
    const flags = chance(0.9)
      ? ["one-off-workflows", "coordinator", "evals"]
      : one([[], ["one-off-workflows"], ["coordinator"], ["evals", "coordinator"]]);
    yield { input: { flags, dryRun: chance(0.04), stored, registered, launch, unrecorded } };
  }
}

/* ---- running ---- */

const EXPERIMENTAL = ["coordinator"];

/** The environment as `flags` say, while `work` goes on. */
async function under(flags, work) {
  const names = ["ORRERY_EXPERIMENTAL", "ORRERY_INCUBATING"];
  const before = names.map((name) => process.env[name]);
  process.env.ORRERY_EXPERIMENTAL = flags.filter((flag) => EXPERIMENTAL.includes(flag)).join(",");
  process.env.ORRERY_INCUBATING = flags.filter((flag) => !EXPERIMENTAL.includes(flag)).join(",");
  try {
    return await work();
  } finally {
    names.forEach((name, i) => {
      if (before[i] === undefined) delete process.env[name];
      else process.env[name] = before[i];
    });
  }
}

async function run({ flags, dryRun, stored, registered, launch, unrecorded }) {
  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const workflows = new WorkflowRegistry();
  for (const definition of registered) workflows.register(parsed(...definition));
  for (const definition of stored) await stores.workflows.put(parsed(...definition));
  const at = "2026-03-01T09:00:00.000Z";
  await stores.requests.put({
    ...{ id: "req_1", title: "A request", body: "", source: { kind: "manual" }, status: "new", labels: [] },
    ...{ createdAt: at, updatedAt: at },
  });
  const agents = new AgentRegistry();
  const workspaceProvider = new LocalWorkspaceProvider("/work");
  const options = { stores, agents, workflows, templates: new TemplateRegistry(), workspaceProvider, clock };
  const humanInput = new PausingHumanInput();
  const parent = await new Orchestrator({ ...options, humanInput }).startRun({ workflowId: "child" });
  const mark = { definitionRevision: "sha256:00", fixtures: "sha256:01", capabilities: "sha256:02" };
  const orchestrator = new Orchestrator({ ...options, humanInput, ...(dryRun && { dryRun: mark }) });
  const named = {
    ...launch,
    ...(launch.parentRunId && { parentRunId: parent }),
    ...(launch.inline && { inline: { ...launch.inline, graph: WorkflowGraphSchema.parse(launch.inline.graph) } }),
    ...(unrecorded && { unrecorded: parsed(...unrecorded) }),
  };
  const told = (error) => ({ code: error.code ?? "INTERNAL", message: error.message.replaceAll(parent, "$PARENT") });
  return under(flags, async () => {
    const checked = await orchestrator.validateStartRun(named).then(({ definition: { id, version }, vars }) => {
      return { id, version, vars };
    }, told);
    const started = await orchestrator.startRun(named).then(async (runId) => {
      const [created] = await stores.events.readRange(runId, { limit: 1 });
      return JSON.parse(JSON.stringify(created.payload).replaceAll(parent, "$PARENT"));
    }, told);
    const runs = (await stores.events.listRuns()).length;
    return { checked, started, runs, versions: await stores.workflows.versions(launch.workflowId) };
  });
}

export default { starts: { run, cases } };
