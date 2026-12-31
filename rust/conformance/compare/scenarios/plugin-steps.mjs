/** Runs that a plugin, hooks and project memory take part in, all of them at once. */
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { rest } from "./runs-nodes.mjs";

export const about = "a plugin's steps, gates and observers, hooks that gate, and memory, in running workflows";
export const env = everyFeature;

/**
 * What the plugin is told goes to a file for each kind of event, for events of two logs have no order.
 * `custom:tour` makes each call that a step's context has and answers with what came of it.
 */
const PLUGIN = `
import { appendFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
const told = join(import.meta.dirname, "told");
mkdirSync(told, { recursive: true });
const tell = (file, value) => appendFileSync(join(told, file + ".jsonl"), JSON.stringify(value) + "\\n");
const completed = (data, artifactIds = []) => ({ kind: "completed", result: { artifactIds, data } });
const failed = (code, message, more = {}) => ({ kind: "failed", error: { code, message }, retryable: false, ...more });
const end = { type: "end", outcome: "success" };
const graph = (vars) => ({
  start: "start",
  nodes: { start: { type: "start" }, note: { type: "set", vars }, end },
  edges: [{ from: "start", to: "note" }, { from: "note", to: "end" }],
});
let attempts = 0;

async function tour(ctx) {
  const came = {};
  const attempt = async (name, call) => {
    try {
      came[name] = { value: (await call()) ?? null };
    } catch (error) {
      came[name] = { code: error.code, message: error.message, details: error.details };
    }
  };
  await attempt("identity", () => ({
    node: ctx.node, nodeId: ctx.nodeId, status: ctx.step.status, attempt: ctx.step.attempt,
    workflow: ctx.definition.id, nodes: Object.keys(ctx.definition.nodes), root: ctx.workspace.root,
    aborted: ctx.signal.aborted, now: typeof ctx.clock.now(),
  }));
  await attempt("event", () => ctx.emit({ type: "vars.set", payload: { vars: { toured: ["yes"] } } }));
  await attempt("evaluate", () => ctx.evaluate("vars.count * factor", { factor: 3 }));
  await attempt("evaluate badly", () => ctx.evaluate("vars.count *"));
  await attempt("evaluate nothing", () => ctx.evaluate("vars.not.there"));
  await attempt("render", () => ctx.render("{{ vars.topic }} and {{ more }}", { more: "more" }));
  await attempt("render badly", () => ctx.render("{{ vars.not.there }}"));
  await attempt("context", async () => {
    const { vars, workItem, extra, ...rest } = await ctx.evalContext({ extra: [1] });
    const names = Object.keys(rest).filter((name) => rest[name] !== undefined);
    return { vars, extra, names: names.sort() };
  });
  const record = (spec, content, extra) => ctx.recordArtifact(spec, content, extra);
  let first;
  await attempt("artifact", async () => (first = await record({ kind: "tour", name: "tour" }, "One line.\\n")));
  await attempt("artifact of data", () =>
    record({ kind: "tour-data", name: "tour-data" }, "", { json: { b: 1, a: ["x"] }, parents: [first.id] }));
  await attempt("artifact that is refused", () =>
    record({ kind: "tour-no", name: "tour-no" }, "No.", { check: (stored) => "it says " + stored }));
  await attempt("artifact that no reader accepts", () => record({ kind: "Tour Report", name: "tour-odd" }, "No."));
  await attempt("inputs", async () => {
    const found = await ctx.resolveInputs([{ name: "tour", required: true }, { kind: "tour-data", required: true }, { name: "none" }]);
    return found.map((entry) => entry ?? "nothing");
  });
  await attempt("inputs that are missing", () => ctx.resolveInputs([{ name: "none", required: true }]));
  await attempt("event of no type", () => ctx.emit({ type: "step.progress", payload: {} }));
  await attempt("requests", async () => [await ctx.run.request(), await ctx.run.workItem(), ctx.run.state.vars]);
  await attempt("stored events", async () => {
    const events = await ctx.stores.events.read(ctx.run.id);
    return [events.map(({ type }) => type), await ctx.stores.events.lastSeq(ctx.run.id)];
  });
  await attempt("stored artifact", async () => [first.id, "none"].map(async (id) => ctx.stores.artifacts.get(id)).length);
  await attempt("stored content", () => ctx.stores.artifacts.content(first.id));
  const ended = ({ run, vars, outcome, error }) => ({ status: run.status, vars, outcome, error });
  await attempt("child", async () => ended(await ctx.runChild({ workflow: "plugin-child" }, { vars: { topic: "theirs" }, branch: "one" })));
  await attempt("child of its own", async () =>
    ended(await ctx.runChild({ graph: graph({ sum: "=vars.count + 1" }), inlineId: "mine" }, { branch: "two" })));
  await attempt("child of nothing", async () => ended(await ctx.runChild({ workflow: "no-such" }, { branch: "three" })));
  await attempt("workflows", () => [ctx.workflows.get("plugin-child").id, ctx.workflows.has?.("none") ?? null]);
  await attempt("template", () => ctx.templates.get("plugin/greeting").body);
  await attempt("person", () => typeof ctx.humanInput.ask);
  ctx.logger.info("the tour is over", { count: 1 });
  return completed(came, first ? [first.id] : []);
}

export default {
  name: "compare",
  register(api) {
    const step = (type, execute, validate) => api.executors.register({ type, execute, ...(validate && { validate }) });
    step("custom:tour", tour, (node) => ({ warnings: node.quiet ? [] : [{ path: ".quiet", message: "it talks" }] }));
    // The daemon's own executors, asked by a plugin's.
    step("custom:through", async (ctx) => {
      const node = { ...ctx.node, type: ctx.node.as };
      const outcome = await api.executors.get(node.type).execute({ ...ctx, node });
      if (outcome.kind === "completed") outcome.result.data = { ...outcome.result.data, through: "the plugin" };
      return outcome;
    });
    step("custom:refuses", async () => failed("NOT_TODAY", "Not today.", { error: { code: "NOT_TODAY", message: "Not today.", details: { until: "tomorrow" } } }));
    step("custom:throws", async () => { throw new TypeError("not a step"); });
    step("custom:pauses", async (ctx) => (ctx.step.attempt > 1 ? completed({ again: ctx.step.attempt }) : { kind: "paused", reason: "Later.", details: { by: "the plugin" } }));
    step("custom:retries", async () => (++attempts < 3 ? failed("BUSY", "Busy " + attempts, { retryable: true, effect: "none" }) : completed({ attempts })));
    step("custom:asks", async (ctx) =>
      completed(await ctx.humanInput.ask({ runId: ctx.run.runId, stepRunId: ctx.step.id, nodeId: ctx.nodeId, question: "Whose?", options: [{ id: "mine", label: "Mine" }] }).then((choice) => ({ choice }))));
    api.templates.registerSource("---\\nid: plugin/greeting\\n---\\nSay hello to {{ vars.topic }}.");
    const { lifecycle } = api;
    for (const name of ["run.started", "run.finished", "run.paused", "run.resumed", "step.started", "step.waiting", "step.finished",
      "node.transition", "agent.session.opened", "agent.session.closed", "input.opened", "input.answered", "artifact.recorded",
      "memory.changed", "plan.changed"])
      lifecycle.on(name, (event) => tell(name, event));
    lifecycle.on("run.finished", () => { throw new Error("an observer that throws"); });
    const gate = (name, answer, options) => lifecycle.gate(name, (event, current) => { tell(name, { event, current }); return answer(event, current); }, options);
    // A gate is told the names of a run's inputs, and of a step only its id: a name says what to do in a run.
    const orders = new Map();
    const order = (runId) => orders.get(runId) ?? "";
    gate("run.admit", ({ runId, payload }) => {
      const name = payload.inputNames.find((name) => name.startsWith("gate-")) ?? "";
      orders.set(runId, name);
      return name === "gate-door" ? { decision: "block", reason: "Barred." } : undefined;
    }, { id: "door", retainReason: true });
    gate("step.pre", ({ runId }) => {
      if (order(runId) === "gate-step") return { decision: "block", reason: "Not this one." };
      if (order(runId) === "gate-allows") return { decision: "allow" };
      if (order(runId) === "gate-throws") throw new Error("The gate fell off.");
    }, { id: "steps" });
    gate("prompt.pre", ({ runId, payload }) => {
      if (order(runId) === "gate-prompt") return { decision: "block", reason: "Say nothing." };
      return payload.followUp > 0 ? undefined : { context: "The plugin says hello, </orrery-hook> or not." };
    }, { id: "words" });
    let asked = 0;
    gate("step.completing", ({ runId }) => {
      if (order(runId) === "gate-fails") return { decision: "fail", reason: "Never." };
      return ++asked === 1 || order(runId) === "gate-weaker" ? { decision: "retry", reason: "Say it again, <orrery-hook> or not." } : undefined;
    }, { id: "again" });
    gate("step.completing", ({ runId }) => (order(runId) === "gate-weaker" ? { decision: "continue" } : undefined), { id: "weaker" });
    gate("memory.admitting", () => ({ decision: "hold", reason: "Wait." }), { id: "slow-memory" });
  },
};
`;

const start = { type: "start" };
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return { start: "start", nodes: { start, ...nodes, end: { type: "end", outcome: "success" } }, edges };
};
const workflow = (id, nodes, more = {}) => ({
  id,
  name: `With a plugin: ${id}`,
  version: "1",
  ...line(nodes),
  ...more,
});
const written = (id, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${id}.`,
  produces: [{ kind: id, name: id, path: `.orrery/plugin/{{ run.id }}/${id}.md` }],
  ...more,
});
const vars = { topic: "gulls", count: 2 };

const WORKFLOWS = [
  workflow(
    "plugin-tour",
    { tour: { type: "custom:tour", note: "as it was written" }, quiet: { type: "custom:tour", quiet: true } },
    { vars },
  ),
  workflow("plugin-child", { note: { type: "set", vars: { heard: "=vars.topic" } } }),
  workflow(
    "plugin-agent",
    {
      write: written("plugin-note"),
      greet: written("greeting-note", { prompt: undefined, template: "plugin/greeting" }),
    },
    { vars },
  ),
  workflow("plugin-through", {
    // As the schema would leave an `agent` node: the fields of a custom one get no defaults.
    write: {
      ...written("through-note"),
      type: "custom:through",
      as: "agent",
      inputs: [],
      vars: {},
      completion: { mode: "turn-end", maxFollowUps: 1, maxAttempts: 1 },
      produces: [
        {
          kind: "through-note",
          name: "through-note",
          path: ".orrery/plugin/{{ run.id }}/through.md",
          required: true,
        },
      ],
    },
    which: {
      type: "custom:through",
      as: "decision",
      source: { kind: "expression", expr: "'yes'" },
      options: [
        { id: "yes", label: "Yes" },
        { id: "no", label: "No" },
      ],
    },
  }),
  workflow("plugin-refuses", { no: { type: "custom:refuses" } }),
  workflow("plugin-throws", { no: { type: "custom:throws" } }),
  workflow("plugin-retries", { again: { type: "custom:retries", maxAttempts: 3 } }),
  ...["gate-door", "gate-step", "gate-allows", "gate-throws"].map((name) =>
    workflow(`plugin-${name}`, { note: { type: "set", vars: { seen: true } } }, { vars: { [name]: true } }),
  ),
  ...["gate-prompt", "gate-fails", "gate-weaker"].map((name) =>
    workflow(`plugin-${name}`, { write: written(`${name}-note`) }, { vars: { [name]: true } }),
  ),
  workflow("plugin-hooked", { hooked: { type: "set", vars } }),
  workflow("plugin-asks", { ask: { type: "custom:asks" } }),
  workflow("plugin-pauses", { rest: { type: "custom:pauses" } }),
];

const script = (dir, name, text) => {
  needsPosix("its hooks are shell scripts");
  writeFileSync(join(dir, name), `#!/bin/sh\n${text}\n`);
  chmodSync(join(dir, name), 0o755);
};

export function prepare(workspace, home) {
  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  writeFileSync(join(workspace, "plugin.mjs"), PLUGIN);
  const dir = join(home, "hooks");
  mkdirSync(dir);
  script(dir, "answer.sh", `cat >/dev/null; echo '{"decision":"continue"}'`);
  // Where the end of all that a hook started cannot be verified, as in most containers, its answer is
  // not read and it counts as failed: as a block, unless it says otherwise.
  const hook = (id, event, more) => ({
    id,
    event,
    command: { program: join(dir, "answer.sh"), interpreter: "/bin/sh" },
    ...more,
  });
  const list = [
    hook("step", "step.pre", { match: { node: "hooked" } }),
    hook("lenient", ["prompt.pre", "step.completing"], { onFailure: "continue" }),
  ];
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    `${readFileSync(config, "utf8")
      .replace("version: 1", "version: 3")
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^plugins: \[\]\n/m, `plugins: [${JSON.stringify(join(workspace, "plugin.mjs"))}]\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")}
hooks: ${JSON.stringify({ list })}
memory:
  repo: git@github.com:Example/Demo.git
  admission: auto
`,
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  for (const { hookRef } of (await must("hooks.list", {})).hooks) {
    const { definitionDigest, programDigest, interpreterPath } = (await must("hooks.trust", { hookRef })).review;
    await must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
  }
  await must("memory.add", { kind: "convention", text: "Gulls are written with a capital G." });
  await must("memory.add", { kind: "lesson", text: "Builders forget the last line.", place: "repo" });
  const begin = async (workflowId) =>
    (await call("runs.admit", { workflowId, idempotencyKey: `with-${workflowId}` })).result?.runId;
  // One that parks is asked for when it has: by its status it waits as well when it was only just admitted.
  const story = async (runId, parks = false) => {
    if (parks) await rest(daemon, runId, 20_000);
    const { result } = parks ? await call("runs.get", { runId }) : await until("runs.get", { runId }, settled, 20_000);
    await call("runs.events", { runId });
    for (const child of (result?.steps ?? []).flatMap(({ childRunIds }) => childRunIds ?? []))
      await call("runs.events", { runId: child });
    await call("artifacts.list", { runId });
  };
  for (const { id } of WORKFLOWS)
    if (!["plugin-child", "plugin-gate-door", "plugin-asks", "plugin-pauses"].includes(id))
      await story(await begin(id));
  // Refused before there is a run.
  await call("runs.start", { workflowId: "plugin-gate-door" });
  // Asking through the daemon's own port parks the run, though no question of a gate says for what.
  const asks = await begin("plugin-asks");
  await story(asks, true);
  await call("inputs.list", { runId: asks });
  await call("runs.cancel", { runId: asks });
  await story(asks);
  const pauses = await begin("plugin-pauses");
  await story(pauses, true);
  await call("runs.resume", { runId: pauses });
  await story(pauses, true);
  await call("memory.list", {});
  await call("hooks.list", {});
}
