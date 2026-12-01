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
 * definitions by id. Only `no-memory` ships here: the floor. `agent-memory` arrives with the real
 * agents (#1390) and the two ORCA arms with ORCA's memory (#1400).
 */
import { mkdir, rm } from "node:fs/promises";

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

/** The arms the harness knows, by id. */
export const ARMS = new Map([[noMemory.id, noMemory]]);
