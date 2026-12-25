// Captured from packages/core/test/memory-*.test.ts, by rust/tools/capture.mjs.
// Of a test that calls one in a loop, only the first and the last calls are kept.
import {
  briefLine,
  checkConsolidation,
  composeBrief,
  memoryAdmission,
  memoryConfirmations,
  memoryEvidence,
  memoryInScope,
  memorySessionPlace,
  planPromotion,
  repoIdentity,
  searchMemory,
  searchTerms,
  selectMemory,
} from "../../../packages/core/src/index.js";
import { kept } from "../../tools/vectors/kept.mjs";

export const capture = {
  "packages/core/src/memory/admission.ts": { memoryAdmission: "admission" },
  "packages/core/src/memory/brief.ts": { composeBrief: "brief", briefLine: "line" },
  "packages/core/src/memory/consolidate.ts": { memoryEvidence: "evidence", checkConsolidation: "check" },
  "packages/core/src/memory/place.ts": { repoIdentity: "repo", memorySessionPlace: "session" },
  "packages/core/src/memory/promotion.ts": { memoryConfirmations: "confirmations" },
  "packages/core/src/memory/scope.ts": { memoryInScope: "in-scope", selectMemory: "select" },
  "packages/core/src/memory/search.ts": { searchMemory: "search", searchTerms: "terms" },
};

const group = (name, run) => ({ run: (args) => run(...args), cases: kept(import.meta.url, name) });

// The rest take callbacks, which a vector cannot hold: their inputs have the callback's answers.
const NOW = "2026-12-03T00:00:00.000Z";
const day = (n) => new Date(Date.parse(NOW) - n * 86_400_000).toISOString();
const entry = (id, over = {}) => ({
  id,
  kind: "convention",
  owner: { kind: "shared" },
  place: { kind: "everywhere" },
  text: `note ${id}`,
  sources: [{ kind: "statement", ref: "casey" }],
  trust: "stated",
  level: "L1",
  status: "active",
  visibility: "shareable",
  validFrom: day(3),
  supersedes: [],
  copies: [],
  origin: { kind: "person", actor: "casey" },
  createdAt: day(3),
  updatedAt: day(3),
  ...over,
});
const counted = (counts) => (id) => counts[id] ?? { reads: 0, confirmations: 0 };

/** Entries and counters that reach every rule of the ladder, and the bounds next to them. */
function* ladders({ random }) {
  const pick = (items) => items[Math.floor(random() * items.length)];
  for (let i = 1; i <= 24; i++) {
    const entries = Array.from({ length: 12 }, (_, n) =>
      entry(`mem_${n}`, {
        kind: pick(["convention", "convention", "lesson"]),
        trust: pick(["stated", "confirmed", "inferred", "inferred"]),
        level: pick(["L1", "L1", "L2", "L3"]),
        status: pick(["active", "active", "active", "active", "stale"]),
        owner: pick([{ kind: "shared" }, { kind: "user", principal: "casey" }]),
        place: pick([
          { kind: "everywhere" },
          { kind: "project", workspace: "ws" },
          { kind: "repo", repo: "github.com/acme/a" },
          { kind: "repo", repo: "github.com/acme/b" },
        ]),
        text: "x".repeat(pick([20, 100, 300])),
        updatedAt: day(pick([0, 3, 89, 90, 91, 200])),
        ...(random() < 0.15 ? { lastConfirmed: day(pick([1, 95])) } : {}),
      }),
    );
    const counts = {};
    for (const { id } of entries)
      if (random() < 0.8)
        counts[id] = {
          reads: pick([0, 1, 1, 4, 5, 9]),
          confirmations: pick([0, 0, 1, 2, 3]),
          ...(random() < 0.4 ? { lastRead: day(pick([2, 89.9, 90, 120])) } : {}),
        };
    const input = {
      entries,
      counts,
      settings: {
        pinKinds: pick([[], ["convention"], ["convention", "lesson"]]),
        pinConfirmations: pick([1, 2]),
        pinReads: pick([1, 5]),
        fadeDays: pick([30, 90, 90.5]),
      },
      declined: random() < 0.5 ? { mem_1: pick([0, 2]), mem_4: 1 } : {},
      ...(random() < 0.7 ? { coreBudgetTokens: pick([40, 120, 250, 400]) } : {}),
      ...(random() < 0.4 ? { movable: "casey" } : {}),
    };
    yield { name: `ladder ${i}`, input };
  }
}

const cites = [{ event: "ev_1", kind: "human.answered", quote: "Use  pnpm" }];
const note = (action, target, text) => ({
  action,
  kind: "convention",
  text,
  citations: cites,
  ...(target ? { entry: target } : {}),
});

export default {
  plan: {
    run: ({ entries, counts, settings, declined, coreBudgetTokens, movable }) =>
      planPromotion(entries, {
        now: NOW,
        settings,
        counts: counted(counts),
        declined: (id) => (id in declined ? { confirmations: declined[id] } : undefined),
        ...(coreBudgetTokens === undefined ? {} : { coreBudgetTokens }),
        ...(movable ? { movable: (item) => item.owner.kind === "user" } : {}),
      }),
    cases: ladders,
  },
  ranked: {
    run: ({ entries, counts }) => ({
      brief: composeBrief(entries, { now: NOW, counts: counted(counts) }).entries.map((item) => item.id),
      search: searchMemory(entries, { now: NOW, query: "note", counts: counted(counts) }).entries.map((i) => i.id),
      plain: composeBrief(entries, { now: NOW }).entries.map((item) => item.id),
    }),
    cases: [
      {
        name: "ranks more confirmed, then more read, notes first among equals",
        input: {
          entries: [entry("plain"), entry("read"), entry("confirmed")],
          counts: { read: { reads: 9, confirmations: 0 }, confirmed: { reads: 1, confirmations: 1 } },
        },
      },
    ],
  },
  writable: {
    run: ({ candidates, evidence, entries }) =>
      checkConsolidation(candidates, evidence, entries, {
        writable: (target) => !(target.owner.kind === "user" && target.place.kind === "everywhere"),
      }),
    cases: [
      {
        name: "proposes a replacement only for an active or stale note it may replace",
        input: {
          candidates: [
            note("supersede", "mem_a", "Use pnpm."),
            note("update", "mem_stale", "Use node 24."),
            note("update", "mem_p", "Changed."),
            note("update", "mem_home", "Changed at home."),
            note("update", "mem_missing", "Changed."),
            note("update", "mem_a", "use npm"),
            { action: "confirm", entry: "mem_stale", citations: cites },
            { action: "confirm", entry: "mem_home", citations: cites },
            note("add", undefined, "at home"),
          ],
          evidence: [
            {
              id: "ev_1",
              kind: "human.answered",
              origin: "person",
              at: NOW,
              runId: "run_1",
              text: "Use pnpm, please.",
            },
          ],
          entries: [
            entry("mem_a", { text: "Use npm." }),
            entry("mem_stale", { text: "Use node 20.", status: "stale" }),
            entry("mem_p", { text: "Proposed.", status: "proposed" }),
            entry("mem_home", { text: "At home.", owner: { kind: "user", principal: "local-owner" } }),
          ],
        },
      },
    ],
  },
  malformed: {
    run: (candidate) => checkConsolidation([candidate], [], []).dropped[0].reason,
    cases: [
      ["null", null],
      ["a number", 1],
      ["a list", []],
      ["no action", {}],
      ["another action", { action: "nope" }],
      ["an action that is a number", { ...note("add", undefined, "x"), action: 3 }],
      ["another kind", { ...note("add", undefined, "x"), kind: "z" }],
      ["no kind", { action: "add", text: "x", citations: cites }],
      ["only spaces", note("add", undefined, " \u00a0 ")],
      ["a text that is a number", note("add", undefined, 3)],
      ["a long text", note("add", undefined, "\u{1F600}".repeat(1_001))],
      ["an extra key", { ...note("add", undefined, "x"), extra: 1 }],
      ["two extra keys", { ...note("add", undefined, "x"), extra: 1, z: 2 }],
      ["a topic with a space", { ...note("add", undefined, "x"), topic: "A B" }],
      ["a long topic", { ...note("add", undefined, "x"), topic: "x".repeat(65) }],
      ["a null reason", { ...note("add", undefined, "x"), why: null }],
      ["citations that are text", { ...note("add", undefined, "x"), citations: "x" }],
      ["too many citations", { ...note("add", undefined, "x"), citations: Array(11).fill(cites[0]) }],
      ["an empty event", { ...note("add", undefined, "x"), citations: [{ event: "", kind: "k" }] }],
      ["an extra key in a citation", { ...note("add", undefined, "x"), citations: [{ ...cites[0], q: 1 }] }],
      ["a citation that is a number", { ...note("add", undefined, "x"), citations: [3] }],
      ["a citation without a kind", { ...note("add", undefined, "x"), citations: [{ event: "a" }] }],
      ["an update of nothing", note("update", undefined, "x")],
      ["a confirmation of nothing, citing nothing", { action: "confirm", entry: "", citations: [] }],
      ["a confirmation with a text", { action: "confirm", entry: "a", text: "x", citations: cites }],
    ].map(([name, input]) => ({ name, input })),
  },
  admission: group("admission", memoryAdmission),
  brief: group("brief", composeBrief),
  line: group("line", briefLine),
  evidence: group("evidence", memoryEvidence),
  check: group("check", checkConsolidation),
  repo: group("repo", repoIdentity),
  session: group("session", memorySessionPlace),
  confirmations: group("confirmations", memoryConfirmations),
  "in-scope": group("in-scope", memoryInScope),
  select: group("select", selectMemory),
  search: group("search", searchMemory),
  terms: group("terms", searchTerms),
};
