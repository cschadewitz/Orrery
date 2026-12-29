/**
 * A plugin made up at random: steps that ask all that a step's context has and end in every way there is, gates,
 * observers, planning signals and a person's answers that answer, are late, throw or make no sense, and the
 * daemon's own steps with the plugin around them. `PLUGINS_SEED=<n>` makes up others, `PLUGINS=<n>` more workflows.
 */
import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { seeded } from "../random.mjs";
import { rest } from "./runs-nodes.mjs";

export const about = "a plugin whose steps, gates, observers, signals and answers are all made up at random";
export const env = everyFeature;

const [SEED, COUNT] = [Number(process.env.PLUGINS_SEED ?? 1), Number(process.env.PLUGINS ?? 30)];

/** It does what `made-up.json` beside it says, and tells of what it is told in a file for each run. */
const PLUGIN = `
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const here = import.meta.dirname;
const made = JSON.parse(readFileSync(join(here, "made-up.json"), "utf8"));
mkdirSync(join(here, "told"));
const tell = (file, value) => appendFileSync(join(here, "told", file + ".jsonl"), JSON.stringify(value) + "\\n");

const KINDS = { Error, TypeError, RangeError };
const raise = ({ kind, code, message, details, value }) => {
  if (!kind) throw value;
  throw Object.assign(new KINDS[kind](message), code && { code }, details && { details });
};
/** A made-up answer: at once or later, or what is thrown for it. */
const play = (answer) => {
  if (answer?.throws) raise(answer.throws);
  return answer?.later ? new Promise((resolve) => setTimeout(resolve, answer.later, answer.value)) : answer?.value;
};

const ended = ({ run, vars, outcome, error }) => ({ status: run.status, vars, outcome, error });
const plain = async (outcome) => {
  const { kind, result, error, retryable, effect, reason, details } = await outcome;
  return { kind, result, error, retryable, effect, reason, details };
};
/** What a step may ask of its context. */
const calls = (api, ctx, own) => ({
  emit: ({ event }) => ctx.emit(JSON.parse(JSON.stringify(event).replace("$step", ctx.step.id))),
  evaluate: ({ expr, extra }) => ctx.evaluate(expr, extra),
  render: ({ body, extra }) => ctx.render(body, extra),
  async context({ extra }) {
    const all = await ctx.evalContext(extra);
    // A copy: they are the run's own in the TypeScript, and change when it sets some.
    const vars = structuredClone(all.vars);
    return { names: Object.keys(all).filter((name) => all[name] !== undefined).sort(), vars, extra: all.extra };
  },
  async record({ spec, content, extra, parents, check }) {
    const artifact = await ctx.recordArtifact(spec, content, {
      ...extra,
      ...(parents && { parents: parents.map((at) => own[at] ?? "art_none") }),
      ...(check && { check: (stored) => { tell("checked", [spec.name, stored]); return play(check); } }),
    });
    own.push(artifact.id);
    return artifact;
  },
  async binary({ spec, body, extra }) {
    const artifact = await ctx.recordBinaryArtifact(spec, Buffer.from(body, "base64"), extra);
    own.push(artifact.id);
    return artifact;
  },
  bytes: async ({ at }) => Buffer.from(await ctx.stores.artifacts.bytes(own[at] ?? "art_none")).toString("base64"),
  visible: async () => [...(await ctx.run.visibleArtifacts())].map(([key, { name, version, content }]) => [key, name, version, content]),
  inputs: async ({ refs }) => (await ctx.resolveInputs(refs)).map((found) => found ?? "nothing"),
  child: async ({ target, options }) => ended(await ctx.runChild(target, options)),
  ask: ({ question, options }) =>
    ctx.humanInput.ask({
      ...{ requestId: "hi_own", runId: ctx.run.id, stepRunId: ctx.step.id, kind: "question" },
      ...{ question, options, context: { of: ctx.nodeId } },
    }),
  builtin: ({ node }) => plain(api.executors.get(node.type).execute({ ...ctx, node })),
  content: ({ at }) => ctx.stores.artifacts.content(own[at] ?? "art_none"),
  artifact: ({ at }) => ctx.stores.artifacts.get(own[at] ?? "art_none"),
  events: async () => (await ctx.stores.events.read(ctx.run.id)).map(({ type }) => type).filter((type) => type !== "agent.update"),
  run: async () => [await ctx.run.request(), (await ctx.run.workItem())?.slug, ctx.run.state.vars, ctx.run.state.run.status],
  names: () => [ctx.workflows.get("little-1")?.id, ctx.templates.get("made/up")?.body, ctx.node.type, ctx.step.attempt, ctx.definition.id],
  log: ({ level, message, fields }) => ctx.logger[level](message, fields),
  together: ({ calls: several }) => Promise.all(several.map((one) => came(api, ctx, own, one))),
});
async function came(api, ctx, own, { call, ...how }) {
  try {
    return { value: (await calls(api, ctx, own)[call](how)) ?? null };
  } catch (error) {
    return error instanceof Error ? { name: error.name, code: error.code, message: error.message, details: error.details } : { error };
  }
}

export default {
  name: "made-up",
  register(api) {
    api.executors.register({
      type: "custom:plays",
      async execute(ctx) {
        const [own, found] = [[], []];
        for (const one of ctx.node.calls) {
          found.push([one.call, await came(api, ctx, own, one)]);
          tell("calls-" + ctx.run.id, [ctx.nodeId, ctx.step.attempt, ...found.at(-1)]);
        }
        const { throws, ...end } = ctx.node.ends[Math.min(ctx.step.attempt, ctx.node.ends.length) - 1];
        if (throws) raise(throws);
        if (end.kind !== "completed") return end;
        return { ...end, result: { artifactIds: own, ...end.result, data: { found, ...end.result.data } } };
      },
      ...(made.checks && { validate: (node) => play(made.checks[node.calls.length % made.checks.length]) }),
    });
    // The daemon's own steps, with the plugin around them.
    for (const { type, adds } of made.around) {
      const own = api.executors.get(type);
      api.executors.register({
        type,
        async execute(ctx) {
          tell("around", [type, ctx.nodeId, ctx.node]);
          const outcome = await own.execute(ctx);
          if (adds && outcome.kind === "completed") outcome.result.data = { ...outcome.result.data, ...adds };
          return outcome;
        },
      });
    }
    api.templates.registerSource("---\\nid: made/up\\n---\\nAbout {{ vars.topic }}.");
    if (made.people)
      api.setHumanInput({
        async ask({ question, options }) {
          tell("people", [question, options]);
          return play(made.people[question]);
        },
      });
    for (const signals of made.signals)
      api.plan.addSignalExtractor(({ kind, name, data }) => {
        tell("signals", [kind, name, data]);
        return play(signals[name]);
      });
    const { lifecycle } = api;
    // Of a run a gate knows the names of its inputs, and one of them is made for it.
    const names = new Map();
    lifecycle.gate("run.admit", ({ runId, payload: { inputNames, parentRunId } }) => {
      const own = inputNames.find((name) => name.startsWith("is-"));
      names.set(runId, parentRunId ? names.get(parentRunId) + "/" : own?.slice(3));
    });
    for (const { event: name, options, answers } of made.gates) {
      const times = new Map();
      lifecycle.gate(name, (event, current) => {
        const run = names.get(event.runId);
        const time = times.get(event.runId) ?? 0;
        times.set(event.runId, time + 1);
        tell("gates-" + event.runId, [options?.id, event, current]);
        return play(answers[run]?.[time]);
      }, options);
    }
    for (const { event: name, answers } of made.observers) {
      let time = 0;
      lifecycle.on(name, (event) => {
        tell("seen-" + event.runId, event);
        return play(answers[time++ % answers.length]);
      });
    }
  },
};
`;

const WORDS = [
  "",
  "plain",
  "é🙂 \u2028 <b>&amp;",
  "line\r\nline\n",
  "  spaces  ",
  "null",
  "a".repeat(400),
  'quote " back \\ tab\t',
];
const VALUES = [
  0,
  1,
  -1.5,
  1e21,
  0.1,
  true,
  false,
  null,
  [],
  {},
  [1, "b", null],
  { a: { b: [1, null] }, "": 2 },
  ...WORDS,
];
const EXPRESSIONS = [
  ...[
    "vars.count + 1",
    "vars.topic",
    "vars.list[1]",
    "vars.not.there",
    "vars.count *",
    "extra * 2",
    "len(vars.list)",
    "json(vars)",
  ],
  ...[
    "1 / 0",
    "vars.list == ['a']",
    "upper(vars.topic) + '!'",
    "default(vars.none, 'd')",
    "nobody(1)",
    "run.id != ''",
    "'",
    "",
  ],
  ...[
    "steps.start.status",
    "vars.count > 1 && extra",
    "keys(vars)",
    "min(1, vars.count, 'x')",
    "vars.topic matches '^g'",
    "!vars.none",
  ],
  ...[
    "vars.made",
    "join(vars.list, '-')",
    "pluck([{'a': 1}], 'a')",
    "range(3)",
    "vars.topic.length",
    "vars['count']",
    "-vars.count",
  ],
];
const TEMPLATES = [
  ...[
    "{{ vars.topic }}",
    "{{ vars.list }}",
    "{{ vars.not.there }}",
    "{{ vars.count *}}",
    "{{ extra }}",
    "no tag",
    "{{",
  ],
  ...[
    "{{#if vars.count}}yes{{else}}no{{/if}}",
    "{{#each vars.list as one, i}}{{ i }}:{{ one }} {{/each}}",
    "{{#if vars.none}}open",
  ],
  ...[
    "{{> made/up }}",
    "{{> none }}",
    "{{!-- nothing --}}x",
    "{{ vars }}",
    "{{#each vars.topic as one}}{{ one }}{{/each}}",
  ],
];
const THROWN = [
  { kind: "Error", message: "It broke." },
  { kind: "TypeError", message: "" },
  { kind: "RangeError", message: "é🙂\nsecond line" },
  { kind: "Error", code: "NOT_FOUND", message: "a code of the daemon's", details: { a: [1, null] } },
  { kind: "Error", code: "MADE_UP", message: "a code of its own", details: { since: "today" } },
  { kind: "Error", code: "ENOENT", message: "ENOENT: no such file or directory, open 'x'" },
  { value: "a text" },
  { value: null },
  { value: { code: "MADE_UP", message: "no error at all" } },
  { value: 7 },
];
const OPTIONS = [
  { id: "approve", label: "Approve" },
  { id: "reject", label: "Reject" },
];
const QUESTIONS = ["Whose?", "Really?", "What now?", "é?"];
const FINDINGS = ["finding", "note", "nothing-much"];

/** What each gate may answer that makes a difference, and what none may. */
const STRICTER = {
  "run.admit": [{ decision: "block", reason: "Not today." }, { decision: "block" }],
  "step.pre": [{ decision: "block", reason: "Not this step." }],
  "prompt.pre": [{ context: "Be brief." }, { context: "é".repeat(1500) }, { decision: "block" }],
  "step.completing": [{ decision: "retry", reason: "Say more." }, { decision: "fail" }, { decision: "retry" }],
};
const NONSENSE = [
  "block",
  {},
  [],
  { decision: "perhaps" },
  { decision: "allow" },
  { decision: "block", because: "x" },
  0,
  null,
];
const WATCHED = [
  ...["run.started", "run.finished", "run.paused", "run.resumed", "step.started", "step.waiting", "step.finished"],
  ...["node.transition", "agent.session.opened", "agent.session.closed", "artifact.recorded"],
];

const set = { type: "set", vars: { seen: true, made: "=vars.count" } };
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const VARS = { topic: "gulls", count: 2, list: ["a", "b"] };
const workflow = (id, nodes, vars = {}) => ({ id, name: id, version: "1", vars: { ...VARS, ...vars }, ...line(nodes) });

function madeUp({ chance, upTo, pick, some, maybe }) {
  const several = (most, one) => Array.from({ length: upTo(most) }, one);
  const extra = () => maybe(0.6, () => ({ extra: { extra: pick(VALUES) } }));
  const fields = () => Object.fromEntries(several(2, () => [pick(["a", "b", "c"]), pick(VALUES)]));
  const answer = (value, thrown = THROWN) =>
    chance(0.15) ? { throws: pick(thrown) } : { value, ...maybe(0.15, () => ({ later: 1 + upTo(60) })) };

  const read = {
    evaluate: () => ({ expr: pick(EXPRESSIONS), ...extra() }),
    render: () => ({ body: pick(TEMPLATES), ...extra() }),
    context: extra,
    content: () => ({ at: upTo(2) }),
    bytes: () => ({ at: upTo(2) }),
    visible: () => ({}),
    artifact: () => ({ at: upTo(2) }),
    run: () => ({}),
    names: () => ({}),
  };
  /** One of the daemon's own steps. A `wrong` one is only for a call: a workflow with it is refused at the start. */
  const builtin = (wrong = false) =>
    pick([
      set,
      ...(wrong ? [{ type: "set", vars: { made: "=vars.count *" } }, { type: "none" }] : []),
      {
        type: "decision",
        source: { kind: "expression", expr: pick(["'yes'", "'maybe'", "vars.none"]) },
        options: OPTIONS.map(({ label }, i) => ({ id: ["yes", "no"][i], label })),
      },
      { type: "gate", question: pick(QUESTIONS), options: OPTIONS },
      {
        type: "loop",
        mode: "forEach",
        items: pick(["vars.list", "[]", "vars.topic"]),
        // The schema's defaults: a call hands over the node as it is here.
        ...{ maxIterations: 1 + upTo(3), itemVar: "item", indexVar: "index", breakOnFailure: true },
        body: { graph: line({ inner: set }) },
      },
    ]);
  const child = () => ({
    target: pick([
      ...["little-1", "little-2", "little-1", "none"].map((name) => ({ workflow: name })),
      { graph: line({ inner: { type: "set", vars: { sum: "=vars.count + 1" } } }), inlineId: "own" },
      { graph: { start: "nowhere", nodes: {}, edges: [] }, inlineId: "broken" },
    ]),
    options: { ...maybe(0.5, () => ({ vars: fields() })), branch: pick(["one", "two", "three", "four"]) },
  });
  const write = {
    emit: () => ({
      event: pick([
        ...["made", "count", "deep"].map((name) => ({ type: "vars.set", payload: { vars: { [name]: pick(VALUES) } } })),
        { type: "vars.set", payload: { vars: {} } },
        { type: "vars.set", payload: { vars: { made: 1 } } },
        { type: "step.inputs", payload: { stepRunId: "$step", artifactIds: ["art_none"] } },
        { type: "step.waiting", payload: { stepRunId: "$step", on: "a-bus", detail: pick(WORDS) } },
        { type: "run.paused", payload: { reason: 7 } },
        { type: "no.such", payload: { a: 1 } },
        { type: "step.progress", payload: { message: 1 } },
        // Without a payload, or without its vars, both refuse it: in other words.
        { payload: {} },
      ]),
    }),
    record: () => ({
      spec: {
        // Never one that is no kind: the TypeScript records it, and no run can read an artifact from then on.
        kind: pick(["finding", "report", "a-1"]),
        name: pick(FINDINGS),
        ...maybe(0.2, () => ({ mediaType: "text/plain" })),
      },
      content: pick(WORDS),
      ...maybe(0.3, () => ({ extra: { json: pick(VALUES) } })),
      ...maybe(0.2, () => ({ extra: { path: pick(["a.md", "/etc/passwd", ""]) } })),
      ...maybe(0.2, () => ({ parents: [upTo(2)] })),
      ...maybe(0.3, () => ({
        check: { ...answer(pick([undefined, undefined, "", "It says nothing."])), later: undefined },
      })),
    }),
    binary: () => ({
      spec: {
        ...{ kind: "chart", name: pick(FINDINGS) },
        mediaType: pick(["image/png", "image/png", "application/octet-stream", "text/plain", ""]),
      },
      body: pick(["iVBORw0KGgoAAAAN", "", "/wD+gIE=", Buffer.from("just text").toString("base64")]),
      ...maybe(0.3, () => ({ extra: { path: pick(["a.png", "/etc/passwd", ""]), parents: ["art_none"] } })),
    }),
    inputs: () => ({
      refs: several(3, () => ({
        ...pick([{ name: pick(FINDINGS) }, { kind: "finding" }, {}]),
        ...maybe(0.3, () => ({ required: true })),
      })),
    }),
    child,
    ask: () => ({ question: pick(QUESTIONS), options: OPTIONS }),
    builtin: () => ({ node: builtin(true) }),
    events: () => ({}),
    log: () => ({
      level: pick(["debug", "info", "warn", "error"]),
      message: pick(WORDS),
      ...maybe(0.5, () => ({ fields: fields() })),
    }),
    together: () => ({ calls: several(4, () => made(read)) }),
  };
  const made = (kinds) => {
    const call = pick(Object.keys(kinds));
    return { call, ...kinds[call]() };
  };
  const end = () => {
    const completed = () => ({
      kind: "completed",
      result: {
        data: fields(),
        ...maybe(0.1, () => ({ outcome: pick(["success", "failure"]), message: pick(WORDS) })),
        ...maybe(0.1, () => ({ choice: "yes" })),
        ...maybe(0.05, () => ({ artifactIds: ["art_none"] })),
      },
    });
    const failed = () => ({
      kind: "failed",
      error: {
        code: pick(["MADE_UP", "NOT_FOUND", ""]),
        message: pick(WORDS),
        ...maybe(0.4, () => ({ details: fields() })),
      },
      ...maybe(0.6, () => ({ retryable: chance(0.7) })),
      ...maybe(0.4, () => ({ effect: pick(["none", "repeatable"]) })),
    });
    const paused = () => ({ kind: "paused", reason: pick(WORDS), ...maybe(0.5, () => ({ details: fields() })) });
    if (chance(0.65)) return completed();
    return pick([failed, failed, paused, () => ({ throws: pick(THROWN) })])();
  };
  const plays = (most) => ({
    type: "custom:plays",
    calls: Array.from({ length: 1 + upTo(most) }, () => made(chance(0.4) ? read : write)),
    ends: [end(), ...several(2, end)],
    ...maybe(0.4, () => ({ maxAttempts: 1 + upTo(2) })),
  });
  const NODES = {
    plays: () => plays(5),
    own: () => builtin(),
    written: () => ({
      type: "agent",
      agent: { id: "scripted" },
      prompt: "Write a note about {{ vars.topic }}.",
      produces: [{ kind: "note", name: pick(FINDINGS), path: ".orrery/made/{{ run.id }}.md" }],
      completion: { maxFollowUps: upTo(2), maxAttempts: 1 },
    }),
    turns: () => ({ type: "loop", mode: "forEach", items: "vars.list", body: { graph: line({ inner: plays(1) }) } }),
  };
  const kinds = ["plays", "plays", "plays", "own", "written", "turns"];
  const workflows = Array.from({ length: COUNT }, (_, index) => {
    const id = `made-${index + 1}`;
    const nodes = ["one", "two", "three"].slice(0, 1 + upTo(2)).map((name) => [name, NODES[pick(kinds)]()]);
    return workflow(id, Object.fromEntries(nodes), { [`is-${id}`]: true });
  });

  const gates = Object.keys(STRICTER).flatMap((event) =>
    several(2, () => ({
      event,
      ...maybe(0.8, () => ({
        options: { id: `${event}-${upTo(9)}`, ...maybe(0.5, () => ({ retainReason: chance(0.8) })) },
      })),
    })),
  );
  for (const gate of gates) {
    const say = () =>
      answer(
        chance(0.75)
          ? pick([undefined, undefined, { decision: "continue" }])
          : pick(chance(0.6) ? STRICTER[gate.event] : NONSENSE),
      );
    const runs = some(workflows, 0.6).flatMap(({ id }) => [
      [id, [say(), say(), say()]],
      ...(chance(0.3) ? [[`${id}/`, [say()]]] : []),
    ]);
    gate.answers = Object.fromEntries(runs);
  }
  const observers = [...WATCHED, ...some(WATCHED, 0.2)].map((event) => ({
    event,
    answers: [answer(pick(VALUES)), answer(), answer()],
  }));
  const risk = (key) => ({
    ...{ key, title: `Risk of ${key}`, description: pick(WORDS), category: pick(["technical", "schedule", "other"]) },
    ...{ likelihood: 1 + upTo(4), impact: 1 + upTo(4), triggers: [], affects: [], mitigatedBy: [] },
  });
  const signal = () =>
    pick([
      undefined,
      {},
      { risks: several(2, () => risk(pick(["late", "odd"]))) },
      { issues: ["It is odd."] },
      "risks",
      7,
    ]);
  // The TypeScript tells of any other as "undefined".
  const errors = THROWN.filter(({ kind }) => kind);
  return {
    workflows,
    plugin: {
      gates,
      observers,
      signals: several(2, () => Object.fromEntries(FINDINGS.map((name) => [name, answer(signal(), errors)]))),
      around: some(["set", "decision", "loop", "gate"], 0.4).map((type) => ({
        type,
        ...maybe(0.5, () => ({ adds: fields() })),
      })),
      ...maybe(0.5, () => ({
        checks: [
          { value: undefined },
          { value: {} },
          { value: { warnings: [{ path: ".calls", message: "It talks." }, { message: "Oh." }] } },
        ],
      })),
      ...maybe(0.6, () => ({
        people: Object.fromEntries(
          QUESTIONS.map((question) => [
            question,
            answer(pick(["approve", "approve", "reject", "perhaps", undefined, ""])),
          ]),
        ),
      })),
    },
  };
}

const { workflows, plugin } = madeUp(seeded(SEED));
const LITTLE = [
  workflow("little-1", { note: { type: "set", vars: { heard: "=vars.topic" } } }),
  workflow("little-2", {
    no: {
      type: "custom:plays",
      calls: [{ call: "names" }],
      ends: [{ kind: "failed", error: { code: "LITTLE", message: "No." } }],
    },
  }),
];

export function prepare(workspace) {
  const files = [...LITTLE, ...workflows].map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  writeFileSync(join(workspace, "plugin.mjs"), PLUGIN);
  writeFileSync(join(workspace, "made-up.json"), JSON.stringify(plugin, undefined, 2));
  const playbook = join(workspace, "demo-playbook.yaml");
  const kinds = `kinds:\n  note: ${JSON.stringify([{ body: "Note {n}." }])}\n`;
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, kinds));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^plugins: \[\]\n/m, `plugins: [${JSON.stringify(join(workspace, "plugin.mjs"))}]\n`),
  );
}

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

/** The observers are told of a run's last events when it is over already. */
async function toldAll(workspace) {
  const told = join(workspace, "told");
  const sizes = () => readdirSync(told).map((name) => statSync(join(told, name)).size);
  let [at, last] = [Date.now(), ""];
  while (Date.now() - at < 700) {
    const now = String(sizes());
    if (now !== last) [at, last] = [Date.now(), now];
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export async function session(opened) {
  const daemon = await opened.start();
  const { call, must, until } = daemon;
  await call("workflows.list", {});
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const [item] = (await must("items.list", { planId })).items;
  for (const [index, { id: workflowId }] of workflows.entries()) {
    const more = index % 3 === 0 ? { workItemId: item.id } : {};
    const { result } = await call("runs.admit", { workflowId, idempotencyKey: `made-up-${workflowId}`, ...more });
    if (result?.state !== "accepted") continue;
    const { runId } = result;
    // One that parks is asked to go on twice.
    for (let time = 0; time < 3; time++) {
      // By its status it waits as well when it was only just admitted, and while the plugin answers a question of it.
      await rest(daemon, runId, 30_000);
      const { result: at } = await call("runs.get", { runId });
      if (over(at)) break;
      await call(time < 2 ? "runs.resume" : "runs.cancel", { runId });
    }
    const { result: at } = await until("runs.get", { runId }, over, 30_000);
    await call("runs.events", { runId });
    for (const childId of (at?.steps ?? []).flatMap(({ childRunIds }) => childRunIds ?? []))
      await call("runs.events", { runId: childId });
  }
  await call("plan.get", { planId });
  await call("risks.list", { planId });
  await toldAll(opened.workspace);
  await daemon.stop();
}
