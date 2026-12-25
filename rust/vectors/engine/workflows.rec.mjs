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
  sha256,
  TemplateRegistry,
  WorkflowGraphSchema,
  WorkflowRegistry,
} from "@orrery/core";
import {
  builtinExecutors,
  dryRunReport,
  LocalWorkspaceProvider,
  Orchestrator,
  PausingHumanInput,
  startDryRun,
} from "@orrery/engine";
import { InMemoryEventStore, memoryStores, ProtectedEventStore } from "@orrery/store";
import { agentsThat, SKILLS, withPrompts } from "./agents.mjs";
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
        if (action.do === "bytes") {
          const { name, kind, mediaType, base64, path } = action;
          const spec = { name, kind, mediaType, path: "", required: true };
          const made = ctx.recordBinaryArtifact(spec, Buffer.from(base64, "base64"), path && { path });
          artifactIds.push((await made).id);
        }
        if (action.do === "inputs") {
          const found = await ctx.resolveInputs(action.refs);
          const shown = (one) => [one.name, one.version, one.data, ...(action.whole ? [one.content] : [])];
          data[action.as] = found.map((one) => (one ? shown(one) : "nothing"));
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

/** `stores` as a process sees them that dies at its `left.at`th event: before it is kept, or before it is told. */
function dying(stores, left, died) {
  const { events } = stores;
  const append = async (event) => {
    left.at--;
    if (left.at < 0 || (left.at === 0 && !left.kept)) {
      died();
      return never;
    }
    const kept = await events.append(event);
    if (left.at > 0) return kept;
    died();
    return never;
  };
  return { ...stores, events: instead(events, { append }) };
}

/** The option that a number picks, or a word that may be none of them. */
export const answerTo = ({ options }, answer) =>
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

/**
 * The processes of an installation, of which one runs at a time and each has one of the `crashes`, while there are
 * any. `open` answers the stores that outlive them, `from` what the agents were left with by an installation before.
 */
export function installation({ workflows, turns, actor, given }, crashes, open, from) {
  const registry = new WorkflowRegistry();
  for (const definition of workflows) registry.register(parseWorkflow(JSON.stringify(definition)));
  const clock = new FakeClock();
  const templates = new TemplateRegistry();
  for (const [id, body] of Object.entries(TEMPLATES)) templates.registerSource(body, id);
  let orchestrator;
  let cancels;
  const cancel = (of, id) => {
    const cancelled = orchestrator.cancel(of === "main" ? (here.runId ?? id) : id, "Never mind.", actor);
    cancels.push(cancelled.catch(() => undefined));
  };
  const agents = turns && agentsThat(turns, cancel, given, from);
  let stores = open(clock);
  const make = (stores) => {
    const own = [];
    cancels = own;
    const executors = builtinExecutors();
    const made = new Orchestrator({
      stores,
      agents: agents ? agents.registry(clock) : new AgentRegistry(),
      ...(agents && { sessionFactory: agents.open, artifactWatchPollMs: 5, ...agents.checks }),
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
  let left;
  /** The next process, which dies if there is a crash left for it. */
  const next = () => {
    const crash = crashes.shift();
    left = crash && { ...crash };
    let died;
    death = crash && new Promise((resolve) => (died = () => resolve("died")));
    orchestrator = make(crash ? dying(stores, left, died) : stores);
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
  const here = {
    /** The run that all others are part of. */
    runId: undefined,
    agents,
    steps,
    call,
    engine: () => orchestrator,
    stores: () => stores,
    /** What is left until the process dies. */
    left: () => left,
  };
  return here;
}

/** A limit on the agent turns of a run is for who has turned both of these on. */
export async function withLimits(work) {
  const flags = { ORRERY_INCUBATING: "one-off-workflows", ORRERY_EXPERIMENTAL: "coordinator" };
  const before = Object.keys(flags).map((name) => [name, process.env[name]]);
  Object.assign(process.env, flags);
  try {
    return await work();
  } finally {
    for (const [name, value] of before)
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
  }
}

export async function play(input) {
  const { vars, answers, crash, crashAgain, overrides, note, actor, recover, limit } = input;
  const here = installation(input, [crash, crashAgain], storesOf);
  const { agents, steps, call } = here;
  const started = here.engine().startRun({ workflowId: "main", vars, overrides, actor, turnLimit: limit });
  await call(
    "start",
    started.then((id) => void (here.runId = id)),
  );
  here.runId ??= (await here.stores().events.listRuns())[0];
  const { runId } = here;
  const pending = [...answers];
  const goOn = async (runId) => {
    await call("run", here.engine().run(runId));
    for (let turn = 0; turn < 12; turn++) {
      const state = await here.engine().getState(runId);
      if (["completed", "failed", "cancelled"].includes(state.run.status)) break;
      const [asked] = await here.engine().pendingInputs();
      if (asked && pending.length > 0)
        await call(
          "answer",
          here.engine().answer(asked.id, answerTo(asked, pending.shift()), undefined, note, undefined, actor),
        );
      for (const id of await family(here.stores(), runId)) {
        const run = await here.engine().getState(id);
        for (const step of run.stepOrder.map((id) => run.steps[id]).filter(needsEffectReview))
          await call("review", here.engine().reviewEffect(id, step.id, "run-again", { note: "It did nothing." }));
      }
      await call("resume", here.engine().resume(runId));
    }
  };
  if (runId) await goOn(runId);
  const runs = await story(here.stores(), runId);
  const limits = limit && (await limitsOf(here, runId));
  if (runId && recover !== undefined) {
    const { stepOrder } = await here.engine().getState(runId);
    const checkpoint = recover === "latest" ? undefined : stepOrder[recover];
    let again;
    const recovered = here.engine().startCheckpointAttempt({ runId, checkpoint, actor });
    await call(
      "recover",
      recovered.then((id) => void (again = id)),
    );
    if (again) await goOn(again);
    if (again) runs.push(...(await story(here.stores(), again)));
    if (again) limits?.push(...(await limitsOf(here, again)));
  }
  if (!agents) return normal({ steps, runs });
  const { heard } = agents;
  const kept = input.bodies && { bodies: await bodies(here.stores(), runs) };
  return normal({ steps, runs: runs.map((events) => withPrompts(events, heard)), heard, ...kept, limits });
}

/** What the run and each of its descendants has left of its turns. */
export async function limitsOf(here, runId) {
  const ids = runId ? await family(here.stores(), runId) : [];
  return Promise.all(ids.map((id) => here.engine().turnLimitState(id)));
}

/** What the store has for each artifact of a story, by its hash. */
export async function bodies(stores, runs) {
  const found = runs.flat().filter(({ type }) => type === "artifact.recorded");
  return Promise.all(found.map(async ({ payload }) => sha256(await stores.artifacts.bytes(payload.artifact.id))));
}

/** A dry run of the first workflow: its events, what is reported of it, and the prompts its agents would have got. */
export async function rehearse(input) {
  const { workflows, vars, overrides, actor, dry } = input;
  const { refused, ...given } = dry;
  const here = installation(input, [], storesOf);
  const definition = parseWorkflow(JSON.stringify(workflows[0]));
  const beforeDrive = async () => {
    if (refused) throw new Error("Nobody owns it.");
  };
  let handle;
  const request = { definition, vars, overrides, actor, ...given, beforeDrive };
  await here.call(
    "start",
    startDryRun(here.engine(), request).then((started) => void (handle = started)),
  );
  if (handle) await here.call("run", handle.done);
  const [runId] = handle ? [handle.runId] : await here.stores().events.listRuns();
  const report = runId && (await dryRunReport(here.engine(), runId));
  // Not the entries whose field names a secret was taken out of: see rust/DIFFERENCES.md.
  if (report) report.assumptions = report.assumptions.filter(({ assumption }) => assumption);
  const prompts = handle?.simulatedPrompts();
  // Which of the prompts a step had, in place of its hash: they hold ids.
  const hashes = prompts?.prompts.map(({ text }) => sha256(text)) ?? [];
  const runs = await story(here.stores(), runId);
  for (const { payload } of runs.flat()) {
    const data = payload.result?.data;
    if (data?.promptHash) data.promptHash = hashes.indexOf(data.promptHash);
  }
  return normal({ steps: here.steps, runs, report, prompts, heard: here.agents.heard });
}

/** The run and its descendants, each in the order its parent started it. */
export async function family(stores, runId) {
  const found = [runId];
  for (const { type, payload } of await stores.events.read(runId))
    if (type === "child.spawned" && !payload.resumed) found.push(...(await family(stores, payload.childRunId)));
  return found;
}

/** What each of them wrote. */
export async function story(stores, runId) {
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
    .replaceAll(SKILLS, "/skills")
    .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z/g, "<time>")
    .replace(/"(durationMs|waitedMs)":\d+/g, '"$1":0')
    .replace(/\b[a-z]+_[0-9A-HJKMNP-TV-Z]{26}|\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b/g, named)
    // A secret such as 0 or 1 is taken out of the time that every id begins with.
    .replace(/\b([a-z]+)_[0-9A-HJKMNP-TV-Z]*\[REDACTED\](?:[0-9A-HJKMNP-TV-Z]|\[REDACTED\])*/g, "$1_[REDACTED]");
  return JSON.parse(text);
}

/** `kept` cases; `MADE_UP_CASES` asks for more, to look further. `options` answers what a case is about. */
const group = (run, options, kept = 100) => ({
  run,
  *cases({ random }) {
    const cases = Number(process.env.MADE_UP_CASES ?? kept);
    for (let i = 0; i < cases; i++) yield { input: workflows(random, options(i)) };
  },
});
/** Every third process dies. */
const crash = (i) => i % 3 === 2;

export default {
  run: group(play, (i) => ({ crash: crash(i) })),
  agents: group(play, (i) => ({ crash: crash(i), agents: true })),
  wide: group(play, (i) => ({ crash: crash(i), agents: true, wide: true })),
  given: group(play, (i) => ({ crash: crash(i), agents: true, wide: true, given: true })),
  binary: group(play, (i) => ({ crash: crash(i), agents: true, wide: true, given: true, binary: true }), 60),
  // A limit on the agent turns of a run and the runs below it, which a person lets go on or stops.
  limited: group(
    (input) => withLimits(() => play(input)),
    (i) => ({ crash: crash(i), agents: true, wide: i % 2 === 1, given: i % 4 === 3, limited: true }),
  ),
  // What a dry run is given it refuses, mostly: it has no check of who may use a server or a skill.
  dry: group(rehearse, (i) => ({ agents: true, wide: true, given: i % 10 === 9, binary: true, dry: true })),
};
