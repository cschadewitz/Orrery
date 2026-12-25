/**
 * 2.163 (#2251): a permission ask's `context.hookNotes`, the notes `permission.request` hooks
 * answered `continue` with. Ids and the hook's own bounded text, nothing else.
 */
import { describe, expect, it } from "vitest";
import { HookAskNoteSchema, HookAskNotesSchema, PROTOCOL_VERSION, isCompatible } from "../src/index.js";

const entry = { hookRef: "daemon/explain", hookId: "explain", note: "Prod needs a ticket" };

describe("context.hookNotes (2.163, #2251)", () => {
  it("is in this protocol", () => {
    expect(isCompatible({ major: 2, minor: 163 }, PROTOCOL_VERSION)).toBe(true);
  });

  it("takes one to eight notes of at most 500 characters, by hook reference and id", () => {
    expect(HookAskNotesSchema.safeParse({ notes: [entry] }).success).toBe(true);
    expect(HookAskNotesSchema.safeParse({ notes: [{ ...entry, note: "n".repeat(500) }] }).success).toBe(true);
    expect(HookAskNotesSchema.safeParse({ notes: [{ ...entry, note: "n".repeat(501) }] }).success).toBe(false);
    expect(HookAskNotesSchema.safeParse({ notes: [{ ...entry, note: "" }] }).success).toBe(false);
    expect(HookAskNotesSchema.safeParse({ notes: [] }).success).toBe(false);
    expect(HookAskNotesSchema.safeParse({ notes: Array.from({ length: 9 }, () => entry) }).success).toBe(false);
    expect(HookAskNotesSchema.safeParse({ notes: [{ ...entry, reason: "x" }] }).success).toBe(false);
  });

  it("leaves context.hook as 2.131 has it", () => {
    expect(
      HookAskNoteSchema.safeParse({ hooks: [{ hookRef: "daemon/a", hookId: "a", decision: "ask" }] }).success,
    ).toBe(true);
    expect(HookAskNoteSchema.safeParse({ hooks: [], notes: [entry] }).success).toBe(false);
  });
});
