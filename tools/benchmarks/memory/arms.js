/**
 * The memory arms (#1388). An arm is a small adapter that says how memory is set up for a run:
 *
 *   id, description
 *   carries            what survives from one request to the next besides the repository itself
 *   prepare(ctx)       before the daemon starts: returns `{ agents: { <agentId>: { env, record } } }`,
 *                      the extra environment for each agent and what was switched, for the report
 *   betweenRequests(ctx)  after each request and before the next: remove what must not carry
 *   briefBytes(ctx)    the size of the memory brief Orrery gave a request's sessions; 0 without one
 *   found(ctx)         optional, after the daemon stops and before anything is removed: returns
 *                      `{ agents: { <agentId>: { ... } } }`, what the run left behind, added to
 *                      what `prepare` recorded for that agent
 *   teardown(ctx)      after that
 *
 * `ctx` is `{ agents, agentHome(agentId), workspace, root, side }`, with `agents` the run's agent
 * definitions by id and `side` the agents' side (side.js), where the homes are: an arm changes
 * and reads them through it, and through nothing else. Two arms ship here: `no-memory`, the floor, and `agent-memory`, the agents'
 * own memory as their definitions switch it on (#1390). The two Orrery arms arrive with Orrery's
 * memory (#1400).
 */
import { join } from "node:path";

import { files, sameAccount } from "./side.js";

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
  async betweenRequests({ agents, agentHome, side = sameAccount() }) {
    await files(
      side,
      [...agents.keys()].flatMap((id) => [
        { op: "remove", path: agentHome(id) },
        { op: "mkdir", path: agentHome(id) },
      ]),
    );
  },
  briefBytes: () => 0,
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
  async found({ agents, agentHome, side = sameAccount() }) {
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
  },
  async teardown() {},
};

/** The arms the harness knows, by id. */
export const ARMS = new Map([
  [noMemory.id, noMemory],
  [agentMemory.id, agentMemory],
]);
