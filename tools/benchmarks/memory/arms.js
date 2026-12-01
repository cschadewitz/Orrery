/**
 * The memory arms (#1388). An arm is a small adapter that says how memory is set up for a run:
 *
 *   id, description
 *   carries            what survives from one request to the next besides the repository itself
 *   prepare(ctx)       before the daemon starts: returns `{ agents: { <agentId>: { env, record } } }`,
 *                      the extra environment for each agent and what was switched, for the report
 *   betweenRequests(ctx)  after each request and before the next: remove what must not carry
 *   briefBytes(ctx)    the size of the memory brief ORCA gave a request's sessions; 0 without one
 *   found(ctx)         optional, after the daemon stops and before anything is removed: returns
 *                      `{ agents: { <agentId>: { ... } } }`, what the run left behind, added to
 *                      what `prepare` recorded for that agent
 *   teardown(ctx)      after that
 *
 * `ctx` is `{ agents, agentHome(agentId), workspace, root }`, with `agents` the run's agent
 * definitions by id. Two arms ship here: `no-memory`, the floor, and `agent-memory`, the agents'
 * own memory as their definitions switch it on (#1390). The two ORCA arms arrive with ORCA's
 * memory (#1400).
 */
import { lstat, mkdir, readdir, rm } from "node:fs/promises";
import { join } from "node:path";

export const noMemory = {
  id: "no-memory",
  description: "Each agent's own memory is off and its home directory is new for every request.",
  carries: [],
  async prepare({ agents }) {
    const out = {};
    for (const [id, agent] of agents) {
      const off = agent.memory?.off;
      // An agent whose definition does not say how its memory is turned off cannot be in this arm:
      // "probably off" would make the floor of the whole comparison a guess.
      if (!off) throw new Error(`agent ${id} does not define memory.off, so the no-memory arm cannot run it`);
      out[id] = {
        env: { ...(off.env ?? {}) },
        record: { memory: "off", summary: off.summary, env: Object.keys(off.env ?? {}).sort() },
      };
    }
    return { agents: out };
  },
  async betweenRequests({ agents, agentHome }) {
    for (const id of agents.keys()) {
      await rm(agentHome(id), { recursive: true, force: true });
      await mkdir(agentHome(id), { recursive: true });
    }
  },
  briefBytes: () => 0,
  async teardown() {},
};

/** The directories under `dir` that `pattern` names: path segments, with `*` for any one of them. */
async function matching(dir, pattern) {
  let found = [dir];
  for (const segment of pattern.split("/")) {
    const next = [];
    for (const at of found) {
      const entries = await readdir(at, { withFileTypes: true }).catch(() => []);
      for (const entry of entries)
        if (entry.isDirectory() && (segment === "*" || entry.name === segment)) next.push(join(at, entry.name));
    }
    found = next.sort();
  }
  return found;
}

/**
 * Every file under `dir`, as sorted paths relative to it with `/` between segments. Directories
 * whose name starts with a dot are left out: an agent's bookkeeping (Codex keeps a git
 * repository there), not what it remembers. Only ordinary files and directories count, here
 * and in `matching`: a link an agent left in its home is not followed, so nothing outside the
 * home is listed or measured.
 */
async function filesUnder(dir, prefix = "") {
  const out = [];
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : 1))) {
    if (entry.isDirectory() && entry.name.startsWith(".")) continue;
    if (entry.isDirectory()) out.push(...(await filesUnder(join(dir, entry.name), `${prefix}${entry.name}/`)));
    else if (entry.isFile()) out.push(`${prefix}${entry.name}`);
  }
  return out;
}

export const agentMemory = {
  id: "agent-memory",
  description:
    "Each agent's own memory is on the way its definition says, and its home directory is kept from one request to the next.",
  carries: ["agent-memory"],
  async prepare({ agents }) {
    const out = {};
    for (const [id, agent] of agents) {
      const on = agent.memory?.on;
      // "On by default" is a claim about one version of an agent; the definition has to make it.
      if (!on) throw new Error(`agent ${id} does not define memory.on, so the agent-memory arm cannot run it`);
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
    return { agents: out };
  },
  // The home stays: it is where an agent keeps what it remembers.
  async betweenRequests() {},
  briefBytes: () => 0,
  /** The files each agent's memory held when the run ended, where its definition says they live. */
  async found({ agents, agentHome }) {
    const out = {};
    for (const [id, agent] of agents) {
      const files = [];
      for (const pattern of agent.memory?.on?.files ?? [])
        for (const dir of await matching(agentHome(id), pattern))
          for (const file of await filesUnder(dir))
            files.push({ in: pattern, file, bytes: (await lstat(join(dir, file))).size });
      out[id] = { files };
    }
    return { agents: out };
  },
  async teardown() {},
};

/** The arms the harness knows, by id. */
export const ARMS = new Map([
  [noMemory.id, noMemory],
  [agentMemory.id, agentMemory],
]);
