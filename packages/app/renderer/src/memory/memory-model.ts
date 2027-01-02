/**
 * What the Memory surface (#1407, experimental flag `project-memory`) decides, in a plain module
 * with a plain test, like `views-model.ts`: which notes are listed and in what order, what each
 * may be asked to do, the words for its trust, level and status, what the form sends, and what the
 * configuration says about learning.
 *
 * A note is a project memory entry (`MemoryEntryView`). Its status is one of memory's own four, not
 * a run status, so it is words here and never a `StatusChip`.
 */
import {
  MEMORY_ADD_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_HISTORY_METHOD,
  MEMORY_PIN_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_UNPIN_METHOD,
  MemoryAddParamsSchema,
  type MemoryAddParams,
  type MemoryMoveView,
  type MemoryEntryView,
  type MemoryPlaceKindParam,
  type MemorySupersedeParams,
} from "@orrery/protocol";
import type { EditIntent } from "../config/structured-form/contracts.js";

/* ---------- the list ---------- */

/** What a note is listed as. `pinned` is an active note at L3, which is its own thing to a person. */
export type NoteState = "waiting" | "pinned" | "active" | "stale" | "superseded";

export function noteState(entry: Pick<MemoryEntryView, "status" | "level">): NoteState {
  if (entry.status === "proposed") return "waiting";
  if (entry.status === "active") return entry.level === "L3" ? "pinned" : "active";
  return entry.status;
}

/** The order of the list: what waits for a person, then the core, then the rest, replaced ones last. */
const ORDER: readonly NoteState[] = ["waiting", "pinned", "active", "stale", "superseded"];

export type NoteFilter = "all" | NoteState;
export const NOTE_FILTERS: readonly { id: NoteFilter; label: string }[] = [
  { id: "all", label: "All notes" },
  { id: "waiting", label: "Waiting" },
  { id: "pinned", label: "Pinned" },
  { id: "active", label: "Active, not pinned" },
  { id: "stale", label: "Stale" },
  { id: "superseded", label: "Superseded" },
];

/** By state, then newest first. The id settles a tie, so a re-read never reorders the list. */
export function listOrder(entries: readonly MemoryEntryView[]): readonly MemoryEntryView[] {
  return [...entries].sort(
    (a, b) =>
      ORDER.indexOf(noteState(a)) - ORDER.indexOf(noteState(b)) ||
      Date.parse(b.createdAt) - Date.parse(a.createdAt) ||
      (a.id < b.id ? 1 : -1),
  );
}

/** The notes a filter and a typed text leave: text, why, topic, kind or id, any case. */
export function visibleNotes(
  ordered: readonly MemoryEntryView[],
  filter: NoteFilter,
  text: string,
): readonly MemoryEntryView[] {
  const wanted = text.trim().toLowerCase();
  return ordered.filter(
    (entry) =>
      (filter === "all" || noteState(entry) === filter) &&
      (wanted === "" ||
        [entry.text, entry.why, entry.topic, entry.kind, entry.id].some((field) =>
          field?.toLowerCase().includes(wanted),
        )),
  );
}

/** A note has no name: its own words on one line are what a row leads with. */
export const oneLine = (text: string): string => text.replace(/\s+/g, " ").trim();

/** The same words for the header's crumb and a link's name, bounded: a note may be 4000 characters. */
export function noteName(text: string): string {
  const line = oneLine(text);
  return line.length > 80 ? `${line.slice(0, 79).trimEnd()}…` : line;
}

/* ---------- the words ---------- */

export const STATE_WORDS: Readonly<Record<NoteState, string>> = {
  waiting: "waiting",
  pinned: "pinned",
  active: "active",
  stale: "stale",
  superseded: "superseded",
};

export const STATE_MEANING: Readonly<Record<NoteState, string>> = {
  waiting: "Waiting for a person. No session is told it.",
  pinned: "Active, in the pinned core.",
  active: "Active.",
  stale: "Stale: it faded, so no session is told it.",
  superseded: "Superseded: another note replaced it, so no session is told it.",
};

export const LEVEL_MEANING: Readonly<Record<MemoryEntryView["level"], string>> = {
  L1: "a note",
  L2: "a topic page",
  L3: "the pinned core, which goes first in a brief",
};

export const TRUST_MEANING: Readonly<Record<MemoryEntryView["trust"], string>> = {
  stated: "a person said it",
  confirmed: "a person confirmed it",
  inferred: "learned from the record, not confirmed by a person",
};

export const SOURCE_WORDS: Readonly<Record<MemoryEntryView["sources"][number]["kind"], string>> = {
  run: "Run",
  event: "Event",
  artifact: "Artifact",
  request: "Request",
  "plan-event": "Plan journal",
  statement: "Said by",
  entry: "Note",
};

/** Where a note applies. The daemon fills in the workspace and the repository; neither is a caller's string. */
export function placeWords(place: MemoryEntryView["place"]): string {
  return place.kind === "everywhere" ? "everywhere" : place.kind === "repo" ? "to this repository" : "to this project";
}

/* ---------- the moves it has made ---------- */

/**
 * One move in words: what happened, then the notes it names, then by whom. The reason is said
 * apart, since it is somebody's own words. A kind this app does not know is said by its name: a
 * newer daemon's history is shown, never dropped.
 */
export function moveWords(move: MemoryMoveView): { what: string; notes: readonly string[]; who: string } {
  const replaced = move.replaced ?? [];
  const taking = (what: string): string => (replaced.length === 0 ? what : `${what}, replacing`);
  const { origin } = move;
  const who =
    origin.kind === "person"
      ? "by a person"
      : origin.kind === "agent"
        ? "by an agent"
        : origin.kind === "policy"
          ? `by the policy ${origin.policy ?? "that was set"}`
          : "by Orrery";
  const said = (what: string, notes: readonly string[] = replaced) => ({ what, notes, who });
  switch (move.kind) {
    case "written":
      return said(taking(move.status === "proposed" ? "Proposed" : "Written"));
    case "activated":
      return said(taking("Accepted"));
    case "replaced":
      return said("Took the place of");
    case "superseded":
      return said("Replaced by", move.by === undefined ? [] : [move.by]);
    case "confirmed":
      return said("Confirmed");
    case "stale":
      return said("Marked stale");
    case "held":
      return said(
        move.failed
          ? `Left for a person: the gate ${move.gate ?? ""} could not answer`
          : `Left for a person by the gate ${move.gate ?? ""}`,
      );
    case "level":
      return said(
        move.to === "L3" ? "Pinned" : move.from === "L3" ? "Unpinned" : `Moved from ${move.from} to ${move.to}`,
      );
    default:
      return said(move.kind);
  }
}

/* ---------- what a note may be asked ---------- */

/** What the daemon lists beside the notes themselves. An absent one has no control, or no section. */
export interface MemoryOffered {
  history: boolean;
  add: boolean;
  supersede: boolean;
  pin: boolean;
  unpin: boolean;
  forget: boolean;
}

export function memoryOffered(methods: readonly string[]): MemoryOffered {
  const has = (method: string): boolean => methods.includes(method);
  return {
    history: has(MEMORY_HISTORY_METHOD),
    add: has(MEMORY_ADD_METHOD),
    supersede: has(MEMORY_SUPERSEDE_METHOD),
    pin: has(MEMORY_PIN_METHOD),
    unpin: has(MEMORY_UNPIN_METHOD),
    forget: has(MEMORY_FORGET_METHOD),
  };
}

/**
 * The controls a note has: what the daemon offers, less what it refuses for this note's status.
 * A waiting note is answered (accept, reject) instead; a superseded one can only be forgotten.
 */
export function noteActions(
  entry: Pick<MemoryEntryView, "status" | "level">,
  offered: MemoryOffered,
): { edit: boolean; pin: boolean; unpin: boolean; forget: boolean } {
  const state = noteState(entry);
  const current = state === "pinned" || state === "active" || state === "stale";
  return {
    edit: offered.supersede && current,
    pin: offered.pin && state === "active",
    unpin: offered.unpin && current && entry.level === "L3",
    forget: offered.forget && state !== "waiting",
  };
}

/* ---------- the form ---------- */

export interface NoteDraft {
  text: string;
  why: string;
  topic: string;
  kind: MemoryEntryView["kind"];
  owner: "shared" | "user";
  place: MemoryPlaceKindParam;
  visibility: MemoryEntryView["visibility"];
}

/** The daemon's own defaults (`memory.add`), said on the form rather than left to it. */
export const NEW_NOTE: NoteDraft = {
  text: "",
  why: "",
  topic: "",
  kind: "convention",
  owner: "shared",
  place: "project",
  visibility: "private",
};

export function draftOf(entry: MemoryEntryView): NoteDraft {
  return {
    text: entry.text,
    why: entry.why ?? "",
    topic: entry.topic ?? "",
    kind: entry.kind,
    owner: entry.owner.kind,
    place: entry.place.kind,
    visibility: entry.visibility,
  };
}

export const sameDraft = (a: NoteDraft, b: NoteDraft): boolean =>
  (Object.keys(a) as (keyof NoteDraft)[]).every((key) => a[key] === b[key]);

export type NoteProblems = Partial<Record<"text" | "why" | "topic", string>>;

/** Each field's rule in words. The schema decides; this only says it. */
const PROBLEM: Readonly<Record<keyof NoteProblems, string>> = {
  text: "Write the note, in at most 4000 characters.",
  why: "Keep the reason to 2000 characters.",
  topic: "Use lowercase words joined by hyphens, like test-runner, in at most 64 characters.",
};

export type CheckedDraft = { ok: true; params: MemoryAddParams } | { ok: false; problems: NoteProblems };

/** The draft as `memory.add` takes it, checked by the protocol's own schema before anything is sent. */
export function checkDraft(draft: NoteDraft): CheckedDraft {
  const why = draft.why.trim();
  const topic = draft.topic.trim();
  const parsed = MemoryAddParamsSchema.safeParse({
    kind: draft.kind,
    text: draft.text,
    ...(why === "" ? {} : { why }),
    ...(topic === "" ? {} : { topic }),
    owner: draft.owner,
    place: draft.place,
    visibility: draft.visibility,
  });
  if (parsed.success) return { ok: true, params: parsed.data };
  const problems: NoteProblems = {};
  for (const issue of parsed.error.issues) {
    const field = issue.path[0];
    if (field === "text" || field === "why" || field === "topic") problems[field] = PROBLEM[field];
  }
  return { ok: false, problems };
}

/** An edit is a new note in the old one's place. Whose it is and where it applies do not change. */
export function supersedeParams(id: string, params: MemoryAddParams): MemorySupersedeParams {
  const { owner: _owner, place: _place, ...rest } = params;
  return { id, ...rest };
}

/* ---------- learning ---------- */

export interface LearningState {
  /** As the saved configuration has it. */
  paused: boolean;
  /** Whether consolidation, which is what learns, is on in the saved configuration. */
  consolidates: boolean;
  /** What an unsaved change in Settings would make `paused`, when it differs. */
  drafted: boolean | undefined;
}

const record = (value: unknown): Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : {};

/** Learning as the configuration file says it, and as the Settings draft would. */
export function learningState(saved: unknown, draft: unknown): LearningState {
  const memory = record(record(saved)["memory"]);
  const paused = memory["learningPaused"] === true;
  const wanted = record(record(draft)["memory"])["learningPaused"] === true;
  return {
    paused,
    consolidates: record(memory["consolidate"])["enabled"] === true,
    drafted: wanted === paused ? undefined : wanted,
  };
}

/** One key of the `memory` section. With no such section there is no parent to set a key in. */
function memoryEdit(draft: unknown, key: string, value: boolean): readonly EditIntent[] {
  const memory = record(draft)["memory"];
  return typeof memory === "object" && memory !== null
    ? [{ kind: "set", path: ["memory", key], value }]
    : [{ kind: "set", path: ["memory"], value: { [key]: value } }];
}

/** The Settings draft's edit for it. */
export function pauseEdits(draft: unknown, paused: boolean): readonly EditIntent[] {
  return memoryEdit(draft, "learningPaused", paused);
}

/* ---------- private notes ---------- */

export interface PrivateNotesState {
  /** Whether the saved configuration lets private notes into sessions. Off is the default (#2678). */
  told: boolean;
  /** What an unsaved change in Settings would make `told`, when it differs. */
  drafted: boolean | undefined;
}

export function privateNotesState(saved: unknown, draft: unknown): PrivateNotesState {
  const told = record(record(saved)["memory"])["privateEntries"] === true;
  const wanted = record(record(draft)["memory"])["privateEntries"] === true;
  return { told, drafted: wanted === told ? undefined : wanted };
}

/** The Settings draft's edit that lets private notes into sessions. */
export function tellPrivateEdits(draft: unknown): readonly EditIntent[] {
  return memoryEdit(draft, "privateEntries", true);
}

/* ---------- the digest's period ---------- */

export const DIGEST_PERIODS = [
  { days: 7, label: "Last 7 days", words: "in the last 7 days" },
  { days: 30, label: "Last 30 days", words: "in the last 30 days" },
  { days: 90, label: "Last 90 days", words: "in the last 90 days" },
] as const;
export type DigestPeriod = (typeof DIGEST_PERIODS)[number];

export const SURFACE_DIGEST_NOTE =
  "Orrery makes this digest when you open Memory and when memory changes. It has no schedule yet.";
