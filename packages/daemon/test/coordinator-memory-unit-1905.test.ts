/**
 * `CoordinatorMemory` (#1905) on its own, over a stand-in memory service: honest outcomes when a
 * proposal's write fails, the per-turn bound, and the flag and authority checks.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MemoryEntry, MutationActor } from "@orrery/core";
import { MEMORY_PROPOSALS_PER_TURN } from "@orrery/engine";
import { CoordinatorMemory, type CoordinatorMemoryOptions } from "../src/coordinator/memory.js";

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "project-memory");
});
afterEach(() => vi.unstubAllEnvs());

const ACTOR: MutationActor = { principalId: "laptop", credentialId: "cred-1" };

type Service = CoordinatorMemoryOptions["service"];

function memory(
  service: Partial<Service>,
  holds: CoordinatorMemoryOptions["holds"] = () => true,
  settings: CoordinatorMemoryOptions["settings"] = () => ({ search: true, marks: true }),
) {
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
    settings,
    holds,
  });
}

const ALLOW = { reads: true, mutations: true };
const policy =
  (p: { reads: boolean; mutations: boolean } = ALLOW) =>
  () =>
    p;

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
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), policy())).toMatchObject({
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
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), policy())).toMatchObject({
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
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), policy())).toMatchObject({ outcome: "error" });
    expect(back).not.toHaveBeenCalled();
  });

  it("the guard refuses a call whose turn ended", async () => {
    const m = memory({
      proposeFromCoordinator: async (_a, _f, _p, _w, options) => {
        options?.guard?.();
        return { id: "mem_x" } as MemoryEntry;
      },
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, { ...call(), live: () => false }, policy())).toMatchObject({
      outcome: "error",
      code: "RUN_STATE",
    });
  });

  it(`keeps at most ${MEMORY_PROPOSALS_PER_TURN} proposals per turn`, async () => {
    const m = memory({});
    for (let i = 0; i < MEMORY_PROPOSALS_PER_TURN; i++)
      expect((await m.call(ACTOR, "memory_propose", NOTE, call(`c${i}`), policy())).outcome).toBe("ok");
    expect(await m.call(ACTOR, "memory_propose", NOTE, call("over"), policy())).toMatchObject({
      code: "LIMIT_EXCEEDED",
    });
    // A new turn starts again.
    expect((await m.call(ACTOR, "memory_propose", NOTE, call("next", "turn_2"), policy())).outcome).toBe("ok");
  });

  it("proposes only inside a journaled call", async () => {
    expect(await memory({}).call(ACTOR, "memory_propose", NOTE, undefined, policy())).toMatchObject({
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
    expect(denied.tools(ACTOR, ALLOW)).toEqual([]);
    expect(await denied.brief(ACTOR)).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const off = memory({ briefForActor });
    expect(off.tools(ACTOR, ALLOW)).toEqual([]);
    expect(await off.brief(ACTOR)).toBeUndefined();
    expect(briefForActor).not.toHaveBeenCalled();
  });

  it("search is a read: refused while coordinator reads are denied", async () => {
    const m = memory({});
    expect(m.tools(ACTOR, { reads: false, mutations: true }).map((t) => t.name)).toEqual(["memory_propose"]);
    expect(
      (await m.call(ACTOR, "memory_search", { query: "x" }, call(), policy({ reads: false, mutations: true }))).outcome,
    ).toBe("denied");
  });

  it("memory_propose is off while coordinator.approvals denies mutations, and search is not", async () => {
    const write = vi.fn(async () => ({ id: "mem_x" }) as MemoryEntry);
    const m = memory({ proposeFromCoordinator: write });
    const deny = { reads: true, mutations: false };
    expect(m.tools(ACTOR, deny).map((t) => t.name)).toEqual(["memory_search"]);
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), policy(deny))).toMatchObject({
      outcome: "denied",
      code: "NOT_SUPPORTED",
    });
    expect(write).not.toHaveBeenCalled();
  });

  it("a policy that denies mutations once the call started refuses the write under the journal's lock", async () => {
    let mutations = true;
    let wrote = false;
    const m = memory({
      proposeFromCoordinator: async (_a, _f, _p, _w, options) => {
        // Turned to `mutate: deny` after the call's first checks, as the journal's lock is taken.
        mutations = false;
        options?.guard?.();
        wrote = true;
        return { id: "mem_x" } as MemoryEntry;
      },
    });
    expect(await m.call(ACTOR, "memory_propose", NOTE, call(), () => ({ reads: true, mutations }))).toMatchObject({
      outcome: "denied",
      code: "NOT_SUPPORTED",
    });
    expect(wrote).toBe(false);
  });
});

describe("CoordinatorMemory: a brief's dispatch check", () => {
  const composed = {
    text: "a note",
    hash: "00",
    entries: [{ id: "mem_1", revision: "r1" }],
    tokens: 2,
    omitted: { over: 0, private: 0, core: 0 },
  };

  it("holds while nothing changed; then names revocation, project memory off and every scope change", async () => {
    let allowed = true;
    let live: { privateEntries?: boolean; briefTokens?: number; repo?: string } = { privateEntries: true };
    let person: string | undefined = "owner";
    const m = memory(
      { briefForActor: async () => composed, personOf: () => person },
      () => allowed,
      () => live,
    );
    const brief = (await m.brief(ACTOR))!;
    expect(brief.text).toBe("a note");
    expect(m.withheld(ACTOR, brief)).toBeUndefined();

    allowed = false;
    expect(m.withheld(ACTOR, brief)).toBe("authority");
    allowed = true;

    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(m.withheld(ACTOR, brief)).toBe("authority");
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "project-memory");

    for (const changed of [{ privateEntries: false }, { privateEntries: true, briefTokens: 10 }]) {
      live = changed;
      expect(m.withheld(ACTOR, brief), JSON.stringify(changed)).toBe("scope");
    }
    live = { privateEntries: true };
    person = "someone-else";
    expect(m.withheld(ACTOR, brief)).toBe("scope");
    person = "owner";
    expect(m.withheld(ACTOR, brief)).toBeUndefined();
  });

  it("a check that throws withholds the brief", async () => {
    let throws = false;
    const m = memory({ briefForActor: async () => composed }, () => {
      if (throws) throw new Error("credential store away");
      return true;
    });
    const brief = (await m.brief(ACTOR))!;
    throws = true;
    expect(m.withheld(ACTOR, brief)).toBe("authority");
  });

  it("a brief whose scope changed while it was composed is not returned at all", async () => {
    let live = { privateEntries: true };
    const m = memory(
      {
        briefForActor: async () => {
          live = { privateEntries: false };
          return composed;
        },
      },
      () => true,
      () => live,
    );
    expect(await m.brief(ACTOR)).toBeUndefined();
  });
});
