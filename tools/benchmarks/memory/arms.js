/**
 * The memory arms (#1388). An arm is a small adapter that says how memory is set up for a run:
 *
 *   id, description
 *   carries            what survives from one request to the next besides the repository itself
 *   phases             which phases of Orrery's memory are on (#1400); empty for an arm without it
 *   prepare(ctx)       before the daemon starts: returns `{ agents: { <agentId>: { env, settings?,
 *                      record } }, daemon?: { env }, config? }`: the extra environment for each
 *                      agent, the Orrery agent settings laid over its own (`settings`) and what was
 *                      switched, for the report; the daemon's extra environment; and the top-level
 *                      sections laid into every workspace's Orrery configuration (`config`)
 *   betweenRequests(ctx)  after each request and before the next: remove what must not carry
 *   remember(ctx, { call, notes })  optional: the person tells Orrery's memory `notes` (a
 *                      request's `remember`) through `call`, theirs, before the request is made
 *   briefs(ctx, { call, runId })  what Orrery's memory gave the run's turns: `[{ bytes, entries }]`,
 *                      one per turn that was given a brief, `entries` the ids it was given; empty
 *                      without Orrery's memory
 *   found(ctx)         optional, after the daemon stops and before anything is removed: returns
 *                      `{ agents: { <agentId>: { ... } } }`, what the run left behind, added to
 *                      what `prepare` recorded for that agent
 *   teardown(ctx)      after that
 *
 * `ctx` is `{ agents, agentHome(agentId), workspace, root, side }`, with `agents` the run's agent
 * definitions by id and `side` the agents' side (side.js), where the homes are: an arm changes
 * and reads them through it, and through nothing else. Four arms ship here: `no-memory`, the
 * floor, and `agent-memory`, the agents' own memory as their definitions switch it on (#1390);
 * `orrery-memory`, Orrery's memory alone, and `both`, Orrery's memory with the agents' own (#1400);
 * and `orrery-learning`, Orrery's memory alone with what it learns for itself (consolidation,
 * #1402) reviewed by the scripted person, who accepts every proposed note (#1400).
 *
 * An arm that learns also has `learn(ctx, { call, since })`, which the harness calls after each
 * request with the caller of the person who made it: it waits for Orrery's consolidation of the
 * request to end and does the person's review, and says what it found
 * (`{ consolidations, failed, proposed, accepted }`). Its `workflows` and `templates` are added to
 * every workspace's configuration: the consolidation workflow and its prompt are Orrery's own.
 */
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { files, sameAccount } from "./side.js";

/** No brief: an arm without Orrery's memory. */
const noBriefs = async () => [];

/** A fresh home for every agent: nothing an agent kept for itself reaches the next request. */
async function freshHomes({ agents, agentHome, side = sameAccount() }) {
  await files(
    side,
    [...agents.keys()].flatMap((id) => [
      { op: "remove", path: agentHome(id) },
      { op: "mkdir", path: agentHome(id) },
    ]),
  );
}

export const noMemory = {
  id: "no-memory",
  description: "Each agent's own memory is off and its home directory is new for every request.",
  carries: [],
  phases: [],
  async prepare({ agents }) {
    return { agents: agentMemoryOff(agents, "no-memory") };
  },
  betweenRequests: freshHomes,
  briefs: noBriefs,
  async teardown() {},
};

/*
 * Which directories a pattern of an agent's `memory.on.files` names, and which files count in
 * one, is decided where the files are (side-files.js `match` and `list`): only ordinary files
 * and directories, no link followed, and no directory whose name starts with a dot.
 */
export const agentMemory = {
  id: "agent-memory",
  description:
    "Each agent's own memory is on the way its definition says, and its home directory is kept from one request to the next.",
  carries: ["agent-memory"],
  phases: [],
  async prepare({ agents }) {
    return { agents: agentMemoryOn(agents, "agent-memory") };
  },
  // The home stays: it is where an agent keeps what it remembers.
  async betweenRequests() {},
  briefs: noBriefs,
  /** The files each agent's memory held when the run ended, where its definition says they live. */
  async found(ctx) {
    return agentMemoryFiles(ctx);
  },
  async teardown() {},
};

/** Each agent's own memory switched off the way its definition says (`memory.off`). */
function agentMemoryOff(agents, arm) {
  const out = {};
  for (const [id, agent] of agents) {
    const off = agent.memory?.off;
    // An agent whose definition does not say how its memory is turned off cannot be in this arm:
    // "probably off" would make the floor of the whole comparison a guess.
    if (!off) throw new Error(`agent ${id} does not define memory.off, so the ${arm} arm cannot run it`);
    out[id] = {
      env: { ...(off.env ?? {}) },
      record: { memory: "off", summary: off.summary, env: Object.keys(off.env ?? {}).sort() },
    };
  }
  return out;
}

/** Each agent's own memory switched on the way its definition says (`memory.on`). */
function agentMemoryOn(agents, arm) {
  const out = {};
  for (const [id, agent] of agents) {
    const on = agent.memory?.on;
    // "On by default" is a claim about one version of an agent; the definition has to make it.
    if (!on) throw new Error(`agent ${id} does not define memory.on, so the ${arm} arm cannot run it`);
    out[id] = {
      env: { ...(on.env ?? {}) },
      record: {
        memory: "on",
        summary: on.summary,
        env: Object.keys(on.env ?? {}).sort(),
        features: [...(on.features ?? [])],
      },
    };
  }
  return out;
}

/** The files each agent's own memory held when the run ended, where its definition says they live. */
async function agentMemoryFiles({ agents, agentHome, side = sameAccount() }) {
  const out = {};
  for (const [id, agent] of agents) {
    const held = [];
    for (const pattern of agent.memory?.on?.files ?? []) {
      const [dirs] = await files(side, [{ op: "match", path: agentHome(id), pattern }]);
      const listed = await files(
        side,
        dirs.map((dir) => ({ op: "list", path: join(agentHome(id), dir) })),
      );
      for (const list of listed) for (const { file, bytes } of list) held.push({ in: pattern, file, bytes });
    }
    out[id] = { files: held };
  }
  return { agents: out };
}

/** The flag Orrery's memory is behind while it incubates (ADR 0012). */
export const MEMORY_FLAG = "project-memory";

/**
 * The phases of Orrery's memory the two Orrery arms turn on, in the order a request meets them:
 * what the person tells it (`explicit`, #1397), the brief each step is given (`brief`, #1396),
 * the search and mark tools (`search`, #1398; `marks`, #1401). Consolidation (#1402) and
 * admission (#1403) are off in this release of the arms: what an agent learns waits for a
 * person's review, which the scripted person does not do.
 */
export const ORRERY_PHASES = ["explicit", "brief", "search", "marks"];

/**
 * Every workspace's memory settings in the Orrery arms. The benchmark's repositories are
 * throwaway and never published, so a person's private notes may be given to its agents
 * (`privateEntries`): a note a person adds is private unless they say otherwise.
 */
export const ORRERY_MEMORY_CONFIG = { privateEntries: true, search: true, marks: true };

/** The Orrery agent settings and record of the Orrery arms, for an agent with its own memory `mode`. */
function orrerySettings(agent, mode) {
  const tools = agent.memory?.orrery;
  return {
    // Orrery switches the agent's own memory itself (#1399), and keeps instruction files read.
    settings: { ownMemory: mode, ...(tools?.agent ?? {}) },
    record: {
      orrery: "on",
      ownMemory: mode,
      settings: Object.keys(tools?.agent ?? {}).sort(),
      ...(tools ? { tools: tools.summary } : {}),
    },
  };
}

/** What a request's turns were given by Orrery's memory, from their `agent.turn.started` receipts. */
async function receipts(_ctx, { call, runId }) {
  const briefs = [];
  let after;
  for (;;) {
    const page = await call("runs.events", {
      runId,
      types: ["agent.turn.started"],
      ...(after === undefined ? {} : { after }),
    });
    for (const event of page.events) {
      const memory = event.payload?.memory;
      if (!memory) continue;
      // A receipt that does not count its brief is from a daemon before #1400: its size is unknown, not 0.
      if (!Number.isSafeInteger(memory.bytes) || memory.bytes < 0)
        throw new Error("a turn's memory receipt does not say the size of its brief");
      briefs.push({ bytes: memory.bytes, entries: memory.entries.map((entry) => entry.id) });
    }
    if (!page.hasMore || page.nextCursor === undefined) return briefs;
    after = page.nextCursor;
  }
}

/** The person tells Orrery's memory what the request's `remember` says, as `orrery memory add` does. */
async function tell(_ctx, { call, notes }) {
  for (const note of notes) await call("memory.add", { ...note });
}

const ORRERY_DAEMON = { env: { ORRERY_EXPERIMENTAL: MEMORY_FLAG } };

export const orreryMemory = {
  id: "orrery-memory",
  description:
    "Orrery's memory is on and carried in Orrery's store from one request to the next; each agent's own memory is off the way its definition says and switched off by Orrery as well, and its home directory is new for every request.",
  carries: ["orrery-memory"],
  phases: ORRERY_PHASES,
  async prepare({ agents }) {
    // The floor, with Orrery's memory on top: what `no-memory` switches off (an instruction file
    // an agent could write for itself included) stays off, so only Orrery's store carries.
    const own = agentMemoryOff(agents, "orrery-memory");
    const out = {};
    for (const [id, agent] of agents) {
      const orrery = orrerySettings(agent, "off");
      out[id] = { env: own[id].env, settings: orrery.settings, record: { ...own[id].record, ...orrery.record } };
    }
    return { agents: out, daemon: ORRERY_DAEMON, config: { memory: ORRERY_MEMORY_CONFIG } };
  },
  // Only Orrery's store carries: the agents start every request with nothing of their own.
  betweenRequests: freshHomes,
  remember: tell,
  briefs: receipts,
  async teardown() {},
};

export const both = {
  id: "both",
  description:
    "Orrery's memory is on and carried in Orrery's store, and each agent's own memory is on the way its definition says, with its home directory kept from one request to the next.",
  carries: ["orrery-memory", "agent-memory"],
  phases: ORRERY_PHASES,
  async prepare({ agents }) {
    const own = agentMemoryOn(agents, "both");
    const out = {};
    for (const [id, agent] of agents) {
      const orrery = orrerySettings(agent, "on");
      out[id] = { env: own[id].env, settings: orrery.settings, record: { ...own[id].record, ...orrery.record } };
    }
    return { agents: out, daemon: ORRERY_DAEMON, config: { memory: ORRERY_MEMORY_CONFIG } };
  },
  async betweenRequests() {},
  remember: tell,
  briefs: receipts,
  async found(ctx) {
    return agentMemoryFiles(ctx);
  },
  async teardown() {},
};

/** The repository this benchmark is in: Orrery's own workflows and templates are there. */
const REPOSITORY = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");

/** The workflow Orrery consolidates with, and the one prompt it needs (#1402). */
export const CONSOLIDATE_WORKFLOW = "memory-consolidate";
export const CONSOLIDATE_FILES = {
  workflows: [join(REPOSITORY, "workflows", "memory-consolidate.yaml")],
  templates: [join(REPOSITORY, "templates", "memory", "*.md")],
};

/**
 * The phases of the learning arm: the Orrery arms' own, then what Orrery learns for itself after
 * a request (`consolidate`, #1402), and the scripted person's review of what it proposed
 * (`review`, #1403 with admission `ask`: the person accepts every proposed note as it is worded).
 */
export const LEARNING_PHASES = [...ORRERY_PHASES, "consolidate", "review"];

/** The longest the harness waits for a request's consolidation to end. */
export const LEARN_TIMEOUT_MS = 15 * 60_000;
/** The statuses a consolidation run ends in. */
const ENDED = new Set(["succeeded", "failed", "cancelled"]);
const pause = (ms) => new Promise((done) => setTimeout(done, ms));

/**
 * After a request: wait for every consolidation Orrery started since `since` (the request's
 * submission) to end, then accept every note waiting for the person whose `call` this is. A
 * consolidation that never starts or never ends is the request's error, not a note nobody made.
 */
export async function learnAndReview(_ctx, { call, since, timeoutMs = LEARN_TIMEOUT_MS, every = 500, sleep = pause }) {
  const deadline = Date.now() + timeoutMs;
  let runs;
  for (;;) {
    ({ runs } = await call("runs.list", { workflowId: CONSOLIDATE_WORKFLOW, createdFrom: since, roots: true }));
    if (runs.length > 0 && runs.every((run) => ENDED.has(run.status))) break;
    if (Date.now() >= deadline)
      throw new Error(
        runs.length === 0
          ? "Orrery did not start a consolidation of the request"
          : "Orrery's consolidation of the request did not end in time",
      );
    await sleep(every);
  }
  const failed = runs.filter((run) => run.status !== "succeeded").length;
  const { waiting } = await call("memory.digest", { since });
  let accepted = 0;
  for (const entry of waiting) {
    await call("memory.accept", { id: entry.id });
    accepted++;
  }
  return { consolidations: runs.length, failed, proposed: waiting.length, accepted };
}

export const orreryLearning = {
  id: "orrery-learning",
  description:
    "Orrery's memory alone, as under `orrery-memory`, and what Orrery learns for itself: after each request it consolidates the request's record into proposed notes, and the person accepts every one of them before the next request.",
  carries: ["orrery-memory"],
  phases: LEARNING_PHASES,
  async prepare(ctx) {
    const armed = await orreryMemory.prepare(ctx);
    // The consolidation step is an agent turn of the run's own agent: the first, in a configuration of two.
    const [consolidator] = ctx.agents.keys();
    for (const id of Object.keys(armed.agents))
      armed.agents[id].record = { ...armed.agents[id].record, consolidates: id === consolidator };
    return {
      ...armed,
      config: {
        memory: { ...ORRERY_MEMORY_CONFIG, admission: "ask", consolidate: { enabled: true, agent: consolidator } },
      },
      // The shipped workflow's step is done by the `reviewer` role, which no configuration here fills.
      roles: { reviewer: consolidator },
      ...CONSOLIDATE_FILES,
    };
  },
  betweenRequests: freshHomes,
  remember: tell,
  briefs: receipts,
  learn: learnAndReview,
  async teardown() {},
};

/** The arms the harness knows, by id. */
export const ARMS = new Map([
  [noMemory.id, noMemory],
  [agentMemory.id, agentMemory],
  [orreryMemory.id, orreryMemory],
  [both.id, both],
  [orreryLearning.id, orreryLearning],
]);
