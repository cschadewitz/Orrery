// The memory journal and its reducer (#1393, ADR 0012).
import { describe, expect, it } from "vitest";
import {
  EMPTY_MEMORY_STATE,
  MemoryEntrySchema,
  MemoryEventSchema,
  OrcaError,
  applyMemoryEvent,
  memoryEntries,
  reduceMemory,
  type MemoryEntryInput,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryLevel,
  type MemoryOrigin,
  type MemoryState,
} from "../src/index.js";

const person: MemoryOrigin = { kind: "person", actor: "casey" };
const agent: MemoryOrigin = { kind: "agent", actor: "claude-code", runId: "run_1" };

const entryInput = (id: string, overrides: Partial<MemoryEntryInput> = {}): MemoryEntryInput => ({
  id,
  kind: "convention",
  owner: { kind: "shared" },
  place: { kind: "everywhere" },
  text: `text of ${id}`,
  sources: [{ kind: "run", ref: "run_1" }],
  trust: "inferred",
  validFrom: "2026-12-01T00:00:00Z",
  origin: agent,
  createdAt: "2026-12-01T00:00:00Z",
  updatedAt: "2026-12-01T00:00:00Z",
  ...overrides,
});

/** A journal from inputs: seq from 0, ids and times in order, each event parsed by its schema. */
function journal(inputs: readonly MemoryEventInput[], from = 0): MemoryEvent[] {
  return inputs.map((input, i) =>
    MemoryEventSchema.parse({
      ...input,
      id: `mev_${from + i}`,
      seq: from + i,
      at: new Date(Date.UTC(2026, 11, 1, 0, 0, from + i)).toISOString(),
    }),
  );
}
const add = (id: string, overrides: Partial<MemoryEntryInput> = {}, origin = agent, ownerApprovedBy?: string) =>
  ({
    type: "memory.added",
    origin,
    payload: {
      entry: MemoryEntrySchema.parse(entryInput(id, overrides)),
      ...(ownerApprovedBy ? { ownerApprovedBy } : {}),
    },
  }) as MemoryEventInput;

const refusal = (fn: () => unknown): string => {
  try {
    fn();
  } catch (error) {
    expect(error).toBeInstanceOf(OrcaError);
    expect((error as OrcaError).code).toBe("MEMORY_INVALID");
    return (error as Error).message;
  }
  throw new Error("expected MEMORY_INVALID");
};

describe("the memory entry schema", () => {
  it("refuses an entry without sources: no source, no entry", () => {
    expect(() => MemoryEntrySchema.parse(entryInput("mem_1", { sources: [] }))).toThrow(/at least one source/);
  });

  it("defaults to a private, proposed L1 note", () => {
    const entry = MemoryEntrySchema.parse(entryInput("mem_1"));
    expect([entry.visibility, entry.status, entry.level]).toEqual(["private", "proposed", "L1"]);
  });
});

describe("reduceMemory", () => {
  it("follows an entry through its life", () => {
    const state = reduceMemory(
      journal([
        add("mem_1", { topic: "test-runner" }),
        { type: "memory.activated", origin: { kind: "policy", policy: "two-sources" }, payload: { entryId: "mem_1" } },
        {
          type: "memory.marked-stale",
          origin: { kind: "system" },
          payload: { entryId: "mem_1", reason: "source moved" },
        },
        { type: "memory.confirmed", origin: person, payload: { entryId: "mem_1" } },
        {
          type: "memory.level-moved",
          origin: person,
          payload: { entryId: "mem_1", from: "L1", to: "L3", reason: "pin" },
        },
        add("mem_2", { supersedes: ["mem_1"], status: "active", trust: "stated" }, person),
      ]),
    );
    const [one, two] = memoryEntries(state);
    expect(one).toMatchObject({
      id: "mem_1",
      status: "superseded",
      supersededBy: "mem_2",
      trust: "confirmed",
      level: "L3",
      lastConfirmed: "2026-12-01T00:00:03.000Z",
      updatedAt: "2026-12-01T00:00:05.000Z",
    });
    expect(two).toMatchObject({ id: "mem_2", status: "active", supersedes: ["mem_1"] });
    expect(state.nextSeq).toBe(6);
  });

  it("forgets an entry to a tombstone that keeps its id, time and actor, never its text", () => {
    const state = reduceMemory(
      journal([
        add("mem_1", { text: "the secret recipe" }),
        { type: "memory.forgotten", origin: person, payload: { entryId: "mem_1" } },
      ]),
    );
    expect(memoryEntries(state)).toEqual([]);
    expect(state.forgotten).toEqual({ mem_1: { id: "mem_1", at: "2026-12-01T00:00:01.000Z", origin: person } });
    expect(JSON.stringify(state)).not.toContain("secret recipe");
    // A forgotten id is never reused.
    expect(refusal(() => applyMemoryEvent(state, journal([add("mem_1")], 2)[0]!))).toMatch(/forgotten/);
  });

  it("links copies, and never makes a copy less private than its original", () => {
    const base = reduceMemory(
      journal([add("mem_1", { visibility: "private" }), add("mem_2", { visibility: "shareable" })]),
    );
    const copied = applyMemoryEvent(
      base,
      journal(
        [add("mem_3", { copyOf: "mem_2", visibility: "private", place: { kind: "project", workspace: "ws" } })],
        2,
      )[0]!,
    );
    expect(copied.entries.mem_2!.copies).toEqual(["mem_3"]);
    expect(base.entries.mem_2!.copies).toEqual([]);
    expect(
      refusal(() =>
        applyMemoryEvent(base, journal([add("mem_3", { copyOf: "mem_1", visibility: "shareable" })], 2)[0]!),
      ),
    ).toMatch(/less private/);
  });

  it("makes a user's entry shared only with that user's OK, and never copies it to another user", () => {
    const casey = { kind: "user", principal: "casey" } as const;
    const base = reduceMemory(journal([add("mem_1", { owner: casey })]));
    const next = (input: MemoryEventInput) => () => applyMemoryEvent(base, journal([input], 1)[0]!);
    expect(refusal(next(add("mem_2", { copyOf: "mem_1" })))).toMatch(/needs casey's OK/);
    expect(refusal(next(add("mem_2", { copyOf: "mem_1" }, agent, "robin")))).toMatch(/needs casey's OK/);
    expect(refusal(next(add("mem_2", { copyOf: "mem_1", owner: { kind: "user", principal: "robin" } })))).toMatch(
      /another user/,
    );
    expect(next(add("mem_2", { copyOf: "mem_1" }, person, "casey"))().entries.mem_2!.owner).toEqual({ kind: "shared" });
    expect(next(add("mem_2", { copyOf: "mem_1", owner: casey, place: { kind: "repo", repo: "r" } }))()).toBeDefined();
  });

  it("lets only a person or a named policy put an entry in the pinned core (L3)", () => {
    const base = reduceMemory(journal([add("mem_1")]));
    const move = (origin: MemoryOrigin, to: MemoryLevel = "L3") =>
      journal(
        [{ type: "memory.level-moved", origin, payload: { entryId: "mem_1", from: "L1", to, reason: "used often" } }],
        1,
      )[0]!;
    expect(refusal(() => applyMemoryEvent(base, move(agent)))).toMatch(/L3/);
    expect(refusal(() => applyMemoryEvent(base, move({ kind: "policy" })))).toMatch(/L3/);
    expect(refusal(() => applyMemoryEvent(base, move({ kind: "system" })))).toMatch(/L3/);
    expect(applyMemoryEvent(base, move({ kind: "policy", policy: "used-in-ten-runs" })).entries.mem_1!.level).toBe(
      "L3",
    );
    expect(applyMemoryEvent(base, move(agent, "L2")).entries.mem_1!.level).toBe("L2");
    expect(refusal(() => reduceMemory(journal([add("mem_9", { level: "L3" })])))).toMatch(/L3/);
    expect(reduceMemory(journal([add("mem_9", { level: "L3", trust: "stated" }, person)])).entries.mem_9!.level).toBe(
      "L3",
    );
  });

  it.each<[string, MemoryEventInput[]]>([
    ["a sequence gap", []],
    ["an unknown entry", [{ type: "memory.activated", origin: person, payload: { entryId: "mem_9" } }]],
    [
      "activating an active entry",
      [add("mem_2", { status: "active" }), { type: "memory.activated", origin: person, payload: { entryId: "mem_2" } }],
    ],
    [
      "a stale mark on a proposed entry",
      [{ type: "memory.marked-stale", origin: person, payload: { entryId: "mem_1", reason: "r" } }],
    ],
    [
      "a level move from the wrong level",
      [
        {
          type: "memory.level-moved",
          origin: person,
          payload: { entryId: "mem_1", from: "L2", to: "L3", reason: "r" },
        },
      ],
    ],
    [
      "a level move to the same level",
      [
        {
          type: "memory.level-moved",
          origin: person,
          payload: { entryId: "mem_1", from: "L1", to: "L1", reason: "r" },
        },
      ],
    ],
    ["a duplicate id", [add("mem_1")]],
    [
      "an entry superseding itself",
      [{ type: "memory.superseded", origin: person, payload: { entryId: "mem_1", by: "mem_1" } }],
    ],
    ["superseding twice", [add("mem_2", { supersedes: ["mem_1"] }), add("mem_3", { supersedes: ["mem_1"] })]],
    ["a new entry written as superseded", [add("mem_2", { status: "superseded" })]],
    ["a new entry with copies already", [add("mem_2", { copies: ["mem_1"] })]],
  ])("refuses %s", (name, inputs) => {
    const base = reduceMemory(journal([add("mem_1")]));
    const events = journal(inputs, 1);
    if (name === "a sequence gap") events.push(journal([add("mem_2")], 5)[0]!);
    expect(refusal(() => reduceMemory(events, base))).toBeTruthy();
  });
});

// ------------------------------------------------------------ property: batching never matters

/** mulberry32: a small seeded generator, so a failure names its seed. */
function random(seed: number) {
  let a = seed >>> 0;
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return {
    next,
    int: (n: number) => Math.floor(next() * n),
    pick: <T>(xs: readonly T[]) => xs[Math.floor(next() * xs.length)]!,
  };
}

const LEVELS: readonly MemoryLevel[] = ["L1", "L2", "L3"];
const ORIGINS: readonly MemoryOrigin[] = [person, agent, { kind: "policy", policy: "two-sources" }, { kind: "system" }];

/** A valid journal of `length` events: each step picks something that applies to the state so far. */
function validJournal(seed: number, length: number): MemoryEvent[] {
  const r = random(seed);
  const events: MemoryEvent[] = [];
  let state = EMPTY_MEMORY_STATE;
  let made = 0;
  while (events.length < length) {
    const entries = memoryEntries(state);
    const live = entries.filter((e) => e.status !== "superseded");
    const origin = r.pick(ORIGINS);
    const candidates: MemoryEventInput[] = [];
    const id = `mem_${seed}_${made}`;
    const owner = r.pick([{ kind: "shared" }, { kind: "user", principal: "casey" }] as const);
    candidates.push(
      add(id, { owner, status: r.pick(["proposed", "active"] as const), topic: r.pick([undefined, "a", "b"]) }, person),
    );
    if (live.length > 0) {
      const target = r.pick(live);
      if (target.status === "proposed")
        candidates.push({ type: "memory.activated", origin, payload: { entryId: target.id } });
      if (target.status === "active")
        candidates.push({ type: "memory.marked-stale", origin, payload: { entryId: target.id, reason: "drift" } });
      if (target.status === "active" || target.status === "stale")
        candidates.push({ type: "memory.confirmed", origin, payload: { entryId: target.id } });
      const to = r.pick(LEVELS.filter((level) => level !== target.level));
      candidates.push({
        type: "memory.level-moved",
        origin: to === "L3" ? person : origin,
        payload: { entryId: target.id, from: target.level, to, reason: "moved" },
      });
      candidates.push(add(id, { supersedes: [target.id], owner: target.owner }, person));
      candidates.push(add(id, { copyOf: target.id, owner: target.owner, visibility: "private" }, person));
      const other = r.pick(live);
      if (other.id !== target.id)
        candidates.push({ type: "memory.superseded", origin, payload: { entryId: target.id, by: other.id } });
    }
    if (entries.length > 0)
      candidates.push({ type: "memory.forgotten", origin: person, payload: { entryId: r.pick(entries).id } });
    const input = r.pick(candidates);
    if (input.type === "memory.added") made++;
    const [event] = journal([input], events.length);
    state = applyMemoryEvent(state, event!);
    events.push(event!);
  }
  return events;
}

function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object" && !Object.isFrozen(value)) {
    Object.freeze(value);
    for (const child of Object.values(value)) deepFreeze(child);
  }
  return value;
}

describe("replaying a valid journal", () => {
  it.each(Array.from({ length: 40 }, (_, i) => i + 1))(
    "gives the same entries however it is batched (seed %i)",
    (seed) => {
      const events = validJournal(seed, 80);
      const whole = reduceMemory(events);
      const r = random(seed * 7919);
      for (let attempt = 0; attempt < 5; attempt++) {
        let state: MemoryState = EMPTY_MEMORY_STATE;
        let at = 0;
        while (at < events.length) {
          const size = 1 + r.int(12);
          // A frozen state proves the reducer never writes to the state it was given.
          state = reduceMemory(events.slice(at, at + size), deepFreeze(state));
          at += size;
        }
        expect(state).toEqual(whole);
      }
      expect(Object.keys(whole.entries).length + Object.keys(whole.forgotten).length).toBeGreaterThan(0);
    },
  );
});
