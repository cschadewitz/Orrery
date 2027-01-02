import { describe, expect, it } from "vitest";
import { MEMORY_METHODS, MEMORY_READ_METHODS } from "@orrery/protocol";
import {
  NEW_NOTE,
  checkDraft,
  draftOf,
  learningState,
  listOrder,
  memoryOffered,
  noteActions,
  noteName,
  pauseEdits,
  privateNotesState,
  tellPrivateEdits,
  sameDraft,
  supersedeParams,
  visibleNotes,
} from "../src/memory/memory-model.js";
import { projectEdits } from "../src/config/structured-form/collection-model.js";
import { ACTIVE, OLDER, PINNED, REPLACED, STALE, WAITING, note, seedNotes } from "./fixtures-memory.js";

const ids = (entries: readonly { id: string }[]): string[] => entries.map((entry) => entry.id);

describe("the list", () => {
  const ordered = listOrder(seedNotes());

  it("puts what waits first, then the pinned core, then the rest newest first, replaced ones last", () => {
    expect(ids(ordered)).toEqual([WAITING, PINNED, ACTIVE, OLDER, STALE, REPLACED]);
    expect(ids(listOrder([...seedNotes()].reverse()))).toEqual(ids(ordered));
    // Two written at the same moment keep one order whichever way the daemon sent them.
    expect(ids(listOrder([note("mem_a"), note("mem_b")]))).toEqual(ids(listOrder([note("mem_b"), note("mem_a")])));
  });

  it("filters by status, and by the text, why, topic, kind or id in any case", () => {
    expect(ids(visibleNotes(ordered, "pinned", ""))).toEqual([PINNED]);
    expect(ids(visibleNotes(ordered, "active", ""))).toEqual([ACTIVE, OLDER]);
    expect(ids(visibleNotes(ordered, "all", "LOCKFILE"))).toEqual([ACTIVE]);
    expect(ids(visibleNotes(ordered, "all", "package-man"))).toEqual([ACTIVE]);
    expect(ids(visibleNotes(ordered, "all", "eeeee"))).toEqual([STALE]);
    expect(visibleNotes(ordered, "superseded", "pnpm")).toEqual([]);
  });

  it("names a note by its first words on one line, bounded", () => {
    expect(noteName("Use pnpm.\n  Not npm.")).toBe("Use pnpm. Not npm.");
    expect(noteName("word ".repeat(100))).toHaveLength(80);
  });
});

describe("what a note may be asked", () => {
  const all = memoryOffered(MEMORY_METHODS);
  const of = (id: string) =>
    noteActions(
      seedNotes().find((entry) => entry.id === id)!,
      all,
    );

  it("is what the daemon would take for its status", () => {
    expect(of(WAITING)).toEqual({ edit: false, pin: false, unpin: false, forget: false });
    expect(of(PINNED)).toEqual({ edit: true, pin: false, unpin: true, forget: true });
    expect(of(ACTIVE)).toEqual({ edit: true, pin: true, unpin: false, forget: true });
    expect(of(STALE)).toEqual({ edit: true, pin: false, unpin: false, forget: true });
    expect(of(REPLACED)).toEqual({ edit: false, pin: false, unpin: false, forget: true });
  });

  it("is nothing on a daemon that lists only the reads", () => {
    const none = memoryOffered(MEMORY_READ_METHODS);
    expect(noteActions(note("mem_a"), none)).toEqual({ edit: false, pin: false, unpin: false, forget: false });
    expect(none.add).toBe(false);
  });
});

describe("the form", () => {
  it("sends what was written, trimmed, without the optional fields left empty", () => {
    expect(checkDraft({ ...NEW_NOTE, text: "  Run lint.  ", why: " " })).toEqual({
      ok: true,
      params: { kind: "convention", text: "Run lint.", owner: "shared", place: "project", visibility: "private" },
    });
  });

  it("says each field's problem in words, by the protocol's own rules", () => {
    expect(checkDraft(NEW_NOTE)).toEqual({ ok: false, problems: { text: expect.stringContaining("Write the note") } });
    const bad = checkDraft({ ...NEW_NOTE, text: "x", why: "y".repeat(2001), topic: "Test Runner" });
    expect(bad.ok ? {} : Object.keys(bad.problems).sort()).toEqual(["topic", "why"]);
  });

  it("edits without naming whose the note is or where it applies, which do not change", () => {
    const entry = note("mem_a", { topic: "lint" });
    const draft = draftOf(entry);
    expect(sameDraft(draft, draftOf(entry))).toBe(true);
    const checked = checkDraft({ ...draft, text: "New words." });
    expect(checked.ok && supersedeParams(entry.id, checked.params)).toEqual({
      id: "mem_a",
      kind: "convention",
      text: "New words.",
      topic: "lint",
      visibility: "private",
    });
  });
});

describe("learning", () => {
  it("reads the saved file, and says when the Settings draft differs", () => {
    expect(learningState({}, {})).toEqual({ paused: false, consolidates: false, drafted: undefined });
    expect(learningState(undefined, null)).toEqual({ paused: false, consolidates: false, drafted: undefined });
    const saved = { memory: { learningPaused: true, consolidate: { enabled: true } } };
    expect(learningState(saved, saved)).toEqual({ paused: true, consolidates: true, drafted: undefined });
    expect(learningState(saved, { memory: { learningPaused: false } }).drafted).toBe(false);
  });

  it("edits only that key, or makes the section when there is none", () => {
    const config = { version: 2, memory: { search: true } };
    expect(projectEdits(config, pauseEdits(config, true))).toEqual({
      version: 2,
      memory: { search: true, learningPaused: true },
    });
    expect(projectEdits({ version: 2 }, pauseEdits({ version: 2 }, true))).toEqual({
      version: 2,
      memory: { learningPaused: true },
    });
  });
});

describe("private notes (#2678)", () => {
  it("are kept from agents by default, and say what an unsaved change would do", () => {
    expect(privateNotesState(undefined, undefined)).toEqual({ told: false, drafted: undefined });
    expect(privateNotesState({ memory: {} }, { memory: { privateEntries: true } })).toEqual({
      told: false,
      drafted: true,
    });
    expect(privateNotesState({ memory: { privateEntries: true } }, {})).toEqual({ told: true, drafted: false });
  });

  it("are let into sessions by one key, and nothing else changes", () => {
    const config = { version: 2, memory: { search: true } };
    expect(projectEdits(config, tellPrivateEdits(config))).toEqual({
      version: 2,
      memory: { search: true, privateEntries: true },
    });
  });
});
