/**
 * Steps whose work another daemon does, over SSH: workflows a seed makes up for both ends, the questions that come
 * from there and a person's answers, what is brought back, and what becomes of the step when somebody cancels,
 * answers or stops something there, when the way there is cut, and when this daemon is killed. The daemon at the
 * other end is the TypeScript one both times. What either end wrote down of each run is compared.
 */
import { join } from "node:path";
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { configure as withAgents, wait } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { seeded } from "../random.mjs";
import { SSHD } from "../ssh.mjs";
import { inOrder } from "../workspace.mjs";
import { graph, line } from "./runs-nodes.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about = "work that one daemon gives another over SSH, made up at random, cut off, cancelled and answered";
export const env = everyFeature;
export const programs = [SSHD];

const AGENT = fileURLToPath(new URL("../asking-agent.mjs", import.meta.url));
const SEEDS = Number(process.env.DELEGATION_SEEDS ?? 12);
export const FIRST = Number(process.env.DELEGATION_FIRST ?? 1);
/** Runs that are under way together: each waits for the other daemon most of its time. */
const AT_ONCE = 4;

// ---------------------------------------------------------------- what the other daemon offers

const TEXTS = [
  "---\nstatus: done\n---\n# Findings\n\nIt works.\n",
  "",
  "plain words\r\nin two lines",
  '{"ok":true,"n":1}',
  "Zürich — “quoted” 😀\n",
  `${"A long line of a long report. ".repeat(40)}\n`.repeat(60),
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 1, 2, 0xff, 0xfe]),
];
const NAMES = ["report", "notes", "the data", "plot.png", "Zürich"];
const KINDS = ["report", "notes", "data"];
const ASKS = [
  { kind: "execute", title: "npm publish" },
  { kind: "edit", title: "Edit the notes" },
  { kind: "other", title: "Publish “it” 😀" },
];
export const gate = (question, options) => ({ type: "gate", question, options });
export const YES_OR_NO = [
  { id: "yes", label: "Yes" },
  { id: "no", label: "No, thank you", consequence: "It ends there.", destructive: true },
];

/** The workflow `there-<seed>`, the plays of its agent, and what that hands in. */
function made(seed) {
  const { chance, pick, upTo } = seeded(seed);
  const id = `there-${seed}`;
  const [steps, edges, plays, handedIn] = [{}, [], {}, []];
  for (let i = 0, count = 1 + upTo(2); i < count; i++) {
    const name = `s${i}`;
    const kind = pick(["work", "work", "work", "gate", "child", "branches", "set"]);
    if (kind === "work") {
      const files = Array.from({ length: upTo(2) }, (_, n) => {
        const body = pick(TEXTS);
        const file = `out/${id}-${name}-${n}`;
        const claims = chance(0.2) ? { mediaType: pick(["text/markdown", "image/png", "application/json"]) } : {};
        return { file, body, produced: { kind: pick(KINDS), name: `${pick(NAMES)} ${i}${n}`, path: file, ...claims } };
      });
      const missed = chance(0.12);
      plays[`${id}-${name}`] = [
        ...(chance(0.4) ? [{ ask: pick(ASKS) }] : []),
        ...files
          .slice(missed ? 1 : 0)
          .map(({ file, body }) => ({ deliver: file.split("/").at(-1), base64: Buffer.from(body).toString("base64") })),
      ];
      steps[name] = {
        type: "agent",
        agent: "asker",
        prompt: `play ${id}-${name}\n\nAbout {{ vars.prompt }}.`,
        ...(files.length > 0 && { produces: files.map(({ produced }) => produced) }),
        completion: { maxFollowUps: upTo(1), maxAttempts: 1 + upTo(1) },
      };
      handedIn.push(...files.map(({ produced }) => produced));
    } else if (kind === "gate") {
      steps[name] = gate(`Go on with ${name}, {{ vars.prompt }}?`, chance(0.7) ? YES_OR_NO : ["left", "right"]);
      if (chance(0.7)) edges.push({ from: name, to: "refused", when: "choice == 'no'" });
    } else if (kind === "child") steps[name] = { type: "subworkflow", workflow: "there-child" };
    else if (kind === "branches") {
      // The last of them asks. With two questions at once, or one that is answered while another branch still works,
      // it is a matter of speed how often the run there stops.
      const alone = (steps) => ({ graph: graph({ ...steps, done: { type: "end" } }) });
      const branches = { one: alone({}), two: alone({ ask: gate("The one that asks?", YES_OR_NO) }) };
      steps[name] = { type: "parallel", concurrency: 1, branches };
    } else steps[name] = { type: "set", vars: { made: `=vars.nothing${chance(0.4) ? ".at.all" : ""}` } };
  }
  const ends = {
    done: chance(0.12) ? { type: "end", outcome: "failure", message: "Not good enough." } : { type: "end" },
    refused: { type: "end", outcome: "failure", message: "Somebody said no." },
  };
  const needs = chance(0.15) ? { inputSchema: { fields: { missing: { type: "string", required: true } } } } : {};
  return {
    workflow: line(id, { ...steps, ...ends }, { edges, vars: { prompt: "nothing" }, ...needs }),
    plays,
    handedIn,
  };
}

/** The workflow here that gives `there-<seed>` its work, and the agent that stands for the other daemon in it. */
function giving(seed, handedIn) {
  const { chance, pick, upTo, some } = seeded(seed + 10_000);
  const agent = { id: `at-${seed}`, workflow: `there-${seed}`, ...(chance(0.2) && { promptVar: "task" }) };
  const wanted = [
    ...some(handedIn, 0.8).map(({ kind, name }) => ({ kind, ...(chance(0.7) && { name }) })),
    ...(chance(0.12) ? [{ kind: "report", name: "never made" }] : []),
  ].map((one, n) => ({ ...one, path: `brought/${seed}-${n}` }));
  const give = {
    type: "agent",
    agent: { id: agent.id },
    prompt: pick(["Look at {{ vars.city }}.", "{{ vars.city }}", "Two lines about\n{{ vars.city }} and “more” 😀"]),
    ...(wanted.length > 0 && { produces: wanted }),
    completion: { maxFollowUps: upTo(1), maxAttempts: 1 + upTo(1) },
  };
  return { agent, workflow: line(`give-${seed}`, { give, done: { type: "end" } }, { vars: { city: "Oslo" } }) };
}

/** For the moments that are the same each time. */
const FIXED = {
  child: line("there-child", { ask: gate("The child asks {{ vars.prompt }}?", YES_OR_NO), done: { type: "end" } }),
  asks: line("there-asks", { ask: gate("Ship it?", YES_OR_NO), done: { type: "end" } }),
  works: line("there-works", {
    work: { type: "agent", agent: "asker", prompt: "play waits", completion: { maxFollowUps: 0, maxAttempts: 1 } },
    done: { type: "end" },
  }),
};

/** What the seeds and the fixed moments need at both ends: `there` for who does the work, `here` for who gives it. */
export function offers(workspace) {
  const seeds = Array.from({ length: SEEDS }, (_, i) => FIRST + i);
  const works = seeds.map(made);
  const gives = seeds.map((seed, i) => giving(seed, works[i].handedIn));
  const [plays, busy] = [join(workspace, "..", "plays.json"), join(workspace, "..", "busy")];
  rmSync(busy, { force: true });
  writeFileSync(plays, JSON.stringify(Object.assign({ waits: [{ wait: busy }] }, ...works.map((one) => one.plays))));
  const asker = { id: "asker", command: process.execPath, args: [AGENT, plays], permissions: { default: "ask" } };
  const at = (id, workflow, more) => ({ id, type: "orrery-daemon", profile: "builder", workflow, ...more });
  const give = (agent) =>
    line(`give-${agent}`, {
      give: { type: "agent", agent: { id: agent }, prompt: "Go on.", completion: { maxFollowUps: 0 } },
      done: { type: "end" },
    });
  const fixed = [
    at("asks", "there-asks"),
    at("works", "there-works"),
    at("hurried", "there-asks", { turnTimeoutMs: 4_000 }),
    at("unknown", "there-is-none"),
  ];
  return {
    seeds,
    busy,
    there: { agents: [asker], workflows: [...Object.values(FIXED), ...works.map(({ workflow }) => workflow)] },
    here: {
      agents: [...fixed, ...gives.map(({ agent: { id, workflow, ...more } }) => at(id, workflow, more))],
      workflows: [...fixed.map(({ id }) => give(id)), ...gives.map(({ workflow }) => workflow)],
    },
  };
}

// ---------------------------------------------------------------- a person at both ends

const ENDED = ["completed", "succeeded", "failed", "cancelled"];

/** Asks a daemon whose folder has another name each time. */
export const nameless =
  (daemon, folder = "/there") =>
  async (method, params) =>
    JSON.parse(JSON.stringify(await daemon.call(method, params)).replaceAll(daemon.dir, folder));

/**
 * What a person does at both ends, and what they see there. `giver` and `taker` ask the two daemons, and `settled`
 * waits, once a run has ended, for whatever the daemon that gives still has to tell the other one.
 */
export function bothEnds({ giver, taker, record, settled = () => undefined }) {
  const quiet = async (method, params) => (await giver(method, params)).result;
  const over = async (method, params) => (await taker(method, params)).result;
  let count = 0;
  const admit = async (workflowId, more = {}) => {
    const params = { workflowId, idempotencyKey: `give-${++count}`, ...more };
    for (;;) {
      const answer = await giver("runs.admit", params);
      if (answer.result) return answer.result.runId;
      if (answer.error.code !== "STORE_LOCK_TIMEOUT") throw new Error(`${workflowId}: ${JSON.stringify(answer)}`);
      await wait(200);
    }
  };
  const statusOf = async (runId) => (await quiet("runs.get", { runId }))?.run.status;
  const until = async (what, done, ms = 90_000) => {
    for (const end = Date.now() + ms; ; await wait(100)) {
      const found = await done();
      if (found) return found;
      if (Date.now() > end) return void record(`${what} never came`, null);
    }
  };
  const ended = async (runId) => {
    await until("the end", async () => ENDED.includes(await statusOf(runId)));
    await settled(until);
  };
  const asked = (runId, not = new Set()) =>
    until("a question", async () => (await quiet("inputs.list", { runId }))?.inputs.find(({ id }) => !not.has(id)));
  const answer = ({ id: requestId, live }, optionId) =>
    giver("inputs.answer", { requestId, optionId, ...(live && { live: live.target }) });
  /** The runs there that were given by `runId`, oldest first. */
  const givenBy = new Map();
  const given = async (runId) => {
    const all = [];
    for (const { id } of (await over("runs.list", { limit: 500 })).runs) {
      // Who gave it never changes, and to ask that of every run each time would take most of the scenario.
      if (givenBy.has(id) && givenBy.get(id) !== runId) continue;
      const { run } = await over("runs.get", { runId: id });
      givenBy.set(id, run.origin?.runId);
      if (run.origin?.runId === runId) all.push(run);
    }
    return all.sort((one, other) => (one.id < other.id ? -1 : 1));
  };
  const eventsOf = async (ask, runId) => {
    const events = [];
    for (let page = { hasMore: true }; page.hasMore;) {
      page = await ask("runs.events", { runId, limit: 500, after: page.nextCursor });
      events.push(...page.events);
    }
    return inOrder(events);
  };
  /**
   * What both daemons know of a run that has ended. Where its question was still open then, the step notes that it
   * waits for its agent once more while it ends already, and both want the run's lock: that note is anywhere among
   * the last events, or comes too late to be written. As the last of all it even has the step run on. Only then is it
   * left out, here and by `forgetUnanswered`, and how the step ended is told by its events.
   */
  const unanswered = [];
  const story = async (what, runId, { open = false } = {}) => {
    const { run, steps } = await quiet("runs.get", { runId });
    const events = await eventsOf(quiet, runId);
    if (open) {
      unanswered.push(runId);
      for (const one of [run, ...steps]) for (const name of ["waitingOn", "waitingSince"]) delete one[name];
      for (const step of steps) if (step.nodeType === "agent") delete step.status;
      const asked = events.findIndex(({ type }) => type === "human.requested");
      const late = events.findIndex(
        ({ type, payload }, i) => i > asked && type === "step.waiting" && payload.on === "agent-turn",
      );
      if (late >= 0) events.splice(late, 1);
    }
    record(`${what}: the run`, { run, steps });
    record(`${what}: its events`, events);
    const { artifacts } = await quiet("artifacts.list", { runId });
    for (const { id: artifactId } of artifacts)
      record(`${what}: what was brought back`, await quiet("artifacts.get", { artifactId }));
    for (const { id, ...more } of await given(runId)) {
      const { status, vars, error, origin } = more;
      record(`${what}: the run there`, { status, vars, error, origin });
      record(`${what}: the events there`, await eventsOf(over, id));
    }
  };

  /** Answers each question by what it asks, now and then with no, until the run has ended. */
  const seeThrough = async (runId, choose = ([first]) => first) => {
    const answered = new Set();
    await until("the end", async () => {
      const open = (await quiet("inputs.list", { runId }))?.inputs.find(({ id }) => !answered.has(id));
      if (open) {
        answered.add(open.id);
        // The run there rests by then, and so do those that it is a part of.
        await wait(1_000);
        await answer(open, choose(open.options).id);
      }
      return !open && ENDED.includes(await statusOf(runId));
    });
    await settled(until);
  };
  /** What the seeds made up, `atOnce` together. Returns the runs in the order of the seeds. */
  const play = async (seeds, atOnce = AT_ONCE) => {
    const played = [];
    // Until the daemon there has answered once it is given one run at a time. Runs begin in the order of the seeds.
    for (let from = 0, many = 1; from < seeds.length; from += many, many = atOnce) {
      const open = [];
      for (const seed of seeds.slice(from, from + many)) {
        const { pick, chance } = seeded(seed + 20_000);
        const vars = chance(0.3) ? { vars: { city: pick(["", "Rome", "“Ü” 😀"]) } } : {};
        const runId = await admit(`give-${seed}`, vars);
        played.push(runId);
        open.push(seeThrough(runId, (options) => (chance(0.75) ? options[0] : pick(options))));
      }
      await Promise.all(open);
    }
    for (const [i, seed] of seeds.entries()) await story(`seed ${seed}`, played[i]);
    return played;
  };
  /** Until an agent works there for the run, and both know it. Returns the run there. */
  const working = async (runId) => {
    const { id } = await until("the run there", async () => (await given(runId))[0]);
    await until("the agent there", async () =>
      (await eventsOf(over, id)).some(({ type }) => type === "agent.turn.started"),
    );
    // The daemon here has read so by then: it looks there every second.
    await wait(2_500);
    return id;
  };

  /** Cancelled here while a question from there is open, and while an agent works there. */
  const cancelled = async () => {
    const stopped = await admit("give-asks");
    await asked(stopped);
    record("cancelled here", await giver("runs.cancel", { runId: stopped, reason: "Not now." }));
    await ended(stopped);
    await story("cancelled at a question", stopped, { open: true });
    const cut = await admit("give-works");
    await working(cut);
    record("cancelled here", await giver("runs.cancel", { runId: cut }));
    await ended(cut);
    await story("cancelled at work", cut);
  };
  /** Somebody there ends the run, and somebody there answers what is asked here too. */
  const byOthers = async () => {
    const lost = await admit("give-asks");
    await asked(lost);
    await over("runs.cancel", { runId: (await given(lost))[0].id, reason: "Out of hours." });
    await ended(lost);
    await story("cancelled there", lost, { open: true });
    const theirs = await admit("give-asks");
    await asked(theirs);
    const [open] = (await over("inputs.list", { runId: (await given(theirs))[0].id })).inputs;
    await over("inputs.answer", { requestId: open.id, optionId: "yes" });
    await ended(theirs);
    await story("answered there", theirs, { open: true });
  };
  /** Nobody answers in time, a workflow that is not there, and a value nobody should see. */
  const odd = async () => {
    for (const id of ["hurried", "unknown"]) {
      const runId = await admit(`give-${id}`);
      await ended(runId);
      await story(id, runId, { open: id === "hurried" });
    }
    const hidden = await admit(`give-${FIRST}`, { vars: { city: "made-up-secret-4711" }, sensitiveVars: ["city"] });
    await seeThrough(hidden);
    await story("with a protected value", hidden);
  };
  /** The way there is cut while a question waits, and is there again before it is answered. */
  const cutOff = async (way) => {
    const apart = await admit("give-asks");
    const question = await asked(apart);
    await way.offline();
    await wait(2_500);
    await way.online();
    await wait(2_500);
    await answer(question, "yes");
    await ended(apart);
    await story("cut off", apart);
  };

  return {
    ...{
      quiet,
      over,
      until,
      admit,
      ended,
      asked,
      answer,
      given,
      eventsOf,
      seeThrough,
      story,
      play,
      working,
      unanswered,
    },
    ...{ cancelled, byOthers, odd, cutOff },
  };
}

/** Artifacts are listed as they came. Here those of `runs` stand in the order of these, as they came in each. */
function artifactsByRun(workspace, runs) {
  const index = join(workspace, ".orrery", "artifacts", "index.jsonl");
  const turn = (line) => runs.indexOf(JSON.parse(line).producedBy.runId);
  const lines = linesOf(index).sort((one, other) => turn(one) - turn(other));
  writeFileSync(index, lines.map((line) => `${line}\n`).join(""));
}

/** While several runs are under way, a daemon speaks of them in any order. What it said of `runs` goes by these. */
function saidByRun({ transcript }, runs) {
  const { stderr } = transcript.at(-1).value;
  const turn = ({ fields }) => runs.indexOf(fields?.runId);
  stderr.sort((one, other) => turn(one) - turn(other));
}

const linesOf = (file) => readFileSync(file, "utf8").trimEnd().split("\n");

/** Takes the runs out of the store whose events hang on speed: see `story`. */
function forgetUnanswered(workspace, runs) {
  const store = join(workspace, ".orrery");
  for (const runId of runs) {
    const log = join(store, "runs", `${runId}.jsonl`);
    for (const line of linesOf(log))
      rmSync(join(store, "private-execution", `${JSON.parse(line).executionPayloadRef}.payload.json`), { force: true });
    rmSync(log);
  }
}

// ---------------------------------------------------------------- the daemon that gives

export async function session({ start, workspace, record }) {
  const { seeds, there, here } = offers(workspace);
  const near = await neighbours(workspace, ["builder"], {
    there: { workflows: there.workflows, config: { agents: there.agents } },
  });
  try {
    withAgents(workspace, here.agents, here.workflows);
    configured(workspace, { remotes: near.remotes });
    await delegating({ start, workspace, record, near, seeds });
  } finally {
    await near.close();
  }
}

async function delegating({ start, workspace, record, near, seeds }) {
  const way = near.ways.builder;
  let daemon = await start();
  const ends = bothEnds({
    giver: (method, params) => daemon.call(method, params, { quiet: true }),
    taker: nameless(near.daemons.builder),
    record,
  });
  const { admit, ended, asked, story } = ends;

  // Nothing goes to a daemon that nobody enrolled.
  const early = await admit("give-asks");
  await ended(early);
  await story("before enrolling", early);
  await enrollAt(daemon, { id: "builder", hostKeys: near.hostKeys }, daemon.token);
  way.sent();

  const played = await ends.play(seeds);
  record("what was asked there", way.sent());
  await daemon.stop();
  saidByRun(daemon, played);
  daemon = await start();
  await ends.cancelled();
  await ends.byOthers();
  await ends.odd();
  await ends.cutOff(way);
  // And it is cut before anything was sent.
  await way.offline();
  const never = await admit("give-asks");
  await ended(never);
  await way.online();
  await story("not reached", never);

  // This daemon is killed while the other goes on. The next one takes the same run up again.
  const orphan = await admit("give-asks");
  const before = await asked(orphan);
  await daemon.stop("SIGKILL");
  daemon = await start();
  await daemon.call("runs.recovery", { runId: orphan });
  const { steps } = await ends.quiet("runs.get", { runId: orphan });
  const stepRunId = steps.find(({ nodeId }) => nodeId === "give").id;
  await daemon.call("runs.reviewEffect", { runId: orphan, stepRunId, decision: "run-again" });
  void daemon.call("runs.resume", { runId: orphan }, { quiet: true }).catch(() => undefined);
  await ends.answer(await asked(orphan, new Set([before.id])), "yes");
  await ended(orphan);
  await story("taken up again", orphan);

  record("what the builder issued", near.issued("builder"));
  await daemon.stop();
  endOf(workspace, record);
  forgetUnanswered(workspace, ends.unanswered);
  artifactsByRun(workspace, played);
}
