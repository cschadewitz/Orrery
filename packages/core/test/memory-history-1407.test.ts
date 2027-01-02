// One note's moves, read from the memory journal (#1407).
import { describe, expect, it } from "vitest";
import {
  MemoryEntrySchema,
  MemoryEventSchema,
  memoryMoves,
  redactMemoryEvent,
  reduceMemory,
  type MemoryEntryInput,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryOrigin,
} from "../src/index.js";

const person: MemoryOrigin = { kind: "person", actor: "person-1" };
const agent: MemoryOrigin = { kind: "agent", actor: "keeper", runId: "run_1" };
const policy: MemoryOrigin = { kind: "policy", policy: "promotion-v1" };
const T = "2026-12-01T00:00:00Z";

const entry = (id: string, over: Partial<MemoryEntryInput> = {}) =>
  MemoryEntrySchema.parse({
    id,
    kind: "convention",
    owner: { kind: "shared" },
    place: { kind: "everywhere" },
    text: `text of ${id}`,
    sources: [{ kind: "run", ref: "run_1" }],
    trust: "inferred",
    validFrom: T,
    origin: agent,
    createdAt: T,
    updatedAt: T,
    ...over,
  });
const added = (id: string, over: Partial<MemoryEntryInput> = {}, origin = agent): MemoryEventInput => ({
  type: "memory.added",
  origin,
  payload: { entry: entry(id, over) },
});

/** A journal that replays: what is read here is always something a store would hold. */
function journal(inputs: readonly MemoryEventInput[]): MemoryEvent[] {
  const events = inputs.map((input, seq) =>
    MemoryEventSchema.parse({
      ...input,
      id: `mev_${seq}`,
      seq,
      at: new Date(Date.UTC(2026, 11, 1, 0, 0, seq)).toISOString(),
    }),
  );
  reduceMemory(events);
  return events;
}
/** The moves without when, which every one has. */
const moves = (events: readonly MemoryEvent[], id: string) =>
  memoryMoves(events, id).map(({ at: _at, ...move }) => move);

describe("memoryMoves", () => {
  it("gives every kind of move with who and why, oldest first, and none of another note's", () => {
    const events = journal([
      added("a", { status: "proposed" }),
      added("other", { status: "active" }),
      { type: "memory.held", origin: policy, payload: { entryId: "a", gate: "g1", failed: true, failure: "TIMEOUT" } },
      { type: "memory.activated", origin: person, payload: { entryId: "a" } },
      { type: "memory.marked-stale", origin: agent, payload: { entryId: "a", reason: "the file moved" } },
      { type: "memory.confirmed", origin: person, payload: { entryId: "a" } },
      { type: "memory.level-moved", origin: person, payload: { entryId: "a", from: "L1", to: "L3", reason: "core" } },
      { type: "memory.confirmed", origin: person, payload: { entryId: "other" } },
    ]);
    expect(moves(events, "a")).toEqual([
      { kind: "written", origin: agent, status: "proposed", level: "L1", replaced: [] },
      { kind: "held", origin: policy, gate: "g1", failed: true, failure: "TIMEOUT" },
      { kind: "activated", origin: person, replaced: [] },
      { kind: "stale", origin: agent, reason: "the file moved" },
      { kind: "confirmed", origin: person },
      { kind: "level", origin: person, from: "L1", to: "L3", reason: "core" },
    ]);
    expect(memoryMoves(events, "a").map(({ at }) => at)).toEqual([0, 2, 3, 4, 5, 6].map((seq) => events[seq]!.at));
    expect(memoryMoves(events, "nobody")).toEqual([]);
  });

  it("tells both sides of a replacement, each way one is made", () => {
    const events = journal([
      added("one", { status: "active" }),
      added("two", { status: "active", supersedes: ["one"] }, person),
      added("three", { status: "proposed", replaces: "two" }),
      { type: "memory.activated", origin: person, payload: { entryId: "three" } },
      added("four", { status: "active" }),
      { type: "memory.superseded", origin: person, payload: { entryId: "three", by: "four" } },
    ]);
    const by = (id: string) => ({ kind: "superseded", origin: person, by: id });
    expect(moves(events, "one").at(-1)).toEqual(by("two"));
    expect(moves(events, "two")).toEqual([
      { kind: "written", origin: person, status: "active", level: "L1", replaced: ["one"] },
      by("three"),
    ]);
    expect(moves(events, "three").slice(1)).toEqual([
      { kind: "activated", origin: person, replaced: ["two"] },
      by("four"),
    ]);
    expect(moves(events, "four").at(-1)).toEqual({ kind: "replaced", origin: person, replaced: ["three"] });
    // A proposal that only would replace a note has not moved it.
    expect(memoryMoves(events.slice(0, 3), "two")).toHaveLength(1);
  });

  it("names nothing of a consolidation but the note's own part, and no copy", () => {
    const events = journal([
      added("a", { status: "active" }),
      {
        type: "memory.consolidated",
        origin: agent,
        payload: { key: "run_9:evidence", entries: [entry("b", { status: "proposed" })], confirmed: ["a"] },
      },
      added("copy", { status: "active", copyOf: "a", owner: { kind: "user", principal: "person-2" } }, person),
    ]);
    expect(moves(events, "a").slice(1)).toEqual([{ kind: "confirmed", origin: agent }]);
    expect(moves(events, "b")).toEqual([
      { kind: "written", origin: agent, status: "proposed", level: "L1", replaced: [] },
    ]);
    expect(JSON.stringify(memoryMoves(events, "a"))).not.toMatch(/run_9:evidence|copy|person-2/);
  });

  it("reads the same after the note that replaced it, or was proposed beside it, is purged", () => {
    const events = journal([
      added("a", { status: "active" }),
      {
        type: "memory.consolidated",
        origin: agent,
        payload: { key: "k", entries: [entry("gone", { status: "proposed", replaces: "a" })], confirmed: ["a"] },
      },
      { type: "memory.activated", origin: person, payload: { entryId: "gone" } },
      added("last", { status: "active", supersedes: ["gone"] }, person),
      { type: "memory.forgotten", origin: person, payload: { entryId: "gone" } },
      { type: "memory.forgotten", origin: person, payload: { entryId: "last" } },
    ]);
    const before = memoryMoves(events, "a");
    expect(before.map(({ kind }) => kind)).toEqual(["written", "confirmed", "superseded"]);
    const purge = (id: string, from: readonly MemoryEvent[]) =>
      from.map((event) => redactMemoryEvent(event, id, "2026-12-02T00:00:00Z") ?? event);
    const purged = purge("last", purge("gone", events));
    expect(purged.filter(({ type }) => type === "memory.redacted")).toHaveLength(2);
    expect(memoryMoves(purged, "a")).toEqual(before);
    // The forgotten note itself has none from its tombstone on, purged or not.
    for (const id of ["gone", "last"]) for (const held of [events, purged]) expect(memoryMoves(held, id)).toEqual([]);
  });
});
