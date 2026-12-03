// Admission (#1403, ADR 0012): which checked proposals become active without a person. One row
// per rule: each changes one thing about a note the policy admits, and says why it now waits.
import { describe, expect, it } from "vitest";
import {
  MEMORY_ADMISSION_POLICY,
  MemoryEntrySchema,
  memoryAdmission,
  narrowestPlace,
  type MemoryAdmissionContext,
  type MemoryEntry,
  type MemoryEntryInput,
  type MemoryEvidence,
} from "../src/index.js";

const WORKSPACE = "ws_1";
const REPO = "github.com/acme/widgets";
const PERSON = "casey";
const PRINCIPAL = "casey-laptop";
const at = "2026-12-03T00:00:00Z";
const answer = (id: string, text: string, actor: string | undefined = PRINCIPAL): MemoryEvidence => ({
  id,
  kind: "human.answered",
  origin: "person",
  at,
  ...(actor !== undefined ? { actor } : {}),
  text,
});
const evidence: MemoryEvidence[] = [
  answer("ev_a1", "No, use pnpm, not npm."),
  answer("ev_a2", "Again: Use pnpm, not npm!"),
  // The owner corrects themselves: their own typed words, each a separate action.
  answer("ev_fix1", "Sorry. Use pnpm, not npm."),
  // Paired with the above: the owner's real words, about the same thing, that do not say the note.
  answer("ev_contra", "Do not use pnpm, not npm is fine."),
  answer("ev_qualified", "Use pnpm, not npm, except on Windows."),
  answer("ev_conditioned", "When offline, use pnpm, not npm."),
  answer("ev_context", "On the docs site only. Use pnpm, not npm."),
  answer("ev_retracted", "Use pnpm, not npm. Just kidding."),
  // A choice among a gate's options with no note: no typed words.
  { ...answer("ev_choice", ""), context: "Chose: Approve" },
  answer("ev_unrelated", "Ship it on Friday."),
  answer("ev_other", "Use pnpm, not npm.", "dana-desktop"),
  {
    id: "ev_nobody",
    kind: "human.answered",
    origin: "system",
    at,
    text: "",
    context: "Answered, by no verified person: Use pnpm, not npm.",
  },
  answer("ev_dup", "No, use pnpm, not npm."),
  answer("ev_twice", "Use pnpm, not npm."),
  answer("ev_twice", "Use pnpm, not npm."),
  { id: "ev_mark", kind: "agent.memory.marked", origin: "agent", at, text: "Use pnpm, not npm" },
  { id: "ev_fail", kind: "step.failed", origin: "system", at, text: "Use pnpm, not npm" },
  { id: "req_1", kind: "request", origin: "external", at, text: "Use pnpm, not npm" },
  { id: "req_2", kind: "request", origin: "person", actor: PERSON, at, text: "Use pnpm, not npm." },
];
const context: MemoryAdmissionContext = {
  place: { workspace: WORKSPACE, repo: REPO },
  evidence,
  owner: { person: PERSON, principal: PRINCIPAL },
};

const event = (ref: string, quote = "use pnpm, not npm") => ({ kind: "event" as const, ref, quote });

const note = (overrides: Partial<MemoryEntryInput> = {}): MemoryEntry =>
  MemoryEntrySchema.parse({
    id: "mem_1",
    kind: "convention",
    owner: { kind: "user", principal: PERSON },
    place: { kind: "repo", repo: REPO },
    text: "Use pnpm, not npm.",
    sources: [event("ev_a1"), event("ev_a2")],
    trust: "inferred",
    status: "proposed",
    visibility: "private",
    validFrom: at,
    origin: { kind: "agent", actor: "keeper", runId: "run_c" },
    createdAt: at,
    updatedAt: at,
    ...overrides,
  } satisfies MemoryEntryInput);

describe("memoryAdmission", () => {
  it("admits an inferred, private L1 note of its owner's, at the narrowest place, that two of their own actions say exactly", () => {
    expect(memoryAdmission(note(), context)).toEqual({ admit: true });
    // A request the person wrote by hand is their words too, and so is their own correction.
    const withRequest = note({
      sources: [event("ev_a1"), { kind: "request", ref: "req_2", quote: "Use pnpm, not npm" }],
    });
    expect(memoryAdmission(withRequest, context)).toEqual({ admit: true });
    expect(memoryAdmission(note({ sources: [event("ev_a1"), event("ev_fix1")] }), context)).toEqual({ admit: true });
    expect(MEMORY_ADMISSION_POLICY).toBe("admission-v1");
  });

  it.each<[string, Partial<MemoryEntryInput>, RegExp]>([
    ["one source", { sources: [event("ev_a1")] }, /rests on 1 different action .* needs 2/],
    ["the same source twice", { sources: [event("ev_a1"), event("ev_a1")] }, /rests on 1/],
    ["a duplicate of the same words", { sources: [event("ev_a1"), event("ev_dup")] }, /rests on 1/],
    ["an item the record holds twice (a replay)", { sources: [event("ev_a1"), event("ev_twice")] }, /more than once/],
    ["a selection with no typed words", { sources: [event("ev_a1"), event("ev_choice")] }, /no words the person typed/],
    // Paired with the admitted note: real quotes of the owner's, on the topic, that say otherwise.
    ["a contradiction", { sources: [event("ev_a1"), event("ev_contra", "use pnpm")] }, /not the note's own words/],
    [
      "a contradiction quoted whole",
      { sources: [event("ev_a1"), event("ev_contra", "Do not use pnpm, not npm is fine")] },
      /not the note's own words/,
    ],
    [
      "a qualified statement, quoted without its qualifier",
      { sources: [event("ev_a1"), event("ev_qualified")] },
      /says more than the note/,
    ],
    ["a conditioned statement", { sources: [event("ev_a1"), event("ev_conditioned")] }, /says more than the note/],
    ["a statement in a context", { sources: [event("ev_a1"), event("ev_context")] }, /says more than the note/],
    ["a retracted statement", { sources: [event("ev_a1"), event("ev_retracted")] }, /says more than the note/],
    [
      "a paraphrase",
      { text: "Prefer pnpm over npm.", sources: [event("ev_a1"), event("ev_a2")] },
      /not the note's own words/,
    ],
    ["a fragment quote", { sources: [event("ev_a1"), event("ev_a2", "pnpm")] }, /not the note's own words/],
    [
      "an unrelated answer of theirs",
      { sources: [event("ev_a1"), event("ev_unrelated", "Ship it on Friday")] },
      /not the note's own words/,
    ],
    ["another person's words", { sources: [event("ev_a1"), event("ev_other")] }, /another person's words/],
    ["an answer by no verified person", { sources: [event("ev_a1"), event("ev_nobody")] }, /system's words/],
    ["a source with no quote", { sources: [event("ev_a1"), { kind: "event", ref: "ev_a2" }] }, /without a quote/],
    ["a quote not in the words", { sources: [event("ev_a1"), event("ev_a2", "use yarn")] }, /does not hold/],
    ["a request cited as an event", { sources: [event("ev_a1"), event("req_2")] }, /cited as event, but it is request/],
    ["about a person, on two sources", { kind: "person" }, /about a person/],
    ["an agent's mark (text from a tool or a file)", { sources: [event("ev_a1"), event("ev_mark")] }, /agent's words/],
    ["ORCA's own words", { sources: [event("ev_a1"), event("ev_fail", "use pnpm")] }, /system's words/],
    [
      "a request taken from an issue",
      { sources: [event("ev_a1"), { kind: "request", ref: "req_1", quote: "pnpm" }] },
      /external's words/,
    ],
    ["a source outside the record", { sources: [event("ev_a1"), event("ev_elsewhere")] }, /not in the record/],
    ["another person's note", { owner: { kind: "user", principal: "dana" } }, /not the note of the person/],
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
    const here = { ...context, place: { workspace: WORKSPACE } };
    expect(narrowestPlace(here.place)).toEqual({ kind: "project", workspace: WORKSPACE });
    expect(memoryAdmission(note({ place: { kind: "project", workspace: WORKSPACE } }), here)).toEqual({
      admit: true,
    });
    expect(memoryAdmission(note({ place: { kind: "project", workspace: "ws_other" } }), here).admit).toBe(false);
  });
});
