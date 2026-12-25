/**
 * Project memory in daemons that take turns: several people write, answer and forget notes as a seed says, and each
 * request that ends is consolidated by an agent that proposes what the seed says (`../memory-agent.mjs`). Each seed is
 * one daemon, with settings of its own, and goes on with what the ones before it left. `MEMORY_SEEDS=5-9` plays others,
 * `MEMORY_STEPS` longer ones.
 */
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { step, wait, workflowOf } from "../agents.mjs";
import { issue } from "../command-line.mjs";
import { everyFeature } from "../features.mjs";
import { reworded } from "../memory-agent.mjs";
import { seeded } from "../random.mjs";
import { runLog } from "../stores.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "project memory that people and finished requests change as seeds say, in daemons that take turns";
export const env = everyFeature;

const [FIRST, LAST = FIRST] = (process.env.MEMORY_SEEDS ?? "1-4").split("-").map(Number);
const STEPS = Number(process.env.MEMORY_STEPS ?? 25);
/** Which kind of daemon a seed has: the one under comparison, or the TypeScript one. */
const TURNS = [undefined, "node", undefined, undefined];

const AGENT = fileURLToPath(new URL("../memory-agent.mjs", import.meta.url));
const KINDS = ["preference", "convention", "lesson", "person", "rationale", "context"];
const TEXTS = [
  "Use pnpm, not npm.",
  "Tabs, never spaces.",
  "Straße heißt street; İstanbul and ΟΔΟΣ stay as they are.",
  "Ask before a release",
  "No “smart” quotes — ever.",
  "Tests run on Windows too.",
  "Dr. Ada likes short answers.",
  "日本語のコメントは書かない。",
  "Emoji 👩‍👩‍👧 are one letter.",
];

/** The agent asks its person twice, and what they say beside their answers is what can be learnt. */
const LEARN = workflowOf("learn", {
  work: step("learner", { prompt: "Work on {{ vars.topic }}. {{ vars.order }}" }),
});

const configOf = (workspace) => join(workspace, "orrery.config.yaml");

export function prepare(workspace, home) {
  gated(workspace);
  const file = join(workspace, "learn.yaml");
  writeFileSync(file, JSON.stringify(LEARN, undefined, 2));
  const agent = {
    id: "learner",
    type: "acp",
    command: process.execPath,
    args: [AGENT, "--acp"],
    permissions: { default: "ask" },
  };
  const variables = { TOLD: join(home, "told"), SEED: `${FIRST}` };
  writeFileSync(
    configOf(workspace),
    readFileSync(configOf(workspace), "utf8")
      .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify({ ...agent, env: variables })}\n`)
      .replace(/^workflows:\n/m, `workflows:\n  - ${file}\n`),
  );
}

/** The settings of memory while a seed plays. */
const settings = ({ chance, pick, some, maybe }) => ({
  ...maybe(0.8, () => ({ repo: pick(["git@github.com:Example/Demo.git", "https://example.invalid/a/b"]) })),
  briefTokens: pick([40, 200, 1500, 8000]),
  privateEntries: chance(0.7),
  search: chance(0.5),
  marks: chance(0.5),
  learningPaused: chance(0.15),
  admission: chance(0.75) ? "auto" : "ask",
  consolidate: { enabled: chance(0.95), agent: "learner", evidenceChars: pick([200, 1_000, 24_000]) },
  promotion: {
    pinKinds: some(KINDS, 0.4).filter((kind) => kind !== "person"),
    pinConfirmations: 1,
    pinReads: pick([1, 3]),
  },
});

const CONSOLIDATES = "memory-consolidate";
const learns = ({ learningPaused, consolidate }) => consolidate.enabled && !learningPaused;

/** The request that a consolidation was started for: no client is told. */
function consolidated(workspace, runId) {
  const [created] = runLog(workspace, runId).split("\n");
  return JSON.parse(created).payload.vars.consolidation.requestId;
}

/** The requests whose record was not read yet, and the daemon that reads them. */
function learning(session) {
  const waiting = new Set();
  let known = 0;
  return {
    waiting,
    /** Until `more` further consolidations have ended. */
    async caughtUp(daemon, more) {
      const ours = (runs) => runs.filter(({ workflowId }) => workflowId === CONSOLIDATES);
      const { result } = await daemon.until("runs.list", {}, ({ runs }) => {
        const all = ours(runs);
        return all.length >= known + more && all.every(({ status }) => ["succeeded", "failed"].includes(status));
      });
      const fresh = ours(result.runs)
        .sort((a, b) => (a.createdAt < b.createdAt ? 1 : -1))
        .slice(0, more);
      known += more;
      for (const { id: runId, status } of fresh) {
        await daemon.call("runs.get", { runId });
        if (status === "succeeded") waiting.delete(consolidated(session.workspace, runId));
      }
      const told = join(session.home, "told");
      if (existsSync(told)) session.record("what the agent was told", readFileSync(told, "utf8").split("\n"));
    },
  };
}

async function play(session, daemon, { dice, steps, people, learner, memory }) {
  const { chance, maybe, pick, upTo } = dice;
  const { call } = daemon;
  const words = () => reworded(pick(TEXTS), dice);
  const anybody = () => (chance(0.75) ? people.ann : pick([people.bob, people.carol, undefined]));

  const answered = new Set();
  const answer = async (runId, note) => {
    const next = ({ id }) => !answered.has(id);
    const asks = ({ inputs, pendingRevisions }) => !pendingRevisions.incomplete && inputs.some(next);
    const { result } = await daemon.until("inputs.list", { runId }, asks);
    const { id: requestId, live } = result.inputs.find(next);
    answered.add(requestId);
    const optionId = pick(["allow", "allow", "reject"]);
    const as = chance(0.9) ? people.ann : people.bob;
    const params = { requestId, live: live.target, optionId, ...(chance(0.9) && { note }) };
    const told = await call("inputs.answer", params, { as, quiet: true });
    // The run goes on at once, so how far it is by now is chance.
    delete told.result?.run;
    session.record(`inputs.answer ${optionId}`, { params, told });
  };

  /** A request about something, in which its person says more, or the same again. */
  const request = async () => {
    const text = pick(TEXTS);
    const said = () => (chance(0.85) ? reworded(text, dice) : words());
    const as = chance(0.85) ? people.ann : people.bob;
    const { runId, requestId } = await daemon.must(
      "requests.submit",
      {
        title: said().trim().slice(0, 200),
        body: chance(0.75) ? "" : said(),
        workflowId: "learn",
        vars: { topic: pick(["style", "tools"]), order: chance(0.15) ? "Fail now." : "" },
      },
      { as },
    );
    await answer(runId, said());
    if (chance(0.05)) {
      const asks = ({ run }) => run.waitingDetail !== undefined && !answered.has(run.waitingDetail);
      await daemon.until("runs.get", { runId }, asks);
      await call("runs.cancel", { runId }, { as });
    } else await answer(runId, said());
    learner.waiting.add(requestId);
    await daemon.until("runs.get", { runId }, ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status));
    await learner.caughtUp(daemon, learns(memory) ? 1 : 0);
  };

  const entries = async (as) => (await call("memory.list", {}, { as })).result?.entries ?? [];
  /** Something is done to a note, most often to one it can be done to. */
  const change = async () => {
    const as = anybody();
    const all = await entries(as);
    const method = pick([
      "get",
      "supersede",
      "pin",
      "unpin",
      "forget",
      "accept",
      "accept",
      "reject",
      "undo",
      "undo",
      "declinePin",
    ]);
    const fit = {
      accept: ({ status }) => status === "proposed",
      reject: ({ status }) => status === "proposed",
      undo: ({ status, trust }) => status === "active" && trust === "inferred",
      pin: ({ status }) => status === "active",
      supersede: ({ status }) => status === "active",
      unpin: ({ level }) => level === "L3",
    }[method];
    const fitting = fit ? all.filter(fit) : all;
    const entry = pick(fitting.length > 0 && chance(0.85) ? fitting : all);
    const id = entry && chance(0.97) ? entry.id : "mem_none";
    const more = {
      supersede: () => ({ kind: pick(KINDS), text: words() }),
      accept: () => maybe(0.3, () => ({ text: words() })),
      pin: () => maybe(0.5, () => ({ reason: words() })),
      unpin: () => maybe(0.5, () => ({ reason: words() })),
    }[method];
    await call(`memory.${method}`, { id, ...more?.() }, { as });
  };
  const add = () =>
    call(
      "memory.add",
      {
        kind: pick(KINDS),
        text: words(),
        ...maybe(0.3, () => ({ why: words() })),
        ...maybe(0.3, () => ({ topic: pick(["style", "package-manager", "a", "Not One"]) })),
        ...maybe(0.4, () => ({ owner: pick(["shared", "user"]) })),
        ...maybe(0.5, () => ({ place: pick(["everywhere", "project", "repo"]) })),
        ...maybe(0.5, () => ({ visibility: pick(["private", "shareable"]) })),
      },
      { as: anybody() },
    );
  const digest = () =>
    call(
      "memory.digest",
      maybe(0.3, () => ({ since: "2026-01-01T00:00:00.000Z" })),
      { as: anybody() },
    );

  for (let i = 0; i < steps; i++) {
    // Entries of one millisecond are listed by their random ids.
    await wait(2);
    const roll = upTo(99);
    if (roll < 30) await request();
    else if (roll < 50) await add();
    else if (roll < 90) await change();
    else await digest();
  }
  for (const as of Object.values(people)) {
    await call("memory.list", {}, { as });
    await call("memory.digest", {}, { as });
  }
}

export async function session(opened) {
  const { workspace, home, cli, start } = opened;
  const owner = async (name) => JSON.parse(await cli(["auth", "issue", name, "--preset", "owner", "--json"])).token;
  const people = {
    ann: await owner("ann"),
    bob: await owner("bob"),
    carol: await issue(opened, "carol", "memory.read", "memory.write"),
  };
  const learner = learning(opened);
  const config = readFileSync(configOf(workspace), "utf8");
  rmSync(join(home, "told"), { force: true });
  for (let seed = FIRST; seed <= LAST; seed++) {
    const dice = seeded(seed);
    const memory = settings(dice);
    opened.record(`seed ${seed}`, memory);
    writeFileSync(configOf(workspace), `${config}\nmemory: ${JSON.stringify(memory)}\n`);
    const daemon = await start({ by: TURNS[(seed - FIRST) % TURNS.length] });
    daemon.speakAs(people.ann);
    // A daemon catches up with at most five requests as it starts.
    await learner.caughtUp(daemon, learns(memory) ? Math.min(5, learner.waiting.size) : 0);
    await play(opened, daemon, { dice, steps: STEPS, people, learner, memory });
    await daemon.stop(dice.chance(0.5) ? "SIGTERM" : "SIGKILL");
  }
}
