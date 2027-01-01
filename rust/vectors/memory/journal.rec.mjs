// The memory journal's fold: what packages/core/test/memory-*.test.ts gives it (captured by
// rust/tools/capture.mjs, without the journals its property tests make), and walks over made-up
// events, with every refusal and every purge.
import {
  applyMemoryEvent,
  EMPTY_MEMORY_STATE,
  memoryEntries,
  memoryMoves,
  OrreryError,
  redactMemoryEvent,
  reduceMemory,
} from "../../../packages/core/src/index.js";
import { kept } from "../../tools/vectors/kept.mjs";

export const capture = {
  "packages/core/src/memory/reduce.ts": {
    applyMemoryEvent: "apply",
    memoryEntries: "entries",
    redactMemoryEvent: "redact",
    reduceMemory: "reduce",
  },
};

const group = (name, run) => ({ run: (args) => run(...args), cases: kept(import.meta.url, name) });

const PURGED_AT = "2026-12-20T00:00:00.000Z";
const place = [
  { kind: "everywhere" },
  { kind: "project", workspace: "ws_1" },
  { kind: "repo", repo: "github.com/o/r" },
];
const origins = [
  { kind: "person", actor: "casey" },
  { kind: "agent", actor: "claude-code", runId: "run_1" },
  { kind: "policy", policy: "admission-v1" },
  { kind: "policy" },
  { kind: "system" },
];

/** One event that may or may not apply to `state`, leaning towards ones that do. */
function propose(random, state, step) {
  const pick = (items) => items[Math.floor(random() * items.length)];
  const entries = Object.values(state.entries);
  const forgotten = Object.keys(state.forgotten);
  const held = Object.keys(state.held);
  const known = () => {
    if (held.length > 0 && random() < 0.2) return pick(held);
    if (entries.length > 0 && random() < 0.93) return pick(entries).id;
    return forgotten.length > 0 && random() < 0.8 ? pick(forgotten) : "mem_none";
  };
  const entry = (id, over = {}) => ({
    id,
    kind: pick(["lesson", "convention", "preference"]),
    owner: pick([{ kind: "shared" }, { kind: "user", principal: "casey" }, { kind: "user", principal: "riley" }]),
    place: pick(place),
    text: `text of ${id}`,
    sources: [{ kind: "run", ref: "run_1" }],
    trust: pick(["inferred", "stated"]),
    level: random() < 0.9 ? "L1" : pick(["L2", "L3"]),
    status: pick(["proposed", "proposed", "active", "active", "active", random() < 0.1 ? "stale" : "active"]),
    visibility: pick(["private", "shareable"]),
    validFrom: "2026-12-01T00:00:00.000Z",
    supersedes: [],
    copies: [],
    origin: origins[1],
    createdAt: "2026-12-01T00:00:00.000Z",
    updatedAt: "2026-12-01T00:00:00.000Z",
    ...(random() < 0.15 ? { supersedes: random() < 0.9 ? [known()] : [known(), known()] } : {}),
    ...(random() < 0.15 ? { status: "proposed", replaces: known() } : {}),
    ...(random() < 0.15 ? { copyOf: known() } : {}),
    ...(random() < 0.02 ? { copies: ["mem_x"] } : {}),
    ...(random() < 0.02 ? { supersededBy: "mem_x" } : {}),
    ...over,
  });
  const event = (type, payload, origin = random() < 0.5 ? origins[0] : pick(origins)) => ({ type, origin, payload });
  const choice = random();
  if (choice < 0.35)
    return event("memory.added", {
      entry: entry(random() < 0.97 ? `mem_${step}` : known()),
      ...(random() < 0.3 ? { ownerApprovedBy: pick(["casey", "riley"]) } : {}),
    });
  if (choice < 0.5) return event("memory.activated", { entryId: known() });
  if (choice < 0.6) return event("memory.confirmed", { entryId: known() });
  if (choice < 0.67) return event("memory.marked-stale", { entryId: known(), reason: "drift" });
  if (choice < 0.73) return event("memory.superseded", { entryId: known(), by: known() });
  if (choice < 0.8) {
    const entryId = known();
    const from = random() < 0.9 ? (state.entries[entryId]?.level ?? "L1") : "L2";
    return event("memory.level-moved", { entryId, from, to: pick(["L1", "L2", "L2", "L3"]), reason: "moved" });
  }
  if (choice < 0.87)
    return event("memory.held", {
      entryId: known(),
      gate: "hooks",
      failed: random() < 0.5,
      ...(random() < 0.5 ? { failure: "TIMEOUT" } : {}),
    });
  if (choice < 0.94) {
    const active = entries.filter((item) => item.status === "active").map((item) => item.id);
    return event("memory.consolidated", {
      key: random() < 0.9 ? `req:${step}` : "req:1",
      entries: Array.from({ length: Math.floor(random() * 3) }, (_, i) =>
        entry(`mem_${step}_${i}`, random() < 0.95 ? { status: "proposed" } : {}),
      ),
      confirmed: active.length > 0 ? [pick(active), ...(random() < 0.3 ? [known()] : [])] : [],
    });
  }
  return event("memory.forgotten", { entryId: known() });
}

/** The events that applied, and what each one was answered with, given the state before it. */
function walk(drafts) {
  let state = EMPTY_MEMORY_STATE;
  const applied = [];
  const answers = drafts.map((draft, step) => {
    const event = {
      id: `mev_${step}`,
      seq: draft.seq ?? state.nextSeq,
      at: new Date(Date.UTC(2026, 11, 1) + step * 60_000).toISOString(),
      ...draft,
    };
    try {
      state = applyMemoryEvent(state, event);
      applied.push(event);
      return null;
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      return { code: error.code, message: error.message, details: error.details };
    }
  });
  return { state, applied, answers };
}

export default {
  walk: {
    run: (drafts) => {
      const { state, applied, answers } = walk(drafts);
      let purged = applied;
      for (const id of Object.keys(state.forgotten))
        purged = purged.map((event) => redactMemoryEvent(event, id, PURGED_AT) ?? event);
      const half = reduceMemory(purged.slice(0, Math.floor(purged.length / 2)));
      const order = memoryEntries(state).map((entry) => entry.id);
      const forgotten = Object.keys(state.forgotten).flatMap((id) =>
        [applied, purged].map((of) => memoryMoves(of, id)),
      );
      const moves = { kept: order.map((id) => memoryMoves(purged, id)), forgotten };
      return { answers, state, purged, half, order, moves };
    },
    *cases({ random }) {
      for (let i = 1; i <= 8; i++) {
        let state = EMPTY_MEMORY_STATE;
        const drafts = [];
        for (let step = 0; step < 70; step++) {
          const draft = propose(random, state, step);
          if (random() < 0.01) draft.seq = 3;
          drafts.push(draft);
          state = walk(drafts).state;
        }
        yield { name: `journal ${i}`, input: drafts };
      }
    },
  },
  apply: group("apply", applyMemoryEvent),
  entries: group("entries", memoryEntries),
  redact: group("redact", redactMemoryEvent),
  reduce: group("reduce", reduceMemory),
};
