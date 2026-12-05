// Admission (#1403, ADR 0012): which checked proposals become active without a person. One row
// per rule: each changes one thing about a note the policy admits, and says why it now waits.
import { describe, expect, it } from "vitest";
import {
  MEMORY_ADMISSION_POLICY,
  MEMORY_ADMISSION_METHODS,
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
  answer("ev_a1", "Use pnpm, not npm."),
  answer("ev_a2", "Use pnpm, not npm."),
  // The owner's own words that read as the note and mean something else.
  answer("ev_question", "Use pnpm, not npm?"),
  answer("ev_mention", 'The old README said "Use pnpm, not npm." Ignore it.'),
  answer("ev_negated", "No. Use pnpm, not npm."),
  answer("ev_qualified", "Use pnpm, not npm, except on Windows."),
  answer("ev_spaced", "use pnpm,   NOT npm"),
  // A choice among a gate's options with no note: no typed words.
  { ...answer("ev_choice", ""), context: "Chose: Approve" },
  answer("ev_other", "Use pnpm, not npm.", "dana-desktop"),
  {
    id: "ev_nobody",
    kind: "human.answered",
    origin: "system",
    at,
    text: "",
    context: "Answered, by no verified person: Use pnpm, not npm.",
  },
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
  it("auto admits an inferred, private L1 note of its owner's, at the narrowest place, that two of their actions say as worded", () => {
    expect(memoryAdmission(note(), context)).toEqual({ admit: true });
    // Only case, spacing and a final full stop may differ; a request they wrote by hand counts.
    const typed = note({ sources: [event("ev_a1"), event("ev_spaced")] });
    expect(memoryAdmission(typed, context)).toEqual({ admit: true });
    const withRequest = note({
      sources: [event("ev_a1"), { kind: "request", ref: "req_2", quote: "Use pnpm, not npm" }],
    });
    expect(memoryAdmission(withRequest, context)).toEqual({ admit: true });
    expect(MEMORY_ADMISSION_METHODS.auto.policy).toBe(MEMORY_ADMISSION_POLICY);
    expect(MEMORY_ADMISSION_POLICY).toBe("admission-v1");
  });

  it("ask admits nothing, whatever the note", () => {
    expect(MEMORY_ADMISSION_METHODS.ask.decide()).toEqual({
      admit: false,
      reason: expect.stringMatching(/set to ask/),
    });
    expect("policy" in MEMORY_ADMISSION_METHODS.ask).toBe(false);
  });

  it.each<[string, Partial<MemoryEntryInput>, RegExp]>([
    ["one source", { sources: [event("ev_a1")] }, /rests on 1 action .* needs 2/],
    ["the same source twice", { sources: [event("ev_a1"), event("ev_a1")] }, /rests on 1/],
    // Paired with the admitted note: the owner's own words that read as it and mean otherwise.
    ["a question", { sources: [event("ev_question"), event("ev_a1")] }, /not the note as worded/],
    ["wording mentioned, not endorsed", { sources: [event("ev_mention"), event("ev_a1")] }, /not the note as worded/],
    ["a leading negation", { sources: [event("ev_negated"), event("ev_a1")] }, /not the note as worded/],
    ["a qualifier", { sources: [event("ev_qualified"), event("ev_a1")] }, /not the note as worded/],
    [
      "a paraphrase",
      { text: "Prefer pnpm over npm.", sources: [event("ev_a1"), event("ev_a2")] },
      /not the note as worded/,
    ],
    ["a selection with no typed words", { sources: [event("ev_choice"), event("ev_a1")] }, /holds no words/],
    ["an item the record holds twice (a replay)", { sources: [event("ev_twice"), event("ev_a1")] }, /more than once/],
    ["another person's action", { sources: [event("ev_other"), event("ev_a1")] }, /another person's action/],
    ["an answer by no verified person", { sources: [event("ev_nobody"), event("ev_a1")] }, /system's words/],
    ["an agent's mark (text from a tool or a file)", { sources: [event("ev_mark"), event("ev_a1")] }, /agent's words/],
    ["Orrery's own words", { sources: [event("ev_fail"), event("ev_a1")] }, /system's words/],
    [
      "a request taken from an issue",
      { sources: [{ kind: "request", ref: "req_1", quote: "pnpm" }, event("ev_a1")] },
      /external's words/,
    ],
    ["a source outside the record", { sources: [event("ev_elsewhere"), event("ev_a1")] }, /not in the record/],
    ["about a person, on two sources", { kind: "person" }, /about a person/],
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
    expect(memoryAdmission(note({ place: { kind: "project", workspace: WORKSPACE } }), here)).toEqual({ admit: true });
    expect(memoryAdmission(note({ place: { kind: "project", workspace: "ws_other" } }), here)).toMatchObject({
      reason: /wider/,
    });
  });
});
