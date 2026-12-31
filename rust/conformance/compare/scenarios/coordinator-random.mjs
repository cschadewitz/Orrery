/**
 * An agent that calls any tool of the coordinator with what a seed makes up from the tool's own schema and from what it
 * was answered before, valid or a little wrong, and a person who decides, answers, cancels and restarts in between.
 * `COORDINATOR_SEEDS=10-19` plays others, and `COORDINATOR_STEPS=<n>` longer ones.
 */
import { readFileSync } from "node:fs";
import { calls, heard, person, prepareCoordinator, starts, still, talk, withoutExtras } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";
import { seeded } from "../random.mjs";

export const about = "tool calls and decisions made up at random, over a coordinator's threads";
export const env = everyFeature;

const [FIRST, LAST = FIRST] = (process.env.COORDINATOR_SEEDS ?? "1-4").split("-").map(Number);
const STEPS = Number(process.env.COORDINATOR_STEPS ?? 30);

export const prepare = (workspace, home) =>
  prepareCoordinator(workspace, home, { maxLiveSessions: 2, summaryAfterChars: 20_000 });

const SPEC = JSON.parse(
  readFileSync(new URL("../../../../packages/protocol/fixtures/agent-ui-v1/valid/minimal.json", import.meta.url)),
);

/** Under which names an id or a word of an answer is asked for again. */
const ASKED_AS = {
  run: ["runId", "runs"],
  plan: ["planId"],
  item: ["itemId"],
  step: ["stepRunId"],
  req: ["requestId"],
  art: ["artifactId"],
  view: ["viewId"],
  vev: ["addresses"],
  msg: ["messageIds", "inReplyTo"],
  ppt: ["to"],
  retry: ["operationId"],
  ct: ["continuationId"],
  nextCursor: ["cursor"],
  workflowRevision: ["expectedWorkflowRevision"],
  configGeneration: ["expectedConfigGeneration"],
  workflowId: ["workflowId", "workflows"],
};
const WORDS = ["a", "compare", "fresh", "Zoë", "\u{1f680} up", "x".repeat(129), "", " ", "../up", "0", "a-b", "null"];
const OPS = [
  { op: "setWorkflow", name: "Renamed" },
  { op: "setWorkflow", description: "By hand\nin two lines" },
  { op: "removeNode", id: "ask" },
  { op: "setNode", id: "ask", node: { type: "gate", question: "Really?" } },
];

/** What a conversation is mostly about, one after the other: such tools need what the one before them made. */
const SUBJECTS = [
  /_draft$|dry_run/,
  /_ui_/,
  /mandate|_run$|start_workflow/,
  /approval|input|admission|continu|message|control/,
];

/** Values for the tools' schemas. `learn` takes what an answer held, to be asked for again. */
function maker(random) {
  const { chance, upTo, pick } = random;
  const known = new Map();
  const add = (key, value) => {
    const values = known.get(key) ?? known.set(key, []).get(key);
    if (!values.includes(value)) values.push(value);
  };
  const learn = (text) => {
    const plain = text.replaceAll("\\", "");
    for (const [, value] of plain.matchAll(/"(?:draftR|currentR|r)evision":(\d+)/g)) {
      add("revision", Number(value));
      add("expectedRevision", Number(value));
    }
    for (const [, key, value] of plain.matchAll(/"(\w+)":"([^"]{1,600})"/g))
      for (const name of [...(ASKED_AS[key] ?? [key]), ...(ASKED_AS[/^([a-z]+)_/.exec(value)?.[1]] ?? [])])
        add(name, value);
  };
  /** Those of `values` that `schema` allows, most of the time. */
  const allowed = (values, { pattern, minLength = 0, maxLength = 60 }) => {
    const fits = values.filter(
      (text) =>
        typeof text === "string" &&
        text.length >= minLength &&
        text.length <= maxLength &&
        (!pattern || new RegExp(pattern, "u").test(text)),
    );
    return fits.length > 0 && chance(0.97) ? fits : values;
  };
  const make = (schema, key) => {
    const { type, anyOf, oneOf, enum: names, items, properties = {}, required = [] } = schema;
    if ("const" in schema) return schema.const;
    if (names) return pick(names);
    if (anyOf ?? oneOf) return make(pick(anyOf ?? oneOf), key);
    if (key === "workflowId" && chance(0.5)) return "compare";
    if (key === "spec") return { ...SPEC, title: pick(["One", "Two", ""]) };
    if (key === "ops" && chance(0.7)) return [pick(OPS)];
    if (type === "object") {
      // Most reads are about a run, and few about another daemon.
      const often = { runId: 0.8, daemon: 0.02, until: 0.8, runs: 0.8 };
      const own = Object.entries(properties).filter(([name]) => required.includes(name) || chance(often[name] ?? 0.2));
      const made = own.map(([name, one]) => [name, make(one, name)]);
      if (schema.additionalProperties && chance(0.4)) made.push([pick(["topic", "x", "a b"]), make({}, "")]);
      return Object.fromEntries(made);
    }
    if (type === "array") {
      const { minItems = 0, maxItems = 3 } = schema;
      const length = Math.min(maxItems, minItems + upTo(2));
      const made = Array.from({ length }, () => make(items ?? {}, key === "ops" ? "op" : key));
      // Hardly any list may name the same thing twice.
      return chance(0.1) ? made : made.filter((one, at) => made.indexOf(one) === at);
    }
    if (type === "integer" || type === "number") {
      const values = known.get(key) ?? [];
      if (values.length > 0 && chance(0.8)) return values.at(-1);
      const { exclusiveMinimum: above, minimum = above === undefined ? 0 : above + 1, maximum = 2 ** 53 - 1 } = schema;
      return chance(0.1) ? pick([minimum - 1, maximum, maximum + 1, 1.5]) : Math.min(maximum, minimum + upTo(5));
    }
    if (type === "boolean") return chance(0.5);
    if (type === "string") {
      const values = allowed(known.get(key) ?? [], schema);
      // Most often what was named last.
      if (values.length > 0 && chance(0.9)) return chance(0.5) ? values.at(-1) : pick(values);
      const [, prefix, length] = /^\^(\w+_)\[[^\]]+\]\{(\d+)\}\$$/.exec(schema.pattern) ?? [];
      return prefix && chance(0.9) ? prefix + "0".repeat(length) : pick(allowed(WORDS, schema));
    }
    return pick([1, "text", null, true, [1, "two"], { slug: "made-up", title: "Made up" }]);
  };
  /** `args`, a little wrong. */
  const spoil = (args) => {
    const key = pick(Object.keys(args).concat("nothing"));
    const { [key]: _, ...rest } = args;
    return pick([
      rest,
      { ...args, [key]: null },
      { ...args, [key]: 7 },
      { ...args, [key]: { [key]: args[key] } },
      [args],
    ]);
  };
  return { learn, make: (schema) => (chance(0.1) ? spoil(make(schema)) : make(schema)) };
}

export async function session(opened) {
  const { home, record, transcript } = opened;
  const start = await person(opened);
  let current = await start();
  const daemon = () => current;

  for (let seed = FIRST; seed <= LAST; seed++) {
    const random = seeded(seed);
    const { chance, pick } = random;
    const { learn, make } = maker(random);
    const { thread } = await current.must("coordinator.threads.open", { title: `Seed ${seed}` });
    const threadId = thread.id;
    const { play, settled } = talk({ daemon, home, threadId, transcript });
    const { tools } = await current.must("coordinator.tools.list", { threadId });
    const about = tools.filter(({ name }) => SUBJECTS[seed % SUBJECTS.length].test(name));
    const { views } = await current.must("ui.views.list", {});
    learn(JSON.stringify([await still(current), views]));

    const does = {
      async tool() {
        const { name, inputSchema } = pick(chance(0.6) ? about : tools);
        let args = make(inputSchema);
        if (name === "start_workflow" && chance(0.7)) args = await starts(current, `seed-${seed}`);
        const { messages } = await play(calls(name, args), `${name} ${JSON.stringify(args)}`.slice(0, 2_000));
        learn(JSON.stringify(messages.at(-1) ?? ""));
        if (messages.at(-1)?.text.includes("Waiting for approval") && chance(0.6)) await does.decide();
      },
      async decide() {
        const { actions } = await current.must("coordinator.actions.list", { threadId });
        const waiting = actions.filter(({ status }) => status === "proposed");
        const action = pick(waiting.length > 0 && chance(0.9) ? waiting : actions);
        if (!action) return;
        const argsDigest = chance(0.9) ? action.argsDigest : `sha256:${"0".repeat(64)}`;
        const decision = chance(0.75) ? { decision: "approve", argsDigest } : { decision: "deny" };
        await current.call("coordinator.actions.decide", { threadId, actionId: action.id, ...decision });
        await current.until("coordinator.actions.list", { threadId }, ({ actions: all }) =>
          all.every(({ status }) => status !== "approved"),
        );
        await still(current);
        const { messages } = await settled();
        learn(JSON.stringify(messages));
      },
      async answer() {
        const { inputs } = await current.must("inputs.list", {});
        const input = pick(inputs.filter(({ options }) => options?.length > 0));
        if (!input) return;
        await current.call("inputs.answer", { requestId: input.id, optionId: pick(input.options).id });
        await still(current);
      },
      async cancel() {
        const { runs } = await current.must("runs.list", {});
        const run = pick(runs.filter(({ status }) => !["succeeded", "failed", "cancelled"].includes(status)));
        if (run) await current.call("runs.cancel", { runId: run.id });
        await still(current);
      },
      async revoke() {
        const { mandates } = await current.must("coordinator.mandates.list", { threadId });
        const mandate = pick(mandates);
        if (mandate) await current.call("coordinator.mandates.revoke", { threadId, mandateId: mandate.id });
      },
      stop: () => current.call("coordinator.stop", {}),
      async restart() {
        await current.stop(pick(["SIGTERM", "SIGKILL"]));
        current = await start();
        await still(current);
      },
    };
    for (let i = 0; i < STEPS; i++) {
      const what = chance(0.7) ? "tool" : pick(["decide", "decide", "decide", "answer", "cancel", "revoke", "stop"]);
      await does[chance(0.03) ? "restart" : what]();
      await settled();
    }
    record("what the agent was told", heard(home));
    if (chance(0.7)) {
      await current.must("coordinator.threads.close", { threadId, reason: "done" });
      withoutExtras(transcript.at(-1).value.body.result);
    }
  }
  await current.stop();
}
