/**
 * `CoordinatorMemory` (#1905) on its own, over a stand-in memory service: honest outcomes when a
 * proposal's write fails, the per-turn bound, and the flag and authority checks.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MemoryEntry, MutationActor } from "@orrery/core";
import { MEMORY_PROPOSALS_PER_TURN } from "@orrery/engine";
import { CoordinatorMemory, type CoordinatorMemoryOptions } from "../src/coordinator/memory.js";

beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "coordinator,project-memory"));
afterEach(() => vi.unstubAllEnvs());

const ACTOR: MutationActor = { principalId: "laptop", credentialId: "cred-1" };

type Service = CoordinatorMemoryOptions["service"];

function memory(service: Partial<Service>, holds: CoordinatorMemoryOptions["holds"] = () => true) {
  return new CoordinatorMemory({
    service: {
      personOf: () => "owner",
      briefForActor: async () => undefined,
      searchForActor: async () => ({ text: "", entries: [], omitted: 0 }),
      proposeFromCoordinator: async () => ({ id: "mem_1" }) as MemoryEntry,
      coordinatorProposal: async () => undefined,
      ...service,
    },
    workspace: "ws",
    settings: () => ({ search: true, marks: true }),
    holds,
  });
}

const call = (callId = "call_1", turnId = "turn_1") => ({ threadId: "thr_1", turnId, callId, live: () => true });
const NOTE = { kind: "lesson", text: "a note" };

describe("CoordinatorMemory", () => {
  it("a write that fails after its last check is read back: landed, it is reported proposed", async () => {
    const m = memory({
      proposeFromCoordinator: async (_a, _f, _p, _w, options) => {
        options?.guard?.();
        throw new Error("disk went away");
      },
      coordinatorProposal: async () => ({ id: "mem_landed" }) as MemoryEntry,
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), true)).toMatchObject({
      outcome: "ok",
      refs: ["mem_landed"],
    });
  });

  it("a write whose outcome cannot be read back is reported unknown, never as either", async () => {
    const m = memory({
      proposeFromCoordinator: async (_a, _f, _p, _w, options) => {
        options?.guard?.();
        throw new Error("disk went away");
      },
      coordinatorProposal: async () => {
        throw new Error("still away");
      },
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), true)).toMatchObject({
      outcome: "error",
      code: "OUTCOME_UNKNOWN",
    });
  });

  it("a write refused before the lock is an error and is not read back", async () => {
    const back = vi.fn();
    const m = memory({
      proposeFromCoordinator: async () => {
        throw new Error("bad kind");
      },
      coordinatorProposal: back,
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), true)).toMatchObject({ outcome: "error" });
    expect(back).not.toHaveBeenCalled();
  });

  it("the guard refuses a call whose turn ended", async () => {
    const m = memory({
      proposeFromCoordinator: async (_a, _f, _p, _w, options) => {
        options?.guard?.();
        return { id: "mem_x" } as MemoryEntry;
      },
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, { ...call(), live: () => false }, true)).toMatchObject({
      outcome: "error",
      code: "RUN_STATE",
    });
  });

  it(`keeps at most ${MEMORY_PROPOSALS_PER_TURN} proposals per turn`, async () => {
    const m = memory({});
    for (let i = 0; i < MEMORY_PROPOSALS_PER_TURN; i++)
      expect((await m.call(ACTOR, "memory_propose", NOTE, call(`c${i}`), true)).outcome).toBe("ok");
    expect(await m.call(ACTOR, "memory_propose", NOTE, call("over"), true)).toMatchObject({
      code: "LIMIT_EXCEEDED",
    });
    // A new turn starts again.
    expect((await m.call(ACTOR, "memory_propose", NOTE, call("next", "turn_2"), true)).outcome).toBe("ok");
  });

  it("proposes only inside a journaled call", async () => {
    expect(await memory({}).call(ACTOR, "memory_propose", NOTE, undefined, true)).toMatchObject({
      outcome: "denied",
      code: "RUN_STATE",
    });
  });

  it("offers nothing, and briefs nothing, with project-memory off or without the permission", async () => {
    const briefForActor = vi.fn(async () => ({
      text: "t",
      hash: "00",
      entries: [],
      tokens: 1,
      omitted: { over: 0, private: 0, core: 0 },
    }));
    const denied = memory({ briefForActor }, () => false);
    expect(denied.tools(ACTOR, true)).toEqual([]);
    expect(await denied.brief(ACTOR)).toBeUndefined();
    vi.stubEnv("ORRERY_INCUBATING", "coordinator");
    const off = memory({ briefForActor });
    expect(off.tools(ACTOR, true)).toEqual([]);
    expect(await off.brief(ACTOR)).toBeUndefined();
    expect(briefForActor).not.toHaveBeenCalled();
  });

  it("search is a read: refused while coordinator reads are denied", async () => {
    const m = memory({});
    expect(m.tools(ACTOR, false).map((t) => t.name)).toEqual(["memory_propose"]);
    expect((await m.call(ACTOR, "memory_search", { query: "x" }, call(), false)).outcome).toBe("denied");
  });
});
