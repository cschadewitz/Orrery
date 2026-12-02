// The memory scope filter (#1393, ADR 0012): an entry reaches a session only when its owner is
// shared or the run's person, and its place contains the session's place.
import { describe, expect, it } from "vitest";
import {
  MemoryEntrySchema,
  memoryInScope,
  selectMemory,
  type MemoryEntry,
  type MemoryEntryInput,
  type MemoryReader,
} from "../src/index.js";

const entry = (overrides: Partial<MemoryEntryInput> & Pick<MemoryEntryInput, "id">): MemoryEntry =>
  MemoryEntrySchema.parse({
    kind: "preference",
    owner: { kind: "shared" },
    place: { kind: "everywhere" },
    text: `entry ${overrides.id}`,
    sources: [{ kind: "statement", ref: "casey" }],
    trust: "stated",
    status: "active",
    validFrom: "2026-12-01T00:00:00Z",
    origin: { kind: "person", actor: "casey" },
    createdAt: "2026-12-01T00:00:00Z",
    updatedAt: "2026-12-01T00:00:00Z",
    ...overrides,
  });

// ------------------------------------------------------------ the full table

const OWNERS = {
  shared: { kind: "shared" },
  casey: { kind: "user", principal: "casey" },
  robin: { kind: "user", principal: "robin" },
} as const;

/** The run's person: the entry owner `casey`, another principal, or nobody (a triggered run). */
const PEOPLE = { casey: "casey", sam: "sam", none: undefined } as const;

/** Owner x person -> admitted on the owner axis. Written out, not computed. */
const OWNER_TABLE: Record<keyof typeof OWNERS, Record<keyof typeof PEOPLE, boolean>> = {
  shared: { casey: true, sam: true, none: true },
  casey: { casey: true, sam: false, none: false },
  robin: { casey: false, sam: false, none: false },
};

const PLACES = {
  everywhere: { kind: "everywhere" },
  projectA: { kind: "project", workspace: "ws-a" },
  projectB: { kind: "project", workspace: "ws-b" },
  repo1: { kind: "repo", repo: "github.com/acme/one" },
  repo2: { kind: "repo", repo: "github.com/acme/two" },
} as const;

const SESSIONS = {
  "A in repo1": { workspace: "ws-a", repo: "github.com/acme/one" },
  "A in no repo": { workspace: "ws-a" },
  "B in repo1": { workspace: "ws-b", repo: "github.com/acme/one" },
  "B in repo2": { workspace: "ws-b", repo: "github.com/acme/two" },
  "C in no repo": { workspace: "ws-c" },
} as const;

/** Place x session -> admitted on the place axis. Written out, not computed. */
const PLACE_TABLE: Record<keyof typeof PLACES, Record<keyof typeof SESSIONS, boolean>> = {
  everywhere: {
    "A in repo1": true,
    "A in no repo": true,
    "B in repo1": true,
    "B in repo2": true,
    "C in no repo": true,
  },
  projectA: {
    "A in repo1": true,
    "A in no repo": true,
    "B in repo1": false,
    "B in repo2": false,
    "C in no repo": false,
  },
  projectB: {
    "A in repo1": false,
    "A in no repo": false,
    "B in repo1": true,
    "B in repo2": true,
    "C in no repo": false,
  },
  repo1: { "A in repo1": true, "A in no repo": false, "B in repo1": true, "B in repo2": false, "C in no repo": false },
  repo2: { "A in repo1": false, "A in no repo": false, "B in repo1": false, "B in repo2": true, "C in no repo": false },
};

const keys = <T extends object>(o: T) => Object.keys(o) as (keyof T)[];
const CASES = keys(OWNERS).flatMap((owner) =>
  keys(PLACES).flatMap((place) =>
    keys(PEOPLE).flatMap((person) =>
      keys(SESSIONS).map(
        (session) =>
          [owner, place, person, session, OWNER_TABLE[owner][person] && PLACE_TABLE[place][session]] as const,
      ),
    ),
  ),
);

describe("memoryInScope over every owner, place, person and session", () => {
  it("covers every combination", () => {
    expect(CASES).toHaveLength(3 * 5 * 3 * 5);
    expect(CASES.filter((c) => c[4]).length).toBeGreaterThan(0);
  });

  it.each(CASES)("a %s entry at %s, read for %s in %s: %s", (owner, place, person, session, admitted) => {
    const subject = entry({ id: "mem_1", owner: OWNERS[owner], place: PLACES[place] });
    const reader: MemoryReader = { person: PEOPLE[person], place: SESSIONS[session] };
    expect(memoryInScope(subject, reader)).toBe(admitted);
    // selectMemory admits through the same rule, whatever else is around.
    expect(selectMemory([subject], reader).entries.map((e) => e.id)).toEqual(admitted ? ["mem_1"] : []);
  });

  it("never admits a user entry to a reader with no person, even one whose principal is empty", () => {
    const subject = entry({ id: "mem_1", owner: { kind: "user", principal: "casey" } });
    expect(memoryInScope(subject, { place: { workspace: "ws-a" } })).toBe(false);
    expect(() => entry({ id: "mem_2", owner: { kind: "user", principal: "" } })).toThrow();
  });
});

// ------------------------------------------------------------ selection

const reader: MemoryReader = { person: "casey", place: { workspace: "ws-a", repo: "github.com/acme/one" } };

describe("selectMemory", () => {
  it("admits only active entries by default", () => {
    const entries = (["proposed", "active", "stale", "superseded"] as const).map((status, i) =>
      entry({ id: `mem_${i}`, status }),
    );
    expect(selectMemory(entries, reader).entries.map((e) => e.status)).toEqual(["active"]);
    expect(selectMemory(entries, reader, { statuses: ["active", "stale"] }).entries).toHaveLength(2);
  });

  it("lets a user's narrower entry win on a topic: repo, then project, then everywhere", () => {
    const own = { kind: "user", principal: "casey" } as const;
    const everywhere = entry({ id: "mem_e", owner: own, topic: "test-runner", place: { kind: "everywhere" } });
    const project = entry({
      id: "mem_p",
      owner: own,
      topic: "test-runner",
      place: { kind: "project", workspace: "ws-a" },
    });
    const repo = entry({
      id: "mem_r",
      owner: own,
      topic: "test-runner",
      place: { kind: "repo", repo: "github.com/acme/one" },
    });
    const all = selectMemory([everywhere, project, repo], reader);
    expect(all.entries.map((e) => e.id)).toEqual(["mem_r"]);
    expect(all.overridden.map((o) => [o.entry.id, o.by])).toEqual([
      ["mem_p", "mem_r"],
      ["mem_e", "mem_r"],
    ]);
    expect(all.conflicts).toEqual([]);

    const noRepo = selectMemory([everywhere, project, repo], { ...reader, place: { workspace: "ws-a" } });
    expect(noRepo.entries.map((e) => e.id)).toEqual(["mem_p"]);
    const elsewhere = selectMemory([everywhere, project, repo], { ...reader, place: { workspace: "ws-z" } });
    expect(elsewhere.entries.map((e) => e.id)).toEqual(["mem_e"]);
  });

  it("never lets a personal entry override a shared one: both stay, labelled, shared first", () => {
    const shared = entry({ id: "mem_s", topic: "commit-style", place: { kind: "everywhere" } });
    const personal = entry({
      id: "mem_u",
      topic: "commit-style",
      owner: { kind: "user", principal: "casey" },
      place: { kind: "repo", repo: "github.com/acme/one" },
      createdAt: "2026-11-01T00:00:00Z",
    });
    const result = selectMemory([personal, shared], reader);
    expect(result.entries.map((e) => e.id)).toEqual(["mem_s", "mem_u"]);
    expect(result.overridden).toEqual([]);
    expect(result.conflicts).toEqual([
      { topic: "commit-style", kind: "personal-vs-shared", entryIds: ["mem_s", "mem_u"] },
    ]);
    // Another reader sees the shared entry alone, and no conflict.
    const other = selectMemory([personal, shared], { ...reader, person: "sam" });
    expect(other.entries.map((e) => e.id)).toEqual(["mem_s"]);
    expect(other.conflicts).toEqual([]);
  });

  it("labels two entries of one owner at one place on one topic as a conflict and keeps both", () => {
    const a = entry({ id: "mem_a", topic: "lint" });
    const b = entry({ id: "mem_b", topic: "lint" });
    const result = selectMemory([b, a], reader);
    expect(result.entries.map((e) => e.id)).toEqual(["mem_a", "mem_b"]);
    expect(result.conflicts).toEqual([{ topic: "lint", kind: "same-precedence", entryIds: ["mem_a", "mem_b"] }]);
  });

  it("never compares entries without a topic", () => {
    const a = entry({ id: "mem_a" });
    const b = entry({ id: "mem_b", owner: { kind: "user", principal: "casey" } });
    const result = selectMemory([a, b], reader);
    expect(result.entries.map((e) => e.id)).toEqual(["mem_a", "mem_b"]);
    expect(result.overridden).toEqual([]);
    expect(result.conflicts).toEqual([]);
  });

  it("never returns an entry out of scope, overridden or not", () => {
    const outside = [
      entry({ id: "mem_robin", topic: "t", owner: { kind: "user", principal: "robin" } }),
      entry({ id: "mem_b", topic: "t", place: { kind: "project", workspace: "ws-b" } }),
      entry({ id: "mem_r2", topic: "t", place: { kind: "repo", repo: "github.com/acme/two" } }),
    ];
    const result = selectMemory([...outside, entry({ id: "mem_in", topic: "t" })], reader);
    expect(result.entries.map((e) => e.id)).toEqual(["mem_in"]);
    expect(result.overridden).toEqual([]);
  });
});
