/**
 * The coordinator (the `coordinator` flag): its threads, what its tools answer an agent, and the
 * changes a person allows or refuses. Its agent is the stand-in for Claude that the TypeScript suites
 * use, told before each turn which tool to call.
 */
import { heard, prepareCoordinator, starts, talk } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";

export const about = "the coordinator's threads, tools, actions, mandates and watches";
export const env = everyFeature;

export const prepare = (workspace, home) => prepareCoordinator(workspace, home);

/** A graph the agent writes for one task (#2445), which goes through `steps` one after the other. */
function graph(steps) {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
}
const GRAPHS = [
  graph({
    write: { type: "agent", agent: "standin", prompt: "Write it for {{ vars.area }}." },
    ask: { type: "gate", question: "Keep it?" },
    all: { type: "subworkflow", workflow: "compare" },
  }),
  graph({
    who: { type: "agent", agent: "nobody", prompt: "x" },
    what: { type: "agent", agent: { role: "nobody" }, template: "nothing/like-it" },
    run: { type: "agent", agent: "standin", command: { run: ["ls"] } },
    all: { type: "subworkflow", workflow: "nothing-like-it" },
  }),
  { start: "start", nodes: {}, edges: [{ from: "start", to: "gone" }] },
];
/** Two of its branches have one path, so no card can show which of them was checked. */
const TWICE = graph({
  all: {
    type: "parallel",
    branches: {
      a: { graph: graph({ fan: { type: "parallel", branches: { b: { workflow: "compare" } } } }) },
      "a.graph.nodes.fan.branches.b": { workflow: "compare" },
    },
  },
});
const SMALL = {
  ...graph({ note: { type: "set", vars: { said: "{{ vars.area }}" } } }),
  inputSchema: { fields: { area: { type: "string", required: true } } },
};

export async function run(daemon) {
  const { call, must, until, home, transcript } = daemon;
  await must("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("coordinator.threads.list", {});
  await call("coordinator.daemons.list", {});
  const { thread } = await must("coordinator.threads.open", { title: "Compare" });
  const threadId = thread.id;
  const { tools } = await must("coordinator.tools.list", { threadId });
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["coordinator.changed"] });

  const { script, settled, use, decide } = talk({ daemon: () => daemon, home, threadId, transcript });

  // What it may read, each tool with nothing, then with what most of them need.
  const { runs } = await must("runs.list", {});
  const { plans } = await must("plans.list", {});
  const some = { runId: runs[0].id, planId: plans[0].id, workflowId: "compare", limit: 2 };
  for (const { name, effect, inputSchema } of tools) {
    if (effect !== "read") continue;
    if (!inputSchema?.required) await use(name);
    const known = Object.keys(inputSchema?.properties ?? {}).filter((key) => key in some);
    if (known.length > 0) await use(name, Object.fromEntries(known.map((key) => [key, some[key]])));
  }
  await use("nothing_like_it");
  for (const one of GRAPHS) {
    await use("check_one_off_workflow", { graph: one });
    await use("check_one_off_workflow", { graph: one, inputs: { area: "app" }, more: 1 });
  }
  await use("check_one_off_workflow", { graph: "compare" });
  // Refused before anybody is asked, refused by the person, and started.
  await use("run_one_off_workflow", { task: "Tidy up", graph: GRAPHS[1] });
  await use("run_one_off_workflow", { task: "Tidy up", graph: TWICE });
  await use("run_one_off_workflow", { task: "Tidy up", graph: GRAPHS[0], maxTurns: 2 });
  await decide("deny");
  await use("run_one_off_workflow", { task: "Tidy up", graph: SMALL });
  await use("run_one_off_workflow", { task: "Tidy up", graph: SMALL, inputs: { area: "app" } });
  await decide("approve");
  const small = await until("runs.list", {}, ({ runs: all }) => all.length > runs.length);
  runs.push(small.result.runs.find(({ id }) => runs.every((run) => run.id !== id)));
  const runOf = { runId: runs.at(-1).id };
  await until("runs.get", runOf, ({ run: { status } }) => status === "completed");
  await call("runs.events", runOf);
  await call("operator.admissions", {});

  // What needs a person: refused, allowed, and allowed ahead of time.
  await use("start_workflow", await starts(daemon, "no"));
  await decide("deny");
  await use("start_workflow", await starts(daemon, "yes"));
  await decide("approve");
  const ours = await until("runs.list", {}, ({ runs: all }) => all.length > runs.length);
  const runId = ours.result.runs.find(({ id }) => runs.every((run) => run.id !== id)).id;
  await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await use("request_mandate", {
    summary: "End it.",
    tools: ["cancel_run"],
    runs: [runId],
    maxActions: 1,
    expiresInMinutes: 5,
  });
  await decide("approve");
  await call("coordinator.mandates.list", {});
  await use("cancel_run", { runId, reason: "Not needed." });
  await use("cancel_run", { runId });
  await call("coordinator.mandates.list", { threadId });
  await use("notify_user", { title: "Done", body: "It has ended." });

  // The end of a run it watches starts a turn by itself.
  const topic = { slug: "watched", title: "watched" };
  const watched = await must("runs.start", { workflowId: "compare", vars: { topic } });
  await until("inputs.list", { runId: watched.runId }, ({ inputs }) => inputs.length > 0);
  await use("watch_run", { runId: watched.runId, until: ["finished"] });
  script("hello");
  await must("runs.cancel", { runId: watched.runId });
  await settled(({ thread: { turns } }) =>
    turns.some(({ cause, status }) => cause === "watch" && status !== "running"),
  );

  daemon.record("what the agent was told", heard(home));
  await call("coordinator.cancelTurn", { threadId, turnId: "none" });
  await call("coordinator.stop", {});
  await call("coordinator.threads.close", { threadId, reason: "done" });
  await call("coordinator.send", { threadId, text: "Still there?" });
  await call("coordinator.threads.get", { threadId, limit: 5 });
  await call("coordinator.threads.list", { status: "closed" });
  socket.drain("what the socket saw");
  socket.close();
}
