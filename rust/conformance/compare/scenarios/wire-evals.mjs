/**
 * Experiments through a daemon (#2474): the suites of a workspace and what is wrong with them, what starting one would
 * run, its trials, grades and report, who may see and do any of it, and what goes on when a daemon stops or is killed.
 */
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { stage } from "./runs-nodes.mjs";
import { auditOf, credentialsOf, HELLO } from "./wire-auth.mjs";

export const about = "evals: suites, plans, trials, grades, judges and reports, whose they are, and daemons that end";
export const env = everyFeature;

const AGENT = fileURLToPath(new URL("../evals-agent.mjs", import.meta.url));

const flow = (id, nodes, edges, more = {}) => ({
  id,
  name: `The ${id} workflow`,
  version: "1",
  ...more,
  start: "start",
  nodes,
  edges,
});
const start = { type: "start" };
const end = { type: "end" };
const write = {
  type: "agent",
  agent: { role: "builder" },
  prompt: "Write the note: play {{ vars.play }}.",
  completion: { maxAttempts: 1, maxFollowUps: 0 },
  produces: [{ kind: "note", name: "note", path: ".orrery/evals/note.md" }],
};
export const noted = (id, more) =>
  flow(
    id,
    { start, write, done: end },
    [
      { from: "start", to: "write" },
      { from: "write", to: "done" },
    ],
    { inputSchema: { fields: { play: { type: "string", required: true } } }, ...more },
  );
const WORKFLOWS = [
  noted("evals-note"),
  noted("evals-other"),
  flow(
    "evals-asks",
    {
      start,
      go: { type: "gate", question: "Go on?", options: ["yes", "no", "later"] },
      later: { type: "gate", question: "And now?", options: ["yes", "no"] },
      done: end,
      not: { type: "end", outcome: "failure" },
    },
    [
      { from: "start", to: "go" },
      { from: "go", to: "done", when: "choice == 'yes'" },
      { from: "go", to: "not", when: "choice == 'no'" },
      { from: "go", to: "later" },
      { from: "later", to: "done" },
    ],
  ),
];

export const at = (play, more) => ({ id: play, vars: { play }, ...more });
export const judge = { type: "judge", agent: { role: "critic" }, rubric: "It is good work.", artifacts: ["note"] };
const target = { workflow: "evals-note" };
const shared = { workspace: "shared", repeats: 1 };
export const SPEC = "---\nrisk: low\nowners: [a, b]\n---\nDo it.\n\n{{ vars.play }} stays as it is.\n";
export const SUITES = {
  works: {
    ...{ name: "It works", description: "Good and poor work.", target, ...shared, repeats: 2 },
    cases: [
      at("good", { expected: { least: 0.5 }, description: "As it should be." }),
      at("poor", { graders: [{ id: "poor", type: "text", artifact: "note", contains: "poor work" }] }),
      at("nothing"),
      at("quiet"),
      at("other"),
    ],
    variants: [
      { id: "plain", description: "As it is." },
      { id: "second", overrides: { roles: { builder: "second" } } },
      { id: "elsewhere", workflow: { id: "evals-other" } },
    ],
    graders: [
      { id: "ended", type: "outcome" },
      { id: "scored", type: "field", artifact: "note", field: "score", min: 0.5 },
      { id: "signed", type: "text", artifact: "note", matches: "by (first|second)", required: false },
      { id: "first", type: "text", artifact: "note", contains: ["WORK", "first"], ignoreCase: true, required: false },
      { id: "enough", type: "expression", when: "artifacts.note.lines >= 10", required: false },
      { id: "cheap", type: "usage", maxTurns: 3, maxCostUsd: 0.2, required: false },
      { id: "judged", ...judge, required: false },
    ],
  },
  asks: {
    ...{ target: { workflow: "evals-asks" }, ...shared, answers: { go: "yes" } },
    cases: [{ id: "yes" }, { id: "no", answers: { go: "no" } }, { id: "nobody", answers: { go: "later" } }],
    graders: [{ id: "ended", type: "outcome" }],
  },
  prompt: {
    ...{ target: { template: "evals/review", agent: { role: "builder" } }, ...shared },
    cases: [at("good"), at("poor")],
    variants: [{ id: "plain" }, { id: "strict", overrides: { templatePack: "strict" } }],
    graders: [{ id: "good", type: "text", artifact: "review", contains: "good" }],
  },
  // The template reads what a case gives. One gives what the prompt is to make itself: that is never its result.
  given: {
    ...{ target: { template: "evals/against", agent: { role: "builder" } }, ...shared },
    cases: [
      at("reads", { artifacts: { spec: SPEC, testReport: "All pass." } }),
      at("reads", { id: "none" }),
      at("good", { artifacts: { review: "---\nscore: 0.1\n---\nAn old one." } }),
      at("nothing", { artifacts: { review: "A good one, but old.", spec: SPEC, testReport: "" } }),
    ],
    graders: [
      { id: "good", type: "text", artifact: "review", contains: "good" },
      { id: "scored", type: "field", artifact: "review", field: "score", min: 0.5, required: false },
      {
        id: "told",
        type: "expression",
        when: "exists(artifacts.spec) && artifacts.spec.data.risk == 'low'",
        required: false,
      },
      { id: "judged", ...judge, artifacts: ["review", "spec"], required: false },
    ],
  },
  // What the template reads is not there, is none, or has no such field; one name is not for a case to give.
  "not-given": {
    ...{ target: { template: "evals/strictly-against", agent: { role: "builder" } }, ...shared },
    cases: [
      at("good"),
      at("poor", { artifacts: { spec: "No front matter." } }),
      at("quiet", { artifacts: { spec: "---\nrisk: [\n---\nx", testReport: "x" } }),
      at("other", { vars: { play: "other", orreryEvalArtifacts: {} }, artifacts: { spec: SPEC, Review: "x" } }),
    ],
    graders: [{ id: "good", type: "text", artifact: "review", contains: "good" }],
  },
  "given-to-a-workflow": {
    ...{ target, ...shared },
    cases: [at("good", { artifacts: { spec: SPEC } })],
    graders: [{ id: "ended", type: "outcome" }],
  },
  judges: {
    ...{ target: { workflow: "evals-says" }, ...shared },
    cases: ["pass", "fail", "unsure", "fenced", "score", "malformed", "lines", "tool", "refuses", "dies"].map(
      (says) => ({ id: says, vars: { says } }),
    ),
    graders: [
      { id: "says", ...judge },
      { id: "scores", ...judge, passAt: 0.5, required: false },
    ],
  },
  costly: {
    ...{ target, ...shared, repeats: 5, limits: { maxCostUsd: 0.4 } },
    cases: [at("good")],
    graders: [{ id: "ended", type: "outcome" }],
  },
  late: {
    ...{ target, ...shared, limits: { trialTimeoutMs: 1_500 } },
    cases: [at("waits")],
    graders: [{ id: "ended", type: "outcome" }],
  },
  slow: {
    ...{ target, ...shared, repeats: 2 },
    cases: [at("waits"), at("good")],
    graders: [{ id: "ended", type: "outcome" }],
  },
  // Each trial wants a checkout of its own, and this workspace has none to give.
  isolated: { target, repeats: 1, cases: [at("good")], graders: [{ id: "ended", type: "outcome" }] },
  // Everything that is looked up is missing.
  missing: {
    ...{ target: { workflow: "evals-asks" }, ...shared, answers: { go: "perhaps", gone: "yes" } },
    cases: [{ id: "a", answers: { later: "maybe" } }],
    variants: [{ id: "plain" }, { id: "nobody", overrides: { roles: { builder: "gone" }, templatePack: "gone" } }],
    graders: [
      { id: "none", type: "text", artifact: "gone", contains: "x" },
      { id: "wrong", type: "expression", when: "vars.(" },
      { id: "nobody", ...judge, agent: { id: "gone" } },
    ],
  },
  gone: {
    ...{ target: { workflow: "evals-asks" }, ...shared, answers: { go: "yes" } },
    cases: [{ id: "a" }],
    variants: [{ id: "plain" }, { id: "gone", workflow: { id: "gone" } }],
    graders: [{ id: "ended", type: "outcome" }],
  },
  older: {
    ...{ target: { ...target, version: "7" }, ...shared },
    cases: [at("good")],
    graders: [{ id: "ended", type: "outcome" }],
  },
  // It starts nowhere: the workflow wants more than the case gives.
  short: { target, ...shared, cases: [{ id: "a" }], graders: [{ id: "ended", type: "outcome" }] },
};
/** Files that are no suite. */
const OTHERS = {
  "broken.yaml": "id: broken\ncases: [",
  "wrong.yaml": JSON.stringify({
    id: "Wrong Id",
    target: {},
    cases: [{ id: "a" }, { id: "a" }],
    graders: [{ type: "none" }],
    more: 1,
  }),
  "again.yml": JSON.stringify({ id: "asks", target: { workflow: "evals-asks" }, cases: [{ id: "a" }] }),
  "notes.txt": "Not a suite.",
};
const SAYS = flow(
  "evals-says",
  { start, write: { ...write, prompt: "Write the note: play says. It is judged {{ vars.says }}." }, done: end },
  [
    { from: "start", to: "write" },
    { from: "write", to: "done" },
  ],
);
const template = (id, words) =>
  `---\nid: ${id}\nproduces: review\n---\n${words} play {{ vars.play }}. Write it to \`{{ deliverables[0].path }}\`.\n`;

const GIVEN =
  "{{ artifacts.spec.data.risk }}|{{ artifacts.spec.content }}|{{ inputs.testReport.content }}|" +
  "{{ artifactsByKind['test-report'].name }}";
/** By file: the template's id, and how it begins. */
const TEMPLATES = {
  "evals-review.md": ["evals/review", "Review it:"],
  "evals-review-strict.md": ["strict/evals/review", "Review it strictly:"],
  "evals-against.md": ["evals/against", `Review it by <<{{#if artifacts.spec}}${GIVEN}{{else}}nothing{{/if}}>>:`],
  "evals-against-strict.md": ["strict/evals/against", "Review it by <<{{ artifacts.spec.content }}>>, strictly:"],
  "evals-strictly-against.md": ["evals/strictly-against", `Review it by <<${GIVEN}>> {{ artifacts.spec.path }}:`],
};

/** The workspace with these suites and what they need. `edit` may change the rest of the configuration. */
export function withSuites(workspace, suites, edit) {
  const dir = join(workspace, "evals-agent");
  mkdirSync(dir);
  mkdirSync(join(workspace, "evals"));
  for (const [id, suite] of Object.entries(suites))
    writeFileSync(join(workspace, "evals", `${id}.yaml`), JSON.stringify({ id, ...suite }, undefined, 2));
  const templates = Object.entries(TEMPLATES).map(([name, [id, words]]) => {
    writeFileSync(join(workspace, name), template(id, words));
    return join(workspace, name);
  });
  stage(workspace, {
    workflows: [...WORKFLOWS, SAYS],
    edit(config) {
      const agent = (id, more) => ({
        ...{ id, name: id, type: "acp", command: process.execPath, args: [AGENT, id], hostId: "local" },
        ...{ env: { EVALS_AGENT_DIR: dir }, ...more },
      });
      config.agents.push(agent("first"), agent("second"), agent("critic", { defaultModel: "mild-1" }));
      config.roles = { ...config.roles, builder: "first", critic: "critic" };
      config.templates.push(...templates);
      edit?.(config);
    },
  });
}

export function prepare(workspace) {
  withSuites(workspace, SUITES);
  for (const [name, text] of Object.entries(OTHERS)) writeFileSync(join(workspace, "evals", name), text);
}

/** What a person who looked at the plan sends back. */
const shown = ({ experimentId, suiteId, suiteRevision, trials, planRevision }) => ({
  ...{ experimentId, suiteId, suiteRevision, trials, planRevision },
});

/** The file that an agent makes when it waits to be let go. */
const waits = ({ workspace }) => join(workspace, "evals-agent", "waits");

/** The daemon as the holder of `token` asks it, about experiments. */
export function evalsOf(daemon, token) {
  const as = { as: token };
  const call = (method, params = {}, more) => daemon.call(`evals.${method}`, params, { ...as, ...more });
  const get = (experimentId, more) => call("experiments.get", { experimentId }, more);
  /** Ask until it is as `done` wants it, then record that answer alone. No agent has to wait meanwhile. */
  const until = async (experimentId, done, seconds = 120) => {
    const last = Date.now() + seconds * 1_000;
    while (Date.now() < last) {
      rmSync(waits(daemon), { force: true });
      const { result } = await get(experimentId, { quiet: true });
      if (result && done(result)) return get(experimentId);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    daemon.record("an experiment that did not get so far", (await get(experimentId, { quiet: true })).result);
  };
  return {
    call,
    get,
    until,
    over: (experimentId) => until(experimentId, ({ experiment }) => experiment.state !== "running"),
    /** Start what the plan of a suite shows. Resolves with the experiment's id and what was sent. */
    async begin(suiteId) {
      const { result: plan } = await call("plan", { suiteId });
      const sent = shown(plan);
      await call("start", sent);
      return { id: plan.experimentId, sent };
    },
    /** All there is to read of one. */
    async story(experimentId) {
      await get(experimentId);
      const { result } = await call("trials.list", { experimentId });
      return result?.trials ?? [];
    },
  };
}

/** Wait until the agent of a trial waits to be let go, and let it go once `then` is done. */
export async function held(daemon, then) {
  const file = waits(daemon);
  for (const last = Date.now() + 60_000; !existsSync(file);) {
    if (Date.now() > last) throw new Error("no agent waits");
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  await then();
  rmSync(file, { force: true });
}

const PRESETS = {
  ada: { preset: "owner" },
  bob: { preset: "owner" },
  viewer: { preset: "viewer" },
  bot: { preset: "client" },
  // Sees the experiments, and not what their artifacts say.
  "reads runs": { permissions: ["runs.read"], scope: { workflows: "*", runs: "all" } },
  "some workflows": {
    permissions: ["runs.read", "runs.start", "runs.control", "artifacts.read"],
    scope: { workflows: ["evals-asks"], runs: "all" },
  },
  "stops them": { permissions: ["runs.read", "runs.control"], scope: { workflows: "*", runs: "all" } },
};

export async function session(session) {
  const { workspace, record } = session;
  let daemon = await session.start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const people = {};
  for (const [name, options] of Object.entries(PRESETS)) people[name] = await issue(name.replace(" ", "-"), options);
  const as = (name) => evalsOf(daemon, people[name].token);
  const audit = auditOf(daemon);

  // ------------------------------------------------- suites, and what starting them would run
  await daemon.call("hello", HELLO);
  let ada = as("ada");
  await ada.call("suites.list");
  for (let cursor, page = 0; page < 9; page++) {
    const { result } = await ada.call("suites.list", { limit: 3, ...(cursor && { cursor }) });
    if (!(cursor = result?.nextCursor)) break;
  }
  for (const params of [{ limit: 0 }, { limit: 101 }, { cursor: "" }, { cursor: "zz" }, { more: 1 }, []])
    await ada.call("suites.list", params);
  for (const suiteId of [...Object.keys(SUITES), "broken", "wrong", "again", "nowhere", "../orrery.config", ""])
    await ada.call("plan", { suiteId });
  await ada.call("experiments.list");

  // ------------------------------------------------------------------ one from its start to its end
  const socket = await daemon.socket("ada opens a socket", {
    headers: { authorization: `Bearer ${people.ada.token}` },
  });
  await socket.request("told", "subscribe", {});
  const { result: plan } = await ada.call("plan", { suiteId: "works" });
  const sent = shown(plan);
  for (const wrong of [
    { trials: 1 },
    { suiteRevision: `sha256:${"0".repeat(64)}` },
    { planRevision: `sha256:${"1".repeat(64)}`, trials: 2 },
    { experimentId: "exp_1" },
    { suiteId: "nowhere" },
    { suiteId: "isolated" },
    { more: true },
  ])
    await ada.call("start", { ...sent, ...wrong });
  await ada.call("experiments.get", { experimentId: sent.experimentId });
  await ada.call("start", sent);
  const works = sent.experimentId;
  await ada.over(works);
  const trials = await ada.story(works);
  await socket.wait(({ method }) => method === "evals.changed");
  record("what ada was told", [
    ...new Set(
      socket.messages.filter(({ method }) => method === "evals.changed").map(({ params }) => params.experimentId),
    ),
  ]);
  socket.close();
  for (const params of [
    { caseId: "poor" },
    { variantId: "second", limit: 2 },
    { verdict: "fail" },
    { verdict: "ungraded" },
    { verdict: "unfinished" },
    { cursor: trials[3]?.trialId, limit: 3 },
    { cursor: trials.at(-1)?.trialId },
    { cursor: "gone.plain.1" },
    { cursor: "no trial" },
    { limit: 201 },
    { caseId: "gone" },
  ])
    await ada.call("trials.list", { experimentId: works, ...params });
  const { runId } = trials[0];
  await daemon.call("runs.get", { runId });
  await daemon.call("runs.events", { runId, limit: 500 });
  await daemon.call("artifacts.list", { runId });
  await daemon.call("runs.list", { limit: 5 });

  // Sent again it is the same one, and nobody else's or another.
  await ada.call("start", sent);
  await ada.call("start", { ...sent, trials: 7 });
  await ada.call("start", { ...sent, suiteId: "asks" });
  await as("bob").call("start", sent);

  // ------------------------------------------------------------- the others, one after another
  const made = {};
  for (const suiteId of ["asks", "prompt", "given", "judges", "costly", "late"]) {
    const { id } = await ada.begin(suiteId);
    made[suiteId] = id;
    await ada.over(id);
    await ada.story(id);
  }

  // What a case gave is on its trial's run, beside what that made.
  const { result: gave } = await ada.call("trials.list", { experimentId: made.given }, { quiet: true });
  for (const { runId } of gave.trials) {
    await daemon.call("runs.get", { runId });
    await daemon.call("artifacts.list", { runId });
    await daemon.call("runs.events", { runId, limit: 500 });
  }

  // ------------------------------------------------------------------------------ graded again
  const again = (trialId, round = 1) => ({ trialId, round });
  for (const params of [
    { trials: [] },
    { trials: [again("gone.baseline.1")] },
    { trials: [again("pass.baseline.1", 7)] },
    { trials: [again("pass.baseline.1"), again("pass.baseline.1")] },
    { trials: [again("pass.baseline.1"), again("malformed.baseline.1")] },
  ]) {
    await ada.call("regrade", { experimentId: made.judges, ...params }, { quiet: params.trials.length === 2 });
    await ada.until(made.judges, ({ experiment }) => !experiment.regrading);
  }
  await ada.call("regrade", { experimentId: made.given, trials: gave.trials.map(({ trialId }) => again(trialId)) });
  await ada.until(made.given, ({ experiment }) => !experiment.regrading);
  await ada.story(made.given);
  await as("bob").call("regrade", { experimentId: made.judges, trials: [again("fail.baseline.1")] });
  await ada.call("regrade", { experimentId: made.late, trials: [again("waits.baseline.1")] });
  await ada.story(made.judges);

  // ----------------------------------------------------------------- one that is stopped on its way
  const { id: stopped } = await ada.begin("slow");
  await held(daemon, async () => {
    await ada.get(stopped);
    await ada.call("trials.list", { experimentId: stopped });
    await ada.call("regrade", { experimentId: stopped, trials: [again("waits.baseline.1")] });
    for (const name of ["viewer", "bot", "some workflows"]) await as(name).call("cancel", { experimentId: stopped });
    await as("stops them").call("cancel", { experimentId: stopped });
  });
  await ada.over(stopped);
  await ada.story(stopped);
  await ada.call("cancel", { experimentId: stopped });
  await ada.call("cancel", { experimentId: works });
  await ada.call("cancel", { experimentId: "exp_00000000000000000000000000" });

  // ------------------------------------------------------------------------- who may see and do what
  const theirs = await as("some workflows").begin("asks");
  await as("some workflows").over(theirs.id);
  for (const name of Object.keys(PRESETS)) {
    const one = as(name);
    await one.call("suites.list", { limit: 4 });
    await one.call("experiments.list", { limit: 3 });
    await one.call("experiments.list", { suiteId: "asks" });
    for (const experimentId of [works, theirs.id, made.prompt]) {
      await one.get(experimentId);
      await one.call("trials.list", { experimentId, limit: 2 });
    }
    if (name === "ada") continue;
    for (const suiteId of ["works", "asks", "prompt", "not-given", "broken"]) await one.call("plan", { suiteId });
    // An owner would start it.
    if (name !== "bob") await one.call("start", { ...sent, experimentId: "exp_00000000000000000000000000" });
    await one.call("regrade", { experimentId: works, trials: [again(trials[0].trialId)] });
  }
  for (let cursor, page = 0; page < 9; page++) {
    const { result } = await ada.call("experiments.list", { limit: 3, ...(cursor && { cursor }) });
    if (!(cursor = result?.nextCursor)) break;
  }
  await audit("what everybody asked", { counted: true });

  // ----------------------------------------------------- the daemon ends, and the next one goes on
  const { id: lasting } = await ada.begin("slow");
  await held(daemon, () => daemon.stop("SIGKILL"));
  daemon = await session.start();
  ada = as("ada");
  await held(daemon, async () => {
    await ada.story(lasting);
    await daemon.stop();
  });
  daemon = await session.start();
  ada = as("ada");
  await ada.over(lasting);
  await ada.story(lasting);

  // Whoever began it may do so no more: it is held, and nobody else's right runs it.
  const { id: orphan } = await as("bob").begin("slow");
  await held(daemon, () => revoke(people.bob.id));
  await ada.until(orphan, ({ experiment }) => experiment.held);
  await ada.story(orphan);
  await ada.call("experiments.list", { limit: 2 });
  await daemon.stop();

  // A daemon that only reads, and one with a journal that is damaged.
  daemon = await session.start({ args: ["--read-only"] });
  ada = as("ada");
  await daemon.call("hello", HELLO);
  await ada.get(orphan);
  await ada.call("plan", { suiteId: "works" });
  await ada.call("cancel", { experimentId: orphan });
  await daemon.stop();
  damage(workspace, works);
  daemon = await session.start();
  ada = as("ada");
  for (const name of ["ada", "some workflows"]) {
    await as(name).call("experiments.list", { limit: 50 });
    await as(name).get(works);
  }
  await ada.call("cancel", { experimentId: orphan });
  await ada.over(orphan);
  await ada.story(orphan);
  await daemon.stop();
  record("what the agents were asked", readFileSync(join(workspace, "evals-agent", "asked.jsonl"), "utf8").split("\n"));
}

/** Break the second line of an experiment's journal. */
function damage(workspace, experimentId) {
  const file = join(workspace, ".orrery", "evals", `${experimentId}.jsonl`);
  const lines = readFileSync(file, "utf8").split("\n");
  lines[1] = lines[1].slice(0, 20);
  writeFileSync(file, lines.join("\n"));
}
