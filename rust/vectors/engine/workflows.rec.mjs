/**
 * Workflows made up at random, run by the whole engine over stores in memory: every event that each run
 * and each of its children writes, and the state they end in. `custom:probe` stands for the steps that do
 * something; a crash is a store that stops answering, after which another orchestrator goes on.
 */
import { AgentRegistry } from "@orrery/agents";
import {
  FakeClock,
  needsEffectReview,
  parseWorkflow,
  TemplateRegistry,
  WorkflowGraphSchema,
  WorkflowRegistry,
} from "@orrery/core";
import { builtinExecutors, LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { InMemoryEventStore, memoryStores, ProtectedEventStore } from "@orrery/store";
import { agentsThat, withPrompts } from "./agents.mjs";
import { workflows } from "./workflows.mjs";

/* ---- running ---- */

const never = new Promise(() => {});

const targetOf = ({ target }) =>
  target.graph ? { ...target, graph: WorkflowGraphSchema.parse(target.graph) } : target;

/** What `custom:probe` does: the entry of its `script` for this attempt, or the last. */
function probe(orchestrator, cancels) {
  return {
    type: "custom:probe",
    async execute(ctx) {
      const { script } = ctx.node;
      const data = {};
      const artifactIds = [];
      for (const action of script[Math.min(ctx.step.attempt, script.length) - 1]) {
        if (action.do === "vars") await ctx.emit({ type: "vars.set", payload: { vars: action.vars } });
        if (action.do === "evaluate") data[action.as] = (await ctx.evaluate(action.expr)) ?? "undefined";
        if (action.do === "render") data[action.as] = await ctx.render(action.body);
        if (action.do === "artifact") {
          const { name, kind, content } = action;
          artifactIds.push((await ctx.recordArtifact({ name, kind, path: "", required: true }, content)).id);
        }
        if (action.do === "inputs") {
          const found = await ctx.resolveInputs(action.refs);
          data[action.as] = found.map((one) => (one ? [one.name, one.version, one.data] : "nothing"));
        }
        if (action.do === "child") {
          const { run } = await ctx.runChild(targetOf(action), { vars: action.vars, branch: action.branch });
          data[action.as] = [run.status, run.outcome ?? "none", run.vars];
        }
        if (action.do === "cancel") {
          const { id, parentRunId } = ctx.run.state.run;
          const cancelled = orchestrator().cancel(action.parent ? (parentRunId ?? id) : id, "Enough.");
          cancels.push(cancelled.catch(() => undefined));
        }
        if (action.do === "throw") throw new Error(action.message);
        if (action.do === "pause") return { kind: "paused", reason: action.reason, details: { data } };
        if (action.do === "fail") {
          const { code, message, retryable, effect } = action;
          return { kind: "failed", error: { code, message, details: data }, retryable, ...(effect && { effect }) };
        }
        if (action.do === "finish")
          return {
            kind: "completed",
            result: { artifactIds, ...action.result, data: { ...data, ...action.result.data } },
          };
      }
      return { kind: "completed", result: { artifactIds, data } };
    },
  };
}

/**
 * Stores that keep the text of what they are given, as files do: nothing that is `undefined`, and nothing that
 * changes later.
 */
function storesOf(clock) {
  const stores = memoryStores(clock);
  const text = (value) => JSON.parse(JSON.stringify(value));
  const written = new InMemoryEventStore(clock);
  const append = async (event) => ({ ...(await written.append(text(event))), payload: event.payload });
  const putInputs = (inputs) => stores.execution.putInputs(text(inputs));
  const putPayload = (ref, input) => stores.execution.putPayload(ref, text(input));
  const execution = instead(stores.execution, { putInputs, putPayload });
  const events = new ProtectedEventStore(instead(written, { append }), execution, stores.workflows);
  return { ...stores, events, execution };
}

/** `store` with some of its methods replaced. */
const instead = (store, methods) =>
  new Proxy(store, {
    get: (target, name) => {
      if (Object.hasOwn(methods, name)) return methods[name];
      const value = target[name];
      if (typeof value !== "function") return value;
      const own = value.bind(target);
      // The reader of a file has its own copy too.
      return String(name).startsWith("read") ? async (...args) => structuredClone(await own(...args)) : own;
    },
  });

/** `stores` as a process sees them that dies at its `crash.at`th event: before it is kept, or before it is told. */
function dying(stores, crash, died) {
  let left = crash.at;
  const { events } = stores;
  const append = async (event) => {
    left--;
    if (left < 0 || (left === 0 && !crash.kept)) {
      died();
      return never;
    }
    const kept = await events.append(event);
    if (left > 0) return kept;
    died();
    return never;
  };
  return { ...stores, events: instead(events, { append }) };
}

/** The option that a number picks, or a word that may be none of them. */
const answerTo = ({ options }, answer) =>
  typeof answer === "number" && options.length > 0 ? options[answer % options.length].id : String(answer);

const told = (error) => ({ code: error.code ?? "INTERNAL", message: error.message });

/** What a step may name in place of a prompt, some of it in a pack. */
const TEMPLATES = {
  ask: "Ask about {{ vars.word }}, {{ vars.n }}.\n{{> tail}}",
  look: "Look at {{#each inputs as input}}{{ input.name }}: {{ input.content }}{{/each}} for {{ run.workflowId }}.",
  tail: "In the end: {{ vars.list }}",
  "brisk/ask": "Quick: {{ vars.word }}. {{> tail}}",
  "brisk/tail": "Done, {{ step.attempt }}.",
};

export async function play({ workflows, vars, answers, turns, crash, ...wide }) {
  const registry = new WorkflowRegistry();
  for (const definition of workflows) registry.register(parseWorkflow(JSON.stringify(definition)));
  const clock = new FakeClock();
  const templates = new TemplateRegistry();
  for (const [id, body] of Object.entries(TEMPLATES)) templates.registerSource(body, id);
  let orchestrator;
  let cancels;
  let runId;
  const actor = wide.actor;
  const agents =
    turns &&
    agentsThat(turns, (of, id) => {
      const cancelled = orchestrator.cancel(of === "main" ? (runId ?? id) : id, "Never mind.", actor);
      cancels.push(cancelled.catch(() => undefined));
    });
  let stores = storesOf(clock);
  const make = (stores) => {
    const own = [];
    cancels = own;
    const executors = builtinExecutors();
    const made = new Orchestrator({
      stores,
      agents: agents ? agents.registry(clock) : new AgentRegistry(),
      ...(agents && { sessionFactory: agents.open, artifactWatchPollMs: 5 }),
      workflows: registry,
      templates,
      workspaceProvider: new LocalWorkspaceProvider("/work"),
      humanInput: new PausingHumanInput(),
      executors,
      clock,
    });
    executors.register(probe(() => made, own));
    return made;
  };
  let death;
  /** The next process, which dies if there is a crash left for it. */
  const crashes = [crash, wide.crashAgain];
  const next = () => {
    const crash = crashes.shift();
    let died;
    death = crash && new Promise((resolve) => (died = () => resolve("died")));
    orchestrator = make(crash ? dying(stores, crash, died) : stores);
  };
  next();
  const steps = [];
  /** One call of the orchestrator, unless its process dies under it. */
  const call = async (name, made) => {
    const settled = made.then(
      (value) => [name, value?.run ? value.run.status : "done"],
      (error) => [name, told(error)],
    );
    // A run ends before the cancel that ended it has reached the children.
    const own = cancels;
    const answer = settled.then(async (said) => (await Promise.all(own), said));
    const ended = await (death ? Promise.race([answer, death]) : answer);
    if (ended !== "died") return steps.push(ended);
    steps.push([name, "died"]);
    // What a dead process held is free once its leases have run out.
    stores = { ...stores, leases: memoryStores(clock).leases };
    next();
  };
  const { overrides, note } = wide;
  const started = orchestrator.startRun({ workflowId: "main", vars, overrides, actor });
  await call(
    "start",
    started.then((id) => void (runId = id)),
  );
  if (!runId) [runId] = await stores.events.listRuns();
  const pending = [...answers];
  const goOn = async (runId) => {
    await call("run", orchestrator.run(runId));
    for (let turn = 0; turn < 12; turn++) {
      const state = await orchestrator.getState(runId);
      if (["completed", "failed", "cancelled"].includes(state.run.status)) break;
      const [asked] = await orchestrator.pendingInputs();
      if (asked && pending.length > 0)
        await call(
          "answer",
          orchestrator.answer(asked.id, answerTo(asked, pending.shift()), undefined, note, undefined, actor),
        );
      for (const id of await family(stores, runId)) {
        const run = await orchestrator.getState(id);
        for (const step of run.stepOrder.map((id) => run.steps[id]).filter(needsEffectReview))
          await call("review", orchestrator.reviewEffect(id, step.id, "run-again", { note: "It did nothing." }));
      }
      await call("resume", orchestrator.resume(runId));
    }
  };
  if (runId) await goOn(runId);
  const runs = await story(stores, runId);
  if (runId && wide.recover !== undefined) {
    const { stepOrder } = await orchestrator.getState(runId);
    const checkpoint = wide.recover === "latest" ? undefined : stepOrder[wide.recover];
    let again;
    const recovered = orchestrator.startCheckpointAttempt({ runId, checkpoint, actor });
    await call(
      "recover",
      recovered.then((id) => void (again = id)),
    );
    if (again) await goOn(again);
    if (again) runs.push(...(await story(stores, again)));
  }
  if (!agents) return normal({ steps, runs });
  return normal({ steps, runs: runs.map((events) => withPrompts(events, agents.heard)), heard: agents.heard });
}

/** The run and its descendants, each in the order its parent started it. */
async function family(stores, runId) {
  const found = [runId];
  for (const { type, payload } of await stores.events.read(runId))
    if (type === "child.spawned" && !payload.resumed) found.push(...(await family(stores, payload.childRunId)));
  return found;
}

/** What each of them wrote. */
async function story(stores, runId) {
  const runs = [];
  for (const id of runId ? await family(stores, runId) : [])
    runs.push((await stores.events.read(id)).map(({ type, payload }) => ({ type, payload })));
  return runs;
}

/* ---- what may differ ---- */

const sorted = (value) => {
  if (Array.isArray(value)) return value.map(sorted);
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.keys(value)
      .sort()
      .map((key) => [key, sorted(value[key])]),
  );
};

/** Ids by the order in which they come up, no times, and the keys of every object in order. */
export function normal(value) {
  const ids = new Map();
  const named = (id) => {
    if (!ids.has(id)) ids.set(id, `${id.includes("_") ? id.slice(0, id.indexOf("_")) : "id"}#${ids.size}`);
    return ids.get(id);
  };
  const text = JSON.stringify(sorted(value))
    .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z/g, "<time>")
    .replace(/"(durationMs|waitedMs)":\d+/g, '"$1":0')
    .replace(/\b[a-z]+_[0-9A-HJKMNP-TV-Z]{26}|\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b/g, named)
    // A secret such as 0 or 1 is taken out of the time that every id begins with.
    .replace(/\b([a-z]+)_[0-9A-HJKMNP-TV-Z]*\[REDACTED\](?:[0-9A-HJKMNP-TV-Z]|\[REDACTED\])*/g, "$1_[REDACTED]");
  return JSON.parse(text);
}

/** As many as are kept; `MADE_UP_CASES` asks for more, to look further. */
const CASES = Number(process.env.MADE_UP_CASES ?? 100);

export default {
  run: {
    run: play,
    *cases({ random }) {
      for (let i = 0; i < CASES; i++) yield { input: workflows(random, { crash: i % 3 === 2 }) };
    },
  },
  agents: {
    run: play,
    *cases({ random }) {
      for (let i = 0; i < CASES; i++) yield { input: workflows(random, { crash: i % 3 === 2, agents: true }) };
    },
  },
  wide: {
    run: play,
    *cases({ random }) {
      const all = { agents: true, wide: true };
      for (let i = 0; i < CASES; i++) yield { input: workflows(random, { crash: i % 3 === 2, ...all }) };
    },
  },
};
