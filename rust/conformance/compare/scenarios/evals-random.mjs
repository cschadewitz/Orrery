/**
 * Eval suites made up at random, good ones and spoiled ones: what is wrong with each, what the good ones plan, their
 * trials and grades, and what several people ask about them, start, grade again, stop, edit and save, with anything
 * wrong.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { chance } from "../chance.mjs";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { evalsOf, withSuites } from "./wire-evals.mjs";

export const about = "eval suites made up at random, and requests about them, asked at random";
export const env = everyFeature;

const SUITES = 60;
/** How many trials are run in all, and of one suite: each takes about half a second. */
const TRIALS = 70;
const AT_ONCE = 8;
const REQUESTS = 320;
const JUNK = [null, true, 0, -1, 1.5, 1e21, "", " ", "x", "x\ny", "é\u0000", "\ud800", "x".repeat(501), [], [null], {}];
const PLAYS = ["good", "poor", "quiet", "other", "varies", "nothing", "reads"];
const SAYS = ["pass", "fail", "unsure", "fenced", "score", "malformed", "lines", "tool", "refuses"];
const TEXTS = [
  "---\nrisk: low\nscore: 0.1\n---\nDo it.",
  "---\nrisk: 3\n---\n",
  "---\nrisk: {}\n---\n{{ vars.play }} good\r\nwork",
  '---\n{ "risk": null, "score": 12 }\n---\njudged fail',
];
const NOTHING = "exp_00000000000000000000000000";

/**
 * One suite, as its file has it. The same ones each time that `random` begins anew. Six in ten have nothing wrong,
 * so that enough of them run; the others may name what is not there, or say what no suite may.
 */
function suiteOf(id, random) {
  const { below, one, maybe } = random;
  const good = maybe(0.6);
  /** One of `right`, or in a suite that may be wrong now and then one of `wrong`. */
  const or = (right, wrong) => one(!good && maybe(0.12) ? wrong : right);
  const some = (most, make) => Array.from({ length: below(most + 1) }, (_, i) => make(i));
  const kind = or(["note", "note", "note", "says", "says", "asks", "prompt", "given", "given"], ["gone"]);
  const [artifact, other] = kind === "prompt" || kind === "given" ? ["review", "note"] : ["note", "review"];
  // The judges of one trial are asked at the same time, so which of two agents is first would be a matter of speed.
  const critic = one([{ role: "critic" }, { role: "critic" }, { id: "second" }]);
  const scalar = () => one([0.9, 0.2, 12, "12", "high", true, null, 1]);
  const text = () => one(["work", "WORK", "first", "second", "judged pass", "No data", ".", "é"]);
  const checks = {
    outcome: () => (maybe(0.7) ? {} : { expect: one(["success", "failure", "cancelled"]) }),
    field: () => ({
      ...{ artifact, field: one(["score", "score", "lines", "lines", "gone", "score.more", "__proto__"]) },
      ...or(
        [
          { equals: scalar() },
          { oneOf: [scalar(), scalar()] },
          { min: one([0, 0.5, 10]) },
          { max: one([0.5, 12]) },
          { min: 0.2, max: 0.9 },
        ],
        [{ min: 2, max: 1 }, {}, { equals: 1, min: 1 }],
      ),
    }),
    text: () => ({
      artifact,
      contains: maybe(0.5) ? text() : [text(), text()],
      ...(maybe(0.4) && { notContains: text() }),
      ...(maybe(0.4) && { matches: or(["by (first|second)", "^good", "(a+)+$", "\\bjudged\\s+\\w+$"], ["(", ""]) }),
      ...(maybe(0.4) && { ignoreCase: maybe(0.7) }),
    }),
    expression: () => ({
      when: or(
        [
          `artifacts.${artifact}.score > 0.5`,
          `exists(artifacts.${artifact}) && artifacts.${artifact}.lines >= case.expected.lines`,
          `'${other}' in artifacts`,
          `artifacts.${other}.x == 1`,
          `default(artifacts.${other}, 1) == 1`,
          "case.vars.play == 'good'",
          "case.id in ['c1', 'c2']",
          "run.status == 'completed'",
          "len(steps) > 1",
          "case.expected.more.than",
          "true",
        ],
        ["vars.(", "unknown(1)", "artifacts.gone.x == 1", ""],
      ),
    }),
    // Of the time that a trial takes nothing is asked: what the grade then says is another number each time.
    usage: () => ({
      maxTurns: one([1, 2, 10]),
      ...(maybe(0.6) && { maxCostUsd: one([0.1, 0.25, 1]) }),
    }),
    judge: () => ({
      agent: or([critic], [{ id: "gone" }, {}]),
      rubric: one(["It is good work.", "It says what it does.\nIn words."]),
      artifacts: or([[artifact], [artifact, artifact]], [[artifact, "gone"], []]),
      ...(maybe(0.3) && { passAt: one([0, 0.5, 0.75, 1]) }),
    }),
  };
  const grader = (i) => {
    const type = one(Object.keys(checks));
    return {
      ...{ id: or([`g${i}`], ["g0", "G 1"]), type, ...checks[type]() },
      ...(maybe(0.5) && { required: false }),
      ...(maybe(0.1) && { description: "One of the checks." }),
    };
  };
  const vars = { says: () => ({ says: one(SAYS) }), asks: () => ({}) }[kind] ?? (() => ({ play: one(PLAYS) }));
  const answers = () =>
    or(
      [{ go: "yes" }, { go: "no" }, { go: "later", later: "yes" }, { go: "later" }],
      [{ go: "maybe" }, { gone: "yes" }],
    );
  const target = {
    note: { workflow: "evals-note", ...(maybe(0.2) && { version: or(["1"], ["2"]) }) },
    says: { workflow: "evals-says" },
    asks: { workflow: "evals-asks" },
    prompt: { template: "evals/review", agent: or([{ role: "builder" }, { id: "second" }], [{ id: "gone" }]) },
    given: { template: "evals/against", agent: or([{ role: "builder" }, { id: "second" }], [{ id: "gone" }]) },
    gone: one([{ workflow: "gone" }, { template: "gone", agent: { role: "builder" } }]),
  }[kind];
  /** What a case gives the template: what it reads, what it is to make itself, or what nobody reads. */
  const gives = () => ({
    spec: one(TEXTS),
    ...((good || maybe(0.7)) && { testReport: one(TEXTS) }),
    ...(maybe(0.3) && {
      [or(["review", "notes", "a"], ["Review", "", "no name"])]: or(TEXTS, ["---\na: [\n---\n", 1]),
    }),
  });
  // The strict template always reads one, so then every case gives it.
  const strict = maybe(0.6);
  const variant = (i) => ({
    id: or([`v${i}`], ["v0"]),
    ...(maybe(0.2) && { description: `The version ${i}.` }),
    ...(kind === "note" && maybe(0.2) && { workflow: { id: or(["evals-other"], ["gone"]) } }),
    ...(maybe(0.5) && {
      overrides: {
        ...(kind !== "asks" && maybe(0.7) && { roles: { builder: or(["second"], ["gone"]) } }),
        ...(kind !== "asks" &&
          maybe(0.2) && { model: or([{ first: "mild-1", second: "mild-1" }], ["none", { gone: "x" }]) }),
        ...((kind === "prompt" || (kind === "given" && (strict || !good))) &&
          maybe(0.5) && { templatePack: or(["strict"], ["gone"]) }),
      },
    }),
  });
  const suite = {
    ...{ id: or([id], ["s1", "Not an id"]), target },
    ...(maybe(0.4) && { name: or([`The suite ${id}`], ["Two\nlines"]) }),
    ...(maybe(0.2) && { description: "Made up." }),
    cases: [0, ...some(2, (i) => i + 1)].map((i) => ({
      ...{ id: or([`c${i}`], ["c0"]), vars: vars() },
      ...(maybe(0.4) && { expected: one([{ lines: 5 }, "good work", null, [1, 2]]) }),
      ...(maybe(0.2) && { description: `The case ${i}.` }),
      ...(maybe(0.2) && { graders: some(2, (j) => grader(10 + j)) }),
      ...(kind === "asks" && maybe(0.4) && { answers: answers() }),
      ...((kind === "given" ? strict || maybe(0.7) : or([false], [true])) && { artifacts: gives() }),
    })),
    ...(maybe(0.7) && { variants: [0, ...some(1, (i) => i + 1)].map(variant) }),
    repeats: one([1, 1, 2]),
    graders: [0, ...some(3, (i) => i + 1)].map(grader),
    ...(kind === "asks" && maybe(0.7) && { answers: answers() }),
    workspace: or(["shared"], ["isolated"]),
    ...(maybe(0.2) && { limits: one([{ maxTrials: 2 }, { maxCostUsd: 0.3 }, { trialTimeoutMs: 60_000 }]) }),
  };
  return !good && maybe(0.3) ? spoiled(suite, random) : suite;
}

/** `value` with one thing in it replaced, left out or added. */
function spoiled(value, random) {
  const { one, maybe } = random;
  const all = structuredClone(value);
  let at = all;
  for (;;) {
    const name = one([...Object.keys(at), "more"]);
    if (at[name] !== null && typeof at[name] === "object" && maybe(0.6) && Object.keys(at[name]).length > 0) {
      at = at[name];
      continue;
    }
    if (Array.isArray(at) && !(name in at)) at.push(one(JUNK));
    else if (maybe(0.3)) delete at[name];
    else at[name] = one(JUNK);
    return all;
  }
}

const made = (random) =>
  Object.fromEntries(Array.from({ length: SUITES }, (_, i) => [`s${i}`, suiteOf(`s${i}`, random)]));

export const prepare = (workspace) => withSuites(workspace, made(chance()));

const PEOPLE = {
  ada: { preset: "owner" },
  bob: { preset: "operator" },
  viewer: { preset: "viewer" },
  bot: { preset: "client" },
  "reads runs": { permissions: ["runs.read"], scope: { workflows: "*", runs: "all" } },
  "some workflows": {
    permissions: ["runs.read", "runs.start", "runs.control", "artifacts.read"],
    scope: { workflows: ["evals-note", "evals-says"], runs: "all" },
  },
  "own runs": { permissions: ["runs.read", "runs.start", "runs.control"], scope: { workflows: "*", runs: "owned" } },
};

export async function run(daemon) {
  const random = chance();
  const suites = made(random);
  const { below, one, maybe, mostly } = random;
  const { issue } = credentialsOf(daemon, env);
  const people = {};
  for (const [name, options] of Object.entries(PEOPLE)) people[name] = await issue(name.replace(" ", "-"), options);
  let asked = 0;
  /** Ask as this person, and write down who it was. Ids are drawn, so the step's name has none. */
  const ask = async (name, method, params) => {
    const answer = await evalsOf(daemon, people[name].token).call(method, params, { quiet: true });
    daemon.record(`${name}: evals.${method} #${++asked}`, { params, answer });
    return answer.result;
  };
  const anyone = () => mostly(0.4, ["ada", ...Object.keys(PEOPLE).slice(1)]);

  // Every suite as it is listed, and what it plans: its own checks, and those that only a plan makes.
  for (let cursor; ;) {
    const page = await ask("ada", "suites.list", { limit: 25, ...(cursor && { cursor }) });
    if (!(cursor = page?.nextCursor)) break;
  }
  const plans = [];
  for (const suiteId of Object.keys(suites)) {
    const plan = await ask("ada", "plan", { suiteId });
    if (plan) plans.push(suiteId);
  }

  /** Those that ended, with their trials as they were read last. */
  const ended = [];
  let left = TRIALS;
  const read = async (one) => {
    await ask(one.by, "experiments.get", { experimentId: one.id });
    one.trials = (await ask(one.by, "trials.list", { experimentId: one.id }))?.trials ?? [];
  };
  const begin = async () => {
    const [by, suiteId] = [mostly(0.3, ["ada", "bob", "some workflows"]), one(plans)];
    const plan = await ask(by, "plan", { suiteId });
    if (!plan || plan.trials > Math.min(left, AT_ONCE)) return;
    const file = join(daemon.workspace, "evals", `${suiteId}.yaml`);
    // Its text changes after it was looked at: only a new layout changes nothing.
    const change = below(20);
    if (change < 2) writeFileSync(file, JSON.stringify(suites[suiteId]));
    else if (change < 4) {
      suites[suiteId] = { ...suites[suiteId], description: `Changed ${asked}.` };
      writeFileSync(file, JSON.stringify(suites[suiteId]));
    } else if (change === 4) rmSync(file);
    const { experimentId, suiteRevision, trials, planRevision } = plan;
    const sent = { experimentId, suiteId, suiteRevision, trials, planRevision };
    const started = await ask(by, "start", maybe(0.15) ? spoiled(sent, random) : sent);
    if (!started) return;
    left -= trials;
    await evalsOf(daemon, people[by].token).over(experimentId);
    const experiment = { id: experimentId, by, suiteId, sent };
    ended.push(experiment);
    await read(experiment);
  };

  const target = () => mostly(0.08, [ended.length > 0 ? one(ended).id : NOTHING, NOTHING, "exp_1"]);
  const page = () => ({ ...(maybe(0.5) && { limit: 1 + below(5) }) });
  const requests = {
    async "suites.list"() {
      const { nextCursor: cursor } = (await ask("ada", "suites.list", { limit: 1 + below(40) })) ?? {};
      return { ...page(), ...(cursor && maybe(0.7) && { cursor }) };
    },
    plan: () => ({ suiteId: one(Object.keys(suites)) }),
    "experiments.list": () => ({
      ...page(),
      ...(maybe(0.4) && { suiteId: ended.length > 0 ? one(ended).suiteId : "s1" }),
      ...(maybe(0.4) && { cursor: target() }),
    }),
    "experiments.get": () => ({ experimentId: target() }),
    "trials.list": () => ({
      ...{ experimentId: target(), ...page() },
      ...(maybe(0.3) && { caseId: one(["c0", "c1", "c9"]) }),
      ...(maybe(0.3) && { variantId: one(["v0", "v1", "baseline"]) }),
      ...(maybe(0.3) && { verdict: one(["pass", "fail", "ungraded", "needs-person", "not-run", "unfinished"]) }),
      ...(maybe(0.3) && { cursor: one(["c0.v0.1", "c1.v0.1", "c0.baseline.2"]) }),
    }),
    "suites.get": () => ({ file: `${one(Object.keys(suites))}.yaml` }),
    "suites.choices": () => ({}),
    "suites.check"() {
      const suiteId = one(Object.keys(suites));
      const document = maybe(0.6) ? spoiled(suites[suiteId], random) : suites[suiteId];
      return { document, ...(maybe(0.5) && { file: `${suiteId}.yaml` }) };
    },
    // What is over cannot be stopped.
    cancel: () => ({ experimentId: target() }),
    // The same one again, or one that somebody else began.
    start: () => (ended.length > 0 ? one(ended).sent : { experimentId: NOTHING }),
  };
  const again = async () => {
    const experiment = ended.length > 0 ? one(ended) : undefined;
    const trials = experiment?.trials.filter(() => maybe(0.4)) ?? [];
    if (trials.length === 0) return;
    const by = mostly(0.2, [experiment.by, anyone()]);
    const params = {
      experimentId: experiment.id,
      trials: trials.map(({ trialId, round }) => ({ trialId, round: mostly(0.05, [round, round + 1]) })),
    };
    // The answer may come before the grades or after them: what comes of it is read once they are there.
    const answer = await evalsOf(daemon, people[by].token).call("regrade", params, { quiet: true });
    daemon.record(`${by}: evals.regrade #${++asked}`, { params, ok: answer.ok, error: answer.error });
    await evalsOf(daemon, people[experiment.by].token).until(experiment.id, (now) => !now.experiment.regrading);
    await read(experiment);
  };

  /** Open a suite, change something in it, or most of it, and save it. */
  const edit = async () => {
    const suiteId = one(Object.keys(suites));
    const file = `${suiteId}.yaml`;
    const read = await ask("ada", "suites.get", { file });
    const old = read?.document ?? suites[suiteId];
    const document = maybe(0.5) ? spoiled(old, random) : { ...old, ...suiteOf(suiteId, random) };
    const expectedRevision = mostly(0.1, [read?.revision ?? null, null]);
    const saved = await ask(mostly(0.2, ["ada", anyone()]), "suites.save", { file, expectedRevision, document });
    if (!saved) return;
    suites[suiteId] = saved.document;
    daemon.record(`${file} as it was saved`, readFileSync(join(daemon.workspace, "evals", file), "utf8").split("\n"));
  };
  /** A case of a trial's run. Its name is the end of the run's id, which is another each time. */
  const take = async () => {
    const experiment = ended.length > 0 ? one(ended) : undefined;
    const { runId } = one(experiment?.trials.filter((trial) => trial.runId) ?? [{}]) ?? {};
    if (!runId) return;
    const by = mostly(0.2, [experiment.by, anyone()]);
    const own = `run-${runId.slice(-6).toLowerCase()}`;
    const document = structuredClone(suites[one(Object.keys(suites))]);
    const first = document.cases?.[0];
    if (maybe(0.3) && typeof first === "object" && first !== null) first.id = own;
    const params = { runId, ...(maybe(0.8) && { document: maybe(0.2) ? spoiled(document, random) : document }) };
    const answer = await evalsOf(daemon, people[by].token).call("cases.fromRun", params, { quiet: true });
    daemon.record(
      `${by}: evals.cases.fromRun #${++asked}`,
      JSON.parse(JSON.stringify({ params, answer }).replaceAll(own, "run-<its id>")),
    );
  };

  for (let i = 0; i < REQUESTS; i++) {
    if (left > 0 && maybe(0.25)) await begin();
    else if (maybe(0.1)) await again();
    else if (maybe(0.15)) await edit();
    else if (maybe(0.12)) await take();
    else {
      const method = one(Object.keys(requests));
      const params = await requests[method]();
      await ask(anyone(), method, maybe(0.15) ? spoiled(params, random) : params);
    }
  }
}
