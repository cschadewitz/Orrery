/**
 * Hooks (the `hooks` flag) made up at random: several at once, of the daemon, a workflow and a step, with any
 * events, matchers, payloads and answers, over workflows made up as well. `HOOKS_SEED=<n>` makes up others,
 * `HOOKS=<n>` more.
 */
import {
  cut,
  first,
  hooked,
  hookedEnv,
  http,
  runToItsEnd,
  says,
  set,
  trustHooks,
  withWeb,
  writeHooks,
  written,
} from "../hooked.mjs";
import { seeded } from "./plans-random.mjs";

export const about = "hooks of every scope, event, matcher and answer, all made up at random";
export const env = hookedEnv;

const [SEED, COUNT] = [Number(process.env.HOOKS_SEED ?? 1), Number(process.env.HOOKS ?? 24)];

const STEP = ["node", "nodeType", "agent", "host"];
const CALL = ["tool", "kind", "agent", "node"];
/** The events by what they take in a matcher, beside `workflow`, which only a hook of the daemon names. */
const GATES = {
  "run.admit": ["origin"],
  "step.pre": STEP,
  "prompt.pre": [...STEP, "followUp"],
  "step.completing": ["node", "agent", "artifactKind"],
};
const TOOL_GATES = { "tool.pre": [...CALL, "allowed"], "permission.request": CALL };
const WATCHED = {
  "run.started": [],
  "run.paused": [],
  "run.resumed": [],
  "run.finished": ["outcome"],
  "step.started": ["node"],
  "step.waiting": ["node"],
  "step.finished": ["node", "ended"],
  "node.transition": ["from", "to"],
  "agent.session.opened": ["agent", "host"],
  "agent.session.closed": ["agent", "host"],
  "tool.post": ["tool", "kind", "status"],
  "input.opened": ["asks"],
  "input.answered": ["asks"],
  "artifact.recorded": ["kind", "name"],
};
const EVENTS = { ...GATES, ...TOOL_GATES, ...WATCHED };
/** These happen outside of any step, so a step's own hook cannot name them. */
const OF_A_RUN = /^(run\.|node\.transition)/;
const WITHOUT_WORKFLOW = /^(agent\.session|tool\.post|input\.|artifact\.)/;

/** What a matcher may say of each field: a name, a glob, and what never comes. */
const VALUES = {
  workflow: ["random-1", "random-*", "*2", "*", "other"],
  node: ["one", "tw*", "*e*", "end", "*", "nobody"],
  nodeType: ["set", "agent", "gate", "s*", "*"],
  agent: ["scripted", "script*", "*", "none"],
  host: ["local", "*", "l*l", "box"],
  artifactKind: ["hooked-note", "*note", "other"],
  tool: ["*", "Write*", "*file*", "Bash"],
  kind: ["edit", "*", "e*", "execute", "hooked-note"],
  name: ["hooked-note", "*-*", "x"],
  from: ["start", "one", "*"],
  to: ["end", "tw*", "*"],
};
const FIXED = {
  origin: ["local", "trigger"],
  allowed: ["allow", "ask"],
  outcome: ["success", "failure"],
  ended: ["completed", "failed", "skipped"],
  status: ["completed", "failed"],
  asks: ["decision", "permission", "question"],
};
/** A field that goes by another name above, because its values are others at that event. */
const NAMES = { allowed: "decision", ended: "status", asks: "kind" };

const FINE = [{}, "", { decision: "continue" }, { decision: "continue", reason: "Fine by me." }];
const NONSENSE = [says("", 500), says("fine"), cut, says({ decision: "allow" }), says({ more: 1 }), says("", 302)];
/** What each gate may answer that makes a difference. */
const STRICTER = {
  "run.admit": [{ decision: "block", reason: "Not today." }, { decision: "block" }],
  "step.pre": [{ decision: "block", reason: "Not this step." }],
  "prompt.pre": [{ context: "Be brief." }, { context: "é".repeat(1500) }, { decision: "block" }],
  "step.completing": [{ decision: "retry", reason: "Say more." }, { decision: "fail" }, { decision: "retry" }],
  "tool.pre": [{ decision: "ask", reason: "Look." }, { decision: "deny", reason: "No." }, { decision: "ask" }],
  "permission.request": [{ note: "Mind the gap." }, { decision: "deny" }, { note: "n".repeat(500) }],
};

const line = (nodes) => {
  const { start, edges, nodes: all } = hooked("body", nodes, []);
  return { start, edges, nodes: all };
};

function madeUp({ chance, upTo, pick, some, maybe }) {
  const answers = {};
  let made = 0;

  /** A hook of `scope` on some of `events`. */
  const hook = (scope, events, at) => {
    const names = Object.keys(events).filter((name) => scope !== "node" || !OF_A_RUN.test(name));
    const chosen = pick(names);
    // Only those that watch are told of several events: what one answers is meant for one gate.
    const several = chosen in WATCHED && chance(0.5) ? some(names, 0.3).filter((name) => name in WATCHED) : [];
    const event = several.length > 1 ? several : chosen;
    const all = [event].flat();
    const shared = EVENTS[all[0]].filter((field) => all.every((name) => EVENTS[name].includes(field)));
    const fields = [
      ...shared.filter((field) => field !== "node" || scope !== "node"),
      ...(scope === "daemon" && !all.some((name) => WITHOUT_WORKFLOW.test(name)) ? ["workflow"] : []),
    ];
    const value = (field) => {
      if (field === "followUp") return chance(0.5);
      const list = FIXED[field] ?? VALUES[field];
      return chance(0.3) ? [...new Set([pick(list), pick(list)])] : pick(list);
    };
    const match = Object.fromEntries(some(fields, 0.35).map((field) => [NAMES[field] ?? field, value(field)]));
    const id = `${scope}-${++made}${chance(0.06) ? "-untrusted" : ""}`;
    const path = `${at}-${id}`;
    const fine = says(pick(FINE));
    const watches = chosen in WATCHED;
    if (chance(watches ? 0.9 : 0.6)) answers[path] = fine;
    else if (watches) answers[path] = first(pick([says("", 503), cut]), fine);
    else if (chance(0.4)) answers[path] = pick(NONSENSE);
    else answers[path] = first(says(pick(STRICTER[chosen])), chance(0.5) ? fine : pick(NONSENSE));
    return {
      id,
      event,
      ...(Object.keys(match).length > 0 && { match }),
      http: http(
        path,
        maybe(0.2, () => ({ signingKey: { secret: "hook-key" } })),
      ),
      ...(chosen in GATES && maybe(0.5, () => ({ onFailure: pick(["block", "continue", "continue"]) }))),
      ...maybe(0.25, () => ({ payload: pick(["summary", "full", "full"]) })),
      ...maybe(0.15, () => ({ enabled: chance(0.4) })),
      ...maybe(0.2, () => ({ timeout: 5 + upTo(5) })),
    };
  };
  const hooks = (scope, events, most, at) => Array.from({ length: upTo(most) }, () => hook(scope, events, at));

  const workflow = (_, index) => {
    const id = `random-${index + 1}`;
    // A gate may end a run right after the note of what an agent was allowed, which both daemons lose then.
    const tools = chance(0.35);
    const events = tools ? { ...TOOL_GATES, ...WATCHED } : { ...GATES, ...WATCHED };
    const kinds = {
      set: () => set,
      gate: () => ({ type: "gate", question: "Go on?" }),
      agent: () => written("hooked-note", chance(0.7)),
      loop: () => ({ type: "loop", mode: "forEach", items: "['a', 'b']", body: { graph: line({ inner: set }) } }),
      ...(tools && { allowed: () => written("allowed", false), asked: () => written("asked", false) }),
    };
    const names = ["one", "two", "three"].slice(0, 1 + upTo(2));
    const nodes = Object.fromEntries(
      names.map((name) => {
        const kind = tools && name === "one" ? pick(["allowed", "asked"]) : pick(Object.keys(kinds));
        const own = kind === "loop" ? [] : hooks("node", events, 2, id);
        return [name, { ...kinds[kind](), ...(own.length > 0 && { hooks: own }) }];
      }),
    );
    const rest = tools ? { rest: written("hooked-note") } : {};
    return { ...hooked(id, { ...nodes, ...rest }, hooks("workflow", events, 5, id)), tools };
  };
  const workflows = Array.from({ length: COUNT }, workflow);
  const daemon = Array.from({ length: 5 }, () => hook("daemon", WATCHED, "all"));
  return { workflows, daemon, answers };
}

const { workflows, daemon: ofTheDaemon, answers } = madeUp(seeded(SEED));
const definitions = workflows.map(({ tools: _, ...definition }) => definition);

export const prepare = (workspace, home) => writeHooks(workspace, home, { workflows: definitions, hooks: ofTheDaemon });

/**
 * What came of every delivery of a run once all are settled. They are listed by when something last happened to
 * them, and several happen in the same millisecond.
 */
async function outcomes({ call }, runId) {
  for (const end = Date.now() + 30_000; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const { deliveries } = (await call("hooks.deliveries.list", { runId }, { quiet: true })).result;
    if (Date.now() < end && deliveries.some(({ state }) => state === "pending" || state === "running")) continue;
    const plain = ({ hookRef, event, state, reasonCode, attempts, completion }) =>
      [hookRef, event, state, reasonCode, attempts, completion].join(" ");
    return deliveries.map(plain).sort();
  }
}

/**
 * What the web was sent, by event: a hook that watches several is told of one while another is on its way, and
 * of what a loop does in the runs of its turns beside the loop's own. A step that waits for its agent has none
 * yet, but the daemon looks when it tells of it, and that may be later.
 */
function byEvent(sent) {
  for (const { event } of Object.values(sent).flat())
    if (/^step\.(started|waiting)$/.test(event.event))
      for (const late of ["agentId", "hostId"]) delete event.step[late];
  const key = ({ event: { event, run, step, at } }) =>
    [run?.workflowId, event, step?.nodeId, step?.attempt, at].join(" ");
  const order = (a, b) => (key(a) < key(b) ? -1 : 1);
  return Object.fromEntries(Object.entries(sent).map(([hook, all]) => [hook, all.sort(order)]));
}

export const session = (opened) =>
  withWeb(opened, definitions, answers, async (web) => {
    const daemon = await opened.start();
    await trustHooks(daemon, /-untrusted$/);
    for (const { id, tools } of workflows) {
      const runId = await runToItsEnd(daemon, id, { log: !tools });
      if (runId) opened.record(`what came of ${id}`, await outcomes(daemon, runId));
      opened.record(`the web was asked: ${id}`, byEvent(web.drain()));
    }
    await daemon.call("hooks.list", {});
    await daemon.stop();
  });
