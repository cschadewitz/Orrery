// Admission (#1403, ADR 0012): which checked proposals become active without a person. One row
// per rule: each changes one thing about a note the policy admits, and says why it now waits.
import { describe, expect, it } from "vitest";
import {
  MEMORY_ADMISSION_POLICY,
  MemoryEntrySchema,
  memoryAdmission,
  narrowestPlace,
  type MemoryEntry,
  type MemoryEntryInput,
  type MemoryEvidenceOrigin,
} from "../src/index.js";

const WORKSPACE = "ws_1";
const REPO = "github.com/acme/widgets";
const origins = new Map<string, MemoryEvidenceOrigin>([
  ["ev_a1", "person"],
  ["ev_a2", "person"],
  ["ev_mark", "agent"],
  ["ev_fail", "system"],
  ["req_1", "external"],
  ["req_2", "person"],
]);
const context = { place: { workspace: WORKSPACE, repo: REPO }, origins };

const note = (overrides: Partial<MemoryEntryInput> = {}): MemoryEntry =>
  MemoryEntrySchema.parse({
    id: "mem_1",
    kind: "convention",
    owner: { kind: "user", principal: "casey" },
    place: { kind: "repo", repo: REPO },
    text: "Use pnpm, not npm.",
    sources: [
      { kind: "event", ref: "ev_a1", quote: "pnpm, not npm" },
      { kind: "event", ref: "ev_a2", quote: "pnpm, not npm" },
    ],
    trust: "inferred",
    status: "proposed",
    visibility: "private",
    validFrom: "2026-12-03T00:00:00Z",
    origin: { kind: "agent", actor: "keeper", runId: "run_c" },
    createdAt: "2026-12-03T00:00:00Z",
    updatedAt: "2026-12-03T00:00:00Z",
    ...overrides,
  } satisfies MemoryEntryInput);

describe("memoryAdmission", () => {
  it("admits an inferred, private L1 note of one person's, at the narrowest place, on two of their own words", () => {
    expect(memoryAdmission(note(), context)).toEqual({ admit: true });
    // A request a person wrote by hand is their words too.
    const withRequest = note({
      sources: [
        { kind: "event", ref: "ev_a1" },
        { kind: "request", ref: "req_2" },
      ],
    });
    expect(memoryAdmission(withRequest, context)).toEqual({ admit: true });
    expect(MEMORY_ADMISSION_POLICY).toBe("admission-v1");
  });

  it.each<[string, Partial<MemoryEntryInput>, RegExp]>([
    ["one source", { sources: [{ kind: "event", ref: "ev_a1" }] }, /rests on 1 .* needs 2/],
    [
      "the same source twice",
      {
        sources: [
          { kind: "event", ref: "ev_a1" },
          { kind: "event", ref: "ev_a1", quote: "again" },
        ],
      },
      /rests on 1/,
    ],
    ["about a person, on two sources", { kind: "person" }, /about a person/],
    [
      "an agent's mark (text from a tool or a file)",
      {
        sources: [
          { kind: "event", ref: "ev_a1" },
          { kind: "event", ref: "ev_mark" },
        ],
      },
      /ev_mark is agent's words/,
    ],
    [
      "ORCA's own words",
      {
        sources: [
          { kind: "event", ref: "ev_a1" },
          { kind: "event", ref: "ev_fail" },
        ],
      },
      /ev_fail is system's words/,
    ],
    [
      "a request taken from an issue",
      {
        sources: [
          { kind: "event", ref: "ev_a1" },
          { kind: "request", ref: "req_1" },
        ],
      },
      /req_1 is external's words/,
    ],
    [
      "a source outside the record",
      {
        sources: [
          { kind: "event", ref: "ev_a1" },
          { kind: "event", ref: "ev_elsewhere" },
        ],
      },
      /not in the record/,
    ],
    ["shared", { owner: { kind: "shared" } }, /shared/],
    ["shareable", { visibility: "shareable" }, /shareable/],
    ["wider than the repo", { place: { kind: "project", workspace: WORKSPACE } }, /wider/],
    ["everywhere", { place: { kind: "everywhere" } }, /wider/],
    ["stated", { trust: "stated" }, /trust is stated/],
    ["confirmed", { trust: "confirmed" }, /trust is confirmed/],
    ["an L2 note", { level: "L2" }, /L2/],
    ["already active", { status: "active" }, /active, not a proposal/],
    ["a replacement", { replaces: "mem_0" }, /would replace mem_0/],
    ["a copy", { copyOf: "mem_0" }, /changes another note/],
  ])("queues %s", (_label, overrides, reason) => {
    const decision = memoryAdmission(note(overrides), context);
    expect(decision.admit).toBe(false);
    expect(decision.admit ? "" : decision.reason).toMatch(reason);
  });

  it("takes the workspace as narrowest where memory knows no repository", () => {
    const here = { place: { workspace: WORKSPACE }, origins };
    expect(narrowestPlace(here.place)).toEqual({ kind: "project", workspace: WORKSPACE });
    expect(memoryAdmission(note({ place: { kind: "project", workspace: WORKSPACE } }), here)).toEqual({
      admit: true,
    });
    expect(memoryAdmission(note({ place: { kind: "project", workspace: "ws_other" } }), here).admit).toBe(false);
  });
});
