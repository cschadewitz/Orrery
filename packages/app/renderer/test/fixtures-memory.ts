/** A daemon that keeps project memory (#1407), scripted over the fake bridge. */
import { MEMORY_METHODS, MemoryEntryViewSchema, type MemoryEntryView } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { FakeBridge } from "./fake-bridge.js";

export const MEMORY_AS_OF = "2026-12-20T09:00:00.000Z";

export function note(id: string, over: Record<string, unknown> = {}): MemoryEntryView {
  return MemoryEntryViewSchema.parse({
    id,
    kind: "convention",
    owner: { kind: "shared" },
    place: { kind: "project", workspace: "ws" },
    text: `The note ${id}.`,
    sources: [{ kind: "statement", ref: "person-1" }],
    trust: "stated",
    status: "active",
    level: "L1",
    visibility: "private",
    validFrom: "2026-12-10T09:00:00.000Z",
    origin: { kind: "person", actor: "person-1" },
    createdAt: "2026-12-10T09:00:00.000Z",
    updatedAt: "2026-12-10T09:00:00.000Z",
    ...over,
  });
}

export const WAITING = "mem_01M4M9J2Q7T3ZC5H8XN4WAAAAA";
export const PINNED = "mem_01M4M9J2Q7T3ZC5H8XN4WBBBBB";
export const ACTIVE = "mem_01M4M9J2Q7T3ZC5H8XN4WCCCCC";
export const OLDER = "mem_01M4M9J2Q7T3ZC5H8XN4WDDDDD";
export const STALE = "mem_01M4M9J2Q7T3ZC5H8XN4WEEEEE";
export const REPLACED = "mem_01M4M9J2Q7T3ZC5H8XN4WFFFFF";
export const RUN = "run_01M4M9J2Q7T3ZC5H8XN4WRRRRR";

export function seedNotes(): MemoryEntryView[] {
  return [
    note(REPLACED, { text: "Use npm.", status: "superseded", supersededBy: ACTIVE }),
    note(OLDER, { text: "Ask before a schema change.", createdAt: "2026-12-01T09:00:00.000Z" }),
    note(STALE, { text: "The staging host is slow.", status: "stale", trust: "inferred" }),
    note(ACTIVE, {
      text: "Use pnpm, not npm.",
      why: "The lockfile is pnpm's.",
      topic: "package-manager",
      supersedes: [REPLACED],
      sources: [
        { kind: "run", ref: RUN, quote: "Use pnpm, not npm." },
        { kind: "statement", ref: "person-1" },
      ],
    }),
    note(WAITING, {
      text: "Run lint before pushing.",
      status: "proposed",
      trust: "inferred",
      origin: { kind: "agent", actor: "keeper", runId: RUN },
    }),
    note(PINNED, {
      text: "Prefer small pull requests.",
      level: "L3",
      owner: { kind: "user", principal: "person-1" },
      place: { kind: "everywhere" },
    }),
  ];
}

export interface MemoryStore {
  entries: () => readonly MemoryEntryView[];
  /** What `memory.forget` says may remain. */
  remains: string[];
}

/** Script `fake` to keep `seed`, and list `methods` on its connection. */
export function installMemory(
  fake: FakeBridge,
  seed: MemoryEntryView[] = seedNotes(),
  methods: readonly string[] = MEMORY_METHODS,
): MemoryStore {
  let entries = seed;
  let made = 0;
  const store: MemoryStore = { entries: () => entries, remains: [] };
  const missing = (id: string): BridgeResult<never> => ({
    ok: false,
    error: { code: "MEMORY_NOT_FOUND", message: `no memory entry ${id}` },
  });
  const change = (id: string, patch: Partial<MemoryEntryView>) => {
    const found = entries.find((entry) => entry.id === id);
    if (found === undefined) return missing(id);
    const next = { ...found, ...patch };
    entries = entries.map((entry) => (entry.id === id ? next : entry));
    return { ok: true as const, result: { entry: next, asOf: MEMORY_AS_OF } };
  };
  const forget = (id: string) => {
    const forgotten = entries.some((entry) => entry.id === id);
    entries = entries.filter((entry) => entry.id !== id);
    return { ok: true as const, result: { forgotten, purged: 1, remains: store.remains, asOf: MEMORY_AS_OF } };
  };
  const create = (over: Record<string, unknown>): MemoryEntryView => {
    made += 1;
    return note(`mem_01M4M9J2Q7T3ZC5H8XN4WNEW0${made}`, { createdAt: MEMORY_AS_OF, ...over });
  };
  fake.script({
    "memory.list": () => ({ ok: true, result: { entries: [...entries], asOf: MEMORY_AS_OF } }),
    "memory.history": ({ id }) => {
      const entry = entries.find((found) => found.id === id);
      if (entry === undefined) return missing(id);
      const { createdAt: at, origin, status, level } = entry;
      return {
        ok: true,
        result: { id, moves: [{ at, origin, kind: "written", status, level }], earlier: 0, asOf: MEMORY_AS_OF },
      };
    },
    "memory.digest": ({ since }) => ({
      ok: true,
      result: {
        since: since ?? MEMORY_AS_OF,
        until: MEMORY_AS_OF,
        waiting: entries.filter((entry) => entry.status === "proposed"),
        admitted: [],
        asOf: MEMORY_AS_OF,
      },
    }),
    "memory.add": ({ owner, place, ...params }) => {
      const entry = create({
        ...params,
        owner: owner === "user" ? { kind: "user", principal: "person-1" } : { kind: "shared" },
        place: place === "everywhere" ? { kind: "everywhere" } : { kind: "project", workspace: "ws" },
      });
      entries = [...entries, entry];
      return { ok: true, result: { entry, asOf: MEMORY_AS_OF } };
    },
    "memory.supersede": ({ id, owner: _owner, place: _place, ...params }) => {
      const old = entries.find((entry) => entry.id === id);
      if (old === undefined) return missing(id);
      const entry = create({ ...params, owner: old.owner, place: old.place, supersedes: [id] });
      change(id, { status: "superseded", supersededBy: entry.id });
      entries = [...entries, entry];
      return { ok: true, result: { entry, asOf: MEMORY_AS_OF } };
    },
    "memory.pin": ({ id }) => change(id, { level: "L3" }),
    "memory.unpin": ({ id }) => change(id, { level: "L1" }),
    "memory.accept": ({ id }) => change(id, { status: "active", trust: "confirmed" }),
    "memory.reject": ({ id }) => forget(id),
    "memory.forget": ({ id }) => forget(id),
  });
  fake.connect({
    authority: 1,
    ...fake.connection,
    methods: [...(fake.connection.methods ?? []), ...methods],
  });
  return store;
}
